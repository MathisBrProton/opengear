// Fans, pump and curves.
import { call, toast } from "../ipc.js";
import { openModal } from "../modals.js";
import { render } from "../router.js";
import { curveDevice, local } from "../state.js";
import { arr, clamp, esc, inputVal, num, plural } from "../utils.js";
import { getSwFanDraft, presetCurve, savedFanRule, unifiedCoolingFans } from "../views/performance.js";

/** Give the rule of one fan to others, chosen one by one (pumps are never ticked for you). */
async function copyFanRule(btn) {
  const fans = unifiedCoolingFans();
  const from = fans.find((x) => x.key === btn.dataset.key);
  if (!from) return;
  const floor = num(from.fan.min_pct, 30);
  const targets = fans.filter((x) => x !== from);
  const picked = await openModal({
    title: "Copier ce réglage",
    html: `
      <p class="modal-text">Le réglage de « ${esc(from.fan.name)} » remplacera celui des ventilateurs cochés. Le plancher de sécurité de chacun reste appliqué.</p>
      <div class="check-list">${targets.map((x) => `<label><input type="checkbox" class="accent-cyan-ctl" value="${esc(x.key)}" ${num(x.fan.min_pct, 30) <= floor ? "checked" : ""} /><span class="grow">${esc(x.fan.name)}</span><span class="muted small">${x.fan.rpm != null ? `${num(x.fan.rpm)} tr/min` : ""}</span></label>`).join("")}</div>`,
    actions: [
      { label: "Copier", cls: "btn-primary", value: (back) => [...back.querySelectorAll(".check-list input:checked")].map((i) => i.value) },
      { label: "Annuler", value: null, autofocus: true },
    ],
  });
  if (!picked || !picked.length) return;
  const rule = savedFanRule(from);
  let done = 0;
  for (const x of targets.filter((y) => picked.includes(y.key))) {
    const r = await call("device_fan_rule_set", { device: x.deviceId, fan: x.fan.id, ...rule }, { silent: true, rerender: false });
    if (r) { done += 1; delete local.fanRuleDrafts[x.key]; }
  }
  render();
  if (done) toast(`Réglage copié sur ${plural(done, "ventilateur", "ventilateurs")}`, "ok");
}

