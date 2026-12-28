//! State of the application and its main loop. Everything the UI, the tray and Windows ask for goes
//! through [`BackendEngine`], on one thread.

pub(super) mod cooling;
pub(super) mod hotplug;
pub(super) mod lighting;
pub(crate) mod player;
pub(super) mod power;
pub(super) mod profile;

use self::cooling::{CurveDeviceState, FanGuard, collect_curve_states};
use self::hotplug::signature_from_detected;
use self::lighting::{Blackout, LiveLighting, seed_and_resize_device_lighting};
use self::profile::migrate_legacy_profiles;
use super::keyboard_view::KeyboardView;
use super::scenes::HistoryEntry;
use super::{
    BackendMsg, SHUTDOWN_REQUESTED, SMART_FAN_ACTIVE, THERMAL_RGB_ACTIVE, UI_VISIBLE, UserEvent,
    send_reply,
};
use crate::fan_watchdog;
use crate::local_assets::LocalAssetCatalog;
use crate::selftest::SelfTestReport;
use crate::system_events::SysEvent;
use crate::system_ext::{get_foreground_exe_name, idle_duration, list_visible_apps};
use crate::tray_icon::{TrayMenuState, update_tray_state};
use opengear_core::cooling::{
    FanChannelConfig, FanPolicyMode, FanTempSource, resolve_temp_reading,
};
use opengear_core::driver::{Device, DeviceKind, Value, setting_ids};
use opengear_core::{AppConfig, DetectedDevice, scan_hid_devices};
use opengear_input::{InputEngine, reset_held_state};
use opengear_mainboard::HardwareSensorsSnapshot;
use opengear_openrgb::server::OpenRgbSdkServer;
use opengear_platform::{
    LaptopBatteryInfo, PowerPlan, SystemTelemetry, TelemetryCollector, is_laptop_chassis,
    list_power_plans, read_laptop_battery,
};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use tao::event_loop::EventLoopProxy;
use tracing::{error, info};

pub(crate) struct BackendEngine {
    pub config_path: PathBuf,
    pub config: AppConfig,
    pub config_warning: Option<String>,
    pub local_assets: Arc<LocalAssetCatalog>,
    pub shared_sensors: Arc<Mutex<HardwareSensorsSnapshot>>,
    /// Registered device drivers (see `crate::drivers::device_drivers`).
    pub drivers: Vec<Box<dyn opengear_core::driver::Driver>>,
    /// Devices opened through `drivers`.
    pub driver_devices: Vec<Box<dyn Device>>,
    pub last_hid_sig: Vec<(u16, u16, u16)>,
    pub telemetry: TelemetryCollector,
    pub last_tel: SystemTelemetry,
    pub power_plans: Vec<PowerPlan>,
    pub curve_states: BTreeMap<String, CurveDeviceState>,
    pub input_engine: InputEngine,
    pub scanned_devices: Vec<DetectedDevice>,
    pub start_time: Instant,
    pub foreground_app: Option<String>,
    pub manual_profile_name: String,
    pub auto_switched: bool,
    pub live: LiveLighting,
    pub last_selftest: Option<SelfTestReport>,
    pub undo_stack: Vec<HistoryEntry>,
    pub redo_stack: Vec<HistoryEntry>,
    /// Live microphone level, while the voice screen is shown.
    pub mic_meter: Option<opengear_platform::mic_monitor::MicMeter>,
    pub visible_apps_cache: Option<(Instant, Vec<String>)>,
    pub fans: FanGuard,
    pub blackout: Blackout,
    pub suspended: bool,
    pub resume_reconnect_at: Option<Instant>,
    /// Post-boot / post-resume settle window during which sleeping wireless peripherals
    /// (whose USB dongle is already present) are checked periodically without waiting for USB hotplug.
    pub wireless_wake_window_until: Option<Instant>,
    pub battery_alerted: HashMap<String, u8>,
    pub is_laptop: bool,
    /// Key editor geometry + active Windows layout, rebuilt every few seconds (see `keyboard_view`).
    pub keyboard_view_cache: Option<(Instant, KeyboardView)>,
    pub laptop_battery: LaptopBatteryInfo,
    pub last_ac_online: Option<bool>,
    /// `(device, setting, previous value)` changed by the battery saver, restored on AC.
    pub ac_saved_settings: Vec<(String, String, Value)>,
    /// True in headless/selftest audits: suppresses OS tray/fan-watchdog side effects and live hooks.
    pub headless: bool,
    /// Optional localhost OpenRGB SDK TCP bridge (`127.0.0.1:6742`).
    pub openrgb_server: Option<OpenRgbSdkServer>,
    pub openrgb_server_error: Option<String>,
}

