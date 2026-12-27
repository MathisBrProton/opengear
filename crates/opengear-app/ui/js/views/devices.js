import { ICONS, arr, cssVar, domId, esc, fmtHz, num, plural } from "../utils.js";
import { S, deviceById, devicesList, getEq, headsetImage, isExpert, local } from "../state.js";
import { advancedHint, batteryBadge, deviceFans, deviceSettings, deviceVisual, emptyState, masterItem, pageHeader, paneTabs, seg, settingRow, sliderRow } from "../components.js";
import { onboardPane } from "./input.js";

export function viewDevices() {
  const devs = devicesList();
  const header = pageHeader("Appareils", { actions: `<button type="button" class="btn btn-sm btn-ghost" data-act="rescan">${ICONS.refresh}Rechercher</button>` });
  if (!devs.length) {
    return `${header}<div class="page-body">${emptyState("Aucun appareil détecté", "Branche ton clavier, ta souris, ton casque ou le récepteur sans fil : OpenGear les détecte automatiquement.", `<button type="button" class="btn btn-primary" data-act="rescan">Relancer la recherche</button>`)}</div>`;
  }
  if (!devs.some((d) => d.key === local.deviceKey)) local.deviceKey = devs[0].key;
  const d = devs.find((x) => x.key === local.deviceKey);
  return `
    ${header}
    <div class="page-body split">
      <nav class="master" aria-label="Liste des appareils" data-scroll="dev-list">
        ${devs.map((x) => masterItem({
          act: "select-device", data: { key: x.key }, active: x === d, icon: x.icon, name: x.name, sub: esc(x.type),
          meta: x.battery != null ? `${num(x.battery)} %` : "",
        })).join("")}
      </nav>
      ${devicePanel(d)}
    </div>`;
}

export function infoTable(rows) {
  const r = rows.filter((x) => x && x[1] != null && x[1] !== "");
  return r.length ? `<dl class="facts">${r.map(([k, v, mono]) => `<div><dt>${esc(k)}</dt><dd class="${mono ? "mono selectable" : ""}">${esc(v)}</dd></div>`).join("")}</dl>` : "";
}

const GROUPS = [["Général", ["general"]], ["Performances", ["performance"]], ["Touches", ["input"]], ["Son", ["audio"]], ["Voyants", ["lighting"]], ["Énergie", ["power"]]];

/** What a device can do decides its sections: nothing here is tied to a brand or a model. */
function devicePanel(d) {
  const dev = deviceById(d.deviceId);
  const kind = dev.info.kind;
  const id = dev.info.id;
  const ob = dev.onboard && arr(dev.onboard.profiles).length;
  const panes = [
    ["settings", "Réglages", settingsPane(dev)],
    ob ? ["memory", "Mémoire interne", onboardPane(dev)] : null,
    dev.equalizer ? ["eq", "Égaliseur", eqPane(dev)] : null,
    dev.cooling && kind !== "motherboard" ? ["fans", "Ventilateurs", deviceFans(id)] : null,
    ["info", "Informations", infoPane(d, dev)],
  ].filter((p) => p && p[2]);
  const pane = panes.find(([k]) => k === local.devicePane) || panes[0];
  const esports = arr(dev.specs).some((sp) => sp.label === "Interrupteur tournoi" && sp.value === "Activé");
  const jump = (label, tab, sub) => `<button type="button" class="btn btn-sm btn-ghost" data-act="nav" data-tab="${tab}" data-sub="${sub}" data-device="${esc(id)}">${label}${ICONS.chev}</button>`;
  return `
    <section class="card panel" aria-label="${esc(d.name)}">
      <div class="dev-head">
        <div class="dev-photo">${deviceVisual(d)}</div>
        <div class="grow">
          <h2 class="dev-title">${esc(d.name)}</h2>
          <div class="row muted small">
            <span>${esc(d.vendor)}</span>
            <span class="pill ${d.status.cls}"><span class="dot"></span>${esc(d.status.label)}</span>
            ${d.battery != null ? batteryBadge(d.battery, d.charging, d.batteryHours) : ""}
            ${esports ? `<span class="pill amber"><span class="dot"></span>Interrupteur tournoi activé</span>` : ""}
          </div>
        </div>
        ${dev.lighting ? jump("Éclairage", "lighting", "devices") : ""}
        ${dev.curves || (dev.cooling && kind === "motherboard") ? jump("Ventilation", "performance", "cooling") : ""}
      </div>
      ${panes.length > 1 ? paneTabs("devicePane", panes.map(([k, l]) => [k, l]), pane[0]) : ""}
      <div class="panel-scroll" data-scroll="dev-${esc(id)}-${pane[0]}">${pane[2]}</div>
    </section>`;
}

