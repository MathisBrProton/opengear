//! Systematic in-process IPC & driver capability endpoint self-test suite.
//!
//! Runs both under `cargo test` and during live `opengear selftest` / UI auto-test audits using a
//! disposable temp config path and mock driver devices so zero hardware flash, live user profiles,
//! or OS input hooks are disturbed while every command handler branch, schema field, validation
//! path, and lighting/cooling invariant is verified and logged to `opengear.log`.

use super::backend::BackendEngine;
use opengear_core::audio::{EqInfo, EqPresetInfo, Equalizer};
use opengear_core::cooling::{FanChannelConfig, FanHeaderKind};
use opengear_core::driver::{
    ChoiceOption, Connection, Control, Device, DeviceInfo, DeviceKind, DeviceSpec, DeviceStatus,
    Driver, Section, Setting, Value as DriverValue, setting_ids,
};
use opengear_core::fans::{Cooling, CurveCooling, FanInfo, FanTarget};
use opengear_core::lighting::{
    EffectParams, EffectRequest, HardwareEffect, Led, Lighting, Zone, ZoneKind,
};
use opengear_core::onboard::{
    OnboardBackupEntry, OnboardButtonBinding, OnboardMacroStep, OnboardMemory, OnboardMemoryInfo,
    OnboardProfilePatch, OnboardProfileSummary,
};
use opengear_core::pointer::{PointerDevice, PointerDpiInfo};
use opengear_core::{AppConfig, Rgb};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tracing::{error, info};

#[derive(Debug, Clone)]
pub(crate) struct EndpointCheckResult {
    pub name: String,
    pub passed: bool,
    pub detail: String,
    pub elapsed_ms: u128,
}

#[derive(Default)]
struct MockDevState {
    frames: Vec<Vec<Rgb>>,
    hw_applied: Vec<EffectRequest>,
    released: usize,
    fan_targets: Vec<(Option<String>, FanTarget)>,
    fan_restored: usize,
    fan_overridden: bool,
    polling_choice: String,
    winlock: bool,
    brightness: f64,
    ch1_leds: u16,
}

struct MockAuditDriver {
    id: String,
    state: Arc<Mutex<MockDevState>>,
    periph_id: String,
    periph_state: Arc<Mutex<MockPeriphState>>,
}

impl Driver for MockAuditDriver {
    fn name(&self) -> &'static str {
        "mock_audit"
    }

    fn discover(&self) -> Vec<Box<dyn Device>> {
        vec![
            Box::new(MockFullDevice {
                id: self.id.clone(),
                state: Arc::clone(&self.state),
            }),
            Box::new(MockPeriphDevice {
                id: self.periph_id.clone(),
                state: Arc::clone(&self.periph_state),
            }),
        ]
    }
}

struct MockExpDriver;

impl Driver for MockExpDriver {
    fn name(&self) -> &'static str {
        "mock_exp"
    }

    fn experimental(&self) -> bool {
        true
    }

    fn discover(&self) -> Vec<Box<dyn Device>> {
        Vec::new()
    }
}

struct MockFullDevice {
    id: String,
    state: Arc<Mutex<MockDevState>>,
}

impl MockFullDevice {
    fn build(id: &str) -> (Box<dyn Device>, Arc<Mutex<MockDevState>>) {
        let state = Arc::new(Mutex::new(MockDevState {
            polling_choice: "1000".into(),
            winlock: false,
            brightness: 80.0,
            ch1_leds: 8,
            ..Default::default()
        }));
        (
            Box::new(Self {
                id: id.to_string(),
                state: Arc::clone(&state),
            }),
            state,
        )
    }
}

impl Device for MockFullDevice {
    fn info(&self) -> DeviceInfo {
        DeviceInfo {
            id: self.id.clone(),
            vendor: "Audit".into(),
            model: "Mock Periph".into(),
            kind: DeviceKind::Motherboard,
            connection: Connection::Usb,
            firmware: Some("1.0.0".into()),
        }
    }

    fn status(&self) -> DeviceStatus {
        DeviceStatus {
            battery_pct: Some(75),
            ..Default::default()
        }
    }

    fn settings(&self) -> Vec<Setting> {
        let st = self.state.lock().unwrap();
        vec![
            Setting::choice(
                setting_ids::POLLING_RATE,
                "Fréquence",
                Section::Input,
                vec![
                    ChoiceOption::new("1000", "1000 Hz"),
                    ChoiceOption::new("4000", "4000 Hz"),
                ],
                &st.polling_choice,
            ),
            Setting::toggle(
                setting_ids::WIN_LOCK,
                "Verrou Windows",
                Section::Input,
                st.winlock,
            ),
            Setting::slider(
                setting_ids::HW_BRIGHTNESS,
                "Luminosité",
                Section::Lighting,
                (0.0, 100.0, 5.0),
                "%",
                st.brightness,
            ),
        ]
    }

    fn apply_setting(&mut self, id: &str, value: &DriverValue) -> anyhow::Result<()> {
        let mut st = self.state.lock().unwrap();
        match (id, value) {
            (setting_ids::POLLING_RATE, DriverValue::Text(v)) => st.polling_choice = v.clone(),
            (setting_ids::WIN_LOCK, DriverValue::Bool(v)) => st.winlock = *v,
            (setting_ids::HW_BRIGHTNESS, DriverValue::Number(v)) => st.brightness = *v,
            _ => anyhow::bail!("Réglage inconnu : {id}"),
        }
        Ok(())
    }

    fn lighting(&mut self) -> Option<&mut dyn Lighting> {
        Some(self)
    }

    fn cooling(&mut self) -> Option<&mut dyn Cooling> {
        Some(self)
    }
}

impl Lighting for MockFullDevice {
    fn zones(&self) -> Vec<Zone> {
        let ch1_n = self.state.lock().unwrap().ch1_leds.clamp(1, 60) as usize;
        vec![
            Zone {
                id: "ch_0".into(),
                name: "Zone A".into(),
                kind: ZoneKind::Single,
                leds: (0..4)
                    .map(|i| Led::at(format!("Logo {i}"), i as f32 / 3.0, 0.2))
                    .collect(),
                resizable: None,
            },
            Zone {
                id: "ch_1".into(),
                name: "Zone B".into(),
                kind: ZoneKind::Linear,
                leds: (0..ch1_n)
                    .map(|i| {
                        let nx = if ch1_n <= 1 {
                            0.5
                        } else {
                            i as f32 / (ch1_n - 1) as f32
                        };
                        Led::at(format!("Strip {i}"), nx, 0.8)
                    })
                    .collect(),
                resizable: Some((1, 60)),
            },
        ]
    }

