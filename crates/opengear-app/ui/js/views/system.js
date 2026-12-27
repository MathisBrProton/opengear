import { ICONS, STATUS_LABEL, TAG_LABEL, arr, esc, fmtDate, fmtSize, num, plural } from "../utils.js";
import { S, isExpert, local, ui } from "../state.js";
import { emptyState, masterItem, pageHeader, seg, settingRow, subtabs, switchRow } from "../components.js";
import { infoTable } from "./devices.js";

export function viewSystem() {
  const ex = isExpert();
  const checks = arr(local.diag.data && local.diag.data.checks);
  const errs = checks.filter((c) => c.status === "error").length;
  const items = [{ id: "prefs", label: "Préférences" }, { id: "diag", label: "Diagnostic", badge: errs ? String(errs) : "" }];
  if (ex) items.push({ id: "backups", label: "Sauvegardes" });
  items.push({ id: "about", label: "À propos" });
  if (local.sub.system === "backups" && !ex) local.sub.system = "prefs";
  const cur = local.sub.system;
  let body;
  if (cur === "diag") body = sysDiag();
  else if (cur === "backups") body = sysBackups();
  else if (cur === "about") body = sysAbout();
  else body = sysPrefs();
  return `${pageHeader("Système", { tabs: subtabs("system", items, cur) })}${body}`;
}

function sysPrefs() {
  const sp = S.system_prefs;
  const ex = isExpert();
  const pref = (key, on, label, help) => switchRow(on, label, "sys-pref", { key }, { help });
  const drivers = arr(S.experimental_drivers);
  return `
    <div class="page-body" data-scroll="prefs">
      <div class="set-columns cards">
        <section class="card">
          <h2 class="card-title">Interface</h2>
          ${settingRow("Mode d'affichage", seg([["simple", "Simple"], ["expert", "Expert"]], ui().mode, "set-mode-seg"), { help: "Simple masque les réglages avancés ou risqués." })}
          ${settingRow("Langue", seg([["fr", "Français"], ["en", "English"]], ui().language, "set-lang-seg"))}
          ${settingRow("Présentation de démarrage", `<button type="button" class="btn btn-sm btn-secondary" data-act="wizard-open">Revoir</button>`)}
        </section>
        <section class="card">
          <h2 class="card-title">Démarrage</h2>
          ${pref("autostart", !!sp.autostart, "Démarrer avec Windows")}
          ${pref("start_minimized", !!sp.start_minimized, "Démarrer réduit dans la zone de notification")}
          ${pref("minimize_to_tray", sp.minimize_to_tray !== false, "Rester actif après la fermeture de la fenêtre")}
          ${settingRow("Raccourcis Bureau et menu Démarrer", `<button type="button" class="btn btn-sm btn-secondary" data-act="shortcuts">Créer</button>`)}
        </section>
        <section class="card">
          <h2 class="card-title">Quand tu t'absentes</h2>
          ${pref("lights_off_on_lock", sp.lights_off_on_lock !== false, "Éteindre quand Windows est verrouillé", "La lumière revient exactement comme avant.")}
          ${settingRow("Éteindre après inactivité", `
            <select id="idle-off" class="og-select auto" data-change="sys-pref-num" data-key="idle_lights_off_min">
              ${[[0, "Jamais"], [5, "5 minutes"], [10, "10 minutes"], [15, "15 minutes"], [30, "30 minutes"], [60, "1 heure"]]
                .map(([v, l]) => `<option value="${v}" ${num(sp.idle_lights_off_min) === v ? "selected" : ""}>${l}</option>`).join("")}
            </select>`, { forId: "idle-off", help: sp.lights_blackout ? "Éclairage coupé en ce moment." : "" })}
          ${pref("battery_alerts", sp.battery_alerts !== false, "Prévenir quand une batterie est faible", "À 15 %, puis à 5 %.")}
        </section>
        ${ex ? `
          <section class="card">
            <h2 class="card-title">Autres logiciels</h2>
            ${pref("openrgb_server", !!sp.openrgb_server, "Laisser SignalRGB, Artemis… piloter l'éclairage", "Serveur OpenRGB local (127.0.0.1:6742), cet ordinateur uniquement.")}
            ${sp.openrgb_server ? `<div class="set-help">${plural(num(sp.openrgb_clients), "client connecté", "clients connectés")}</div>` : ""}
            ${sp.openrgb_server_error ? `<div class="set-help txt-rog">${esc(sp.openrgb_server_error)}</div>` : ""}
          </section>` : ""}
        ${drivers.length ? `
          <section class="card">
            <h2 class="card-title">Pilotes expérimentaux</h2>
            <div class="card-desc">Jamais essayés sur un vrai appareil. Éclairage seulement, rien n'est écrit dans l'appareil. Active-les si tu as ce matériel.</div>
            ${drivers.map((d) => switchRow(!!d.enabled, esc(d.label), "exp-driver", { name: d.name })).join("")}
          </section>` : ""}
      </div>
    </div>`;
}

