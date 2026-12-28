import { ICONS, SWATCHES, arr, clamp, cssVar, dataAttrs, esc, fmtHz, num, setTxt } from "./utils.js";
import { S, deviceById, isExpert, local, settingOf, telemetryHistory } from "./state.js";
import { curLang, t, translateDom } from "./i18n.js";

/** One-line page toolbar: title, sections and page actions share the same row. */
export function pageHeader(title, { sub = "", tabs = "", actions = "" } = {}) {
  return `
    <header class="page-header">
      <h1 class="page-title">${esc(title)}</h1>
      ${sub ? `<span class="page-sub">${sub}</span>` : ""}
      ${tabs}
      ${actions ? `<div class="header-actions">${actions}</div>` : ""}
    </header>`;
}

export function subtabs(group, items, current) {
  return `<div class="subtabs" role="tablist" aria-label="Sections">${items
    .map((it) => `<button type="button" role="tab" class="subtab ${it.id === current ? "active" : ""}" aria-selected="${it.id === current}" data-act="subtab" data-group="${group}" data-id="${it.id}">${esc(it.label)}${it.badge ? `<span class="subtab-badge">${esc(it.badge)}</span>` : ""}</button>`)
    .join("")}</div>`;
}

/** Second-level sections inside a panel (`items`: `[id, label]`), stored in `local[store]`. */
export function paneTabs(store, items, current) {
  return `<div class="pane-tabs" role="tablist">${items
    .map(([id, label]) => `<button type="button" role="tab" class="pane-tab ${id === current ? "active" : ""}" aria-selected="${id === current}" data-act="pane-tab" data-store="${store}" data-id="${esc(id)}">${esc(label)}</button>`)
    .join("")}</div>`;
}

/** One entry of a master list (left column of the list + detail screens). */
export function masterItem({ act, data = {}, active = false, icon = "", name, sub = "", meta = "" }) {
  return `
    <button type="button" class="m-item ${active ? "active" : ""}" data-act="${act}" ${dataAttrs(data)} ${active ? 'aria-current="true"' : ""}>
      ${icon ? `<span class="m-icon">${ICONS[icon] || ICONS.chip}</span>` : ""}
      <span class="m-text"><span class="m-name">${esc(name)}</span>${sub ? `<span class="m-sub">${sub}</span>` : ""}</span>
      ${meta ? `<span class="m-meta">${meta}</span>` : ""}
    </button>`;
}

/** Settings line: what it is on the left, its control on the right. */
export function settingRow(labelHtml, controlHtml, { help = "", forId = "" } = {}) {
  const tag = forId ? "label" : "div";
  return `
    <div class="set-row">
      <div class="set-text"><${tag} class="set-label" ${forId ? `for="${forId}"` : ""}>${labelHtml}</${tag}>${help ? `<div class="set-help">${esc(help)}</div>` : ""}</div>
      <div class="set-ctl">${controlHtml}</div>
    </div>`;
}

/** Settings line whose control is a switch: the whole line toggles it. */
export function switchRow(checked, labelHtml, change, data = {}, { help = "", disabled = false } = {}) {
  return `
    <label class="set-row set-row-switch">
      <span class="set-text"><span class="set-label">${labelHtml}</span>${help ? `<span class="set-help">${esc(help)}</span>` : ""}</span>
      <span class="switch">
        <input type="checkbox" role="switch" ${checked ? "checked" : ""} ${disabled ? "disabled" : ""} data-change="${change}" ${dataAttrs(data)} />
        <span class="switch-track"></span>
      </span>
    </label>`;
}

/** List of names (programs…) edited one by one: type + Enter to add, × to remove. */
export function tagField({ id, tags, remove, label, placeholder }) {
  return `
    <div class="tag-field">
      ${tags.map((x) => `<span class="tag">${esc(x)}<button type="button" data-act="${remove}" data-app="${esc(x)}" title="Retirer" aria-label="Retirer ${esc(x)}">${ICONS.x}</button></span>`).join("")}
      <input id="${id}" class="tag-input" placeholder="${esc(placeholder)}" aria-label="${esc(label)}" spellcheck="false" />
    </div>`;
}

export function emptyState(title, text, actionHtml = "", icon = "info") {
  return `
    <div class="empty">
      <div class="empty-icon">${ICONS[icon] || ICONS.info}</div>
      <div class="empty-title">${esc(title)}</div>
      <div class="empty-text">${esc(text)}</div>
      ${actionHtml ? `<div class="row mt-8 justify-center">${actionHtml}</div>` : ""}
    </div>`;
}

