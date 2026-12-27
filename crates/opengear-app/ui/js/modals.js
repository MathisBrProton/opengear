import { ICONS, esc, num } from "./utils.js";
import { translateDom } from "./i18n.js";

export const modalStack = [];
const FOCUSABLE = 'button:not([disabled]), [href], input:not([disabled]):not([type="hidden"]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

export function trapFocus(container, e) {
  if (!container) return;
  const f = [...container.querySelectorAll(FOCUSABLE)].filter((x) => x.getClientRects().length);
  if (!f.length) return;
  const first = f[0];
  const last = f[f.length - 1];
  if (!container.contains(document.activeElement)) {
    e.preventDefault();
    first.focus();
  } else if (e.shiftKey && document.activeElement === first) {
    e.preventDefault();
    last.focus();
  } else if (!e.shiftKey && document.activeElement === last) {
    e.preventDefault();
    first.focus();
  }
}

export function openModal({ title, html, actions, dismiss = null, wide = false, danger = false }) {
  return new Promise((resolve) => {
    const root = document.getElementById("modal-root");
    const prevFocus = document.activeElement;
    const back = document.createElement("div");
    back.className = "modal-backdrop";
    const id = "mdl-" + Math.random().toString(36).slice(2, 8);
    back.innerHTML = `
      <div class="modal ${wide ? "modal-wide" : ""} ${danger ? "modal-danger" : ""}" role="dialog" aria-modal="true" aria-labelledby="${id}-t" aria-describedby="${id}-b">
        <div class="modal-head">
          ${danger ? `<span class="modal-icon">${ICONS.warn}</span>` : ""}
          <h2 class="modal-title" id="${id}-t">${esc(title)}</h2>
        </div>
        <div class="modal-body" id="${id}-b">${html}</div>
        <div class="modal-actions">
          ${actions.map((a, i) => `<button type="button" class="btn ${a.cls || "btn-secondary"}" data-mi="${i}">${esc(a.label)}</button>`).join("")}
        </div>
      </div>`;
    let closed = false;
    const done = (v) => {
      if (closed) return;
      closed = true;
      document.removeEventListener("keydown", onKey, true);
      back.remove();
      const i = modalStack.indexOf(back);
      if (i >= 0) modalStack.splice(i, 1);
      if (prevFocus && prevFocus.isConnected && typeof prevFocus.focus === "function") prevFocus.focus();
      resolve(v);
    };
    const onKey = (e) => {
      if (modalStack[modalStack.length - 1] !== back) return;
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        done(dismiss);
      } else if (e.key === "Tab") {
        trapFocus(back.querySelector(".modal"), e);
      }
    };
    back.querySelectorAll("[data-mi]").forEach((b) => {
      const v = actions[Number(b.dataset.mi)].value;
      // A function reads the form of the dialog before it closes.
      b.onclick = () => done(typeof v === "function" ? v(back) : v);
    });
    back.addEventListener("mousedown", (e) => {
      if (e.target === back) done(dismiss);
    });
    document.addEventListener("keydown", onKey, true);
    translateDom(back);
    root.appendChild(back);
    modalStack.push(back);
    const afIdx = actions.findIndex((a) => a.autofocus);
    const af = back.querySelector(`[data-mi="${afIdx >= 0 ? afIdx : 0}"]`);
    setTimeout(() => af && af.focus(), 0);
  });
}

/**
 * Confirmation for rare, consequential actions. Windows order: the action first, the safe
 * "Annuler" last; "Annuler" keeps the focus so Enter never confirms by accident.
 * Only `danger` risks (data overwritten for good) get the warning icon and red button.
 */
export function confirmDialog(r) {
  return openModal({
    title: r.title,
    danger: !!r.danger,
    html: `
      <p class="modal-text">${esc(r.body)}</p>
      ${r.details && r.details.length ? `<ul class="modal-list">${r.details.map((d) => `<li>${esc(d)}</li>`).join("")}</ul>` : ""}
      ${r.note ? `<p class="modal-note">${esc(r.note)}</p>` : ""}`,
    actions: [
      { label: r.confirm || "Confirmer", cls: r.danger ? "btn-danger" : "btn-primary", value: true },
      { label: "Annuler", value: false, autofocus: true },
    ],
    dismiss: false,
  });
}