const STATUS_ICON = { ok: ICONS.check, error: ICONS.x, warn: ICONS.warn };

/** One topic at a time: health first, raw hardware dumps last (Expert). */
function sysDiag() {
  const ex = isExpert();
  const checks = arr(local.diag.data && local.diag.data.checks);
  const order = { error: 0, warn: 1, ok: 2 };
  const sorted = [...checks].sort((a, b) => (order[a.status] ?? 3) - (order[b.status] ?? 3));
  local.diagSorted = sorted;
  const issues = checks.filter((c) => c.status !== "ok").length;
  const st = S.selftest;
  const views = [
    ["health", "État d'OpenGear", !checks.length ? "" : issues ? `${issues} à vérifier` : "Tout va bien"],
    S.firmware_inventory.length ? ["firmware", "Firmwares", plural(S.firmware_inventory.length, "appareil", "appareils")] : null,
    ex ? ["selftest", "Auto-test matériel", st ? `${num(st.passed)} réussis · ${num(st.failed)} échecs` : "Pas encore lancé"] : null,
    ex ? ["bus", "Bus USB / HID", plural(S.devices.length, "interface", "interfaces")] : null,
  ].filter(Boolean);
  const cur = (views.find(([id]) => id === local.diagView) || views[0])[0];
  const panel = { health: () => diagHealth(sorted), firmware: diagFirmware, selftest: () => diagSelftest(st), bus: diagBus }[cur];
  return `
    <div class="page-body split">
      <nav class="master" aria-label="Diagnostic">
        ${views.map(([id, name, sub]) => masterItem({ act: "pane-tab", data: { store: "diagView", id }, active: id === cur, name, sub: esc(sub) })).join("")}
        <div class="master-foot">
          <button type="button" class="btn btn-sm btn-secondary" data-act="diag-report" title="Version, appareils, état et fin du journal — ton dossier utilisateur est masqué">Copier le rapport</button>
          <button type="button" class="btn btn-sm btn-ghost" data-act="diag-export">Exporter (.txt)</button>
        </div>
      </nav>
      <section class="card panel">${panel()}</section>
    </div>`;
}

const diagPanel = (title, desc, actions, body) => `
  <div class="panel-head">
    <div><h2 class="card-title">${title}</h2>${desc ? `<div class="card-desc">${desc}</div>` : ""}</div>
    <div class="row">${actions}</div>
  </div>
  <div class="panel-scroll" data-scroll="diag-${title}">${body}</div>`;

function diagHealth(sorted) {
  let body;
  if (local.diag.loading && !sorted.length) body = `<div class="loading-inline"><div class="spinner sm"></div>Analyse en cours…</div>`;
  else if (local.diag.error) body = `<div class="alert warn"><span class="alert-icon">${ICONS.warn}</span><div><div class="alert-title">Diagnostic indisponible</div><div class="muted">${esc(local.diag.error)}</div></div></div>`;
  else if (!sorted.length) body = `<div class="muted">Aucun résultat pour l'instant.</div>`;
  else {
    body = `<div class="diag-list">${sorted.map((c, idx) => `
      <div class="diag-item ${esc(c.status)}">
        <span class="diag-dot ${esc(c.status)}" title="${esc(STATUS_LABEL[c.status] || c.status)}">${STATUS_ICON[c.status] || ICONS.warn}</span>
        <div class="grow"><div class="diag-label">${esc(c.label)} <span class="sr-only">(${esc(STATUS_LABEL[c.status] || c.status)})</span></div><div class="diag-detail">${esc(c.detail)}</div></div>
        ${c.action && c.action.cmd ? `<button type="button" class="btn btn-sm btn-secondary" data-act="diag-action" data-idx="${idx}">${esc(c.action.label || "Corriger")}</button>` : ""}
      </div>`).join("")}</div>`;
  }
  return diagPanel("État d'OpenGear", "", `<button type="button" class="btn btn-sm btn-ghost" data-act="diag-refresh" ${local.diag.loading ? "disabled" : ""}>${ICONS.refresh}Relancer</button>`, body);
}

