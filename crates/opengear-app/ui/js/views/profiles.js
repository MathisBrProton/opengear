import { arr, esc, num, plural } from "../utils.js";
import { S, local } from "../state.js";
import { pageHeader, seg, settingInline, settingRow, sw, tagField } from "../components.js";
import { t } from "../i18n.js";

const powerPlanName = (p) => (S.power_plans.find((x) => x.guid === p.power_plan) || {}).name || "";

/** What a profile contains, in one line. */
function contents(p) {
  return [
    p.effect,
    num(p.keys) ? plural(num(p.keys), "touche modifiée", "touches modifiées") : "",
    num(p.mouse_buttons) ? plural(num(p.mouse_buttons), "bouton modifié", "boutons modifiés") : "",
    num(p.fan_rules) ? plural(num(p.fan_rules), "règle de ventilation", "règles de ventilation") : "",
    p.socd ? "Contre-déplacement" : "",
    powerPlanName(p),
  ].filter(Boolean).map(t);
}

function linkedApps(p) {
  const sp = S.system_prefs;
  const apps = arr(p.linked_apps);
  const elsewhere = Object.fromEntries(S.config.profiles_info.filter((x) => x !== p).flatMap((x) => arr(x.linked_apps).map((a) => [a.toLowerCase(), x.name])));
  const running = arr(sp.visible_apps).filter((a) => !apps.includes(a.toLowerCase())).slice(0, 8);
  return `
    <section class="card">
      <div class="panel-head">
        <div><h2 class="card-title">Activation automatique</h2><div class="card-desc">Ce profil s'active quand un de ces programmes passe au premier plan.</div></div>
        ${sw(sp.auto_profile_switch !== false, "Activée", "sys-pref", { key: "auto_profile_switch" })}
      </div>
      ${tagField({ id: "linked-app", tags: apps, remove: "unlink-app", label: "Ajouter un programme", placeholder: apps.length ? "Ajouter un programme…" : "Nom du programme, par exemple valorant.exe" })}
      <div class="row mt-12">
        <button type="button" class="chip chip-sm" data-act="games" data-mode="link">Lier un jeu installé…</button>
        ${running.length ? `
          <span class="muted small">Ouverts en ce moment</span>
          ${running.map((a) => {
            const owner = elsewhere[a.toLowerCase()];
            return `<button type="button" class="chip chip-sm" data-act="link-app" data-app="${esc(a)}" ${owner ? `title="Déjà lié au profil ${esc(owner)} : il passera à celui-ci"` : ""}>+ ${esc(a)}</button>`;
          }).join("")}` : ""}
      </div>
    </section>
    ${S.power_plans.length ? `
    <section class="card card-row">
      ${settingRow("Mode d'alimentation Windows", `
        <select id="profile-power" class="og-select auto" data-change="profile-power" data-profile="${esc(p.name)}">
          <option value="">Ne pas changer</option>
          ${S.power_plans.map((x) => `<option value="${esc(x.guid)}" ${x.guid === p.power_plan ? "selected" : ""}>${esc(x.name)}</option>`).join("")}
        </select>`, { help: "Appliqué tant que ce profil est actif. L'ancien mode revient ensuite.", forId: "profile-power" })}
    </section>` : ""}`;
}

export function viewProfiles() {
  const active = S.config.active_profile;
  const infos = S.config.profiles_info;
  if (!infos.some((p) => p.name === local.selectedProfile)) local.selectedProfile = active;
  const p = infos.find((x) => x.name === local.selectedProfile) || { name: active, linked_apps: [] };
  const isActive = p.name === active;
  const auto = isActive && S.system_prefs.auto_switched;
  const hw = [];
  arr(S.device_list).forEach((d) => {
    const id = d.info.id;
    const own = arr(d.settings).find((s) => /(^|\.)hw_profile$/.test(s.id));
    if (own) hw.push(settingInline(id, own.id, { label: d.info.model }));
    const ob = d.onboard && d.onboard.info;
    const profiles = arr(d.onboard && d.onboard.profiles);
    if (ob && profiles.length) {
      hw.push(settingRow(esc(d.info.model), seg(profiles.map((x, idx) => [num(x.slot, idx + 1), `Profil ${num(x.slot, idx + 1)}`]), ob.active_profile, "ob-activate-seg", { id })));
    }
  });
  return `
    ${pageHeader("Profils", {
      sub: "Éclairage, touches et ventilation, enregistrés automatiquement",
      actions: `<button type="button" class="btn btn-ghost btn-sm" data-act="import-profile">Importer…</button>`,
    })}
    <div class="page-body split">
      <nav class="master" aria-label="Mes profils" data-scroll="profiles">
        ${infos.map((x) => `
          <button type="button" class="m-item ${x === p ? "active" : ""}" data-act="pane-tab" data-store="selectedProfile" data-id="${esc(x.name)}" ${x === p ? 'aria-current="true"' : ""}>
            <span class="m-text"><span class="m-name">${esc(x.name)}</span><span class="m-sub">${esc(contents(x).slice(0, 2).join(" · "))}</span></span>
            ${x.name === active ? `<span class="pill emerald"><span class="dot"></span>Actif</span>` : ""}
          </button>`).join("")}
        <div class="master-foot">
          <div class="row-nowrap">
            <input id="new-profile" class="og-input grow" placeholder="Nouveau profil" aria-label="Nom du nouveau profil" title="Il part des réglages du profil actif." maxlength="60" />
            <button type="button" class="btn btn-secondary" data-act="create-profile">Créer</button>
          </div>
          <button type="button" class="btn btn-ghost btn-sm mt-8 w-full" data-act="games" data-mode="create">Depuis un jeu installé…</button>
        </div>
      </nav>
      <div class="profile-detail stack gap-4" data-scroll="profiles-detail">
        <div class="panel-head">
          <div class="grow">
            <input id="profile-name" class="title-input" value="${esc(p.name)}" maxlength="60" aria-label="Nom du profil" title="Clique pour renommer" data-change="rename-profile" data-name="${esc(p.name)}" spellcheck="false" />
            <div class="card-desc">${esc(contents(p).join(" · "))}${auto ? ` · <span>${esc(t("activé par le programme au premier plan"))}</span>` : ""}</div>
          </div>
          <div class="row">
            <button type="button" class="btn btn-sm btn-ghost" data-act="duplicate-profile" data-name="${esc(p.name)}">Dupliquer</button>
            <button type="button" class="btn btn-sm btn-ghost" data-act="export-profile" data-name="${esc(p.name)}">Exporter</button>
            <button type="button" class="btn btn-sm btn-ghost" data-act="delete-profile" data-name="${esc(p.name)}" ${infos.length < 2 ? 'disabled title="Il faut garder au moins un profil"' : ""}>Supprimer</button>
            ${isActive ? "" : `<button type="button" class="btn btn-sm btn-primary" data-act="switch-profile" data-name="${esc(p.name)}">Activer</button>`}
          </div>
        </div>
        ${linkedApps(p)}
        <section class="card">
          <div class="panel-head"><div><h2 class="card-title">Profils internes des appareils</h2><div class="card-desc">Gardés dans l'appareil, communs à tous tes profils : ils marchent même sans OpenGear.</div></div></div>
          ${hw.join("") || `<div class="muted">Aucun appareil connecté ne propose de profils internes.</div>`}
        </section>
      </div>
    </div>`;
}