    fn resize_zone(&mut self, zone_id: &str, led_count: u16) -> anyhow::Result<()> {
        if zone_id != "ch_1" {
            anyhow::bail!("Zone {zone_id} non redimensionnable");
        }
        self.state.lock().unwrap().ch1_leds = led_count.clamp(1, 60);
        Ok(())
    }

    fn hardware_effects(&self) -> Vec<HardwareEffect> {
        vec![
            HardwareEffect {
                id: "Static".into(),
                label: "Statique".into(),
                params: EffectParams {
                    colors: (1, 1),
                    speed: None,
                    brightness: None,
                    direction: false,
                    savable: true,
                },
                zones: vec!["ch_0".into(), "ch_1".into()],
            },
            HardwareEffect {
                id: "Off".into(),
                label: "Éteint".into(),
                params: EffectParams::default(),
                zones: vec!["ch_0".into(), "ch_1".into()],
            },
        ]
    }

    fn set_frame(&mut self, colors: &[Rgb]) -> anyhow::Result<()> {
        self.state.lock().unwrap().frames.push(colors.to_vec());
        Ok(())
    }

    fn apply_hardware_effect(&mut self, req: &EffectRequest) -> anyhow::Result<()> {
        self.state.lock().unwrap().hw_applied.push(req.clone());
        Ok(())
    }

    fn release(&mut self) -> anyhow::Result<()> {
        self.state.lock().unwrap().released += 1;
        Ok(())
    }
}

impl Cooling for MockFullDevice {
    fn fans(&self) -> Vec<FanInfo> {
        vec![FanInfo {
            id: "fan_0".into(),
            name: "Ventilateur Test".into(),
            rpm: Some(1200),
            max_rpm: Some(2400),
            min_pct: 25,
            manual_pct: self.state.lock().unwrap().fan_overridden.then_some(50),
        }]
    }

    fn set_fan(&mut self, fan: Option<&str>, target: FanTarget) -> anyhow::Result<()> {
        let mut st = self.state.lock().unwrap();
        if let Some(id) = fan
            && id != "fan_0"
        {
            anyhow::bail!("Ventilateur inconnu : {id}");
        }
        st.fan_overridden = matches!(target, FanTarget::Fixed(_));
        st.fan_targets.push((fan.map(str::to_string), target));
        Ok(())
    }

    fn restore_firmware_control(&mut self) -> anyhow::Result<()> {
        let mut st = self.state.lock().unwrap();
        st.fan_overridden = false;
        st.fan_restored += 1;
        Ok(())
    }

    fn overridden(&self) -> bool {
        self.state.lock().unwrap().fan_overridden
    }
}

#[derive(Default)]
struct MockPeriphState {
    dpi_x: u16,
    dpi_y: u16,
    lod: String,
    stages: Vec<u16>,
    active_stage: usize,
    eq_gains: Vec<i8>,
    active_profile: u16,
    flashed_profiles: usize,
    flashed_macros: usize,
    restored_backup: Option<String>,
    reloaded: usize,
    curves: Vec<FanChannelConfig>,
    applied_curves: usize,
}

struct MockPeriphDevice {
    id: String,
    state: Arc<Mutex<MockPeriphState>>,
}

impl MockPeriphDevice {
    fn build(id: &str) -> (Box<dyn Device>, Arc<Mutex<MockPeriphState>>) {
        let state = Arc::new(Mutex::new(MockPeriphState {
            dpi_x: 800,
            dpi_y: 800,
            lod: "Medium".into(),
            stages: vec![400, 800, 1600],
            active_stage: 1,
            eq_gains: vec![0, 0, 0, 0, 0],
            active_profile: 1,
            curves: FanHeaderKind::ALL
                .iter()
                .map(|&h| FanChannelConfig::default_for(h))
                .collect(),
            ..Default::default()
        }));
        (
            Box::new(Self {
                id: id.to_string(),
                state: Arc::clone(&state),
            }),
            state,
        )
    }
}

impl Device for MockPeriphDevice {
    fn info(&self) -> DeviceInfo {
        DeviceInfo {
            id: self.id.clone(),
            vendor: "Audit".into(),
            model: "Mock Capability Mouse".into(),
            kind: DeviceKind::Mouse,
            connection: Connection::Wireless,
            firmware: Some("2.0.0".into()),
        }
    }

    fn specs(&self) -> Vec<DeviceSpec> {
        vec![DeviceSpec::expert("Protocole", "Audit Trait Mock", true)]
    }

    fn fan_curves(&mut self) -> Option<&mut dyn CurveCooling> {
        Some(self)
    }

    fn pointer(&mut self) -> Option<&mut dyn PointerDevice> {
        Some(self)
    }

    fn equalizer(&mut self) -> Option<&mut dyn Equalizer> {
        Some(self)
    }

    fn onboard(&mut self) -> Option<&mut dyn OnboardMemory> {
        Some(self)
    }
}

impl Cooling for MockPeriphDevice {
    fn fans(&self) -> Vec<FanInfo> {
        Vec::new()
    }
    fn set_fan(&mut self, _fan: Option<&str>, _target: FanTarget) -> anyhow::Result<()> {
        Ok(())
    }
    fn restore_firmware_control(&mut self) -> anyhow::Result<()> {
        Ok(())
    }
    fn overridden(&self) -> bool {
        false
    }
}

impl CurveCooling for MockPeriphDevice {
    fn curve_channels(&self) -> Vec<FanChannelConfig> {
        self.state.lock().unwrap().curves.clone()
    }

    fn read_firmware_curves(&mut self) -> anyhow::Result<Vec<FanChannelConfig>> {
        Ok(self.state.lock().unwrap().curves.clone())
    }

    fn apply_channel_curve(&mut self, cfg: &FanChannelConfig) -> anyhow::Result<()> {
        let mut st = self.state.lock().unwrap();
        st.applied_curves += 1;
        if let Some(slot) = st.curves.iter_mut().find(|c| c.header == cfg.header) {
            *slot = cfg.clone();
        }
        Ok(())
    }