const table = (heads, rows) => `<table class="meta-table"><thead><tr>${heads.map((h) => `<th>${h}</th>`).join("")}</tr></thead><tbody>${rows.join("")}</tbody></table>`;

function diagFirmware() {
  return diagPanel("Versions des firmwares", "Lecture seule : OpenGear ne met jamais à jour un firmware.", "", table(
    ["Appareil", "Marque", "Version", "État"],
    S.firmware_inventory.map((f) => `<tr><td>${esc(f.device)}</td><td>${esc(f.vendor)}</td><td class="mono">${esc(f.version)}</td><td>${esc(f.status)}</td></tr>`),
  ));
}

function diagSelftest(st) {
  return diagPanel(
    "Auto-test matériel complet",
    "Interroge chaque contrôleur et écrit un rapport détaillé (%TEMP%\\opengear_selftest.txt). En administrateur, inclut aussi ventilateurs et RAM.",
    `<button type="button" class="btn btn-sm btn-primary" data-act="selftest">Lancer l'auto-test</button>`,
    st ? `${table(["Résultat", "Composant", "Détail"], arr(st.checks).map((c) => `<tr><td><span class="pill ${c.status === "PASS" ? "emerald" : c.status === "FAIL" ? "rog" : "amber"}"><span class="dot"></span>${esc(c.status)}</span></td><td class="fw-600">${esc(c.name)}</td><td class="mono selectable">${esc(c.detail)}</td></tr>`))}<div class="muted small mt-8 mono selectable">Rapport : ${esc(st.report_path)}</div>` : `<div class="muted">Aucun résultat pour l'instant.</div>`,
  );
}

function diagBus() {
  const byVendor = [...S.devices].sort((a, b) => (a.vendor || "Autre").localeCompare(b.vendor || "Autre"));
  return diagPanel(
    "Bus USB / HID",
    `${plural(S.devices.length, "interface détectée", "interfaces détectées")}.`,
    `<button type="button" class="btn btn-sm btn-secondary" data-act="scan-hid" data-all="0">Périphériques de jeu</button><button type="button" class="btn btn-sm btn-secondary" data-act="scan-hid" data-all="1">Tout le bus HID</button>`,
    table(["Marque", "Produit", "VID:PID", "IF", "UsagePage", "Usage", "Statut"], byVendor.map((x) => `<tr><td>${esc(x.vendor || "Autre")}</td><td>${esc(x.product)}</td><td class="mono">${esc(x.vid_pid)}</td><td class="mono">${esc(x.interface)}</td><td class="mono">${esc(x.usage_page)}</td><td class="mono">${esc(x.usage)}</td><td class="${x.driver_supported ? "" : "muted"}">${esc(x.status)}</td></tr>`)),
  );
}

