//! Key and mouse bindings, macros and competition settings.

use super::CmdResult;
use crate::system_ext::idle_duration;
use crate::ui::backend::BackendEngine;
use opengear_core::{KeyAction, MacroMode, MacroStep, SocdPair};
use opengear_input::movement_keys_effective;
use serde_json::{Value, json};

fn parse_macro_mode(s: Option<&str>) -> MacroMode {
    match s {
        Some("while_held") => MacroMode::WhileHeld,
        Some("toggle") => MacroMode::Toggle,
        _ => MacroMode::Once,
    }
}

fn parse_key_action(p: &Value) -> std::result::Result<KeyAction, String> {
    let kind = p["kind"].as_str().ok_or("kind manquant")?;
    Ok(match kind {
        "remap" => KeyAction::Remap {
            target: p["target"].as_str().unwrap_or("F13").to_string(),
        },
        "disable" => KeyAction::Disable,
        "text" => KeyAction::Text {
            text: p["text"].as_str().unwrap_or("").to_string(),
            delay_ms: p["delay_ms"].as_u64().unwrap_or(15) as u32,
        },
        "macro" => {
            let name = p["name"].as_str().unwrap_or("Macro").to_string();
            let steps: Vec<MacroStep> =
                serde_json::from_value(p["steps"].clone()).map_err(|e| e.to_string())?;
            let mode = parse_macro_mode(p["mode"].as_str());
            KeyAction::Macro { name, steps, mode }
        }
        "layer_hold" => {
            let layer = p["layer"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("fn")
                .to_string();
            KeyAction::LayerHold { layer }
        }
        "layer_toggle" => {
            let layer = p["layer"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("fn")
                .to_string();
            KeyAction::LayerToggle { layer }
        }
        "tap_hold" => {
            let tap_key = p["tap"].as_str().ok_or("tap manquant")?.to_string();
            let hold_key = p["hold"].as_str().ok_or("hold manquant")?.to_string();
            let threshold_ms = (p["tap_ms"].as_u64().unwrap_or(200) as u16).clamp(50, 1000);
            KeyAction::TapHold {
                tap_key,
                hold_key,
                threshold_ms,
            }
        }
        _ => return Err("Type d'action inconnu".into()),
    })
}

impl BackendEngine {
    pub(super) fn input_cmd(
        &mut self,
        cmd: &str,
        p: &Value,
    ) -> std::result::Result<Option<Value>, String> {
        let answer: CmdResult = match cmd {
            "input_socd_live" => {
                let [left, right, forward, back] = movement_keys_effective();
                Ok(json!({
                    "engine_running": self.input_engine.is_running(),
                    "left": left,
                    "right": right,
                    "forward": forward,
                    "back": back,
                    "idle_ms": idle_duration().map(|d| d.as_millis() as u64),
                }))
            }
            "set_keyboard_layout" => {
                if let Some(f) = p["form_factor"].as_str() {
                    self.config.keyboard_form_factor = opengear_core::FormFactor::from_id(f);
                }
                if let Some(s) = p["standard"].as_str() {
                    self.config.keyboard_standard = crate::ui::keyboard_view::parse_standard(s);
                }
                self.invalidate_keyboard_view();
                self.persist_config();
                Ok(self.full_state_json())
            }
            "input_set_enabled" => {
                let on = p["enabled"].as_bool().unwrap_or(false);
                if on && !self.headless {
                    self.input_engine.start().map_err(|e| e.to_string())?;
                    self.sync_input_rules();
                } else {
                    self.input_engine.stop();
                }
                Ok(self.full_state_json())
            }
            "input_set_winlock" => {
                let on = p["enabled"].as_bool().unwrap_or(false);
                self.config.active_profile_mut().win_lock = on;
                self.sync_input_rules();
                self.persist_config();
                self.sync_tray_state();
                Ok(self.full_state_json())
            }
            "input_set_binding" => {
                let key = p["key"].as_str().ok_or("key manquante")?.to_string();
                let action = parse_key_action(p)?;
                self.config
                    .active_profile_mut()
                    .bindings
                    .insert(key, action);
                self.sync_input_rules();
                self.persist_config();
                self.sync_tray_state();
                Ok(self.full_state_json())
            }
            "input_remove_binding" => {
                let key = p["key"].as_str().ok_or("key manquante")?;
                self.config.active_profile_mut().bindings.remove(key);
                self.sync_input_rules();
                self.persist_config();
                self.sync_tray_state();
                Ok(self.full_state_json())
            }
            "input_set_mouse_binding" => {
                let button = p["button"].as_str().ok_or("button manquant")?.to_string();
                let action = parse_key_action(p)?;
                self.config
                    .active_profile_mut()
                    .mouse_bindings
                    .insert(button, action);
                if !self.headless && !self.input_engine.is_running() {
                    let _ = self.input_engine.start();
                }
                self.sync_input_rules();
                self.persist_config();
                self.sync_tray_state();
                Ok(self.full_state_json())
            }
            "input_remove_mouse_binding" => {
                let button = p["button"].as_str().ok_or("button manquant")?;
                self.config
                    .active_profile_mut()
                    .mouse_bindings
                    .remove(button);
                self.sync_input_rules();
                self.persist_config();
                self.sync_tray_state();
                Ok(self.full_state_json())
            }
            "input_set_layer_binding" => {
                let layer = p["layer"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or("layer manquant")?
                    .to_string();
                let key = p["key"].as_str().ok_or("key manquante")?.to_string();
                let action = parse_key_action(p)?;
                self.config
                    .active_profile_mut()
                    .layers
                    .entry(layer)
                    .or_default()
                    .insert(key, action);
                if !self.headless && !self.input_engine.is_running() {
                    let _ = self.input_engine.start();
                }
                self.sync_input_rules();
                self.persist_config();
                Ok(self.full_state_json())
            }
            "input_remove_layer_binding" => {
                let layer = p["layer"].as_str().ok_or("layer manquant")?;
                let key = p["key"].as_str().ok_or("key manquante")?;
                let prof = self.config.active_profile_mut();
                if let Some(map) = prof.layers.get_mut(layer) {
                    map.remove(key);
                    if map.is_empty() {
                        prof.layers.remove(layer);
                    }
                }
                self.sync_input_rules();
                self.persist_config();
                Ok(self.full_state_json())
            }
            "input_set_mouse_layer_binding" => {
                let layer = p["layer"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or("layer manquant")?
                    .to_string();
                let button = p["button"].as_str().ok_or("button manquant")?.to_string();
                let action = parse_key_action(p)?;
                self.config
                    .active_profile_mut()
                    .mouse_layers
                    .entry(layer)
                    .or_default()
                    .insert(button, action);
                if !self.headless && !self.input_engine.is_running() {
                    let _ = self.input_engine.start();
                }
                self.sync_input_rules();
                self.persist_config();
                Ok(self.full_state_json())
            }
            "input_remove_mouse_layer_binding" => {
                let layer = p["layer"].as_str().ok_or("layer manquant")?;
                let button = p["button"].as_str().ok_or("button manquant")?;
                let prof = self.config.active_profile_mut();
                if let Some(map) = prof.mouse_layers.get_mut(layer) {
                    map.remove(button);
                    if map.is_empty() {
                        prof.mouse_layers.remove(layer);
                    }
                }
                self.sync_input_rules();
                self.persist_config();
                Ok(self.full_state_json())
            }
            "input_set_esports" => self.input_set_esports(p),
            "input_macro_record_start" => {
                if !self.headless {
                    self.input_engine
                        .start_macro_recording()
                        .map_err(|e| e.to_string())?;
                }
                Ok(self.full_state_json())
            }
            "input_macro_record_stop" => {
                let steps = self.input_engine.stop_macro_recording();
                Ok(json!({
                    "state": self.full_state_json(),
                    "recorded_steps": steps,
                }))
            }
            _ => return Ok(None),
        };
        answer.map(Some)
    }

    fn input_set_esports(&mut self, p: &Value) -> CmdResult {
        {
            let prof = self.config.active_profile_mut();
            if let Some(en) = p["socd_enabled"].as_bool() {
                prof.socd.enabled = en;
            }
            if let Some(preset) = p["socd_preset"].as_str() {
                prof.socd.pairs = match preset {
                    "qwerty" => vec![
                        SocdPair {
                            key_a: "A".into(),
                            key_b: "D".into(),
                        },
                        SocdPair {
                            key_a: "W".into(),
                            key_b: "S".into(),
                        },
                    ],
                    "qd_only" => vec![SocdPair {
                        key_a: "Q".into(),
                        key_b: "D".into(),
                    }],
                    "ad_only" => vec![SocdPair {
                        key_a: "A".into(),
                        key_b: "D".into(),
                    }],
                    _ => vec![
                        SocdPair {
                            key_a: "Q".into(),
                            key_b: "D".into(),
                        },
                        SocdPair {
                            key_a: "Z".into(),
                            key_b: "S".into(),
                        },
                    ],
                };
            }
            if let Some(blocked) = p["blocked_apps"].as_array() {
                prof.socd.blocked_apps = blocked
                    .iter()
                    .filter_map(|v| v.as_str().map(|s| s.trim().to_ascii_lowercase()))
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            if let Some(kc) = p["key_chatter_ms"].as_u64() {
                prof.key_chatter_ms = (kc as u16).min(80);
            }
            if let Some(md) = p["mouse_debounce_ms"].as_u64() {
                prof.mouse_debounce_ms = (md as u16).min(100);
            }
        }
        let need_engine = {
            let pr = self.config.active_profile_mut();
            pr.socd.enabled || pr.key_chatter_ms > 0 || pr.mouse_debounce_ms > 0
        };
        if !self.headless && need_engine && !self.input_engine.is_running() {
            let _ = self.input_engine.start();
        }
        self.sync_input_rules();
        self.persist_config();
        self.sync_tray_state();
        Ok(self.full_state_json())
    }
}