export function advancedHint(text) {
  if (isExpert()) return "";
  return `
    <div class="adv-hint">${ICONS.lock}
      <span>${esc(text || "Des réglages avancés sont masqués en mode Simple.")}</span>
      <button type="button" class="btn btn-sm btn-ghost" data-act="set-mode" data-mode="expert">Afficher le mode Expert</button>
    </div>`;
}

export const memTag = () => `<span class="tag-meta" title="Enregistré dans la mémoire de l'appareil : conservé même débranché" aria-label="Enregistré dans l'appareil">${ICONS.chip}</span>`;

export function sw(checked, labelHtml, change, data = {}, opts = {}) {
  return `
    <label class="switch">
      <input type="checkbox" role="switch" ${checked ? "checked" : ""} ${opts.disabled ? "disabled" : ""} data-change="${change}" ${dataAttrs(data)} ${opts.id ? `id="${opts.id}"` : ""} />
      <span class="switch-track"></span>
      <span>${labelHtml}</span>
    </label>`;
}

export function seg(items, current, act, data = {}, cls = "") {
  return `<div class="seg-group" role="group">${items
    .map((item) => {
      const [val, label, disabled] = Array.isArray(item) ? item : [item.val, item.label, item.disabled];
      const on = String(val) === String(current);
      return `<button type="button" class="seg-btn ${cls} ${on ? "active" : ""}" aria-pressed="${on}" ${disabled ? "disabled" : ""} ${disabled ? "" : `data-act="${act}"`} ${dataAttrs(data)} data-val="${esc(val)}">${esc(label)}</button>`;
    })
    .join("")}</div>`;
}

export function swatches(act, current, data = {}) {
  const cur = String(current || "").toUpperCase();
  return `<div class="swatch-row" role="group" aria-label="Couleurs rapides">${SWATCHES.map(
    ([n, hex]) => `<button type="button" class="swatch ${cur === hex ? "active" : ""}" style="background:${hex}" title="${esc(n)}" aria-label="${esc(n)}" data-act="${act}" ${dataAttrs(data)} data-color="${hex}"></button>`
  ).join("")}</div>`;
}

export function sliderRow(label, { id: givenId, min, max, step = 1, value, input, change, data = {}, display, labelHtml = null }) {
  // The value label is found by id: without one, derive it from what the slider sets.
  const id = givenId || `sl-${Object.values(data).join("-")}`.replace(/[^a-zA-Z0-9_-]/g, "_");
  return `
    <div class="slider-row">
      <label class="field-label" for="${id}">${labelHtml || esc(label)}</label>
      <input type="range" class="og-range" id="${id}" min="${min}" max="${max}" step="${step}" value="${esc(value)}" ${input ? `data-input="${input}"` : ""} ${change ? `data-change="${change}"` : ""} ${dataAttrs(data)} data-label="${id}-val" />
      <span class="val" id="${id}-val">${esc(display != null ? display : value)}</span>
    </div>`;
}

export function batteryBadge(pct, charging, hours = null) {
  const p = num(pct, -1);
  if (p < 0) return "";
  const cls = p <= 15 ? "low" : p <= 35 ? "mid" : "";
  const est = !charging && hours != null ? ` · ≈ ${num(hours)} h` : "";
  return `<span class="battery ${cls}" title="Batterie ${p} %${charging ? " (en charge)" : est}">${ICONS.battery}<span>${p} %${charging ? " · en charge" : est}</span></span>`;
}

export function deviceVisual(d, cls = "") {
  if (d.img) return `<img src="${esc(d.img)}" class="${cls} ${d.imgCls || ""}" alt="" />`;
  return `<span class="glyph">${ICONS[d.icon] || ICONS.chip}</span>`;
}

export function quickBtn(q) {
  return `<button type="button" class="btn btn-sm btn-secondary" data-act="${q.act}" ${dataAttrs(q.data)} ${q.title ? `title="${esc(q.title)}"` : ""}>${esc(q.label)}</button>`;
}

/** Live tiles of the home page: each one opens the full history. */
export function telemetryTiles() {
  const tile = (id, title, sub = "") => `
    <button type="button" class="tel-tile" data-act="nav" data-tab="performance" data-sub="monitor" title="Voir l'historique">
      <span class="card-eyebrow">${title}</span>
      <span class="tel-line"><span class="tel-val" id="tel-${id}-val">—</span><svg class="tel-spark" id="tel-${id}-spark" aria-hidden="true"></svg></span>
      <span class="tel-sub" id="tel-${id}-sub">${esc(sub)}</span>
    </button>`;
  return `
    <div class="tel-grid">
      ${tile("cpu", "Processeur", S.static_info.cpu_name || "")}
      ${tile("gpu", "Carte graphique", S.static_info.gpu_name || "")}
      ${tile("ram", "Mémoire vive")}
      ${tile("cool", "Refroidissement")}
    </div>`;
}

