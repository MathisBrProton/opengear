//! Scenes saved by the user, undo / redo, and the Windows power plan a profile asks for.

use super::backend::BackendEngine;
use super::state::PRESETS;
use crate::audio_ext::{read_audio_state, set_endpoint_volume};
use opengear_core::cooling::{FanChannelConfig, FanTempSource, fan_rule_key};
use opengear_core::driver::setting_ids;
use opengear_core::profile::{AppConfig, PowerPlanOverride};
use opengear_core::scene::{LiveScene, Scene, SceneLighting};
use opengear_platform::{list_power_plans, set_active_power_plan};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const UNDO_DEPTH: usize = 20;
const MAX_SCENES: usize = 24;
const MAX_SCENE_NAME: usize = 32;
/// Prefix of a saved scene among the preset ids.
const SCENE_ID: &str = "scene:";

/// One undoable (or redoable) change: what to go back to.
#[derive(Debug, Clone)]
pub(crate) struct HistoryEntry {
    pub label: String,
    pub config: AppConfig,
    /// Device and Windows settings to put back, only for changes that touch them.
    pub live: LiveScene,
}

/// Key of a device setting or fan header in [`LiveScene`] (no setting or header contains `::`).
fn live_key(device: &str, item: &str) -> String {
    format!("{device}::{item}")
}

impl BackendEngine {
    // ----- What is in force right now ---------------------------------------------------------

    pub(crate) fn live_scene(&mut self) -> LiveScene {
        let mut live = LiveScene::default();
        for d in &mut self.driver_devices {
            let id = d.info().id;
            for s in d.settings() {
                if s.id == setting_ids::PERFORMANCE_PROFILE || s.id == setting_ids::BACKLIGHT {
                    live.settings.insert(live_key(&id, &s.id), s.value);
                }
            }
            if let Some(info) = d.equalizer().and_then(|e| e.eq_info()) {
                live.equalizers.insert(id, info.gains_db);
            }
        }
        for (id, st) in &self.curve_states {
            if st.is_admin && st.available {
                for ch in &st.channels {
                    live.fan_curves
                        .insert(live_key(id, ch.header.id()), ch.clone());
                }
            }
        }
        if !self.headless {
            self.power_plans = list_power_plans();
            let audio = read_audio_state();
            live.output_volume_pct = audio.available.then_some(audio.output_volume_pct);
        }
        live.power_plan = self.active_power_plan();
        live
    }

    /// Put `target` in force. Returns what could not be applied.
    fn apply_live(&mut self, target: &LiveScene) -> Vec<String> {
        let mut refused = Vec::new();
        for (key, value) in &target.settings {
            if let Some((dev, setting)) = key.rsplit_once("::")
                && let Err(e) = self.set_device_setting(dev, setting, value)
            {
                refused.push(e);
            }
        }
        let (_, failed) = self.apply_fan_curves(&target.fan_curves);
        if failed > 0 {
            refused.push(format!("{failed} ventilateur(s) refusé(s) par le BIOS"));
        }
        for (dev, gains) in &target.equalizers {
            let done = match self.device_mut(dev).and_then(|d| d.equalizer()) {
                Some(eq) => eq.set_eq_gains(gains).map_err(|e| e.to_string()),
                None => Err("casque absent".into()),
            };
            if let Err(e) = done {
                refused.push(format!("Égaliseur inchangé ({e})"));
            }
        }
        if let Some(plan) = &target.power_plan
            && let Err(e) = self.switch_power_plan(plan)
        {
            refused.push(format!("Alimentation inchangée ({e})"));
        }
        if let Some(v) = target.output_volume_pct
            && !self.headless
            && let Err(e) = set_endpoint_volume(false, v)
        {
            refused.push(format!("Volume inchangé ({e})"));
        }
        refused
    }

