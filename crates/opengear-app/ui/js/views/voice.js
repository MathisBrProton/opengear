import { ICONS, arr, esc, num } from "../utils.js";
import { S, applyState, deviceById, isExpert } from "../state.js";
import { modalStack, trapFocus } from "../modals.js";
import { humanError, rpc, toast } from "../ipc.js";
import { emptyState, pageHeader } from "../components.js";

const VOICE_DEV_ID = "platform:voice-apo";

const PRESETS = [
  { id: "broadcaster1", title: "Broadcaster 1", desc: "Chaud & équilibré · radio" },
  { id: "broadcaster2", title: "Broadcaster 2", desc: "Présence & clarté vocale" },
  { id: "discord", title: "Voix claire", desc: "Discord · anti-clavier" },
  { id: "fm_radio", title: "Station FM", desc: "Graves ronds & punch" },
  { id: "default", title: "Neutre", desc: "Plat sans coloration" },
];

function getVoiceSetting(dev, id, fallback) {
  const s = dev && arr(dev.settings).find((x) => x.id === id);
  return s ? s.value : fallback;
}

function getVoiceOptions(dev, id) {
  const s = dev && arr(dev.settings).find((x) => x.id === id);
  return s && s.control && arr(s.control.options) ? s.control.options : [];
}

function nrBadge(strDb) {
  if (strDb >= 20) return { label: "Anti-clavier max", cls: "emerald" };
  if (strDb >= 12) return { label: "Équilibré", cls: "cyan" };
  if (strDb > 0.5) return { label: "Doux", cls: "amber" };
  return { label: "Désactivé", cls: "" };
}

function fmtDb(v, decimals = 1) {
  const n = num(v, 0);
  const s = n.toFixed(decimals).replace(/\.0$/, "");
  return `${n > 0 ? "+" : ""}${s} dB`;
}

