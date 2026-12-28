import { ICONS, arr, clamp, esc, num, plural, safeHex } from "../utils.js";
import { S, isExpert, local, placementOf } from "../state.js";
import { effectPositions, effectSwatch } from "../rgb-preview.js";
import {
  advancedHint, deviceSettings, emptyState, masterItem, pageHeader, paneTabs, renderKeyboard, seg, settingRow, sliderRow,
  subtabs, sw, swatches, switchRow,
} from "../components.js";

function lightingDevices() {
  return arr(S && S.device_list).filter((d) => !!d.lighting);
}

function deviceCfg(devId) {
  const map = (S && S.config && S.config.profile && S.config.profile.device_lighting) || {};
  return map[devId] || { enabled: false, mode: null, zones: {}, zone_led_counts: {} };
}

function overrideModeName(ov, isZone) {
  if (!ov) return isZone ? "inherit" : "global";
  return ov.mode || "global";
}

function getDraft(devId, zoneId, ov, hwEffects) {
  const k = `${devId}|${zoneId || ""}`;
  const isZone = zoneId != null;
  if (!local.lightingDrafts[k]) {
    const rgb = S.config.profile.rgb;
    const swEff = ov && ov.mode === "software" && ov.effect ? ov.effect : rgb;
    const hwReq = ov && ov.mode === "hardware" && ov.request ? ov.request : null;
    const firstHw = arr(hwEffects)[0] || null;
    local.lightingDrafts[k] = {
      mode: overrideModeName(ov, isZone),
      swKind: swEff.kind || "Static",
      swPrimary: safeHex(swEff.primary, "#00D4FF"),
      swSecondary: safeHex(swEff.secondary, "#9B3CFF"),
      swSpeed: num(swEff.speed, 1),
      swBrightness: num(swEff.brightness, 1),
      swReverse: !!swEff.reverse,
      hwEffect: hwReq ? hwReq.effect : (firstHw ? firstHw.id : ""),
      hwColor1: safeHex(hwReq && hwReq.colors && hwReq.colors[0], "#00D4FF"),
      hwColor2: safeHex(hwReq && hwReq.colors && hwReq.colors[1], "#9B3CFF"),
      hwSpeed: hwReq && hwReq.speed != null ? num(hwReq.speed) : (firstHw && firstHw.params && firstHw.params.speed ? Math.floor((firstHw.params.speed[0] + firstHw.params.speed[1]) / 2) : 1),
      hwReverse: !!(hwReq && hwReq.reverse),
    };
  }
  return local.lightingDrafts[k];
}

export function buildOverridePayload(devId, zoneId = null) {
  const dev = lightingDevices().find((d) => d.info.id === devId);
  const hwEffects = arr(dev && dev.lighting && dev.lighting.hardware_effects);
  const k = `${devId}|${zoneId || ""}`;
  const d = local.lightingDrafts[k] || {};
  if (d.mode === "inherit") return null;
  if (d.mode === "global") return { mode: "global" };
  if (d.mode === "off") return { mode: "off" };
  if (d.mode === "software") {
    return {
      mode: "software",
      effect: {
        kind: d.swKind || "Static",
        primary: safeHex(d.swPrimary, "#00D4FF"),
        secondary: safeHex(d.swSecondary, "#9B3CFF"),
        speed: num(d.swSpeed, 1),
        brightness: num(d.swBrightness, 1),
        reverse: !!d.swReverse,
      },
    };
  }
  if (d.mode === "hardware") {
    const def = hwEffects.find((e) => e.id === d.hwEffect) || hwEffects[0];
    if (!def) return null;
    const p = def.params || {};
    const cRange = arr(p.colors);
    const maxColors = num(cRange[1], 0);
    const colors = [];
    if (maxColors >= 1) colors.push(safeHex(d.hwColor1, "#00D4FF"));
    if (maxColors >= 2) colors.push(safeHex(d.hwColor2, "#9B3CFF"));
    return {
      mode: "hardware",
      request: {
        effect: def.id,
        zone: zoneId || null,
        colors,
        speed: p.speed ? clamp(Math.round(num(d.hwSpeed, p.speed[0])), p.speed[0], p.speed[1]) : null,
        brightness: null,
        reverse: !!(p.direction && d.hwReverse),
        save: false,
      },
    };
  }
  return null;
}

