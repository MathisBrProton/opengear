// Keys, mouse buttons, macros and competition settings.
import { programName } from "../actions/profiles.js";
import { t } from "../i18n.js";
import { call, humanError, rpc, setBusy, setStatus, toast } from "../ipc.js";
import { render } from "../router.js";
import { S, applyState, keyIdForCode, keyLabel, local, targetLabel } from "../state.js";
import { LABEL_FMT, arr, inputVal, plural } from "../utils.js";
import { loadRule } from "../views/input.js";

let lastClickTs = 0;

/** Next key pressed fills the list `data-for`. Escape is a key like any other: a click cancels. */
function captureKey(btn) {
  if (btn.classList.contains("listening")) return;
  const label = btn.querySelector("span");
  const idle = label.textContent;
  btn.classList.add("listening");
  label.textContent = t("Appuie…");
  const stop = () => {
    document.removeEventListener("keydown", onKey, true);
    document.removeEventListener("pointerdown", stop, true);
    btn.classList.remove("listening");
    label.textContent = idle;
  };
  const onKey = (ev) => {
    ev.preventDefault();
    ev.stopPropagation();
    const select = document.getElementById(btn.dataset.for);
    const id = keyIdForCode(ev.code);
    stop();
    if (id && select) { select.value = id; setStatus(`Touche choisie : ${keyLabel(id)}`); } else toast("Touche non reconnue : choisis-la dans la liste.", "err");
  };
  document.addEventListener("keydown", onKey, true);
  document.addEventListener("pointerdown", stop, true);
}