function settingsPane(dev) {
  const id = dev.info.id;
  // Lighting settings live with the effects, in Éclairage, when the device has any.
  const groups = GROUPS
    .filter(([, sec]) => !(dev.lighting && sec[0] === "lighting"))
    .map(([label, sec]) => [label, deviceSettings(id, sec)])
    .filter(([, html]) => html);
  if (dev.info.kind === "headset") groups.push(["Volume Windows", windowsVolume()]);
  const cols = groups
    .filter(([, html]) => html)
    .map(([label, html]) => `<section class="set-group">${groups.length > 1 ? `<h3 class="set-group-title">${label}</h3>` : ""}${html}</section>`)
    .join("");
  const hidden = !isExpert() && arr(dev.settings).some((s) => s.level === "expert");
  if (!dev.pointer && !cols) return "";
  return `${dev.pointer ? pointerBlock(dev) : ""}${cols ? `<div class="set-columns">${cols}</div>` : ""}${hidden ? advancedHint("Des réglages avancés sont masqués en mode Simple.") : ""}`;
}

function pointerBlock(dev) {
  const id = dev.info.id;
  const did = domId(id);
  const dpi = dev.pointer;
  const ex = isExpert();
  const stages = arr(dpi.stages);
  const active = dpi.active_stage != null ? num(dpi.active_stage) : 0;
  const lo = num(dpi.min_dpi, 100);
  const hi = num(dpi.max_dpi, 25600);
  const free = dpi.max_dpi > 0;
  const slider = (label, sid, value) => sliderRow(label, { id: sid, min: lo, max: hi, step: num(dpi.step_dpi, 50) || 50, value, input: "label", change: "ptr-dpi-slider", data: { device: id, fmt: "dpi" }, display: `${value} DPI` });
  const presets = free ? [400, 800, 1200, 1600, 3200, 6400].filter((v) => v >= lo && v <= hi) : [];
  // Stages are the device's own model (its DPI button cycles through them): when it has some,
  // they are the one place to set sensitivity; free DPI stays an Expert refinement.
  return `
    <section class="set-group pointer-block">
      <h3 class="set-group-title">Sensibilité</h3>
      ${stages.length ? `
        <div class="dpi-stages" role="group" aria-label="Paliers de sensibilité">
          ${stages.map((v, s) => `
            <div class="dpi-stage ${active === s ? "active" : ""}">
              <button type="button" class="dpi-stage-pick" data-act="ptr-stage" data-id="${esc(id)}" data-stage="${s}" aria-pressed="${active === s}">Palier ${s + 1}${active === s ? " · actif" : ""}</button>
              <label class="dpi-stage-val"><input type="number" min="100" max="30000" step="50" value="${num(v)}" id="pstage-${did}-${s}" data-change="ptr-stage-input" data-id="${esc(id)}" data-stage="${s}" aria-label="DPI du palier ${s + 1}" /><span>DPI</span></label>
            </div>`).join("")}
        </div>` : presets.length ? `<div>${seg(presets.map((v) => [v, String(v)]), num(dpi.dpi_x), "ptr-dpi", { id })}</div>` : ""}
      ${(ex || !stages.length) && free ? `
        <div class="set-grid mt-8">
          ${slider(ex && dpi.independent_xy ? "Horizontal (X)" : "Sensibilité libre", `pdpi-${did}`, num(dpi.dpi_x, 800))}
          ${ex && dpi.independent_xy ? slider("Vertical (Y)", `pdpiy-${did}`, num(dpi.dpi_y, dpi.dpi_x)) : ""}
        </div>` : ""}
      ${dpi.supports_lod ? settingRow("Distance de décollage", seg([["Low", "Basse"], ["Medium", "Moyenne"], ["High", "Haute"]], dpi.lod, "ptr-lod", { id })) : ""}
    </section>`;
}