const colorInput = (hex, attrs) => `<input type="color" class="og-color" value="${safeHex(hex)}" ${attrs} />`;

/** Effect buttons, each with a picture of what it gives with the current colours. */
const effectTiles = (current, attrs, primary, secondary) => S.effects
  .map((e) => `
    <button type="button" class="fx-tile ${current === e.id ? "active" : ""}" aria-pressed="${current === e.id}" ${attrs} data-kind="${esc(e.id)}" title="${esc(e.label)}">
      <span class="fx-strip" style="background:${effectSwatch(e.id, safeHex(primary), safeHex(secondary, "#9B3CFF"))}"></span>
      <span class="fx-name">${esc(e.label)}</span>
    </button>`)
  .join("");

/** Settings an effect reacts to, as told by the engine (all of them when it does not say). */
function effectParams(kind) {
  const e = S.effects.find((x) => x.id === kind);
  return (e && e.params) || { primary: true, secondary: true, speed: true, reverse: true, brightness: true };
}

export function viewLighting() {
  const devs = lightingDevices();
  const items = [
    { id: "global", label: "Effet global" },
    { id: "devices", label: "Par appareil" },
    { id: "canvas", label: "Disposition" },
  ];
  const cur = items.some((x) => x.id === local.sub.lighting) ? local.sub.lighting : "global";
  const synced = devs.filter((d) => deviceCfg(d.info.id).enabled).length;
  const header = pageHeader("Éclairage", {
    tabs: subtabs("lighting", items, cur),
    actions: cur === "global" && devs.length
      ? `<span class="muted small">${synced} / ${plural(devs.length, "appareil", "appareils")}</span>${sw(synced === devs.length, "Tous les appareils", "lighting-sync-all")}`
      : "",
  });
  if (!devs.length) {
    return `${header}<div class="page-body">${emptyState(
      "Aucun appareil RGB détecté",
      "Branche un clavier, une souris, une carte mère ou des barrettes RAM compatibles puis relance la détection.",
      `<button type="button" class="btn btn-primary" data-act="rescan">Relancer la détection</button>`,
    )}</div>`;
  }
  const body = cur === "devices" ? lightingDevicesView(devs) : cur === "canvas" ? lightingCanvas(devs) : lightingGlobal(devs);
  return `${header}${body}`;
}

