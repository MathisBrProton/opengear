import { BTN_NAMES, ICONS, MACRO_PRESETS, arr, clone, domId, esc, fmtHz, num } from "../utils.js";
import { rpc } from "../ipc.js";
import { S, codeLabel, getDraft, isExpert, keyLabel, keyListLabel, local, mouseImage, targetLabel } from "../state.js";
import { advancedHint, emptyState, keyboardSetup, masterItem, pageHeader, renderKeyboard, seg, settingInline, settingRow, sliderRow, subtabs, sw, switchRow, tagField } from "../components.js";

// Physical positions; the hint shows what the key types on the active Windows layout.
const SOCD_PADS = [
  ["KeyA", "Gauche"],
  ["KeyD", "Droite"],
  ["KeyW", "Avant"],
  ["KeyS", "Arrière"],
];
const PAD_LIVE_KEYS = { KeyA: "left", KeyD: "right", KeyW: "forward", KeyS: "back" };

let socdLive = null;
let socdLiveBusy = false;

export function startSocdPolling() {
  setInterval(async () => {
    if (document.visibilityState !== "visible") return;
    if (local.tab !== "input" || local.sub.input !== "esports") return;
    if (socdLiveBusy || !document.querySelector("[data-socd-pad]")) return;
    socdLiveBusy = true;
    try {
      socdLive = await rpc("input_socd_live", {});
      const note = document.getElementById("socd-live-note");
      if (note && socdLive && socdLive.engine_running === false) {
        note.textContent = "Remappages en pause : réactive-les en haut de la page pour tester.";
      }
      refreshSocdPads();
    } catch (_) {
      socdLive = null;
    } finally {
      socdLiveBusy = false;
    }
  }, 100);
}

function refreshSocdPads() {
  document.querySelectorAll("[data-socd-pad]").forEach((el) => {
    const on = !!(socdLive && socdLive[PAD_LIVE_KEYS[el.dataset.socdPad]]);
    el.classList.toggle("on", on);
    el.setAttribute("aria-pressed", String(on));
  });
}

