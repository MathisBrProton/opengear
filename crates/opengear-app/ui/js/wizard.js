// First-run wizard.
import { seg } from "./components.js";
import { translateDom } from "./i18n.js";
import { call, setBusy, toast } from "./ipc.js";
import { modalStack, trapFocus } from "./modals.js";
import { render } from "./router.js";
import { S, devicesList, local, ui, updateChrome } from "./state.js";
import { ICONS, arr, esc, plural } from "./utils.js";
import { presetCard } from "./views/home.js";

let wiz = null;

export function openWizard() {
  if (wiz || !S) return;
  const back = document.createElement("div");
  back.className = "modal-backdrop";
  back.id = "wizard";
  wiz = { step: 0, preset: null, mode: ui().onboarding_done ? ui().mode : "simple", el: back, prevFocus: document.activeElement, busy: false };
  back.addEventListener("click", onWizardClick);
  document.addEventListener("keydown", onWizardKey, true);
  document.getElementById("modal-root").appendChild(back);
  modalStack.push(back);
  renderWizard();
}

function closeWizard() {
  if (!wiz) return;
  document.removeEventListener("keydown", onWizardKey, true);
  const i = modalStack.indexOf(wiz.el);
  if (i >= 0) modalStack.splice(i, 1);
  wiz.el.remove();
  const pf = wiz.prevFocus;
  wiz = null;
  if (pf && pf.isConnected && typeof pf.focus === "function") pf.focus();
}

function onWizardKey(e) {
  if (!wiz || modalStack[modalStack.length - 1] !== wiz.el) return;
  if (e.key === "Escape") {
    e.preventDefault();
    e.stopPropagation();
    skipWizard();
  } else if (e.key === "Tab") {
    trapFocus(wiz.el.querySelector(".modal"), e);
  }
}

function renderWizard() {
  if (!wiz) return;
  const devs = S ? arr(S.device_list).length : 0;
  const presets = S.presets;
  const step = wiz.step;
  const chosen = presets.find((p) => p.id === wiz.preset);
  let body = "";
  if (step === 0) {
    const devRows = devicesList();
    const n = devRows.length;
    body = `
      <h2 class="wizard-title" id="wiz-title">Bienvenue dans OpenGear</h2>
      <p class="wizard-lead">${n ? `OpenGear a trouvé ${plural(n, "appareil", "appareils")} sur ce PC :` : "Aucun appareil compatible n'est branché pour l'instant."}</p>
      ${n ? `<div class="wiz-dev-list mb-16">${devRows.map((d) => `
        <div class="wiz-dev">
          <span class="glyph">${ICONS[d.icon] || ICONS.chip}</span>
          <div class="min-w-0"><div class="dev-item-name">${esc(d.name)}</div><div class="dev-item-sub">${esc(d.vendor)} · ${esc(d.type)}</div></div>
        </div>`).join("")}</div>` : ""}
      <div class="note">Tu pourras configurer l'éclairage, la ventilation et les macros hors ligne sans compte ni télémétrie.</div>`;
  } else if (step === 1) {
    body = `
      <h2 class="wizard-title" id="wiz-title">Que veux-tu faire ?</h2>
      <p class="wizard-lead">Choisis une ambiance de départ. Tu pourras tout ajuster ensuite, ou annuler ce choix.</p>
      <div class="preset-strip" role="radiogroup" aria-labelledby="wiz-title">
        ${presets.map((p) => presetCard(p, { act: "wiz-preset", pressed: wiz.preset === p.id })).join("")}
        <button type="button" class="preset-card" data-act="wiz-preset" data-preset="" aria-pressed="${!wiz.preset}">
          <span class="preset-icon">${ICONS.check}</span><span class="preset-label">Garder mes réglages</span><span class="preset-desc">Ne rien changer pour l'instant.</span>
        </button>
      </div>`;
  } else {
    body = `
      <h2 class="wizard-title" id="wiz-title">C'est prêt</h2>
      <p class="wizard-lead">Voici ce qui va être appliqué :</p>
      <div class="recap">
        <div class="recap-row"><span class="muted">Appareils détectés</span><strong>${devs}</strong></div>
        <div class="recap-row"><span class="muted">Préréglage</span><strong>${esc(chosen ? chosen.label : "Réglages actuels conservés")}</strong></div>
        <div class="recap-row"><span class="muted">Affichage</span>${seg([["simple", "Simple (recommandé)"], ["expert", "Expert"]], wiz.mode, "wiz-mode")}</div>
      </div>
      <div class="muted small mt-12">Le mode Simple masque les réglages risqués (écriture en mémoire des appareils, ventilation manuelle…). Tu peux changer à tout moment dans Système › Préférences.</div>`;
  }
  wiz.el.innerHTML = `
    <div class="modal wizard" role="dialog" aria-modal="true" aria-labelledby="wiz-title">
      <div class="wizard-head">
        <span class="card-eyebrow">Étape ${step + 1} sur 3</span>
        <div class="wizard-steps" aria-hidden="true">${[0, 1, 2].map((s) => `<span class="wizard-step-dot ${s <= step ? "done" : ""}"></span>`).join("")}</div>
      </div>
      <div class="wizard-body">${body}</div>
      <div class="wizard-foot">
        <button type="button" class="btn btn-ghost" data-act="wiz-skip">Passer l'assistant</button>
        <div class="row">
          ${step > 0 ? `<button type="button" class="btn btn-secondary" data-act="wiz-back">Retour</button>` : ""}
          ${step < 2 ? `<button type="button" class="btn btn-primary" data-act="wiz-next" id="wiz-primary">Suivant</button>` : `<button type="button" class="btn btn-primary" data-act="wiz-finish" id="wiz-primary">Terminer</button>`}
        </div>
      </div>
    </div>`;
  const p = wiz.el.querySelector("#wiz-primary");
  translateDom(wiz.el);
  setTimeout(() => p && p.focus(), 0);
}

