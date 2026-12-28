// Profiles, scenes and the games linked to them.
import { drawGames, drawScenes, gamesDialog, manageScenesDialog, saveSceneDialog, savedScenes } from "../dialogs.js";
import { call, humanError, rpc, setBusy, toast } from "../ipc.js";
import { render } from "../router.js";
import { S, local } from "../state.js";
import { arr, downloadText, inputVal } from "../utils.js";

const MAX_PROFILE_IMPORT_BYTES = 2 * 1024 * 1024;

/** Name of a program as Windows reports it: « Valorant » means valorant.exe. */
export function programName(raw) {
  const name = String(raw || "").trim().toLowerCase();
  return name && !/\.[a-z0-9]+$/.test(name) ? `${name}.exe` : name;
}

/** Edit the programs that activate the profile shown on the Profils page. */
function linkApps(edit, ok, btn = null) {
  const p = S.config.profiles_info.find((x) => x.name === local.selectedProfile);
  if (!p) return Promise.resolve(null);
  const apps = [...new Set(edit(arr(p.linked_apps)))];
  return call("profile_set_linked_apps", { profile: p.name, apps }, { btn, ok });
}

export const ACT = {
  "scene-save": (el) => saveSceneDialog(el),
  "scene-manage": () => manageScenesDialog(),
  "scene-update": (el) => {
    const p = savedScenes().find((x) => x.label === el.dataset.name);
    if (p) call("scene_save", { name: p.label, parts: p.parts }, { btn: el, ok: `Ambiance mise à jour : ${p.label}` });
  },
  "scene-delete": (el) => call("scene_delete", { name: el.dataset.name }, { btn: el, ok: `Ambiance supprimée : ${el.dataset.name}` }).then(drawScenes),
  "apply-preset": (el) => call("apply_preset", { preset: el.dataset.preset }, { btn: el }),
  "switch-profile": (el) => call("switch_profile", { name: el.dataset.name }, { btn: el, ok: `Profil « ${el.dataset.name} » activé` }),
  "create-profile": (el) => {
    const name = String(inputVal("new-profile") || "").trim();
    if (!name) { toast("Donne un nom au nouveau profil.", "err"); return; }
    call("create_profile", { name }, { btn: el, ok: `Profil « ${name} » créé` }).then((r) => { if (r) { local.selectedProfile = name; render(); } });
  },
  games: (el) => gamesDialog(el.dataset.mode),
  "game-link": (el) => linkApps((apps) => [...apps, el.dataset.exe], `${el.dataset.exe} lié au profil`, el).then(drawGames),
  // A profile that already has the name of the game is linked to it instead of being copied.
  "game-profile": async (el) => {
    const { name, exe } = el.dataset;
    const known = S.config.profiles_info.find((p) => p.name.toLowerCase() === name.toLowerCase());
    local.selectedProfile = known ? known.name : name.slice(0, 60);
    if (known) await linkApps((apps) => [...apps, exe], `${exe} lié au profil`, el);
    else await call("create_profile", { name: local.selectedProfile, apps: [exe], activate: false }, { btn: el, ok: `Profil « ${local.selectedProfile} » créé : il s'activera avec le jeu` });
    drawGames();
  },
  "duplicate-profile": (el) => {
    const base = el.dataset.name.replace(/ \d+$/, "");
    const used = S.config.profiles.map((n) => n.toLowerCase());
    let n = 2;
    while (used.includes(`${base} ${n}`.toLowerCase())) n += 1;
    const name = `${base} ${n}`;
    call("create_profile", { name, from: el.dataset.name }, { btn: el, ok: `Profil « ${name} » créé` }).then((r) => { if (r) { local.selectedProfile = name; render(); } });
  },
  "delete-profile": (el) => call("delete_profile", { name: el.dataset.name }, { btn: el, ok: `Profil « ${el.dataset.name} » supprimé` }),
  "export-profile": async (el) => {
    setBusy(el, true);
    try {
      const res = await rpc("profile_export_json", el.dataset.name ? { name: el.dataset.name } : {});
      downloadText(`opengear-profil-${String(res.name || "profil").toLowerCase().replace(/[^a-z0-9_-]/g, "_")}.json`, res.json || "{}");
      toast(`Profil « ${res.name} » exporté`, "ok");
    } catch (e) {
      toast(humanError(e && e.message), "err");
    } finally {
      setBusy(el, false);
    }
  },
  "import-profile": (el) => {
    const inp = document.createElement("input");
    inp.type = "file";
    inp.accept = ".json,application/json";
    inp.onchange = async () => {
      const f = inp.files && inp.files[0];
      if (!f) return;
      if (f.size > MAX_PROFILE_IMPORT_BYTES) {
        toast("Fichier trop volumineux : limite de 2 Mo pour un profil OpenGear.", "err");
        return;
      }
      let text;
      try {
        text = await f.text();
      } catch (_) {
        toast("Impossible de lire ce fichier.", "err");
        return;
      }
      call("profile_import_json", { json: text }, { btn: el, ok: `Profil importé depuis ${f.name}` });
    };
    inp.click();
  },
  "linked-add": () => {
    const app = programName(inputVal("linked-app"));
    if (app) linkApps((cur) => [...cur, app], `${app} lié au profil`);
  },
  "link-app": (el) => linkApps((cur) => [...cur, programName(el.dataset.app)], `${el.dataset.app} lié au profil`, el),
  "unlink-app": (el) => linkApps((cur) => cur.filter((a) => a !== el.dataset.app), `${el.dataset.app} retiré`, el),
};

export const CHANGE = {
  "scene-rename": async (el) => {
    const { name } = el.dataset;
    const next = el.value.trim();
    if (next && next !== name) await call("scene_rename", { name, new_name: next }, { ok: `Ambiance renommée « ${next} »` });
    drawScenes();
  },
  "profile-power": (el) => call("profile_set_power_plan", { profile: el.dataset.profile, guid: el.value || null }, { ok: "Mode d'alimentation du profil enregistré" }),
  "rename-profile": (el) => {
    const name = el.dataset.name;
    const next = el.value.trim();
    if (!next || next === name) { el.value = name; return; }
    local.selectedProfile = next;
    call("rename_profile", { name, new_name: next }, { ok: `Profil renommé « ${next} »` }).then((r) => { if (r === null) { local.selectedProfile = name; render(); } });
  },
  "switch-profile": (el) => call("switch_profile", { name: el.value }, { ok: `Profil « ${el.value} » activé` }),
};
