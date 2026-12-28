//! Fan curves, fixed speeds and calibration.

use super::CmdResult;
use crate::ui::backend::BackendEngine;
use opengear_core::cooling::{
    CurveMixOp, CurvePoint, FanPolicyMode, FanTempSource, SensorKind, SoftwareFanMode,
    SoftwareFanTracker, TempMixConfig, TempMixOp, fan_rule_key,
};
use opengear_core::fans::FanTarget;
use serde_json::Value;

/// Index of the pump channel, the only header the pump presets may be written to.
///
/// The pump is not always the first channel: on most boards `CPU_FAN` comes first and
/// `AIO_PUMP` sits further down, so the index has to be looked up by header, never assumed.
fn pump_channel_index(channels: &[opengear_core::cooling::FanChannelConfig]) -> Option<usize> {
    channels
        .iter()
        .position(|c| c.header == opengear_core::cooling::FanHeaderKind::AioPump)
}

pub(crate) fn parse_temp_source(s: &str) -> FanTempSource {
    match s {
        "Cpu" | "cpu" => FanTempSource::Cpu,
        "GpuLive" | "GpuEdge" | "gpu_edge" => FanTempSource::GpuEdge,
        "GpuHotspot" | "gpu_hotspot" => FanTempSource::GpuHotspot,
        "Nvme" | "nvme" => FanTempSource::Nvme,
        "MixCpuGpu" | "MaxCpuGpu" | "max_cpu_gpu" => FanTempSource::MaxCpuGpu,
        "AvgCpuGpu" | "avg_cpu_gpu" => FanTempSource::AvgCpuGpu,
        "MaxAll" | "max_all" => FanTempSource::MaxAll,
        "CustomMix" | "custom_mix" => FanTempSource::CustomMix,
        _ => FanTempSource::CpuBios,
    }
}

fn parse_temp_mix(mix: &Value) -> TempMixConfig {
    let op = match mix["op"].as_str().unwrap_or("Max") {
        "Avg" | "avg" => TempMixOp::Avg,
        "Delta" | "delta" => TempMixOp::Delta,
        _ => TempMixOp::Max,
    };
    let a = parse_sensor_kind(
        mix.get("a")
            .or_else(|| mix.get("sensor_a"))
            .and_then(|v| v.as_str())
            .unwrap_or("Cpu"),
    );
    let b = parse_sensor_kind(
        mix.get("b")
            .or_else(|| mix.get("sensor_b"))
            .and_then(|v| v.as_str())
            .unwrap_or("GpuEdge"),
    );
    TempMixConfig { op, a, b }
}

fn parse_curve_points(pts: &[Value], dst: &mut [CurvePoint; 8]) {
    for (i, item) in pts.iter().take(8).enumerate() {
        let t = item["temp_c"].as_u64().unwrap_or(50).clamp(20, 100) as u8;
        let d = item["duty_pct"].as_u64().unwrap_or(50).clamp(0, 100) as u8;
        dst[i] = CurvePoint {
            temp_c: t,
            duty_pct: d,
        };
    }
}

fn parse_sensor_kind(s: &str) -> SensorKind {
    match s {
        "GpuEdge" | "gpu_edge" => SensorKind::GpuEdge,
        "GpuHotspot" | "gpu_hotspot" => SensorKind::GpuHotspot,
        "Nvme" | "nvme" => SensorKind::Nvme,
        _ => SensorKind::Cpu,
    }
}

