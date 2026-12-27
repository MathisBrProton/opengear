import { arr, esc, num } from "../utils.js";
import { S } from "../state.js";
import { pageHeader, seg, settingInline, settingRow, sw } from "../components.js";

export function viewProfiles() {
  const prof = S.config.profile;
  const sp = S.system_prefs;
  const active = S.config.active_profile;
  const hw = [];
  arr(S.device_list).forEach((d) => {
    const id = d.info.id;
    const ctl = settingInline(id, "corsair.hw_profile", { label: d.info.model });
    if (ctl) hw.push(ctl);
    const ob = d.onboard && d.onboard.info;
    const profiles = arr(d.onboard && d.onboard.profiles);
    if (ob && profiles.length) {
      hw.push(settingRow(esc(d.info.model), seg(profiles.map((p, idx) => [num(p.slot, idx + 1), `Profil ${num(p.slot, idx + 1)}`]), ob.active_profile, "ob-activate-seg", { id })));
    }
  });
  return `
    ${pageHeader("Profils", {
      sub: "Éclairage, touches et réglages de jeu",
      actions: `
        <button type="button" class="btn btn-ghost btn-sm" data-act="import-profile">Importer…</button>
        <button type="button" class="btn btn-ghost btn-sm" data-act="export-profile">Exporter</button>
        <button type="button" class="btn btn-secondary btn-sm" data-act="save-config">Enregistrer</button>`,
    })}
    <div class="page-body split">
      <section class="card panel" aria-label="Mes profils">
        <div class="panel-head"><h2 class="card-title">Mes profils</h2><span class="muted small">${S.config.profiles.length}</span></div>
        <div class="panel-scroll list" data-scroll="profiles">
          ${S.config.profiles.map((n) => `
            <div class="list-row ${n === active ? "active" : ""}">
              <strong class="grow ellipsis">${esc(n)}</strong>
              ${n === active ? `<span class="muted small">Actif</span>` : `<button type="button" class="btn btn-sm btn-ghost" data-act="switch-profile" data-name="${esc(n)}">Activer</button>`}
            </div>`).join("")}
        </div>
        <div class="panel-foot">
          <input id="new-profile" class="og-input grow" placeholder="Nouveau profil" aria-label="Nom du nouveau profil" title="Il part des réglages du profil actif." maxlength="60" />
          <button type="button" class="btn btn-secondary btn-sm" data-act="create-profile">Créer</button>
        </div>
      </section>
      <div class="stack gap-4 panel-scroll" data-scroll="profiles-detail">
        <section class="card">
          <div class="panel-head">
            <div><h2 class="card-title">Selon le jeu lancé</h2><div class="card-desc">Active « ${esc(prof.name || active || "")} » quand un de ces programmes passe au premier plan.</div></div>
            ${sw(sp.auto_profile_switch !== false, "Activé", "sys-pref", { key: "auto_profile_switch" })}
          </div>
          <label class="field-label mb-6" for="linked-apps">Programmes liés, séparés par des virgules</label>
          <input id="linked-apps" class="og-input" value="${esc(arr(prof.linked_apps).join(", "))}" placeholder="valorant.exe, r5apex.exe" data-change="linked-apps-change" />
          ${arr(sp.visible_apps).length ? `
            <div class="row mt-12">
              <span class="muted small">Ajouter un programme ouvert</span>
              ${arr(sp.visible_apps).slice(0, 10).map((a) => `<button type="button" class="btn btn-sm btn-secondary" data-act="link-app" data-app="${esc(a)}" ${a === sp.foreground_app ? 'title="Au premier plan maintenant"' : ""}>${esc(a)}</button>`).join("")}
            </div>` : ""}
        </section>
        <section class="card">
          <div class="panel-head"><div><h2 class="card-title">Profils internes des appareils</h2><div class="card-desc">Gardés dans l'appareil, ils marchent même sans OpenGear.</div></div></div>
          ${hw.join("") || `<div class="muted">Aucun appareil connecté ne propose de profils internes.</div>`}
        </section>
      </div>
    </div>`;
}
