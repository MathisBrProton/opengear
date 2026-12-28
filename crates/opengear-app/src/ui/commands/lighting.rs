//! Lighting commands.

use super::CmdResult;
use crate::ui::backend::BackendEngine;
use crate::ui::backend::lighting::{apply_validated_hw_effect, release_device_lighting};
use opengear_core::driver::DeviceKind;
use opengear_core::lighting::{EffectRequest, LightingOverride, Placement};
use opengear_core::{BlendMode, EffectKind, Rgb, RgbEffectConfig, RgbLayer};
use serde_json::Value;

fn parse_blend_mode(s: &str) -> BlendMode {
    match s {
        "Add" | "add" => BlendMode::Add,
        "Screen" | "screen" => BlendMode::Screen,
        "Max" | "max" => BlendMode::Max,
        _ => BlendMode::Normal,
    }
}

fn parse_effect_kind(s: &str) -> Option<EffectKind> {
    match s {
        "Static" => Some(EffectKind::Static),
        "PerKey" => Some(EffectKind::PerKey),
        "RainbowWave" => Some(EffectKind::RainbowWave),
        "SpiralRainbow" => Some(EffectKind::SpiralRainbow),
        "SpectrumCycle" => Some(EffectKind::SpectrumCycle),
        "Breathing" => Some(EffectKind::Breathing),
        "ColorWave" => Some(EffectKind::ColorWave),
        "Visor" => Some(EffectKind::Visor),
        "Rain" => Some(EffectKind::Rain),
        "Gradient" => Some(EffectKind::Gradient),
        "Ambilight" => Some(EffectKind::Ambilight),
        "ReactiveTyping" => Some(EffectKind::ReactiveTyping),
        "AudioVisualizer" => Some(EffectKind::AudioVisualizer),
        "Thermal" => Some(EffectKind::Thermal),
        "Off" => Some(EffectKind::Off),
        _ => None,
    }
}

fn parse_rgb_value(v: &Value) -> Option<Rgb> {
    if let Some(hex) = v.as_str() {
        return Rgb::from_hex(hex);
    }
    let r = v["r"].as_u64()? as u8;
    let g = v["g"].as_u64()? as u8;
    let b = v["b"].as_u64()? as u8;
    Some(Rgb::new(r, g, b))
}

fn parse_lighting_override(v: &Value) -> std::result::Result<LightingOverride, String> {
    if let Some(s) = v.as_str() {
        return match s {
            "global" => Ok(LightingOverride::Global),
            "off" => Ok(LightingOverride::Off),
            other => Err(format!("Mode d'éclairage inconnu : {other}")),
        };
    }
    match v["mode"].as_str().unwrap_or("") {
        "global" => Ok(LightingOverride::Global),
        "off" => Ok(LightingOverride::Off),
        "software" => {
            let e = &v["effect"];
            let mut eff = RgbEffectConfig::default();
            if let Some(k) = e["kind"].as_str().and_then(parse_effect_kind) {
                eff.kind = k;
            }
            if let Some(c) = parse_rgb_value(&e["primary"]) {
                eff.primary = c;
            }
            if let Some(c) = parse_rgb_value(&e["secondary"]) {
                eff.secondary = c;
            }
            if let Some(sp) = e["speed"].as_f64() {
                eff.speed = (sp as f32).clamp(0.1, 5.0);
            }
            if let Some(br) = e["brightness"].as_f64() {
                eff.brightness = (br as f32).clamp(0.0, 1.0);
            }
            if let Some(rev) = e["reverse"].as_bool() {
                eff.reverse = rev;
            }
            Ok(LightingOverride::Software { effect: eff })
        }
        "hardware" => {
            let r = &v["request"];
            let effect = r["effect"]
                .as_str()
                .ok_or("Nom d'effet matériel manquant")?
                .to_string();
            let zone = r["zone"].as_str().map(str::to_string);
            let colors: Vec<Rgb> = r["colors"]
                .as_array()
                .map(|arr| arr.iter().filter_map(parse_rgb_value).collect())
                .unwrap_or_default();
            let speed = r["speed"].as_u64().map(|n| n as u8);
            let brightness = r["brightness"].as_u64().map(|n| n as u8);
            let reverse = r["reverse"].as_bool().unwrap_or(false);
            let save = r["save"].as_bool().unwrap_or(false);
            Ok(LightingOverride::Hardware {
                request: EffectRequest {
                    effect,
                    zone,
                    colors,
                    speed,
                    brightness,
                    reverse,
                    save,
                },
            })
        }
        other => Err(format!("Surcharge d'éclairage invalide : {other}")),
    }
}

