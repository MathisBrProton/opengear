import { ICONS, PRESET_ICONS, arr, esc, plural } from "../utils.js";
import { S, devicesList, local } from "../state.js";
import { presetIcon, savedScenes } from "../dialogs.js";
import { batteryBadge, deviceVisual, emptyState, pageHeader, quickBtn, telemetryTiles } from "../components.js";

export function alertBanner(alerts) {
  const errs = alerts.filter((a) => a.status === "error");
  const first = errs[0] || alerts[0];
  const more = alerts.length - 1;
  return `
    <div class="alert ${errs.length ? "err" : "warn"}" role="${errs.length ? "alert" : "status"}">
      <span class="alert-icon">${ICONS.warn}</span>
      <div class="grow"><strong>${esc(first.label)}</strong> <span class="muted">${esc(first.detail)}</span></div>
      ${more ? `<span class="muted small">${plural(more, "autre point à vérifier", "autres points à vérifier")}</span>` : ""}
      <button type="button" class="btn btn-sm btn-secondary" data-act="nav" data-tab="system" data-sub="diag">Voir le diagnostic</button>
    </div>`;
}

export function presetCard(p, opts = {}) {
  return `
    <button type="button" class="preset-card" data-act="${opts.act || "apply-preset"}" data-preset="${esc(p.id)}" ${opts.pressed != null ? `aria-pressed="${opts.pressed}"` : ""}>
      <span class="preset-icon">${PRESET_ICONS[p.id] || ICONS.spark}</span>
      <span class="preset-label">${esc(p.label)}</span>
      <span class="preset-desc">${esc(p.description)}</span>
    </button>`;
}

/** Quick actions that fit on one line of the card; the rest lives in the device page. */
function fittingQuick(list) {
  let chars = 0;
  return list.filter((q) => (chars += q.label.length + 4) <= 36);
}

export function deviceCard(d) {
  return `
    <article class="device-card" data-act="open-device" data-key="${esc(d.key)}">
      <div class="dc-thumb" data-kind="${esc(d.kind)}">
        ${deviceVisual(d)}
        ${d.battery != null ? `<div class="dc-battery">${batteryBadge(d.battery, d.charging)}</div>` : ""}
      </div>
      <div class="dc-body">
        <button type="button" class="dc-name" data-act="open-device" data-key="${esc(d.key)}" title="${esc(d.name)}">${esc(d.name)}</button>
        <span class="pill ${d.status.cls}"><span class="dot"></span><span ${d.status.live ? `data-fan-max="${esc(d.status.live)}"` : ""}>${esc(d.status.label)}</span><span class="dc-type">${esc(d.type)}</span></span>
        <div class="dc-quick">${fittingQuick(d.quick).map(quickBtn).join("")}</div>
      </div>
    </article>`;
}

/** One-shot scenes (fans + lighting + power plan) as a compact row of buttons. */
function sceneBar() {
  if (!S.presets.length) return "";
  // The latest saved scenes come first; the others are one click away in the manager.
  const saved = savedScenes();
  const shown = [...saved.slice(-2).reverse(), ...S.presets.filter((p) => !p.custom)];
  return `
    <div class="scene-bar" role="group" aria-label="Ambiance">
      <span class="muted small">Ambiance</span>
      ${shown.map((p, i) => `<button type="button" class="btn btn-sm btn-secondary ${p.custom && i ? "scene-extra" : ""}" data-act="apply-preset" data-preset="${esc(p.id)}" title="${esc(p.description)}">${presetIcon(p)}<span class="ellipsis">${esc(p.label)}</span></button>`).join("")}
      ${saved.length ? `<button type="button" class="btn btn-sm btn-ghost btn-icon" data-act="scene-manage" title="Gérer mes ambiances" aria-label="Gérer mes ambiances">${ICONS.more}</button>` : ""}
      <button type="button" class="btn btn-sm btn-ghost btn-icon" data-act="scene-save" title="Enregistrer l'ambiance actuelle" aria-label="Enregistrer l'ambiance actuelle">${ICONS.plus}</button>
    </div>`;
}

export function viewHome() {
  const si = S.static_info;
  const devs = devicesList();
  const checks = arr(local.diag.data && local.diag.data.checks);
  const alerts = checks.filter((c) => c.status === "error" || c.status === "warn");
  return `
    ${pageHeader("Mon setup", {
      sub: esc([si.motherboard, si.cpu_name].filter(Boolean).join(" · ")),
      actions: `${sceneBar()}<button type="button" class="btn btn-sm btn-ghost" data-act="rescan" title="Cherche à nouveau les appareils branchés">${ICONS.refresh}Détecter</button>`,
    })}
    <div class="page-body home-body" data-scroll="home">
      ${alerts.length ? alertBanner(alerts) : ""}
      ${telemetryTiles()}
      ${devs.length
        ? `<div class="device-grid">${devs.map(deviceCard).join("")}</div>`
        : emptyState("Aucun appareil détecté", "Branche ton clavier, ta souris, ton casque ou le récepteur sans fil : OpenGear les détecte automatiquement. Un appareil sans fil en veille se réveille si tu le bouges.", `<button type="button" class="btn btn-primary" data-act="rescan">Relancer la détection</button>`, "plug")}
    </div>`;
}