/** Trend of the last minutes. `span` is the smallest range drawn: noise must not look like a peak. */
function drawSpark(id, get, span) {
  const svg = document.getElementById(`tel-${id}-spark`);
  if (!svg) return;
  const W = svg.clientWidth || 96, H = svg.clientHeight || 26, n = telemetryHistory.length;
  const vals = telemetryHistory.map(get).filter((v) => v != null && Number.isFinite(v));
  const mid = (Math.min(...vals) + Math.max(...vals)) / 2;
  const range = Math.max(span, Math.max(...vals) - Math.min(...vals));
  const y = (v) => H / 2 - ((v - mid) / range) * (H - 4);
  const pts = telemetryHistory.map((s, i) => [n > 1 ? (i / (n - 1)) * W : W, get(s)]).filter(([, v]) => v != null && Number.isFinite(v));
  svg.setAttribute("viewBox", `0 0 ${W} ${H}`);
  if (pts.length < 2) { svg.innerHTML = ""; return; }
  const line = pts.map(([x, v], i) => `${i ? "L" : "M"}${x.toFixed(1)},${y(v).toFixed(1)}`).join(" ");
  svg.innerHTML = `<path d="${line}" class="spark-line"/>`;
}

export function sensorChips(tel) {
  const s = (tel && tel.sensors) || {};
  const chips = [];
  if (s.cpu_temp_c != null) chips.push(`<div class="sensor-chip">Processeur <strong>${Math.round(num(s.cpu_temp_c))} °C</strong></div>`);
  if (tel && tel.gpu && tel.gpu.temp_c != null) chips.push(`<div class="sensor-chip">Carte graphique <strong>${Math.round(tel.gpu.temp_c)} °C</strong></div>`);
  if (s.motherboard_temp_c != null) chips.push(`<div class="sensor-chip">Carte mère <strong>${Math.round(num(s.motherboard_temp_c))} °C</strong></div>`);
  if (s.nvme_temp_c != null) chips.push(`<div class="sensor-chip">SSD NVMe <strong>${num(s.nvme_temp_c).toFixed(0)} °C</strong></div>`);
  if (s.aio_pump_rpm != null) chips.push(`<div class="sensor-chip">Pompe <strong>${num(s.aio_pump_rpm)} tr/min</strong></div>`);
  arr(s.fans).forEach((f) => chips.push(`<div class="sensor-chip">${esc(f.name)} <strong>${num(f.rpm)} tr/min</strong></div>`));
  const lb = tel && tel.laptop_battery;
  if (lb && lb.present && lb.percent != null) {
    const pwr = lb.power_watts != null ? ` (${lb.power_watts > 0 ? "+" : ""}${num(lb.power_watts).toFixed(0)} W)` : lb.ac_online ? " (Secteur)" : "";
    chips.push(`<div class="sensor-chip">Batterie <strong>${num(lb.percent)} %${pwr}</strong></div>`);
  }
  return chips.length ? chips.join("") : `<span class="muted">Aucun capteur disponible. Pour voir les vitesses, lance LibreHardwareMonitor en arrière-plan ou installe PawnIO (mode Expert).</span>`;
}