function eqPane(dev) {
  const id = dev.info.id;
  const eq = dev.equalizer;
  const e = getEq(dev);
  const freqs = arr(eq.frequencies_hz).length ? eq.frequencies_hz : [114, 398, 1000, 4999, 9999];
  const fmtF = (f) => (f >= 1000 ? `${(f / 1000).toFixed(f % 1000 ? 1 : 0)} kHz` : `${f} Hz`);
  const same = (g) => arr(g).every((v, b) => num(v) === num(e.gains[b]));
  return `
    <div class="eq-pane">
      <div class="row-between">
        <div class="row">${arr(eq.presets).map((p) => `<button type="button" class="chip ${same(p.gains_db) ? "active" : ""}" data-act="eq-preset" data-id="${esc(id)}" data-preset="${esc(p.id)}">${esc(p.name)}</button>`).join("")}</div>
        <div class="row">
          <button type="button" class="btn btn-sm btn-ghost" data-act="eq-reset" data-id="${esc(id)}">Remettre à plat</button>
          <button type="button" class="btn btn-sm btn-primary" data-act="eq-apply" data-id="${esc(id)}">Appliquer au casque</button>
        </div>
      </div>
      <svg class="eq-graph" data-eq-svg="${esc(id)}" role="img" aria-label="Courbe de l'égaliseur"></svg>
      <div class="eq-faders">
        ${freqs.slice(0, 5).map((f, b) => `
          <div class="eq-band">
            <span class="eq-db" id="eq-db-${domId(id)}-${b}">${num(e.gains[b]) > 0 ? "+" : ""}${num(e.gains[b])} dB</span>
            <div class="eq-vslider-wrap"><input type="range" class="eq-vslider" min="-12" max="12" step="1" value="${num(e.gains[b])}" data-input="eq-band" data-id="${esc(id)}" data-band="${b}" aria-label="${esc(fmtF(f))}" /></div>
            <span class="eq-freq">${esc(fmtF(f))}</span>
          </div>`).join("")}
      </div>
    </div>`;
}

function infoPane(d, dev) {
  const ex = isExpert();
  const pm = dev.battery_model;
  const rrHz = dev.pointer && dev.pointer.report_rate_hz;
  const kind = dev.info.kind;
  const hi = kind === "headset" ? headsetImage() : null;
  const bv = kind === "headset" ? arr(S.local_assets.blue_voice_presets) : [];
  return `
    ${infoTable([
      ["Fabricant", dev.info.vendor],
      ["Connexion", { usb: "USB", wireless: "Sans fil", bluetooth: "Bluetooth", internal: "Interne" }[dev.info.connection]],
      ["Firmware", dev.info.firmware, true],
      pm ? ["Autonomie estimée", `≈ ${num(pm.estimated_hours).toFixed(1)} h à ${fmtHz(num(rrHz, 1000))}`]
        : d.batteryHours != null && !d.charging ? ["Autonomie estimée", `≈ ${num(d.batteryHours)} heures`] : null,
      ex && pm ? ["Consommation", `Capteur ${num(pm.sensor_mw).toFixed(2)} · contrôleur ${num(pm.mcu_mw).toFixed(2)} · radio ${num(pm.radio_mw).toFixed(2)} mW`] : null,
      ex && pm ? ["Capacité de la batterie", `${Math.round(num(pm.capacity_mwh))} mWh`] : null,
      ...arr(dev.specs).filter((sp) => ex || !sp.expert).map((sp) => [sp.label, sp.value, !!sp.mono]),
      ex ? ["Identifiant", dev.info.id, true] : null,
    ])}
    ${hi && hi.variants.length > 1 ? settingRow("Apparence du casque", hi.variants.map((v, vi) => `<button type="button" class="variant-chip ${vi === local.selectedHeadsetVariant ? "active" : ""}" data-act="headset-variant" data-idx="${vi}">${esc(String(v.label).replace("PRO X ", ""))}</button>`).join("")) : ""}
    ${ex && bv.length ? `<div class="set-help mt-12">Les filtres micro Blue VO!CE et le son surround DTS sont des traitements Windows du pilote Logitech, pas des réglages du casque : OpenGear ne les pilote pas. ${plural(bv.length, "préréglage Blue VO!CE trouvé", "préréglages Blue VO!CE trouvés")} sur ce PC.</div>` : ""}`;
}

