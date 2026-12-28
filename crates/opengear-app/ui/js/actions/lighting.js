// Buttons and fields of the lighting screen.
import { call } from "../ipc.js";
import { render } from "../router.js";
import { S, local, placementOf } from "../state.js";
import { arr, clamp, clone, devId, safeHex, throttled, updateLabel } from "../utils.js";
import { loadRule } from "../views/input.js";
import { buildOverridePayload } from "../views/lighting.js";

/** Edit the keys the lighting layer being picked applies to. */
function setLayerKeys(edit) {
  const layers = clone(arr(S.config.profile.rgb_layers));
  const layer = layers[local.layerPick];
  if (!layer) return;
  layer.key_filter = edit(arr(layer.key_filter));
  call("set_rgb_layers", { layers }, { silent: true });
}

export const ACT = {
  "rgb-enable": (el) => {
    const on = el.dataset.on === "1";
    const id = el.dataset.id;
    if (!id) {
      call("lighting_sync_all", { enabled: on }, { btn: el, ok: on ? "Éclairage allumé" : "Éclairage coupé" });
      return;
    }
    delete local.lightingDrafts[`${id}|`];
    call("lighting_set_device", {
      device_id: id,
      enabled: true,
      override: { mode: on ? "global" : "off" },
    }, { btn: el, ok: on ? "Éclairage allumé" : "Éclairage coupé" });
  },
  "rgb-kind": (el) => call("set_rgb_config", { kind: el.dataset.kind, enable_rgb: true }, { btn: el, ok: `Effet : ${el.textContent.trim()}` }),
  "rgb-swatch": (el) => call("set_rgb_config", { primary: el.dataset.color, commit: true }, { btn: el, ok: "Couleur appliquée" }),
  "layer-pick": (el) => {
    const idx = Number(el.dataset.idx);
    local.layerPick = local.layerPick === idx ? null : idx;
    local.paintMode = false;
    local.kbViewMode = "interactive";
    render();
  },
  "layer-pick-all": () => setLayerKeys(() => []),
  "paint-toggle": () => { local.layerPick = null; local.paintMode = !local.paintMode; render(); },
  "clear-per-key": (el) => call("clear_per_key", {}, { btn: el, ok: "Peinture par touche effacée" }),
  "kb-view": (el) => { local.kbViewMode = el.dataset.val; render(); },
  "lgt-mode": (el) => {
    const devId = el.dataset.devId;
    const zoneId = el.dataset.zoneId || null;
    const k = `${devId}|${zoneId || ""}`;
    local.lightingDrafts[k] = Object.assign(local.lightingDrafts[k] || {}, { mode: el.dataset.val });
    const ov = buildOverridePayload(devId, zoneId);
    call("lighting_set_device", {
      device_id: devId,
      ...(zoneId ? { zone_id: zoneId } : {}),
      override: ov,
    }, { btn: el, ok: "Éclairage mis à jour" });
  },
  "lgt-sw-kind": (el) => {
    const devId = el.dataset.devId;
    const zoneId = el.dataset.zoneId || null;
    const k = `${devId}|${zoneId || ""}`;
    local.lightingDrafts[k] = Object.assign(local.lightingDrafts[k] || {}, { swKind: el.dataset.kind });
    const ov = buildOverridePayload(devId, zoneId);
    call("lighting_set_device", {
      device_id: devId,
      ...(zoneId ? { zone_id: zoneId } : {}),
      override: ov,
    }, { btn: el, ok: `Effet : ${el.textContent.trim()}` });
  },
  "lgt-hw-pick": (el) => {
    const devId = el.dataset.devId;
    const zoneId = el.dataset.zoneId || null;
    const k = `${devId}|${zoneId || ""}`;
    local.lightingDrafts[k] = Object.assign(local.lightingDrafts[k] || {}, { hwEffect: el.dataset.effect });
    const ov = buildOverridePayload(devId, zoneId);
    call("lighting_set_device", {
      device_id: devId,
      ...(zoneId ? { zone_id: zoneId } : {}),
      override: ov,
    }, { btn: el, ok: `Effet : ${el.textContent.trim()}` });
  },
  "lgt-apply": (el) => {
    const devId = el.dataset.devId;
    const zoneId = el.dataset.zoneId || null;
    const ov = buildOverridePayload(devId, zoneId);
    const saveFlash = el.dataset.save === "1";
    if (ov && ov.mode === "hardware" && ov.request) {
      ov.request.save = saveFlash;
    }
    call("lighting_set_device", {
      device_id: devId,
      ...(zoneId ? { zone_id: zoneId } : {}),
      override: ov,
    }, { btn: el, ok: saveFlash ? "Effet enregistré dans l'appareil" : "Éclairage mis à jour" });
  },
  "canvas-reset": (el) => call("lighting_set_placement", { device_id: el.dataset.devId, x: 0, y: 0, width: 1, height: 1, rotation_deg: 0 }, { btn: el, ok: "Placement réinitialisé" }),
  "rgb-layer-add": (el) => {
    const cur = clone(arr(S && S.config && S.config.profile && S.config.profile.rgb_layers));
    cur.push({
      name: `Calque ${cur.length + 1}`,
      enabled: true,
      blend: "Add",
      opacity: 0.85,
      key_filter: [],
      effect: { kind: "ReactiveTyping", primary: "#FF3D63", secondary: "#00D4FF", speed: 1.2, brightness: 1.0, reverse: false },
    });
    call("set_rgb_layers", { layers: cur }, { btn: el, ok: "Calque RGB ajouté" });
  },
  "rgb-layer-del": (el) => {
    const idx = Number(el.dataset.idx);
    const cur = clone(arr(S && S.config && S.config.profile && S.config.profile.rgb_layers));
    cur.splice(idx, 1);
    local.layerPick = null;
    call("set_rgb_layers", { layers: cur }, { btn: el, ok: "Calque RGB supprimé" });
  },
  "kb-key": (el) => {
    if (local.tab !== "lighting") {
      local.selectedKeyId = el.dataset.keyId;
      loadRule();
      render();
    } else if (local.layerPick != null && el.dataset.code) {
      const code = el.dataset.code;
      setLayerKeys((keys) => (keys.includes(code) ? keys.filter((k) => k !== code) : [...keys, code]));
    } else if (local.paintMode && el.dataset.code) {
      call("set_per_key_color", { key_code: el.dataset.code, color: safeHex(local.paintColor) }, { silent: true });
    }
  },
};