export function viewInput() {
  const prof = S.config.profile;
  const items = [
    { id: "keys", label: "Clavier" },
    { id: "mouse", label: "Souris" },
    { id: "esports", label: "Mode compétition" },
  ];
  const cur = items.some((x) => x.id === local.sub.input) ? local.sub.input : "keys";
  const body = cur === "esports" ? inputEsports() : cur === "mouse" ? inputMouse() : inputKeys();
  return `
    ${pageHeader("Touches et macros", {
      tabs: subtabs("input", items, cur),
      actions: `${sw(!!prof.win_lock, "Bloquer Windows", "input-winlock")}${sw(!!S.input_running, "Remappages actifs", "input-engine")}`,
    })}
    ${!S.input_running ? `<div class="alert info"><span class="alert-icon">${ICONS.info}</span><div class="grow">Remappages en pause : touches modifiées, macros et mode compétition ne s'appliquent pas.</div><button type="button" class="btn btn-sm btn-primary" data-act="input-engine-on">Réactiver</button></div>` : ""}
    ${body}`;
}

const layerSeg = () => seg([["base", "Principale"], ["fn", "Fn"]], local.activeLayer || "base", "input-layer");

const KEY_GROUPS = [["Clavier", null], ["Touches de fonction", /^F\d+$/], ["Multimédia", /^(VOLUME|MEDIA)_/], ["Pavé numérique", /^NUM/]];

/** Every assignable key, grouped, named after what Windows types with it. */
function keyOptions(sel) {
  const groupOf = (k) => KEY_GROUPS.findIndex(([, re]) => re && re.test(k));
  return KEY_GROUPS.map(([label], g) => {
    const keys = S.bindable_keys.filter((k) => Math.max(0, groupOf(k)) === g);
    return keys.length ? `<optgroup label="${label}">${keys.map((k) => `<option value="${esc(k)}" ${k === sel ? "selected" : ""}>${esc(keyListLabel(k))}</option>`).join("")}</optgroup>` : "";
  }).join("");
}

/** Key picker: the list, or simply press the key. */
const keyPicker = (id, sel, before = "") => `
  <select id="${id}" class="og-select auto">${before}${keyOptions(sel)}</select>
  <button type="button" class="btn btn-secondary btn-capture" data-act="key-capture" data-for="${id}" title="Clique, puis appuie sur la touche voulue">${ICONS.keyboard}<span>Appuyer</span></button>`;

const TAB_OF = { Remap: "remap", Disable: "remap", TapHold: "taphold", Text: "text", Macro: "macro", LayerHold: "layer", LayerToggle: "layer" };

/** Current rule of the selected key or button, on the layer shown. */
function currentRule(mouse) {
  const prof = S.config.profile;
  const layer = local.activeLayer || "base";
  const map = mouse
    ? (layer === "base" ? prof.mouse_bindings : (prof.mouse_layers || {})[layer])
    : (layer === "base" ? prof.bindings : (prof.layers || {})[layer]);
  return (map || {})[mouse ? local.selectedMouseBtn : local.selectedKeyId] || null;
}

/** Open the form on what the key already does, so that it can be corrected instead of retyped. */
export function loadRule(mouse = false) {
  const act = currentRule(mouse);
  if (!act) return;
  local.keyActionTab = TAB_OF[act.type] || local.keyActionTab;
  if (act.type === "Macro") local.macroSteps = clone(arr(act.steps));
}

const MACRO_MODES = (held) => [["once", "Une fois"], ["while_held", held], ["toggle", "Marche / arrêt à chaque appui"]];
const modeSelect = (id, held, act) => `<select id="${id}" class="og-select auto" aria-label="Lecture">${MACRO_MODES(held).map(([v, l]) => `<option value="${v}" ${act && act.mode === v ? "selected" : ""}>${l}</option>`).join("")}</select>`;

/** Steps shared by keyboard and mouse macros (`local.macroSteps`). */
function macroEditor() {
  const rec = S.system_prefs.macro_recording;
  return `
    <div class="macro-log scroll-y selectable" aria-live="polite">
      ${rec
        ? `<span class="txt-rog">Enregistrement en cours : tape ta combinaison puis clique sur « Arrêter ».</span>`
        : local.macroSteps.map((st, i) => `<span class="macro-step">${st.down ? "↓" : "↑"} ${esc(keyLabel(st.key))} <span class="muted small">${num(st.delay_ms)} ms</span><button type="button" data-act="macro-del" data-idx="${i}" title="Retirer cette étape" aria-label="Retirer cette étape">${ICONS.x}</button></span>`).join("") || `<span class="muted">Aucune étape. Enregistre au clavier ou ajoute-les une par une.</span>`}
    </div>
    <div class="row">
      ${rec
        ? `<button type="button" class="btn btn-sm btn-danger" data-act="rec-stop">Arrêter</button>`
        : `<button type="button" class="btn btn-sm btn-secondary" data-act="rec-start">Enregistrer au clavier</button>`}
      <span class="spacer"></span>
      <select id="mac-step-key" class="og-select auto" data-change="macro-add" aria-label="Touche à ajouter"><option value="">Ajouter une touche…</option>${keyOptions("")}</select>
      <label class="row muted small" for="mac-step-ms" title="Durée de l'appui, puis pause avant l'étape suivante"><input id="mac-step-ms" type="number" class="og-input w-60" value="15" min="0" /> ms</label>
      <button type="button" class="btn btn-sm btn-ghost" data-act="macro-clear">Tout effacer</button>
    </div>`;
}

function inputKeys() {
  const prof = S.config.profile;
  const layer = local.activeLayer || "base";
  const bindings = Object.entries(layer === "base" ? (prof.bindings || {}) : ((prof.layers && prof.layers[layer]) || {}));
  const kb = arr(S.device_list).find((d) => d.info.kind === "keyboard") || null;
  if (!arr(S.keyboard && S.keyboard.keys).length) {
    return `<div class="page-body stack gap-4">${keyboardSetup()}${emptyState("Disposition du clavier indisponible", "Sélectionne un format de clavier ci-dessus ou branche un clavier puis relance la détection.", `<button type="button" class="btn btn-primary" data-act="rescan">Relancer la détection</button>`)}</div>`;
  }
  const keyName = esc(keyLabel(local.selectedKeyId));
  const tabs = [
    ["remap", "Remplacer"],
    ["taphold", "Court / long"],
    ["text", "Texte"],
    ["macro", "Macro"],
    ...(layer === "base" ? [["layer", "Couche Fn"]] : []),
  ];
  const tab = tabs.some(([id]) => id === local.keyActionTab) ? local.keyActionTab : "remap";
  const rule = currentRule(false) || {};
  const forms = {
    remap: () => [
      `${settingRow("Nouvelle touche", keyPicker("mac-remap", rule.type === "Remap" ? rule.target : "F13"), { forId: "mac-remap" })}
       ${rule.type === "Disable" ? `<div class="muted small">Cette touche est désactivée en ce moment.</div>` : ""}`,
      `<button type="button" class="btn btn-ghost" data-act="bind-disable">Désactiver la touche</button>
       <button type="button" class="btn btn-primary" data-act="bind-remap">Remplacer ${keyName}</button>`,
    ],
    taphold: () => [
      `${settingRow("Appui court", keyPicker("mac-th-tap", rule.tap_key || "ESC"), { forId: "mac-th-tap" })}
       ${settingRow("Appui long", keyPicker("mac-th-hold", rule.hold_key || "LCTRL"), { forId: "mac-th-hold" })}
       ${settingRow("Durée d'un appui long", `<input id="mac-th-ms" type="number" class="og-input w-70" min="50" max="1000" value="${num(rule.threshold_ms, 200)}" /><span class="muted small">ms</span>`, { forId: "mac-th-ms" })}`,
      `<button type="button" class="btn btn-primary" data-act="bind-taphold">Assigner à ${keyName}</button>`,
    ],
    text: () => [
      settingRow("Texte à taper", `<input id="mac-text" class="og-input" placeholder="Ex. : gg wp" value="${esc(rule.text || "")}" />`, { forId: "mac-text" }),
      `<button type="button" class="btn btn-primary" data-act="bind-text">Assigner à ${keyName}</button>`,
    ],
    macro: () => [
      `<div class="row-nowrap">
         <input id="mac-name" class="og-input grow" value="${esc((rule.type === "Macro" && rule.name) || "Macro 1")}" aria-label="Nom" />
         ${modeSelect("mac-mode", "Tant que la touche est maintenue", rule)}
       </div>
       ${macroEditor()}`,
      `<button type="button" class="btn btn-primary" data-act="bind-macro">Assigner la macro à ${keyName}</button>`,
    ],
    layer: () => [
      `<div class="muted">La couche Fn donne une deuxième fonction à chaque touche. Choisis comment ${keyName} l'active :</div>`,
      `<button type="button" class="btn btn-secondary" data-act="bind-layer-toggle" data-layer="fn">Un appui active, un appui désactive</button>
       <button type="button" class="btn btn-primary" data-act="bind-layer-hold" data-layer="fn">Tant que ${keyName} est maintenue</button>`,
    ],
  };
  const [form, foot] = forms[tab]();
  return `
    <div class="page-body stage-body">
      ${keyboardSetup()}
      ${renderKeyboard("macro", kb, { describe: describeAction, actions: `<div class="row"><span class="muted small">Point orange = touche modifiée</span>${layerSeg()}</div>` })}
      <div class="stage-panels two">
        <section class="card panel">
          <div class="panel-head">
            <h2 class="card-title">Touche ${keyName}${layer !== "base" ? " · Fn" : ""}</h2>
            ${rule.type ? `<button type="button" class="btn btn-sm btn-ghost" data-act="bind-reset">Rétablir</button>` : ""}
          </div>
          <div>${seg(tabs, tab, "key-action-tab")}</div>
          <div class="panel-scroll stack" data-scroll="key-form-${tab}">${form}</div>
          <div class="panel-foot">${foot}</div>
        </section>
        <section class="card panel">
          <div class="panel-head"><h2 class="card-title">Touches modifiées</h2><span class="muted small">${bindings.length || ""}</span></div>
          <div class="panel-scroll list" data-scroll="key-list">
            ${bindings.map(([k, act]) => bindingRow(k, act)).join("") || `<div class="muted">Aucune touche modifiée sur ce profil. Clique une touche du clavier pour commencer.</div>`}
          </div>
        </section>
      </div>
    </div>`;
}