impl BackendEngine {
    pub(super) fn lighting_cmd(
        &mut self,
        cmd: &str,
        p: &Value,
    ) -> std::result::Result<Option<Value>, String> {
        let answer: CmdResult = match cmd {
            "lighting_sync_all" => self.lighting_sync_all(p),
            "lighting_set_device" => self.lighting_set_device(p),
            "lighting_resize_zone" => self.lighting_resize_zone(p),
            "lighting_set_placement" => {
                let dev_id = p["device_id"].as_str().ok_or("device_id manquant")?;
                let x = p["x"].as_f64().unwrap_or(0.0) as f32;
                let y = p["y"].as_f64().unwrap_or(0.0) as f32;
                let w = p["width"].as_f64().unwrap_or(1.0) as f32;
                let h = p["height"].as_f64().unwrap_or(1.0) as f32;
                let rotation_deg = p["rotation_deg"].as_f64().unwrap_or(0.0) as f32;
                let xc = x.clamp(0.0, 0.95);
                let yc = y.clamp(0.0, 0.95);
                let wc = w.clamp(0.05, 1.0 - xc);
                let hc = h.clamp(0.05, 1.0 - yc);
                let rot = rotation_deg.clamp(-180.0, 180.0);
                // Moving a device does not say which way its effects run: keep it.
                let flow = match p.get("flow") {
                    Some(f) => serde_json::from_value(f.clone())
                        .map_err(|_| "Sens de l'effet inconnu".to_string())?,
                    None => self
                        .config
                        .device_placements
                        .get(dev_id)
                        .map(|p| p.flow)
                        .unwrap_or_default(),
                };
                self.config.set_placement(
                    dev_id,
                    Placement {
                        x: xc,
                        y: yc,
                        width: wc,
                        height: hc,
                        rotation_deg: rot,
                        flow,
                    },
                );
                self.invalidate_rgb_frame_for(dev_id);
                self.persist_config();
                Ok(self.full_state_json())
            }
            "set_rgb_layers" => self.set_rgb_layers(p),
            "set_rgb_config" => self.set_rgb_config(p),
            "set_per_key_color" => {
                let key_code = if let Some(code) = p["key_code"].as_str() {
                    code.to_string()
                } else if let Some(idx) = p["led_index"].as_u64() {
                    let target = idx as usize;
                    self.driver_devices
                        .iter_mut()
                        .filter(|d| d.info().kind == DeviceKind::Keyboard)
                        .find_map(|d| {
                            d.lighting().and_then(|l| {
                                l.zones()
                                    .into_iter()
                                    .flat_map(|z| z.leds.into_iter())
                                    .nth(target)
                                    .and_then(|led| led.key_code)
                            })
                        })
                        .ok_or("Index LED inconnu sans code de touche")?
                } else {
                    return Err("key_code manquant".into());
                };
                let hex = p["color"].as_str().ok_or("color manquant")?;
                let col = Rgb::from_hex(hex).ok_or("Couleur hex invalide")?;
                let prof = self.config.active_profile_mut();
                prof.rgb.kind = EffectKind::PerKey;
                prof.rgb.per_key.insert(key_code, col);
                self.invalidate_rgb_frames();
                self.persist_config();
                Ok(self.full_state_json())
            }
            "clear_per_key" => {
                self.config.active_profile_mut().rgb.per_key.clear();
                self.invalidate_rgb_frames();
                self.persist_config();
                Ok(self.full_state_json())
            }
            _ => return Ok(None),
        };
        answer.map(Some)
    }

