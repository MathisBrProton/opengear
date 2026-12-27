import { ICONS, LABEL_FMT, arr, cssVar, esc, num } from "../utils.js";
import { S, applyState, deviceById, isExpert } from "../state.js";
import { modalStack, trapFocus } from "../modals.js";
import { humanError, rpc, toast } from "../ipc.js";
import { t, translateDom } from "../i18n.js";
import { emptyState, pageHeader, sliderRow, sw, switchRow } from "../components.js";

const VOICE_DEV_ID = "platform:voice-apo";

const PRESETS = [
  { id: "broadcaster1", title: "Broadcaster 1", desc: "Chaud et équilibré, façon radio" },
  { id: "broadcaster2", title: "Broadcaster 2", desc: "Présence et clarté vocale" },
  { id: "discord", title: "Voix claire", desc: "Pour Discord, avec anti-clavier" },
  { id: "fm_radio", title: "Station FM", desc: "Graves ronds" },
  { id: "default", title: "Neutre", desc: "Sans coloration" },
];

function fmtDb(v, decimals = 1) {
  const n = num(v, 0);
  const s = n.toFixed(decimals).replace(/\.0$/, "");
  return `${n > 0 ? "+" : ""}${s} dB`;
}

export function viewVoice() {
  const dev = deviceById(VOICE_DEV_ID);
  if (!dev) {
    return `
      ${pageHeader("Studio voix")}
      <div class="page-body">${emptyState(
        "Aucun microphone détecté",
        "Branche un micro ou un casque, puis lance la recherche.",
        `<button type="button" class="btn btn-primary" data-act="rescan">${ICONS.refresh}Rechercher les micros</button>`,
      )}</div>`;
  }

  const setting = (id) => arr(dev.settings).find((x) => x.id === `voice.apo.${id}`);
  const val = (id, fallback) => { const s = setting(id); return s ? s.value : fallback; };
  const micSetting = setting("target_mic");
  const mics = arr(micSetting && micSetting.control && micSetting.control.options);
  const targetMic = String(val("target_mic", "none"));
  const attached = targetMic !== "none";
  const monitoring = !!val("mic_test", false);
  const preset = String(val("preset", "custom"));
  const statusSpec = arr(dev.specs).find((sp) => sp.label === "Statut temps réel");
  const isLive = statusSpec && /Actif dans audiodg/i.test(statusSpec.value);
  const status = !attached ? ["", "Aucun micro choisi"] : isLive ? ["emerald", "Actif sur ce micro"] : ["", "Prêt"];

  const data = (id) => ({ device: VOICE_DEV_ID, setting: `voice.apo.${id}` });
  const slider = (label, id, fallback, min, max, step, unit) => {
    const v = num(val(id, fallback));
    return sliderRow(label, { min, max, step, value: v, input: "label", change: "dev-set", data: { ...data(id), unit }, display: `${v} ${unit}` });
  };
  // How sure the detector must be that it hears a voice. The noise itself is always removed in full.
  const nr = num(val("nr_strength", 16));
  const strictness = sliderRow("Sévérité", { min: 0.5, max: 24, step: 0.5, value: nr, input: "label", change: "dev-set", data: { ...data("nr_strength"), fmt: "strict" }, display: LABEL_FMT.strict(nr) });
  /** One processing stage: a switch, then its parameters, dimmed while it is off. */
  const stage = (label, enableId, help, params) => {
    const on = !!val(enableId, true);
    return `<div class="vs-stage">${switchRow(on, label, "dev-set", data(enableId), { help })}<div class="${on ? "" : "dim"}">${params}</div></div>`;
  };
  const bands = [
    { id: "veq_low", key: "low", label: "Graves" },
    { id: "veq_mid", key: "mid", label: "Médiums" },
    { id: "veq_high", key: "high", label: "Aigus" },
  ].map((b) => ({ ...b, val: num(val(b.id, 0)) }));
  const eqOn = !!val("veq_enable", true);

  return `
    ${pageHeader("Studio voix", {
      actions: `
        <button type="button" class="btn btn-sm ${monitoring ? "btn-primary" : "btn-ghost"}" data-act="dev-set" data-device="${VOICE_DEV_ID}" data-setting="voice.apo.mic_test" data-json="${!monitoring}" aria-pressed="${monitoring}">${monitoring ? "Arrêter l'écoute" : "M'écouter"}</button>
        <button type="button" class="btn btn-sm btn-secondary" data-act="voice-calibrate">Calibrer mon micro</button>
        ${sw(!!val("enable", false), "Traitement actif", "dev-set", data("enable"))}`,
    })}
    ${!attached ? `
      <div class="alert warn">
        <span class="alert-icon">${ICONS.warn}</span>
        <div class="grow">Choisis ton micro pour commencer. OpenGear s'y attache (droits administrateur requis) et redémarre brièvement le son de Windows.</div>
      </div>` : ""}
    <div class="page-body stage-body">
      <section class="card vs-bar">
        <div class="vs-mic">
          <label class="muted small" for="vs-mic-select">Micro</label>
          <select id="vs-mic-select" class="og-select" data-change="dev-set" data-device="${VOICE_DEV_ID}" data-setting="voice.apo.target_mic">
            ${mics.map((m) => `<option value="${esc(m.id)}" ${m.id === targetMic ? "selected" : ""}>${esc(m.label)}</option>`).join("")}
          </select>
          <span class="pill ${status[0]}"><span class="dot"></span>${status[1]}</span>
        </div>
        <div class="row" role="group" aria-label="Préréglages">
          ${PRESETS.map((p) => `<button type="button" class="chip ${preset === p.id ? "active" : ""}" data-act="dev-set" data-device="${VOICE_DEV_ID}" data-setting="voice.apo.preset" data-json="${esc(JSON.stringify(p.id))}" aria-pressed="${preset === p.id}" title="${esc(p.desc)}">${esc(p.title)}</button>`).join("")}
        </div>
        <div class="vs-meter">
          <span class="muted small">Niveau du micro</span>
          <div class="vs-track" role="meter" aria-label="Niveau du micro" aria-valuemin="-60" aria-valuemax="0"><i class="vs-fill" id="vs-fill"></i><i class="vs-peak" id="vs-peak"></i></div>
          <span class="vs-verdict" id="vs-verdict">Ouverture du micro…</span>
        </div>
      </section>
      <div class="stage-panels">
        <section class="card panel">
          <div class="panel-head"><h2 class="card-title">Nettoyer</h2></div>
          <div class="panel-scroll" data-scroll="voice-clean">
            ${stage("Suppression du bruit", "nr_enable", "Clavier, clics, ventilateurs : seule ta voix passe.", strictness)}
            ${stage("Silence entre les phrases", "gate_enable", "Coupe ce qui est plus faible que ta voix.", slider("Seuil", "gate_thresh", -40, -60, 0, 1, "dB"))}
            ${stage("Souffles et chocs", "hpf_enable", "Retire les graves inutiles sous cette fréquence.", slider("Coupure", "hpf_freq", 100, 50, 250, 5, "Hz"))}
          </div>
        </section>
        <section class="card panel">
          <div class="panel-head"><h2 class="card-title">Timbre</h2>${sw(eqOn, `<span class="sr-only">Activer le timbre</span>`, "dev-set", data("veq_enable"))}</div>
          <div class="vs-eq ${eqOn ? "" : "dim"}">
            <svg class="eq-graph" id="vs-eq-svg" role="img" aria-label="Courbe égaliseur voix" ${bands.map((b) => `data-${b.key}="${b.val}"`).join(" ")}></svg>
            <div class="eq-faders three">
              ${bands.map((b) => `
                <div class="eq-band">
                  <span class="eq-db" id="vs-eq-${b.key}">${fmtDb(b.val)}</span>
                  <div class="eq-vslider-wrap"><input type="range" class="eq-vslider" min="-12" max="12" step="0.5" value="${b.val}" data-input="voice-eq" data-band="${b.key}" data-change="dev-set" data-device="${VOICE_DEV_ID}" data-setting="voice.apo.${b.id}" aria-label="${b.label}" /></div>
                  <span class="eq-freq">${b.label}</span>
                </div>`).join("")}
            </div>
          </div>
        </section>
        <section class="card panel">
          <div class="panel-head"><h2 class="card-title">Niveau</h2></div>
          <div class="panel-scroll" data-scroll="voice-level">
            <div class="vs-stage">
              ${slider("Gain du micro", "gain_db", 0, -12, 20, 0.5, "dB")}
              ${slider("Volume final", "limiter_boost", 0, 0, 12, 0.5, "dB")}
            </div>
            ${stage("Compression", "comp_enable", "Un volume constant, que tu chuchotes ou que tu cries.", `
              ${slider("Seuil", "comp_thresh", -20, -40, 0, 1, "dB")}
              ${isExpert() ? slider("Ratio", "comp_ratio", 3, 1, 10, 0.5, ": 1") : ""}`)}
            ${stage("Atténuer les « s »", "deesser_enable", "", slider("Seuil", "deesser_thresh", -20, -40, 0, 1, "dB"))}
          </div>
        </section>
      </div>
    </div>`;
}