export const ACT = {
  // The backend writes the pump channel, wherever it sits: show that one, not channel 0.
  "sl3-preset": (el) => {
    const cd = curveDevice();
    if (!cd) return;
    const idx = arr(cd.curves && cd.curves.channels).findIndex((c) => c.is_pump);
    if (idx >= 0) { local.selectedCoolingIdx = idx; local.coolingPane = "bios"; }
    call("device_pump_preset", { device: cd.info.id, preset: el.dataset.preset }, { btn: el, ok: `Pompe : ${el.textContent.trim()}` });
  },
  "cool-ch": (el) => { local.coolingPane = "bios"; local.selectedCoolingIdx = Number(el.dataset.val); render(); },
  "cool-pol": (el) => {
    const cd = curveDevice();
    const ch = cd && cd.curves.channels[local.selectedCoolingIdx];
    if (ch) ch.policy = el.dataset.val;
    render();
  },
  "cool-read-bios": (el) => {
    const cd = curveDevice();
    const id = el.dataset.device || (cd && cd.info.id);
    if (!id) return;
    call("device_curve_read", { device: id }, { btn: el, ok: "Réglages relus depuis le BIOS" });
  },
  "cool-apply": (el) => {
    const cd = curveDevice();
    const id = el.dataset.device || (cd && cd.info.id);
    const ch = cd && cd.curves.channels[local.selectedCoolingIdx];
    if (!id || !ch) return;
    call("device_curve_set", { device: id, index: local.selectedCoolingIdx, policy: ch.policy, source: ch.source || "CpuBios", hysteresis_c: num(ch.hysteresis_c, 3), smoothing_secs: num(ch.smoothing_secs, 0), curve: ch.curve, apply: true }, { btn: el, ok: `${ch.short_label || ch.label} : réglage appliqué à la carte mère` });
  },
  "sio-refresh": (el) => call("device_fan_refresh", { device: el.dataset.device }, { btn: el, ok: "Vitesses actualisées" }),
  "sw-fan-ch": (el) => { local.coolingPane = "sw"; local.selectedFanKey = el.dataset.val; render(); },
  "sw-fan-sub": (el) => { local.selectedSwCurveIdx = Number(el.dataset.val) || 0; render(); },
  "sw-fan-mode": (el) => {
    const fan = unifiedCoolingFans().find((x) => x.key === el.dataset.key);
    if (!fan) return;
    const draft = getSwFanDraft(fan);
    draft.mode = el.dataset.val;
    if (draft.mode === "auto") {
      call("device_fan_rule_set", { device: fan.deviceId, fan: fan.fan.id, mode: "auto" }, { btn: el, ok: "Ventilateur rendu au BIOS" }).then((r) => { if (r) { delete local.fanRuleDrafts[fan.key]; render(); } });
    } else {
      render();
    }
  },
  "sw-curve-preset": (el) => {
    const fan = unifiedCoolingFans().find((x) => x.key === el.dataset.key);
    if (!fan) return;
    const d = getSwFanDraft(fan);
    if (d.mode !== "mix") d.mode = "curve";
    d[Number(el.dataset.sub) === 1 ? "mix_curve" : "curve"] = presetCurve(el.dataset.preset, num(fan.fan.min_pct, 30));
    render();
  },
  "sw-fan-cancel": (el) => { delete local.fanRuleDrafts[el.dataset.key]; render(); },
  "sw-fan-copy": (el) => copyFanRule(el),
  "sw-fan-mix-op": (el) => {
    const fan = unifiedCoolingFans().find((x) => x.key === el.dataset.key);
    if (!fan) return;
    getSwFanDraft(fan).mix_op = el.dataset.val;
    render();
  },
  "sw-fan-apply": async (el) => {
    const fan = unifiedCoolingFans().find((x) => x.key === el.dataset.key);
    if (!fan) return;
    const r = await call("device_fan_rule_set", { device: fan.deviceId, fan: fan.fan.id, ...getSwFanDraft(fan) }, { btn: el, ok: `${fan.fan.name} : règle appliquée` });
    if (r) { delete local.fanRuleDrafts[fan.key]; render(); }
  },
  "sw-fan-calibrate": (el) => call("device_fan_calibrate", { device: el.dataset.device, fan: el.dataset.fan }, { btn: el, ok: "Calibration lancée…" }),
  "sw-fan-cal-cancel": (el) => call("device_fan_calibrate", { cancel: true }, { btn: el, ok: "Calibration annulée" }),
  "dev-fan-apply": (el) => {
    const pct = Number(inputVal(el.dataset.target) ?? 65);
    call("device_fan_set", { device: el.dataset.device, target: pct }, { btn: el, ok: `Ventilateurs forcés à ${pct} %` });
  },
  "dev-fan-auto": (el) => call("device_fan_set", { device: el.dataset.device, target: "auto" }, { btn: el, ok: "Ventilateurs rendus au BIOS" }),
};