const bindingRow = (key, act) => `
  <div class="list-row bind-row ${key === local.selectedKeyId ? "current" : ""}">
    <button type="button" class="bind-pick" data-act="kb-key" data-key-id="${esc(key)}" title="Modifier cette règle">
      <kbd class="bind-key">${esc(keyLabel(key))}</kbd>
      <span class="muted grow ellipsis">${esc(describeAction(act))}</span>
    </button>
    <button type="button" class="btn btn-icon btn-ghost" data-act="bind-remove" data-key="${esc(key)}" title="Supprimer" aria-label="Supprimer la règle ${esc(keyLabel(key))}">${ICONS.x}</button>
  </div>`;

function macroModeLabel(m) {
  if (m === "while_held") return "Tant que maintenu";
  if (m === "toggle") return "Bascule";
  return "Une fois";
}

const layerName = (id) => (id === "fn" ? "Fn" : id);

function describeAction(act) {
  if (!act) return "Action";
  if (act.type === "Remap") return `→ ${targetLabel(act.target)}`;
  if (act.type === "Disable") return "Désactivée";
  if (act.type === "Text") return `Texte « ${act.text} »`;
  if (act.type === "Macro") return `Macro « ${act.name} » (${arr(act.steps).length} étapes · ${macroModeLabel(act.mode)})`;
  if (act.type === "LayerHold") return `Couche ${layerName(act.layer)} tant que maintenue`;
  if (act.type === "LayerToggle") return `Active / désactive la couche ${layerName(act.layer)}`;
  if (act.type === "TapHold") return `Court : ${targetLabel(act.tap_key)} · long (${num(act.threshold_ms, 200)} ms) : ${targetLabel(act.hold_key)}`;
  return String(act.type || "Action");
}

