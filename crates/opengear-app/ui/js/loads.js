// Display mode, and what is only read when its screen opens.
import { humanError, rpc, setBusy, setStatus, toast } from "./ipc.js";
import { render, softRender } from "./router.js";
import { S, applyState, local, ui, updateChrome } from "./state.js";

export async function setMode(mode, btn) {
  if ((mode !== "simple" && mode !== "expert") || mode === ui().mode) return;
  const prev = ui().mode;
  if (S.ui) S.ui.mode = mode;
  else local.uiModeOverride = mode;
  updateChrome();
  render();
  try {
    setBusy(btn, true);
    const data = await rpc("set_ui_prefs", { ui_mode: mode });
    if (data && data.config) applyState(data);
    if (S.ui) S.ui.mode = S.ui.mode || mode;
  } catch (e) {
    const msg = String(e && e.message);
    if (/Commande IPC inconnue/i.test(msg)) {
      local.uiModeOverride = mode;
    } else {
      if (S.ui) S.ui.mode = prev;
      else local.uiModeOverride = prev;
      toast(humanError(msg), "err");
      updateChrome();
      render();
      return;
    }
  } finally {
    setBusy(btn, false);
  }
  setStatus(mode === "expert" ? "Mode Expert : tous les réglages sont visibles." : "Mode Simple : réglages avancés masqués.");
}

export async function loadDiagnostics() {
  local.diag.loading = true;
  if (local.tab === "system" && local.sub.system === "diag") softRender();
  try {
    local.diag.data = await rpc("get_diagnostics", {});
    local.diag.error = null;
  } catch (e) {
    local.diag.error = humanError(e && e.message);
  } finally {
    local.diag.loading = false;
    updateChrome();
    if (local.tab === "home" || (local.tab === "system" && local.sub.system === "diag")) softRender();
  }
}

export async function loadBackups() {
  local.backups.loading = true;
  if (local.tab === "system") softRender();
  try {
    local.backups.data = await rpc("device_list_backups", {});
    local.backups.error = null;
  } catch (e) {
    local.backups.error = humanError(e && e.message);
  } finally {
    local.backups.loading = false;
    if (local.tab === "system") softRender();
  }
}