    fn cooling_diagnostic(&self) -> (bool, String) {
        (true, "Mock CurveCooling actif".into())
    }
}

impl PointerDevice for MockPeriphDevice {
    fn pointer_info(&self) -> Option<PointerDpiInfo> {
        let st = self.state.lock().unwrap();
        Some(PointerDpiInfo {
            dpi_x: st.dpi_x,
            dpi_y: st.dpi_y,
            min_dpi: 100,
            max_dpi: 25600,
            step_dpi: 50,
            independent_xy: true,
            supports_lod: true,
            lod: Some(st.lod.clone()),
            stages: st.stages.clone(),
            active_stage: Some(st.active_stage),
            report_rate_hz: Some(1000),
            supported_rates_hz: vec![125, 250, 500, 1000],
        })
    }

    fn set_dpi(&mut self, x: u16, y: Option<u16>) -> anyhow::Result<()> {
        self.set_dpi_with_lod(x, y, None)
    }

    fn set_dpi_with_lod(
        &mut self,
        x: u16,
        y: Option<u16>,
        lod: Option<&str>,
    ) -> anyhow::Result<()> {
        let mut st = self.state.lock().unwrap();
        st.dpi_x = x;
        st.dpi_y = y.unwrap_or(x);
        if let Some(l) = lod {
            st.lod = l.to_string();
        }
        Ok(())
    }

    fn set_dpi_stage(&mut self, stage: usize, dpi: u16) -> anyhow::Result<()> {
        let mut st = self.state.lock().unwrap();
        let slot = st
            .stages
            .get_mut(stage)
            .ok_or_else(|| anyhow::anyhow!("Palier invalide"))?;
        *slot = dpi;
        Ok(())
    }

    fn set_active_dpi_stage(&mut self, stage: usize) -> anyhow::Result<()> {
        let mut st = self.state.lock().unwrap();
        if stage >= st.stages.len() {
            anyhow::bail!("Palier invalide");
        }
        st.active_stage = stage;
        Ok(())
    }
}

impl Equalizer for MockPeriphDevice {
    fn eq_info(&self) -> Option<EqInfo> {
        Some(EqInfo {
            band_count: 5,
            min_db: -12,
            max_db: 12,
            frequencies_hz: vec![80, 240, 750, 2200, 6600],
            gains_db: self.state.lock().unwrap().eq_gains.clone(),
            presets: vec![
                EqPresetInfo {
                    id: "flat".into(),
                    name: "Plat".into(),
                    gains_db: vec![0, 0, 0, 0, 0],
                },
                EqPresetInfo {
                    id: "fps".into(),
                    name: "FPS".into(),
                    gains_db: vec![-2, 0, 2, 4, 3],
                },
            ],
        })
    }

    fn set_eq_gains(&mut self, gains_db: &[i8]) -> anyhow::Result<()> {
        self.state.lock().unwrap().eq_gains = gains_db.to_vec();
        Ok(())
    }
}

impl OnboardMemory for MockPeriphDevice {
    fn onboard_info(&self) -> Option<OnboardMemoryInfo> {
        let st = self.state.lock().unwrap();
        Some(OnboardMemoryInfo {
            mode: Some("onboard".into()),
            mode_label: Some("Mémoire souris".into()),
            profile_count: 1,
            button_count: 5,
            active_profile: st.active_profile,
            active_dpi_index: st.active_stage as u8,
            writable: true,
            macros_supported: true,
        })
    }

    fn onboard_profiles(&self) -> Vec<OnboardProfileSummary> {
        let st = self.state.lock().unwrap();
        vec![OnboardProfileSummary {
            slot: 1,
            name: "Profil 1".into(),
            active: st.active_profile == 1,
            dpi_stages: st.stages.clone(),
            default_dpi_idx: Some(1),
            report_rate_hz: Some(1000),
            editable: true,
            sector_addr: Some("0x0100".into()),
            from_rom: false,
            crc_valid: Some(true),
            buttons: vec![OnboardButtonBinding {
                hex: "80010001".into(),
                label: "Clic gauche".into(),
            }],
        }]
    }

    fn button_presets(&self) -> Vec<OnboardButtonBinding> {
        vec![OnboardButtonBinding {
            hex: "80010001".into(),
            label: "Clic gauche".into(),
        }]
    }

    fn set_active_onboard_profile(&mut self, slot: u16) -> anyhow::Result<()> {
        self.state.lock().unwrap().active_profile = slot;
        Ok(())
    }

    fn reload_onboard_profiles(&mut self) -> anyhow::Result<()> {
        self.state.lock().unwrap().reloaded += 1;
        Ok(())
    }

    fn write_onboard_profile(
        &mut self,
        _slot_index: usize,
        _patch: &OnboardProfilePatch,
    ) -> anyhow::Result<()> {
        self.state.lock().unwrap().flashed_profiles += 1;
        Ok(())
    }

    fn write_onboard_macro(
        &mut self,
        _profile_index: usize,
        _button_index: usize,
        _steps: &[OnboardMacroStep],
    ) -> anyhow::Result<()> {
        self.state.lock().unwrap().flashed_macros += 1;
        Ok(())
    }

    fn onboard_backups(&self) -> Vec<OnboardBackupEntry> {
        vec![OnboardBackupEntry {
            file: "mock_backup.bin".into(),
            tag: "profile".into(),
            sector_hex: "0x0100".into(),
            size: 256,
            created_ms: 1_700_000_000_000,
        }]
    }

    fn restore_onboard_backup(&mut self, file: &str) -> anyhow::Result<String> {
        self.state.lock().unwrap().restored_backup = Some(file.to_string());
        Ok(format!("Sauvegarde {file} restaurée"))
    }
}

fn check<F>(results: &mut Vec<EndpointCheckResult>, name: &str, f: F)
where
    F: FnOnce() -> Result<String, String>,
{
    let t0 = Instant::now();
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    let elapsed_ms = t0.elapsed().as_millis();
    let (passed, detail) = match res {
        Ok(Ok(msg)) => {
            info!(endpoint = name, elapsed_ms, detail = %msg, "Endpoint auto-test PASS");
            (true, msg)
        }
        Ok(Err(err)) => {
            error!(endpoint = name, elapsed_ms, error = %err, "Endpoint auto-test FAIL");
            (false, err)
        }
        Err(_) => {
            error!(endpoint = name, elapsed_ms, "Endpoint auto-test PANIC");
            (false, "Panique Rust interceptée".into())
        }
    };
    results.push(EndpointCheckResult {
        name: name.to_string(),
        passed,
        detail,
        elapsed_ms,
    });
}

