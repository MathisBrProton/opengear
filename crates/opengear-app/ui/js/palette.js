import { ICONS, arr, esc, num } from "./utils.js";
import { S, devicesList, isExpert, local, ui } from "./state.js";
import { modalStack } from "./modals.js";
import { t } from "./i18n.js";

// Every page, with the words people use for what it contains.
const PAGES = [
  ["home", "", "Accueil", "mon setup ambiance tableau de bord"],
  ["devices", "", "Appareils", "clavier souris casque périphériques batterie"],
  ["lighting", "global", "Effet global", "éclairage rgb couleur led lumière arc-en-ciel"],
  ["lighting", "devices", "Éclairage par appareil", "zone led rgb couleur"],
  ["lighting", "canvas", "Disposition du bureau", "éclairage placement position"],
  ["performance", "cooling", "Ventilation", "ventilateur pompe courbe bruit refroidissement watercooling"],
  ["performance", "monitor", "Suivi en direct", "température capteur graphique cpu gpu charge"],
  ["performance", "power", "Alimentation", "énergie batterie plan windows"],
  ["voice", "", "Studio voix", "micro microphone bruit compresseur égaliseur"],
  ["input", "keys", "Touches du clavier", "remap macro raccourci assigner"],
  ["input", "mouse", "Boutons de la souris", "remap macro assigner"],
  ["input", "esports", "Mode compétition", "socd snap tap flashtap anti-rebond double clic"],
  ["profiles", "", "Profils", "jeu application importer exporter"],
  ["system", "prefs", "Préférences", "réglages options"],
  ["system", "diag", "Diagnostic", "problème erreur firmware auto-test usb"],
  ["system", "backups", "Sauvegardes", "mémoire flash restaurer"],
  ["system", "about", "À propos", "version raccourcis clavier"],
];

// Settings that live on a fixed page: choosing one opens the page and points at the line.
const SETTINGS = [
  ["system", "prefs", "Démarrer avec Windows", "autostart lancement"],
  ["system", "prefs", "Démarrer réduit dans la zone de notification", "tray"],
  ["system", "prefs", "Rester actif après la fermeture de la fenêtre", "arrière-plan tray quitter"],
  ["system", "prefs", "Éteindre quand Windows est verrouillé", "led éclairage veille"],
  ["system", "prefs", "Éteindre après inactivité", "led éclairage veille"],
  ["system", "prefs", "Prévenir quand une batterie est faible", "notification alerte"],
  ["system", "prefs", "Laisser SignalRGB, Artemis… piloter l'éclairage", "openrgb serveur", true],
  ["system", "prefs", "Pilotes expérimentaux", "razer steelseries hyperx openrgb"],
  ["input", "esports", "Contre-déplacement instantané", "socd snap tap"],
  ["input", "esports", "Anti-rebond", "double clic chatter"],
  ["input", "esports", "Test de clic", "double clic"],
  ["lighting", "global", "Effets superposés", "calque onde frappe"],
  ["voice", "", "Suppression du bruit", "micro ventilateur clavier"],
  ["voice", "", "Silence entre les phrases", "micro gate"],
  ["voice", "", "Compression", "micro volume"],
  ["voice", "", "Gain du micro", "volume"],
  ["voice", "", "Niveau du micro", "volume vumètre décibels"],
];