/** Keyboards that resolve opposing keys themselves, or a one-line reason why none does. */
function flashtapRows() {
  const kbs = arr(S.device_list).filter((d) => arr(d.settings).some((s) => s.id === "hw_socd"));
  if (kbs.length) {
    return kbs.map((d) => settingInline(d.info.id, "hw_socd", { label: "Le faire dans le clavier (FlashTap)", help: "Le clavier s'en charge, sans passer par Windows. Remplace la version logicielle." })).join("");
  }
  const kb = arr(S.device_list).find((d) => d.info.kind === "keyboard");
  return kb && arr(kb.settings).length ? `<div class="set-help">${esc(kb.info.model)} ne propose pas de réglage FlashTap : la version logicielle suffit.</div>` : "";
}

function inputEsports() {
  const prof = S.config.profile;
  const sp = S.system_prefs;
  const socd = prof.socd || { enabled: false, pairs: [], blocked_apps: [] };
  // The engine matches movement presets by physical position (scan codes): label them with
  // what those keys type on the active Windows layout.
  const lr = `${codeLabel("KeyA")}+${codeLabel("KeyD")}`;
  const fb = `${codeLabel("KeyW")}+${codeLabel("KeyS")}`;
  const guess = arr(socd.pairs).length === 1 ? "qd_only" : "azerty";
  const chatter = num(prof.key_chatter_ms);
  const mdeb = num(prof.mouse_debounce_ms);
  return `
    <div class="page-body grid-2" data-scroll="esports">
      <section class="card">
        <div class="panel-head">
          <div><h2 class="card-title">Contre-déplacement instantané</h2><div class="card-desc">Deux touches opposées enfoncées : seule la dernière compte. Aussi appelé Snap Tap ou SOCD.</div></div>
          ${socd.enabled && sp.socd_suspended ? `<span class="pill amber"><span class="dot"></span>En pause : jeu protégé</span>` : ""}
        </div>
        ${switchRow(!!socd.enabled, "Activer", "socd-en")}
        ${settingRow("Touches concernées", `
          <select id="socd-preset" class="og-select auto" data-change="socd-preset">
            <option value="azerty" ${guess === "azerty" ? "selected" : ""}>Déplacements (${esc(lr)} et ${esc(fb)})</option>
            <option value="qd_only" ${guess === "qd_only" ? "selected" : ""}>Gauche / droite seulement (${esc(lr)})</option>
          </select>`, { forId: "socd-preset" })}
        ${settingRow("Mis en pause dans ces jeux", tagField({ id: "socd-app", tags: arr(socd.blocked_apps), remove: "socd-app-del", label: "Ajouter un jeu", placeholder: "Ajouter un jeu…" }), { help: "Pour les anti-triche qui l'interdisent." })}
        ${flashtapRows()}
      </section>
      <section class="card">
        <div class="panel-head">
          <div><h2 class="card-title">Testeur</h2><div class="card-desc">Ce que tes jeux reçoivent vraiment. Dans le bloc-notes de test, maintiens Gauche puis appuie sur Droite.</div></div>
          <button type="button" class="btn btn-sm btn-secondary" data-act="open-test-window">Ouvrir le bloc-notes de test</button>
        </div>
        <div class="socd-pads" role="group" aria-label="Touches reçues par les applications">
          ${SOCD_PADS.map(([code, label]) => `<div class="socd-pad" data-socd-pad="${code}" aria-pressed="false"><strong>${esc(codeLabel(code))}</strong><span>${label}</span></div>`).join("")}
        </div>
        <div id="socd-live-note" class="muted small mt-12">Les frappes dans OpenGear lui-même ne comptent pas : teste dans une autre fenêtre.</div>
      </section>
      <section class="card">
        <div class="panel-head">
          <div><h2 class="card-title">Anti-rebond</h2><div class="card-desc">Filtre les doubles appuis involontaires des touches ou clics usés.</div></div>
          <span class="muted small">${num(sp.chatter_blocked)} touches · ${num(sp.mouse_dblclick_blocked)} clics filtrés</span>
        </div>
        ${sliderRow("Clavier", { id: "es-chatter", min: 0, max: 60, value: chatter, input: "label", change: "es-chatter", data: { fmt: "ms" }, display: chatter ? `${chatter} ms` : "Désactivé" })}
        ${sliderRow("Clic souris", { id: "es-mdeb", min: 0, max: 60, value: mdeb, input: "label", change: "es-mdeb", data: { fmt: "ms" }, display: mdeb ? `${mdeb} ms` : "Désactivé" })}
      </section>
      <section class="card">
        <div class="panel-head">
          <div><h2 class="card-title">Test de clic</h2><div class="card-desc">Mesure l'intervalle entre deux clics pour repérer un bouton usé.</div></div>
          <span class="muted small" id="es-click-res" aria-live="polite">Prêt</span>
        </div>
        <button type="button" class="btn btn-secondary click-pad" data-act="click-test">Clique ici rapidement</button>
      </section>
    </div>`;
}