    /// Write firmware fan curves (keys: [`live_key`] of a device and a header). A channel that
    /// follows another sensor is only updated in memory: the cooling loop drives it.
    /// Returns `(applied, failed)`.
    pub(crate) fn apply_fan_curves(
        &mut self,
        curves: &BTreeMap<String, FanChannelConfig>,
    ) -> (usize, usize) {
        let (mut applied, mut failed) = (0, 0);
        for (key, cfg) in curves {
            let Some((dev, _)) = key.rsplit_once("::") else {
                continue;
            };
            let written = cfg.source != FanTempSource::CpuBios
                || self
                    .curve_cooling_for_mut(dev)
                    .is_some_and(|fc| fc.apply_channel_curve(cfg).is_ok());
            let channel = self.curve_states.get_mut(dev).and_then(|st| {
                let i = st.channels.iter().position(|c| c.header == cfg.header)?;
                Some((&mut st.channels[i], st.trackers.get_mut(i)))
            });
            match channel {
                Some((ch, tracker)) if written => {
                    *ch = cfg.clone();
                    if let Some(tr) = tracker {
                        tr.reset();
                    }
                    applied += 1;
                }
                _ => failed += 1,
            }
        }
        if applied > 0 {
            self.sync_fan_marker();
        }
        (applied, failed)
    }

    // ----- Saved scenes -----------------------------------------------------------------------

    /// Built-in and saved scenes, as offered on the home screen and in the tray menu.
    pub(crate) fn presets_json(&self) -> Value {
        let builtin = PRESETS.iter().map(|(id, label, description)| {
            json!({ "id": id, "label": label, "description": description })
        });
        let saved = self.config.scenes.iter().map(|s| {
            let parts = scene_parts(s);
            let names: Vec<&str> = parts
                .iter()
                .filter_map(|p| PARTS.iter().find(|(id, _)| id == p).map(|(_, l)| *l))
                .collect();
            json!({
                "id": format!("{SCENE_ID}{}", s.name),
                "label": s.name,
                "description": names.join(" · "),
                "custom": true,
                "parts": parts,
            })
        });
        Value::Array(builtin.chain(saved).collect())
    }

    /// Save the current setup under `name`, replacing the scene that already has this name.
    pub(crate) fn save_scene(&mut self, name: &str, parts: &[&str]) -> Result<String, String> {
        let name = clean_scene_name(name)?;
        let has = |p: &str| parts.contains(&p);
        let mut live = self.live_scene();
        live.settings.retain(|k, _| {
            has(if k.ends_with(setting_ids::BACKLIGHT) {
                "lighting"
            } else {
                "fans"
            })
        });
        if !has("fans") {
            live.fan_curves.clear();
        }
        if !has("sound") {
            live.equalizers.clear();
            live.output_volume_pct = None;
        }
        if !has("power") {
            live.power_plan = None;
        }
        let profile = self.config.active_profile_mut();
        let scene = Scene {
            name: name.clone(),
            lighting: has("lighting").then(|| SceneLighting::of(profile)),
            fan_rules: has("fans").then(|| profile.fan_rules.clone()),
            live,
        };
        if scene_parts(&scene).is_empty() {
            return Err("Choisis au moins un élément à enregistrer".into());
        }
        let scenes = &mut self.config.scenes;
        let full = scenes.len() >= MAX_SCENES;
        match scenes
            .iter_mut()
            .find(|s| s.name.to_lowercase() == name.to_lowercase())
        {
            Some(existing) => *existing = scene,
            None if full => {
                return Err(format!("{MAX_SCENES} ambiances au maximum"));
            }
            None => scenes.push(scene),
        }
        self.persist_config();
        self.sync_tray_state();
        Ok(name)
    }

    pub(crate) fn rename_scene(&mut self, old: &str, new: &str) -> Result<(), String> {
        let new = clean_scene_name(new)?;
        if self
            .config
            .scenes
            .iter()
            .any(|s| s.name != old && s.name.to_lowercase() == new.to_lowercase())
        {
            return Err(format!("Une ambiance s'appelle déjà « {new} »"));
        }
        self.scene_named(old)?.name = new;
        self.persist_config();
        self.sync_tray_state();
        Ok(())
    }