export function updateTelemetryDom(tel) {
  if (!tel) return;
  updateDeviceFansDom(tel);
  const isEn = curLang() === "en";
  const sensors = tel.sensors || {};
  const gpu = tel.gpu || {};
  const cpuPct = num(tel.cpu_usage_pct);
  const cpuT = sensors.cpu_temp_c;
  const gpuT = gpu.temp_c;
  const ramUsed = num(tel.ram_used_gb);
  const dec1 = (v) => (isEn ? v.toFixed(1) : v.toFixed(1).replace(".", ","));
  const ramTot = num(tel.ram_total_gb);
  const mini = document.getElementById("footer-tel-mini");
  if (mini) {
    const parts = [`CPU ${Math.round(cpuPct)} %${cpuT != null ? ` · ${Math.round(cpuT)} °C` : ""}`];
    if (gpuT != null) parts.push(`GPU ${Math.round(gpuT)} °C${gpu.power_watts != null ? ` · ${Math.round(gpu.power_watts)} W` : ""}`);
    if (sensors.aio_pump_rpm != null) parts.push(`${isEn ? "Pump" : "Pompe"} ${num(sensors.aio_pump_rpm)} ${isEn ? "RPM" : "tr/min"}`);
    const lb = tel.laptop_battery;
    if (lb && lb.present && lb.percent != null) parts.push(`Bat ${num(lb.percent)} %`);
    parts.push(`RAM ${dec1(ramUsed)} ${isEn ? "GB" : "Go"}`);
    mini.textContent = parts.join("  ·  ");
  }
  if (document.getElementById("tel-cpu-val")) {
    setTxt("tel-cpu-val", `${Math.round(cpuPct)} %`);
    setTxt("tel-cpu-sub", `${cpuT != null ? `${Math.round(cpuT)} °C · ` : ""}${S.static_info.cpu_name || t("Charge processeur")}`);
    drawSpark("cpu", (s) => s.cpuPct, 40);
    if (gpu.available && gpuT != null) {
      setTxt("tel-gpu-val", `${Math.round(gpuT)} °C`);
      const extra = gpu.power_watts != null ? ` · ${Math.round(gpu.power_watts)} W` : gpu.core_clock_mhz ? ` · ${gpu.core_clock_mhz} MHz` : "";
      setTxt("tel-gpu-sub", `${isEn ? "Load" : "Charge"} ${num(gpu.activity_pct)} %${extra}`);
      drawSpark("gpu", (s) => s.gpuT, 15);
    } else {
      setTxt("tel-gpu-val", "—");
      setTxt("tel-gpu-sub", t("Capteur GPU indisponible"));
    }
    setTxt("tel-ram-val", `${dec1(ramUsed)} ${isEn ? "GB" : "Go"}`);
    setTxt("tel-ram-sub", ramTot ? (isEn ? `of ${Math.round(ramTot)} GB (${Math.round(num(tel.ram_usage_pct))}%)` : `sur ${Math.round(ramTot)} Go (${Math.round(num(tel.ram_usage_pct))} %)`) : "");
    drawSpark("ram", (s) => s.ramPct, 15);
    // Pump first (it must never stop), else the fastest fan, else the hottest part.
    const rpms = [...arr(sensors.fans), ...Object.values(tel.device_fans || {}).flatMap((c) => arr(c && c.fans))].map((f) => num(f.rpm)).filter((r) => r > 0);
    const hot = [cpuT, sensors.motherboard_temp_c, sensors.nvme_temp_c, gpuT].filter((x) => x != null);
    const rpm = sensors.aio_pump_rpm != null ? num(sensors.aio_pump_rpm) : rpms.length ? Math.max(...rpms) : null;
    const temps = [];
    if (sensors.motherboard_temp_c != null) temps.push(`${isEn ? "Motherboard" : "Carte mère"} ${Math.round(sensors.motherboard_temp_c)} °C`);
    if (sensors.nvme_temp_c != null) temps.push(`NVMe ${Math.round(sensors.nvme_temp_c)} °C`);
    if (rpm != null) {
      setTxt("tel-cool-val", `${rpm} ${isEn ? "RPM" : "tr/min"}`);
      setTxt("tel-cool-sub", [sensors.aio_pump_rpm != null ? t("Pompe") : t("Ventilateur le plus rapide"), ...temps].join(" · "));
      drawSpark("cool", (h) => h.maxRpm, 600);
    } else if (hot.length) {
      setTxt("tel-cool-val", `${Math.round(Math.max(...hot))} °C`);
      setTxt("tel-cool-sub", temps.join(" · ") || t("Composant le plus chaud"));
      drawSpark("cool", (h) => Math.max(...[h.cpuT, h.gpuT, h.mbT, h.nvmeT].filter((x) => x != null)), 15);
    } else {
      setTxt("tel-cool-val", "—");
      setTxt("tel-cool-sub", t("Capteurs de température indisponibles"));
    }
  }
  const live = document.getElementById("cool-live");
  if (live) {
    live.innerHTML = sensorChips(tel);
    translateDom(live);
  }
  updateTelemetryChartsDom();
}

export function telemetryChartsHtml() {
  const chart = (title, svgId, legend) => `
    <section class="card panel">
      <div class="panel-head">
        <h2 class="card-title">${title}</h2>
        <div class="tel-legend">${legend.map(([cls, l]) => `<span class="tel-legend-item"><span class="tel-legend-dot ${cls}"></span>${l}</span>`).join("")}</div>
      </div>
      <svg id="${svgId}" class="tel-chart-svg" role="img" aria-label="${title}"></svg>
    </section>`;
  return `
    ${chart("Températures", "tel-history-svg", [["bg-cyan", "CPU"], ["bg-rog", "GPU"], ["bg-amber", "Carte mère"], ["bg-purple", "NVMe"]])}
    ${chart("Charge et ventilation", "tel-load-svg", [["bg-cyan", "CPU %"], ["bg-rog", "GPU %"], ["bg-emerald", "Max RPM"]])}`;
}