export const ACT = {
  "input-engine-on": (el) => call("input_set_enabled", { enabled: true }, { btn: el, ok: "Moteur d'entrée démarré" }),
  "input-layer": (el) => { local.activeLayer = el.dataset.val || "base"; render(); },
  "key-capture": (el) => captureKey(el),
  "mouse-btn": (el) => { local.selectedMouseBtn = el.dataset.id; loadRule(true); render(); },
  "macro-del": (el) => { local.macroSteps.splice(Number(el.dataset.idx), 1); render(); },
  "key-action-tab": (el) => { local.keyActionTab = el.dataset.val || "remap"; render(); },
  "bind-remap": (el) => {
    const layer = local.activeLayer || "base";
    const cmd = layer === "base" ? "input_set_binding" : "input_set_layer_binding";
    call(cmd, { ...(layer !== "base" ? { layer } : {}), key: local.selectedKeyId, kind: "remap", target: inputVal("mac-remap") }, { btn: el, ok: `${targetLabel(local.selectedKeyId)} → ${targetLabel(inputVal("mac-remap"))}` });
  },
  "bind-disable": (el) => {
    const layer = local.activeLayer || "base";
    const cmd = layer === "base" ? "input_set_binding" : "input_set_layer_binding";
    call(cmd, { ...(layer !== "base" ? { layer } : {}), key: local.selectedKeyId, kind: "disable" }, { btn: el, ok: `${targetLabel(local.selectedKeyId)} désactivée` });
  },
  "bind-reset": (el) => {
    const layer = local.activeLayer || "base";
    const cmd = layer === "base" ? "input_remove_binding" : "input_remove_layer_binding";
    call(cmd, { ...(layer !== "base" ? { layer } : {}), key: local.selectedKeyId }, { btn: el, ok: `${targetLabel(local.selectedKeyId)} rétablie` });
  },
  "bind-layer-hold": (el) => call("input_set_binding", { key: local.selectedKeyId, kind: "layer_hold", layer: el.dataset.layer || "fn" }, { btn: el, ok: `${targetLabel(local.selectedKeyId)} → Maintenir Fn` }),
  "bind-layer-toggle": (el) => call("input_set_binding", { key: local.selectedKeyId, kind: "layer_toggle", layer: el.dataset.layer || "fn" }, { btn: el, ok: `${targetLabel(local.selectedKeyId)} → Basculer Fn` }),
  "bind-taphold": (el) => {
    const tap = inputVal("mac-th-tap");
    const hold = inputVal("mac-th-hold");
    const tap_ms = Math.min(1000, Math.max(50, Number(inputVal("mac-th-ms")) || 200));
    const layer = local.activeLayer || "base";
    const cmd = layer === "base" ? "input_set_binding" : "input_set_layer_binding";
    call(cmd, { ...(layer !== "base" ? { layer } : {}), key: local.selectedKeyId, kind: "tap_hold", tap, hold, tap_ms }, { btn: el, ok: `${targetLabel(local.selectedKeyId)} : ${targetLabel(tap)} / ${targetLabel(hold)}` });
  },
  "bind-text": (el) => {
    const t = inputVal("mac-text") || "";
    if (!t) { toast("Saisis d'abord le texte à taper.", "err"); return; }
    const layer = local.activeLayer || "base";
    const cmd = layer === "base" ? "input_set_binding" : "input_set_layer_binding";
    call(cmd, { ...(layer !== "base" ? { layer } : {}), key: local.selectedKeyId, kind: "text", text: t, delay_ms: 15 }, { btn: el, ok: `Texte assigné à ${targetLabel(local.selectedKeyId)}` });
  },
  "rec-start": (el) => call("input_macro_record_start", {}, { btn: el, ok: "Enregistrement démarré : tape ta combinaison." }),
  "rec-stop": async (el) => {
    setBusy(el, true);
    try {
      const resp = await rpc("input_macro_record_stop", {});
      if (resp && arr(resp.recorded_steps).length) {
        local.macroSteps = resp.recorded_steps;
        toast(`${plural(local.macroSteps.length, "étape capturée", "étapes capturées")}.`, "ok");
      } else toast("Aucune touche n'a été capturée.", "err");
      if (resp && resp.state && resp.state.config) applyState(resp.state, false);
      render();
    } catch (e) {
      toast(humanError(e && e.message), "err");
    } finally {
      setBusy(el, false);
    }
  },
  "macro-clear": () => { local.macroSteps = []; render(); },
  "bind-macro": (el) => {
    if (!local.macroSteps.length) { toast("La macro est vide : ajoute ou enregistre des étapes.", "err"); return; }
    const layer = local.activeLayer || "base";
    const cmd = layer === "base" ? "input_set_binding" : "input_set_layer_binding";
    call(cmd, { ...(layer !== "base" ? { layer } : {}), key: local.selectedKeyId, kind: "macro", name: inputVal("mac-name") || "Macro", mode: inputVal("mac-mode") || "once", steps: local.macroSteps }, { btn: el, ok: `Macro assignée à ${targetLabel(local.selectedKeyId)}` });
  },
  "bind-remove": (el) => {
    const layer = local.activeLayer || "base";
    const cmd = layer === "base" ? "input_remove_binding" : "input_remove_layer_binding";
    call(cmd, { ...(layer !== "base" ? { layer } : {}), key: el.dataset.key }, { btn: el, ok: `Règle ${targetLabel(el.dataset.key)} supprimée` });
  },
  "m-bind-remap": (el) => {
    const btn = inputVal("m-src-btn");
    const target = inputVal("m-remap-target");
    const layer = local.activeLayer || "base";
    const cmd = layer === "base" ? "input_set_mouse_binding" : "input_set_mouse_layer_binding";
    call(cmd, { ...(layer !== "base" ? { layer } : {}), button: btn, kind: "remap", target }, { btn: el, ok: `${targetLabel(btn)} → ${targetLabel(target)}` });
  },
  "m-bind-disable": (el) => {
    const btn = inputVal("m-src-btn");
    const layer = local.activeLayer || "base";
    const cmd = layer === "base" ? "input_set_mouse_binding" : "input_set_mouse_layer_binding";
    call(cmd, { ...(layer !== "base" ? { layer } : {}), button: btn, kind: "disable" }, { btn: el, ok: `${targetLabel(btn)} désactivé` });
  },
  "m-bind-layer-hold": (el) => {
    const btn = inputVal("m-src-btn");
    call("input_set_mouse_binding", { button: btn, kind: "layer_hold", layer: el.dataset.layer || "fn" }, { btn: el, ok: `${targetLabel(btn)} → Maintenir Fn` });
  },
  "m-bind-text": (el) => {
    const btn = inputVal("m-src-btn");
    const t = inputVal("m-bind-text") || "";
    if (!t) { toast("Saisis d'abord le texte à taper.", "err"); return; }
    const layer = local.activeLayer || "base";
    const cmd = layer === "base" ? "input_set_mouse_binding" : "input_set_mouse_layer_binding";
    call(cmd, { ...(layer !== "base" ? { layer } : {}), button: btn, kind: "text", text: t, delay_ms: 15 }, { btn: el, ok: `Texte assigné à ${targetLabel(btn)}` });
  },
  "m-bind-macro": (el) => {
    if (!local.macroSteps.length) { toast("La macro est vide : ajoute ou enregistre des étapes dans l'onglet Touches & macros.", "err"); return; }
    const btn = inputVal("m-src-btn");
    const layer = local.activeLayer || "base";
    const cmd = layer === "base" ? "input_set_mouse_binding" : "input_set_mouse_layer_binding";
    call(cmd, { ...(layer !== "base" ? { layer } : {}), button: btn, kind: "macro", name: inputVal("mac-name") || "Macro souris", mode: inputVal("m-macro-mode") || "once", steps: local.macroSteps }, { btn: el, ok: `Macro assignée à ${targetLabel(btn)}` });
  },
  "m-bind-remove": (el) => {
    const layer = local.activeLayer || "base";
    const cmd = layer === "base" ? "input_remove_mouse_binding" : "input_remove_mouse_layer_binding";
    call(cmd, { ...(layer !== "base" ? { layer } : {}), button: el.dataset.button }, { btn: el, ok: `Règle ${targetLabel(el.dataset.button)} supprimée` });
  },
  "socd-app": () => {
    const cur = arr((S.config.profile.socd || {}).blocked_apps);
    const app = programName(inputVal("socd-app"));
    if (app && !cur.includes(app)) call("input_set_esports", { blocked_apps: [...cur, app] }, { ok: `Contre-déplacement en pause dans ${app}` });
  },
  "socd-app-del": (el) => call("input_set_esports", { blocked_apps: arr((S.config.profile.socd || {}).blocked_apps).filter((a) => a !== el.dataset.app) }, { btn: el, ok: `${el.dataset.app} retiré` }),
  "click-test": () => {
    const res = document.getElementById("es-click-res");
    const now = performance.now();
    if (res) {
      if (lastClickTs > 0 && now - lastClickTs < 2000) {
        const dt = Math.round(now - lastClickTs);
        res.textContent = `${dt} ms${dt < 45 ? " · très rapide" : ""}`;
        res.className = `pill mono ${dt < 45 ? "rog" : "emerald"}`;
      } else {
        res.textContent = "1er clic";
        res.className = "pill mono";
      }
    }
    lastClickTs = now;
  },
};

