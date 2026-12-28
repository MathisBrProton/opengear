import { ICONS, POLICIES, arr, clamp, clone, cssVar, domId, esc, num } from "../utils.js";
import { t } from "../i18n.js";
import { S, curveDevice, deviceById, isExpert, local } from "../state.js";
import { advancedHint, coolingDeviceIds, deviceSettings, emptyState, masterItem, pageHeader, seg, sensorChips, sliderRow, subtabs, switchRow, telemetryChartsHtml } from "../components.js";

export function viewPerformance() {
  const items = [
    { id: "cooling", label: "Ventilation" },
    { id: "monitor", label: "Suivi en direct" },
    { id: "power", label: "Alimentation" },
  ];
  const cur = items.some((x) => x.id === local.sub.performance) ? local.sub.performance : "cooling";
  const body = cur === "power" ? viewPower() : cur === "monitor" ? viewMonitor() : viewCooling();
  return `${pageHeader("Performances", { tabs: subtabs("performance", items, cur) })}${body}`;
}

function viewMonitor() {
  return `
    <div class="page-body monitor-body">
      <div class="sensor-chip-row" id="cool-live" aria-label="Températures et vitesses en direct">${sensorChips(S.telemetry)}</div>
      ${telemetryChartsHtml()}
    </div>`;
}

function viewPower() {
  const tel = S.telemetry || {};
  const gpu = tel.gpu || {};
  const sensors = tel.sensors || {};
  const sp = S.system_prefs || {};
  const fact = (label, value) => `<div class="list-row"><span class="muted">${label}</span><strong>${value}</strong></div>`;
  return `
    <div class="page-body grid-2" data-scroll="power">
      ${!S.power_plans.length
        ? emptyState("Aucun mode d'alimentation trouvé", "Windows n'a renvoyé aucun mode d'alimentation.")
        : `
        <section class="card">
          <div class="panel-head"><div><h2 class="card-title">Mode d'alimentation Windows</h2><div class="card-desc">Choisis le compromis entre performances et consommation.</div></div></div>
          <div class="list">
            ${S.power_plans.map((p) => `
              <div class="list-row ${p.active ? "active" : ""}">
                <span class="grow">${esc(p.name)}</span>
                ${p.active ? `<span class="muted small">Actif</span>` : `<button type="button" class="btn btn-sm btn-secondary" data-act="power-plan" data-guid="${esc(p.guid)}">Activer</button>`}
              </div>`).join("")}
          </div>
        </section>`}
      ${S.is_laptop || (S.laptop_battery && S.laptop_battery.present) ? cardLaptopPower() : `
        <section class="card">
          <div class="panel-head">
            <div><h2 class="card-title">Consommation et mise en veille</h2></div>
            <button type="button" class="btn btn-sm btn-ghost" data-act="nav" data-tab="system" data-sub="prefs">Modifier</button>
          </div>
          <div class="list">
            ${fact("Processeur", `${Math.round(num(tel.cpu_usage_pct))} %${sensors.cpu_temp_c != null ? ` · ${Math.round(num(sensors.cpu_temp_c))} °C` : ""}`)}
            ${fact("Carte graphique", gpu.available && gpu.power_watts != null ? `${Math.round(num(gpu.power_watts))} W` : gpu.available && gpu.temp_c != null ? `${Math.round(num(gpu.temp_c))} °C` : "—")}
            ${fact("Éclairage coupé au verrouillage", sp.lights_off_on_lock !== false ? "Oui" : "Non")}
            ${fact("Éclairage coupé après inactivité", num(sp.idle_lights_off_min) > 0 ? `${num(sp.idle_lights_off_min)} min` : "Jamais")}
          </div>
        </section>`}
    </div>`;
}

function cardLaptopPower() {
  const b = S.laptop_battery || {};
  const pwrText = b.power_watts != null ? `${b.power_watts > 0 ? "+" : ""}${num(b.power_watts).toFixed(1)} W` : b.ac_online ? "Sur secteur" : "Sur batterie";
  return `
    <section class="card">
      <div class="panel-head">
        <div>
          <h2 class="card-title">Batterie et écran</h2>
          <div class="card-desc">${b.present ? `Batterie ${num(b.percent)} % · ${pwrText}${b.health_pct != null ? ` · Santé ${num(b.health_pct).toFixed(0)} %` : ""}${b.cycle_count != null ? ` · ${num(b.cycle_count)} cycles` : ""}` : "Gestion de l'écran intégré"}</div>
        </div>
        ${b.present ? `<span class="pill ${b.ac_online ? "emerald" : "amber"}"><span class="dot"></span>${b.ac_online ? "Secteur" : "Batterie"}</span>` : ""}
      </div>
      ${arr(S.device_list).map((d) => deviceSettings(d.info.id, ["power"])).join("")}
      ${b.present ? switchRow(!!S.system_prefs.laptop_auto_battery_saver, "Économie automatique sur batterie", "laptop-auto-bat", {}, { help: "Écran à 60 Hz, profil silencieux et clavier éteint quand c'est possible ; restauré sur secteur." }) : ""}
    </section>`;
}

