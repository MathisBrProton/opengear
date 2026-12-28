//! State, preferences and administrator tasks.

use super::CmdResult;
use crate::autostart::{is_autostart_enabled, set_autostart_enabled};
use crate::install::create_windows_shortcuts;
use crate::selftest::run_full_selftest;
use crate::single_instance::release_single_instance;
use crate::ui::backend::BackendEngine;
use crate::ui::{BackendMsg, MINIMIZE_TO_TRAY, UserEvent};
use opengear_platform::pawnio::install_official_pawnio;
use opengear_platform::relaunch_as_admin;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use tao::event_loop::EventLoopProxy;

pub(crate) fn is_valid_power_guid(s: &str) -> bool {
    let trimmed = s.trim().trim_start_matches('{').trim_end_matches('}');
    let parts: Vec<&str> = trimmed.split('-').collect();
    if parts.len() != 5 {
        return false;
    }
    let expected = [8usize, 4, 4, 4, 12];
    parts
        .iter()
        .zip(expected)
        .all(|(p, len)| p.len() == len && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

impl BackendEngine {
    pub(super) fn system_cmd(
        &mut self,
        cmd: &str,
        p: &Value,
        proxy: Option<&EventLoopProxy<UserEvent>>,
    ) -> std::result::Result<Option<Value>, String> {
        let answer: CmdResult = match cmd {
            "get_state" => {
                if !self.suspended {
                    self.check_dormant_wireless();
                }
                Ok(self.full_state_json())
            }
            "get_diagnostics" => Ok(self.diagnostics_json()),
            "get_diagnostic_report" => Ok(json!({ "text": self.diagnostic_report() })),
            "export_anonymous_report" => self.export_anonymous_report(),
            "open_test_window" => {
                #[cfg(windows)]
                {
                    let sys_root =
                        std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
                    let notepad = PathBuf::from(sys_root).join("System32").join("notepad.exe");
                    let path = std::env::temp_dir().join("opengear_test.txt");
                    let _ = std::fs::write(
                        &path,
                        "OpenGear — fenêtre de test\r\n\r\nClique ici pour taper, puis regarde les pastilles dans OpenGear.\r\n",
                    );
                    std::process::Command::new(notepad)
                        .arg(&path)
                        .spawn()
                        .map_err(|e| format!("Impossible d'ouvrir le Bloc-notes : {e}"))?;
                    Ok(json!({}))
                }
                #[cfg(not(windows))]
                Err("Windows uniquement".into())
            }
            "set_ui_prefs" => {
                if let Some(m) = p["ui_mode"].as_str()
                    && (m == "simple" || m == "expert")
                {
                    self.config.ui_mode = m.to_string();
                }
                if let Some(lang) = p["language"].as_str()
                    && (lang == "fr" || lang == "en")
                {
                    self.config.language = lang.to_string();
                }
                if let Some(done) = p["onboarding_done"].as_bool() {
                    self.config.onboarding_done = done;
                }
                self.persist_config();
                Ok(self.full_state_json())
            }
            "set_power_plan" => {
                let guid = p["guid"].as_str().ok_or("GUID manquant")?;
                if !is_valid_power_guid(guid) {
                    return Err(format!("GUID de plan d'alimentation invalide : {guid}"));
                }
                self.switch_power_plan(guid)?;
                Ok(self.full_state_json())
            }
            "relaunch_admin" => {
                release_single_instance();
                relaunch_as_admin().map_err(|e| e.to_string())?;
                if let Some(px) = proxy {
                    let _ = px.send_event(UserEvent::Quit);
                }
                Ok(json!({ "relaunching": true }))
            }
            "sys_set_prefs" => self.sys_set_prefs(p),
            "sys_create_shortcuts" => {
                let msg = create_windows_shortcuts().map_err(|e| e.to_string())?;
                Ok(json!({ "message": msg }))
            }
            "laptop_set_auto_battery" => {
                let on = p["enabled"].as_bool().unwrap_or(false);
                self.config.laptop_auto_battery_saver = on;
                self.persist_config();
                Ok(self.full_state_json())
            }
            _ => return Ok(None),
        };
        answer.map(Some)
    }

    pub(crate) fn spawn_async_job(&self, id: u64, cmd: &str, tx: mpsc::Sender<BackendMsg>) {
        let cmd_owned = cmd.to_string();
        std::thread::Builder::new()
            .name(format!("opengear-async-{cmd}"))
            .spawn(move || {
                let msg = match cmd_owned.as_str() {
                    "pawnio_install" => match install_official_pawnio() {
                        Ok(ok_msg) => {
                            std::thread::sleep(std::time::Duration::from_millis(800));
                            BackendMsg::AsyncWorkerDone {
                                id,
                                action_msg: Some(ok_msg),
                                selftest: None,
                                refresh_hw: true,
                                error: None,
                            }
                        }
                        Err(e) => BackendMsg::AsyncWorkerDone {
                            id,
                            action_msg: None,
                            selftest: None,
                            refresh_hw: false,
                            error: Some(e.to_string()),
                        },
                    },
                    "run_selftest" => {
                        let rep = run_full_selftest();
                        BackendMsg::AsyncWorkerDone {
                            id,
                            action_msg: None,
                            selftest: Some(rep),
                            refresh_hw: true,
                            error: None,
                        }
                    }
                    _ => BackendMsg::AsyncWorkerDone {
                        id,
                        action_msg: None,
                        selftest: None,
                        refresh_hw: false,
                        error: Some(format!("Tâche asynchrone inconnue : {cmd_owned}")),
                    },
                };
                let _ = tx.send(msg);
            })
            .ok();
    }

    fn sys_set_prefs(&mut self, p: &Value) -> CmdResult {
        if let Some(v) = p["lights_off_on_lock"].as_bool() {
            self.config.lights_off_on_lock = v;
            if !v {
                self.blackout.lock = false;
            }
        }
        if let Some(v) = p["idle_lights_off_min"].as_u64() {
            self.config.idle_lights_off_min = v.min(240) as u16;
        }
        if let Some(v) = p["battery_alerts"].as_bool() {
            self.config.battery_alerts = v;
        }
        if let Some(v) = p["minimize_to_tray"].as_bool() {
            self.config.minimize_to_tray = v;
            MINIMIZE_TO_TRAY.store(v, Ordering::Relaxed);
        }
        if let Some(v) = p["start_minimized"].as_bool() {
            self.config.start_minimized = v;
            if is_autostart_enabled() {
                let _ = set_autostart_enabled(true, v);
            }
        }
        if let Some(v) = p["auto_profile_switch"].as_bool() {
            self.config.auto_profile_switch = v;
        }
        if let Some(v) = p["openrgb_server"].as_bool() {
            self.config.openrgb_server_enabled = v;
            self.sync_openrgb_server();
            if v && !self.headless
                && let Some(err) = self.openrgb_server_error.clone()
            {
                self.config.openrgb_server_enabled = false;
                self.persist_config();
                return Err(err);
            }
        }
        if let Some(v) = p["autostart"].as_bool() {
            set_autostart_enabled(v, self.config.start_minimized).map_err(|e| e.to_string())?;
        }
        self.persist_config();
        Ok(self.full_state_json())
    }
}
