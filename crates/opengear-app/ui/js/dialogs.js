import { PRESET_ICONS, ICONS, arr, esc } from "./utils.js";
import { S, local } from "./state.js";
import { call, humanError, rpc } from "./ipc.js";
import { openModal } from "./modals.js";
import { translateDom } from "./i18n.js";

const redraw = (el, html) => { el.innerHTML = html; translateDom(el); };
const same = (a, b) => String(a).toLowerCase() === String(b).toLowerCase();

// ==================== AMBIANCES ====================
export const savedScenes = () => S.presets.filter((p) => p.custom);

/** Name not used yet: « Mon ambiance », « Mon ambiance 2 »… */
function freeName(base, used) {
  let name = base;
  for (let i = 2; used.some((u) => same(u, name)); i++) name = `${base} ${i}`;
  return name;
}

/** Save the current setup as a scene of the home screen. */
export async function saveSceneDialog(btn) {
  const audio = (S.telemetry && S.telemetry.audio) || {};
  const effect = arr(S.effects).find((e) => e.id === S.config.profile.rgb.kind);
  const plan = S.power_plans.find((p) => p.active);
  const devices = arr(S.device_list);
  const parts = [
    ["lighting", "Éclairage", effect ? effect.label : "", true],
    ["fans", "Ventilation", "", devices.some((d) => d.cooling || d.curves)],
    ["sound", "Son", audio.available ? `Volume ${audio.output_volume_pct} %` : "", audio.available || devices.some((d) => d.equalizer)],
    ["power", "Alimentation", plan ? plan.name : "", !!plan],
  ].filter(([, , , on]) => on);
  const answer = openModal({
    title: "Enregistrer l'ambiance actuelle",
    html: `
      <p class="modal-text">Règle ton setup comme tu l'aimes, puis retrouve-le en un clic depuis l'accueil ou la zone de notification.</p>
      <input id="scene-name" class="og-input mt-12 w-full" value="${esc(freeName("Mon ambiance", savedScenes().map((p) => p.label)))}" maxlength="32" aria-label="Nom de l'ambiance" spellcheck="false" />
      <div class="check-list">${parts.map(([id, label, now]) => `<label><input type="checkbox" class="accent-cyan-ctl" value="${id}" checked /><span class="grow">${label}</span><span class="muted small">${esc(now)}</span></label>`).join("")}</div>`,
    actions: [
      { label: "Enregistrer", cls: "btn-primary", value: (back) => ({ name: back.querySelector("#scene-name").value, parts: [...back.querySelectorAll(".check-list input:checked")].map((i) => i.value) }) },
      { label: "Annuler", value: null },
    ],
  });
  const field = document.getElementById("scene-name");
  field.addEventListener("keydown", (ev) => { if (ev.key === "Enter") { ev.preventDefault(); field.closest(".modal").querySelector(".btn-primary").click(); } });
  // After the dialog has put the focus on its first button.
  setTimeout(() => field.select(), 0);
  const scene = await answer;
  if (scene) call("scene_save", scene, { btn });
}

/** Redraw the scenes of the manager, if it is open. */
export function drawScenes() {
  const el = document.getElementById("scene-manager");
  if (!el) return;
  redraw(el, savedScenes().map((p) => `
    <div class="list-row">
      <div class="grow">
        <input class="title-input sm" value="${esc(p.label)}" maxlength="32" aria-label="Nom de l'ambiance" title="Clique pour renommer" data-change="scene-rename" data-name="${esc(p.label)}" spellcheck="false" />
        <div class="muted small">${esc(p.description)}</div>
      </div>
      <button type="button" class="btn btn-sm btn-secondary" data-act="apply-preset" data-preset="${esc(p.id)}">Appliquer</button>
      <button type="button" class="btn btn-sm btn-ghost" data-act="scene-update" data-name="${esc(p.label)}" title="Remplacer son contenu par les réglages actuels">Mettre à jour</button>
      <button type="button" class="btn btn-sm btn-ghost" data-act="scene-delete" data-name="${esc(p.label)}">Supprimer</button>
    </div>`).join("") || `<div class="muted">Aucune ambiance enregistrée.</div>`);
}

export function manageScenesDialog() {
  openModal({
    title: "Mes ambiances",
    html: `<div id="scene-manager"></div>`,
    wide: true,
    actions: [{ label: "Fermer", value: null }],
  });
  drawScenes();
}

export const presetIcon = (p) => (p.custom ? ICONS.spark : PRESET_ICONS[p.id] || ICONS.spark);

// ==================== JEUX INSTALLÉS ====================
let games = null;

/** Redraw the installed games, if their dialog is open. */
export function drawGames() {
  const el = document.getElementById("game-list");
  if (!el || !games) return;
  const link = el.dataset.mode === "link" ? local.selectedProfile : null;
  const owner = (exe) => S.config.profiles_info.find((p) => arr(p.linked_apps).some((a) => same(a, exe)));
  redraw(el, games.map((g) => {
    const own = owner(g.exe);
    const button = link
      ? `<button type="button" class="btn btn-sm btn-secondary" data-act="game-link" data-exe="${esc(g.exe)}">Lier</button>`
      : `<button type="button" class="btn btn-sm btn-secondary" data-act="game-profile" data-name="${esc(g.name)}" data-exe="${esc(g.exe)}">Créer un profil</button>`;
    return `
      <div class="list-row">
        <div class="grow min-w-0"><div class="ellipsis">${esc(g.name)}</div><div class="muted small">${esc(g.store)} · ${esc(g.exe)}</div></div>
        ${own && (!link || own.name === link) ? `<span class="pill"><span class="dot"></span>Profil ${esc(own.name)}</span>` : button}
      </div>`;
  }).join("") || `<div class="muted">Aucun jeu trouvé dans Steam, Epic Games, GOG, Riot, Ubisoft, EA, Battle.net ou Xbox. Tu peux lier un programme par son nom.</div>`);
}

/** Installed games: a new profile for each (`mode` "create"), or a link to the profile shown ("link"). */
export async function gamesDialog(mode) {
  games = null;
  openModal({
    title: mode === "link" ? "Lier un jeu installé" : "Créer un profil depuis un jeu",
    html: `
      <p class="modal-text">${mode === "link" ? "Ce profil s'activera quand le jeu passera au premier plan." : "Chaque profil part de tes réglages actuels et s'active tout seul avec son jeu."}</p>
      ${S.system_prefs.auto_profile_switch === false ? `<div class="modal-note">L'activation automatique est coupée : réactive-la dans Profils pour que les jeux changent de profil.</div>` : ""}
      <div id="game-list" class="dialog-list" data-mode="${mode}"><div class="muted">Recherche des jeux…</div></div>`,
    actions: [{ label: "Fermer", value: null }],
    wide: true,
  });
  const el = document.getElementById("game-list");
  try {
    games = arr((await rpc("installed_games", {}, 60_000)).games);
    drawGames();
  } catch (e) {
    redraw(el, `<div class="muted">${esc(humanError(e && e.message))}</div>`);
  }
}