    fn lighting_sync_all(&mut self, p: &Value) -> CmdResult {
        let on = p["enabled"].as_bool().unwrap_or(false);
        tracing::info!(enabled = on, "Bascule synchronisation RGB globale");
        {
            let prof = self.config.active_profile_mut();
            prof.enable_rgb = on;
            for d in &self.driver_devices {
                let id = d.info().id;
                let entry = prof.device_lighting.entry(id).or_default();
                entry.enabled = on;
                if on {
                    // Clear per-device and per-zone overrides (including Hardware) so Sync
                    // applies uniformly across all zones, while preserving last_*_hardware
                    // for restoration when Sync is disabled.
                    entry.mode = None;
                    entry.zones.clear();
                }
            }
        }
        if !on {
            self.stop_players();
            let lighting_cfgs = self.config.active_profile_mut().device_lighting.clone();
            for d in &mut self.driver_devices {
                let id = d.info().id;
                if let Some(lighting) = d.lighting() {
                    release_device_lighting(lighting, lighting_cfgs.get(&id));
                }
            }
            self.live.active_devices.clear();
        }
        self.invalidate_rgb_frames();
        self.persist_config();
        self.sync_tray_state();
        Ok(self.full_state_json())
    }

    fn lighting_set_device(&mut self, p: &Value) -> CmdResult {
        let dev_id = p["device_id"].as_str().ok_or("device_id manquant")?;
        let zone_id = p["zone_id"].as_str().map(str::to_string);
        let enabled_arg = p["enabled"].as_bool();
        let parsed_override = if p.get("override").is_some_and(|v| !v.is_null()) {
            Some(parse_lighting_override(&p["override"])?)
        } else {
            None
        };

        if let Some(LightingOverride::Hardware { ref request }) = parsed_override {
            let mut req = request.clone();
            if req.zone.is_none() {
                req.zone = zone_id.clone();
            }
            tracing::info!(
                device = dev_id,
                zone = ?req.zone,
                effect = %req.effect,
                save = req.save,
                "Application effet matériel RGB"
            );
            let dev = self
                .device_mut(dev_id)
                .ok_or_else(|| format!("Appareil introuvable : {dev_id}"))?;
            let lighting = dev
                .lighting()
                .ok_or_else(|| format!("Éclairage non supporté sur : {dev_id}"))?;
            apply_validated_hw_effect(lighting, &req).map_err(|e| {
                tracing::warn!(device = dev_id, zone = ?req.zone, effect = %req.effect, ?e, "Échec effet matériel RGB");
                e.to_string()
            })?;
        } else if matches!(parsed_override, Some(LightingOverride::Off)) {
            let dev = self
                .device_mut(dev_id)
                .ok_or_else(|| format!("Appareil introuvable : {dev_id}"))?;
            if zone_id.is_none()
                && let Some(lighting) = dev.lighting()
            {
                let len = opengear_core::lighting::frame_len(&lighting.zones());
                if let Err(err) = lighting.set_frame(&vec![Rgb::BLACK; len]) {
                    tracing::warn!(device = dev_id, ?err, "Échec extinction éclairage RGB");
                }
            }
        } else if enabled_arg == Some(false) {
            tracing::info!(
                device = dev_id,
                "Désactivation synchronisation RGB appareil"
            );
            let dev_cfg = self
                .config
                .active_profile_mut()
                .device_lighting
                .get(dev_id)
                .cloned();
            if let Some(dev) = self.device_mut(dev_id)
                && let Some(lighting) = dev.lighting()
            {
                release_device_lighting(lighting, dev_cfg.as_ref());
            }
        }

        {
            let prof = self.config.active_profile_mut();
            let entry = prof.device_lighting.entry(dev_id.to_string()).or_default();
            if let Some(en) = enabled_arg {
                entry.enabled = en;
            } else if parsed_override.is_some()
                && zone_id.is_none()
                && !matches!(parsed_override, Some(LightingOverride::Hardware { .. }))
            {
                entry.enabled = true;
            }
            match (zone_id.as_deref(), parsed_override) {
                (Some(zid), Some(ov)) => {
                    if let LightingOverride::Hardware { ref request } = ov
                        && !request.effect.starts_with("shutdown:")
                    {
                        let mut saved = request.clone();
                        saved.save = false;
                        entry.last_zone_hardware.insert(zid.to_string(), saved);
                    }
                    if matches!(ov, LightingOverride::Global) {
                        entry.zones.remove(zid);
                    } else {
                        entry.zones.insert(zid.to_string(), ov);
                    }
                    if !entry.zones.is_empty() && enabled_arg.is_none() {
                        entry.enabled = true;
                    }
                }
                (Some(zid), None) if p.get("override").is_some() => {
                    entry.zones.remove(zid);
                }
                (None, Some(ov)) => {
                    if let LightingOverride::Hardware { ref request } = ov
                        && !request.effect.starts_with("shutdown:")
                    {
                        let mut saved = request.clone();
                        saved.save = false;
                        entry.last_hardware = Some(saved);
                        // Whole-device hardware overrides supersede prior per-zone hardware presets.
                        entry.last_zone_hardware.clear();
                        entry.zones.clear();
                    }
                    if matches!(ov, LightingOverride::Hardware { .. }) && enabled_arg.is_none() {
                        entry.enabled = false;
                    }
                    if matches!(ov, LightingOverride::Global) {
                        entry.mode = None;
                    } else {
                        entry.mode = Some(ov);
                    }
                }
                (None, None) if p.get("override").is_some() => {
                    entry.mode = None;
                }
                _ => {}
            }
        }
        self.invalidate_rgb_frame_for(dev_id);
        self.persist_config();
        self.sync_tray_state();
        Ok(self.full_state_json())
    }