function inputMouse() {
  const prof = S.config.profile;
  const layer = local.activeLayer || "base";
  const map = layer === "base" ? (prof.mouse_bindings || {}) : ((prof.mouse_layers && prof.mouse_layers[layer]) || {});
  const btns = arr(S.bindable_mouse_buttons);
  if (!btns.length) return `<div class="page-body">${emptyState("Aucun bouton modifiable", "Branche une souris puis relance la détection.")}</div>`;
  const cur = btns.find((b) => b.id === local.selectedMouseBtn) || btns[0];
  local.selectedMouseBtn = cur.id;
  const bound = map[cur.id];
  const rule = bound || {};
  const tabs = [
    ["remap", "Remplacer"],
    ["text", "Texte"],
    ["macro", "Macro"],
    ...(layer === "base" ? [["layer", "Couche Fn"]] : []),
  ];
  const tab = tabs.some(([id]) => id === local.keyActionTab) ? local.keyActionTab : "remap";
  const forms = {
    remap: () => [
      settingRow("Remplacer par", keyPicker("m-remap-target", rule.target || "", `<optgroup label="Souris">${arr(S.bindable_mouse_targets).map((t) => `<option value="${esc(t.id)}" ${t.id === rule.target ? "selected" : ""}>${esc(t.label)}</option>`).join("")}</optgroup>`), { forId: "m-remap-target" }),
      `<button type="button" class="btn btn-ghost" data-act="m-bind-disable">Désactiver ce bouton</button>
       <button type="button" class="btn btn-primary" data-act="m-bind-remap">Remplacer</button>`,
    ],
    text: () => [
      settingRow("Texte à taper", `<input id="m-bind-text" class="og-input" placeholder="Ex. : /dance" value="${esc(rule.text || "")}" />`, { forId: "m-bind-text" }),
      `<button type="button" class="btn btn-primary" data-act="m-bind-text">Assigner</button>`,
    ],
    macro: () => [
      `${settingRow("Lecture", modeSelect("m-macro-mode", "Tant que le bouton est maintenu", rule), { forId: "m-macro-mode" })}
       ${macroEditor()}`,
      `<button type="button" class="btn btn-primary" data-act="m-bind-macro">Assigner la macro</button>`,
    ],
    layer: () => [
      `<div class="muted">La couche Fn s'active tant que ce bouton est maintenu.</div>`,
      `<button type="button" class="btn btn-primary" data-act="m-bind-layer-hold" data-layer="fn">Utiliser comme touche Fn</button>`,
    ],
  };
  const [form, foot] = forms[tab]();
  const flashMouse = arr(S.device_list).find((d) => d.onboard && d.info.kind === "mouse");
  return `
    <div class="page-body split">
      <nav class="master" aria-label="Boutons de la souris" data-scroll="mouse-btns">
        ${btns.map((b) => masterItem({
          act: "mouse-btn", data: { id: b.id }, active: b === cur,
          name: b.label, sub: map[b.id] ? esc(describeAction(map[b.id])) : "D'origine",
        })).join("")}
      </nav>
      <section class="card panel panel-auto">
        <input type="hidden" id="m-src-btn" value="${esc(cur.id)}" />
        <div class="panel-head">
          <div><h2 class="card-title">${esc(cur.label)}</h2><div class="card-desc">${bound ? esc(describeAction(bound)) : "Fonctionne avec toute souris, sans toucher à sa mémoire interne."}</div></div>
          <div class="row">
            ${bound ? `<button type="button" class="btn btn-sm btn-ghost" data-act="m-bind-remove" data-button="${esc(cur.id)}">Rétablir</button>` : ""}
            ${layerSeg()}
          </div>
        </div>
        <div>${seg(tabs, tab, "key-action-tab")}</div>
        <div class="panel-scroll stack" data-scroll="mouse-form-${tab}">${form}</div>
        <div class="panel-foot">${foot}</div>
        ${flashMouse ? `<div class="set-help">${esc(flashMouse.info.model)} garde aussi des boutons dans sa mémoire. <button type="button" class="link" data-act="open-device" data-key="dev:${esc(flashMouse.info.id)}" data-pane="memory">Mémoire de la souris</button></div>` : ""}
      </section>
    </div>`;
}

