//! Settings and onboard memory of the devices.

use super::CmdResult;
use crate::ui::backend::BackendEngine;
use opengear_core::onboard::{OnboardMacroStep, OnboardProfilePatch};
use opengear_core::scan_hid_devices;
use serde_json::{Value, json};

fn parse_onboard_patch(p: &Value) -> OnboardProfilePatch {
    OnboardProfilePatch {
        report_rate_hz: p["report_rate_hz"].as_u64().map(|v| v as u16),
        default_dpi_idx: p["default_dpi_idx"].as_u64().map(|v| (v as u8).min(4)),
        dpi_stages: p["dpi_stages"].as_array().map(|arr| {
            arr.iter()
                .take(5)
                .filter_map(|v| v.as_u64().map(|dpi| (dpi as u16).clamp(100, 32000)))
                .collect()
        }),
        button_hexes: p["buttons"].as_array().map(|arr| {
            arr.iter()
                .filter_map(|b| b.as_str().map(str::to_string))
                .collect()
        }),
    }
}

fn parse_onboard_macro_steps(arr: &[Value]) -> Vec<OnboardMacroStep> {
    arr.iter()
        .filter_map(|s| {
            let kind = s["kind"].as_str().unwrap_or("");
            let val = s["value"].as_u64().unwrap_or(0) as u16;
            match kind {
                "key_down" => Some(OnboardMacroStep::KeyPress(val as u8)),
                "key_up" => Some(OnboardMacroStep::KeyRelease(val as u8)),
                "mouse_down" => Some(OnboardMacroStep::MousePress(val as u8)),
                "mouse_up" => Some(OnboardMacroStep::MouseRelease(val as u8)),
                "delay" => Some(OnboardMacroStep::DelayMs(val)),
                _ => None,
            }
        })
        .collect()
}