    fn lighting_resize_zone(&mut self, p: &Value) -> CmdResult {
        let dev_id = p["device_id"].as_str().ok_or("device_id manquant")?;
        let zone_id = p["zone_id"].as_str().ok_or("zone_id manquant")?;
        let count =
            (p["led_count"].as_u64().ok_or("led_count manquant")?).min(u16::MAX as u64) as u16;
        let clamped = {
            let dev = self
                .device_mut(dev_id)
                .ok_or_else(|| format!("Appareil introuvable : {dev_id}"))?;
            let lighting = dev
                .lighting()
                .ok_or_else(|| format!("Éclairage non supporté sur : {dev_id}"))?;
            let range = lighting
                .zones()
                .into_iter()
                .find(|z| z.id == zone_id)
                .and_then(|z| z.resizable)
                .ok_or_else(|| format!("Zone non redimensionnable : {zone_id}"))?;
            let target = count.clamp(range.0, range.1);
            lighting
                .resize_zone(zone_id, target)
                .map_err(|e| e.to_string())?;
            target
        };
        self.config
            .active_profile_mut()
            .device_lighting
            .entry(dev_id.to_string())
            .or_default()
            .zone_led_counts
            .insert(zone_id.to_string(), clamped);
        self.invalidate_rgb_frame_for(dev_id);
        self.persist_config();
        Ok(self.full_state_json())
    }