impl BackendEngine {
    pub(super) fn cooling_cmd(
        &mut self,
        cmd: &str,
        p: &Value,
    ) -> std::result::Result<Option<Value>, String> {
        let answer: CmdResult = match cmd {
            "device_curve_read" => {
                let device = p["device"].as_str().ok_or("device manquant")?.to_string();
                let st = self
                    .curve_states
                    .get(&device)
                    .ok_or_else(|| format!("Contrôleur de courbes introuvable : {device}"))?;
                if !st.available {
                    return Err(
                        "Droits Admin + interface BIOS WMI requis pour relire les courbes".into(),
                    );
                }
                let read = self
                    .curve_cooling_for_mut(&device)
                    .ok_or_else(|| format!("Contrôleur de courbes absent : {device}"))?
                    .read_firmware_curves()
                    .map_err(|e| e.to_string())?;
                if let Some(entry) = self.curve_states.get_mut(&device) {
                    entry.channels = read;
                }
                Ok(self.full_state_json())
            }
            "device_curve_set" => self.device_curve_set(p),
            "device_pump_preset" => {
                let device = p["device"].as_str().ok_or("device manquant")?.to_string();
                let preset = p["preset"].as_str().unwrap_or("default");
                // These curves are tuned for a pump (45 % floor): find the pump header by kind,
                // never assume channel 0.
                let to_apply = {
                    let st = self
                        .curve_states
                        .get_mut(&device)
                        .ok_or_else(|| format!("Contrôleur de courbes introuvable : {device}"))?;
                    let idx = pump_channel_index(&st.channels)
                        .ok_or("Aucun canal de pompe sur cette carte mère")?;
                    let ch = &mut st.channels[idx];
                    ch.policy = FanPolicyMode::Manual;
                    ch.curve =
                        opengear_core::cooling::FanChannelConfig::silent_loop3_preset(preset);
                    (st.is_admin && st.available).then(|| ch.clone())
                };
                if let Some(cfg) = to_apply
                    && let Some(fc) = self.curve_cooling_for_mut(&device)
                {
                    let _ = fc.apply_channel_curve(&cfg);
                }
                Ok(self.full_state_json())
            }
            "device_fan_rename" => {
                let device = p["device"].as_str().ok_or("device manquant")?;
                let fan = p["fan"].as_str().ok_or("fan manquant")?;
                self.rename_fan(device, fan, p["name"].as_str().unwrap_or(""))?;
                Ok(self.full_state_json())
            }
            "device_fan_refresh" => {
                let device = p["device"].as_str().ok_or("device manquant")?;
                self.refresh_device_fans(device)?;
                Ok(self.full_state_json())
            }
            "device_fan_set" => {
                let device = p["device"].as_str().ok_or("device manquant")?;
                let fan = p["fan"].as_str();
                let target: FanTarget =
                    serde_json::from_value(p["target"].clone()).map_err(|e| e.to_string())?;
                self.set_device_fan(device, fan, target)?;
                if let Some(fan_id) = fan {
                    let key = fan_rule_key(device, fan_id);
                    self.fans.trackers.remove(&key);
                    let prof = self.config.active_profile_mut();
                    match target {
                        FanTarget::Auto => {
                            prof.fan_rules.remove(&key);
                        }
                        FanTarget::Fixed(pct) => {
                            let entry = prof.fan_rules.entry(key).or_default();
                            entry.mode = SoftwareFanMode::Fixed;
                            entry.fixed_pct = pct;
                        }
                    }
                    self.persist_config();
                }
                Ok(self.full_state_json())
            }
            "device_fan_rule_set" => self.device_fan_rule_set(p),
            "device_fan_calibrate" => {
                if p["cancel"].as_bool() == Some(true) {
                    self.cancel_fan_calibration();
                    return Ok(Some(self.full_state_json()));
                }
                let device = p["device"].as_str().ok_or("device manquant")?;
                let fan = p["fan"].as_str().ok_or("fan manquant")?;
                self.start_fan_calibration(device, fan)?;
                Ok(self.full_state_json())
            }
            _ => return Ok(None),
        };
        answer.map(Some)
    }