// ==================== NIVEAU EN DIRECT ====================
const meter = { at: 0, askedAt: 0, on: false, failed: false, history: [] };

/** Verdict on the last two seconds: `[state, text]`. Speech aims at -18 dBFS on average. */
export function micVerdict(history) {
  const peak = Math.max(-100, ...history.map((x) => x.peak));
  const rms = Math.max(-100, ...history.map((x) => x.rms));
  if (peak >= -1.2 && rms > -9) return ["err", "Trop fort : baisse le gain"];
  if (rms > -9) return ["warn", "Un peu fort"];
  if (rms > -26) return ["ok", "Bon niveau"];
  if (rms > -45) return ["warn", "Faible : monte le gain"];
  return ["", "Parle pour voir ton niveau"];
}

function drawMeter() {
  const fill = document.getElementById("vs-fill");
  if (!fill) return;
  const pct = (db) => Math.max(0, Math.min(100, ((db + 60) / 60) * 100));
  const last = meter.history[meter.history.length - 1];
  const fresh = !!last && performance.now() - last.t < 1500;
  const [state, text] = fresh ? micVerdict(meter.history) : ["", meter.failed ? "Micro indisponible" : "Ouverture du micro…"];
  fill.style.width = `${fresh ? pct(last.rms) : 0}%`;
  fill.dataset.state = state;
  fill.parentElement.setAttribute("aria-valuenow", String(fresh ? Math.round(last.rms) : -60));
  document.getElementById("vs-peak").style.left = `${fresh ? pct(Math.max(...meter.history.map((x) => x.peak))) : 0}%`;
  const verdict = document.getElementById("vs-verdict");
  if (verdict.dataset.text !== text) {
    verdict.dataset.text = text;
    verdict.textContent = t(text);
  }
}