/** Default Windows output / microphone: volume and mute. */
function windowsVolume() {
  const au = S.telemetry.audio || { available: false };
  if (!au.available && au.output_volume_pct == null) return "";
  const line = (label, sid, mic, value, muted, on, off) => settingRow(label, `
    <input type="range" class="og-range" id="${sid}" min="0" max="100" value="${value}" data-input="label" data-change="wa-vol" data-mic="${mic}" data-fmt="pct100" data-label="${sid}-val" />
    <span class="val" id="${sid}-val">${value} %</span>
    <button type="button" class="btn btn-sm ${muted ? "btn-danger" : "btn-ghost"}" data-act="wa-mute" data-mic="${mic}" aria-pressed="${!!muted}">${muted ? on : off}</button>`, { forId: sid });
  return `
    ${line("Sortie", "wa-out", "0", num(au.output_volume_pct, 50), au.output_muted, "Rétablir", "Couper")}
    ${au.mic_available ? line("Microphone", "wa-mic", "1", num(au.mic_volume_pct, 80), au.mic_muted, "Rétablir", "Couper") : ""}`;
}

export function renderEqSvg(id) {
  const did = domId(id);
  const svg = document.querySelector(`[data-eq-svg="${CSS.escape(id)}"]`);
  const e = local.eqDrafts[id];
  if (!svg || !e) return;
  const W = svg.clientWidth || 560, H = svg.clientHeight || 108, padX = 48, midY = H / 2;
  svg.setAttribute("viewBox", `0 0 ${W} ${H}`);
  const g = [0, 1, 2, 3, 4].map((b) => num(e.gains[b]));
  const xs = g.map((_, b) => padX + (b / 4) * (W - padX * 2));
  const ys = g.map((db) => midY - (db / 12) * (H * 0.38));
  let d = `M ${xs[0]},${ys[0]}`;
  for (let b = 0; b < 4; b++) d += ` Q ${xs[b]},${ys[b]} ${(xs[b] + xs[b + 1]) / 2},${(ys[b] + ys[b + 1]) / 2}`;
  d += ` T ${xs[4]},${ys[4]}`;
  const line = cssVar("--accent", "#EDEDEF");
  const muted = cssVar("--text-3", "#8592AB");
  svg.innerHTML = `
    <defs><linearGradient id="eqg${did}" x1="0" y1="0" x2="0" y2="1"><stop offset="0%" stop-color="${line}" stop-opacity="0.14"/><stop offset="100%" stop-color="${line}" stop-opacity="0.02"/></linearGradient></defs>
    <line x1="12" y1="${midY}" x2="${W - 12}" y2="${midY}" stroke="rgba(255,255,255,0.12)" stroke-dasharray="4 4"/>
    <text x="14" y="16" fill="${muted}" font-size="11">+12 dB</text>
    <text x="14" y="${midY - 4}" fill="${muted}" font-size="11">0 dB</text>
    <text x="14" y="${H - 8}" fill="${muted}" font-size="11">-12 dB</text>
    <path d="${d} L ${xs[4]},${H} L ${xs[0]},${H} Z" fill="url(#eqg${did})"/>
    <path d="${d}" fill="none" stroke="${line}" stroke-width="2.6" stroke-linecap="round"/>
    ${xs.map((x, b) => `<circle cx="${x}" cy="${ys[b]}" r="4.5" fill="${line}" stroke="#0f0f11" stroke-width="2"/>`).join("")}`;
}