function lightingGlobal(devs) {
  const prof = S.config.profile;
  const rgb = prof.rgb;
  const br = num(rgb.brightness, 1);
  const sp = num(rgb.speed, 1);
  const layers = arr(prof.rgb_layers);
  // The per-key map (`S.keyboard`) describes one board: the one that lights key by key.
  const board = devs.find((d) => arr(d.lighting.zones).some((z) => arr(z.leds).some((l) => l.key_code)));
  const uses = effectParams(rgb.kind);
  const pick = board && local.layerPick != null ? layers[local.layerPick] : null;
  const picked = pick ? arr(pick.key_filter) : [];

  return `
    <div class="page-body stage-body">
      ${board ? renderKeyboard(pick ? "pick" : "paint", { product_name: board.info.model }, {
        picked,
        actions: pick ? `
          <div class="row">
            <span class="muted small">Clique les touches où « ${esc(effectLabel(pick.effect && pick.effect.kind))} » s'affiche</span>
            <button type="button" class="btn btn-sm btn-ghost" data-act="layer-pick-all" ${picked.length ? "" : "disabled"}>Toutes les touches</button>
            <button type="button" class="btn btn-sm btn-primary" data-act="layer-pick" data-idx="${local.layerPick}">Terminer</button>
          </div>` : `
          <div class="row">
            ${local.paintMode ? `
              <span class="muted small">Clique les touches à colorer</span>
              <input type="color" class="og-color" id="paint-color" value="${safeHex(local.paintColor)}" data-input="paint-color" aria-label="Couleur du pinceau" />
              <button type="button" class="btn btn-sm btn-ghost" data-act="clear-per-key">Effacer la peinture</button>` : ""}
            <button type="button" class="btn btn-sm ${local.paintMode ? "btn-primary" : "btn-secondary"}" data-act="paint-toggle" aria-pressed="${local.paintMode}">${local.paintMode ? "Terminer" : "Peindre les touches"}</button>
            ${S.keyboard.device_name && !local.paintMode ? seg([["interactive", "Aperçu"], ["photo", "Photo"]], local.kbViewMode, "kb-view") : ""}
          </div>`,
      }) : ""}
      <div class="stage-panels wide-first">
        <section class="card panel">
          <div class="panel-head"><h2 class="card-title">Effet</h2></div>
          <div class="fx-grid panel-scroll" role="group" aria-label="Effets" data-scroll="effects">${effectTiles(rgb.kind, 'data-act="rgb-kind"', rgb.primary, rgb.secondary)}</div>
        </section>
        <section class="card panel">
          <div class="panel-head"><h2 class="card-title">Réglages de l'effet</h2></div>
          <div class="panel-scroll" data-scroll="effect-settings">
            ${uses.primary ? `
              ${settingRow(uses.secondary ? "Couleurs" : "Couleur", `
                ${colorInput(rgb.primary, 'id="rgb-primary" data-input="rgb-live" data-change="rgb-commit" data-field="primary" title="Couleur principale" aria-label="Couleur principale"')}
                ${uses.secondary ? colorInput(safeHex(rgb.secondary, "#9B3CFF"), 'id="rgb-secondary" data-input="rgb-live" data-change="rgb-commit" data-field="secondary" title="Couleur secondaire" aria-label="Couleur secondaire"') : ""}`)}
              <div class="set-row">${swatches("rgb-swatch", rgb.primary)}</div>` : ""}
            ${!uses.brightness ? sliderNone : sliderRow("Luminosité", { id: "rgb-brightness", min: 0, max: 1, step: 0.05, value: br, input: "rgb-live", change: "rgb-commit", data: { field: "brightness", fmt: "pct" }, display: `${Math.round(br * 100)} %` })}
            ${!uses.speed ? "" : sliderRow("Vitesse", { id: "rgb-speed", min: 0.2, max: 4.5, step: 0.1, value: sp, input: "rgb-live", change: "rgb-commit", data: { field: "speed", fmt: "x" }, display: `${sp.toFixed(1)}×` })}
            ${uses.reverse ? switchRow(!!rgb.reverse, "Inverser le sens", "rgb-reverse") : ""}
            ${EFFECT_NOTE[rgb.kind] ? `<div class="set-help mt-12">${EFFECT_NOTE[rgb.kind]}</div>` : ""}
          </div>
        </section>
        <section class="card panel">
          <div class="panel-head">
            <h2 class="card-title" title="Un effet en plus, sur tout le clavier ou sur certaines touches (ex. une onde à chaque frappe).">Effets superposés</h2>
            <button type="button" class="btn btn-sm btn-ghost" data-act="rgb-layer-add">Ajouter</button>
          </div>
          <div class="panel-scroll" data-scroll="layers">
            ${layers.map(layerItem).join("") || `<div class="muted">Ajoute un effet par-dessus, par exemple une onde à chaque frappe.</div>`}
          </div>
        </section>
      </div>
    </div>`;
}