export function viewVoice() {
  const dev = deviceById(VOICE_DEV_ID);
  if (!dev) {
    return `
      ${pageHeader("Studio Voix", "Traitement vocal temps réel autonome (RNNoise IA, VAD Gate, EQ, dynamique) pour tout microphone.")}
      ${emptyState(
        "Aucun microphone détecté",
        "Branche un microphone ou un casque Windows puis clique sur « Rechercher » pour activer le Studio Voix autonome.",
        `<button type="button" class="btn btn-primary" data-act="rescan">${ICONS.refresh}Rechercher les micros</button>`
      )}`;
  }

  const ex = isExpert();
  const mics = getVoiceOptions(dev, "voice.apo.target_mic");
  const targetMic = String(getVoiceSetting(dev, "voice.apo.target_mic", "none"));
  const attached = targetMic !== "none";
  const monitoring = !!getVoiceSetting(dev, "voice.apo.mic_test", false);
  const enabled = !!getVoiceSetting(dev, "voice.apo.enable", false);
  const preset = String(getVoiceSetting(dev, "voice.apo.preset", "custom"));

  const gainDb = num(getVoiceSetting(dev, "voice.apo.gain_db", 0));
  const hpfOn = !!getVoiceSetting(dev, "voice.apo.hpf_enable", true);
  const hpfHz = num(getVoiceSetting(dev, "voice.apo.hpf_freq", 100));
  const nrOn = !!getVoiceSetting(dev, "voice.apo.nr_enable", true);
  const nrStr = num(getVoiceSetting(dev, "voice.apo.nr_strength", 16));
  const gateOn = !!getVoiceSetting(dev, "voice.apo.gate_enable", true);
  const gateTh = num(getVoiceSetting(dev, "voice.apo.gate_thresh", -40));
  const veqOn = !!getVoiceSetting(dev, "voice.apo.veq_enable", true);
  const eqLow = num(getVoiceSetting(dev, "voice.apo.veq_low", 0));
  const eqMid = num(getVoiceSetting(dev, "voice.apo.veq_mid", 0));
  const eqHigh = num(getVoiceSetting(dev, "voice.apo.veq_high", 0));
  const desOn = !!getVoiceSetting(dev, "voice.apo.deesser_enable", true);
  const desTh = num(getVoiceSetting(dev, "voice.apo.deesser_thresh", -20));
  const compOn = !!getVoiceSetting(dev, "voice.apo.comp_enable", true);
  const compTh = num(getVoiceSetting(dev, "voice.apo.comp_thresh", -20));
  const compRatio = num(getVoiceSetting(dev, "voice.apo.comp_ratio", 3));
  const limBoost = num(getVoiceSetting(dev, "voice.apo.limiter_boost", 0));

  const statusSpec = arr(dev.specs).find((sp) => sp.label === "Statut temps réel");
  const isLive = statusSpec && /Actif dans audiodg/i.test(statusSpec.value);
  const statusPill = !attached
    ? `<span class="pill">Non attaché</span>`
    : isLive
      ? `<span class="pill emerald"><span class="dot"></span>APO actif · RNNoise IA</span>`
      : `<span class="pill cyan"><span class="dot"></span>Prêt sur ce micro</span>`;

  const chainNodes = [
    { name: "Gain", val: fmtDb(gainDb), on: enabled && Math.abs(gainDb) >= 0.1 },
    { name: "De-Popper", val: `${Math.round(hpfHz)} Hz`, on: enabled && hpfOn },
    { name: "RNNoise IA", val: `${Math.round(nrStr)} dB`, on: enabled && nrOn, accent: true },
    { name: "Noise Gate", val: `${Math.round(gateTh)} dB`, on: enabled && gateOn },
    { name: "EQ Voix", val: "3 bandes", on: enabled && veqOn },
    { name: "De-Esser", val: `${Math.round(desTh)} dB`, on: enabled && desOn },
    { name: "Compresseur", val: `${compRatio.toFixed(1)}:1`, on: enabled && compOn },
    { name: "Limiteur", val: `+${limBoost.toFixed(1)} dB`, on: enabled },
  ];

  const nb = nrBadge(nrOn ? nrStr : 0);

  return `
    ${pageHeader(
      "Studio Voix",
      "Traitement vocal temps réel autonome — zéro logiciel constructeur, compatible avec tous tes micros.",
      `<button type="button" class="btn btn-primary" data-act="voice-calibrate">
         <svg viewBox="0 0 20 20" width="15" height="15" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true"><path d="M10 3v14M6 6.5v7M14 6.5v7M2.5 9v2M17.5 9v2" stroke-linecap="round"/></svg>
         Assistant de calibration
       </button>`
    )}

    <!-- BARRE CONSOLE PRINCIPALE -->
    <section class="vs-hero">
      <div class="vs-hero-main">
        <div class="vs-mic-icon ${enabled && attached ? "active" : ""}" aria-hidden="true">
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8">
            <rect x="9" y="3" width="6" height="11" rx="3"/>
            <path d="M5 11a7 7 0 0 0 14 0M12 18v3M8.5 21h7" stroke-linecap="round"/>
          </svg>
        </div>
        <div class="vs-mic-select-wrap">
          <div class="vs-mic-label-row">
            <label for="vs-mic-select" class="vs-micro-caption">Microphone cible (OpenGear APO)</label>
            ${statusPill}
          </div>
          <select id="vs-mic-select" class="og-select vs-mic-select" data-change="dev-set" data-device="${VOICE_DEV_ID}" data-setting="voice.apo.target_mic">
            ${mics.map((m) => `<option value="${esc(m.id)}" ${m.id === targetMic ? "selected" : ""}>${esc(m.label)}</option>`).join("")}
          </select>
        </div>
      </div>

      <div class="vs-hero-actions">
        <button type="button" class="vs-action-btn ${monitoring ? "monitoring" : ""}" data-act="dev-set" data-device="${VOICE_DEV_ID}" data-setting="voice.apo.mic_test" data-json="${!monitoring}">
          <svg viewBox="0 0 20 20" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true"><path d="M3.5 11.5v-1a6.5 6.5 0 0 1 13 0v1"/><rect x="2.5" y="11" width="3" height="5.5" rx="1.2"/><rect x="14.5" y="11" width="3" height="5.5" rx="1.2"/></svg>
          <span>${monitoring ? "Écoute active" : "Tester mon micro"}</span>
        </button>

        <label class="vs-master-switch ${enabled ? "on" : ""}">
          <input type="checkbox" ${enabled ? "checked" : ""} data-change="dev-set" data-device="${VOICE_DEV_ID}" data-setting="voice.apo.enable" />
          <span class="vs-master-dot"></span>
          <span>${enabled ? "Traitement ON" : "Bypass OFF"}</span>
        </label>
      </div>
    </section>

    ${!attached ? `
      <div class="alert warn mb-16">
        <span class="alert-icon">${ICONS.warn}</span>
        <div>
          <div class="alert-title">Sélectionne ton microphone ci-dessus pour activer le Studio Voix</div>
          <div class="muted">OpenGear attache son pilote audio autonome directement sur ton micro Windows (droits administrateur requis, redémarre brièvement le service audio).</div>
        </div>
      </div>` : ""}

    <!-- CHAÎNE DE TRAITEMENT AUDIO EN TEMPS RÉEL -->
    <div class="vs-chain" aria-label="Chaîne de traitement audio">
      ${chainNodes.map((n, i) => `
        ${i > 0 ? `<span class="vs-chain-arrow" aria-hidden="true">›</span>` : ""}
        <div class="vs-chain-node ${n.on ? (n.accent ? "accent" : "on") : ""}">
          <span class="vs-chain-name">${n.name}</span>
          <span class="vs-chain-val">${n.val}</span>
        </div>`).join("")}
    </div>

    <!-- PRÉRÉGLAGES RAPIDES -->
    <div class="vs-presets">
      ${PRESETS.map((p) => `
        <button type="button" class="vs-preset-card ${preset === p.id ? "active" : ""}" data-act="dev-set" data-device="${VOICE_DEV_ID}" data-setting="voice.apo.preset" data-json='${JSON.stringify(p.id)}'>
          <div class="vs-preset-title">${esc(p.title)}</div>
          <div class="vs-preset-desc">${esc(p.desc)}</div>
        </button>`).join("")}
    </div>

    <!-- RACK STUDIO 2 COLONNES -->
    <div class="vs-rack">
      <!-- COLONNE GAUCHE : ISOLATION IA & NETTOYAGE -->
      <div class="vs-col">
        <div class="card vs-card">
          <div class="vs-card-head">
            <div>
              <h2 class="card-title">Isolation vocale IA (RNNoise + VAD)</h2>
              <div class="card-desc">Supprime clavier mécanique, clics souris, ventilateurs, clim et télé en arrière-plan.</div>
            </div>
            <label class="switch">
              <input type="checkbox" ${nrOn ? "checked" : ""} data-change="dev-set" data-device="${VOICE_DEV_ID}" data-setting="voice.apo.nr_enable" aria-label="Activer RNNoise IA" />
              <span class="track"></span>
            </label>
          </div>
          <div class="vs-slider-block ${nrOn ? "" : "dim"}">
            <div class="vs-slider-top">
              <span class="field-label">Intensité du filtre IA</span>
              <div class="row">
                <span class="pill ${nb.cls}">${nb.label}</span>
                <span class="mono vs-val" id="vs-v-nr">${Math.round(nrStr)} dB</span>
              </div>
            </div>
            <input type="range" class="og-range" min="0" max="24" step="0.5" value="${nrStr}" data-input="range-val" data-target="vs-v-nr" data-unit=" dB" data-change="dev-set" data-device="${VOICE_DEV_ID}" data-setting="voice.apo.nr_strength" />
            <div class="vs-scale"><span>0 dB (Naturel)</span><span>12 dB (Bureau)</span><span>24 dB (Clavier max)</span></div>
          </div>
        </div>

        <div class="card vs-card">
          <div class="vs-card-head">
            <div>
              <h2 class="card-title">Noise Gate &amp; Filtre Passe-Haut</h2>
              <div class="card-desc">Coupe les bruits sous le seuil de ta voix et élimine les souffles graves / « P » explosifs.</div>
            </div>
            <label class="switch">
              <input type="checkbox" ${gateOn ? "checked" : ""} data-change="dev-set" data-device="${VOICE_DEV_ID}" data-setting="voice.apo.gate_enable" aria-label="Activer Noise Gate" />
              <span class="track"></span>
            </label>
          </div>
          <div class="vs-slider-block ${gateOn ? "" : "dim"}">
            <div class="vs-slider-top">
              <span class="field-label">Seuil Noise Gate</span>
              <span class="mono vs-val" id="vs-v-gate">${Math.round(gateTh)} dB</span>
            </div>
            <input type="range" class="og-range" min="-60" max="0" step="1" value="${gateTh}" data-input="range-val" data-target="vs-v-gate" data-unit=" dB" data-change="dev-set" data-device="${VOICE_DEV_ID}" data-setting="voice.apo.gate_thresh" />
            <div class="vs-scale"><span>-60 dB (Ouvert)</span><span>-36 dB (Idéal)</span><span>0 dB (Fermé)</span></div>
          </div>

          <div class="vs-divider"></div>

          <div class="vs-inline-head">
            <span class="field-label">Filtre passe-haut / De-Popper</span>
            <label class="switch">
              <input type="checkbox" ${hpfOn ? "checked" : ""} data-change="dev-set" data-device="${VOICE_DEV_ID}" data-setting="voice.apo.hpf_enable" aria-label="Activer filtre passe-haut" />
              <span class="track"></span>
            </label>
          </div>
          <div class="vs-slider-block ${hpfOn ? "" : "dim"}">
            <div class="vs-slider-top">
              <span class="muted small">Fréquence de coupure</span>
              <span class="mono vs-val" id="vs-v-hpf">${Math.round(hpfHz)} Hz</span>
            </div>
            <input type="range" class="og-range" min="50" max="250" step="5" value="${hpfHz}" data-input="range-val" data-target="vs-v-hpf" data-unit=" Hz" data-change="dev-set" data-device="${VOICE_DEV_ID}" data-setting="voice.apo.hpf_freq" />
          </div>
        </div>
      </div>

      <!-- COLONNE DROITE : ÉGALISEUR VOIX & DYNAMIQUE -->
      <div class="vs-col">
        <div class="card vs-card">
          <div class="vs-card-head">
            <div>
              <h2 class="card-title">Égaliseur Voix 3 Bandes</h2>
              <div class="card-desc">Sculpte la chaleur, la présence et la brillance de ta voix.</div>
            </div>
            <label class="switch">
              <input type="checkbox" ${veqOn ? "checked" : ""} data-change="dev-set" data-device="${VOICE_DEV_ID}" data-setting="voice.apo.veq_enable" aria-label="Activer égaliseur voix" />
              <span class="track"></span>
            </label>
          </div>

          <div class="${veqOn ? "" : "dim"}">
            <svg class="eq-graph vs-eq-svg" id="vs-eq-svg" viewBox="0 0 420 92" role="img" aria-label="Courbe égaliseur voix" data-low="${eqLow}" data-mid="${eqMid}" data-high="${eqHigh}"></svg>
            <div class="vs-eq-faders">
              ${[
                { id: "voice.apo.veq_low", key: "low", label: "Graves", freq: "180 Hz", val: eqLow },
                { id: "voice.apo.veq_mid", key: "mid", label: "Médiums", freq: "1,2 kHz", val: eqMid },
                { id: "voice.apo.veq_high", key: "high", label: "Aigus", freq: "5,5 kHz", val: eqHigh },
              ].map((b) => `
                <div class="eq-band">
                  <span class="eq-db" id="vs-eq-${b.key}">${fmtDb(b.val)}</span>
                  <div class="eq-vslider-wrap">
                    <input type="range" class="eq-vslider" min="-12" max="12" step="0.5" value="${b.val}" data-input="voice-eq" data-band="${b.key}" data-change="dev-set" data-device="${VOICE_DEV_ID}" data-setting="${b.id}" aria-label="${b.label}" />
                  </div>
                  <span class="eq-freq">${b.label}</span>
                  <span class="muted" style="font-size:10px">${b.freq}</span>
                </div>`).join("")}
            </div>
          </div>
        </div>

        <div class="card vs-card">
          <div class="vs-card-head">
            <div>
              <h2 class="card-title">Dynamique &amp; Niveau Broadcast</h2>
              <div class="card-desc">Volume constant sans saturation, même quand tu chuchotes ou cries.</div>
            </div>
          </div>

          <div class="vs-slider-block">
            <div class="vs-slider-top">
              <span class="field-label">Gain d'entrée micro</span>
              <span class="mono vs-val" id="vs-v-gain">${fmtDb(gainDb)}</span>
            </div>
            <input type="range" class="og-range" min="-12" max="20" step="0.5" value="${gainDb}" data-input="range-val" data-target="vs-v-gain" data-unit=" dB" data-change="dev-set" data-device="${VOICE_DEV_ID}" data-setting="voice.apo.gain_db" />
          </div>

          <div class="vs-dyn-grid">
            <div class="vs-dyn-box">
              <div class="vs-inline-head">
                <span class="field-label">Compresseur</span>
                <label class="switch">
                  <input type="checkbox" ${compOn ? "checked" : ""} data-change="dev-set" data-device="${VOICE_DEV_ID}" data-setting="voice.apo.comp_enable" aria-label="Activer compresseur" />
                  <span class="track"></span>
                </label>
              </div>
              <div class="${compOn ? "" : "dim"}">
                <div class="vs-slider-top mt-8"><span class="muted small">Seuil</span><span class="mono small" id="vs-v-cth">${Math.round(compTh)} dB</span></div>
                <input type="range" class="og-range" min="-40" max="0" step="1" value="${compTh}" data-input="range-val" data-target="vs-v-cth" data-unit=" dB" data-change="dev-set" data-device="${VOICE_DEV_ID}" data-setting="voice.apo.comp_thresh" />
                ${ex ? `
                  <div class="vs-slider-top mt-8"><span class="muted small">Ratio</span><span class="mono small" id="vs-v-cr">${compRatio.toFixed(1)}:1</span></div>
                  <input type="range" class="og-range" min="1" max="10" step="0.5" value="${compRatio}" data-input="range-val" data-target="vs-v-cr" data-unit=":1" data-change="dev-set" data-device="${VOICE_DEV_ID}" data-setting="voice.apo.comp_ratio" />` : ""}
              </div>
            </div>

            <div class="vs-dyn-box">
              <div class="vs-inline-head">
                <span class="field-label">De-Esser &amp; Limiteur</span>
                <label class="switch">
                  <input type="checkbox" ${desOn ? "checked" : ""} data-change="dev-set" data-device="${VOICE_DEV_ID}" data-setting="voice.apo.deesser_enable" aria-label="Activer De-Esser" />
                  <span class="track"></span>
                </label>
              </div>
              <div class="${desOn ? "" : "dim"}">
                <div class="vs-slider-top mt-8"><span class="muted small">Seuil « S »</span><span class="mono small" id="vs-v-des">${Math.round(desTh)} dB</span></div>
                <input type="range" class="og-range" min="-40" max="0" step="1" value="${desTh}" data-input="range-val" data-target="vs-v-des" data-unit=" dB" data-change="dev-set" data-device="${VOICE_DEV_ID}" data-setting="voice.apo.deesser_thresh" />
              </div>
              <div class="vs-slider-top mt-8"><span class="muted small">Boost Limiteur</span><span class="mono small" id="vs-v-lim">+${limBoost.toFixed(1)} dB</span></div>
              <input type="range" class="og-range" min="0" max="12" step="0.5" value="${limBoost}" data-input="range-val" data-target="vs-v-lim" data-unit=" dB" data-change="dev-set" data-device="${VOICE_DEV_ID}" data-setting="voice.apo.limiter_boost" />
            </div>
          </div>
        </div>
      </div>
    </div>
  `;
}

