import { arr, clamp, num, safeHex } from "./utils.js";
import { S, local } from "./state.js";

function hexToRgb(hex) {
  const h = safeHex(hex).slice(1);
  return [parseInt(h.slice(0, 2), 16), parseInt(h.slice(2, 4), 16), parseInt(h.slice(4, 6), 16)];
}

function hsvToRgb(h, s, v) {
  h = ((h % 360) + 360) % 360;
  const c = v * s;
  const x = c * (1 - Math.abs(((h / 60) % 2) - 1));
  const m = v - c;
  let r = 0, g = 0, b = 0;
  if (h < 60) [r, g, b] = [c, x, 0];
  else if (h < 120) [r, g, b] = [x, c, 0];
  else if (h < 180) [r, g, b] = [0, c, x];
  else if (h < 240) [r, g, b] = [0, x, c];
  else if (h < 300) [r, g, b] = [x, 0, c];
  else [r, g, b] = [c, 0, x];
  return [Math.round((r + m) * 255), Math.round((g + m) * 255), Math.round((b + m) * 255)];
}

function lerpRgb(a, b, t) {
  t = clamp(t, 0, 1);
  return [0, 1, 2].map((k) => Math.round(a[k] + (b[k] - a[k]) * t));
}

function sampleEffect(rgb, keyCode, nx, ny, t) {
  const p1 = hexToRgb(rgb.primary);
  const p2 = hexToRgb(rgb.secondary);
  const sp = num(rgb.speed, 1);
  const dir = rgb.reverse ? -1 : 1;
  let c = p1;
  switch (rgb.kind) {
    case "Off": c = [12, 15, 22]; break;
    case "PerKey": c = rgb.per_key && keyCode && rgb.per_key[keyCode] ? hexToRgb(rgb.per_key[keyCode]) : p1; break;
    case "RainbowWave": c = hsvToRgb(nx * 360 - dir * t * 120 * sp, 1, 1); break;
    case "SpiralRainbow": {
      const dx = nx - 0.5;
      const dy = (ny - 0.5) * 0.45;
      c = hsvToRgb((Math.atan2(dy, dx) * 180) / Math.PI + Math.hypot(dx, dy) * 240 - dir * t * 140 * sp, 1, 1);
      break;
    }
    case "SpectrumCycle": c = hsvToRgb(t * 45 * sp, 1, 1); break;
    case "Breathing": {
      const ph = Math.sin(t * 2 * sp) * 0.5 + 0.5;
      const mix = lerpRgb(p1, p2, ph);
      const f = 0.18 + 0.82 * ph;
      c = mix.map((x) => Math.round(x * f));
      break;
    }
    case "ColorWave": c = lerpRgb(p1, p2, Math.sin(nx * Math.PI * 2 - dir * t * 3 * sp) * 0.5 + 0.5); break;
    case "Visor": {
      const scan = Math.sin(t * 1.8 * sp) * 0.5 + 0.5;
      const g = Math.max(0, 1 - Math.abs(nx - scan) * 5);
      c = lerpRgb(p2.map((x) => x * 0.15), p1, g * g);
      break;
    }
    case "Rain": {
      const seed = Math.abs(Math.sin(Math.floor(nx * 23) * 37.7 + 11.3));
      const d = (((t * 0.85 * sp + seed * 7) % 1) - ny + 1) % 1;
      const tail = Math.max(0, 1 - d * 3.2);
      c = lerpRgb(p2.map((x) => x * 0.12), p1, tail * tail);
      break;
    }
    case "Gradient": c = lerpRgb(p1, p2, rgb.reverse ? 1 - nx : nx); break;
    case "Thermal": c = [0, 212, 255]; break;
    default: c = p1;
  }
  const br = num(rgb.brightness, 1);
  return `rgb(${Math.round(c[0] * br)},${Math.round(c[1] * br)},${Math.round(c[2] * br)})`;
}