impl BackendEngine {
    pub(crate) fn new(
        local_assets: Arc<LocalAssetCatalog>,
        shared_sensors: Arc<Mutex<HardwareSensorsSnapshot>>,
    ) -> Self {
        let config_path = AppConfig::default_config_path();
        let (mut config, config_warning) = AppConfig::load_or_recover(&config_path);
        let drivers = crate::drivers::device_drivers();
        let mut telemetry = TelemetryCollector::new();
        let (scanned_devices, power_plans, mut driver_devices, chassis_laptop, last_tel) =
            std::thread::scope(|s| {
                let h_scan = s.spawn(|| scan_hid_devices(false).unwrap_or_default());
                let h_plans = s.spawn(list_power_plans);
                let exp = &config.experimental_drivers;
                let h_devs = s.spawn(|| super::devices::discover_all(&drivers, exp));
                let h_laptop = s.spawn(is_laptop_chassis);
                // Keep TelemetryCollector on the backend thread that owns it afterwards.
                let tel = telemetry.sample();
                (
                    h_scan.join().unwrap_or_default(),
                    h_plans.join().unwrap_or_default(),
                    h_devs.join().unwrap_or_default(),
                    h_laptop.join().unwrap_or(false),
                    tel,
                )
            });
        let last_hid_sig = signature_from_detected(&scanned_devices);
        migrate_legacy_profiles(&mut config, &mut driver_devices);
        seed_and_resize_device_lighting(&mut config, &mut driver_devices);

        if let Some(kb) = driver_devices
            .iter()
            .find(|d| d.info().kind == DeviceKind::Keyboard)
        {
            let settings = kb.settings();
            let pr = settings.iter().find_map(|s| {
                if s.id == setting_ids::POLLING_RATE
                    && let Value::Text(hz_str) = &s.value
                {
                    hz_str
                        .parse::<u16>()
                        .ok()
                        .and_then(opengear_core::PollingRate::from_hz)
                } else {
                    None
                }
            });
            let br = settings.iter().find_map(|s| {
                if s.id == setting_ids::HW_BRIGHTNESS
                    && let Value::Number(pct) = &s.value
                {
                    Some((*pct).clamp(0.0, 100.0) as u8)
                } else {
                    None
                }
            });
            let prof = config.active_profile_mut();
            if let Some(rate) = pr {
                prof.polling_rate = rate;
            }
            if let Some(pct) = br {
                prof.hw_brightness_pct = pct;
            }
        }

        let is_laptop = chassis_laptop
            || driver_devices
                .iter()
                .any(|d| d.info().kind == DeviceKind::Laptop);
        let laptop_battery = if is_laptop {
            read_laptop_battery()
        } else {
            LaptopBatteryInfo::default()
        };
        let last_ac_online = if laptop_battery.present {
            Some(laptop_battery.ac_online)
        } else {
            None
        };

        let mut eng = Self {
            config_warning,
            local_assets,
            shared_sensors,
            drivers,
            last_hid_sig,
            last_tel,
            power_plans,
            scanned_devices,
            fans: FanGuard {
                marker_path: Some(fan_watchdog::marker_path()),
                ..FanGuard::default()
            },
            wireless_wake_window_until: Some(Instant::now() + Duration::from_secs(55)),
            is_laptop,
            laptop_battery,
            last_ac_online,
            headless: false,
            ..Self::assemble(config_path, config, driver_devices, telemetry)
        };
        eng.arm_cooling_on_start();
        eng.sync_input_rules();
        let p0 = eng.config.active_profile_mut().clone();
        if p0.socd.enabled
            || p0.key_chatter_ms > 0
            || p0.mouse_debounce_ms > 0
            || p0.win_lock
            || !p0.bindings.is_empty()
            || !p0.mouse_bindings.is_empty()
        {
            let _ = eng.input_engine.start();
        }
        eng.sync_openrgb_server();
        eng.apply_profile_power_plan();
        eng.persist_config();
        eng.sync_tray_state();
        eng
    }