export function renderVoiceEqSvg(override = null) {
  const svg = document.getElementById("vs-eq-svg");
  if (!svg) return;
  const low = override ? override.low : num(svg.dataset.low, 0);
  const mid = override ? override.mid : num(svg.dataset.mid, 0);
  const high = override ? override.high : num(svg.dataset.high, 0);
  const W = 420, H = 92, padY = 12;
  const yOf = (db) => padY + ((12 - Math.max(-12, Math.min(12, db))) / 24) * (H - padY * 2);
  const pts = [
    [16, yOf(low)],
    [95, yOf(low)],
    [210, yOf(mid)],
    [325, yOf(high)],
    [404, yOf(high)],
  ];
  let d = `M ${pts[0][0]} ${pts[0][1].toFixed(1)}`;
  for (let i = 0; i < pts.length - 1; i++) {
    const [x0, y0] = pts[i];
    const [x1, y1] = pts[i + 1];
    const cx = (x0 + x1) / 2;
    d += ` C ${cx.toFixed(1)} ${y0.toFixed(1)}, ${cx.toFixed(1)} ${y1.toFixed(1)}, ${x1} ${y1.toFixed(1)}`;
  }
  const zeroY = yOf(0).toFixed(1);
  const area = `${d} L 404 ${zeroY} L 16 ${zeroY} Z`;
  svg.innerHTML = `
    <defs>
      <linearGradient id="vsEqGrad" x1="0" y1="0" x2="0" y2="1">
        <stop offset="0%" stop-color="#00D4FF" stop-opacity="0.32"/>
        <stop offset="100%" stop-color="#00D4FF" stop-opacity="0.02"/>
      </linearGradient>
    </defs>
    <line x1="16" y1="${zeroY}" x2="404" y2="${zeroY}" stroke="rgba(255,255,255,0.14)" stroke-dasharray="4 4"/>
    <path d="${area}" fill="url(#vsEqGrad)"/>
    <path d="${d}" fill="none" stroke="#00D4FF" stroke-width="2.5" stroke-linecap="round"/>
    ${[pts[1], pts[2], pts[3]].map(([x, y]) => `<circle cx="${x}" cy="${y.toFixed(1)}" r="4.5" fill="#090b10" stroke="#00D4FF" stroke-width="2.2"/>`).join("")}
  `;
}

