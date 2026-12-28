// Navigation, preferences, sound and diagnostics.
import { curLang } from "../i18n.js";
import { call, doRedo, doUndo, humanError, rpc, setBusy, toast } from "../ipc.js";
import { loadDiagnostics, setMode } from "../loads.js";
import { go, render } from "../router.js";
import { S, curveDevice, local } from "../state.js";
import { downloadText, updateLabel } from "../utils.js";
import { unifiedCoolingFans } from "../views/performance.js";
import { openVoiceCalibrationModal, renderVoiceEqSvg } from "../views/voice.js";
import { openWizard } from "../wizard.js";

export const ACT = {
  nav: (el) => {
    const id = el.dataset.device;
    if (id) {
      // Coming from a device page: land on that device.
      local.lightingDev = id;
      const cd = curveDevice();
      local.coolingPane = cd && cd.info.id === id ? "bios" : "sw";
      const fan = unifiedCoolingFans().find((f) => f.deviceId === id);
      if (fan) local.selectedFanKey = fan.key;
    }
    go(el.dataset.tab, { sub: el.dataset.sub });
  },
  "pane-tab": (el) => { local[el.dataset.store] = el.dataset.id; render(); },
  subtab: (el) => go(local.tab, { sub: el.dataset.id, keepFocus: true }),
  "set-mode": (el) => setMode(el.dataset.mode, el),
  "set-mode-seg": (el) => setMode(el.dataset.val, el),
  "set-lang-seg": (el) => call("set_ui_prefs", { language: el.dataset.val }, { btn: el, ok: el.dataset.val === "en" ? "Language: English" : "Langue : Français" }),
  undo: (el) => doUndo(el),
  redo: (el) => doRedo(el),
  rescan: (el) => call("reconnect_all", {}, { btn: el, ok: "Recherche terminée : liste des appareils actualisée." }).then(() => loadDiagnostics()),
  "wizard-open": () => openWizard(),
  "relaunch-admin": (el) => call("relaunch_admin", {}, { btn: el, ok: "Relance en administrateur…" }),
  "pawnio-install": (el) => call("pawnio_install", {}, { btn: el }),
  "power-plan": (el) => call("set_power_plan", { guid: el.dataset.guid }, { btn: el, ok: "Mode d'alimentation activé" }),
  "wa-mute": (el) => {
    const mic = el.dataset.mic === "1";
    const au = S.telemetry.audio || {};
    call("audio_set_mute", { is_mic: mic, muted: !(mic ? au.mic_muted : au.output_muted) }, { btn: el });
  },
  shortcuts: (el) => call("sys_create_shortcuts", {}, { btn: el }),
  "diag-refresh": () => loadDiagnostics(),
  "open-test-window": (el) => call("open_test_window", {}, { btn: el, rerender: false }),
  "diag-report": async (el) => {
    el.disabled = true;
    try {
      const res = await rpc("get_diagnostic_report", {});
      const text = (res && res.text) || "";
      let copied = false;
      try {
        await navigator.clipboard.writeText(text);
        copied = true;
      } catch (_) {
        const ta = document.createElement("textarea");
        ta.value = text;
        ta.setAttribute("readonly", "");
        ta.style.position = "fixed";
        ta.style.opacity = "0";
        document.body.appendChild(ta);
        ta.select();
        copied = document.execCommand("copy");
        ta.remove();
      }
      toast(copied ? "Rapport de diagnostic copié : colle-le dans ton signalement." : "Copie impossible : le presse-papiers est indisponible.", copied ? "info" : "err");
    } catch (e) {
      toast(String((e && e.message) || e), "err");
    } finally {
      el.disabled = false;
    }
  },
  "diag-export": async (el) => {
    setBusy(el, true);
    try {
      const res = await rpc("export_anonymous_report", {});
      downloadText("opengear-anonymous-diagnostic.txt", (res && res.text) || "");
      toast(curLang() === "en" ? "Anonymous report downloaded." : "Rapport anonyme téléchargé.", "ok");
    } catch (e) {
      toast(humanError(e && e.message), "err");
    } finally {
      setBusy(el, false);
    }
  },
  "diag-action": async (el) => {
    const c = local.diagSorted[Number(el.dataset.idx)];
    if (!c || !c.action || !c.action.cmd) return;
    const r = await call(c.action.cmd, c.action.payload || {}, { btn: el, ok: `${c.action.label || "Action"} : terminé` });
    if (r) loadDiagnostics();
  },
  selftest: (el) => call("run_selftest", {}, { btn: el, ok: "Auto-test terminé : rapport enregistré." }),
  "scan-hid": (el) => call("scan_hid", { all: el.dataset.all === "1" }, { btn: el, ok: "Bus HID analysé" }),
  "voice-calibrate": () => openVoiceCalibrationModal(),
};

export const CHANGE = {
  "wa-vol": (el) => call("audio_set_volume", { is_mic: el.dataset.mic === "1", percent: Number(el.value) }, { rerender: false, ok: `${el.dataset.mic === "1" ? "Micro" : "Volume"} : ${el.value} %` }),
  "sys-pref": (el) => call("sys_set_prefs", { [el.dataset.key]: el.checked }, { ok: "Préférence enregistrée" }).then((r) => { if (r === null) el.checked = !el.checked; }),
  "sys-pref-num": (el) => call("sys_set_prefs", { [el.dataset.key]: Number(el.value) }, { ok: "Préférence enregistrée" }).then((r) => { if (r === null) render(); }),
  "laptop-auto-bat": (el) => call("laptop_set_auto_battery", { enabled: el.checked }, { ok: el.checked ? "Mode économie sur batterie activé" : "Mode économie sur batterie désactivé" }),
};

export const INPUT = {
  label: (el) => updateLabel(el),
  "voice-eq": (el) => {
    const band = el.dataset.band;
    const v = Number(el.value);
    const lbl = document.getElementById(`vs-eq-${band}`);
    if (lbl) lbl.textContent = `${v > 0 ? "+" : ""}${v.toFixed(1).replace(/\.0$/, "")} dB`;
    const svg = document.getElementById("vs-eq-svg");
    if (svg) {
      svg.dataset[band] = String(v);
      renderVoiceEqSvg({
        low: Number(svg.dataset.low || 0),
        mid: Number(svg.dataset.mid || 0),
        high: Number(svg.dataset.high || 0),
      });
    }
  },
};