const DEFAULT_SW_CURVE = () => ([
  { temp_c: 30, duty_pct: 25 }, { temp_c: 40, duty_pct: 30 },
  { temp_c: 50, duty_pct: 40 }, { temp_c: 60, duty_pct: 50 },
  { temp_c: 70, duty_pct: 65 }, { temp_c: 78, duty_pct: 80 },
  { temp_c: 85, duty_pct: 95 }, { temp_c: 92, duty_pct: 100 },
]);

function normTempSource(src) {
  if (src === "GpuLive") return "GpuEdge";
  if (src === "MixCpuGpu") return "MaxCpuGpu";
  return src || "Cpu";
}

function normSwSource(src) {
  const map = { cpu_bios: "Cpu", cpu: "Cpu", gpu_edge: "GpuEdge", gpu_hotspot: "GpuHotspot", nvme: "Nvme", max_cpu_gpu: "MaxCpuGpu", avg_cpu_gpu: "AvgCpuGpu", max_all: "MaxAll", custom_mix: "CustomMix" };
  return map[src] || normTempSource(src);
}

/** Motherboard whose fan headers are driven directly (a board driven through its BIOS has curves). */
const hasDirectBoard = () => arr(S && S.device_list).some((d) => d.info.kind === "motherboard" && d.cooling && !d.curves);

/** Every controllable `Cooling` fan across devices. The fans of a board driven through its BIOS are left out when direct control or the BIOS curves already show them. */
export function unifiedCoolingFans() {
  const shownElsewhere = hasDirectBoard() || !!curveDevice();
  const out = [];
  coolingDeviceIds().forEach((devId) => {
    const d = deviceById(devId);
    if (d && d.info.kind === "motherboard" && d.curves && shownElsewhere) return;
    const live = S && S.telemetry && S.telemetry.device_fans && S.telemetry.device_fans[devId];
    const c = live || (d && d.cooling);
    if (!d || !c) return;
    arr(c.fans).forEach((f) => {
      out.push({
        key: `${devId}::${f.id}`,
        deviceId: devId,
        deviceName: d.info.model,
        kind: d.info.kind,
        fan: f,
      });
    });
  });
  return out;
}

// Ready-made curves (same 8 temperatures as the default one). The floor of the fan always applies.
export const CURVE_PRESETS = [
  ["quiet", "Silencieuse", [25, 25, 30, 40, 55, 75, 95, 100]],
  ["balanced", "Équilibrée", [25, 30, 40, 50, 65, 80, 95, 100]],
  ["cool", "Fraîche", [35, 45, 55, 70, 85, 95, 100, 100]],
];
export const presetCurve = (id, floor) => DEFAULT_SW_CURVE().map((p, i) => ({ temp_c: p.temp_c, duty_pct: Math.max(floor, CURVE_PRESETS.find(([x]) => x === id)[2][i]) }));

export function getSwFanDraft(entry) {
  const key = entry.key;
  if (!local.fanRuleDrafts[key]) local.fanRuleDrafts[key] = savedFanRule(entry);
  return local.fanRuleDrafts[key];
}

/** The rule being edited is not the one the fan follows. */
export const fanRuleDirty = (entry) => JSON.stringify(getSwFanDraft(entry)) !== JSON.stringify(savedFanRule(entry));

/** Rule the fan follows right now. */
export function savedFanRule(entry) {
  const key = entry.key;
  const saved = (S && S.config && S.config.profile && S.config.profile.fan_rules && S.config.profile.fan_rules[key]) || null;
  const floor = num(entry.fan.min_pct, 30);
  const mode = saved
    ? String(saved.mode || "auto").toLowerCase()
    : entry.fan.manual_pct != null ? "fixed" : "auto";
  return {
    mode,
    fixed_pct: clamp(num(saved && saved.fixed_pct, num(entry.fan.manual_pct, Math.max(60, floor))), floor, 100),
    source: normSwSource(saved ? saved.source : "Cpu"),
    custom_mix: saved && saved.custom_mix ? clone(saved.custom_mix) : { op: "max", a: "cpu", b: "gpu_edge" },
    curve: arr(saved && saved.curve).length === 8 ? clone(saved.curve) : DEFAULT_SW_CURVE(),
    hysteresis_c: num(saved && saved.hysteresis_c, 3),
    smoothing_secs: num(saved && saved.smoothing_secs, 2),
    ramp_pct_per_sec: num(saved && saved.ramp_pct_per_sec, 0),
    mix_source: normSwSource(saved ? saved.mix_source : "GpuEdge"),
    mix_custom: saved && saved.mix_custom ? clone(saved.mix_custom) : { op: "max", a: "cpu", b: "gpu_edge" },
    mix_curve: arr(saved && saved.mix_curve).length === 8 ? clone(saved.mix_curve) : DEFAULT_SW_CURVE(),
    mix_op: String((saved && saved.mix_op) || "max").toLowerCase(),
  };
}