export const CHANGE = {
  "macro-add": (el) => {
    const ms = Math.max(0, Number(inputVal("mac-step-ms")) || 15);
    if (!el.value) return;
    local.macroSteps.push({ key: el.value, down: true, delay_ms: ms }, { key: el.value, down: false, delay_ms: ms });
    render();
  },
  "input-engine": (el) => call("input_set_enabled", { enabled: el.checked }, { ok: el.checked ? "Moteur d'entrée démarré" : "Moteur d'entrée arrêté" }),
  "input-winlock": (el) => call("input_set_winlock", { enabled: el.checked }, { ok: el.checked ? "Touche Windows bloquée" : "Touche Windows débloquée" }),
  "kb-form": (el) => call("set_keyboard_layout", { form_factor: el.value }, { ok: "Format du clavier mis à jour" }),
  "kb-std": (el) => call("set_keyboard_layout", { standard: el.value }, { ok: "Norme du clavier mise à jour" }),
  "socd-en": (el) => call("input_set_esports", { socd_enabled: el.checked }, { ok: el.checked ? "Snap Tap activé" : "Snap Tap désactivé" }),
  "socd-preset": (el) => call("input_set_esports", { socd_preset: el.value }, { ok: "Touches Snap Tap mises à jour" }),
  "es-chatter": (el) => call("input_set_esports", { key_chatter_ms: Number(el.value) }, { ok: `Anti-rebond clavier : ${LABEL_FMT.ms(el.value)}` }),
  "es-mdeb": (el) => call("input_set_esports", { mouse_debounce_ms: Number(el.value) }, { ok: `Anti-rebond clic : ${LABEL_FMT.ms(el.value)}` }),
};