/** Devices found while the wizard shows them. */
export function refreshWizard() {
  if (wiz && wiz.step === 0) renderWizard();
}

async function onWizardClick(e) {
  const el = e.target.closest("[data-act]");
  if (!el || !wiz || wiz.busy) return;
  e.stopPropagation();
  const a = el.dataset.act;
  if (a === "wiz-next") { wiz.step = Math.min(2, wiz.step + 1); renderWizard(); }
  else if (a === "wiz-back") { wiz.step = Math.max(0, wiz.step - 1); renderWizard(); }
  else if (a === "wiz-skip") skipWizard();
  else if (a === "wiz-preset") {
    wiz.preset = el.dataset.preset || null;
    wiz.el.querySelectorAll("[data-act='wiz-preset']").forEach((b) => b.setAttribute("aria-pressed", String((b.dataset.preset || null) === wiz.preset)));
  } else if (a === "wiz-mode") {
    wiz.mode = el.dataset.val;
    renderWizard();
  } else if (a === "wiz-finish") {
    wiz.busy = true;
    setBusy(el, true);
    const preset = wiz.preset;
    const mode = wiz.mode;
    if (preset) await call("apply_preset", { preset }, { silent: true });
    const ok = await call("set_ui_prefs", { onboarding_done: true, ui_mode: mode }, { silent: true, quietError: !S.ui });
    if (!ok && !S.ui) local.uiModeOverride = mode;
    closeWizard();
    local.tab = "home";
    updateChrome();
    render();
    toast(preset ? "Tout est prêt : préréglage appliqué. Tu peux l'annuler depuis la barre d'état." : "Tout est prêt !", "ok");
  }
}

function skipWizard() {
  closeWizard();
  call("set_ui_prefs", { onboarding_done: true }, { silent: true, quietError: true });
}
