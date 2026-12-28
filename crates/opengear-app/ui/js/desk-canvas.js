// Moving and resizing the devices drawn on the desk.
import { call } from "./ipc.js";
import { render } from "./router.js";
import { local, placementOf } from "./state.js";
import { clamp, devId } from "./utils.js";

let canvasDrag = null;
document.addEventListener("pointerdown", (ev) => {
  const resizeGrip = ev.target.closest("[data-canvas-resize]");
  const devBox = ev.target.closest("[data-canvas-dev]");
  const canvas = document.getElementById("desk-canvas");
  if (!canvas || (!resizeGrip && !devBox)) return;
  const devId = resizeGrip ? resizeGrip.dataset.canvasResize : devBox.dataset.canvasDev;
  local.canvasSelectedId = devId;
  const box = canvas.querySelector(`[data-canvas-dev="${CSS.escape(devId)}"]`);
  const pl = placementOf(devId);
  const rect = canvas.getBoundingClientRect();
  canvasDrag = { devId, box, rect, mode: resizeGrip ? "resize" : "move", startX: ev.clientX, startY: ev.clientY, init: { ...pl }, cur: { ...pl }, moved: false };
});
document.addEventListener("pointermove", (ev) => {
  if (!canvasDrag) return;
  const dx = (ev.clientX - canvasDrag.startX) / Math.max(1, canvasDrag.rect.width);
  const dy = (ev.clientY - canvasDrag.startY) / Math.max(1, canvasDrag.rect.height);
  if (Math.abs(dx) > 0.004 || Math.abs(dy) > 0.004) canvasDrag.moved = true;
  const cur = canvasDrag.cur;
  if (canvasDrag.mode === "move") {
    cur.x = clamp(canvasDrag.init.x + dx, 0, 1 - cur.width);
    cur.y = clamp(canvasDrag.init.y + dy, 0, 1 - cur.height);
  } else {
    cur.width = clamp(canvasDrag.init.width + dx, 0.08, 1 - cur.x);
    cur.height = clamp(canvasDrag.init.height + dy, 0.08, 1 - cur.y);
  }
  canvasDrag.box.style.left = `${(cur.x * 100).toFixed(1)}%`;
  canvasDrag.box.style.top = `${(cur.y * 100).toFixed(1)}%`;
  canvasDrag.box.style.width = `${(cur.width * 100).toFixed(1)}%`;
  canvasDrag.box.style.height = `${(cur.height * 100).toFixed(1)}%`;
});
document.addEventListener("pointerup", () => {
  if (!canvasDrag) return;
  const drag = canvasDrag;
  canvasDrag = null;
  if (drag.moved) {
    call("lighting_set_placement", { device_id: drag.devId, ...drag.cur }, { silent: true });
  } else {
    render();
  }
});