const effectLabel = (kind) => (S.effects.find((e) => e.id === kind) || {}).label || "Effet";
const sliderNone = `<div class="muted">La lumière est éteinte.</div>`;
const EFFECT_NOTE = {
  PerKey: "« Peindre les touches » donne sa couleur à chaque touche ; les autres prennent celle-ci.",
  Ambilight: "Les appareils reprennent les couleurs affichées à l'écran.",
  AudioVisualizer: "La lumière suit le son joué par le PC.",
  Thermal: "Du bleu au rouge quand le composant le plus chaud monte en température.",
  ReactiveTyping: "Une onde part de chaque touche enfoncée.",
};

function layerItem(layer, li) {
  const ef = layer.effect || {};
  const uses = effectParams(ef.kind);
  const nKeys = arr(layer.key_filter).length;
  const blends = arr(S.blend_modes).length ? arr(S.blend_modes) : [
    { id: "Normal", label: "Normal" },
    { id: "Add", label: "Addition" },
    { id: "Screen", label: "Écran" },
    { id: "Max", label: "Maximum" },
  ];
  const options = (list, cur) => list.map((o) => `<option value="${esc(o.id)}" ${cur === o.id ? "selected" : ""}>${esc(o.label)}</option>`).join("");
  return `
    <div class="layer-item">
      <div class="row-nowrap">
        ${sw(!!layer.enabled, `<span class="sr-only">Activer cet effet</span>`, "rgb-layer-en", { idx: li })}
        <select class="og-select grow" data-change="rgb-layer-kind" data-idx="${li}" aria-label="Effet du calque">${options(S.effects, ef.kind)}</select>
        <button type="button" class="btn btn-icon btn-ghost" data-act="rgb-layer-del" data-idx="${li}" title="Supprimer" aria-label="Supprimer">${ICONS.x}</button>
      </div>
      <div class="row-nowrap mt-8">
        ${!uses.primary ? "" : colorInput(ef.primary, `data-change="rgb-layer-color" data-idx="${li}" data-field="primary" aria-label="Couleur principale calque"`)}
        ${!uses.secondary ? "" : colorInput(safeHex(ef.secondary, "#9B3CFF"), `data-change="rgb-layer-color" data-idx="${li}" data-field="secondary" aria-label="Couleur secondaire calque"`)}
        <select class="og-select grow" data-change="rgb-layer-blend" data-idx="${li}" aria-label="Mode de fusion">${options(blends, layer.blend)}</select>
      </div>
      <button type="button" class="btn btn-sm ${local.layerPick === li ? "btn-primary" : "btn-secondary"} btn-block mt-8" data-act="layer-pick" data-idx="${li}" aria-pressed="${local.layerPick === li}" title="Choisir les touches sur le clavier">${ICONS.keyboard}<span>${nKeys ? `Sur ${plural(nKeys, "touche", "touches")}` : "Sur toutes les touches"}</span></button>
      ${sliderRow("Opacité", { id: `layer-op-${li}`, min: 0, max: 1, step: 0.05, value: num(layer.opacity, 1), input: "label", change: "rgb-layer-opacity", data: { idx: li, fmt: "pct" }, display: `${Math.round(num(layer.opacity, 1) * 100)} %` })}
    </div>`;
}