window.__ogMicLevel = (peak, rms) => {
  const now = performance.now();
  meter.at = now;
  meter.failed = false;
  meter.history = meter.history.filter((x) => now - x.t < 2000);
  meter.history.push({ t: now, peak, rms });
  drawMeter();
};

/**
 * Keep the microphone open while its screen is shown, and only then. The engine stops by itself
 * when the window is hidden or the microphone unplugged: ask again when the levels stop coming.
 */
export function syncMicMeter(shown) {
  const now = performance.now();
  if (!shown) {
    if (meter.on) rpc("mic_meter", { on: false }).catch(() => {});
    Object.assign(meter, { on: false, askedAt: 0, history: [] });
    return;
  }
  if (now - meter.at < 1500 || now - meter.askedAt < 4000) return;
  meter.askedAt = now;
  meter.on = true;
  rpc("mic_meter", { on: true }).catch(() => { meter.failed = true; drawMeter(); });
}

export function renderVoiceEqSvg(override = null) {
  const svg = document.getElementById("vs-eq-svg");
  if (!svg) return;
  const low = override ? override.low : num(svg.dataset.low, 0);
  const mid = override ? override.mid : num(svg.dataset.mid, 0);
  const high = override ? override.high : num(svg.dataset.high, 0);
  const W = svg.clientWidth || 320, H = svg.clientHeight || 120, pad = 16;
  svg.setAttribute("viewBox", `0 0 ${W} ${H}`);
  const line = cssVar("--accent", "#EDEDEF");
  const yOf = (db) => pad + ((12 - Math.max(-12, Math.min(12, db))) / 24) * (H - pad * 2);
  // Knobs sit above the three faders (centres of three equal columns).
  const pts = [[pad, yOf(low)], [W / 6, yOf(low)], [W / 2, yOf(mid)], [(W * 5) / 6, yOf(high)], [W - pad, yOf(high)]];
  let d = `M ${pts[0][0]} ${pts[0][1].toFixed(1)}`;
  for (let i = 0; i < pts.length - 1; i++) {
    const [x0, y0] = pts[i];
    const [x1, y1] = pts[i + 1];
    const cx = ((x0 + x1) / 2).toFixed(1);
    d += ` C ${cx} ${y0.toFixed(1)}, ${cx} ${y1.toFixed(1)}, ${x1.toFixed(1)} ${y1.toFixed(1)}`;
  }
  const zeroY = yOf(0).toFixed(1);
  svg.innerHTML = `
    <line x1="${pad}" y1="${zeroY}" x2="${W - pad}" y2="${zeroY}" stroke="rgba(255,255,255,0.14)" stroke-dasharray="4 4"/>
    <path d="${d}" fill="none" stroke="${line}" stroke-width="2" stroke-linecap="round"/>
    ${pts.slice(1, 4).map(([x, y]) => `<circle cx="${x.toFixed(1)}" cy="${y.toFixed(1)}" r="4" fill="${line}"/>`).join("")}`;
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
      noise_rms_db: num(noiseRes && noiseRes.noise_rms_db, -60),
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
      <div class="vs-cal-badge">2 étapes · 9 secondes</div>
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
      <div class="vs-cal-badge emerald">Calibration terminée et appliquée</div>
      <h2 class="wizard-title">Ton micro est réglé</h2>
      <p class="wizard-lead">Les réglages optimaux ont été calculés pour ta pièce et appliqués en temps réel.</p>
      <div class="vs-cal-summary-grid">
        <div class="vs-sum-item"><span class="muted small">Bruit / clics mesurés</span><span class="vs-sum-v">${Math.round(num(sm.noise_peak_db, -45))} dBFS</span></div>
        <div class="vs-sum-item"><span class="muted small">Niveau de ta voix</span><span class="vs-sum-v">${Math.round(num(sm.voice_rms_db, -22))} dBFS</span></div>
        <div class="vs-sum-item"><span class="muted small">Gain appliqué</span><span class="vs-sum-v cyan">${fmtDb(sm.gain_db)}</span></div>
        <div class="vs-sum-item"><span class="muted small">Seuil de silence</span><span class="vs-sum-v cyan">${Math.round(num(sm.gate_thresh_db, -36))} dB</span></div>
        <div class="vs-sum-item"><span class="muted small">Suppression du bruit</span><span class="vs-sum-v emerald">${LABEL_FMT.strict(num(sm.nr_strength_db, 20))}</span></div>
        <div class="vs-sum-item"><span class="muted small">Timbre (graves / médiums / aigus)</span><span class="vs-sum-v">${fmtDb(sm.veq_low_db, 0)} / ${fmtDb(sm.veq_mid_db, 0)} / ${fmtDb(sm.veq_high_db, 0)}</span></div>
        <div class="vs-sum-item"><span class="muted small">Compresseur</span><span class="vs-sum-v">${Math.round(num(sm.comp_thresh_db, -18))} dB · ${num(sm.comp_ratio, 3).toFixed(1)}:1</span></div>
        <div class="vs-sum-item"><span class="muted small">Atténuation des « s »</span><span class="vs-sum-v">${Math.round(num(sm.deesser_thresh_db, -20))} dB</span></div>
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
      <div>${body}</div>
      <div class="modal-actions">${foot}</div>
    </div>`;
  translateDom(calModal.el);
}