    /// Construct a sandboxed headless engine backed by a disposable config path and injected devices,
    /// without starting OS hooks, tray syncs, WMI polling, or fan watchdog markers.
    pub(crate) fn new_headless(
        config_path: PathBuf,
        mut config: AppConfig,
        mut driver_devices: Vec<Box<dyn Device>>,
    ) -> Self {
        migrate_legacy_profiles(&mut config, &mut driver_devices);
        seed_and_resize_device_lighting(&mut config, &mut driver_devices);
        Self::assemble(
            config_path,
            config,
            driver_devices,
            TelemetryCollector::new(),
        )
    }

    /// The only place that lists every field: an engine around `driver_devices` that touches
    /// nothing outside of them.
    fn assemble(
        config_path: PathBuf,
        config: AppConfig,
        mut driver_devices: Vec<Box<dyn Device>>,
        telemetry: TelemetryCollector,
    ) -> Self {
        Self {
            curve_states: collect_curve_states(&mut driver_devices),
            manual_profile_name: config.active_profile.clone(),
            config_path,
            config,
            config_warning: None,
            local_assets: Arc::default(),
            shared_sensors: Arc::default(),
            drivers: Vec::new(),
            driver_devices,
            last_hid_sig: Vec::new(),
            telemetry,
            last_tel: SystemTelemetry::default(),
            power_plans: Vec::new(),
            input_engine: InputEngine::new(),
            scanned_devices: Vec::new(),
            start_time: Instant::now(),
            foreground_app: None,
            auto_switched: false,
            live: LiveLighting::default(),
            last_selftest: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            mic_meter: None,
            visible_apps_cache: None,
            fans: FanGuard::default(),
            suspended: false,
            resume_reconnect_at: None,
            wireless_wake_window_until: None,
            blackout: Blackout::default(),
            battery_alerted: HashMap::new(),
            is_laptop: false,
            keyboard_view_cache: None,
            laptop_battery: LaptopBatteryInfo::default(),
            last_ac_online: None,
            ac_saved_settings: Vec::new(),
            headless: true,
            openrgb_server: None,
            openrgb_server_error: None,
        }
    }