function renderOverrideEditor(devId, zoneId, hwEffects, existingOverride) {
  const d = getDraft(devId, zoneId, existingOverride, hwEffects);
  const isZone = zoneId != null;
  const zoneHwEffects = isZone ? arr(hwEffects).filter((e) => arr(e.zones).includes(zoneId)) : arr(hwEffects);
  const modeOpts = [
    ...(isZone ? [["inherit", "Comme l'appareil"]] : []),
    ["global", "Effet global"],
    ["software", "Personnalisé"],
    ...(zoneHwEffects.length ? [["hardware", "Interne à l'appareil"]] : []),
    ["off", "Éteint"],
  ];
  const curDef = zoneHwEffects.find((e) => e.id === d.hwEffect) || zoneHwEffects[0] || null;
  const params = (curDef && curDef.params) || {};
  const cMax = num(arr(params.colors)[1], 0);
  const data = isZone ? { devId, zoneId } : { devId };
  const dataAttr = `data-dev-id="${esc(devId)}" ${isZone ? `data-zone-id="${esc(zoneId)}"` : ""}`;
  const color = (field) => colorInput(d[field], `data-input="lgt-draft" data-change="lgt-commit" ${dataAttr} data-field="${field}" aria-label="Couleur"`);
  const slider = (label, field, min, max, step, fmt, display) => sliderRow(label, { min, max, step, value: d[field], input: "lgt-draft", change: "lgt-commit", data: { ...data, field, fmt }, display });
  const reverse = (field) => switchRow(d[field], "Inverser le sens", "lgt-draft-chk", { ...data, field });

  let editor = `<div class="muted">${{
    inherit: "Cette zone suit les réglages de l'appareil.",
    global: "L'appareil suit l'effet global.",
    off: "Lumière éteinte.",
  }[d.mode] || ""}</div>`;
  if (d.mode === "software") {
    const uses = effectParams(d.swKind);
    editor = `
      <div class="fx-grid wide">${effectTiles(d.swKind, `data-act="lgt-sw-kind" ${dataAttr}`, d.swPrimary, d.swSecondary)}</div>
      <div class="set-grid">
        ${uses.primary ? settingRow(uses.secondary ? "Couleurs" : "Couleur", `${color("swPrimary")}${uses.secondary ? color("swSecondary") : ""}`) : ""}
        ${uses.brightness ? slider("Luminosité", "swBrightness", 0, 1, 0.05, "pct", `${Math.round(d.swBrightness * 100)} %`) : ""}
        ${uses.speed ? slider("Vitesse", "swSpeed", 0.2, 4.5, 0.1, "x", `${num(d.swSpeed, 1).toFixed(1)}×`) : ""}
        ${uses.reverse ? reverse("swReverse") : ""}
      </div>`;
  } else if (d.mode === "hardware" && curDef) {
    const speed = params.speed ? clamp(num(d.hwSpeed, params.speed[0]), params.speed[0], params.speed[1]) : null;
    editor = `
      <div class="chip-grid">
        ${zoneHwEffects.map((e) => `<button type="button" class="chip ${curDef.id === e.id ? "active" : ""}" data-act="lgt-hw-pick" ${dataAttr} data-effect="${esc(e.id)}">${esc(e.label)}</button>`).join("")}
      </div>
      <div class="set-grid">
        ${cMax >= 1 ? settingRow(cMax > 1 ? "Couleurs" : "Couleur", `${color("hwColor1")}${cMax >= 2 ? color("hwColor2") : ""}`) : ""}
        ${params.direction ? reverse("hwReverse") : ""}
        ${speed != null ? slider("Vitesse", "hwSpeed", params.speed[0], params.speed[1], 1, undefined, String(speed)) : ""}
      </div>
      ${params.savable && isExpert() ? `<div><button type="button" class="btn btn-secondary btn-sm" data-act="lgt-apply" ${dataAttr} data-save="1" title="L'effet reste actif sans OpenGear">Enregistrer dans l'appareil</button></div>` : ""}`;
  }
  return `
    <div>${seg(modeOpts, d.mode, "lgt-mode", data)}</div>
    ${editor}`;
}

const MODE_LABEL = { global: "Effet global", software: "Personnalisé", hardware: "Interne à l'appareil", off: "Éteint" };