const fold = (s) => String(s).toLowerCase().normalize("NFD").replace(/[\u0300-\u036f]/g, "").replace(/[’']/g, " ");

/** Everything that can be reached or done right now. `rank` orders equal matches. */
function entries() {
  const out = [];
  const add = (rank, icon, group, label, act, data = {}, opts = {}) => out.push({ rank, icon, group, label, act, data, words: "", ...opts });
  const u = ui();
  const ex = isExpert();

  if (u.can_undo) add(0, "undo", "Action", `Annuler : ${u.undo_label || ""}`, "undo", {}, { start: true });
  if (u.can_redo) add(0, "redo", "Action", `Rétablir : ${u.redo_label || ""}`, "redo", {}, { start: true });
  arr(S.presets).forEach((p) => add(1, "spark", "Ambiance", p.label, "apply-preset", { preset: p.id }, { words: `ambiance scène ${p.description}`, start: true, raw: p.custom }));
  add(2, "spark", "Action", "Enregistrer l'ambiance actuelle", "scene-save", {}, { words: "scène sauvegarder" });
  if (arr(S.presets).some((p) => p.custom)) add(3, "spark", "Action", "Gérer mes ambiances", "scene-manage", {}, { words: "scène renommer supprimer" });
  add(3, "layers", "Action", "Créer un profil depuis un jeu", "games", { mode: "create" }, { words: "steam epic installé" });
  S.config.profiles.filter((n) => n !== S.config.active_profile)
    .forEach((n) => add(1, "layers", "Profil", n, "switch-profile", { name: n }, { words: "activer profil", start: true, raw: true }));
  PAGES.filter(([, sub]) => ex || sub !== "backups")
    .forEach(([tab, sub, label, words]) => add(0, "page", "Page", label, "nav", { tab, sub }, { words, start: !sub || sub === "global" }));

  devicesList().forEach((d) => {
    add(0, d.icon, "Appareil", d.name, "open-device", { key: d.key }, { words: `${d.type} ${d.vendor}`, raw: true });
    d.quick.forEach((q) => add(2, d.icon, d.name, q.label, q.act, q.data));
  });
  arr(S.device_list).forEach((d) => {
    const id = d.info.id;
    if (id === "platform:voice-apo") return;
    arr(d.settings).filter((s) => ex || s.level === "simple").forEach((s) => {
      const lit = d.lighting && s.section === "lighting";
      if (lit) add(3, "slider", d.info.model, s.label, "nav", { tab: "lighting", sub: "devices", device: id }, { words: s.help || "", flash: s.label, view: { lightingTarget: "settings" } });
      else add(3, "slider", d.info.model, s.label, "open-device", { key: `dev:${id}`, pane: "settings" }, { words: s.help || "", flash: s.label });
    });
  });
  SETTINGS.filter((s) => ex || !s[4]).forEach(([tab, sub, label, words]) => add(2, "slider", "Réglage", label, "nav", { tab, sub }, { words, flash: label }));

  arr(S.effects).forEach((e) => add(4, "bulb", "Effet lumineux", e.label, "rgb-kind", { kind: e.id }, { words: "effet éclairage rgb" }));
  add(2, "bulb", "Action", "Éteindre tout l'éclairage", "rgb-enable", { on: "0" }, { words: "led rgb lumière couper" });
  add(2, "bulb", "Action", "Allumer tout l'éclairage", "rgb-enable", { on: "1" }, { words: "led rgb lumière" });
  arr(S.power_plans).filter((p) => !p.active).forEach((p) => add(4, "spark", "Mode d'alimentation", p.name, "power-plan", { guid: p.guid }, { words: "énergie windows plan", raw: true }));
  add(2, "refresh", "Action", "Détecter les appareils", "rescan", {}, { words: "rechercher actualiser scanner" });
  const au = (S.telemetry && S.telemetry.audio) || {};
  if (au.available) add(2, "headset", "Action", au.output_muted ? "Rétablir le son" : "Couper le son", "wa-mute", { mic: "0" }, { words: "volume muet" });
  if (au.mic_available) add(2, "headset", "Action", au.mic_muted ? "Rétablir le micro" : "Couper le micro", "wa-mute", { mic: "1" }, { words: "muet" });
  add(3, "slider", "Action", u.mode === "expert" ? "Passer en mode Simple" : "Passer en mode Expert", "set-mode", { mode: u.mode === "expert" ? "simple" : "expert" }, { words: "affichage avancé" });
  add(3, "slider", "Action", u.language === "en" ? "Passer en français" : "Switch to English", "set-lang-seg", { val: u.language === "en" ? "fr" : "en" }, { words: "langue language" });
  add(4, "headset", "Action", "Calibrer mon micro", "voice-calibrate", {}, { words: "voix" });
  add(4, "layers", "Action", "Exporter le profil actif", "export-profile");
  add(4, "layers", "Action", "Importer un profil", "import-profile");
  add(4, "info", "Action", "Copier le rapport de diagnostic", "diag-report", {}, { words: "problème aide bug" });
  add(4, "info", "Action", "Revoir la présentation de démarrage", "wizard-open", {}, { words: "assistant" });
  if (S.system_prefs && !S.system_prefs.is_admin) add(4, "lock", "Action", "Relancer en administrateur", "relaunch-admin");

  out.forEach((e) => {
    // Names given by the user, Windows or the maker stay as they are.
    e.text = e.raw ? e.label : t(e.label);
    e.sub = t(e.group);
    e.key = fold(e.text);
    e.hay = fold(`${e.text} ${e.label} ${e.group} ${e.sub} ${e.words}`);
  });
  return out;
}

export function searchEntries(all, query) {
  const q = fold(query).trim();
  if (!q) return all.filter((e) => e.start);
  const tokens = q.split(/\s+/);
  const score = (e) => {
    if (!tokens.every((k) => e.hay.includes(k))) return -1;
    if (e.key.startsWith(q)) return 0;
    if (tokens.every((k) => new RegExp(`(^|[^a-z0-9])${k.replace(/[^a-z0-9]/g, "\\$&")}`).test(e.key))) return 10;
    return tokens.every((k) => e.key.includes(k)) ? 20 : 30;
  };
  return all.map((e) => [score(e), e]).filter(([s]) => s >= 0).sort((a, b) => a[0] + a[1].rank - b[0] - b[1].rank).slice(0, 40).map(([, e]) => e);
}

let open = null;

/** Search box over the whole app (Ctrl+K). `run(entry)` carries out the chosen entry. */
export function openPalette(run) {
  if (open) { open.close(); return; }
  if (!S || modalStack.length) return;
  const all = entries();
  const prevFocus = document.activeElement;
  const back = document.createElement("div");
  back.className = "modal-backdrop palette-backdrop";
  back.innerHTML = `
    <div class="palette" role="dialog" aria-modal="true" aria-label="${esc(t("Rechercher dans OpenGear"))}">
      <label class="palette-field">${ICONS.search}
        <input type="text" id="palette-input" role="combobox" aria-expanded="true" aria-controls="palette-list" aria-autocomplete="list" autocomplete="off" spellcheck="false" placeholder="${esc(t("Un réglage, un appareil, un profil, une action…"))}" />
      </label>
      <div class="palette-list" id="palette-list" role="listbox"></div>
      <div class="palette-foot"><span><kbd>↑</kbd><kbd>↓</kbd>${esc(t("choisir"))}</span><span><kbd>${esc(t("Entrée"))}</kbd>${esc(t("ouvrir"))}</span><span><kbd>${esc(t("Échap"))}</kbd>${esc(t("fermer"))}</span></div>
    </div>`;
  const input = back.querySelector("input");
  const list = back.querySelector(".palette-list");
  let shown = [];
  let cur = 0;

  const mark = () => {
    list.querySelectorAll(".palette-item").forEach((el, i) => {
      el.classList.toggle("active", i === cur);
      el.setAttribute("aria-selected", String(i === cur));
      if (i === cur) el.scrollIntoView({ block: "nearest" });
    });
    input.setAttribute("aria-activedescendant", shown.length ? `pal-${cur}` : "");
  };
  const draw = () => {
    shown = searchEntries(all, input.value);
    cur = 0;
    list.innerHTML = shown.map((e, i) => `
      <div class="palette-item" role="option" id="pal-${i}" data-i="${i}">
        <span class="palette-icon">${ICONS[e.icon] || ICONS.chip}</span>
        <span class="grow ellipsis">${esc(e.text)}</span>
        <span class="palette-group ellipsis">${esc(e.sub)}</span>
      </div>`).join("") || `<div class="palette-empty">${esc(t("Aucun résultat. Essaie un mot plus court."))}</div>`;
    list.scrollTop = 0;
    mark();
  };
  const close = () => {
    document.removeEventListener("keydown", onKey, true);
    modalStack.splice(modalStack.indexOf(back), 1);
    back.remove();
    open = null;
    if (prevFocus && prevFocus.isConnected && prevFocus.focus) prevFocus.focus({ preventScroll: true });
  };
  const choose = (i) => {
    const e = shown[i];
    if (!e) return;
    close();
    Object.assign(local, e.view || {});
    local.flash = e.flash ? t(e.flash) : null;
    run(e);
  };
  const onKey = (ev) => {
    if (modalStack[modalStack.length - 1] !== back) return;
    const page = num(Math.floor(list.clientHeight / 40), 8);
    const step = { ArrowDown: 1, ArrowUp: -1, PageDown: page, PageUp: -page }[ev.key];
    if (step && shown.length) {
      const next = cur + step;
      cur = Math.abs(step) === 1 ? (next + shown.length) % shown.length : Math.max(0, Math.min(shown.length - 1, next));
      mark();
    } else if (ev.key === "Enter") choose(cur);
    else if (ev.key === "Escape" || (ev.ctrlKey && ev.code === "KeyK")) close();
    else if (ev.key !== "Tab") return;
    ev.preventDefault();
    ev.stopPropagation();
  };
  document.addEventListener("keydown", onKey, true);
  input.addEventListener("input", draw);
  back.addEventListener("mousedown", (ev) => { if (ev.target === back) close(); });
  list.addEventListener("click", (ev) => { const el = ev.target.closest("[data-i]"); if (el) choose(Number(el.dataset.i)); });
  list.addEventListener("mousemove", (ev) => {
    const el = ev.target.closest("[data-i]");
    if (el && Number(el.dataset.i) !== cur) { cur = Number(el.dataset.i); mark(); }
  });
  document.getElementById("modal-root").appendChild(back);
  modalStack.push(back);
  open = { close };
  draw();
  input.focus();
}
