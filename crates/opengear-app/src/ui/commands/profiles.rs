//! Profiles, scenes and undo.

use super::CmdResult;
use super::system::is_valid_power_guid;
use crate::ui::backend::BackendEngine;
use opengear_core::cooling::{FanPolicyMode, FanTempSource};
use opengear_core::driver::{Value as DriverValue, setting_ids};
use opengear_core::{EffectKind, KeyboardProfile, Rgb};
use serde_json::{Value, json};

const MAX_PROFILE_IMPORT_BYTES: usize = 2 * 1024 * 1024;

const POWER_PLAN_BALANCED: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";

const POWER_PLAN_HIGH_PERF: &str = "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c";

const POWER_PLAN_ULTIMATE: &str = "e9a42b02-d5df-448d-aa00-03f14749eb61";

/// Program names of a request, as compared with the foreground program.
fn parse_apps(p: &Value) -> Vec<String> {
    p["apps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(|s| s.trim().to_ascii_lowercase()))
        .filter(|s| !s.is_empty())
        .collect()
}

pub(crate) fn normalize_profile_name(raw: &str) -> std::result::Result<String, String> {
    let name = raw.trim().to_string();
    if name.is_empty() {
        return Err("Nom de profil vide".into());
    }
    Ok(name)
}

pub(crate) fn check_import_size(raw: &str) -> std::result::Result<(), String> {
    if raw.len() > MAX_PROFILE_IMPORT_BYTES {
        return Err("Fichier profil trop volumineux (limite 2 Mo)".into());
    }
    Ok(())
}

impl BackendEngine {
    pub(super) fn profiles_cmd(
        &mut self,
        cmd: &str,
        p: &Value,
    ) -> std::result::Result<Option<Value>, String> {
        let answer: CmdResult = match cmd {
            "apply_preset" => {
                let preset = p["preset"].as_str().ok_or("Préréglage manquant")?;
                let msg = match self.apply_saved_scene(preset) {
                    Some(res) => res?,
                    None => format!(
                        "Ambiance appliquée — {}",
                        self.apply_preset(preset)?.join(" · ")
                    ),
                };
                let mut st = self.full_state_json();
                st["last_action_msg"] = json!(msg);
                Ok(st)
            }
            "scene_save" => {
                let parts: Vec<&str> = p["parts"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
                    .unwrap_or_default();
                let name = self.save_scene(p["name"].as_str().unwrap_or(""), &parts)?;
                let mut st = self.full_state_json();
                st["last_action_msg"] = json!(format!("Ambiance enregistrée : {name}"));
                Ok(st)
            }
            "scene_rename" => {
                let old = p["name"].as_str().ok_or("Ambiance manquante")?;
                self.rename_scene(old, p["new_name"].as_str().unwrap_or(""))?;
                Ok(self.full_state_json())
            }
            "scene_delete" => {
                self.delete_scene(p["name"].as_str().ok_or("Ambiance manquante")?)?;
                Ok(self.full_state_json())
            }
            "undo_last" | "redo_last" => {
                let msg = self.step_history(cmd == "redo_last")?;
                let mut st = self.full_state_json();
                st["last_action_msg"] = json!(msg);
                Ok(st)
            }
            "switch_profile" => {
                let name = p["name"].as_str().ok_or("Nom de profil manquant")?;
                self.profile_named(name)?;
                self.activate_profile(name);
                Ok(self.full_state_json())
            }
            // A copy of `from` (the active profile by default), activated straight away unless
            // `activate` is false. `apps`: the programs that will bring it up.
            "create_profile" => {
                let name = self.free_profile_name(p["name"].as_str().unwrap_or(""), None)?;
                let mut cloned = match p["from"].as_str() {
                    Some(from) => self.profile_named(from)?.clone(),
                    None => self.config.active_profile_mut().clone(),
                };
                cloned.name = name.clone();
                // A program activates one profile: the original keeps its links.
                cloned.linked_apps.clear();
                self.config.profiles.push(cloned);
                self.link_apps(&name, parse_apps(p));
                if p["activate"].as_bool().unwrap_or(true) {
                    self.activate_profile(&name);
                } else {
                    self.persist_config();
                    self.sync_tray_state();
                }
                Ok(self.full_state_json())
            }
            "rename_profile" => {
                let old = p["name"].as_str().ok_or("Nom de profil manquant")?;
                let new =
                    self.free_profile_name(p["new_name"].as_str().unwrap_or(""), Some(old))?;
                self.profile_named(old)?.name = new.clone();
                for current in [
                    &mut self.config.active_profile,
                    &mut self.manual_profile_name,
                ] {
                    if current == old {
                        *current = new.clone();
                    }
                }
                self.persist_config();
                self.sync_tray_state();
                Ok(self.full_state_json())
            }
            // Windows power plan while the profile is active (`guid` null = left alone).
            "profile_set_power_plan" => {
                let plan = p["guid"].as_str().filter(|g| !g.is_empty());
                if let Some(g) = plan
                    && !is_valid_power_guid(g)
                {
                    return Err(format!("GUID de plan d'alimentation invalide : {g}"));
                }
                let name = match p["profile"].as_str() {
                    Some(n) => n.to_string(),
                    None => self.config.active_profile_mut().name.clone(),
                };
                self.profile_named(&name)?.power_plan = plan.map(str::to_string);
                if name == self.config.active_profile {
                    self.apply_profile_power_plan();
                }
                self.persist_config();
                Ok(self.full_state_json())
            }
            "delete_profile" => {
                let name = p["name"].as_str().ok_or("Nom de profil manquant")?;
                self.profile_named(name)?;
                if self.config.profiles.len() < 2 {
                    return Err("Impossible de supprimer le seul profil".into());
                }
                self.config.profiles.retain(|pr| pr.name != name);
                let fallback = self.config.profiles[0].name.clone();
                if self.manual_profile_name == name {
                    self.manual_profile_name = fallback.clone();
                }
                if self.config.active_profile == name {
                    self.activate_profile(&fallback);
                } else {
                    self.persist_config();
                }
                self.sync_tray_state();
                Ok(self.full_state_json())
            }
            "profile_set_linked_apps" => {
                let target = match p["profile"].as_str() {
                    Some(name) => self.profile_named(name)?.name.clone(),
                    None => self.config.active_profile_mut().name.clone(),
                };
                self.link_apps(&target, parse_apps(p));
                self.persist_config();
                Ok(self.full_state_json())
            }
            "profile_export_json" => {
                let prof = match p["name"].as_str() {
                    Some(name) => self.profile_named(name)?.clone(),
                    None => self.config.active_profile_mut().clone(),
                };
                let pretty = serde_json::to_string_pretty(&prof).map_err(|e| e.to_string())?;
                Ok(json!({ "name": prof.name, "json": pretty }))
            }
            "profile_import_json" => {
                let raw = p["json"].as_str().ok_or("JSON profil manquant")?;
                check_import_size(raw)?;
                let mut prof: KeyboardProfile =
                    serde_json::from_str(raw).map_err(|e| format!("JSON invalide : {e}"))?;
                let name = normalize_profile_name(&prof.name)?;
                prof.name = name.clone();
                if let Some(existing) = self.config.profiles.iter_mut().find(|pr| pr.name == name) {
                    *existing = prof;
                } else {
                    self.config.profiles.push(prof);
                }
                self.activate_profile(&name);
                Ok(self.full_state_json())
            }
            _ => return Ok(None),
        };
        answer.map(Some)
    }

    /// Make `name` the profile chosen by the user and put everything it holds in force.
    fn activate_profile(&mut self, name: &str) {
        self.config.active_profile = name.to_string();
        self.manual_profile_name = name.to_string();
        self.auto_switched = false;
        self.apply_restored_config();
        self.sync_tray_state();
    }

    /// The programs that bring up `profile`. The first profile linked to a program wins: a
    /// program belongs to one profile, the others lose it.
    fn link_apps(&mut self, profile: &str, apps: Vec<String>) {
        for pr in &mut self.config.profiles {
            if pr.name != profile {
                pr.linked_apps
                    .retain(|a| !apps.iter().any(|b| b.eq_ignore_ascii_case(a)));
            }
        }
        if let Ok(pr) = self.profile_named(profile) {
            pr.linked_apps = apps;
        }
    }

    fn profile_named(&mut self, name: &str) -> std::result::Result<&mut KeyboardProfile, String> {
        self.config
            .profiles
            .iter_mut()
            .find(|pr| pr.name == name)
            .ok_or_else(|| format!("Profil inconnu : {name}"))
    }

    /// Cleaned-up profile name, refused when another profile than `renaming` already uses it.
    fn free_profile_name(
        &self,
        raw: &str,
        renaming: Option<&str>,
    ) -> std::result::Result<String, String> {
        let name = normalize_profile_name(raw)?;
        let taken = self.config.profiles.iter().any(|pr| {
            Some(pr.name.as_str()) != renaming && pr.name.to_lowercase() == name.to_lowercase()
        });
        if taken {
            return Err(format!("Un profil s'appelle déjà « {name} »"));
        }
        Ok(name)
    }

    fn apply_preset(&mut self, preset: &str) -> std::result::Result<Vec<String>, String> {
        let (kind, primary, brightness, fan_policy, plans): (
            EffectKind,
            Rgb,
            f32,
            Option<FanPolicyMode>,
            &[&str],
        ) = match preset {
            "silent" => (
                EffectKind::Breathing,
                Rgb::new(40, 90, 255),
                0.35,
                Some(FanPolicyMode::Silent),
                &[POWER_PLAN_BALANCED],
            ),
            "gaming" => (
                EffectKind::RainbowWave,
                Rgb::CYAN,
                1.0,
                Some(FanPolicyMode::Turbo),
                &[POWER_PLAN_HIGH_PERF, POWER_PLAN_ULTIMATE],
            ),
            "office" => (
                EffectKind::Static,
                Rgb::new(235, 240, 255),
                0.6,
                Some(FanPolicyMode::Standard),
                &[POWER_PLAN_BALANCED],
            ),
            "lights_off" => (EffectKind::Off, Rgb::BLACK, 0.0, None, &[]),
            _ => return Err(format!("Préréglage inconnu : {preset}")),
        };
        let mut summary = Vec::new();

        {
            let p = self.config.active_profile_mut();
            p.enable_rgb = true;
            p.rgb.kind = kind;
            p.rgb.primary = primary;
            p.rgb.brightness = brightness;
            for cfg in p.device_lighting.values_mut() {
                cfg.enabled = true;
                cfg.mode = None;
                cfg.zones.clear();
            }
        }
        self.invalidate_rgb_frames();
        summary.push(format!("Éclairage : {}", kind.label()));

        // Devices with a performance profile (laptop BIOS modes…) follow the preset.
        let profile_devices: Vec<(String, String, String)> = self
            .driver_devices
            .iter()
            .filter_map(|d| {
                let setting = d
                    .settings()
                    .into_iter()
                    .find(|s| s.id == setting_ids::PERFORMANCE_PROFILE)?;
                Some((d.info().id, d.info().model, setting.label))
            })
            .collect();
        if let Some(policy) = fan_policy {
            if !profile_devices.is_empty() {
                let target = match preset {
                    "silent" => setting_ids::PROFILE_QUIET,
                    "gaming" => setting_ids::PROFILE_PERFORMANCE,
                    _ => setting_ids::PROFILE_BALANCED,
                };
                for (id, model, label) in profile_devices {
                    match self.set_device_setting(
                        &id,
                        setting_ids::PERFORMANCE_PROFILE,
                        &DriverValue::Text(target.into()),
                    ) {
                        Ok(_) => summary.push(format!("{label} ({model}) : {target}")),
                        Err(e) => summary.push(format!("{label} ({model}) inchangé ({e})")),
                    }
                }
            } else {
                let mut curves = self.live_scene().fan_curves;
                curves.retain(|_, ch| ch.source == FanTempSource::CpuBios);
                curves.values_mut().for_each(|ch| ch.policy = policy);
                if curves.is_empty() {
                    summary.push(
                        "Ventilateurs inchangés (droits administrateur + contrôleur WMI requis)"
                            .into(),
                    );
                } else {
                    let (applied, failed) = self.apply_fan_curves(&curves);
                    summary.push(format!(
                        "Ventilateurs : profil {} sur {applied} canal(aux){}",
                        policy.label(),
                        if failed > 0 {
                            format!(", {failed} refusé(s) par le BIOS")
                        } else {
                            String::new()
                        }
                    ));
                }
            }
        }

        if !plans.is_empty() {
            let target = plans.iter().find_map(|g| {
                self.power_plans
                    .iter()
                    .find(|p| p.guid.eq_ignore_ascii_case(g))
                    .map(|p| (p.guid.clone(), p.name.clone()))
            });
            match target {
                Some((guid, name)) => match self.switch_power_plan(&guid) {
                    Ok(_) => summary.push(format!("Alimentation : {name}")),
                    Err(e) => summary.push(format!("Alimentation inchangée ({e})")),
                },
                None => summary.push("Alimentation inchangée (plan absent de ce PC)".into()),
            }
        }
        if preset == "lights_off" {
            let lit: Vec<String> = self
                .driver_devices
                .iter()
                .filter(|d| {
                    d.settings().iter().any(|s| {
                        s.id == setting_ids::BACKLIGHT && s.value == DriverValue::Bool(true)
                    })
                })
                .map(|d| d.info().id)
                .collect();
            for id in lit {
                let _ =
                    self.set_device_setting(&id, setting_ids::BACKLIGHT, &DriverValue::Bool(false));
            }
        }
        self.persist_config();
        Ok(summary)
    }
}