function lightingDevicesView(devs) {
  if (!devs.some((d) => d.info.id === local.lightingDev)) local.lightingDev = devs[0].info.id;
  const d = devs.find((x) => x.info.id === local.lightingDev);
  const id = d.info.id;
  const l = d.lighting;
  const cfg = deviceCfg(id);
  const zones = arr(l.zones);
  const extra = deviceSettings(id, ["lighting"]);
  const targets = [
    ["", "Appareil entier"],
    ...(zones.length > 1 || zones.some((z) => z.resizable) ? zones.map((z) => [`z:${z.id}`, z.name]) : []),
    ...(extra ? [["settings", "Réglages"]] : []),
  ];
  const target = targets.some(([t]) => t === local.lightingTarget) ? local.lightingTarget : "";
  const zone = zones.find((z) => `z:${z.id}` === target);
  const count = zone ? num((cfg.zone_led_counts && cfg.zone_led_counts[zone.id]) || arr(zone.leds).length) : 0;
  const totalLeds = zones.reduce((n, z) => n + arr(z.leds).length, 0);

  let body;
  if (target === "settings") body = `<div class="set-grid">${extra}</div>`;
  else if (zone) {
    body = `
      ${zone.resizable ? sliderRow("Nombre de LEDs", { min: zone.resizable[0], max: zone.resizable[1], step: 1, value: count, input: "label", change: "lgt-resize-zone", data: { devId: id, zoneId: zone.id, fmt: "leds" }, display: `${count} LEDs` }) : ""}
      ${zones.length > 1 ? renderOverrideEditor(id, zone.id, l.hardware_effects, (cfg.zones && cfg.zones[zone.id]) || null) : ""}`;
  } else {
    body = renderOverrideEditor(id, null, l.hardware_effects, cfg.mode);
    // Effects run by the device itself have their own direction.
    if (["global", "software"].includes((cfg.mode && cfg.mode.mode) || "global")) body += flowRow(d);
  }
  const standalone = !cfg.enabled && target !== "settings"
    ? `<div class="note">OpenGear ne touche pas à cet appareil : il garde son propre éclairage. Active « Piloté par OpenGear » pour appliquer ces réglages.</div>` : "";

  return `
    <div class="page-body split">
      <nav class="master" aria-label="Appareils lumineux" data-scroll="lighting-list">
        ${devs.map((x) => {
          const c = deviceCfg(x.info.id);
          return masterItem({
            act: "pane-tab", data: { store: "lightingDev", id: x.info.id }, active: x === d,
            name: x.info.model, sub: c.enabled ? MODE_LABEL[(c.mode && c.mode.mode) || "global"] || "Effet global" : "Autonome",
          });
        }).join("")}
      </nav>
      <section class="card panel" aria-label="${esc(d.info.model)}">
        <div class="panel-head">
          <div>
            <h2 class="card-title">${esc(d.info.model)}</h2>
            <div class="card-desc">${esc(d.info.vendor)} · ${plural(zones.length, "zone", "zones")} · ${plural(totalLeds, "LED", "LEDs")}</div>
          </div>
          ${sw(!!cfg.enabled, "Piloté par OpenGear", "lgt-dev-en", { devId: id })}
        </div>
        ${targets.length > 1 ? paneTabs("lightingTarget", targets, target) : ""}
        <div class="panel-scroll stack gap-4" data-scroll="lighting-${esc(id)}-${esc(target)}">${standalone}${body}</div>
      </section>
    </div>
    ${advancedHint("L'enregistrement permanent en mémoire flash / EEPROM des effets matériels est disponible en mode Expert.")}`;
}

/** Which way the effects cross this device. Nothing to choose with a single LED per zone. */
function flowRow(d) {
  if (!arr(d.lighting.zones).some((z) => arr(z.leds).length > 1)) return "";
  const cur = placementOf(d.info.id).flow || "auto";
  const flows = [["auto", "Automatique"], ["across", "Horizontal"], ["up", "Vers le haut"], ["down", "Vers le bas"]];
  return `
    <div>
      ${settingRow("Sens de l'effet", `
        <select class="og-select" data-change="effect-flow" data-dev-id="${esc(d.info.id)}" aria-label="Sens de l'effet">
          ${flows.map(([id, label]) => `<option value="${id}" ${id === cur ? "selected" : ""}>${label}</option>`).join("")}
        </select>`)}
      <div class="set-help">Pour les effets qui se déplacent : vagues, arc-en-ciel, dégradé…</div>
    </div>`;
}