    pub(crate) fn sync_tray_state(&mut self) {
        if self.headless {
            return;
        }
        let sensors = self.latest_sensors();
        let gpu_t = self
            .last_tel
            .gpu
            .edge_temp_c
            .or(self.last_tel.gpu.hotspot_temp_c);
        let bat = self
            .driver_devices
            .iter_mut()
            .filter_map(|d| d.status().battery_pct)
            .next();
        let mut parts = Vec::new();
        if let Some(c) = sensors.cpu_temp_c {
            parts.push(format!("CPU {}°C", c.round() as i32));
        }
        if let Some(g) = gpu_t {
            parts.push(format!("GPU {}°C", g.round() as i32));
        }
        if let Some(b) = bat {
            parts.push(format!("Batterie {b}%"));
        }
        let prof = self.config.active_profile_mut().clone();
        let sync_rgb = prof.enable_rgb || prof.device_lighting.values().any(|c| c.enabled);
        let state = TrayMenuState {
            active_profile: self.config.active_profile.clone(),
            profiles: self
                .config
                .profiles
                .iter()
                .map(|p| p.name.clone())
                .collect(),
            presets: self
                .presets_json()
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|p| Some((p["id"].as_str()?.into(), p["label"].as_str()?.into())))
                .collect(),
            socd_enabled: prof.socd.enabled,
            sync_rgb_enabled: sync_rgb,
            status_line: parts.join(" · "),
        };
        update_tray_state(state);
    }

    pub(crate) fn persist_config(&mut self) {
        // The profile brought up by a game is not the one the user chose: a restart must not
        // start on it.
        let saved = if self.auto_switched {
            let mut c = self.config.clone();
            c.active_profile = self.manual_profile_name.clone();
            c.save(&self.config_path)
        } else {
            self.config.save(&self.config_path)
        };
        if let Err(e) = saved {
            error!("Sauvegarde des profils impossible : {e:#}");
        }
    }

    /// Send the whole state to the page, which redraws itself.
    fn push_state(&mut self, proxy: &EventLoopProxy<UserEvent>) {
        let st = self.full_state_json();
        let _ = proxy.send_event(UserEvent::EvalJs(format!(
            "window.__ogHotplug && window.__ogHotplug({st});"
        )));
    }

    fn push_state_if_visible(&mut self, proxy: &EventLoopProxy<UserEvent>) {
        if UI_VISIBLE.load(Ordering::Relaxed) {
            self.push_state(proxy);
        }
    }

    pub(crate) fn run_loop(
        &mut self,
        rx: mpsc::Receiver<BackendMsg>,
        proxy: EventLoopProxy<UserEvent>,
        backend_tx: mpsc::Sender<BackendMsg>,
    ) {
        let mut last_rgb_push = Instant::now();
        let mut last_tel_push = Instant::now();
        let mut last_hotplug_check = Instant::now();
        let mut last_fg_check = Instant::now();
        let mut last_smart_fan = Instant::now();
        let mut last_logi_poll = Instant::now();
        let mut last_idle_check = Instant::now();
        let mut last_laptop_poll = Instant::now();
        let mut last_cooling_poll = Instant::now();
        let mut last_cooling_refresh = Instant::now();
        let mut last_dormant_check = Instant::now();
        self.tick_lighting();

        loop {
            if SHUTDOWN_REQUESTED.load(Ordering::Relaxed) {
                self.restore_hardware_on_exit();
                break;
            }

            let ui_open = UI_VISIBLE.load(Ordering::Relaxed);
            let thermal_rgb_active = self.live.thermal;
            let smart_fan_active = self.has_active_software_fan_curves()
                || self.curve_states.values().any(|st| {
                    st.is_admin
                        && st.available
                        && st
                            .channels
                            .iter()
                            .any(|c| c.source != FanTempSource::CpuBios)
                });
            THERMAL_RGB_ACTIVE.store(thermal_rgb_active, Ordering::Relaxed);
            SMART_FAN_ACTIVE.store(smart_fan_active, Ordering::Relaxed);

            let openrgb_clients_active = self
                .openrgb_server
                .as_ref()
                .is_some_and(|s| s.client_count() > 0);
            let wait_ms = if (self.live.busy || openrgb_clients_active)
                && !self.blackout.applied
                && !self.suspended
            {
                12
            } else if ui_open || smart_fan_active || self.fans.calibration.is_some() {
                150
            } else {
                500
            };

            match rx.recv_timeout(Duration::from_millis(wait_ms)) {
                Ok(msg) => {
                    if self.dispatch_msg(msg, &proxy, &backend_tx) {
                        return;
                    }
                    while let Ok(msg) = rx.try_recv() {
                        if self.dispatch_msg(msg, &proxy, &backend_tx) {
                            return;
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.restore_hardware_on_exit();
                    break;
                }
            }

            // Deferred resume reconnect (non-blocking 1.2s USB settle after wake)
            if let Some(at) = self.resume_reconnect_at
                && Instant::now() >= at
            {
                self.resume_reconnect_at = None;
                info!("Reconnexion matérielle post-veille");
                self.reconnect_all();
                self.reapply_runtime_state();
                self.push_state_if_visible(&proxy);
            }

            // 0. Foreground window check (auto-profile switching & anti-SOCD suspension)
            let need_fg =
                self.config.auto_profile_switch || self.config.active_profile_mut().socd.enabled;
            if need_fg && last_fg_check.elapsed() >= Duration::from_millis(750) {
                let fg = get_foreground_exe_name();
                if fg != self.foreground_app {
                    self.foreground_app = fg.clone();
                    let mut state_changed = self.config.auto_profile_switch
                        && self.follow_foreground_app(fg.as_deref());

                    let blocked = {
                        let prof = self.config.active_profile_mut();
                        fg.as_ref()
                            .map(|exe| {
                                prof.socd
                                    .blocked_apps
                                    .iter()
                                    .any(|b| b.eq_ignore_ascii_case(exe))
                            })
                            .unwrap_or(false)
                    };
                    if blocked != self.input_engine.is_socd_suspended() {
                        self.input_engine.set_socd_suspended(blocked);
                        state_changed = true;
                    }

                    if state_changed {
                        self.sync_tray_state();
                        self.push_state(&proxy);
                    }
                }
                last_fg_check = Instant::now();
            }

            // 1. Live telemetry push (also keeps tray status tooltip fresh even when hidden)
            let tel_interval = if ui_open {
                Duration::from_secs(1)
            } else {
                Duration::from_millis(2500)
            };
            if (ui_open || thermal_rgb_active || smart_fan_active)
                && last_tel_push.elapsed() >= tel_interval
            {
                self.last_tel = self.telemetry.sample();
                self.sync_tray_state();
                if ui_open {
                    let tel_json = self.telemetry_json();
                    let _ = proxy.send_event(UserEvent::EvalJs(format!(
                        "window.__ogTelemetry && window.__ogTelemetry({tel_json});"
                    )));
                }
                last_tel_push = Instant::now();
            }

            // 1b. Smart Cooling (BIOS CurveCooling + universal software Cooling curves/mix)
            if smart_fan_active && last_smart_fan.elapsed() >= Duration::from_secs(2) {
                let dt_secs = last_smart_fan.elapsed().as_secs_f32();
                let mut marker_dirty = false;
                let readings = self.sensor_readings();
                let mut pending_applies: Vec<(String, usize, u8, FanChannelConfig)> = Vec::new();
                for (dev_id, st) in &mut self.curve_states {
                    if !st.is_admin || !st.available {
                        continue;
                    }
                    for (idx, ch) in st.channels.iter().enumerate() {
                        if ch.source == FanTempSource::CpuBios {
                            continue;
                        }
                        let Some(tracker) = st.trackers.get_mut(idx) else {
                            continue;
                        };
                        let measured =
                            resolve_temp_reading(ch.source, ch.custom_mix.as_ref(), &readings);
                        if let Some(target_duty) = tracker.evaluate(ch, measured, dt_secs, 3) {
                            let mut flat = ch.clone();
                            flat.policy = FanPolicyMode::Manual;
                            for pt in &mut flat.curve {
                                pt.duty_pct = target_duty;
                            }
                            pending_applies.push((dev_id.clone(), idx, target_duty, flat));
                        }
                    }
                }
                for (dev_id, idx, target_duty, flat) in pending_applies {
                    let ok = self
                        .curve_cooling_for_mut(&dev_id)
                        .is_some_and(|fc| fc.apply_channel_curve(&flat).is_ok());
                    if ok
                        && let Some(st) = self.curve_states.get_mut(&dev_id)
                        && let Some(tracker) = st.trackers.get_mut(idx)
                    {
                        if tracker.last_duty().is_none() {
                            marker_dirty = true;
                        }
                        tracker.mark_applied(target_duty);
                    }
                }
                if marker_dirty {
                    self.sync_fan_marker();
                }
                self.tick_software_fans(dt_secs);
                last_smart_fan = Instant::now();
            }

            if !self.suspended && self.fans.calibration.is_some() {
                self.tick_fan_calibration(&proxy);
            }

            // 2. Fallback hotplug poll only when UI is open (WM_DEVICECHANGE handles tray mode)
            if ui_open && !self.suspended && last_hotplug_check.elapsed() >= Duration::from_secs(30)
            {
                self.look_for_missed_change(backend_tx.clone());
                last_hotplug_check = Instant::now();
            }

            // 2b. Re-probe dormant wireless dongles (e.g. a mouse that was still asleep at boot
            // or system resume) without touching already-connected devices or polling idle trays
            // once the post-boot/wake window expires.
            let in_wake_window = self
                .wireless_wake_window_until
                .is_some_and(|until| Instant::now() < until);
            if !in_wake_window {
                self.wireless_wake_window_until = None;
            }
            let dormant_interval = if ui_open || in_wake_window {
                Duration::from_secs(5)
            } else {
                Duration::ZERO
            };
            if !self.suspended
                && !dormant_interval.is_zero()
                && last_dormant_check.elapsed() >= dormant_interval
            {
                if self.check_dormant_wireless() && ui_open {
                    self.push_state(&proxy);
                }
                last_dormant_check = Instant::now();
            }

            // 3. Battery refresh + laptop polls
            let status_interval = if ui_open {
                Duration::from_secs(30)
            } else {
                Duration::from_secs(300)
            };
            if !self.suspended && last_logi_poll.elapsed() >= status_interval {
                for dev in &mut self.driver_devices {
                    dev.refresh_status();
                }
                self.check_battery_alerts();
                last_logi_poll = Instant::now();
            }

            let laptop_interval = if ui_open {
                Duration::from_secs(3)
            } else {
                Duration::from_secs(10)
            };
            if !self.suspended
                && (self.is_laptop || self.laptop_battery.present)
                && (ui_open || self.config.laptop_auto_battery_saver)
                && last_laptop_poll.elapsed() >= laptop_interval
            {
                self.laptop_battery = read_laptop_battery();
                if ui_open {
                    // The built-in panel can change behind our back (Fn keys, Windows settings).
                    for dev in &mut self.driver_devices {
                        if dev.info().kind == DeviceKind::Display {
                            dev.refresh_status();
                        }
                    }
                }
                self.handle_laptop_ac_transition(&proxy);
                last_laptop_poll = Instant::now();
            }

            // 3a. Device fans: live speeds while the UI is open, keep-alives whenever a device
            // needs them (e.g. an EC that reverts a manual speed after ~30-60 s).
            if !self.suspended && last_cooling_poll.elapsed() >= Duration::from_secs(1) {
                let refresh = ui_open && last_cooling_refresh.elapsed() >= Duration::from_secs(3);
                self.poll_cooling(refresh);
                if refresh {
                    last_cooling_refresh = Instant::now();
                }
                last_cooling_poll = Instant::now();
            }

            // 3b. Inactivity lights-off
            if last_idle_check.elapsed() >= Duration::from_secs(5) {
                let min = self.config.idle_lights_off_min;
                self.blackout.idle = min > 0
                    && idle_duration()
                        .map(|d| d >= Duration::from_secs(min as u64 * 60))
                        .unwrap_or(false);
                last_idle_check = Instant::now();
            }

            // 3c. Lights-off hold / restore
            if !self.suspended {
                let blackout = self.blackout.lock || self.blackout.idle;
                if blackout {
                    if !self.blackout.applied || last_rgb_push.elapsed() >= Duration::from_secs(1) {
                        self.push_blackout_frame();
                        last_rgb_push = Instant::now();
                    }
                } else if self.blackout.applied {
                    self.end_blackout();
                }
            }

            // 4. External OpenRGB SDK bridge + live lighting
            self.poll_openrgb_server();
            if !self.suspended && !self.blackout.applied {
                self.tick_lighting();
            }
        }
    }

    fn dispatch_msg(
        &mut self,
        msg: BackendMsg,
        proxy: &EventLoopProxy<UserEvent>,
        backend_tx: &mpsc::Sender<BackendMsg>,
    ) -> bool {
        match msg {
            BackendMsg::Shutdown(ack) => {
                self.restore_hardware_on_exit();
                let _ = ack.send(());
                return true;
            }
            BackendMsg::SysEvent(ev) => {
                self.handle_sys_event(ev, proxy);
            }
            BackendMsg::TrayToggleSocd => {
                self.tray_toggle_socd();
                self.sync_tray_state();
                self.push_state_if_visible(proxy);
            }
            BackendMsg::TrayToggleSync => {
                self.tray_toggle_sync();
                self.sync_tray_state();
                self.push_state_if_visible(proxy);
            }
            BackendMsg::TraySwitchProfile(name) => {
                self.tray_switch_profile(&name);
                self.sync_tray_state();
                self.push_state_if_visible(proxy);
            }
            BackendMsg::TrayApplyPreset(preset) => {
                self.tray_apply_preset(&preset);
                self.sync_tray_state();
                self.push_state_if_visible(proxy);
            }
            BackendMsg::AsyncWorkerDone {
                id,
                action_msg,
                selftest,
                refresh_hw,
                error,
            } => {
                if refresh_hw {
                    self.stop_players();
                    self.driver_devices = super::devices::discover_all(
                        &self.drivers,
                        &self.config.experimental_drivers,
                    );
                    seed_and_resize_device_lighting(&mut self.config, &mut self.driver_devices);
                    self.refresh_curve_states();
                }
                if let Some(rep) = selftest {
                    self.last_selftest = Some(rep);
                }
                if let Some(err) = error {
                    send_reply(proxy, id, Err(err));
                } else {
                    let mut st = self.full_state_json();
                    if let Some(m) = action_msg {
                        st["last_action_msg"] = json!(m);
                    }
                    send_reply(proxy, id, Ok(st));
                }
            }
            BackendMsg::WorkerReply { id, result } => send_reply(proxy, id, result),
            BackendMsg::VoiceCalibrationDone {
                id,
                result,
                applied,
            } => {
                let reply = result.map(|mut v| {
                    if applied {
                        // The device caches its settings: resync it so the sliders show the
                        // calibrated values.
                        if let Some(dev) = self
                            .driver_devices
                            .iter_mut()
                            .find(|d| d.info().id == "platform:voice-apo")
                        {
                            let _ = dev.apply_setting(
                                "voice.apo.reload_persisted",
                                &opengear_core::driver::Value::Bool(true),
                            );
                        }
                        v["state"] = self.full_state_json();
                    }
                    v
                });
                send_reply(proxy, id, reply);
            }
            BackendMsg::Rpc(req) => {
                let long_calibration = req.cmd == "voice_calibrate_step"
                    && matches!(
                        req.payload["phase"].as_str(),
                        Some("noise" | "voice" | "verify")
                    );
                if req.cmd == "pawnio_install" || req.cmd == "run_selftest" {
                    self.spawn_async_job(req.id, &req.cmd, backend_tx.clone());
                } else if req.cmd == "installed_games" {
                    self.spawn_game_scan(req.id, backend_tx.clone());
                } else if long_calibration {
                    self.spawn_voice_calibration(req.id, &req.payload, backend_tx.clone());
                } else {
                    let res = self.handle_cmd(&req.cmd, &req.payload, Some(proxy));
                    send_reply(proxy, req.id, res);
                }
            }
        }
        false
    }

    fn handle_sys_event(&mut self, ev: SysEvent, proxy: &EventLoopProxy<UserEvent>) {
        match ev {
            SysEvent::Suspend => {
                info!("Mise en veille détectée — suspension des échanges HID");
                self.suspended = true;
                self.stop_players();
                self.resume_reconnect_at = None;
                reset_held_state();
            }
            SysEvent::Resume => {
                info!("Sortie de veille — reconnexion planifiée");
                self.suspended = false;
                for st in self.curve_states.values_mut() {
                    for tr in &mut st.trackers {
                        tr.reset();
                    }
                }
                self.resume_reconnect_at = Some(Instant::now() + Duration::from_millis(2000));
                self.wireless_wake_window_until = Some(Instant::now() + Duration::from_secs(55));
            }
            SysEvent::Lock => {
                if self.config.lights_off_on_lock {
                    self.blackout.lock = true;
                    self.push_blackout_frame();
                }
            }
            SysEvent::Unlock => {
                self.blackout.lock = false;
                reset_held_state();
            }
            SysEvent::DevicesChanged => {
                if !self.suspended && self.check_hotplug() && UI_VISIBLE.load(Ordering::Relaxed) {
                    self.push_state(proxy);
                }
            }
        }
    }

    /// Key editor view, rebuilt when older than 2 s so a Windows layout switch (Alt+Maj), a
    /// keyboard plugged in or a setting change shows up without an explicit refresh.
    pub(crate) fn keyboard_view(&mut self) -> &KeyboardView {
        let stale = self
            .keyboard_view_cache
            .as_ref()
            .is_none_or(|(at, _)| at.elapsed() >= Duration::from_secs(2));
        if stale {
            let view = KeyboardView::build(&self.config, &self.driver_devices, self.is_laptop);
            self.keyboard_view_cache = Some((Instant::now(), view));
        }
        &self
            .keyboard_view_cache
            .as_ref()
            .expect("cache filled above")
            .1
    }

    /// Forget the cached view after a change that affects it.
    pub(crate) fn invalidate_keyboard_view(&mut self) {
        self.keyboard_view_cache = None;
    }

    pub(crate) fn visible_apps_cached(&mut self) -> Vec<String> {
        if let Some((at, apps)) = &self.visible_apps_cache
            && at.elapsed() < Duration::from_secs(5)
        {
            return apps.clone();
        }
        let apps = list_visible_apps();
        self.visible_apps_cache = Some((Instant::now(), apps.clone()));
        apps
    }
}