function tempSourceOptions(selected, includeBios = false) {
  const cur = includeBios ? normTempSource(selected) : normSwSource(selected);
  const items = [
    ...(includeBios ? [["CpuBios", "Processeur (régulation BIOS)"]] : [["Cpu", "Processeur (CPU)"]]),
    ["GpuEdge", "Carte graphique (cœur)"],
    ["GpuHotspot", "Carte graphique (point chaud)"],
    ["Nvme", "SSD NVMe"],
    ["MaxCpuGpu", "Max CPU / GPU"],
    ["AvgCpuGpu", "Moyenne CPU + GPU"],
    ["MaxAll", "Max global (CPU / GPU / NVMe)"],
    ["CustomMix", "Source composée personnalisée…"],
  ];
  return items.map(([v, lbl]) => `<option value="${v}" ${cur === v ? "selected" : ""}>${lbl}</option>`).join("");
}

function customMixRow(mix, actChange, extraData) {
  const m = mix || { op: "max", a: "cpu", b: "gpu_edge" };
  const op = String(m.op || "max").toLowerCase();
  const mixA = String(m.a || m.sensor_a || "cpu").toLowerCase();
  const mixB = String(m.b || m.sensor_b || "gpu_edge").toLowerCase();
  const sensors = [
    ["cpu", "Processeur"],
    ["gpu_edge", "GPU cœur"],
    ["gpu_hotspot", "GPU point chaud"],
    ["nvme", "SSD NVMe"],
    ["motherboard", "Carte mère"],
  ];
  const attrs = Object.entries(extraData).map(([k, v]) => `data-${k}="${esc(v)}"`).join(" ");
  return `
    <div class="row gap-2">
      <select class="og-select auto" data-change="${actChange}" data-part="op" ${attrs} aria-label="Opération thermique">
        <option value="max" ${op === "max" ? "selected" : ""}>Max(A, B)</option>
        <option value="avg" ${op === "avg" ? "selected" : ""}>Moyenne(A, B)</option>
        <option value="delta" ${op === "delta" ? "selected" : ""}>Écart |A − B|</option>
      </select>
      <select class="og-select auto" data-change="${actChange}" data-part="a" ${attrs} aria-label="Capteur A">${sensors.map(([id, lbl]) => `<option value="${id}" ${mixA === id ? "selected" : ""}>${lbl}</option>`).join("")}</select>
      <select class="og-select auto" data-change="${actChange}" data-part="b" ${attrs} aria-label="Capteur B">${sensors.map(([id, lbl]) => `<option value="${id}" ${mixB === id ? "selected" : ""}>${lbl}</option>`).join("")}</select>
    </div>`;
}

const rpmText = (f) => (f.rpm != null ? `${num(f.rpm)} tr/min` : "—");
const SW_MODES = { auto: "Auto (BIOS)", fixed: "Vitesse fixe", curve: "Courbe", mix: "Mix CPU + GPU" };

/** Compact slider of the parameter strip under a curve. */
const paramSlider = (label, opts) => `<div class="param">${sliderRow(label, opts)}</div>`;