    pub(crate) fn delete_scene(&mut self, name: &str) -> Result<(), String> {
        self.scene_named(name)?;
        self.config.scenes.retain(|s| s.name != name);
        self.persist_config();
        self.sync_tray_state();
        Ok(())
    }

    fn scene_named(&mut self, name: &str) -> Result<&mut Scene, String> {
        self.config
            .scenes
            .iter_mut()
            .find(|s| s.name == name)
            .ok_or_else(|| format!("Ambiance inconnue : {name}"))
    }

    /// Apply the saved scene designated by the preset `id`; `None` when it is a built-in one.
    /// Only what differs from the current setup is written to the hardware.
    pub(crate) fn apply_saved_scene(&mut self, id: &str) -> Option<Result<String, String>> {
        let name = id.strip_prefix(SCENE_ID)?;
        let scene = match self.scene_named(name) {
            Ok(s) => s.clone(),
            Err(e) => return Some(Err(e)),
        };
        let profile = self.config.active_profile_mut();
        if let Some(l) = &scene.lighting {
            l.apply_to(profile);
        }
        if let Some(rules) = &scene.fan_rules {
            profile.fan_rules = rules.clone();
        }
        if scene.lighting.is_some() {
            self.reapply_runtime_state();
        }
        if scene.fan_rules.is_some() {
            self.apply_profile_fan_rules();
        }
        let now = self.live_scene();
        let refused = self.apply_live(&scene.live.changed_since(&now));
        self.persist_config();
        Some(Ok(if refused.is_empty() {
            format!("Ambiance appliquée : {name}")
        } else {
            format!("Ambiance appliquée : {name} · {}", refused.join(" · "))
        }))
    }

    // ----- Undo / redo ------------------------------------------------------------------------

    /// Remember how to go back to `before`: a new change makes the redo list obsolete.
    pub(crate) fn record_undo(&mut self, before: HistoryEntry) {
        self.redo_stack.clear();
        self.undo_stack.push(before);
        if self.undo_stack.len() > UNDO_DEPTH {
            self.undo_stack.remove(0);
        }
    }

    /// Go one step back (`redo == false`) or forward. Returns the message for the user.
    pub(crate) fn step_history(&mut self, redo: bool) -> Result<String, String> {
        let from = if redo {
            &mut self.redo_stack
        } else {
            &mut self.undo_stack
        };
        let Some(entry) = from.pop() else {
            let what = if redo { "rétablir" } else { "annuler" };
            return Err(format!("Rien à {what}"));
        };
        let before_live = (!entry.live.is_empty()).then(|| self.live_scene());
        let mut back = HistoryEntry {
            label: entry.label.clone(),
            config: self.config.clone(),
            live: LiveScene::default(),
        };
        self.config.restore_undoable(entry.config);
        if !self
            .config
            .profiles
            .iter()
            .any(|p| p.name == self.manual_profile_name)
        {
            self.manual_profile_name = self.config.active_profile.clone();
        }
        self.apply_restored_config();
        if let Some(before) = before_live {
            for e in self.apply_live(&entry.live) {
                tracing::warn!("Retour en arrière partiel : {e}");
            }
            back.live = before.changed_since(&self.live_scene());
        }
        self.sync_tray_state();
        if redo {
            self.undo_stack.push(back);
            Ok(format!("Rétabli : {}", entry.label))
        } else {
            self.redo_stack.push(back);
            Ok(format!("Annulé : {}", entry.label))
        }
    }