export const CHANGE = {
  "fan-rename": (el) => {
    const { device, fan, name } = el.dataset;
    const next = el.value.trim();
    if (next === name) { el.value = name; return; }
    call("device_fan_rename", { device, fan, name: next }, { ok: `Ventilateur renommé « ${next || el.placeholder} »` });
  },
  "cool-src": (el) => {
    const cd = curveDevice();
    const id = el.dataset.device || (cd && cd.info.id);
    const ch = cd && cd.curves.channels[local.selectedCoolingIdx];
    if (!id || !ch) return;
    ch.source = el.value;
    call("device_curve_set", { device: id, index: local.selectedCoolingIdx, source: ch.source, ...(ch.custom_mix ? { custom_mix: ch.custom_mix } : {}), hysteresis_c: num(ch.hysteresis_c, 3), smoothing_secs: num(ch.smoothing_secs, 0), apply: false }, { ok: "Température de référence modifiée" });
  },
  "cool-mix": (el) => {
    const cd = curveDevice();
    const id = el.dataset.device || (cd && cd.info.id);
    const ch = cd && cd.curves.channels[local.selectedCoolingIdx];
    if (!id || !ch) return;
    ch.custom_mix = { op: "max", a: "cpu", b: "gpu_edge", ...ch.custom_mix, [el.dataset.part]: el.value };
    call("device_curve_set", { device: id, index: local.selectedCoolingIdx, source: "CustomMix", custom_mix: ch.custom_mix, hysteresis_c: num(ch.hysteresis_c, 3), smoothing_secs: num(ch.smoothing_secs, 0), apply: false }, { ok: "Source composée mise à jour" });
  },
  "cool-hyst": (el) => {
    const cd = curveDevice();
    const id = el.dataset.device || (cd && cd.info.id);
    const ch = cd && cd.curves.channels[local.selectedCoolingIdx];
    if (!id || !ch) return;
    ch.hysteresis_c = Number(el.value);
    call("device_curve_set", { device: id, index: local.selectedCoolingIdx, source: ch.source || "CpuBios", hysteresis_c: ch.hysteresis_c, smoothing_secs: num(ch.smoothing_secs, 0), apply: false }, { ok: `Hystérésis : ${ch.hysteresis_c} °C` });
  },
  "cool-smooth": (el) => {
    const cd = curveDevice();
    const id = el.dataset.device || (cd && cd.info.id);
    const ch = cd && cd.curves.channels[local.selectedCoolingIdx];
    if (!id || !ch) return;
    ch.smoothing_secs = Number(el.value);
    call("device_curve_set", { device: id, index: local.selectedCoolingIdx, source: ch.source || "CpuBios", hysteresis_c: num(ch.hysteresis_c, 3), smoothing_secs: ch.smoothing_secs, apply: false }, { ok: ch.smoothing_secs ? `Lissage : ${ch.smoothing_secs} s` : "Lissage désactivé" });
  },
  "curve-pt": (el) => {
    const cd = curveDevice();
    const ch = cd && cd.curves.channels[local.selectedCoolingIdx];
    if (!ch) return;
    const i = Number(el.dataset.pt);
    const pt = Object.assign({}, ch.curve[i]);
    let v = Math.round(Number(el.value));
    if (!Number.isFinite(v)) v = el.dataset.field === "temp_c" ? num(pt.temp_c, 50) : num(pt.duty_pct, 50);
    if (el.dataset.field === "temp_c") {
      const lo = i === 0 ? 20 : num(ch.curve[i - 1].temp_c) + 1;
      const hi = i === ch.curve.length - 1 ? 100 - (ch.curve.length - 1 - i) : num(ch.curve[i + 1].temp_c) - 1;
      pt.temp_c = clamp(v, lo, Math.max(lo, hi));
    } else {
      pt.duty_pct = clamp(v, ch.is_pump ? 45 : 0, 100);
    }
    ch.curve[i] = pt;
    ch.policy = "Manual";
    render();
  },
  "sw-fan-fixed": (el) => {
    const fan = unifiedCoolingFans().find((x) => x.key === el.dataset.key);
    if (fan) { getSwFanDraft(fan).fixed_pct = Number(el.value); render(); }
  },
  "sw-fan-src": (el) => {
    const fan = unifiedCoolingFans().find((x) => x.key === el.dataset.key);
    if (!fan) return;
    const d = getSwFanDraft(fan);
    if (Number(el.dataset.sub) === 1) d.mix_source = el.value;
    else d.source = el.value;
    render();
  },
  "sw-fan-mix": (el) => {
    const fan = unifiedCoolingFans().find((x) => x.key === el.dataset.key);
    if (!fan) return;
    const d = getSwFanDraft(fan);
    const target = Number(el.dataset.sub) === 1 ? (d.mix_custom = d.mix_custom || { op: "max", a: "cpu", b: "gpu_edge" }) : (d.custom_mix = d.custom_mix || { op: "max", a: "cpu", b: "gpu_edge" });
    target[el.dataset.part] = el.value;
    render();
  },
  "sw-fan-hyst": (el) => {
    const fan = unifiedCoolingFans().find((x) => x.key === el.dataset.key);
    if (fan) { getSwFanDraft(fan).hysteresis_c = Number(el.value); render(); }
  },
  "sw-fan-smooth": (el) => {
    const fan = unifiedCoolingFans().find((x) => x.key === el.dataset.key);
    if (fan) { getSwFanDraft(fan).smoothing_secs = Number(el.value); render(); }
  },
  "sw-fan-ramp": (el) => {
    const fan = unifiedCoolingFans().find((x) => x.key === el.dataset.key);
    if (fan) { getSwFanDraft(fan).ramp_pct_per_sec = Number(el.value); render(); }
  },
  "sw-curve-pt": (el) => {
    const fan = unifiedCoolingFans().find((x) => x.key === el.dataset.key);
    if (!fan) return;
    const d = getSwFanDraft(fan);
    const curve = Number(el.dataset.sub) === 1 ? d.mix_curve : d.curve;
    const i = Number(el.dataset.pt);
    const pt = Object.assign({}, curve[i]);
    let v = Math.round(Number(el.value));
    if (!Number.isFinite(v)) v = el.dataset.field === "temp_c" ? num(pt.temp_c, 50) : num(pt.duty_pct, 50);
    if (el.dataset.field === "temp_c") {
      const lo = i === 0 ? 20 : num(curve[i - 1].temp_c) + 1;
      const hi = i === curve.length - 1 ? 100 - (curve.length - 1 - i) : num(curve[i + 1].temp_c) - 1;
      pt.temp_c = clamp(v, lo, Math.max(lo, hi));
    } else {
      pt.duty_pct = clamp(v, num(fan.fan.min_pct, 30), 100);
    }
    curve[i] = pt;
    render();
  },
};