// ==================== ASSISTANT DE CALIBRATION GUIDÉ ====================
let calModal = null;

export function openVoiceCalibrationModal() {
  if (calModal || !S) return;
  const back = document.createElement("div");
  back.className = "modal-backdrop";
  back.id = "voice-cal-modal";
  calModal = {
    step: 0, // 0=intro, 1=noise, 2=voice, 3=done, -1=error
    el: back,
    timer: null,
    pct: 0,
    secsLeft: 3,
    noise: null,
    summary: null,
    err: "",
    cancelled: false,
    prevFocus: document.activeElement,
  };
  back.addEventListener("click", onCalClick);
  document.addEventListener("keydown", onCalKey, true);
  document.getElementById("modal-root").appendChild(back);
  modalStack.push(back);
  renderCalModal();
}

function closeCalModal(restoreIfMid = false) {
  if (!calModal) return;
  calModal.cancelled = true;
  if (calModal.timer) clearInterval(calModal.timer);
  document.removeEventListener("keydown", onCalKey, true);
  const idx = modalStack.indexOf(calModal.el);
  if (idx >= 0) modalStack.splice(idx, 1);
  calModal.el.remove();
  const pf = calModal.prevFocus;
  const wasMid = restoreIfMid && (calModal.step === 1 || calModal.step === 2);
  calModal = null;
  if (wasMid) {
    rpc("voice_calibrate_step", { phase: "cancel" }).then((st) => { if (st) applyState(st); }).catch(() => {});
  }
  if (pf && pf.isConnected && typeof pf.focus === "function") pf.focus();
}