/** Fan driven live by OpenGear (SuperIO, vendor service…). */
function fanDetail(active, sp) {
  const ex = isExpert();
  const draft = getSwFanDraft(active);
  const f = active.fan;
  const key = active.key;
  const floor = num(f.min_pct, 30);
  const cal = S.config.fan_calibrations && S.config.fan_calibrations[key];
  const calActive = sp.fan_calibration_active;
  const calBusy = !!(calActive && calActive.device_id === active.deviceId && calActive.fan_id === f.id);
  const byCurve = draft.mode === "curve" || draft.mode === "mix";
  const modeOpts = ex
    ? Object.entries(SW_MODES)
    : [["auto", SW_MODES.auto], ["fixed", SW_MODES.fixed], ...(byCurve ? [[draft.mode, draft.mode === "mix" ? "Mix (mode Expert)" : "Courbe (mode Expert)", true]] : [])];

  const dirty = fanRuleDirty(active);
  const others = unifiedCoolingFans().length > 1;
  const isMix = draft.mode === "mix";
  const editSub = isMix && local.selectedSwCurveIdx === 1 ? 1 : 0;
  const curve = editSub === 1 ? draft.mix_curve : draft.curve;
  const src = editSub === 1 ? draft.mix_source : draft.source;
  const custom = editSub === 1 ? draft.mix_custom : draft.custom_mix;
  const calInfo = cal
    ? [cal.min_spinning_pct != null ? `Démarrage ≥ ${cal.min_spinning_pct} %` : "", cal.max_rpm ? `max ${cal.max_rpm} tr/min` : "", cal.zero_rpm_supported ? "0 RPM OK" : ""].filter(Boolean).join(" · ")
    : "";

  let body;
  if (draft.mode === "fixed") {
    body = `
      <div class="panel-center">
        <div class="big-value" id="sw-fixed-${domId(key)}-val">${clamp(draft.fixed_pct, floor, 100)} %</div>
        <input type="range" class="og-range" id="sw-fixed-${domId(key)}" min="${floor}" max="100" value="${clamp(draft.fixed_pct, floor, 100)}" data-input="label" data-change="sw-fan-fixed" data-key="${esc(key)}" data-fmt="pct100" data-label="sw-fixed-${domId(key)}-val" aria-label="Vitesse manuelle" />
        <div class="muted small">Plancher de sécurité à ${floor} %. OpenGear rend les ventilateurs au BIOS à la fermeture, même après un plantage.</div>
      </div>`;
  } else if (byCurve && ex) {
    body = `
      <div class="curve-tools">
        ${isMix ? `${seg([[0, "Courbe A"], [1, "Courbe B"]], editSub, "sw-fan-sub")}${seg([["max", "Max(A, B)"], ["avg", "Moyenne(A, B)"]], draft.mix_op, "sw-fan-mix-op", { key })}` : ""}
        <label class="muted small" for="sw-fan-src">Température suivie</label>
        <select id="sw-fan-src" class="og-select auto" data-change="sw-fan-src" data-key="${esc(key)}" data-sub="${editSub}">${tempSourceOptions(src, false)}</select>
        ${src === "CustomMix" ? customMixRow(custom, "sw-fan-mix", { key, sub: String(editSub) }) : ""}
        <span class="spacer"></span>
        <div class="row" role="group" aria-label="Courbes prêtes à l'emploi">
          ${CURVE_PRESETS.map(([id, label]) => `<button type="button" class="chip chip-sm ${JSON.stringify(presetCurve(id, floor)) === JSON.stringify(curve) ? "active" : ""}" data-act="sw-curve-preset" data-key="${esc(key)}" data-sub="${editSub}" data-preset="${id}">${label}</button>`).join("")}
        </div>
      </div>
      <div class="curve-wrap"><svg id="sw-curve-svg" class="curve-svg" role="img" aria-label="Courbe logicielle de ventilation"></svg></div>
      <details class="curve-exact"><summary>Valeurs exactes</summary><div class="curve-pts" id="sw-curve-pts">${swCurvePointsHtml(curve, key, editSub)}</div></details>
      <div class="param-strip">
        ${paramSlider("Hystérésis", { id: "sw-fan-hyst", min: 0, max: 10, value: num(draft.hysteresis_c, 3), input: "label", change: "sw-fan-hyst", data: { key, fmt: "deg" }, display: `${num(draft.hysteresis_c, 3)} °C` })}
        ${paramSlider("Lissage", { id: "sw-fan-smooth", min: 0, max: 20, value: num(draft.smoothing_secs, 2), input: "label", change: "sw-fan-smooth", data: { key, fmt: "sec" }, display: num(draft.smoothing_secs, 2) ? `${num(draft.smoothing_secs, 2)} s` : "Instantané" })}
        ${paramSlider("Rampe max", { id: "sw-fan-ramp", min: 0, max: 50, step: 5, value: num(draft.ramp_pct_per_sec, 0), input: "label", change: "sw-fan-ramp", data: { key, fmt: "rate" }, display: num(draft.ramp_pct_per_sec, 0) ? `${num(draft.ramp_pct_per_sec, 0)} %/s` : "Instantané" })}
      </div>`;
  } else {
    body = `
      <div class="panel-center">
        ${f.rpm != null ? `<div><span class="big-value" data-fan-big="${esc(key)}">${num(f.rpm)}</span> <span class="big-unit">tr/min</span></div>` : ""}
        <div class="muted">${byCurve ? "Ce ventilateur suit une courbe, modifiable en mode Expert." : "Le BIOS règle ce ventilateur selon sa propre courbe."}</div>
        <div class="row justify-center">
          <span class="muted small">${byCurve ? "Changer de courbe" : "Prendre la main avec une courbe"}</span>
          ${CURVE_PRESETS.map(([id, label]) => `<button type="button" class="chip chip-sm ${byCurve && JSON.stringify(presetCurve(id, floor)) === JSON.stringify(draft.curve) ? "active" : ""}" data-act="sw-curve-preset" data-key="${esc(key)}" data-sub="0" data-preset="${id}">${label}</button>`).join("")}
        </div>
      </div>`;
  }
  return `
    <section class="card panel" aria-label="${esc(f.name)}">
      <div class="panel-head">
        <div>
          <input id="fan-name" class="title-input sm" value="${esc(f.name)}" placeholder="${esc(f.default_name || f.name)}" maxlength="32" aria-label="Nom du ventilateur" title="Clique pour renommer. Vide : nom d'origine." data-change="fan-rename" data-device="${esc(active.deviceId)}" data-fan="${esc(f.id)}" data-name="${esc(f.name)}" spellcheck="false" />
          <div class="card-desc">${esc(active.deviceName)} · ${f.manual_pct != null ? `piloté à ${num(f.manual_pct)} %` : "géré par le BIOS"}${calInfo ? ` · ${calInfo}` : ""}</div>
        </div>
        <div class="row">
          ${ex ? `<button type="button" class="btn btn-sm btn-ghost" data-act="sw-fan-calibrate" data-device="${esc(active.deviceId)}" data-fan="${esc(f.id)}" ${calActive ? "disabled" : ""}>${calBusy ? "Calibration…" : "Calibrer"}</button>` : ""}
          ${others && !dirty ? `<button type="button" class="btn btn-sm btn-ghost" data-act="sw-fan-copy" data-key="${esc(key)}" title="Donner ce réglage à d'autres ventilateurs">Copier vers…</button>` : ""}
          ${dirty ? `<button type="button" class="btn btn-sm btn-ghost" data-act="sw-fan-cancel" data-key="${esc(key)}">Annuler</button><button type="button" class="btn btn-sm btn-primary" data-act="sw-fan-apply" data-key="${esc(key)}">Appliquer</button>` : ""}
        </div>
      </div>
      <div>${seg(modeOpts, draft.mode, "sw-fan-mode", { key })}</div>
      ${body}
    </section>`;
}