export const CHANGE = {
  "effect-flow": (el) => call("lighting_set_placement", { ...placementOf(el.dataset.devId), device_id: el.dataset.devId, flow: el.value }, { ok: "Sens de l'effet enregistré" }),
  "rgb-commit": (el) => {
    const field = el.dataset.field;
    const v = field === "primary" || field === "secondary" ? safeHex(el.value) : parseFloat(el.value);
    call("set_rgb_config", { [field]: v, commit: true }, { rerender: false, silent: true });
  },
  "lighting-sync-all": (el) => call("lighting_sync_all", { enabled: el.checked }, { ok: el.checked ? "Tous les appareils sont synchronisés" : "Synchronisation globale coupée" }),
  "lgt-dev-en": (el) => call("lighting_set_device", { device_id: el.dataset.devId, enabled: el.checked }, { ok: el.checked ? "Appareil synchronisé" : "Appareil en mode autonome" }),
  "lgt-resize-zone": (el) => call("lighting_resize_zone", { device_id: el.dataset.devId, zone_id: el.dataset.zoneId, led_count: Number(el.value) }, { ok: `Zone réglée sur ${el.value} LEDs` }),
  "lgt-draft-chk": (el) => {
    const devId = el.dataset.devId;
    const zoneId = el.dataset.zoneId || null;
    const k = `${devId}|${zoneId || ""}`;
    local.lightingDrafts[k] = Object.assign(local.lightingDrafts[k] || {}, { [el.dataset.field]: el.checked });
    call("lighting_set_device", {
      device_id: devId,
      ...(zoneId ? { zone_id: zoneId } : {}),
      override: buildOverridePayload(devId, zoneId),
    }, { silent: true });
  },
  "lgt-commit": (el) => {
    const devId = el.dataset.devId;
    const zoneId = el.dataset.zoneId || null;
    const k = `${devId}|${zoneId || ""}`;
    const v = el.type === "range" ? parseFloat(el.value) : el.value;
    local.lightingDrafts[k] = Object.assign(local.lightingDrafts[k] || {}, { [el.dataset.field]: v });
    call("lighting_set_device", {
      device_id: devId,
      ...(zoneId ? { zone_id: zoneId } : {}),
      override: buildOverridePayload(devId, zoneId),
    }, { silent: true });
  },
  "canvas-coord": (el) => {
    const devId = el.dataset.devId;
    const pl = placementOf(devId);
    if (el.dataset.field === "rotation_deg") {
      pl.rotation_deg = clamp(Number(el.value) || 0, -180, 180);
    } else {
      pl[el.dataset.field] = clamp(Number(el.value) / 100, 0, 1);
    }
    call("lighting_set_placement", { device_id: devId, ...pl }, { silent: true });
  },
  "rgb-layer-en": (el) => {
    const idx = Number(el.dataset.idx);
    const cur = clone(arr(S && S.config && S.config.profile && S.config.profile.rgb_layers));
    if (cur[idx]) { cur[idx].enabled = el.checked; call("set_rgb_layers", { layers: cur }, { silent: true }); }
  },
  "rgb-layer-blend": (el) => {
    const idx = Number(el.dataset.idx);
    const cur = clone(arr(S && S.config && S.config.profile && S.config.profile.rgb_layers));
    if (cur[idx]) { cur[idx].blend = el.value; call("set_rgb_layers", { layers: cur }, { silent: true }); }
  },
  "rgb-layer-kind": (el) => {
    const idx = Number(el.dataset.idx);
    const cur = clone(arr(S && S.config && S.config.profile && S.config.profile.rgb_layers));
    if (cur[idx]) { cur[idx].effect.kind = el.value; call("set_rgb_layers", { layers: cur }, { silent: true }); }
  },
  "rgb-layer-color": (el) => {
    const idx = Number(el.dataset.idx);
    const cur = clone(arr(S && S.config && S.config.profile && S.config.profile.rgb_layers));
    if (cur[idx]) { cur[idx].effect[el.dataset.field] = safeHex(el.value); call("set_rgb_layers", { layers: cur }, { silent: true }); }
  },
  "rgb-layer-opacity": (el) => {
    const idx = Number(el.dataset.idx);
    const cur = clone(arr(S && S.config && S.config.profile && S.config.profile.rgb_layers));
    if (cur[idx]) { cur[idx].opacity = clamp(Number(el.value), 0, 1); call("set_rgb_layers", { layers: cur }, { silent: true }); }
  },
  "rgb-reverse": (el) => call("set_rgb_config", { reverse: el.checked, commit: true }, { silent: true }),
};

export const INPUT = {
  "lgt-draft": (el) => {
    updateLabel(el);
    const k = `${el.dataset.devId}|${el.dataset.zoneId || ""}`;
    const v = el.type === "range" ? parseFloat(el.value) : el.value;
    local.lightingDrafts[k] = Object.assign(local.lightingDrafts[k] || {}, { [el.dataset.field]: v });
  },
  "rgb-live": (el) => {
    updateLabel(el);
    const field = el.dataset.field;
    const v = field === "primary" || field === "secondary" ? safeHex(el.value) : parseFloat(el.value);
    throttled("rgb-" + field, 120, () => call("set_rgb_config", { [field]: v, commit: false }, { rerender: false, silent: true }));
  },
  "paint-color": (el) => { local.paintColor = el.value; },
};
