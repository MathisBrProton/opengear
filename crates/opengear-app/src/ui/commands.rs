//! Commands sent by the page, one file per domain. Each `*_cmd` answers `None` to a
//! command that is not its own.

mod audio;
mod cooling;
mod devices;
mod diagnostics;
mod input;
mod lighting;
mod profiles;
mod system;

use super::backend::BackendEngine;
use super::backend::lighting::release_device_lighting;
use super::scenes::HistoryEntry;
use super::{BackendMsg, UserEvent};
use serde_json::{Value, json};
use std::sync::mpsc;
use tao::event_loop::EventLoopProxy;

/// What the page receives: a JSON answer, or a message for the user.
type CmdResult = std::result::Result<Value, String>;

fn undo_label_for(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        "set_rgb_config" => "Réglage de l'éclairage",
        "set_per_key_color" => "Couleur de touche",
        "clear_per_key" => "Effacement des couleurs par touche",
        "lighting_sync_all" => "Synchronisation de l'éclairage",
        "lighting_set_device" => "Éclairage par appareil",
        "lighting_resize_zone" => "Nombre de LED",
        "lighting_set_placement" => "Placement sur le bureau",
        "set_rgb_layers" => "Calques RGB",
        "switch_profile" => "Changement de profil",
        "create_profile" => "Création de profil",
        "rename_profile" => "Nom du profil",
        "delete_profile" => "Suppression de profil",
        "set_keyboard_layout" => "Format du clavier",
        "input_set_winlock" => "Verrou de la touche Windows",
        "input_set_binding" => "Assignation de touche",
        "input_remove_binding" => "Suppression d'assignation",
        "input_set_layer_binding" => "Assignation sur couche",
        "input_remove_layer_binding" => "Suppression sur couche",
        "input_set_mouse_binding" => "Assignation de bouton souris",
        "input_remove_mouse_binding" => "Suppression d'assignation souris",
        "input_set_mouse_layer_binding" => "Assignation souris sur couche",
        "input_remove_mouse_layer_binding" => "Suppression souris sur couche",
        "input_set_esports" => "Réglages e-sport",
        "profile_set_linked_apps" => "Applications liées au profil",
        "profile_import_json" => "Import de profil",
        "apply_preset" => "Ambiance",
        "scene_save" => "Enregistrement d'une ambiance",
        "scene_rename" => "Nom d'une ambiance",
        "scene_delete" => "Suppression d'une ambiance",
        "profile_set_power_plan" => "Alimentation du profil",
        "device_fan_rename" => "Nom d'un ventilateur",
        "device_fan_rule_set" => "Règle de ventilation",
        _ => return None,
    })
}

impl BackendEngine {
    /// Look for installed games on a worker thread (hundreds of folders to read).
    pub(crate) fn spawn_game_scan(&self, id: u64, tx: mpsc::Sender<BackendMsg>) {
        let worker_tx = tx.clone();
        let spawned = std::thread::Builder::new()
            .name("opengear-game-scan".into())
            .spawn(move || {
                let games = opengear_platform::games::installed_games();
                let _ = worker_tx.send(BackendMsg::WorkerReply {
                    id,
                    result: Ok(json!({ "games": games })),
                });
            });
        if let Err(e) = spawned {
            let _ = tx.send(BackendMsg::WorkerReply {
                id,
                result: Err(format!("Recherche des jeux impossible : {e}")),
            });
        }
    }

    pub(crate) fn tray_toggle_socd(&mut self) {
        let new_val = {
            let prof = self.config.active_profile_mut();
            prof.socd.enabled = !prof.socd.enabled;
            prof.socd.enabled
        };
        if new_val && !self.input_engine.is_running() {
            let _ = self.input_engine.start();
        }
        self.sync_input_rules();
        self.persist_config();
    }

    pub(crate) fn tray_toggle_sync(&mut self) {
        let on = {
            let prof = self.config.active_profile_mut();
            let next = !prof.enable_rgb;
            prof.enable_rgb = next;
            for cfg in prof.device_lighting.values_mut() {
                cfg.enabled = next;
                if next {
                    cfg.mode = None;
                    cfg.zones.clear();
                }
            }
            next
        };
        tracing::info!(enabled = on, "Bascule synchronisation RGB via tray");
        if !on {
            self.stop_players();
            let lighting_cfgs = self.config.active_profile_mut().device_lighting.clone();
            for dev in &mut self.driver_devices {
                let id = dev.info().id;
                if let Some(lighting) = dev.lighting() {
                    release_device_lighting(lighting, lighting_cfgs.get(&id));
                }
            }
            self.live.active_devices.clear();
        }
        self.invalidate_rgb_frames();
        self.persist_config();
    }

    pub(crate) fn tray_switch_profile(&mut self, name: &str) {
        let _ = self.handle_cmd("switch_profile", &json!({ "name": name }), None);
    }

    pub(crate) fn tray_apply_preset(&mut self, preset: &str) {
        let _ = self.handle_cmd("apply_preset", &json!({ "preset": preset }), None);
    }

    pub(crate) fn handle_cmd(
        &mut self,
        cmd: &str,
        p: &Value,
        proxy: Option<&EventLoopProxy<UserEvent>>,
    ) -> std::result::Result<Value, String> {
        let record_undo = match cmd {
            "set_rgb_config" => p["commit"].as_bool().unwrap_or(true),
            _ => true,
        };
        let Some(label) = (if record_undo {
            undo_label_for(cmd)
        } else {
            None
        }) else {
            return self.handle_cmd_inner(cmd, p, proxy);
        };
        let before = self.config.clone();
        let before_json = serde_json::to_string(&before).unwrap_or_default();
        // A scene also changes devices and Windows, which the configuration does not hold.
        let before_live = (cmd == "apply_preset").then(|| self.live_scene());
        let mut res = self.handle_cmd_inner(cmd, p, proxy)?;
        let live = before_live
            .map(|b| b.changed_since(&self.live_scene()))
            .unwrap_or_default();
        let after_json = serde_json::to_string(&self.config).unwrap_or_default();
        if before_json != after_json || !live.is_empty() {
            self.record_undo(HistoryEntry {
                label: label.to_string(),
                config: before,
                live,
            });
            let ui = match res.get_mut("state") {
                Some(st) => st.get_mut("ui"),
                None => res.get_mut("ui"),
            };
            if let Some(ui) = ui {
                for (k, v) in self.history_json() {
                    ui[k] = v;
                }
            }
        }
        Ok(res)
    }

    fn handle_cmd_inner(
        &mut self,
        cmd: &str,
        p: &Value,
        proxy: Option<&EventLoopProxy<UserEvent>>,
    ) -> CmdResult {
        if let Some(v) = self.profiles_cmd(cmd, p)? {
            return Ok(v);
        }
        if let Some(v) = self.devices_cmd(cmd, p)? {
            return Ok(v);
        }
        if let Some(v) = self.lighting_cmd(cmd, p)? {
            return Ok(v);
        }
        if let Some(v) = self.cooling_cmd(cmd, p)? {
            return Ok(v);
        }
        if let Some(v) = self.input_cmd(cmd, p)? {
            return Ok(v);
        }
        if let Some(v) = self.audio_cmd(cmd, p, proxy)? {
            return Ok(v);
        }
        if let Some(v) = self.system_cmd(cmd, p, proxy)? {
            return Ok(v);
        }
        Err(format!("Commande IPC inconnue : {cmd}"))
    }
}