/** Fan curve stored in the motherboard firmware. */
function biosDetail(cd, ch) {
  const crv = cd.curves;
  const cdId = cd.info.id;
  const ex = isExpert();
  const pols = ex
    ? POLICIES
    : [...POLICIES.filter(([id]) => id !== "Manual"), ...(ch.policy === "Manual" ? [["Manual", "Courbe perso.", true]] : [])];
  const curSrc = normTempSource(ch.source);
  const pumpPreset = (preset, label, title) => `<button type="button" class="btn btn-sm btn-secondary" data-act="sl3-preset" data-device="${esc(cdId)}" data-preset="${preset}" title="${title}">${label}</button>`;
  return `
    <section class="card panel" aria-label="${esc(ch.label)}">
      <div class="panel-head">
        <div>
          <input id="fan-name" class="title-input sm" value="${esc(ch.label)}" placeholder="${esc(ch.default_name || ch.label)}" maxlength="32" aria-label="Nom du ventilateur" title="Clique pour renommer. Vide : nom d'origine." data-change="fan-rename" data-device="${esc(cdId)}" data-fan="${esc(ch.fan)}" data-name="${esc(ch.label)}" spellcheck="false" />
          <div class="card-desc">Enregistré dans le BIOS : reste actif quand OpenGear est fermé.${ch.is_pump ? " La pompe ne descend jamais sous 45 %." : ""}</div>
        </div>
        <div class="row">
          ${ex && crv.available ? `<button type="button" class="btn btn-sm btn-ghost" data-act="cool-read-bios" data-device="${esc(cdId)}">Relire le BIOS</button>` : ""}
          <button type="button" class="btn btn-sm btn-primary" data-act="cool-apply" data-device="${esc(cdId)}">Appliquer à la carte mère</button>
        </div>
      </div>
      <div class="row-between">
        ${seg(pols, ch.policy, "cool-pol", { device: cdId })}
        ${ch.is_pump ? `<div class="row" role="group" aria-label="Préréglages de la pompe">${pumpPreset("ultra_silent", "Silence", "45–95 %")}${pumpPreset("default", "Équilibré", "55–100 %")}${pumpPreset("max_perf", "Performance", "75–100 %")}</div>` : ""}
      </div>
      ${ex ? `
        <div class="curve-tools">
          <label class="muted small" for="cool-src">Température suivie</label>
          <select id="cool-src" class="og-select auto" data-change="cool-src" data-device="${esc(cdId)}">${tempSourceOptions(curSrc, true)}</select>
          ${curSrc === "CustomMix" ? customMixRow(ch.custom_mix, "cool-mix", { device: cdId }) : ""}
        </div>
        <div class="curve-wrap"><svg id="fan-curve-svg" class="curve-svg" role="img" aria-label="Courbe de ventilation"></svg></div>
        <details class="curve-exact"><summary>Valeurs exactes</summary><div class="curve-pts" id="curve-pts">${curvePointsHtml(ch, cdId)}</div></details>
        <div class="param-strip">
          ${paramSlider("Hystérésis", { id: "cool-hyst", min: 0, max: 10, value: num(ch.hysteresis_c, 3), input: "label", change: "cool-hyst", data: { device: cdId, fmt: "deg" }, display: `${num(ch.hysteresis_c, 3)} °C` })}
          ${paramSlider("Lissage", { id: "cool-smooth", min: 0, max: 20, value: num(ch.smoothing_secs, 0), input: "label", change: "cool-smooth", data: { device: cdId, fmt: "sec" }, display: num(ch.smoothing_secs, 0) ? `${num(ch.smoothing_secs, 0)} s` : "Instantané" })}
        </div>` : `<div class="panel-center muted">${ch.policy === "Manual" ? "Courbe personnalisée · modifiable en mode Expert" : "La carte mère applique la courbe de ce mode."}</div>`}
    </section>`;
}

function swCurvePointsHtml(curve, fanKey, subIdx) {
  return curvePointsHtmlWith(curve, "sw-curve-pt", { key: fanKey, sub: subIdx });
}

function missingPawnIoNote(sp) {
  if (S.is_laptop || hasDirectBoard()) return "";
  return `
    <div class="note" title="Installe PawnIO et lance OpenGear en administrateur pour piloter directement tous les ventilateurs PWM de la carte mère.">
      <div class="mb-6">${sp.is_admin ? (sp.pawnio_ready ? "Aucune puce SuperIO supportée" : "Contrôle direct : pilote PawnIO absent") : "Contrôle direct : administrateur requis"}</div>
      ${!sp.pawnio_ready ? `<button type="button" class="btn btn-sm btn-secondary" data-act="pawnio-install">Installer / réparer PawnIO</button>` : ""}
    </div>`;
}