function sysBackups() {
  const obDevs = arr(S.device_list).filter((d) => d.onboard);
  if (local.backups.deviceId && !obDevs.some((d) => d.info.id === local.backups.deviceId)) {
    local.backups.deviceId = obDevs[0] ? obDevs[0].info.id : "";
  } else if (!local.backups.deviceId && obDevs.length) {
    local.backups.deviceId = obDevs[0].info.id;
  }
  const all = arr(local.backups.data && local.backups.data.backups).slice().sort((a, b) => num(b.created_ms) - num(a.created_ms));
  const list = local.backups.deviceId ? all.filter((b) => !b.device_id || b.device_id === local.backups.deviceId) : all;

  let body;
  if (local.backups.loading && !local.backups.data) body = `<div class="loading-inline"><div class="spinner sm"></div>Lecture des sauvegardes…</div>`;
  else if (local.backups.error) body = `<div class="alert warn"><span class="alert-icon">${ICONS.warn}</span><div><div class="alert-title">Sauvegardes indisponibles</div><div class="muted">${esc(local.backups.error)}</div></div></div>`;
  else if (!list.length) body = emptyState("Aucune sauvegarde flash", "Une sauvegarde est créée automatiquement avant chaque écriture dans la mémoire interne d'un appareil.");
  else body = `
    <div class="table-scroll"><table class="meta-table">
      <thead><tr><th>Date</th><th>Appareil</th><th>Type</th><th>Emplacement</th><th>Taille</th><th><span class="sr-only">Action</span></th></tr></thead>
      <tbody>${list.map((b) => {
        const targetId = b.device_id || local.backups.deviceId;
        const canRestore = obDevs.some((d) => d.info.id === targetId);
        return `
          <tr>
            <td>${esc(fmtDate(b.created_ms))}</td>
            <td>${esc(b.device_model || "—")}</td>
            <td>${esc(TAG_LABEL[b.tag] || b.tag || "—")}</td>
            <td class="mono">${esc(b.sector_hex)}</td>
            <td>${esc(fmtSize(b.size))}</td>
            <td class="txt-r"><button type="button" class="btn btn-sm btn-secondary" data-act="ob-backup-restore" data-id="${esc(targetId)}" data-file="${esc(b.file)}" data-label="${esc(`${b.device_model || ""} · ${TAG_LABEL[b.tag] || b.tag || "Sauvegarde"} · ${b.sector_hex} · ${fmtDate(b.created_ms)}`)}" ${canRestore ? "" : "disabled"}>Restaurer</button></td>
          </tr>`;
      }).join("")}</tbody>
    </table></div>`;

  return `
    <div class="page-body">
      <section class="card panel">
        <div class="panel-head">
          <div><h2 class="card-title">Sauvegardes de la mémoire flash</h2><div class="card-desc">Copies faites automatiquement avant chaque écriture dans la mémoire d'un appareil.</div></div>
          <div class="row">
            ${obDevs.length > 1 ? `<select id="bk-dev" class="og-select auto" data-change="bk-dev" aria-label="Appareil">${obDevs.map((d) => `<option value="${esc(d.info.id)}" ${d.info.id === local.backups.deviceId ? "selected" : ""}>${esc(d.info.model)}</option>`).join("")}</select>` : ""}
            <button type="button" class="btn btn-sm btn-ghost" data-act="backups-refresh">${ICONS.refresh}Actualiser</button>
          </div>
        </div>
        ${!obDevs.length ? `<div class="alert info"><span class="alert-icon">${ICONS.info}</span><div><div class="alert-title">Aucun appareil à mémoire embarquée détecté</div><div class="muted">Branche un appareil compatible pour pouvoir restaurer une sauvegarde flash.</div></div></div>` : ""}
        <div class="panel-scroll" data-scroll="backups">${body}</div>
      </section>
    </div>`;
}

function sysAbout() {
  const si = S.static_info;
  const la = S.local_assets;
  const sp = S.system_prefs || {};
  const tel = S.telemetry || {};
  return `
    <div class="page-body grid-2" data-scroll="about">
      <section class="card">
        <h2 class="card-title">OpenGear</h2>
        <p class="card-desc mb-12">Contrôleur matériel unifié, léger et local : remplace iCUE, G HUB et Armoury Crate pour l'éclairage, les souris, claviers, casques et la ventilation.</p>
        ${infoTable([
          ["Version", S.app_version || "0.5.0"],
          ["Données personnelles", "Aucune télémétrie, rien n'est envoyé sur Internet"],
          ["Images officielles locales", [la.lghub_depot_found ? "G HUB" : "", la.icue_devices_found ? "iCUE" : ""].filter(Boolean).join(" + ") || "Non (images vectorielles intégrées)"],
          ["Droits Windows", sp.is_admin ? "Administrateur (tous capteurs et carte mère actifs)" : "Standard (ventilation carte mère verrouillée)"],
          ["Pilote matériel PawnIO", sp.pawnio_ready ? "Prêt" : sp.is_admin ? "Non installé" : "Requiert administrateur / installation"],
        ])}
      </section>
      <section class="card">
        <h2 class="card-title mb-12">Ce PC</h2>
        ${infoTable([
          ["Carte mère", si.motherboard],
          ["BIOS", si.bios_version],
          ["Processeur", si.cpu_name],
          ["Carte graphique", si.gpu_name],
          tel.ram_total_gb ? ["Mémoire vive", `${Math.round(num(tel.ram_total_gb))} Go`] : null,
          S.keyboard && S.keyboard.os_layout ? ["Disposition clavier active", `${S.keyboard.os_layout.top_row || "?"} (${String(S.keyboard.standard || "").toUpperCase()})`] : null,
          ["Appareils détectés", plural(arr(S.device_list).length, "appareil", "appareils")],
        ])}
      </section>
      <section class="card">
        <h2 class="card-title mb-12">Raccourcis clavier</h2>
        ${[["Rechercher un réglage ou une action", "Ctrl K"], ["Aller à un écran, dans l'ordre du menu", "Ctrl 1 … 8"], ["Annuler la dernière modification", "Ctrl Z"], ["Rétablir la dernière annulation", "Ctrl Y"]]
          .map(([label, keys]) => settingRow(label, keys.split(" ").map((k) => (k === "…" ? "<span>…</span>" : `<kbd>${k}</kbd>`)).join(""))).join("")}
      </section>
    </div>`;
}