function buildPolylinePath(pts) {
  let d = "";
  let open = false;
  for (const pt of pts) {
    if (!pt) {
      open = false;
      continue;
    }
    d += `${open ? "L" : "M"}${pt[0].toFixed(1)},${pt[1].toFixed(1)} `;
    open = true;
  }
  return d.trim();
}

function renderSeriesSvg(svg, seriesList, { minY, maxY, ticks, unit, emptyLabel, rightBadge }) {
  if (!svg) return;
  // Drawn at its real size: the chart fills its panel without stretching the text.
  const W = svg.clientWidth || 560, H = svg.clientHeight || 165, padL = 40, padR = 14, padT = 14, padB = 20;
  svg.setAttribute("viewBox", `0 0 ${W} ${H}`);
  const pw = W - padL - padR, ph = H - padT - padB;
  const muted = cssVar("--text-3", "#64748b");
  const yOf = (v) => padT + ph * (1 - clamp((v - minY) / Math.max(1, maxY - minY), 0, 1));
  let out = "";
  for (const tick of ticks) {
    const y = yOf(tick);
    out += `<line x1="${padL}" y1="${y}" x2="${W - padR}" y2="${y}" stroke="rgba(255,255,255,0.05)"/>`;
    out += `<text x="${padL - 6}" y="${y + 3.5}" fill="${muted}" font-size="10" text-anchor="end">${tick}${unit}</text>`;
  }
  const n = telemetryHistory.length;
  if (n < 2) {
    out += `<text x="${padL + pw / 2}" y="${padT + ph / 2}" fill="${muted}" font-size="12" text-anchor="middle">${esc(emptyLabel)}</text>`;
    svg.innerHTML = out;
    return;
  }
  const denom = Math.max(1, n - 1);
  for (const s of seriesList) {
    const pts = telemetryHistory.map((sample, idx) => {
      const val = s.get(sample);
      if (val == null || !Number.isFinite(val)) return null;
      const x = padL + (idx / denom) * pw;
      const y = yOf(val);
      return [x, y, val];
    });
    const d = buildPolylinePath(pts);
    if (!d) continue;
    out += `<path d="${d}" fill="none" stroke="${s.color}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" opacity="0.92"/>`;
    const last = [...pts].reverse().find(Boolean);
    if (last) {
      out += `<circle cx="${last[0].toFixed(1)}" cy="${last[1].toFixed(1)}" r="3.4" fill="${s.color}"/>`;
    }
  }
  if (rightBadge) {
    out += `<text x="${W - padR}" y="${padT + 10}" fill="${cssVar("--text-2", "#cbd5e1")}"  font-size="11" text-anchor="end">${esc(rightBadge)}</text>`;
  }
  svg.innerHTML = out;
}

function updateTelemetryChartsDom() {
  const tempSvg = document.getElementById("tel-history-svg");
  const loadSvg = document.getElementById("tel-load-svg");
  if (!tempSvg && !loadSvg) return;
  const isEn = curLang() === "en";
  const latest = telemetryHistory.length ? telemetryHistory[telemetryHistory.length - 1] : null;
  if (tempSvg) {
    const parts = [];
    if (latest && latest.cpuT != null) parts.push(`CPU ${Math.round(latest.cpuT)}°C`);
    if (latest && latest.gpuT != null) parts.push(`GPU ${Math.round(latest.gpuT)}°C`);
    if (latest && latest.mbT != null) parts.push(`${isEn ? "MB" : "CM"} ${Math.round(latest.mbT)}°C`);
    renderSeriesSvg(
      tempSvg,
      [
        { color: cssVar("--cyan", "#00D4FF"), get: (s) => s.cpuT },
        { color: cssVar("--rog", "#FF3D63"), get: (s) => s.gpuT },
        { color: cssVar("--amber", "#FFA53D"), get: (s) => s.mbT },
        { color: cssVar("--purple", "#AD80FF"), get: (s) => s.nvmeT },
      ],
      {
        minY: 20,
        maxY: 100,
        ticks: [20, 40, 60, 80, 100],
        unit: "°",
        emptyLabel: isEn ? "Collecting live samples…" : "Collecte des mesures en direct…",
        rightBadge: parts.join(" · "),
      },
    );
  }
  if (loadSvg) {
    const maxObservedRpm = telemetryHistory.reduce((m, s) => Math.max(m, num(s.maxRpm)), 2500);
    const rpmCeil = Math.max(2500, Math.ceil(maxObservedRpm / 500) * 500);
    const rpmUnit = isEn ? "RPM" : "tr/min";
    const badge = latest && latest.maxRpm != null ? `${Math.round(latest.maxRpm)} ${rpmUnit}` : "";
    renderSeriesSvg(
      loadSvg,
      [
        { color: cssVar("--cyan", "#00D4FF"), get: (s) => s.cpuPct },
        { color: cssVar("--rog", "#FF3D63"), get: (s) => s.gpuPct },
        { color: cssVar("--emerald", "#2EE59D"), get: (s) => s.maxRpm != null ? (s.maxRpm / rpmCeil) * 100 : null },
      ],
      {
        minY: 0,
        maxY: 100,
        ticks: [0, 25, 50, 75, 100],
        unit: "%",
        emptyLabel: isEn ? "Collecting live samples…" : "Collecte des mesures en direct…",
        rightBadge: badge,
      },
    );
  }
}