    fn device_curve_set(&mut self, p: &Value) -> CmdResult {
        let device = p["device"].as_str().ok_or("device manquant")?.to_string();
        let idx = p["index"].as_u64().ok_or("index manquant")? as usize;
        let apply = p["apply"].as_bool().unwrap_or(false);
        let (cfg_to_apply, tracker_reset) = {
            let st = self
                .curve_states
                .get_mut(&device)
                .ok_or_else(|| format!("Contrôleur de courbes introuvable : {device}"))?;
            let ch = st.channels.get_mut(idx).ok_or("Canal PWM invalide")?;

            if let Some(pol) = p["policy"].as_str() {
                ch.policy = match pol {
                    "Silent" => FanPolicyMode::Silent,
                    "Standard" => FanPolicyMode::Standard,
                    "Turbo" => FanPolicyMode::Turbo,
                    "FullSpeed" => FanPolicyMode::FullSpeed,
                    _ => FanPolicyMode::Manual,
                };
            }
            if let Some(pts) = p["curve"].as_array() {
                parse_curve_points(pts, &mut ch.curve);
            }
            let mut reset = false;
            if let Some(src) = p["source"].as_str() {
                ch.source = parse_temp_source(src);
                reset = true;
            }
            if let Some(mix) = p.get("custom_mix").filter(|v| v.is_object()) {
                ch.custom_mix = Some(parse_temp_mix(mix));
                reset = true;
            } else if ch.source == FanTempSource::CustomMix && ch.custom_mix.is_none() {
                ch.custom_mix = Some(TempMixConfig::default());
            }
            if let Some(h) = p["hysteresis_c"].as_u64() {
                ch.hysteresis_c = (h as u8).min(12);
            }
            if let Some(sm) = p["smoothing_secs"].as_u64() {
                ch.smoothing_secs = (sm as u8).min(20);
            }
            let cfg = (apply && ch.source == FanTempSource::CpuBios).then(|| ch.clone());
            (cfg, reset)
        };
        if tracker_reset
            && let Some(st) = self.curve_states.get_mut(&device)
            && let Some(tr) = st.trackers.get_mut(idx)
        {
            tr.reset();
        }
        if let Some(cfg) = cfg_to_apply {
            self.curve_cooling_for_mut(&device)
                .ok_or_else(|| format!("Contrôleur de courbes absent : {device}"))?
                .apply_channel_curve(&cfg)
                .map_err(|e| e.to_string())?;
        }
        Ok(self.full_state_json())
    }

    fn device_fan_rule_set(&mut self, p: &Value) -> CmdResult {
        let device = p["device"].as_str().ok_or("device manquant")?.to_string();
        let fan = p["fan"].as_str().ok_or("fan manquant")?.to_string();
        let min_floor = {
            let dev = self
                .device_mut(&device)
                .ok_or_else(|| format!("Appareil introuvable : {device}"))?;
            let c = dev
                .cooling()
                .ok_or_else(|| format!("Ventilateurs non pilotables sur {device}"))?;
            c.fans()
                .into_iter()
                .find(|f| f.id == fan)
                .ok_or_else(|| format!("Ventilateur introuvable : {fan}"))?
                .min_pct
        };
        let key = fan_rule_key(&device, &fan);
        let mut rule = self
            .config
            .active_profile_mut()
            .fan_rules
            .get(&key)
            .cloned()
            .unwrap_or_default();
        if let Some(mode) = p["mode"].as_str() {
            rule.mode = match mode {
                "fixed" | "Fixed" => SoftwareFanMode::Fixed,
                "curve" | "Curve" => SoftwareFanMode::Curve,
                "mix" | "Mix" => SoftwareFanMode::Mix,
                _ => SoftwareFanMode::Auto,
            };
        }
        if let Some(pct) = p["fixed_pct"].as_u64() {
            rule.fixed_pct = (pct.min(100) as u8).max(min_floor);
        }
        if let Some(src) = p["source"].as_str() {
            rule.source = parse_temp_source(src);
        }
        if let Some(mix) = p.get("custom_mix").filter(|v| v.is_object()) {
            rule.custom_mix = Some(parse_temp_mix(mix));
        } else if rule.source == FanTempSource::CustomMix && rule.custom_mix.is_none() {
            rule.custom_mix = Some(TempMixConfig::default());
        }
        if let Some(pts) = p["curve"].as_array() {
            parse_curve_points(pts, &mut rule.curve);
        }
        if let Some(h) = p["hysteresis_c"].as_u64() {
            rule.hysteresis_c = (h as u8).min(12);
        }
        if let Some(sm) = p["smoothing_secs"].as_u64() {
            rule.smoothing_secs = (sm as u8).min(20);
        }
        if let Some(rp) = p["ramp_pct_per_sec"].as_u64() {
            rule.ramp_pct_per_sec = (rp as u8).min(100);
        }
        if let Some(src) = p["mix_source"].as_str() {
            rule.mix_source = parse_temp_source(src);
        }
        if let Some(mix) = p.get("mix_custom").filter(|v| v.is_object()) {
            rule.mix_custom = Some(parse_temp_mix(mix));
        } else if rule.mix_source == FanTempSource::CustomMix && rule.mix_custom.is_none() {
            rule.mix_custom = Some(TempMixConfig::default());
        }
        if let Some(pts) = p["mix_curve"].as_array() {
            parse_curve_points(pts, &mut rule.mix_curve);
        }
        if let Some(op) = p["mix_op"].as_str() {
            rule.mix_op = match op {
                "avg" | "Avg" => CurveMixOp::Avg,
                _ => CurveMixOp::Max,
            };
        }

        let mut tracker = SoftwareFanTracker::new();
        let target = match rule.mode {
            SoftwareFanMode::Auto => FanTarget::Auto,
            SoftwareFanMode::Fixed => FanTarget::Fixed(rule.fixed_pct.clamp(min_floor, 100)),
            SoftwareFanMode::Curve | SoftwareFanMode::Mix => {
                let readings = self.sensor_readings();
                let duty = tracker
                    .evaluate(&rule, min_floor, &readings, 0.0, 1)
                    .unwrap_or_else(|| min_floor.max(50));
                FanTarget::Fixed(duty)
            }
        };
        self.set_device_fan(&device, Some(&fan), target)?;
        if let FanTarget::Fixed(d) = target
            && rule.is_software_curve()
        {
            tracker.mark_applied(d);
            self.fans.trackers.insert(key.clone(), tracker);
        } else {
            self.fans.trackers.remove(&key);
        }

        {
            let prof = self.config.active_profile_mut();
            if rule.mode == SoftwareFanMode::Auto {
                prof.fan_rules.remove(&key);
            } else {
                prof.fan_rules.insert(key, rule);
            }
        }
        self.persist_config();
        Ok(self.full_state_json())
    }
}