function onCalKey(e) {
  if (!calModal || modalStack[modalStack.length - 1] !== calModal.el) return;
  if (e.key === "Escape") {
    e.preventDefault();
    e.stopPropagation();
    closeCalModal(true);
  } else if (e.key === "Tab") {
    trapFocus(calModal.el.querySelector(".modal"), e);
  }
}

function onCalClick(e) {
  if (!calModal) return;
  if (e.target === calModal.el) {
    closeCalModal(true);
    return;
  }
  const btn = e.target.closest("[data-cal]");
  if (!btn) return;
  const act = btn.dataset.cal;
  if (act === "close") closeCalModal(true);
  else if (act === "start") runCalSequence();
  else if (act === "retry") { calModal.step = 0; renderCalModal(); }
  else if (act === "finish-monitor") {
    closeCalModal(false);
    rpc("device_set", { device: VOICE_DEV_ID, setting: "voice.apo.mic_test", value: true })
      .then((st) => { if (st) applyState(st); toast("Écoute en direct activée", "ok"); })
      .catch((err) => toast(humanError(err && err.message), "err"));
  }
}

function startCountdown(durationMs) {
  if (calModal.timer) clearInterval(calModal.timer);
  const t0 = performance.now();
  calModal.pct = 0;
  calModal.secsLeft = Math.ceil(durationMs / 1000);
  calModal.timer = setInterval(() => {
    if (!calModal) return;
    const elapsed = performance.now() - t0;
    calModal.pct = Math.min(100, (elapsed / durationMs) * 100);
    calModal.secsLeft = Math.max(1, Math.ceil((durationMs - elapsed) / 1000));
    const bar = calModal.el.querySelector(".vs-cal-fill");
    const numEl = calModal.el.querySelector(".vs-cal-count");
    if (bar) bar.style.width = `${calModal.pct.toFixed(1)}%`;
    if (numEl) numEl.textContent = `${calModal.secsLeft} s`;
  }, 60);
}