    pub(crate) fn history_json(&self) -> [(&'static str, Value); 4] {
        let label = |s: &[HistoryEntry]| json!(s.last().map(|e| &e.label));
        [
            ("can_undo", json!(!self.undo_stack.is_empty())),
            ("undo_label", label(&self.undo_stack)),
            ("can_redo", json!(!self.redo_stack.is_empty())),
            ("redo_label", label(&self.redo_stack)),
        ]
    }

    // ----- Power plan -------------------------------------------------------------------------

    pub(crate) fn active_power_plan(&self) -> Option<String> {
        self.power_plans
            .iter()
            .find(|p| p.active)
            .map(|p| p.guid.clone())
    }

    pub(crate) fn switch_power_plan(&mut self, guid: &str) -> Result<(), String> {
        if self.headless {
            // Audits and tests must never change the plan of the PC.
            if !self.power_plans.iter().any(|p| p.guid == guid) {
                return Err("plan absent de ce PC".into());
            }
            for p in &mut self.power_plans {
                p.active = p.guid == guid;
            }
            return Ok(());
        }
        set_active_power_plan(guid).map_err(|e| e.to_string())?;
        self.power_plans = list_power_plans();
        Ok(())
    }

    /// Put the plan of the active profile in force, or give back the one it replaced.
    /// A plan chosen by the user in the meantime is never overwritten when going back.
    pub(crate) fn apply_profile_power_plan(&mut self) {
        let wanted = self.config.active_profile_mut().power_plan.clone();
        if wanted.is_none() && self.config.power_plan_override.is_none() {
            return;
        }
        if !self.headless {
            self.power_plans = list_power_plans();
        }
        let current = self.active_power_plan();
        let replaced = self.config.power_plan_override.take();
        let still_ours = replaced
            .as_ref()
            .is_some_and(|o| current == Some(o.set.clone()));
        let done = match (wanted, replaced) {
            (Some(plan), replaced) => {
                let before = match replaced {
                    Some(o) if still_ours => Some(o.before),
                    _ => current.clone(),
                };
                let done = if current.as_ref() == Some(&plan) {
                    Ok(())
                } else {
                    self.switch_power_plan(&plan)
                };
                if done.is_ok() {
                    self.config.power_plan_override =
                        before.map(|before| PowerPlanOverride { before, set: plan });
                }
                done
            }
            (None, Some(o)) if still_ours => self.switch_power_plan(&o.before),
            _ => Ok(()),
        };
        if let Err(e) = done {
            tracing::warn!("Plan d'alimentation du profil non appliqué : {e}");
        }
    }

    /// On exit: give back the plan replaced by the active profile.
    pub(crate) fn restore_power_plan(&mut self) {
        let Some(o) = self.config.power_plan_override.take() else {
            return;
        };
        if !self.headless {
            self.power_plans = list_power_plans();
        }
        if self.active_power_plan() == Some(o.set)
            && let Err(e) = self.switch_power_plan(&o.before)
        {
            tracing::warn!("Plan d'alimentation non rendu à la fermeture : {e}");
        }
        self.persist_config();
    }

    // ----- Fan names --------------------------------------------------------------------------

    /// Name a fan; an empty name goes back to the one given by its controller.
    pub(crate) fn rename_fan(&mut self, device: &str, fan: &str, name: &str) -> Result<(), String> {
        let name: String = name.trim().chars().take(MAX_SCENE_NAME).collect();
        let default = self
            .default_fan_name(device, fan)
            .ok_or_else(|| format!("Ventilateur introuvable : {fan}"))?;
        let key = fan_rule_key(device, fan);
        if name.is_empty() || name == default {
            self.config.fan_names.remove(&key);
        } else {
            self.config.fan_names.insert(key, name);
        }
        self.persist_config();
        Ok(())
    }

    fn default_fan_name(&mut self, device: &str, fan: &str) -> Option<String> {
        if let Some(st) = self.curve_states.get(device)
            && let Some(ch) = st.channels.iter().find(|c| c.header.id() == fan)
        {
            return Some(ch.header.label().to_string());
        }
        let fans = self.device_mut(device)?.cooling()?.fans();
        fans.into_iter().find(|f| f.id == fan).map(|f| f.name)
    }
}

/// What a scene can hold, with the words shown to the user.
const PARTS: &[(&str, &str)] = &[
    ("lighting", "Éclairage"),
    ("fans", "Ventilation"),
    ("sound", "Son"),
    ("power", "Alimentation"),
];

fn scene_parts(s: &Scene) -> Vec<&'static str> {
    let has = [
        s.lighting.is_some(),
        s.fan_rules.is_some(),
        !s.live.equalizers.is_empty() || s.live.output_volume_pct.is_some(),
        s.live.power_plan.is_some(),
    ];
    PARTS
        .iter()
        .zip(has)
        .filter_map(|((id, _), on)| on.then_some(*id))
        .collect()
}