#[cfg(test)]
mod tests {
    use super::super::profiles::{check_import_size, normalize_profile_name};
    use super::super::system::is_valid_power_guid;
    use super::*;
    use opengear_core::cooling::{FanChannelConfig, FanHeaderKind};

    /// Pump presets carry a 45 % floor: written to any other header they would drive a plain
    /// fan with a pump curve. The target is found by header, never by position.
    #[test]
    fn pump_presets_target_the_pump_header_wherever_it_sits() {
        let channels: Vec<FanChannelConfig> = [
            FanHeaderKind::CpuFan,
            FanHeaderKind::ChassisFan1,
            FanHeaderKind::AioPump,
            FanHeaderKind::ChassisFan2,
        ]
        .into_iter()
        .map(FanChannelConfig::default_for)
        .collect();
        let idx = pump_channel_index(&channels).expect("canal de pompe");
        assert_eq!(idx, 2);
        assert_eq!(channels[idx].header, FanHeaderKind::AioPump);
    }

    /// A board with no pump must refuse the preset rather than fall back to another header.
    #[test]
    fn a_board_without_a_pump_has_no_target() {
        let channels: Vec<FanChannelConfig> = [FanHeaderKind::CpuFan, FanHeaderKind::ChassisFan1]
            .into_iter()
            .map(FanChannelConfig::default_for)
            .collect();
        assert_eq!(pump_channel_index(&channels), None);
        assert_eq!(pump_channel_index(&[]), None);
    }

    #[test]
    fn legacy_temp_sources_map_cleanly_and_power_guids_are_validated() {
        assert_eq!(parse_temp_source("GpuLive"), FanTempSource::GpuEdge);
        assert_eq!(parse_temp_source("MixCpuGpu"), FanTempSource::MaxCpuGpu);
        assert_eq!(parse_temp_source("GpuHotspot"), FanTempSource::GpuHotspot);

        assert!(is_valid_power_guid("381b4222-f694-41f0-9685-ff5bb260df2e"));
        assert!(!is_valid_power_guid("not-a-guid"));
        assert!(check_import_size("ok").is_ok());
        assert!(check_import_size(&"x".repeat(2 * 1024 * 1024 + 1)).is_err());
        assert_eq!(normalize_profile_name("  FPS  ").unwrap(), "FPS");
        assert!(normalize_profile_name("   ").is_err());
    }
}