/**
 * On-screen keyboard. `paint` shows the live lighting, `macro` the remapped keys (`describe` says
 * what a key does), `pick` the keys listed in `picked` (W3C codes).
 */
export function renderKeyboard(mode, kb, { lead = "", actions = "", describe = null, picked = [] } = {}) {
  const kbv = S.keyboard;
  const prof = S.config.profile;
  const bindings = (local.activeLayer === "base" ? prof.bindings : (prof.layers || {})[local.activeLayer]) || {};
  const maxX = num(kbv.width, 1);
  const maxY = num(kbv.height, 1);
  const hasPhoto = !!kbv.device_name;
  const official = arr(kb && kb.photos && kb.photos.variants)[0];
  const photo = { url: official ? official.asset_url : "/assets/keyboard.webp" };
  const showPhoto = hasPhoto && mode === "paint" && local.kbViewMode === "photo";
  const name = (kb && ((kb.info && kb.info.model) || kb.product_name)) || kbv.device_name || "Clavier";
  const pollSetting = kb && kb.info ? settingOf(kb.info.id, "polling_rate") : kb && kb.pollrate_hz;
  const pollHz = num(pollSetting, 0);
  const esports = kb && arr(kb.specs).some((sp) => sp.label === "Interrupteur tournoi" && sp.value === "Activé");
  if (!kbv.keys.length) return `<div class="note">Disposition du clavier indisponible.</div>`;
  return `
    <div class="kb-chassis">
      <div class="kb-topbar">
        <div class="kb-brand-strip">
          ${lead}
          <span>${esc(String(name))}</span>
          <span class="pill" title="Disposition Windows active">${esc(kbv.os_layout.top_row || "?")} · ${esc(String(kbv.standard || "").toUpperCase())}</span>
          ${pollHz ? `<span class="pill emerald"><span class="dot"></span>${fmtHz(pollHz)}</span>` : ""}
          ${esports ? `<span class="pill rog"><span class="dot"></span>Mode tournoi</span>` : ""}
        </div>
        ${actions}
      </div>
      ${showPhoto
        ? `<div class="py-8"><img class="kb-real-photo cutout" src="${esc(photo.url)}" alt="Photo du clavier" /></div>`
        : `<div class="kb-canvas-wrap" role="group" aria-label="Touches du clavier" style="--kb-ratio:${(maxX / maxY).toFixed(3)}" ${mode === "paint" ? "data-live" : ""}>
            ${kbv.keys.map((k) => {
              const left = (num(k.x) / maxX) * 100;
              const top = (num(k.y) / maxY) * 100;
              const width = ((num(k.w, 1) - 0.1) / maxX) * 100;
              const height = ((num(k.h, 1) - 0.12) / maxY) * 100;
              const label = k.label;
              const usable = mode === "macro" ? !!k.id : !!k.code;
              const isSel = mode === "macro" ? !!k.id && local.selectedKeyId === k.id : mode === "pick" && picked.includes(k.code);
              const isBound = mode === "macro" && !!k.id && !!bindings[k.id];
              return `<button type="button" class="kb-key ${isSel ? "selected" : ""} ${isBound ? "bound" : ""}" ${usable ? "" : "disabled"} data-act="kb-key" data-key-id="${esc(k.id || "")}" data-code="${esc(k.code || "")}" data-led="${k.led_index == null ? -1 : num(k.led_index)}" data-nx="${num(k.norm_x)}" data-ny="${num(k.norm_y)}" style="left:${left.toFixed(2)}%;top:${top.toFixed(2)}%;width:${width.toFixed(2)}%;height:${height.toFixed(2)}%" aria-label="Touche ${esc(label)}${isBound ? " (modifiée)" : ""}" ${mode === "paint" ? "" : `aria-pressed="${isSel}"`} ${isBound && describe ? `title="${esc(`${label} : ${describe(bindings[k.id])}`)}"` : ""}>${esc(label)}</button>`;
            }).join("")}
          </div>`}
    </div>`;
}