async function runCalSequence() {
  if (!calModal) return;
  try {
    // Phase 1: Bruit ambiant & clavier (4 s)
    calModal.step = 1;
    calModal.secsLeft = 4;
    renderCalModal();
    startCountdown(4000);
    const noiseRes = await rpc("voice_calibrate_step", { phase: "noise" });
    if (!calModal || calModal.cancelled) return;
    if (calModal.timer) clearInterval(calModal.timer);
    calModal.noise = noiseRes;

    // Phase 2: Analyse de la voix (5 s)
    calModal.step = 2;
    calModal.secsLeft = 5;
    renderCalModal();
    startCountdown(5000);
    const voiceRes = await rpc("voice_calibrate_step", {
      phase: "voice",
      noise_peak_db: num(noiseRes && noiseRes.noise_peak_db, -45),
    });
    if (!calModal || calModal.cancelled) return;
    if (calModal.timer) clearInterval(calModal.timer);
    calModal.summary = voiceRes && voiceRes.summary;
    if (voiceRes && voiceRes.state) applyState(voiceRes.state);
    calModal.step = 3;
    renderCalModal();
    toast("Microphone calibré avec succès !", "ok");
  } catch (err) {
    if (!calModal || calModal.cancelled) return;
    if (calModal.timer) clearInterval(calModal.timer);
    calModal.err = humanError(err && err.message);
    calModal.step = -1;
    renderCalModal();
  }
}

