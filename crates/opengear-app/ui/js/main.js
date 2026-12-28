// Entry point: sends each click and change to its action, receives what the backend pushes.
import { updateTelemetryDom } from "./components.js";
import "./desk-canvas.js";
import { translateDom } from "./i18n.js";
import { doRedo, doUndo, humanError, rpc, setStatus, toast } from "./ipc.js";
import { loadDiagnostics } from "./loads.js";
import { modalStack } from "./modals.js";
import { openPalette } from "./palette.js";
import { startRgbPreviewLoop } from "./rgb-preview.js";
import { go, softRender } from "./router.js";
import { S, applyState, devicesList, local, pushTelemetrySample, ui } from "./state.js";
import { ICONS, arr, esc, plural } from "./utils.js";
import { startSocdPolling } from "./views/input.js";
import { syncMicMeter } from "./views/voice.js";
import { openWizard, refreshWizard } from "./wizard.js";
import * as lighting from "./actions/lighting.js";
import * as devices from "./actions/devices.js";
import * as cooling from "./actions/cooling.js";
import * as input from "./actions/input.js";
import * as profiles from "./actions/profiles.js";
import * as app from "./actions/app.js";

const DOMAINS = [lighting, devices, cooling, input, profiles, app];
const handlers = (kind) => Object.assign({}, ...DOMAINS.map((d) => d[kind]));
const ACT = {
  ...handlers("ACT"),
  palette: () => openPalette(runEntry),
};
const CHANGE = handlers("CHANGE");
const INPUT = handlers("INPUT");

/** Carry out a search result exactly like the button it stands for. */
function runEntry(entry) {
  const el = document.createElement("button");
  Object.entries(entry.data).forEach(([k, v]) => { el.dataset[k] = v; });
  el.textContent = entry.label;
  ACT[entry.act](el);
}

document.addEventListener("click", (ev) => {
  const el = ev.target.closest("[data-act]");
  if (!el || el.closest("#wizard")) return;
  if (el.disabled || el.getAttribute("aria-busy") === "true") return;
  const fn = ACT[el.dataset.act];
  if (fn) {
    ev.preventDefault();
    if (!S && el.dataset.act !== "nav") return;
    fn(el, ev);
  }
});

document.addEventListener("change", (ev) => {
  const el = ev.target.closest("[data-change]");
  if (!el || !S) return;
  const fn = CHANGE[el.dataset.change];
  if (fn) fn(el, ev);
});

document.addEventListener("input", (ev) => {
  const el = ev.target.closest("[data-input]");
  if (!el || !S) return;
  const fn = INPUT[el.dataset.input];
  if (fn) fn(el, ev);
});

document.addEventListener("keydown", (ev) => {
  if (ev.key !== "Enter" || !ev.target || ev.target.tagName !== "INPUT") return;
  const field = ev.target;
  if (field.classList.contains("title-input")) { ev.preventDefault(); field.blur(); return; }
  // Fields whose Enter adds an entry, without a button of their own.
  const add = { "linked-app": "linked-add", "socd-app": "socd-app" }[field.id];
  if (add) { ev.preventDefault(); ACT[add](field); return; }
  const act = { "new-profile": "create-profile", "mac-text": "bind-text", "m-bind-text": "m-bind-text" }[field.id];
  if (act) {
    const b = document.querySelector(`[data-act="${act}"]`);
    if (b) { ev.preventDefault(); b.click(); }
  }
});

// App-wide shortcuts. Digits go by position, so that they also work on an AZERTY board.
document.addEventListener("keydown", (ev) => {
  if (!ev.ctrlKey || ev.altKey || ev.metaKey || !S || modalStack.length) return;
  if (S.system_prefs.macro_recording) return;
  const digit = /^Digit([1-8])$/.exec(ev.code);
  const typing = /^(INPUT|TEXTAREA)$/.test(ev.target.tagName) && !["range", "checkbox", "color", "radio"].includes(ev.target.type);
  const key = ev.key.toLowerCase();
  if (!typing && ui().can_redo && (ev.shiftKey ? key === "z" : key === "y")) doRedo();
  else if (ev.shiftKey) return;
  else if (key === "k") openPalette(runEntry);
  else if (digit) go(document.querySelectorAll(".nav-item")[Number(digit[1]) - 1].dataset.tab);
  else if (key === "z" && !typing && ui().can_undo) doUndo();
  else return;
  ev.preventDefault();
});

// ==================== BACKEND PUSHES ====================
const deviceSignature = () => {
  if (!S) return "";
  return arr(S.device_list).map((d) => d.info.id).join("|");
};

window.__ogTelemetry = (tel) => {
  if (!S || !tel) return;
  S.telemetry = tel;
  pushTelemetrySample(tel);
  updateTelemetryDom(tel);
  syncMicMeter(local.tab === "voice");
};

window.__ogHotplug = (st) => {
  if (!st || !st.config) return;
  const before = S ? deviceSignature() : "";
  applyState(st, false);
  softRender();
  const after = deviceSignature();
  if (before && before !== after) toast("Appareils mis à jour : la liste a été actualisée automatiquement.", "info");
  refreshWizard();
};

// ==================== BOOT ====================
startSocdPolling();
startRgbPreviewLoop();

async function bootWithRetry(retriesLeft = 2) {
  const shell = document.querySelector(".app-shell");
  if (shell) shell.classList.add("is-offline");
  try {
    const st = await rpc("get_state", {}, 25_000);
    applyState(st);
    if (shell) shell.classList.remove("is-offline");
    const n = devicesList().length;
    setStatus(n ? `Prêt : ${plural(n, "appareil actif", "appareils actifs")}.` : "Prêt : aucun appareil détecté pour l'instant.", "ok");
    loadDiagnostics();
    if (!ui().onboarding_done) openWizard();
  } catch (e) {
    if (retriesLeft > 0) {
      setStatus("Reconnexion au moteur OpenGear…", "busy");
      setTimeout(() => bootWithRetry(retriesLeft - 1), 1500);
      return;
    }
    const main = document.getElementById("main-content");
    main.innerHTML = `
      <div class="alert err" role="alert">
        <span class="alert-icon">${ICONS.warn}</span>
        <div class="grow">
          <div class="alert-title">OpenGear n'a pas pu démarrer l'interface</div>
          <div class="muted">${esc(humanError(e && e.message))}</div>
        </div>
        <button type="button" class="btn btn-primary btn-sm" id="btn-retry-boot">Réessayer</button>
      </div>`;
    translateDom(main);
    const retryBtn = document.getElementById("btn-retry-boot");
    if (retryBtn) {
      retryBtn.onclick = () => {
        setStatus("Reconnexion au moteur OpenGear…", "busy");
        bootWithRetry(1);
      };
    }
    setStatus("Erreur de démarrage", "err");
  }
}

bootWithRetry();