function viewCooling() {
  const sp = S.system_prefs || {};
  const cd = curveDevice();
  const ex = isExpert();
  const fans = unifiedCoolingFans();

  if (!cd && !fans.length) {
    return `
      <div class="page-body stack gap-4">
        ${emptyState("Ventilation non pilotable", sp.is_admin ? "Aucun contrôleur de ventilation compatible n'a été détecté sur cette carte mère." : "Lance OpenGear en administrateur pour accéder aux réglages de ventilation de la carte mère.", !sp.is_admin ? `<button type="button" class="btn btn-warn" data-act="relaunch-admin">Relancer en administrateur</button>` : "")}
        ${ex ? missingPawnIoNote(sp) : ""}
      </div>`;
  }

  const channels = cd ? arr(cd.curves.channels) : [];
  const ch = channels[local.selectedCoolingIdx] || channels[0];
  if (fans.length && !fans.some((f) => f.key === local.selectedFanKey)) local.selectedFanKey = fans[0].key;
  const showBios = !!ch && (local.coolingPane === "bios" || !fans.length);
  const cal = sp.fan_calibration_active;
  const alerts = `
    ${showBios && !cd.curves.is_admin ? `
      <div class="alert warn">
        <span class="alert-icon">${ICONS.lock}</span>
        <div class="grow">Prépare tes courbes ici ; il faut les droits administrateur pour les écrire dans le BIOS.</div>
        <button type="button" class="btn btn-warn btn-sm" data-act="relaunch-admin">Relancer en administrateur</button>
      </div>` : ""}
    ${cal ? `
      <div class="alert info">
        <span class="alert-icon">${ICONS.spark}</span>
        <div class="grow" title="Mesure des vitesses réelles jusqu'au plancher de sécurité, puis retour automatique.">Calibration de « ${esc(cal.fan_name || cal.fan_id)} » en cours (${num(cal.step)} / ${num(cal.total)})</div>
        <button type="button" class="btn btn-sm btn-secondary" data-act="sw-fan-cal-cancel">Annuler</button>
      </div>` : ""}`.trim();

  return `
    ${alerts}
    <div class="page-body split">
      <nav class="master" aria-label="Ventilateurs" data-scroll="cooling-list">
        ${fans.length ? `
          <div class="master-head"><span>Pilotés par OpenGear</span><button type="button" class="btn btn-icon btn-ghost" data-act="sio-refresh" data-device="${esc((fans.find((f) => f.key === local.selectedFanKey) || fans[0]).deviceId)}" title="Actualiser" aria-label="Actualiser">${ICONS.refresh}</button></div>
          ${fans.map((x) => masterItem({
            act: "sw-fan-ch", data: { val: x.key }, active: !showBios && x.key === local.selectedFanKey,
            name: x.fan.name, sub: `${t(SW_MODES[savedFanRule(x).mode] || "")}${fanRuleDirty(x) ? ` · <span class="txt-amber" title="Pas encore appliqué">modifié</span>` : ""}`, meta: `<span data-fan-live="${esc(x.key)}">${rpmText(x.fan)}</span>`,
          })).join("")}` : ""}
        ${channels.length ? `
          <div class="master-head"><span>Courbes du BIOS</span></div>
          ${channels.map((x) => masterItem({
            act: "cool-ch", data: { val: x.index }, active: showBios && x === ch,
            name: x.label, sub: esc((POLICIES.find(([id]) => id === x.policy) || [])[1] || ""), meta: esc(x.short_label || ""),
          })).join("")}` : ""}
        ${ex ? missingPawnIoNote(sp) : ""}
      </nav>
      ${showBios ? biosDetail(cd, ch) : fanDetail(fans.find((f) => f.key === local.selectedFanKey) || fans[0], sp)}
    </div>
    ${ex ? "" : advancedHint("Courbes 8 points, Mix CPU + GPU, calibration et contrôle direct des ventilateurs sont en mode Expert.")}`;
}

function curvePointsHtmlWith(curve, changeAct, attrs) {
  const extra = Object.entries(attrs)
    .map(([k, v]) => `data-${esc(k)}="${esc(String(v))}"`)
    .join(" ");
  return arr(curve).map((pt, i) => `
    <div class="curve-pt">
      <span>P${i + 1}</span>
      <input type="number" min="20" max="100" value="${num(pt.temp_c)}" data-change="${changeAct}" ${extra} data-pt="${i}" data-field="temp_c" aria-label="Point ${i + 1} : température °C" />
      <input type="number" min="0" max="100" value="${num(pt.duty_pct)}" data-change="${changeAct}" ${extra} data-pt="${i}" data-field="duty_pct" aria-label="Point ${i + 1} : vitesse %" />
    </div>`).join("");
}

function curvePointsHtml(ch, cdId) {
  return curvePointsHtmlWith(ch.curve, "curve-pt", { device: cdId });
}