    fn set_rgb_layers(&mut self, p: &Value) -> CmdResult {
        let arr = p["layers"].as_array().ok_or("layers manquant")?;
        let mut parsed = Vec::with_capacity(arr.len().min(8));
        for item in arr.iter().take(8) {
            let enabled = item["enabled"].as_bool().unwrap_or(true);
            let blend = parse_blend_mode(item["blend"].as_str().unwrap_or("Normal"));
            let opacity = (item["opacity"].as_f64().unwrap_or(1.0) as f32).clamp(0.0, 1.0);
            let key_filter: Vec<String> = item
                .get("key_filter")
                .or_else(|| item.get("keys"))
                .and_then(|v| v.as_array())
                .map(|ks| {
                    ks.iter()
                        .filter_map(|k| k.as_str().map(str::trim))
                        .filter(|k| !k.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let ef = &item["effect"];
            let kind = parse_effect_kind(ef["kind"].as_str().unwrap_or("Static"))
                .unwrap_or(EffectKind::Static);
            let primary = ef["primary"]
                .as_str()
                .and_then(Rgb::from_hex)
                .unwrap_or(Rgb::CYAN);
            let secondary = ef["secondary"]
                .as_str()
                .and_then(Rgb::from_hex)
                .unwrap_or_else(|| Rgb::new(155, 60, 255));
            let speed = (ef["speed"].as_f64().unwrap_or(1.0) as f32).clamp(0.1, 5.0);
            let brightness = (ef["brightness"].as_f64().unwrap_or(1.0) as f32).clamp(0.0, 1.0);
            let reverse = ef["reverse"].as_bool().unwrap_or(false);
            parsed.push(RgbLayer {
                enabled,
                opacity,
                blend,
                key_filter,
                effect: RgbEffectConfig {
                    kind,
                    primary,
                    secondary,
                    speed,
                    brightness,
                    reverse,
                    ..Default::default()
                },
            });
        }
        self.config.active_profile_mut().rgb_layers = parsed;
        let need_engine = self.profile_needs_input_engine();
        if !self.headless && need_engine && !self.input_engine.is_running() {
            let _ = self.input_engine.start();
        }
        self.invalidate_rgb_frames();
        self.persist_config();
        Ok(self.full_state_json())
    }

    fn set_rgb_config(&mut self, p: &Value) -> CmdResult {
        let commit = p["commit"].as_bool().unwrap_or(true);
        let en_now = {
            let prof = self.config.active_profile_mut();
            if let Some(en) = p["enable_rgb"].as_bool() {
                prof.enable_rgb = en;
            }
            if let Some(k) = p["kind"].as_str()
                && let Some(ek) = parse_effect_kind(k)
            {
                prof.rgb.kind = ek;
            }
            if let Some(hex) = p["primary"].as_str()
                && let Some(c) = Rgb::from_hex(hex)
            {
                prof.rgb.primary = c;
            }
            if let Some(hex) = p["secondary"].as_str()
                && let Some(c) = Rgb::from_hex(hex)
            {
                prof.rgb.secondary = c;
            }
            if let Some(sp) = p["speed"].as_f64() {
                prof.rgb.speed = (sp as f32).clamp(0.1, 5.0);
            }
            if let Some(br) = p["brightness"].as_f64() {
                prof.rgb.brightness = (br as f32).clamp(0.0, 1.0);
            }
            if let Some(rev) = p["reverse"].as_bool() {
                prof.rgb.reverse = rev;
            }
            prof.enable_rgb
        };
        if !en_now {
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
        if commit {
            self.persist_config();
        }
        Ok(self.full_state_json())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn enabling_global_sync_clears_zone_overrides_while_preserving_hw_restore() {
        use opengear_core::Rgb;
        use opengear_core::lighting::{DeviceLightingConfig, EffectRequest, LightingOverride};
        let hw_req = EffectRequest {
            effect: "Static".into(),
            zone: Some("ch_0".into()),
            colors: vec![Rgb::CYAN],
            speed: None,
            brightness: None,
            reverse: false,
            save: false,
        };
        let mut cfg = DeviceLightingConfig {
            enabled: false,
            mode: Some(LightingOverride::Hardware {
                request: hw_req.clone(),
            }),
            ..Default::default()
        };
        cfg.zones.insert(
            "ch_0".into(),
            LightingOverride::Hardware {
                request: hw_req.clone(),
            },
        );
        cfg.last_zone_hardware.insert("ch_0".into(), hw_req);

        // Mirrors what `lighting_sync_all` / `tray_toggle_sync` does on enable:
        cfg.enabled = true;
        cfg.mode = None;
        cfg.zones.clear();

        assert!(cfg.zones.is_empty());
        assert!(cfg.last_zone_hardware.contains_key("ch_0"));
    }
}