/** Keyboard format / standard selector shown above the key editor. */
export function keyboardSetup() {
  const kbv = S.keyboard;
  const os = kbv.os_layout || {};
  const opt = (val, label, cur) => `<option value="${esc(val)}" ${String(val) === String(cur) ? "selected" : ""}>${esc(label)}</option>`;
  const formCur = kbv.form_factor_auto ? "auto" : kbv.form_factor;
  const stdCur = kbv.standard_auto ? "auto" : kbv.standard;
  if (kbv.device_name) {
    return "";
  }
  const autoForm = (kbv.form_factors.find((f) => f.id === kbv.form_factor) || {}).label || "?";
  return `
    <div class="note row" title="Les libellés suivent la disposition Windows active (${esc(os.top_row || "?")}, langue ${esc(os.lang_id || "?")}).">
      <span class="grow">Clavier non identifié : choisis sa forme si elle ne correspond pas.</span>
      <select id="kb-form" class="og-select auto" data-change="kb-form" aria-label="Format">
        ${opt("auto", `Automatique (${autoForm})`, formCur)}
        ${kbv.form_factors.map((f) => opt(f.id, f.label, formCur)).join("")}
      </select>
      <select id="kb-std" class="og-select auto" data-change="kb-std" aria-label="Norme">
        ${opt("auto", `Automatique (${String(kbv.standard || "").toUpperCase()})`, stdCur)}
        ${opt("iso", "ISO — Entrée en L, touche < > (Europe)", stdCur)}
        ${opt("ansi", "ANSI — Entrée horizontale (États-Unis)", stdCur)}
      </select>
    </div>`;
}

/** One control for a setting of the shared device model (`S.device_list[].settings[]`). */
export function settingControl(deviceId, s, opts = {}) {
  const data = { device: deviceId, setting: s.id };
  const label = opts.label || s.label;
  const labelHtml = `${esc(label)}${s.persistence === "device" ? ` ${memTag()}` : ""}`;
  const c = s.control || {};
  const domId = `set-${deviceId}-${s.id}`.replace(/[^a-zA-Z0-9_-]/g, "_");
  const help = s.help || "";
  if (c.type === "toggle") return switchRow(!!s.value, labelHtml, "dev-set", data, { help });
  if (c.type === "slider") {
    const v = num(s.value, c.min);
    const unit = c.unit ? ` ${c.unit}` : "";
    return settingRow(labelHtml, `
      <input type="range" class="og-range" id="${domId}" min="${c.min}" max="${c.max}" step="${c.step || 1}" value="${esc(v)}" data-input="label" data-change="dev-set" ${dataAttrs({ ...data, unit: c.unit || "" })} data-label="${domId}-val" />
      <span class="val" id="${domId}-val">${esc(`${v}${unit}`)}</span>`, { help, forId: domId });
  }
  if (c.type === "choice") {
    const options = arr(c.options);
    // Short choices stay visible; long ones would wrap, so they go in a menu.
    const short = options.length <= 4 && options.reduce((n, o) => n + String(o.label).length, 0) <= 30;
    return settingRow(labelHtml, short
      ? seg(options.map((o) => [o.id, o.label]), s.value, "dev-set", data)
      : `<select id="${domId}" class="og-select auto" data-change="dev-set" ${dataAttrs(data)}>${options.map((o) => `<option value="${esc(o.id)}" ${String(o.id) === String(s.value) ? "selected" : ""}>${esc(o.label)}</option>`).join("")}</select>`, { help, forId: short ? "" : domId });
  }
  if (c.type === "color") {
    return settingRow(labelHtml, `<input type="color" id="${domId}" class="og-color" value="${esc(s.value || "#000000")}" data-change="dev-set" ${dataAttrs(data)} />`, { help, forId: domId });
  }
  return "";
}

/** One named setting of a device, or nothing when the device does not offer it. */
export function settingInline(deviceId, settingId, opts = {}) {
  const d = deviceById(deviceId);
  const s = d && d.settings.find((x) => x.id === settingId);
  return s ? settingControl(deviceId, s, opts) : "";
}

