// Buttons and fields of a device page.
import { call, setStatus, toast } from "../ipc.js";
import { loadBackups } from "../loads.js";
import { go, render, softRender } from "../router.js";
import { deviceById, getDraftFor, getEq, local } from "../state.js";
import { MACRO_PRESETS, arr, clamp, devId, domId, inputVal, num } from "../utils.js";
import { renderEqSvg } from "../views/devices.js";

/** Apply one setting of the shared device model. */
async function setDeviceSetting(el, value, btn = null) {
  const r = await call("device_set", { device: el.dataset.device, setting: el.dataset.setting, value }, { btn, ok: "Réglage appliqué" });
  // Declined confirmation or error: redraw so the control shows the real value again.
  if (r === null) render();
  return r;
}

export const ACT = {
  "open-device": (el) => { if (el.dataset.pane) local.devicePane = el.dataset.pane; go("devices", { device: el.dataset.key }); },
  "select-device": (el) => { local.deviceKey = el.dataset.key; render(); },
  // Shared device model: choice buttons (`data-val`) and quick actions (`data-json`).
  "dev-set": (el) => setDeviceSetting(el, el.dataset.json !== undefined ? JSON.parse(el.dataset.json) : el.dataset.val, el),
  "ptr-stage": (el) => call("device_set_active_dpi_stage", { device_id: devId(el), stage: Number(el.dataset.stage) }, { btn: el, ok: `Palier DPI ${Number(el.dataset.stage) + 1} activé` }),
  "ptr-stage-save": (el) => {
    const id = devId(el);
    const v = Number(inputVal(`pstage-${domId(id)}-${el.dataset.stage}`));
    if (!Number.isFinite(v) || v < 100 || v > 30000) { toast("Le DPI doit être compris entre 100 et 30 000.", "err"); return; }
    call("device_set_dpi_stage", { device_id: id, stage: Number(el.dataset.stage), dpi: v }, { btn: el, ok: `Palier ${Number(el.dataset.stage) + 1} : ${v} DPI` });
  },
  "ptr-dpi": (el) => {
    const v = Number(el.dataset.dpi || el.dataset.val);
    call("device_set_dpi", { device_id: devId(el), x: v, y: v }, { btn: el, ok: `Sensibilité : ${v} DPI` });
  },
  "ptr-lod": (el) => {
    const id = devId(el);
    const dev = deviceById(id);
    if (!dev || !dev.pointer) return;
    call("device_set_dpi", { device_id: id, x: dev.pointer.dpi_x, y: dev.pointer.dpi_y, lod: el.dataset.val }, { btn: el, ok: `Distance de décollage : ${el.textContent.trim()}` });
  },
  "eq-preset": (el) => {
    const id = devId(el);
    const dev = deviceById(id);
    const pr = dev && dev.equalizer && arr(dev.equalizer.presets).find((p) => p.id === el.dataset.preset);
    if (!pr) return;
    local.eqDrafts[id] = { gains: arr(pr.gains_db).map((x) => num(x)), dirty: false };
    call("device_set_eq", { device_id: id, preset: pr.id }, { btn: el, ok: `Égaliseur : ${pr.name}` });
  },
  "eq-reset": (el) => {
    const id = devId(el);
    local.eqDrafts[id] = { gains: [0, 0, 0, 0, 0], dirty: false };
    call("device_set_eq", { device_id: id, gains: [0, 0, 0, 0, 0] }, { btn: el, ok: "Égaliseur remis à plat" });
  },
  "mbtn-sel": (el) => { local.btnSel[devId(el)] = Number(el.dataset.btn); render(); },
  "mouse-variant": (el) => { local.selectedMouseVariant = Number(el.dataset.idx); render(); },
  "headset-variant": (el) => { local.selectedHeadsetVariant = Number(el.dataset.idx); render(); },
  "ob-prof-sel": (el) => {
    const id = devId(el);
    if (local.drafts[id] && local.drafts[id].dirty) toast("Brouillon non écrit abandonné pour ce profil.", "info");
    delete local.drafts[id];
    local.profSel[id] = Number(el.dataset.val);
    render();
  },
  "ob-activate": (el) => call("device_onboard_activate", { device_id: devId(el), slot: Number(el.dataset.slot) }, { btn: el, ok: `Profil ${el.dataset.slot} activé sur l'appareil` }),
  "ob-activate-seg": (el) => call("device_onboard_activate", { device_id: devId(el), slot: Number(el.dataset.val) }, { btn: el, ok: `Profil ${el.dataset.val} activé sur l'appareil` }),
  "ob-test-stage": (el) => call("device_set_active_dpi_stage", { device_id: devId(el), stage: Number(el.dataset.stage) }, { btn: el, ok: `Palier ${Number(el.dataset.stage) + 1} activé pour essai` }),
  "draft-hz": (el) => {
    const d = getDraftFor(devId(el));
    if (!d) return;
    d.profile.report_rate_hz = Number(el.dataset.val);
    d.dirty = true;
    render();
  },
  "ob-reload": (el) => {
    const id = devId(el);
    delete local.drafts[id];
    call("device_onboard_reload", { device_id: id }, { btn: el, ok: "Profils relus depuis l'appareil" });
  },
  "ob-flash": async (el) => {
    const id = devId(el);
    const d = getDraftFor(id);
    if (!d) return;
    const p = d.profile;
    const r = await call("device_onboard_flash_profile", {
      device_id: id, index: d.idx, report_rate_hz: p.report_rate_hz, default_dpi_idx: p.default_dpi_idx,
      dpi_stages: p.dpi_stages, buttons: p.buttons.map((b) => b.hex),
    }, { btn: el, ok: `Profil ${p.slot} écrit et vérifié.` });
    if (r) { delete local.drafts[id]; local.backups.data = null; render(); }
  },
  "ob-flash-macro": async (el) => {
    const id = devId(el);
    const d = getDraftFor(id);
    const preset = MACRO_PRESETS[inputVal(`macro-preset-${domId(id)}`)] || MACRO_PRESETS.double_click;
    const b = local.btnSel[id] || 0;
    const r = await call("device_onboard_flash_macro", { device_id: id, profile_index: d ? d.idx : 0, button_index: b, steps: preset.steps }, { btn: el, ok: `Macro « ${preset.label} » écrite sur M${b + 1}.` });
    if (r) { delete local.drafts[id]; local.backups.data = null; render(); }
  },
  "backups-refresh": () => loadBackups(),
  "ob-backup-restore": async (el) => {
    const r = await call("device_restore_backup", { device_id: devId(el), file: el.dataset.file, _label: el.dataset.label }, { btn: el });
    if (r) { Object.keys(local.drafts).forEach((k) => delete local.drafts[k]); loadBackups(); }
  },
};