impl BackendEngine {
    pub(super) fn devices_cmd(
        &mut self,
        cmd: &str,
        p: &Value,
    ) -> std::result::Result<Option<Value>, String> {
        let answer: CmdResult = match cmd {
            "device_list_backups" => {
                let backups = self.collect_backups(p["device_id"].as_str());
                Ok(json!({ "backups": backups }))
            }
            "device_restore_backup" => {
                let file = p["file"].as_str().ok_or("Fichier de sauvegarde manquant")?;
                let o = self.onboard_for_cmd(p, "Appareil à mémoire embarquée introuvable")?;
                let msg = o.restore_onboard_backup(file).map_err(|e| e.to_string())?;
                let mut st = self.full_state_json();
                st["last_action_msg"] = json!(msg);
                Ok(st)
            }
            "device_set_dpi" => {
                let x = p["x"].as_u64().ok_or("x manquant")? as u16;
                let y = p["y"].as_u64().map(|v| v as u16);
                let lod = p["lod"].as_str();
                let ptr = self.pointer_for_cmd(p, "Réglage DPI non supporté")?;
                ptr.set_dpi_with_lod(x, y, lod).map_err(|e| e.to_string())?;
                Ok(self.full_state_json())
            }
            "device_set_dpi_stage" => {
                let stage = p["stage"].as_u64().ok_or("stage manquant")? as usize;
                let dpi = p["dpi"].as_u64().ok_or("dpi manquant")? as u16;
                let ptr = self.pointer_for_cmd(p, "Pointeur introuvable")?;
                ptr.set_dpi_stage(stage, dpi).map_err(|e| e.to_string())?;
                Ok(self.full_state_json())
            }
            "device_set_active_dpi_stage" => {
                let stage = p["stage"].as_u64().ok_or("stage manquant")? as usize;
                let ptr = self.pointer_for_cmd(p, "Pointeur introuvable")?;
                ptr.set_active_dpi_stage(stage).map_err(|e| e.to_string())?;
                Ok(self.full_state_json())
            }
            "device_onboard_activate" => {
                let slot = p["slot"].as_u64().ok_or("slot manquant")? as u16;
                let o = self.onboard_for_cmd(p, "Mémoire embarquée introuvable")?;
                o.set_active_onboard_profile(slot)
                    .map_err(|e| e.to_string())?;
                Ok(self.full_state_json())
            }
            "device_onboard_reload" => {
                let o = self.onboard_for_cmd(p, "Mémoire embarquée introuvable")?;
                o.reload_onboard_profiles().map_err(|e| e.to_string())?;
                Ok(self.full_state_json())
            }
            "device_onboard_flash_profile" => {
                let idx = p["index"].as_u64().ok_or("index manquant")? as usize;
                let patch = parse_onboard_patch(p);
                let o = self.onboard_for_cmd(p, "Mémoire embarquée introuvable")?;
                o.write_onboard_profile(idx, &patch)
                    .map_err(|e| e.to_string())?;
                Ok(self.full_state_json())
            }
            "device_onboard_flash_macro" => {
                let prof_idx = p["profile_index"].as_u64().unwrap_or(0) as usize;
                let btn_idx = p["button_index"].as_u64().unwrap_or(3) as usize;
                let steps_arr = p["steps"].as_array().ok_or("steps manquants")?;
                let steps = parse_onboard_macro_steps(steps_arr);
                let o = self.onboard_for_cmd(p, "Mémoire embarquée introuvable")?;
                o.write_onboard_macro(prof_idx, btn_idx, &steps)
                    .map_err(|e| e.to_string())?;
                Ok(self.full_state_json())
            }
            "device_set" => {
                let device = p["device"].as_str().ok_or("device manquant")?;
                let setting = p["setting"].as_str().ok_or("setting manquant")?;
                let value: opengear_core::driver::Value =
                    serde_json::from_value(p["value"].clone()).map_err(|_| "valeur invalide")?;
                let msg = self.set_device_setting(device, setting, &value)?;
                let mut st = self.full_state_json();
                if let Some(m) = msg {
                    st["last_action_msg"] = json!(m);
                }
                Ok(st)
            }
            "device_set_eq" => {
                let device_id = p["device_id"].as_str().ok_or("device_id manquant")?;
                let dev = self
                    .device_mut(device_id)
                    .ok_or_else(|| format!("Appareil introuvable : {device_id}"))?;
                let eq = dev
                    .equalizer()
                    .ok_or_else(|| format!("Égaliseur non supporté sur : {device_id}"))?;
                let gains: Vec<i8> = if let Some(preset_id) = p["preset"].as_str() {
                    eq.eq_info()
                        .and_then(|info| info.presets.into_iter().find(|pr| pr.id == preset_id))
                        .ok_or_else(|| format!("Préréglage égaliseur inconnu : {preset_id}"))?
                        .gains_db
                } else {
                    p["gains"]
                        .as_array()
                        .ok_or("gains ou preset manquant")?
                        .iter()
                        .map(|v| v.as_i64().unwrap_or(0).clamp(-12, 12) as i8)
                        .collect()
                };
                eq.set_eq_gains(&gains).map_err(|e| e.to_string())?;
                Ok(self.full_state_json())
            }
            "set_experimental_driver" => {
                let name = p["name"].as_str().ok_or("name manquant")?;
                let enabled = p["enabled"].as_bool().ok_or("enabled manquant")?;
                self.set_experimental_driver(name, enabled)?;
                Ok(self.full_state_json())
            }
            "reconnect_all" => {
                self.reconnect_all();
                Ok(self.full_state_json())
            }
            "scan_hid" => {
                let all = p["all"].as_bool().unwrap_or(false);
                self.scanned_devices = scan_hid_devices(all).unwrap_or_default();
                Ok(self.full_state_json())
            }
            _ => return Ok(None),
        };
        answer.map(Some)
    }

    fn cmd_device_id(p: &Value) -> std::result::Result<&str, String> {
        p["device_id"]
            .as_str()
            .or_else(|| p["device"].as_str())
            .ok_or_else(|| "device_id manquant".to_string())
    }

    fn onboard_for_cmd(
        &mut self,
        p: &Value,
        missing_msg: &str,
    ) -> std::result::Result<&mut dyn opengear_core::onboard::OnboardMemory, String> {
        let dev_id = Self::cmd_device_id(p)?.to_string();
        self.find_onboard_mut(Some(&dev_id))
            .ok_or_else(|| format!("{missing_msg} : {dev_id}"))
    }

    fn pointer_for_cmd(
        &mut self,
        p: &Value,
        missing_msg: &str,
    ) -> std::result::Result<&mut dyn opengear_core::pointer::PointerDevice, String> {
        let dev_id = Self::cmd_device_id(p)?.to_string();
        self.find_pointer_mut(Some(&dev_id))
            .ok_or_else(|| format!("{missing_msg} : {dev_id}"))
    }

    fn collect_backups(&mut self, device_id: Option<&str>) -> Vec<Value> {
        let mut out = Vec::new();
        for d in &mut self.driver_devices {
            let info = d.info();
            if let Some(target) = device_id
                && info.id != target
            {
                continue;
            }
            if let Some(ob) = d.onboard() {
                for b in ob.onboard_backups() {
                    out.push(json!({
                        "device_id": info.id,
                        "device_model": info.model,
                        "device_vendor": info.vendor,
                        "file": b.file,
                        "tag": b.tag,
                        "sector_hex": b.sector_hex,
                        "size": b.size,
                        "created_ms": b.created_ms,
                    }));
                }
            }
        }
        out
    }
}