/** Settings lines of a device, filtered by section and by the Simple / Expert mode. */
export function deviceSettings(deviceId, sections, skip = []) {
  const d = deviceById(deviceId);
  if (!d) return "";
  const ex = isExpert();
  return d.settings
    .filter((s) => sections.includes(s.section) && !skip.includes(s.id) && (ex || s.level === "simple"))
    .map((s) => settingControl(deviceId, s))
    .join("");
}

/**
 * Fans of a device with the shared `Cooling` capability (`S.device_list[].cooling`), refreshed
 * live from `S.telemetry.device_fans`. Manual speed starts at the device's safety floor.
 */
export function deviceFans(deviceId) {
  const d = deviceById(deviceId);
  const live = S && S.telemetry && S.telemetry.device_fans && S.telemetry.device_fans[deviceId];
  const c = live || (d && d.cooling);
  if (!c) return "";
  const fans = arr(c.fans);
  const floor = fans.reduce((m, f) => Math.max(m, num(f.min_pct, 30)), 0) || 30;
  const manual = fans.map((f) => f.manual_pct).find((p) => p != null);
  const value = clamp(manual != null ? num(manual) : Math.max(65, floor), floor, 100);
  const domId = fanDomId(deviceId);
  const chips = fanChips(fans);
  return `
    <div class="row mb-16" id="${domId}-live">${chips || `<span class="muted small">Vitesse non communiquée par l'appareil.</span>`}</div>
    ${c.overridden ? `<div class="row mb-16"><span class="pill amber"><span class="dot"></span>Ventilation forcée : le BIOS ne pilote plus les ventilateurs</span></div>` : ""}
    ${isExpert() ? `
      <div class="stack gap-10px">
        ${sliderRow("Vitesse manuelle", { id: domId, min: floor, max: 100, value, input: "label", data: { fmt: "pct100" }, display: `${value} %` })}
        <div class="row">
          <button type="button" class="btn btn-primary btn-sm" data-act="dev-fan-apply" data-device="${esc(deviceId)}" data-target="${domId}">Forcer la vitesse</button>
          <button type="button" class="btn btn-secondary btn-sm" data-act="dev-fan-auto" data-device="${esc(deviceId)}">Automatique</button>
        </div>
        <div class="muted small">Plancher de sécurité à ${floor} %. OpenGear rend les ventilateurs au BIOS à la fermeture, même après un plantage.</div>
      </div>` : `
      ${c.overridden ? `<div class="row"><button type="button" class="btn btn-secondary btn-sm" data-act="dev-fan-auto" data-device="${esc(deviceId)}">Automatique</button></div>` : ""}
      ${advancedHint("Le forçage manuel des ventilateurs est disponible en mode Expert.")}`}`;
}

const fanDomId = (deviceId) => `fan-${deviceId}`.replace(/[^a-zA-Z0-9_-]/g, "_");

function fanChips(fans) {
  const unit = curLang() === "en" ? "RPM" : "tr/min";
  return arr(fans).map((f) => `<span class="pill"><span class="dot"></span>${esc(f.name)} · ${f.rpm != null ? `${num(f.rpm)} ${unit}` : "—"}${f.manual_pct != null ? ` · ${num(f.manual_pct)} %` : ""}</span>`).join("");
}

/** Live update of the fan chips rendered by `deviceFans` (telemetry push). */
function updateDeviceFansDom(tel) {
  const all = (tel && tel.device_fans) || {};
  Object.keys(all).forEach((id) => {
    const el = document.getElementById(`${fanDomId(id)}-live`);
    const chips = fanChips(all[id].fans);
    if (el && chips) el.innerHTML = chips;
    arr(all[id].fans).forEach((f) => {
      const live = document.querySelector(`[data-fan-live="${CSS.escape(`${id}::${f.id}`)}"]`);
      if (live && f.rpm != null) live.textContent = `${num(f.rpm)} ${curLang() === "en" ? "RPM" : "tr/min"}`;
      const big = document.querySelector(`[data-fan-big="${CSS.escape(`${id}::${f.id}`)}"]`);
      if (big && f.rpm != null) big.textContent = String(num(f.rpm));
    });
    const card = document.querySelector(`[data-fan-max="${CSS.escape(id)}"]`);
    const top = Math.max(0, ...arr(all[id].fans).map((f) => num(f.rpm)));
    if (card && top) card.textContent = `${top} ${curLang() === "en" ? "RPM" : "tr/min"}`;
  });
}

/** Ids of the devices whose fans OpenGear drives. */
export function coolingDeviceIds() {
  return arr(S && S.device_list).filter((d) => d.cooling).map((d) => d.info.id);
}