export const CHANGE = {
  "eq-band": (el) => {
    const id = devId(el);
    const e = local.eqDrafts[id];
    if (e) call("device_set_eq", { device_id: id, gains: e.gains.slice() }, { silent: true, rerender: false }).then((r) => { if (r) { e.dirty = false; setStatus("Égaliseur appliqué"); softRender(); } });
  },
  "ptr-stage-input": (el) => ACT["ptr-stage-save"](el),
  "exp-driver": (el) => call("set_experimental_driver", { name: el.dataset.name, enabled: el.checked }, { ok: el.checked ? "Pilote expérimental activé" : "Pilote expérimental désactivé" }).then((r) => { if (r === null) el.checked = !el.checked; }),
  "ptr-dpi-slider": (el) => {
    const id = el.dataset.device || devId(el);
    const did = domId(id);
    const x = Number(inputVal(`pdpi-${did}`));
    const yv = inputVal(`pdpiy-${did}`);
    call("device_set_dpi", { device_id: id, x, y: yv != null ? Number(yv) : x }, { ok: `Sensibilité : ${x} DPI` });
  },
  "dev-set": (el) => setDeviceSetting(el, el.type === "checkbox" ? el.checked : el.type === "range" ? Number(el.value) : el.value),
  "draft-def-dpi": (el) => {
    const d = getDraftFor(devId(el));
    if (!d) return;
    d.profile.default_dpi_idx = Number(el.value);
    d.dirty = true;
    render();
  },
  "draft-stage-dpi": (el) => {
    const d = getDraftFor(devId(el));
    if (!d) return;
    const v = clamp(Math.round(Number(el.value) / 50) * 50 || 800, 100, 32000);
    el.value = v;
    d.profile.dpi_stages[Number(el.dataset.stage)] = v;
    d.dirty = true;
  },
  "draft-btn": (el) => {
    const id = devId(el);
    const d = getDraftFor(id);
    if (!d) return;
    const b = Number(el.dataset.btn);
    d.profile.buttons[b] = { hex: el.value, label: el.options[el.selectedIndex].textContent };
    d.dirty = true;
    local.btnSel[id] = b;
    render();
  },
  "mbtn-sel": (el) => { local.btnSel[devId(el)] = Number(el.value); render(); },
  "bk-dev": (el) => { local.backups.deviceId = el.value; render(); },
};

export const INPUT = {
  // Enabled while typing: rendering on change would swallow the click on "Écrire".
  "draft-touch": () => document.querySelectorAll('[data-act="ob-flash"], [data-act="ob-reload"]').forEach((b) => { b.disabled = false; }),
  "eq-band": (el) => {
    const id = devId(el);
    const dev = deviceById(id);
    if (!dev || !dev.equalizer) return;
    const e = getEq(dev);
    const b = Number(el.dataset.band);
    e.gains[b] = Number(el.value);
    e.dirty = true;
    const badge = document.getElementById(`eq-db-${domId(id)}-${b}`);
    if (badge) badge.textContent = `${e.gains[b] > 0 ? "+" : ""}${e.gains[b]} dB`;
    renderEqSvg(id);
  },
};