fn clean_scene_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("Donne un nom à l'ambiance".into());
    }
    if name.chars().count() > MAX_SCENE_NAME {
        return Err(format!(
            "Nom trop long ({MAX_SCENE_NAME} caractères au maximum)"
        ));
    }
    if PRESETS
        .iter()
        .any(|(_, label, _)| label.to_lowercase() == name.to_lowercase())
    {
        return Err(format!("« {name} » est déjà une ambiance d'OpenGear"));
    }
    Ok(name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use opengear_core::{EffectKind, KeyboardProfile};
    use opengear_platform::PowerPlan;

    const ECO: &str = "a1841308-3541-4fab-bc81-f71556f20b4a";
    const BALANCED: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";
    const FAST: &str = "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c";

    fn engine(tag: &str) -> BackendEngine {
        let path =
            std::env::temp_dir().join(format!("opengear-scenes-{tag}-{}.toml", std::process::id()));
        let mut eng = BackendEngine::new_headless(path, AppConfig::default(), vec![]);
        eng.power_plans = [ECO, BALANCED, FAST]
            .iter()
            .map(|g| PowerPlan {
                guid: g.to_string(),
                name: g.to_string(),
                active: *g == BALANCED,
            })
            .collect();
        eng.config.profiles.push(KeyboardProfile {
            name: "Jeu".into(),
            power_plan: Some(FAST.into()),
            ..Default::default()
        });
        eng
    }

    fn cmd(eng: &mut BackendEngine, c: &str, p: Value) -> Result<Value, String> {
        eng.handle_cmd(c, &p, None)
    }

    #[test]
    fn a_profile_brings_its_power_plan_and_gives_the_previous_one_back() {
        let mut eng = engine("plan");
        cmd(&mut eng, "switch_profile", json!({ "name": "Jeu" })).unwrap();
        assert_eq!(eng.active_power_plan().as_deref(), Some(FAST));
        cmd(&mut eng, "switch_profile", json!({ "name": "Default" })).unwrap();
        assert_eq!(eng.active_power_plan().as_deref(), Some(BALANCED));

        // The user picks another plan during the game: it stays.
        cmd(&mut eng, "switch_profile", json!({ "name": "Jeu" })).unwrap();
        cmd(&mut eng, "set_power_plan", json!({ "guid": ECO })).unwrap();
        cmd(&mut eng, "switch_profile", json!({ "name": "Default" })).unwrap();
        assert_eq!(eng.active_power_plan().as_deref(), Some(ECO));

        // Quitting during the game gives the plan back too.
        cmd(&mut eng, "switch_profile", json!({ "name": "Jeu" })).unwrap();
        eng.restore_power_plan();
        assert_eq!(eng.active_power_plan().as_deref(), Some(ECO));
        assert!(eng.config.power_plan_override.is_none());
        let _ = std::fs::remove_file(&eng.config_path);
    }

    #[test]
    fn a_crash_during_a_game_does_not_lose_the_previous_plan() {
        let mut eng = engine("crash");
        cmd(&mut eng, "switch_profile", json!({ "name": "Jeu" })).unwrap();
        // Restart from the file, the plan of the game still in force.
        let mut again = engine("crash");
        again.config = AppConfig::load(&eng.config_path).unwrap();
        again.switch_power_plan(FAST).unwrap();
        cmd(&mut again, "switch_profile", json!({ "name": "Default" })).unwrap();
        assert_eq!(again.active_power_plan().as_deref(), Some(BALANCED));
        let _ = std::fs::remove_file(&eng.config_path);
    }

    #[test]
    fn scenes_bring_back_the_setup_and_undo_redo_follow() {
        let mut eng = engine("scene");
        eng.config.active_profile_mut().rgb.kind = EffectKind::Breathing;
        cmd(
            &mut eng,
            "scene_save",
            json!({ "name": "Cinéma", "parts": ["lighting", "power"] }),
        )
        .unwrap();
        eng.config.active_profile_mut().rgb.kind = EffectKind::RainbowWave;
        eng.switch_power_plan(FAST).unwrap();

        let st = cmd(
            &mut eng,
            "apply_preset",
            json!({ "preset": "scene:Cinéma" }),
        )
        .unwrap();
        assert_eq!(st["config"]["profile"]["rgb"]["kind"], "Breathing");
        assert_eq!(st["ui"]["can_undo"], true);
        assert_eq!(eng.active_power_plan().as_deref(), Some(BALANCED));

        let st = cmd(&mut eng, "undo_last", json!({})).unwrap();
        assert_eq!(st["config"]["profile"]["rgb"]["kind"], "RainbowWave");
        assert_eq!(st["ui"]["can_redo"], true);
        assert_eq!(eng.active_power_plan().as_deref(), Some(FAST));

        let st = cmd(&mut eng, "redo_last", json!({})).unwrap();
        assert_eq!(st["config"]["profile"]["rgb"]["kind"], "Breathing");
        assert_eq!(st["ui"]["can_redo"], false);
        assert_eq!(eng.active_power_plan().as_deref(), Some(BALANCED));

        // A new change makes the redo list obsolete.
        cmd(&mut eng, "undo_last", json!({})).unwrap();
        cmd(&mut eng, "clear_per_key", json!({})).unwrap();
        cmd(&mut eng, "scene_delete", json!({ "name": "Cinéma" })).unwrap();
        assert!(cmd(&mut eng, "redo_last", json!({})).is_err());
        let _ = std::fs::remove_file(&eng.config_path);
    }

    #[test]
    fn scene_names_are_checked() {
        let mut eng = engine("names");
        let save = |eng: &mut BackendEngine, n: &str| {
            cmd(
                eng,
                "scene_save",
                json!({ "name": n, "parts": ["lighting"] }),
            )
        };
        assert!(save(&mut eng, "  ").is_err());
        assert!(save(&mut eng, "silencieux").is_err());
        assert!(save(&mut eng, &"x".repeat(40)).is_err());
        assert!(cmd(&mut eng, "scene_save", json!({ "name": "A", "parts": [] })).is_err());
        save(&mut eng, "Soir").unwrap();
        save(&mut eng, "soir").unwrap();
        assert_eq!(eng.config.scenes.len(), 1);
        save(&mut eng, "Matin").unwrap();
        assert!(
            cmd(
                &mut eng,
                "scene_rename",
                json!({ "name": "Matin", "new_name": "SOIR" })
            )
            .is_err()
        );
        let _ = std::fs::remove_file(&eng.config_path);
    }

    #[test]
    fn a_game_session_is_never_saved_as_the_chosen_profile() {
        let mut eng = engine("auto");
        eng.follow_foreground_app(Some("cs2.exe"));
        assert_eq!(eng.config.active_profile, "Default");
        eng.config.profiles[1].linked_apps = vec!["cs2.exe".into()];
        assert!(eng.follow_foreground_app(Some("CS2.exe")));
        assert_eq!(eng.config.active_profile, "Jeu");
        assert_eq!(eng.active_power_plan().as_deref(), Some(FAST));
        let on_disk = AppConfig::load(&eng.config_path).unwrap();
        assert_eq!(on_disk.active_profile, "Default");
        assert!(eng.follow_foreground_app(Some("explorer.exe")));
        assert_eq!(eng.config.active_profile, "Default");
        assert_eq!(eng.active_power_plan().as_deref(), Some(BALANCED));
        let _ = std::fs::remove_file(&eng.config_path);
    }
}