export function riskOf(cmd, p = {}) {
  switch (cmd) {
    case "set_experimental_driver":
      if (!p.enabled) return null;
      return {
        title: "Activer un pilote expérimental ?",
        body: "Ce pilote n'a jamais été testé sur du vrai matériel : un appareil peut mal réagir ou ignorer les commandes.",
        details: [
          "Les pilotes de refroidissement pilotent ventilateurs et pompe (planchers de sécurité toujours appliqués, retour au firmware à la fermeture).",
          "Les appareils concernés sont recherchés immédiatement après l'activation.",
          "Tu peux le désactiver à tout moment ici.",
        ],
        confirm: "Activer",
      };
    case "device_set":
      if (p.setting !== "voice.apo.target_mic") return null;
      return {
        title: "Redémarrer le service audio Windows ?",
        body: p.value === "none"
          ? "Le traitement vocal OpenGear va être retiré du micro et ses réglages Windows d'origine restaurés."
          : "Le traitement vocal OpenGear va être attaché à ce micro (droits administrateur requis).",
        details: ["Tout le son de Windows est coupé quelques secondes (appels et vidéos en cours compris)."],
        confirm: "Redémarrer le service audio",
        note: "Les réglages audio Windows d'origine du micro sont sauvegardés et restaurés au détachement.",
      };
    case "delete_profile":
      return {
        title: `Supprimer le profil « ${p.name} » ?`,
        body: "Son éclairage, ses touches, ses macros et ses règles de ventilation seront supprimés. Tu pourras annuler tant qu'OpenGear reste ouvert.",
        confirm: "Supprimer",
        danger: true,
      };
    case "device_onboard_flash_profile":
      return {
        title: "Écrire ce profil dans l'appareil ?",
        body: "Il remplace le profil enregistré à cet emplacement. OpenGear en fait d'abord une copie, puis vérifie l'écriture.",
        details: ["Ne débranche pas l'appareil pendant l'écriture.", "La copie se restaure depuis Système › Sauvegardes."],
        confirm: "Écrire dans l'appareil",
        danger: true,
      };
    case "device_onboard_flash_macro":
      return {
        title: "Écrire la macro dans l'appareil ?",
        body: `La macro sera écrite dans la mémoire flash de l'appareil et assignée au bouton M${num(p.button_index) + 1} du profil embarqué sélectionné. Le bouton perdra son action actuelle.`,
        details: ["Ne débranche pas l'appareil pendant l'écriture.", "Une copie est conservée dans Système › Sauvegardes."],
        confirm: "Écrire la macro",
        danger: true,
      };
    case "device_restore_backup":
      return {
        title: "Restaurer cette sauvegarde ?",
        body: "Le contenu de la sauvegarde va remplacer les données correspondantes dans la mémoire flash de l'appareil. Les réglages actuellement stockés à cet emplacement seront perdus.",
        details: p._label ? [p._label] : [],
        confirm: "Restaurer",
        danger: true,
      };
    case "lighting_set_device":
      if (p.override && p.override.mode === "hardware" && p.override.request && p.override.request.save) {
        return {
          title: "Enregistrer cet effet dans la mémoire de l'appareil ?",
          body: "Il sera enregistré dans l'appareil et restera actif sans OpenGear.",
          details: [
            `Effet : ${p.override.request.effect || "?"}`,
            "Ne débranche pas l'appareil pendant l'écriture.",
          ],
          confirm: "Enregistrer dans l'appareil",
        };
      }
      return null;
    case "device_fan_set":
      if (p.device !== "superio:mainboard" || p.target === "auto") return null;
      return {
        title: "Forcer la vitesse de ce ventilateur ?",
        body: `Il tournera à ${num(p.target)} % : le BIOS ne le régule plus jusqu'à ce que tu repasses en automatique ou que tu redémarres.`,
        details: ["Une vitesse trop basse peut faire chauffer le composant refroidi (processeur, pompe…)."],
        confirm: "Forcer la vitesse",
      };
    case "device_fan_calibrate":
      if (p.cancel) return null;
      return {
        title: "Calibrer ce ventilateur ?",
        body: "Pendant une dizaine de secondes, il passe de 100 % à son plancher de sécurité pour mesurer ses vraies vitesses, puis revient en automatique.",
        details: [],
        confirm: "Lancer la calibration",
      };
    case "device_curve_set":
      if (!p.apply) return null;
      return {
        title: "Appliquer ce réglage à la carte mère ?",
        body: "Ce réglage est enregistré dans le BIOS et reste actif sans OpenGear.",
        details: ["Vérifie que la pompe et les ventilateurs gardent une vitesse suffisante en charge."],
        confirm: "Appliquer",
      };
    case "device_pump_preset":
      return {
        title: "Changer le réglage de la pompe ?",
        body: "Ce préréglage remplace la courbe actuelle de la pompe du watercooling. Si OpenGear tourne en administrateur, il est aussi écrit dans la carte mère.",
        details: ["Un plancher de sécurité anti-cavitation est toujours conservé."],
        confirm: "Changer le réglage",
      };
    case "pawnio_install":
      return {
        title: "Installer le pilote PawnIO ?",
        body: "OpenGear va télécharger puis lancer l'installateur officiel signé de PawnIO, un pilote système qui donne un accès bas niveau au matériel (capteurs, ventilateurs, RAM). Windows demandera une autorisation administrateur.",
        confirm: "Installer le pilote",
        note: "Un pilote système s'installe au niveau de Windows : n'accepte que si tu fais confiance à cette source.",
      };
    case "relaunch_admin":
      return {
        title: "Relancer OpenGear en administrateur ?",
        body: "OpenGear se ferme puis redémarre avec les droits administrateur ; Windows te demandera l'autorisation.",
        confirm: "Relancer",
        note: "Les droits administrateur donnent à OpenGear un accès complet au matériel.",
      };
    case "profile_import_json": {
      let name = "";
      try {
        name = JSON.parse(p.json || "{}").name || "";
      } catch (_) {
        /* reported by backend */
      }
      return {
        title: "Importer ce profil ?",
        body: `Le profil${name ? ` « ${name} »` : ""} sera importé puis activé. S'il existe déjà un profil portant ce nom, il sera remplacé.`,
        confirm: "Importer",
        danger: true,
      };
    }
    default:
      return null;
  }
}