function lightingCanvas(devs) {
  const selectedId = devs.some((d) => d.info.id === local.canvasSelectedId) ? local.canvasSelectedId : devs[0].info.id;
  local.canvasSelectedId = selectedId;
  const selDev = devs.find((d) => d.info.id === selectedId);
  const selPl = placementOf(selectedId);

  const coord = (label, field, min, max, value, fmt, step = 1) => sliderRow(label, { min, max, step, value, input: "label", change: "canvas-coord", data: { devId: selectedId, field, fmt }, display: fmt === "rot" ? `${value} °` : `${value} %` });
  return `
    <div class="page-body split split-right">
      <section class="card panel">
        <div class="panel-head">
          <div><h2 class="card-title">Ton bureau</h2><div class="card-desc">Place les appareils comme sur ton bureau : les effets les traversent dans le bon ordre.</div></div>
        </div>
        <div class="desk-canvas" id="desk-canvas">
          ${devs.map((d) => {
            const pl = placementOf(d.info.id);
            const rot = num(pl.rotation_deg, 0);
            const isSel = d.info.id === selectedId;
            const dots = [];
            arr(d.lighting.zones).forEach((z) => {
              const step = Math.max(1, Math.floor(arr(z.leds).length / 40));
              const at = effectPositions(z, pl, effectParams(S.config.profile.rgb.kind).sideways);
              for (let i = 0; i < arr(z.leds).length; i += step) {
                const led = z.leds[i];
                const [cx, cy] = at[i];
                dots.push(`<span class="canvas-led" data-code="${esc(led.key_code || "")}" data-cx="${cx.toFixed(3)}" data-cy="${cy.toFixed(3)}" style="left:${(led.x * 100).toFixed(1)}%;top:${(led.y * 100).toFixed(1)}%"></span>`);
              }
            });
            return `
              <div class="canvas-dev ${isSel ? "selected" : ""}" data-canvas-dev="${esc(d.info.id)}" style="left:${(pl.x * 100).toFixed(1)}%;top:${(pl.y * 100).toFixed(1)}%;width:${(pl.width * 100).toFixed(1)}%;height:${(pl.height * 100).toFixed(1)}%;transform:rotate(${rot}deg)">
                <div class="canvas-dev-title">${esc(d.info.model)}</div>
                <div class="canvas-dev-sub">${esc(d.info.vendor)}</div>
                ${dots.join("")}
                <div class="canvas-handle" data-canvas-resize="${esc(d.info.id)}" title="Redimensionner"></div>
              </div>`;
          }).join("")}
        </div>
      </section>
      <section class="card panel">
        <div class="panel-head">
          <h2 class="card-title">${esc(selDev.info.model)}</h2>
        </div>
        <div class="stack slider-stack">
          ${coord("Rotation", "rotation_deg", -180, 180, Math.round(num(selPl.rotation_deg, 0)), "rot", 5)}
          ${coord("Position X", "x", 0, 95, Math.round(selPl.x * 100), "pct100")}
          ${coord("Position Y", "y", 0, 95, Math.round(selPl.y * 100), "pct100")}
          ${coord("Largeur", "width", 5, 100, Math.round(selPl.width * 100), "pct100")}
          ${coord("Hauteur", "height", 5, 100, Math.round(selPl.height * 100), "pct100")}
        </div>
        ${flowRow(selDev)}
        <button type="button" class="btn btn-sm btn-secondary" data-act="canvas-reset" data-dev-id="${esc(selectedId)}">Occuper tout l'espace</button>
      </section>
    </div>`;
}