function mountCurveSvg({ svgId, ptsId, curve, minDuty, accent, secondaryCurve = null, gradId = "cg", floorLabel = null, onPointChange, onCommit = null }) {
  const svg = document.getElementById(svgId);
  if (!svg || !S || !curve || curve.length < 2) return;
  const muted = cssVar("--text-3", "#8592AB");
  const bg = cssVar("--bg-app", "#090B10");
  const rog = cssVar("--rog", "#FF3D63");
  const purple = cssVar("--purple", "#AD80FF");
  // Drawn at its real size so the curve fills the panel and the pointer maps 1:1 to the axes.
  const padL = 44, padR = 18, padT = 18, padB = 30, W = svg.clientWidth || 680, H = svg.clientHeight || 250;
  svg.setAttribute("viewBox", `0 0 ${W} ${H}`);
  const pw = W - padL - padR, ph = H - padT - padB;
  const tx = (t) => padL + ((t - 20) / 80) * pw;
  const dy = (d) => padT + (1 - d / 100) * ph;

  const computePath = (c) => {
    const pts = c.map((p) => [tx(num(p.temp_c, 50)), dy(num(p.duty_pct, 50))]);
    const poly = [[padL, pts[0][1]], ...pts, [W - padR, pts[pts.length - 1][1]]];
    const lineD = poly.map((p, i) => `${i === 0 ? "M" : "L"}${p[0].toFixed(1)},${p[1].toFixed(1)}`).join(" ");
    const fillD = `${lineD} L${W - padR},${H - padB} L${padL},${H - padB} Z`;
    return { pts, lineD, fillD };
  };

  const { pts, lineD, fillD } = computePath(curve);
  let html = `<defs><linearGradient id="${gradId}" x1="0" y1="0" x2="0" y2="1"><stop offset="0%" stop-color="${accent}" stop-opacity="0.14"/><stop offset="100%" stop-color="${accent}" stop-opacity="0.02"/></linearGradient></defs>`;
  for (const d of [0, 25, 50, 75, 100]) {
    const y = dy(d);
    html += `<line x1="${padL}" y1="${y}" x2="${W - padR}" y2="${y}" stroke="rgba(255,255,255,0.06)"/><text x="${padL - 8}" y="${y + 4}" fill="${muted}" font-size="11" text-anchor="end">${d}%</text>`;
  }
  for (let t = 20; t <= 100; t += 10) {
    const x = tx(t);
    html += `<line x1="${x}" y1="${padT}" x2="${x}" y2="${H - padB}" stroke="rgba(255,255,255,0.06)"/><text x="${x}" y="${H - 10}" fill="${muted}" font-size="11" text-anchor="middle">${t}°C</text>`;
  }
  if (minDuty > 0) {
    const fy = dy(minDuty);
    html += `<rect x="${padL}" y="${fy}" width="${pw}" height="${H - padB - fy}" fill="rgba(255,61,99,0.08)"/><line x1="${padL}" y1="${fy}" x2="${W - padR}" y2="${fy}" stroke="rgba(255,61,99,0.45)" stroke-dasharray="4 4"/>${floorLabel ? `<text x="${W - padR - 8}" y="${H - padB - 8}" fill="rgba(255,150,170,0.9)" font-size="11" text-anchor="end">${esc(floorLabel)}</text>` : ""}`;
  }
  const sensors = S.telemetry.sensors || {};
  const liveT = sensors.cpu_temp_c != null ? sensors.cpu_temp_c : S.telemetry.gpu && S.telemetry.gpu.temp_c;
  if (liveT != null) {
    const lx = tx(clamp(liveT, 20, 100));
    html += `<line x1="${lx}" y1="${padT}" x2="${lx}" y2="${H - padB}" stroke="${rog}" stroke-width="1.4" stroke-dasharray="3 3"/><text x="${lx + 5}" y="${padT + 12}" fill="${rog}" font-size="11">${sensors.cpu_temp_c != null ? "CPU" : "GPU"} ${Math.round(liveT)}°C</text>`;
  }
  if (secondaryCurve && secondaryCurve.length >= 2) {
    const sec = computePath(secondaryCurve);
    html += `<path d="${sec.lineD}" fill="none" stroke="${purple}" stroke-width="1.8" stroke-dasharray="5 4" opacity="0.75"/>`;
  }
  html += `<path id="${svgId}-fill" d="${fillD}" fill="url(#${gradId})"/><path id="${svgId}-line" d="${lineD}" fill="none" stroke="${accent}" stroke-width="2.6" stroke-linejoin="round"/>`;
  pts.forEach(([x, y], i) => {
    const p = curve[i];
    html += `<g class="curve-node" data-pt="${i}"><circle class="fc-hit" cx="${x}" cy="${y}" r="12" fill="transparent"/><circle class="fc-dot" cx="${x}" cy="${y}" r="6.5" fill="${accent}" stroke="${bg}" stroke-width="2"/><title>Point ${i + 1} : ${num(p.temp_c)} °C → ${num(p.duty_pct)} %</title></g>`;
  });
  svg.innerHTML = html;

  const fillEl = svg.querySelector(`#${svgId}-fill`);
  const lineEl = svg.querySelector(`#${svgId}-line`);
  const nodeEls = [...svg.querySelectorAll(".curve-node")];

  const syncDomInPlace = (idx) => {
    const { pts: curPts, lineD: nextLine, fillD: nextFill } = computePath(curve);
    if (fillEl) fillEl.setAttribute("d", nextFill);
    if (lineEl) lineEl.setAttribute("d", nextLine);
    const node = nodeEls[idx];
    if (node) {
      const [nx, ny] = curPts[idx];
      node.querySelectorAll("circle").forEach((c) => {
        c.setAttribute("cx", String(nx));
        c.setAttribute("cy", String(ny));
      });
      const ttl = node.querySelector("title");
      const pt = curve[idx];
      if (ttl && pt) ttl.textContent = `Point ${idx + 1} : ${num(pt.temp_c)} °C → ${num(pt.duty_pct)} %`;
    }
    const strip = document.getElementById(ptsId);
    if (strip) {
      const pt = curve[idx];
      const tInp = strip.querySelector(`input[data-pt="${idx}"][data-field="temp_c"]`);
      const dInp = strip.querySelector(`input[data-pt="${idx}"][data-field="duty_pct"]`);
      if (tInp && pt) tInp.value = String(num(pt.temp_c));
      if (dInp && pt) dInp.value = String(num(pt.duty_pct));
    }
  };

  let dragIdx = -1;
  const n = curve.length;
  const onMove = (e) => {
    if (dragIdx < 0) return;
    const r = svg.getBoundingClientRect();
    if (!r.width || !r.height) return;
    const sx = ((e.clientX - r.left) / r.width) * W;
    const sy = ((e.clientY - r.top) / r.height) * H;
    const minT = dragIdx === 0 ? 20 : num(curve[dragIdx - 1].temp_c) + 1;
    const maxT = dragIdx === n - 1 ? 100 - (n - 1 - dragIdx) : num(curve[dragIdx + 1].temp_c) - 1;
    const nt = clamp(Math.round(20 + ((sx - padL) / pw) * 80), minT, Math.max(minT, maxT));
    const nd = clamp(Math.round((1 - (sy - padT) / ph) * 100), minDuty, 100);
    curve[dragIdx] = { temp_c: nt, duty_pct: nd };
    if (onPointChange) onPointChange();
    syncDomInPlace(dragIdx);
  };
  const stopDrag = () => {
    if (dragIdx < 0) return;
    dragIdx = -1;
    local.curveDragging = false;
    window.removeEventListener("pointermove", onMove);
    window.removeEventListener("pointerup", stopDrag);
    window.removeEventListener("pointercancel", stopDrag);
    window.removeEventListener("blur", stopDrag);
    if (onCommit) onCommit();
  };
  nodeEls.forEach((g) => {
    g.onpointerdown = (e) => {
      e.preventDefault();
      dragIdx = Number(g.dataset.pt);
      local.curveDragging = true;
      window.addEventListener("pointermove", onMove);
      window.addEventListener("pointerup", stopDrag);
      window.addEventListener("pointercancel", stopDrag);
      window.addEventListener("blur", stopDrag);
    };
  });
}

