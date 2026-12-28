// Which screen is shown, and redrawing it without disturbing what the user is doing.
import { updateTelemetryDom } from "./components.js";
import { translateChrome, translateDom } from "./i18n.js";
import { toast } from "./ipc.js";
import { loadBackups, loadDiagnostics } from "./loads.js";
import { S, deviceById, local, registerHooks, updateChrome } from "./state.js";
import { ICONS, esc } from "./utils.js";
import { renderEqSvg, viewDevices } from "./views/devices.js";
import { viewHome } from "./views/home.js";
import { viewInput } from "./views/input.js";
import { viewLighting } from "./views/lighting.js";
import { renderFanCurve, renderSwFanCurve, viewPerformance } from "./views/performance.js";
import { viewProfiles } from "./views/profiles.js";
import { viewSystem } from "./views/system.js";
import { renderVoiceEqSvg, syncMicMeter, viewVoice } from "./views/voice.js";

let pointerDownInMain = false;

function focusSignature(main) {
  const a = document.activeElement;
  if (!a || !main.contains(a) || a === main) return null;
  try {
    if (a.id) return "#" + CSS.escape(a.id);
    const parts = Object.keys(a.dataset)
      .filter((k) => k !== "busy")
      .map((k) => `[data-${k.replace(/[A-Z]/g, (m) => "-" + m.toLowerCase())}="${CSS.escape(a.dataset[k])}"]`);
    return parts.length ? a.tagName.toLowerCase() + parts.join("") : null;
  } catch (_) {
    return null;
  }
}

export function render() {
  if (!S) return;
  const main = document.getElementById("main-content");
  const sig = focusSignature(main);
  // Every scrolling area names its content: same name after the redraw = same place.
  const scrolls = [...main.querySelectorAll("[data-scroll]")].map((el) => [el.dataset.scroll, el.scrollTop]).filter(([, top]) => top > 0);
  const exactOpen = !!main.querySelector("details.curve-exact[open]");
  let html = "";
  try {
    switch (local.tab) {
      case "home": html = viewHome(); break;
      case "lighting": html = viewLighting(); break;
      case "performance": html = viewPerformance(); break;
      case "voice": html = viewVoice(); break;
      case "input": html = viewInput(); break;
      case "profiles": html = viewProfiles(); break;
      case "devices": html = viewDevices(); break;
      case "system": html = viewSystem(); break;
      default: local.tab = "home"; html = viewHome();
    }
  } catch (e) {
    console.error(e);
    html = `<div class="alert err"><span class="alert-icon">${ICONS.warn}</span><div><div class="alert-title">Cette page n'a pas pu s'afficher</div><div class="muted">${esc(e && e.message)}</div></div></div>`;
  }
  main.innerHTML = html;
  translateChrome();
  translateDom(main);
  local.pendingRender = false;
  if (exactOpen) main.querySelectorAll("details.curve-exact").forEach((el) => { el.open = true; });
  afterRender();
  scrolls.forEach(([name, top]) => {
    const el = main.querySelector(`[data-scroll="${CSS.escape(name)}"]`);
    if (el) el.scrollTop = top;
  });
  if (sig) {
    try {
      const el = main.querySelector(sig);
      if (el) el.focus({ preventScroll: true });
    } catch (_) {
      /* ignore */
    }
  }
}

function afterRender() {
  local.lastPreviewSig = "";
  drawGraphs();
  updateTelemetryDom(S.telemetry);
  if (local.flash) pointAt(local.flash);
}

/** Bring a setting into view and light its line for a moment. */
function pointAt(label) {
  local.flash = null;
  const el = [...document.querySelectorAll("#main-content .set-label, #main-content .field-label, #main-content .card-title")].find((x) => x.textContent.trim() === label);
  const line = el && (el.closest(".set-row, .slider-row") || el.closest(".card"));
  if (!line) return;
  line.scrollIntoView({ block: "center" });
  line.classList.add("flash");
  setTimeout(() => line.classList.remove("flash"), 1800);
}

/** Graphs are drawn at their real size: redraw them whenever that size changes. */
function drawGraphs() {
  renderFanCurve();
  renderSwFanCurve(render);
  renderVoiceEqSvg();
  document.querySelectorAll("[data-eq-svg]").forEach((svg) => renderEqSvg(svg.dataset.eqSvg));
}
let resizeFrame = 0;
window.addEventListener("resize", () => {
  cancelAnimationFrame(resizeFrame);
  resizeFrame = requestAnimationFrame(() => { if (S && !local.curveDragging) { drawGraphs(); updateTelemetryDom(S.telemetry); } });
});
document.addEventListener("toggle", (ev) => { if (S && ev.target.matches && ev.target.matches(".curve-exact")) drawGraphs(); }, true);

export function go(newTab, opts = {}) {
  local.layerPick = null;
  local.tab = newTab;
  syncMicMeter(newTab === "voice" && !!deviceById("platform:voice-apo"));
  if (opts.sub && local.sub[newTab] !== undefined) local.sub[newTab] = opts.sub;
  if (opts.device) local.deviceKey = opts.device;
  updateChrome();
  render();
  if (newTab === "system" && local.sub.system === "diag" && !local.diag.loading) loadDiagnostics();
  if (newTab === "system" && local.sub.system === "backups" && !local.backups.loading && !local.backups.data) {
    loadBackups();
  }
  const main = document.getElementById("main-content");
  if (main && !opts.keepFocus) main.focus({ preventScroll: true });
}

export function softRender() {
  if (isEditing() || pointerDownInMain) local.pendingRender = true;
  else render();
}

function isEditing() {
  if (local.curveDragging) return true;
  const a = document.activeElement;
  const main = document.getElementById("main-content");
  if (!a || !main || !main.contains(a)) return false;
  if (a.tagName === "TEXTAREA" || a.tagName === "SELECT") return true;
  return a.tagName === "INPUT" && ["text", "number", "search", ""].includes(a.type || "");
}

document.addEventListener("pointerdown", (ev) => {
  const main = document.getElementById("main-content");
  if (main && main.contains(ev.target)) pointerDownInMain = true;
});
const clearPointerDown = () => {
  if (!pointerDownInMain) return;
  pointerDownInMain = false;
  if (local.pendingRender && !isEditing()) {
    setTimeout(() => {
      if (local.pendingRender && !isEditing() && !pointerDownInMain) render();
    }, 80);
  }
};
window.addEventListener("pointerup", clearPointerDown);
window.addEventListener("pointercancel", clearPointerDown);

document.addEventListener("focusout", () => {
  setTimeout(() => {
    if (local.pendingRender && !isEditing() && !pointerDownInMain) render();
  }, 80);
});

registerHooks({ onRender: render, onToast: toast });