/** Where each LED of a zone reads the effect. Same rule as `Placement::effect_positions` (opengear-core). */
export function effectPositions(zone, pl, sideways) {
  const rad = (num(pl.rotation_deg, 0) * Math.PI) / 180;
  const turned = arr(zone.leds).map((l) => {
    const dx = l.x - 0.5;
    const dy = l.y - 0.5;
    return [0.5 + dx * Math.cos(rad) - dy * Math.sin(rad), 0.5 + dx * Math.sin(rad) + dy * Math.cos(rad)];
  });
  const same = (k) => turned.every((p) => Math.abs(p[k] - turned[0][k]) < 1e-3);
  const upright = turned.length > 0 && same(0) && !same(1);
  let flow = pl.flow || "auto";
  if (!sideways) flow = "across";
  else if (flow === "auto") flow = upright ? "up" : "across";
  return turned.map(([x, y]) => {
    if (flow === "across") return [clamp(pl.x + x * pl.width, 0, 1), clamp(pl.y + y * pl.height, 0, 1)];
    const along = clamp(y, 0, 1);
    return [flow === "up" ? 1 - along : along, upright ? 0.5 : clamp(x, 0, 1)];
  });
}

/** Still picture of an effect, for its button: time runs from left to right when it is uniform. */
export function effectSwatch(kind, primary, secondary) {
  const strip = {
    Ambilight: "linear-gradient(90deg,#1d6fd8,#35c2a0,#f0b64a,#d9534f)",
    Thermal: "linear-gradient(90deg,#00d0ff,#00e996,#ffb91e,#ff1e46)",
    Off: "#1c1c1f",
    AudioVisualizer: `linear-gradient(90deg,${[30, 70, 45, 95, 60, 35, 80, 50].map((h, i) => `${i % 2 ? primary : secondary} ${i * 12.5}% ${i * 12.5 + 9}%,#1c1c1f ${i * 12.5 + 9}% ${(i + 1) * 12.5}%`).join(",")})`,
    ReactiveTyping: `radial-gradient(circle at 50% 50%,${primary} 0 12%,#1c1c1f 24% 38%,${primary} 50%,#1c1c1f 64%)`,
    PerKey: `linear-gradient(90deg,${["#ff1848", "#ffc400", "#00eb91", "#00d4ff", "#9b3cff"].map((c, i) => `${c} ${i * 20}% ${i * 20 + 17}%,#1c1c1f ${i * 20 + 17}% ${(i + 1) * 20}%`).join(",")})`,
  }[kind];
  if (strip) return strip;
  const cfg = { kind, primary, secondary, speed: 1, brightness: 1, reverse: false };
  const span = { SpectrumCycle: 8, Breathing: Math.PI }[kind];
  const at = (x) => (span ? sampleEffect(cfg, "", 0.5, 0.5, x * span + (kind === "Breathing" ? -Math.PI / 4 : 0)) : sampleEffect(cfg, "", x, 0.5, 0.9));
  return `linear-gradient(90deg,${Array.from({ length: 13 }, (_, i) => at(i / 12)).join(",")})`;
}

// The page is redrawn whenever a frame is asked for, even an empty one: up to 60 times per second
// while an effect moves, whatever the screen, and only now and then the rest of the time.
function stepPreview(nowMs) {
  const moving = paintPreview(nowMs);
  setTimeout(() => requestAnimationFrame(stepPreview), moving ? 12 : 150);
}

/** Colours the previews on screen; tells whether they move. */
function paintPreview(nowMs) {
  if (document.visibilityState !== "visible" || !S || local.tab !== "lighting") return false;
  const keys = document.querySelectorAll("[data-live] .kb-key");
  const canvasLeds = document.querySelectorAll(".canvas-led");
  if (!keys.length && !canvasLeds.length) return false;

  const prof = S.config.profile;
  const rgb = prof.rgb;
  const t = (nowMs - local.animStart) / 1000;
  const staticEff = ["Static", "PerKey", "Off", "Gradient"].includes(rgb.kind);

  const sig = `${rgb.kind}|${rgb.primary}|${rgb.secondary}|${rgb.brightness}|${rgb.reverse}|${JSON.stringify(rgb.per_key || {})}|${prof.enable_rgb}`;
  if (staticEff && sig === local.lastPreviewSig) return false;
  local.lastPreviewSig = sig;
  keys.forEach((el) => {
    el.style.borderColor = prof.enable_rgb === false
      ? "rgba(255,255,255,0.14)"
      : sampleEffect(rgb, el.dataset.code || "", Number(el.dataset.nx), Number(el.dataset.ny), t);
  });
  canvasLeds.forEach((el) => {
    el.style.background = sampleEffect(rgb, el.dataset.code || "", Number(el.dataset.cx), Number(el.dataset.cy), t);
  });
  return !staticEff;
}

export function startRgbPreviewLoop() {
  requestAnimationFrame(stepPreview);
}