function mouseStage(dev, buttons, btnCount) {
  const id = dev.info.id;
  const imgInfo = mouseImage(dev);
  const markers = arr(dev.photos && dev.photos.markers);
  const sel = local.btnSel[id] || 0;
  const proj = (idx, fx, fy) => {
    if (!imgInfo.official || !markers[idx]) return { px: fx, py: fy };
    const mk = markers[idx];
    return { px: Number((31 + (num(mk.x_pct) / 100) * 38).toFixed(1)), py: Number((8 + (num(mk.y_pct) / 100) * 84).toFixed(1)) };
  };
  const callouts = [
    { idx: 0, id: "M1 · Gauche", ...proj(0, 41.5, 28), lx: 2, ly: 12 },
    { idx: 1, id: "M2 · Droit", ...proj(1, 58.5, 28), lx: 68, ly: 12 },
    { idx: 2, id: "M3 · Molette", ...proj(2, 50, 26), lx: 68, ly: 38 },
    { idx: 4, id: "M5 · Avant", ...proj(4, 33.5, 42), lx: 2, ly: 40 },
    { idx: 3, id: "M4 · Arrière", ...proj(3, 33.5, 53), lx: 2, ly: 66 },
  ].filter((c) => c.idx < btnCount);
  return `
    <div class="hero-stage p-0">
      <div class="mouse-stage-inner">
        <img src="${esc(imgInfo.url)}" class="cutout" alt="${esc(dev.info.model)}" />
        <svg class="mouse-svg-overlay" viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
          ${callouts.map((c) => {
            const on = sel === c.idx;
            const endX = c.lx < 50 ? c.lx + 30 : c.lx;
            return `<line x1="${c.px}" y1="${c.py}" x2="${endX}" y2="${c.ly + 6}" stroke="${on ? "#EDEDEF" : "rgba(255,255,255,0.22)"}" stroke-width="${on ? 0.6 : 0.32}" vector-effect="non-scaling-stroke"/><circle cx="${c.px}" cy="${c.py}" r="1.25" fill="${on ? "#EDEDEF" : "#8B8B94"}"/>`;
          }).join("")}
        </svg>
        ${callouts.map((c) => `
          <button type="button" class="callout-pin ${sel === c.idx ? "active" : ""}" data-act="mbtn-sel" data-id="${esc(id)}" data-btn="${c.idx}" style="left:${c.lx}%;top:${c.ly}%" aria-pressed="${sel === c.idx}">
            <div class="pin-id">${esc(c.id)}</div>
            <div class="pin-act">${esc((buttons[c.idx] && buttons[c.idx].label) || "Standard")}</div>
          </button>`).join("")}
        ${imgInfo.variants.length > 1 ? `<div class="variant-bar">${imgInfo.variants.map((v, vi) => `<button type="button" class="variant-chip ${vi === local.selectedMouseVariant ? "active" : ""}" data-act="mouse-variant" data-idx="${vi}">${esc(String(v.label).replace(" (Officiel)", ""))}</button>`).join("")}</div>` : ""}
      </div>
    </div>`;
}

/** Profiles stored in the device itself. Editing stays a local draft until the explicit flash write. */
export function onboardPane(dev) {
  const id = dev.info.id;
  const did = domId(id);
  const ob = dev.onboard && dev.onboard.info;
  const profiles = arr(dev.onboard && dev.onboard.profiles);
  const presets = arr(dev.onboard && dev.onboard.button_presets).length ? dev.onboard.button_presets : arr(S.button_presets);
  if (!ob || !profiles.length) {
    return `<div class="muted">Cet appareil n'expose pas de profils embarqués modifiables : ses boutons gardent leur fonction d'usine.</div>`;
  }
  const d = getDraft(dev);
  const p = d.profile;
  const btns = p.buttons;
  const btnCount = Math.max(btns.length, num(ob.button_count, 5));
  const isMouse = dev.info.kind === "mouse";
  if (!isExpert() || !ob.writable) {
    return `
      <div class="${isMouse ? "onboard" : ""}">
        ${isMouse ? mouseStage(dev, btns, btnCount) : ""}
        <div class="list">
          ${profiles.map((pr, idx) => `
            <div class="list-row ${pr.slot === ob.active_profile ? "active" : ""}">
              <div class="grow"><strong>${esc(pr.name || `Profil ${num(pr.slot, idx + 1)}`)}</strong><div class="muted small">${arr(pr.dpi_stages).map((v) => num(v)).join(" / ")}${arr(pr.dpi_stages).length ? " DPI · " : ""}${pr.report_rate_hz ? fmtHz(num(pr.report_rate_hz)) : ""}</div></div>
              ${pr.slot === ob.active_profile ? `<span class="muted small">Actif</span>` : `<button type="button" class="btn btn-sm btn-secondary" data-act="ob-activate" data-id="${esc(id)}" data-slot="${num(pr.slot)}">Activer</button>`}
            </div>`).join("")}
          ${ob.writable ? advancedHint("La modification des boutons et l'écriture des profils et macros se font en mode Expert.") : ""}
        </div>
      </div>`;
  }
  const sel = Math.min(local.btnSel[id] || 0, btnCount - 1);
  const cur = btns[sel] || { hex: "", label: "Standard" };
  const known = presets.some((bp) => bp.hex === cur.hex);
  const profSeg = profiles.map((pr, idx) => [idx, `Profil ${num(pr.slot, idx + 1)}${pr.slot === ob.active_profile ? " (actif)" : ""}`]);
  return `
    <div class="onboard">
      ${mouseStage(dev, btns, btnCount)}
      <div class="stack gap-4">
        <div class="row-between">
          ${seg(profSeg, d.idx, "ob-prof-sel", { id })}
          ${p.slot === ob.active_profile ? "" : `<button type="button" class="btn btn-sm btn-secondary" data-act="ob-activate" data-id="${esc(id)}" data-slot="${num(p.slot)}">Activer ce profil</button>`}
        </div>
        ${p.crc_valid === false ? `<div class="small txt-amber">Ce profil semble abîmé : relis la souris avant d'écrire.</div>` : ""}
        <div>
          ${settingRow(
            `<select class="og-select auto" data-change="mbtn-sel" data-id="${esc(id)}" aria-label="Bouton">${Array.from({ length: btnCount }, (_, b) => `<option value="${b}" ${b === sel ? "selected" : ""}>${esc(BTN_NAMES[b] || `Bouton M${b + 1}`)}</option>`).join("")}</select>`,
            `<select id="btn-${did}-${sel}" class="og-select auto" data-change="draft-btn" data-id="${esc(id)}" data-btn="${sel}" aria-label="Fonction du bouton">
              ${!known ? `<option value="${esc(cur.hex)}" selected>${esc(cur.label)}</option>` : ""}
              ${presets.map((bp) => `<option value="${esc(bp.hex)}" ${bp.hex === cur.hex ? "selected" : ""}>${esc(bp.label)}</option>`).join("")}
            </select>`)}
          ${settingRow("Fréquence", seg([125, 250, 500, 1000].map((hz) => [hz, fmtHz(hz)]), p.report_rate_hz, "draft-hz", { id }))}
          ${ob.macros_supported ? settingRow(`Macro sur M${sel + 1}`, `
            <select id="macro-preset-${did}" class="og-select auto">${Object.entries(MACRO_PRESETS).map(([k, v]) => `<option value="${k}">${esc(v.label)}</option>`).join("")}</select>
            <button type="button" class="btn btn-secondary btn-sm" data-act="ob-flash-macro" data-id="${esc(id)}">Écrire la macro</button>`, { forId: `macro-preset-${did}` }) : ""}
        </div>
        <div>
          <div class="field-label mb-6">Paliers DPI</div>
          <div class="dpi-stages">
            ${p.dpi_stages.map((v, st) => `
              <div class="dpi-stage">
                <button type="button" class="dpi-stage-pick" data-act="ob-test-stage" data-id="${esc(id)}" data-stage="${st}" title="Essayer ce palier">Palier ${st + 1}</button>
                <label class="dpi-stage-val"><input type="number" min="100" max="32000" step="50" value="${num(v)}" data-input="draft-touch" data-change="draft-stage-dpi" data-id="${esc(id)}" data-stage="${st}" aria-label="DPI du palier ${st + 1}" /></label>
                <label class="dpi-stage-def"><input type="radio" class="accent-cyan-ctl" name="def-dpi-${did}" value="${st}" ${num(p.default_dpi_idx) === st ? "checked" : ""} data-change="draft-def-dpi" data-id="${esc(id)}" />Départ</label>
              </div>`).join("")}
          </div>
        </div>
      </div>
    </div>
    <div class="panel-foot">
      <span class="muted small grow">${d.dirty ? "Modifications non écrites dans la souris." : "Change un réglage, puis écris-le dans la souris."}</span>
      <button type="button" class="btn btn-ghost" data-act="ob-reload" data-id="${esc(id)}" ${d.dirty ? "" : "disabled"}>Annuler les modifications</button>
      <button type="button" class="btn btn-primary" data-act="ob-flash" data-id="${esc(id)}" ${d.dirty ? "" : "disabled"}>Écrire dans la souris</button>
    </div>`;
}