export function renderFanCurve() {
  const cd = curveDevice();
  const ch = cd && cd.curves && cd.curves.channels[local.selectedCoolingIdx];
  if (!ch) return;
  const accent = cssVar("--accent", "#EDEDEF");
  mountCurveSvg({
    svgId: "fan-curve-svg",
    ptsId: "curve-pts",
    curve: ch.curve,
    minDuty: ch.is_pump ? 45 : 0,
    accent,
    gradId: "cg-bios",
    floorLabel: ch.is_pump ? t("Plancher de sécurité de la pompe (45 % min.)") : null,
    onPointChange: () => { ch.policy = "Manual"; },
    onCommit: () => {
      document.querySelectorAll("[data-act='cool-pol']").forEach((b) => {
        const on = b.dataset.val === "Manual";
        b.classList.toggle("active", on);
        b.setAttribute("aria-pressed", String(on));
      });
    },
  });
}

export function renderSwFanCurve(onCommit) {
  const fans = unifiedCoolingFans();
  const active = fans.find((x) => x.key === local.selectedFanKey) || fans[0];
  if (!active) return;
  const draft = getSwFanDraft(active);
  if (draft.mode !== "curve" && draft.mode !== "mix") return;
  const isMix = draft.mode === "mix";
  const editSub = isMix && local.selectedSwCurveIdx === 1 ? 1 : 0;
  const curve = editSub === 1 ? draft.mix_curve : draft.curve;
  const secondaryCurve = isMix ? (editSub === 1 ? draft.curve : draft.mix_curve) : null;
  const floor = num(active.fan.min_pct, 30);
  mountCurveSvg({
    svgId: "sw-curve-svg",
    ptsId: "sw-curve-pts",
    curve,
    minDuty: floor,
    accent: editSub === 1 ? cssVar("--purple", "#AD80FF") : cssVar("--accent", "#EDEDEF"),
    secondaryCurve,
    gradId: "cg-sw",
    floorLabel: floor > 0 ? t(`Plancher de sécurité (${floor} % min.)`) : null,
    onCommit,
  });
}