function renderCalModal() {
  if (!calModal) return;
  const st = calModal.step;
  const dots = [0, 1, 2, 3].map((i) => `<span class="vs-step-dot ${st === i ? "active" : st > i ? "done" : ""}"></span>`).join("");

  let body = "";
  let foot = "";

  if (st === 0) {
    body = `
      <div class="vs-cal-badge">Assistant Studio · 2 étapes (9 secondes)</div>
      <h2 class="wizard-title">Calibration automatique du micro</h2>
      <p class="wizard-lead">OpenGear analyse ta pièce, ton clavier et ta voix (dynamique, spectre et sibilantes) pour régler automatiquement toute ta chaîne studio.</p>
      <div class="vs-cal-steps-preview">
        <div class="vs-cal-step-card">
          <div class="vs-cal-step-num">1</div>
          <div>
            <div class="field-label">Bruit ambiant &amp; clavier (4 s)</div>
            <div class="muted small">Reste silencieux et tape légèrement sur ton clavier / clique sur ta souris.</div>
          </div>
        </div>
        <div class="vs-cal-step-card">
          <div class="vs-cal-step-num">2</div>
          <div>
            <div class="field-label">Empreinte de ta voix (5 s)</div>
            <div class="muted small">Lis la phrase exemple à volume normal à ta distance habituelle du micro.</div>
          </div>
        </div>
      </div>`;
    foot = `
      <button type="button" class="btn btn-ghost" data-cal="close">Annuler</button>
      <button type="button" class="btn btn-primary" data-cal="start">Démarrer la calibration</button>`;
  } else if (st === 1) {
    body = `
      <div class="vs-cal-live">
        <div class="vs-cal-pulse amber">
          <span class="vs-cal-count">${calModal.secsLeft} s</span>
        </div>
        <div class="vs-cal-badge amber">Étape 1 / 2 · Analyse du bruit</div>
        <h2 class="wizard-title">Reste silencieux · tape sur ton clavier</h2>
        <p class="wizard-lead">Ne parle pas. Clique 2 ou 3 fois sur ta souris ou tape quelques touches pour calibrer la suppression anti-clavier.</p>
        <div class="vs-cal-bar"><div class="vs-cal-fill amber" style="width:${calModal.pct}%"></div></div>
      </div>`;
    foot = `<button type="button" class="btn btn-ghost" data-cal="close">Annuler</button>`;
  } else if (st === 2) {
    body = `
      <div class="vs-cal-live">
        <div class="vs-cal-pulse cyan">
          <span class="vs-cal-count">${calModal.secsLeft} s</span>
        </div>
        <div class="vs-cal-badge cyan">Étape 2 / 2 · Analyse de ta voix</div>
        <h2 class="wizard-title">Parle maintenant à voix normale</h2>
        <div class="vs-sample-phrase">« Bonjour, je calibre mon microphone avec OpenGear pour une voix claire et naturelle. »</div>
        <div class="vs-cal-bar"><div class="vs-cal-fill cyan" style="width:${calModal.pct}%"></div></div>
      </div>`;
    foot = `<button type="button" class="btn btn-ghost" data-cal="close">Annuler</button>`;
  } else if (st === 3) {
    const sm = calModal.summary || {};
    body = `
      <div class="vs-cal-badge emerald">Calibration terminée &amp; appliquée</div>
      <h2 class="wizard-title">Ton micro est réglé aux petits oignons</h2>
      <p class="wizard-lead">Les réglages optimaux ont été calculés pour ta pièce et appliqués en temps réel.</p>
      <div class="vs-cal-summary-grid">
        <div class="vs-sum-item"><span class="muted small">Bruit / clics mesurés</span><span class="mono vs-sum-v">${Math.round(num(sm.noise_peak_db, -45))} dBFS</span></div>
        <div class="vs-sum-item"><span class="muted small">Niveau de ta voix</span><span class="mono vs-sum-v">${Math.round(num(sm.voice_rms_db, -22))} dBFS</span></div>
        <div class="vs-sum-item"><span class="muted small">Gain appliqué</span><span class="mono vs-sum-v cyan">${fmtDb(sm.gain_db)}</span></div>
        <div class="vs-sum-item"><span class="muted small">Noise Gate</span><span class="mono vs-sum-v cyan">${Math.round(num(sm.gate_thresh_db, -36))} dB</span></div>
        <div class="vs-sum-item"><span class="muted small">RNNoise IA + VAD</span><span class="mono vs-sum-v emerald">${Math.round(num(sm.nr_strength_db, 20))} dB</span></div>
        <div class="vs-sum-item"><span class="muted small">EQ Voix (G / M / A)</span><span class="mono vs-sum-v">${fmtDb(sm.veq_low_db, 0)} / ${fmtDb(sm.veq_mid_db, 0)} / ${fmtDb(sm.veq_high_db, 0)}</span></div>
        <div class="vs-sum-item"><span class="muted small">Compresseur</span><span class="mono vs-sum-v">${Math.round(num(sm.comp_thresh_db, -18))} dB · ${num(sm.comp_ratio, 3).toFixed(1)}:1</span></div>
        <div class="vs-sum-item"><span class="muted small">De-Esser (sibilantes)</span><span class="mono vs-sum-v">${Math.round(num(sm.deesser_thresh_db, -20))} dB</span></div>
      </div>`;
    foot = `
      <button type="button" class="btn btn-secondary" data-cal="finish-monitor">Tester en direct (écoute)</button>
      <button type="button" class="btn btn-primary" data-cal="close">Terminer</button>`;
  } else {
    body = `
      <div class="vs-cal-badge err">Erreur</div>
      <h2 class="wizard-title">La calibration n'a pas pu aboutir</h2>
      <p class="wizard-lead">${esc(calModal.err || "Impossible de lire le microphone par défaut.")}</p>`;
    foot = `
      <button type="button" class="btn btn-ghost" data-cal="close">Fermer</button>
      <button type="button" class="btn btn-primary" data-cal="retry">Réessayer</button>`;
  }

  calModal.el.innerHTML = `
    <div class="modal vs-cal-dialog" role="dialog" aria-modal="true" aria-label="Calibration du microphone">
      <div class="vs-cal-dots">${dots}</div>
      <div class="modal-body">${body}</div>
      <div class="modal-foot">${foot}</div>
    </div>`;
}