fn cmd_ok(eng: &mut BackendEngine, cmd: &str, payload: Value) -> Result<Value, String> {
    eng.handle_cmd(cmd, &payload, None)
        .map_err(|e| format!("{cmd} -> {e}"))
}

fn cmd_err(eng: &mut BackendEngine, cmd: &str, payload: Value) -> Result<String, String> {
    match eng.handle_cmd(cmd, &payload, None) {
        Ok(_) => Err(format!("{cmd} aurait dû échouer mais a réussi")),
        Err(e) => Ok(e),
    }
}

/// Run the full IPC endpoint audit inside a disposable temp workspace (`%TEMP%`) and return every
/// endpoint result with latency and detail. Safe to call in production `selftest` and unit tests.
pub(crate) fn run_all_endpoint_checks() -> Vec<EndpointCheckResult> {
    let mut results = Vec::new();
    let temp_cfg = std::env::temp_dir().join(format!(
        "opengear_endpoint_audit_{}_{}.toml",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    ));
    let (mock_dev, mock_state) = MockFullDevice::build("audit:mock_0");
    let (periph_dev, periph_state) = MockPeriphDevice::build("audit:mock_periph");
    let mut eng = BackendEngine::new_headless(
        temp_cfg.clone(),
        AppConfig::default(),
        vec![mock_dev, periph_dev],
    );
    eng.drivers.push(Box::new(MockAuditDriver {
        id: "audit:mock_0".into(),
        state: Arc::clone(&mock_state),
        periph_id: "audit:mock_periph".into(),
        periph_state: Arc::clone(&periph_state),
    }));
    eng.drivers.push(Box::new(MockExpDriver));

    // Validate mock setting descriptor consistency cleanly.
    check(&mut results, "driver_settings_contract", || {
        for d in &eng.driver_devices {
            for s in d.settings() {
                if let Control::Slider { min, max, .. } = s.control
                    && let DriverValue::Number(v) = s.value
                    && (v < min || v > max)
                {
                    return Err(format!("{} hors bornes [{min}, {max}]: {v}", s.id));
                }
            }
        }
        Ok("Descripteurs settings valides".into())
    });

    // 1. Read-only / Query IPC endpoints
    check(&mut results, "get_state", || {
        let st = cmd_ok(&mut eng, "get_state", json!({}))?;
        for key in [
            "static_info",
            "app_version",
            "config",
            "devices",
            "device_list",
            "telemetry",
            "keyboard",
            "power_plans",
            "experimental_drivers",
        ] {
            if st.get(key).is_none() {
                return Err(format!("Champ manquant dans get_state : {key}"));
            }
        }
        if st.get("cooling").is_some() {
            return Err("Champ hérité cooling encore présent dans get_state".into());
        }
        let periph_has_curves = st["device_list"]
            .as_array()
            .and_then(|arr| arr.iter().find(|d| d["info"]["id"] == "audit:mock_periph"))
            .and_then(|d| d.get("curves"))
            .is_some_and(|c| c.is_object() && c["channels"].is_array());
        if !periph_has_curves {
            return Err("device_list[audit:mock_periph].curves manquant".into());
        }
        if st["config"]["profiles"].is_null() || st["config"]["active_profile"].is_null() {
            return Err("config.profiles ou config.active_profile absent".into());
        }
        if st["config"]["fan_calibrations"].is_null()
            || st["config"]["profile"]["fan_rules"].is_null()
        {
            return Err("config.fan_calibrations ou config.profile.fan_rules absent".into());
        }
        Ok("Schéma complet présent".into())
    });

    for read_cmd in [
        "get_diagnostics",
        "get_diagnostic_report",
        "input_socd_live",
        "device_list_backups",
        "scan_hid",
    ] {
        check(&mut results, read_cmd, || {
            let v = cmd_ok(&mut eng, read_cmd, json!({}))?;
            Ok(format!("JSON OK ({} octets)", v.to_string().len()))
        });
    }

    // 2. Unified Device Settings / Fan / Experimental Driver / Save
    check(&mut results, "device_set + errors", || {
        cmd_ok(
            &mut eng,
            "device_set",
            json!({ "device": "audit:mock_0", "setting": setting_ids::POLLING_RATE, "value": "4000" }),
        )?;
        cmd_ok(
            &mut eng,
            "device_set",
            json!({ "device": "audit:mock_0", "setting": setting_ids::WIN_LOCK, "value": true }),
        )?;
        cmd_ok(
            &mut eng,
            "device_set",
            json!({ "device": "audit:mock_0", "setting": setting_ids::HW_BRIGHTNESS, "value": 45.0 }),
        )?;
        cmd_err(
            &mut eng,
            "device_set",
            json!({ "device": "audit:unknown", "setting": "x", "value": true }),
        )?;
        cmd_err(
            &mut eng,
            "device_set",
            json!({ "device": "audit:mock_0", "setting": "unknown_setting", "value": true }),
        )?;
        let st = mock_state.lock().unwrap();
        if st.polling_choice != "4000" || !st.winlock || (st.brightness - 45.0).abs() > 0.01 {
            return Err("État interne device_set incohérent".into());
        }
        Ok("Toggle/Slider/Choice + rejet erreurs OK".into())
    });

    check(&mut results, "device_fan_set + floor_guard", || {
        // Values below min_pct (25%) must be clamped up to the safety floor.
        cmd_ok(
            &mut eng,
            "device_fan_set",
            json!({ "device": "audit:mock_0", "fan": "fan_0", "target": 10 }),
        )?;
        cmd_ok(
            &mut eng,
            "device_fan_set",
            json!({ "device": "audit:mock_0", "fan": "fan_0", "target": "auto" }),
        )?;
        cmd_err(
            &mut eng,
            "device_fan_set",
            json!({ "device": "audit:missing", "target": "auto" }),
        )?;
        cmd_ok(
            &mut eng,
            "device_fan_refresh",
            json!({ "device": "audit:mock_0" }),
        )?;
        cmd_err(
            &mut eng,
            "device_fan_refresh",
            json!({ "device": "audit:missing" }),
        )?;
        let st = mock_state.lock().unwrap();
        if st.fan_targets.first().map(|t| t.1) != Some(FanTarget::Fixed(25)) {
            return Err(format!("Plancher non appliqué : {:?}", st.fan_targets));
        }
        drop(st);

        // Universal software fan rules: Fixed, Curve, Mix, and Auto + Calibration start/cancel.
        eng.last_tel.gpu.edge_temp_c = Some(60.0);
        cmd_ok(
            &mut eng,
            "device_fan_rule_set",
            json!({
                "device": "audit:mock_0",
                "fan": "fan_0",
                "mode": "fixed",
                "fixed_pct": 12
            }),
        )?;
        let st_fixed = cmd_ok(
            &mut eng,
            "device_fan_rule_set",
            json!({
                "device": "audit:mock_0",
                "fan": "fan_0",
                "mode": "mix",
                "source": "GpuEdge",
                "mix_source": "GpuEdge",
                "mix_op": "max",
                "hysteresis_c": 2,
                "smoothing_secs": 0,
                "ramp_pct_per_sec": 0,
                "curve": [
                    { "temp_c": 30, "duty_pct": 30 }, { "temp_c": 40, "duty_pct": 40 },
                    { "temp_c": 50, "duty_pct": 50 }, { "temp_c": 60, "duty_pct": 55 },
                    { "temp_c": 70, "duty_pct": 70 }, { "temp_c": 80, "duty_pct": 85 },
                    { "temp_c": 88, "duty_pct": 95 }, { "temp_c": 95, "duty_pct": 100 }
                ],
                "mix_curve": [
                    { "temp_c": 30, "duty_pct": 30 }, { "temp_c": 40, "duty_pct": 40 },
                    { "temp_c": 50, "duty_pct": 60 }, { "temp_c": 60, "duty_pct": 75 },
                    { "temp_c": 70, "duty_pct": 85 }, { "temp_c": 80, "duty_pct": 95 },
                    { "temp_c": 88, "duty_pct": 100 }, { "temp_c": 95, "duty_pct": 100 }
                ]
            }),
        )?;
        if st_fixed["config"]["profile"]["fan_rules"]["audit:mock_0::fan_0"]["mode"] != "mix" {
            return Err("fan_rules mix non enregistré".into());
        }
        let st_cal = cmd_ok(
            &mut eng,
            "device_fan_calibrate",
            json!({ "device": "audit:mock_0", "fan": "fan_0" }),
        )?;
        if st_cal["system_prefs"]["fan_calibration_active"].is_null() {
            return Err("fan_calibration_active absent après démarrage".into());
        }
        cmd_err(
            &mut eng,
            "device_fan_calibrate",
            json!({ "device": "audit:mock_0", "fan": "fan_0" }),
        )?;
        let st_cancel = cmd_ok(&mut eng, "device_fan_calibrate", json!({ "cancel": true }))?;
        if !st_cancel["system_prefs"]["fan_calibration_active"].is_null() {
            return Err("fan_calibration_active non effacé après annulation".into());
        }
        cmd_ok(
            &mut eng,
            "device_fan_rule_set",
            json!({ "device": "audit:mock_0", "fan": "fan_0", "mode": "auto" }),
        )?;
        cmd_err(
            &mut eng,
            "device_fan_rule_set",
            json!({ "device": "audit:mock_0", "fan": "missing_fan", "mode": "auto" }),
        )?;

        let st = mock_state.lock().unwrap();
        // Fixed(12) clamped to 25 %, Mix(GpuEdge=60 C) picked max(55, 75) = 75 %.
        if !st
            .fan_targets
            .iter()
            .any(|(_, t)| *t == FanTarget::Fixed(75))
        {
            return Err(format!("Règle Mix 75% attendue dans {:?}", st.fan_targets));
        }
        Ok("PWM plancher (10->25%) + règles Mix/Auto + Calibration + rejet inconnu OK".into())
    });

    check(
        &mut results,
        "device_set_dpi + device_set_eq + device_onboard (trait contracts)",
        || {
            cmd_err(
                &mut eng,
                "device_set_dpi",
                json!({ "device_id": "audit:mock_0", "x": 800 }),
            )?;
            cmd_err(
                &mut eng,
                "device_set_eq",
                json!({ "device_id": "audit:mock_0", "gains": [0, 0, 0, 0, 0] }),
            )?;
            cmd_ok(
                &mut eng,
                "device_set_dpi",
                json!({ "device_id": "audit:mock_periph", "x": 1600, "y": 1200, "lod": "High" }),
            )?;
            cmd_ok(
                &mut eng,
                "device_set_dpi_stage",
                json!({ "device_id": "audit:mock_periph", "stage": 0, "dpi": 600 }),
            )?;
            cmd_ok(
                &mut eng,
                "device_set_active_dpi_stage",
                json!({ "device_id": "audit:mock_periph", "stage": 2 }),
            )?;
            cmd_ok(
                &mut eng,
                "device_set_eq",
                json!({ "device_id": "audit:mock_periph", "preset": "fps" }),
            )?;
            cmd_ok(
                &mut eng,
                "device_set_eq",
                json!({ "device_id": "audit:mock_periph", "gains": [1, 2, -1, 0, 3] }),
            )?;
            cmd_ok(
                &mut eng,
                "device_onboard_activate",
                json!({ "device_id": "audit:mock_periph", "slot": 2 }),
            )?;
            cmd_ok(
                &mut eng,
                "device_onboard_reload",
                json!({ "device_id": "audit:mock_periph" }),
            )?;
            cmd_ok(
                &mut eng,
                "device_onboard_flash_profile",
                json!({ "device_id": "audit:mock_periph", "index": 0, "report_rate_hz": 1000 }),
            )?;
            cmd_ok(
                &mut eng,
                "device_onboard_flash_macro",
                json!({ "device_id": "audit:mock_periph", "profile_index": 0, "button_index": 3, "steps": [{ "kind": "delay", "value": 10 }] }),
            )?;
            cmd_ok(
                &mut eng,
                "device_restore_backup",
                json!({ "device_id": "audit:mock_periph", "file": "mock_backup.bin" }),
            )?;
            let st = periph_state.lock().unwrap();
            if st.dpi_x != 1600
                || st.dpi_y != 1200
                || st.lod != "High"
                || st.stages[0] != 600
                || st.active_stage != 2
                || st.eq_gains != vec![1, 2, -1, 0, 3]
                || st.active_profile != 2
                || st.reloaded != 1
                || st.flashed_profiles != 1
                || st.flashed_macros != 1
                || st.restored_backup.as_deref() != Some("mock_backup.bin")
            {
                return Err("État interne MockPeriphDevice incohérent".into());
            }
            Ok("PointerDevice + Equalizer + OnboardMemory + Error rejections OK".into())
        },
    );

    check(
        &mut results,
        "set_experimental_driver + config sauvegardée",
        || {
            cmd_ok(
                &mut eng,
                "set_experimental_driver",
                json!({ "name": "mock_exp", "enabled": true }),
            )?;
            cmd_ok(
                &mut eng,
                "set_experimental_driver",
                json!({ "name": "mock_exp", "enabled": false }),
            )?;
            cmd_err(
                &mut eng,
                "set_experimental_driver",
                json!({ "name": "unknown_driver", "enabled": true }),
            )?;
            cmd_ok(&mut eng, "reconnect_all", json!({}))?;
            let (reloaded, warn) = AppConfig::load_or_recover(&temp_cfg);
            if warn.is_some() || reloaded.profiles.is_empty() {
                return Err(format!("Rechargement TOML défaillant : {warn:?}"));
            }
            Ok("Config persistée et rechargée proprement".into())
        },
    );

    // 3. Profiles, Presets, Undo
    check(
        &mut results,
        "profiles (create/switch/export/import/apps)",
        || {
            cmd_ok(&mut eng, "create_profile", json!({ "name": "AuditProfil" }))?;
            cmd_ok(&mut eng, "switch_profile", json!({ "name": "AuditProfil" }))?;
            cmd_ok(
                &mut eng,
                "profile_set_linked_apps",
                json!({ "apps": ["Notepad.exe", " "] }),
            )?;
            let exported = cmd_ok(&mut eng, "profile_export_json", json!({}))?;
            let raw = exported["json"]
                .as_str()
                .ok_or("profile_export_json sans champ json")?
                .to_string();
            cmd_ok(&mut eng, "profile_import_json", json!({ "json": raw }))?;
            cmd_err(&mut eng, "profile_import_json", json!({ "json": "{" }))?;
            cmd_err(
                &mut eng,
                "profile_import_json",
                json!({ "json": serde_json::json!({ "name": "   " }).to_string() }),
            )?;
            let prof = eng.config.active_profile_mut();
            if prof.linked_apps != vec!["notepad.exe".to_string()] {
                return Err("linked_apps non normalisé".into());
            }

            // Same name in another case: refused, on creation as on renaming.
            cmd_err(&mut eng, "create_profile", json!({ "name": "auditPROFIL" }))?;
            cmd_ok(
                &mut eng,
                "create_profile",
                json!({ "name": "Copie", "from": "AuditProfil" }),
            )?;
            if !eng.config.active_profile_mut().linked_apps.is_empty() {
                return Err("la copie reprend les programmes liés".into());
            }
            cmd_err(
                &mut eng,
                "rename_profile",
                json!({ "name": "Copie", "new_name": "AuditProfil" }),
            )?;
            cmd_ok(
                &mut eng,
                "rename_profile",
                json!({ "name": "Copie", "new_name": "Copie 2" }),
            )?;
            if eng.config.active_profile != "Copie 2" || eng.manual_profile_name != "Copie 2" {
                return Err("profil actif perdu au renommage".into());
            }
            // Linking a program moves it: two profiles never claim the same one.
            cmd_ok(
                &mut eng,
                "profile_set_linked_apps",
                json!({ "profile": "Copie 2", "apps": ["notepad.exe"] }),
            )?;
            let owners = |eng: &BackendEngine| {
                eng.config
                    .profiles
                    .iter()
                    .filter(|pr| pr.linked_apps.iter().any(|a| a == "notepad.exe"))
                    .map(|pr| pr.name.clone())
                    .collect::<Vec<_>>()
            };
            if owners(&eng) != ["Copie 2"] {
                return Err(format!("programme lié à {:?}", owners(&eng)));
            }
            let count = eng.config.profiles.len();
            cmd_ok(&mut eng, "delete_profile", json!({ "name": "Copie 2" }))?;
            if eng.config.profiles.len() != count - 1
                || eng.config.active_profile == "Copie 2"
                || eng.manual_profile_name == "Copie 2"
            {
                return Err("profil supprimé encore référencé".into());
            }
            cmd_err(&mut eng, "delete_profile", json!({ "name": "Copie 2" }))?;
            cmd_ok(&mut eng, "undo_last", json!({}))?;
            if eng.config.active_profile != "Copie 2" {
                return Err("suppression de profil non annulable".into());
            }
            cmd_ok(&mut eng, "switch_profile", json!({ "name": "AuditProfil" }))?;
            for name in eng
                .config
                .profiles
                .iter()
                .map(|pr| pr.name.clone())
                .filter(|n| n != "AuditProfil")
                .collect::<Vec<_>>()
            {
                cmd_ok(&mut eng, "delete_profile", json!({ "name": name }))?;
            }
            cmd_err(&mut eng, "delete_profile", json!({ "name": "AuditProfil" }))?;
            Ok("Roundtrip profil + rejet JSON invalide/nom vide OK".into())
        },
    );

    check(&mut results, "apply_preset + undo_last", || {
        for preset in ["silent", "gaming", "office", "lights_off"] {
            cmd_ok(&mut eng, "apply_preset", json!({ "preset": preset }))?;
        }
        cmd_err(&mut eng, "apply_preset", json!({ "preset": "inexistant" }))?;
        cmd_ok(&mut eng, "undo_last", json!({}))?;
        Ok("4 préréglages + annulation undo OK".into())
    });

    check(&mut results, "scene_* + undo of device settings", || {
        let eq = |eng: &mut BackendEngine| eng.live_scene().equalizers.clone();
        cmd_ok(
            &mut eng,
            "scene_save",
            json!({ "name": "Audit", "parts": ["lighting", "fans", "sound", "power"] }),
        )?;
        let saved = eq(&mut eng);
        let Some((dev, gains)) = saved.iter().next().map(|(d, g)| (d.clone(), g.clone())) else {
            return Err("Aucun égaliseur dans l'ambiance".into());
        };
        let flat = vec![-2i8; gains.len()];
        cmd_ok(
            &mut eng,
            "device_set_eq",
            json!({ "device_id": dev, "gains": flat }),
        )?;
        cmd_ok(&mut eng, "apply_preset", json!({ "preset": "scene:Audit" }))?;
        if eq(&mut eng) != saved {
            return Err("L'ambiance n'a pas rétabli l'égaliseur".into());
        }
        cmd_ok(&mut eng, "undo_last", json!({}))?;
        if eq(&mut eng)[&dev] != flat {
            return Err("L'annulation n'a pas rendu l'égaliseur précédent".into());
        }
        cmd_ok(&mut eng, "redo_last", json!({}))?;
        if eq(&mut eng) != saved {
            return Err("Le rétablissement n'a pas remis l'ambiance".into());
        }
        cmd_ok(
            &mut eng,
            "scene_rename",
            json!({ "name": "Audit", "new_name": "Audit 2" }),
        )?;
        cmd_ok(&mut eng, "scene_delete", json!({ "name": "Audit 2" }))?;
        cmd_err(&mut eng, "apply_preset", json!({ "preset": "scene:Audit" }))?;
        Ok("Enregistrer, appliquer, annuler, rétablir, renommer, supprimer OK".into())
    });

    check(
        &mut results,
        "device_fan_rename + profile_set_power_plan",
        || {
            let st = cmd_ok(&mut eng, "get_state", json!({}))?;
            let fans = st["telemetry"]["device_fans"]
                .as_object()
                .and_then(|m| m.iter().find(|(_, c)| c["fans"][0]["id"].is_string()))
                .ok_or("Aucun ventilateur simulé")?;
            let (dev, fan) = (fans.0.clone(), fans.1["fans"][0].clone());
            let rename = |name: &str| json!({ "device": dev, "fan": fan["id"], "name": name });
            let st = cmd_ok(&mut eng, "device_fan_rename", rename(" Façade "))?;
            let now = &st["telemetry"]["device_fans"][&dev]["fans"][0];
            if now["name"] != "Façade" || now["default_name"] != fan["name"] {
                return Err(format!("Nom non appliqué : {now}"));
            }
            let st = cmd_ok(&mut eng, "device_fan_rename", rename(""))?;
            if st["telemetry"]["device_fans"][&dev]["fans"][0] != fan {
                return Err("Nom d'origine non rendu".into());
            }
            cmd_err(
                &mut eng,
                "device_fan_rename",
                json!({ "device": dev, "fan": "inconnu", "name": "X" }),
            )?;
            cmd_err(
                &mut eng,
                "profile_set_power_plan",
                json!({ "guid": "pas-un-guid" }),
            )?;
            cmd_err(&mut eng, "mic_meter", json!({ "on": true }))?;
            Ok("Nom posé puis rendu, entrées invalides refusées".into())
        },
    );

    // 4. Lighting & RGB endpoints + mixed Hardware/Global render verification
    check(&mut results, "lighting_* & rgb_* & live_frame", || {
        cmd_ok(
            &mut eng,
            "set_rgb_config",
            json!({ "kind": "Static", "color": "#112233", "brightness": 0.8, "speed": 1.0, "commit": true }),
        )?;
        cmd_ok(
            &mut eng,
            "set_rgb_layers",
            json!({ "layers": [{ "name": "Calque", "enabled": true, "opacity": 0.5, "blend": "Add", "key_filter": ["KeyA"], "effect": { "kind": "Static", "color": "#FF0000" } }] }),
        )?;
        cmd_ok(
            &mut eng,
            "set_per_key_color",
            json!({ "key_code": "KeyQ", "color": "#00FF00" }),
        )?;
        cmd_ok(&mut eng, "clear_per_key", json!({}))?;
        cmd_ok(
            &mut eng,
            "lighting_resize_zone",
            json!({ "device_id": "audit:mock_0", "zone_id": "ch_1", "led_count": 10 }),
        )?;
        cmd_ok(
            &mut eng,
            "lighting_set_placement",
            json!({ "device_id": "audit:mock_0", "x": 0.5, "y": 0.5, "flow": "down" }),
        )?;
        // Dragging the device on the desk must not forget which way its effects run.
        cmd_ok(
            &mut eng,
            "lighting_set_placement",
            json!({ "device_id": "audit:mock_0", "x": 0.4, "y": 0.5 }),
        )?;
        if eng.config.device_placements["audit:mock_0"].flow
            != opengear_core::lighting::EffectFlow::Down
        {
            return Err("Sens de l'effet oublié après un déplacement".into());
        }
        cmd_err(
            &mut eng,
            "lighting_set_placement",
            json!({ "device_id": "audit:mock_0", "flow": "sideways" }),
        )?;
        cmd_ok(
            &mut eng,
            "lighting_set_device",
            json!({
                "device_id": "audit:mock_0",
                "zone_id": "ch_0",
                "override": {
                    "mode": "hardware",
                    "request": { "effect": "Static", "colors": ["#FF8800"], "save": false }
                }
            }),
        )?;
        eng.invalidate_rgb_frames();
        eng.tick_lighting();
        // Changing POLLING_RATE while live RGB is active must invalidate & re-push the LED frame.
        cmd_ok(&mut eng, "lighting_sync_all", json!({ "enabled": true }))?;
        eng.invalidate_rgb_frames();
        eng.tick_lighting();
        let before_poll_frames = mock_state.lock().unwrap().frames.len();
        cmd_ok(
            &mut eng,
            "device_set",
            json!({ "device": "audit:mock_0", "setting": setting_ids::POLLING_RATE, "value": "1000" }),
        )?;
        let after_poll_frames = mock_state.lock().unwrap().frames.len();
        cmd_ok(&mut eng, "lighting_sync_all", json!({ "enabled": false }))?;
        cmd_ok(
            &mut eng,
            "device_fan_refresh",
            json!({ "device": "audit:mock_0" }),
        )?;
        cmd_err(
            &mut eng,
            "device_fan_refresh",
            json!({ "device": "audit:missing" }),
        )?;
        let st = mock_state.lock().unwrap();
        let has_preserved = st
            .frames
            .first()
            .is_some_and(|f| f.len() == 14 && f[0] == Rgb::new(0xFF, 0x88, 0x00));
        if after_poll_frames <= before_poll_frames {
            return Err("POLLING_RATE n'a pas réémis la trame RGB après ré-énumération USB".into());
        }
        if !has_preserved {
            return Err("La zone Hardware mixte n'a pas conservé sa couleur #FF8800".into());
        }
        if st.released == 0 || st.hw_applied.len() < 2 {
            return Err("release_device_lighting ou apply_hardware_effect non appelé".into());
        }
        drop(st);
        cmd_err(
            &mut eng,
            "lighting_set_device",
            json!({
                "device_id": "missing",
                "override": { "mode": "hardware", "request": { "effect": "Static" } }
            }),
        )?;
        Ok("Sync/Mixed/Release/Resize/Layers vérifiés".into())
    });

    // 5. Input / Keyboard / SOCD / Macros / Layouts
    check(&mut results, "input_* & keyboard_layout", || {
        cmd_ok(
            &mut eng,
            "set_keyboard_layout",
            json!({ "layout": "Tkl", "norme": "Iso" }),
        )?;
        cmd_ok(&mut eng, "input_set_enabled", json!({ "enabled": false }))?;
        cmd_ok(&mut eng, "input_set_winlock", json!({ "enabled": true }))?;
        cmd_ok(
            &mut eng,
            "input_set_binding",
            json!({ "key": "CapsLock", "kind": "remap", "target": "Escape" }),
        )?;
        cmd_ok(
            &mut eng,
            "input_set_layer_binding",
            json!({ "layer": "Fn", "key": "Q", "kind": "text", "text": "azerty" }),
        )?;
        cmd_ok(
            &mut eng,
            "input_set_mouse_binding",
            json!({ "button": "Back", "kind": "disable" }),
        )?;
        cmd_ok(
            &mut eng,
            "input_set_mouse_layer_binding",
            json!({ "layer": "Fn", "button": "Forward", "kind": "disable" }),
        )?;
        for preset in ["qwerty", "qd_only", "ad_only", "azerty"] {
            cmd_ok(
                &mut eng,
                "input_set_esports",
                json!({
                    "socd_enabled": false,
                    "socd_preset": preset,
                    "blocked_apps": ["Valorant.exe"],
                    "key_chatter_ms": 12,
                    "mouse_debounce_ms": 8
                }),
            )?;
        }
        cmd_ok(
            &mut eng,
            "input_remove_binding",
            json!({ "key": "CapsLock" }),
        )?;
        cmd_ok(
            &mut eng,
            "input_remove_layer_binding",
            json!({ "layer": "Fn", "key": "Q" }),
        )?;
        cmd_ok(
            &mut eng,
            "input_remove_mouse_binding",
            json!({ "button": "Back" }),
        )?;
        cmd_ok(
            &mut eng,
            "input_remove_mouse_layer_binding",
            json!({ "layer": "Fn", "button": "Forward" }),
        )?;
        cmd_ok(&mut eng, "input_macro_record_start", json!({}))?;
        cmd_ok(&mut eng, "input_macro_record_stop", json!({}))?;
        Ok("Remap/Couches/SOCD/Macros/Layouts OK".into())
    });

    // 6. System, Cooling, Detached HW & Error Paths
    check(&mut results, "sys/cooling/power_plan/unknown_cmd", || {
        cmd_ok(
            &mut eng,
            "set_ui_prefs",
            json!({ "ui_mode": "expert", "language": "en", "onboarding_done": true }),
        )?;
        cmd_ok(&mut eng, "set_ui_prefs", json!({ "language": "fr" }))?;
        cmd_ok(
            &mut eng,
            "sys_set_prefs",
            json!({
                "lights_off_on_lock": false,
                "idle_lights_off_min": 15,
                "battery_alerts": true,
                "auto_profile_switch": false,
                "openrgb_server": false
            }),
        )?;
        let anon = cmd_ok(&mut eng, "export_anonymous_report", json!({}))?;
        if anon["text"].as_str().is_none_or(|t| t.is_empty()) {
            return Err("export_anonymous_report vide".into());
        }
        let _ = std::fs::remove_file(std::env::temp_dir().join("opengear_anonymous_report.txt"));
        cmd_ok(
            &mut eng,
            "laptop_set_auto_battery",
            json!({ "enabled": true }),
        )?;
        cmd_ok(
            &mut eng,
            "device_curve_set",
            json!({
                "device": "audit:mock_periph",
                "index": 0,
                "policy": "Silent",
                "source": "MaxCpuGpu",
                "hysteresis_c": 3,
                "smoothing_secs": 4,
                "curve": [{ "temp_c": 40, "duty_pct": 50 }],
                "apply": false
            }),
        )?;
        cmd_ok(
            &mut eng,
            "device_curve_set",
            json!({
                "device": "audit:mock_periph",
                "index": 0,
                "policy": "Standard",
                "source": "CpuBios",
                "apply": true
            }),
        )?;
        cmd_ok(
            &mut eng,
            "device_pump_preset",
            json!({ "device": "audit:mock_periph", "preset": "ultra_silent" }),
        )?;
        cmd_ok(
            &mut eng,
            "device_curve_read",
            json!({ "device": "audit:mock_periph" }),
        )?;
        cmd_err(
            &mut eng,
            "device_curve_set",
            json!({ "device": "audit:mock_periph", "index": 99 }),
        )?;
        cmd_err(
            &mut eng,
            "device_curve_read",
            json!({ "device": "audit:missing" }),
        )?;
        cmd_err(
            &mut eng,
            "device_pump_preset",
            json!({ "device": "audit:missing", "preset": "default" }),
        )?;
        cmd_err(
            &mut eng,
            "set_power_plan",
            json!({ "guid": "invalid-guid" }),
        )?;
        cmd_err(
            &mut eng,
            "device_set_dpi",
            json!({ "device_id": "missing", "x": 800 }),
        )?;
        cmd_err(&mut eng, "__nonexistent_endpoint__", json!({}))?;
        Ok("Validation courbes, GUID, périphériques absents & commande inconnue OK".into())
    });

    let _ = std::fs::remove_file(&temp_cfg);
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_ipc_endpoints_succeed_and_validate_errors() {
        let results = run_all_endpoint_checks();
        assert!(!results.is_empty());
        let failures: Vec<_> = results.iter().filter(|r| !r.passed).collect();
        assert!(
            failures.is_empty(),
            "Échecs endpoint auto-test : {failures:?}"
        );
    }
}
