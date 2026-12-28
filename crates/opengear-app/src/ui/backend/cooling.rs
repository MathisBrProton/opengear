//! Fans under software control: curves, calibration, and the crash marker that gives them back.

use super::BackendEngine;
use super::lighting::release_device_lighting;
use crate::fan_watchdog;
use crate::ui::UserEvent;
use opengear_core::cooling::{
    FanCalibration, FanChannelConfig, FanCurveTracker, FanPolicyMode, SensorReadings,
    SoftwareFanMode, SoftwareFanRule, SoftwareFanTracker, fan_rule_key,
};
use opengear_core::driver::{Device, DeviceKind};
use opengear_core::fans::FanTarget;
use opengear_input::reset_held_state;
use opengear_mainboard::HardwareSensorsSnapshot;
use opengear_platform::is_elevated;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tao::event_loop::EventLoopProxy;
use tracing::{error, info, warn};

#[derive(Debug, Clone)]
pub(crate) struct CurveDeviceState {
    pub is_admin: bool,
    pub available: bool,
    pub message: String,
    pub channels: Vec<FanChannelConfig>,
    pub initial: Vec<FanChannelConfig>,
    pub trackers: Vec<FanCurveTracker>,
}

#[derive(Debug, Clone)]
pub(crate) struct FanCalibrationState {
    pub device_id: String,
    pub fan_id: String,
    pub fan_name: String,
    pub steps: Vec<u8>,
    pub step_idx: usize,
    pub step_started: Instant,
    pub samples: Vec<(u8, u32)>,
}

/// Fans under software control and what brings them back to the BIOS after a crash.
#[derive(Default)]
pub(crate) struct FanGuard {
    pub watchdog_spawned: bool,
    /// Crash marker file (`None` = no marker at all: headless audits must never touch the
    /// user's real `%APPDATA%\OpenGear\fan_override.json`; the lab points it at a temp file).
    pub marker_path: Option<PathBuf>,
    /// Last keep-alive sent to each device whose `Cooling` needs one.
    pub keepalive: HashMap<String, Instant>,
    /// Overridden cooling devices last written to the crash marker.
    pub marker_ids: Vec<String>,
    /// Entries a previous session left in the crash marker and that could not be restored yet
    /// (device unplugged, BIOS restore needing admin rights). Kept in every marker this session
    /// writes until restored, so a new session never forgets them.
    pub stale_marker: fan_watchdog::FanOverrideMarker,
    /// Stale devices whose restore already failed while present: retried only once they come
    /// back (unplug / re-plug), not on every poll.
    pub stale_failed: HashSet<String>,
    /// Stateful software cooling trackers keyed by `"{device_id}::{fan_id}"`.
    pub trackers: BTreeMap<String, SoftwareFanTracker>,
    /// Active non-blocking step-by-step PWM <-> RPM fan calibration.
    pub calibration: Option<FanCalibrationState>,
}

/// Model of the first laptop device whose fans OpenGear drives through `Cooling`, if any.
pub(crate) fn device_cooling_owner(devices: &mut [Box<dyn Device>]) -> Option<String> {
    devices.iter_mut().find_map(|d| {
        let info = d.info();
        (info.kind == DeviceKind::Laptop && d.cooling().is_some()).then_some(info.model)
    })
}

/// Read curve-cooling capability through `CurveCooling` for every motherboard controller when no
/// laptop EC owns chassis cooling.
pub(crate) fn collect_curve_states(
    devices: &mut [Box<dyn Device>],
) -> BTreeMap<String, CurveDeviceState> {
    let mut out = BTreeMap::new();
    if device_cooling_owner(devices).is_some() {
        return out;
    }
    let admin = is_elevated();
    for d in devices {
        let id = d.info().id;
        let Some(fc) = d.fan_curves() else {
            continue;
        };
        let (available, message) = fc.cooling_diagnostic();
        let channels = fc.curve_channels();
        let trackers = vec![FanCurveTracker::new(); channels.len()];
        out.insert(
            id,
            CurveDeviceState {
                is_admin: admin,
                available,
                message,
                initial: channels.clone(),
                channels,
                trackers,
            },
        );
    }
    out
}

impl BackendEngine {
    pub(crate) fn latest_sensors(&self) -> HardwareSensorsSnapshot {
        self.shared_sensors
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    fn curve_restore_configs(&self) -> Vec<(String, FanChannelConfig)> {
        let mut out = Vec::new();
        for (dev_id, st) in &self.curve_states {
            for (idx, tracker) in st.trackers.iter().enumerate() {
                if tracker.last_duty().is_none() {
                    continue;
                }
                let Some(cur) = st.channels.get(idx) else {
                    continue;
                };
                let mut restore = st
                    .initial
                    .get(idx)
                    .cloned()
                    .unwrap_or_else(|| FanChannelConfig::default_for(cur.header));
                if restore.policy == FanPolicyMode::Manual {
                    restore.policy = FanPolicyMode::Standard;
                }
                out.push((dev_id.clone(), restore));
            }
        }
        out
    }

    pub(crate) fn sync_fan_marker(&mut self) {
        let Some(path) = self.fans.marker_path.clone() else {
            return;
        };
        let cooling_devices = self.overridden_cooling_ids();
        let marker = self.with_stale_entries(fan_watchdog::FanOverrideMarker {
            pid: std::process::id(),
            wmi_restore: self
                .curve_restore_configs()
                .into_iter()
                .map(|(_, cfg)| cfg)
                .collect(),
            superio_restore: opengear_mainboard::saved_superio_states(),
            cooling_devices,
        });
        self.fans.marker_ids = marker.cooling_devices.clone();
        fan_watchdog::write_marker_at(&path, &marker);
        if !marker.is_empty() && !self.headless && !self.fans.watchdog_spawned {
            self.fans.watchdog_spawned = fan_watchdog::spawn_watchdog().is_ok();
        }
    }

    /// Add what a previous session could not restore to `marker`. For the same fan header or
    /// SuperIO channel the stale entry wins: it holds the original BIOS state, while this
    /// session read the state the crashed session left behind.
    fn with_stale_entries(
        &self,
        mut marker: fan_watchdog::FanOverrideMarker,
    ) -> fan_watchdog::FanOverrideMarker {
        let stale = &self.fans.stale_marker;
        for id in &stale.cooling_devices {
            if !marker.cooling_devices.contains(id) {
                marker.cooling_devices.push(id.clone());
            }
        }
        for cfg in &stale.wmi_restore {
            marker.wmi_restore.retain(|c| c.header != cfg.header);
            marker.wmi_restore.push(cfg.clone());
        }
        for st in &stale.superio_restore {
            marker.superio_restore.retain(|c| c.index != st.index);
            marker.superio_restore.push(*st);
        }
        marker
    }

    /// Startup order of the cooling safety net (shared with the lab): take over what a previous
    /// session left in the marker BEFORE anything rewrites it, then arm the marker for devices
    /// already overridden (e.g. Max Fan left on), then apply the profile's fan rules.
    pub(crate) fn arm_cooling_on_start(&mut self) {
        self.adopt_stale_marker();
        self.sync_cooling_marker();
        self.apply_profile_fan_rules();
    }

    /// Take over the entries a previous session left in the crash marker (after the startup
    /// recovery restored what it could) and give back what is reachable now.
    pub(crate) fn adopt_stale_marker(&mut self) {
        let Some(path) = self.fans.marker_path.clone() else {
            return;
        };
        let Some(marker) = fan_watchdog::read_marker_at(&path) else {
            return;
        };
        warn!(
            "Restauration ventilateurs en attente d'une session précédente : {} appareil(s), {} \
             ventilateur(s) BIOS",
            marker.cooling_devices.len(),
            marker.wmi_restore.len() + marker.superio_restore.len()
        );
        self.fans.stale_marker = marker;
        self.restore_stale_cooling();
        self.sync_fan_marker();
    }

    /// Give back to the firmware the devices a previous session left overridden, as soon as
    /// they are present (re-plugged, woken up). A device this session drives itself now is
    /// covered by its own override instead.
    pub(crate) fn restore_stale_cooling(&mut self) {
        if self.fans.stale_marker.cooling_devices.is_empty() {
            return;
        }
        let ids = std::mem::take(&mut self.fans.stale_marker.cooling_devices);
        for id in ids {
            let Some(cooling) = self
                .driver_devices
                .iter_mut()
                .find(|d| d.info().id == id)
                .and_then(|d| d.cooling())
            else {
                // Absent: retry as soon as it is back.
                self.fans.stale_failed.remove(&id);
                self.fans.stale_marker.cooling_devices.push(id);
                continue;
            };
            if cooling.overridden() {
                // This session drives it now: its own override covers it.
                self.fans.stale_failed.remove(&id);
                continue;
            }
            if self.fans.stale_failed.contains(&id) {
                self.fans.stale_marker.cooling_devices.push(id);
                continue;
            }
            match cooling.restore_firmware_control() {
                Ok(()) => info!("Ventilateurs de {id} (session précédente) rendus au firmware"),
                Err(e) => {
                    warn!("Ventilateurs de {id} (session précédente) non rendus : {e}");
                    self.fans.stale_failed.insert(id.clone());
                    self.fans.stale_marker.cooling_devices.push(id);
                }
            }
        }
    }

    /// Ids of the devices whose fans are currently not under firmware control.
    pub(crate) fn overridden_cooling_ids(&mut self) -> Vec<String> {
        self.driver_devices
            .iter_mut()
            .filter_map(|d| {
                let id = d.info().id;
                d.cooling().filter(|c| c.overridden()).map(|_| id)
            })
            .collect()
    }

    /// Rewrite the crash marker when the set of overridden cooling devices changed.
    pub(crate) fn sync_cooling_marker(&mut self) {
        let before = self.fans.stale_marker.cooling_devices.len();
        self.restore_stale_cooling();
        let mut ids = self.overridden_cooling_ids();
        for id in &self.fans.stale_marker.cooling_devices {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        if ids != self.fans.marker_ids || before != self.fans.stale_marker.cooling_devices.len() {
            self.sync_fan_marker();
        }
    }

    /// Refresh live fan speeds and send due keep-alives (generic over every `Cooling`).
    pub(crate) fn poll_cooling(&mut self, refresh: bool) {
        for dev in &mut self.driver_devices {
            let id = dev.info().id;
            let Some(c) = dev.cooling() else {
                continue;
            };
            if refresh {
                c.refresh();
            }
            let Some(every) = c.keep_alive_interval() else {
                continue;
            };
            if !c.overridden() {
                self.fans.keepalive.remove(&id);
                continue;
            }
            let due = self
                .fans
                .keepalive
                .get(&id)
                .is_none_or(|at| at.elapsed() >= every);
            if due {
                if let Err(e) = c.keep_alive() {
                    error!("Maintien des ventilateurs de {id} impossible : {e}");
                }
                self.fans.keepalive.insert(id, Instant::now());
            }
        }
        self.sync_cooling_marker();
    }

    /// Temperatures the fan curves follow. A frozen reading counts as missing, which sends the
    /// fans to their fail-safe speed instead of leaving them on an old temperature.
    pub(crate) fn sensor_readings(&self) -> SensorReadings {
        let mut sensors = self.latest_sensors();
        if sensors.is_stale(Instant::now()) {
            sensors = HardwareSensorsSnapshot::default();
        }
        SensorReadings {
            cpu: sensors.cpu_temp_c,
            gpu_edge: self
                .last_tel
                .gpu
                .edge_temp_c
                .or(self.last_tel.gpu.hotspot_temp_c),
            gpu_hotspot: self
                .last_tel
                .gpu
                .hotspot_temp_c
                .or(self.last_tel.gpu.edge_temp_c),
            nvme: sensors.nvme_temp_c,
            motherboard: sensors.motherboard_temp_c,
        }
    }

    pub(crate) fn has_active_software_fan_curves(&self) -> bool {
        self.config
            .profiles
            .iter()
            .find(|p| p.name == self.config.active_profile)
            .is_some_and(|p| p.fan_rules.values().any(SoftwareFanRule::is_software_curve))
    }

    /// Evaluate and apply all active `SoftwareFanRule` entries (`Curve` / `Mix`) across `Cooling`
    /// devices, enforcing each fan's hardware safety floor and keeping the crash watchdog in sync.
    pub(crate) fn tick_software_fans(&mut self, dt_secs: f32) {
        let rules = self.config.active_profile_mut().fan_rules.clone();
        if rules.is_empty() {
            return;
        }
        let readings = self.sensor_readings();
        let cal_dev = self
            .fans
            .calibration
            .as_ref()
            .map(|c| (c.device_id.clone(), c.fan_id.clone()));

        let mut plan: Vec<(String, String, u8)> = Vec::new();
        for dev in &mut self.driver_devices {
            let dev_id = dev.info().id;
            let Some(c) = dev.cooling() else {
                continue;
            };
            for fan in c.fans() {
                if cal_dev
                    .as_ref()
                    .is_some_and(|(cd, cf)| cd == &dev_id && cf == &fan.id)
                {
                    continue;
                }
                let key = fan_rule_key(&dev_id, &fan.id);
                let Some(rule) = rules.get(&key) else {
                    continue;
                };
                if !rule.is_software_curve() {
                    continue;
                }
                let tracker = self.fans.trackers.entry(key).or_default();
                if let Some(target_duty) =
                    tracker.evaluate(rule, fan.min_pct, &readings, dt_secs, 2)
                {
                    plan.push((dev_id.clone(), fan.id, target_duty));
                }
            }
        }

        for (dev_id, fan_id, duty) in plan {
            let key = fan_rule_key(&dev_id, &fan_id);
            if self
                .set_device_fan(&dev_id, Some(&fan_id), FanTarget::Fixed(duty))
                .is_ok()
                && let Some(tr) = self.fans.trackers.get_mut(&key)
            {
                tr.mark_applied(duty);
            }
        }
    }

    /// Apply the active profile's `fan_rules` (e.g. after switching profiles or startup).
    pub(crate) fn apply_profile_fan_rules(&mut self) {
        self.fans.trackers.clear();
        let rules = self.config.active_profile_mut().fan_rules.clone();
        let readings = self.sensor_readings();
        let mut actions: Vec<(String, String, FanTarget, bool)> = Vec::new();

        for dev in &mut self.driver_devices {
            let dev_id = dev.info().id;
            let Some(c) = dev.cooling() else {
                continue;
            };
            for fan in c.fans() {
                let key = fan_rule_key(&dev_id, &fan.id);
                match rules.get(&key) {
                    Some(rule) if rule.mode == SoftwareFanMode::Fixed => {
                        actions.push((
                            dev_id.clone(),
                            fan.id,
                            FanTarget::Fixed(rule.fixed_pct),
                            false,
                        ));
                    }
                    Some(rule) if rule.is_software_curve() => {
                        let mut tr = SoftwareFanTracker::new();
                        if let Some(duty) = tr.evaluate(rule, fan.min_pct, &readings, 0.0, 1) {
                            actions.push((dev_id.clone(), fan.id, FanTarget::Fixed(duty), true));
                        }
                        self.fans.trackers.insert(key, tr);
                    }
                    _ => {
                        if fan.manual_pct.is_some() {
                            actions.push((dev_id.clone(), fan.id, FanTarget::Auto, false));
                        }
                    }
                }
            }
        }

        for (dev_id, fan_id, target, mark_tr) in actions {
            if self.set_device_fan(&dev_id, Some(&fan_id), target).is_ok()
                && mark_tr
                && let FanTarget::Fixed(d) = target
                && let Some(tr) = self.fans.trackers.get_mut(&fan_rule_key(&dev_id, &fan_id))
            {
                tr.mark_applied(d);
            }
        }
    }

    /// Begin a non-blocking step-by-step PWM <-> RPM calibration sweep on `(device_id, fan_id)`.
    pub(crate) fn start_fan_calibration(
        &mut self,
        device_id: &str,
        fan_id: &str,
    ) -> Result<(), String> {
        if self.fans.calibration.is_some() {
            return Err("Une calibration de ventilateur est déjà en cours".into());
        }
        let (fan_name, min_pct) = {
            let dev = self
                .device_mut(device_id)
                .ok_or_else(|| format!("Appareil introuvable : {device_id}"))?;
            let c = dev
                .cooling()
                .ok_or_else(|| format!("Ventilateurs non pilotables sur {device_id}"))?;
            let fan = c
                .fans()
                .into_iter()
                .find(|f| f.id == fan_id)
                .ok_or_else(|| format!("Ventilateur introuvable : {fan_id}"))?;
            (fan.name, fan.min_pct.min(100))
        };
        let fan_name = self
            .config
            .fan_names
            .get(&fan_rule_key(device_id, fan_id))
            .cloned()
            .unwrap_or(fan_name);
        let mut steps: Vec<u8> = [100u8, 80, 65, 50, 40, 30, 20, 10, 0]
            .into_iter()
            .filter(|&p| p >= min_pct)
            .collect();
        if !steps.contains(&min_pct) {
            steps.push(min_pct);
        }
        let first = steps[0];
        self.set_device_fan(device_id, Some(fan_id), FanTarget::Fixed(first))?;
        self.fans.calibration = Some(FanCalibrationState {
            device_id: device_id.to_string(),
            fan_id: fan_id.to_string(),
            fan_name,
            steps,
            step_idx: 0,
            step_started: Instant::now(),
            samples: Vec::new(),
        });
        Ok(())
    }

    pub(crate) fn cancel_fan_calibration(&mut self) {
        let Some(cal) = self.fans.calibration.take() else {
            return;
        };
        let _ = self.set_device_fan(&cal.device_id, Some(&cal.fan_id), FanTarget::Auto);
        self.apply_profile_fan_rules();
    }

    pub(super) fn tick_fan_calibration(&mut self, proxy: &EventLoopProxy<UserEvent>) {
        let Some(ref cal) = self.fans.calibration else {
            return;
        };
        let settle = if cal.step_idx == 0 {
            Duration::from_millis(2500)
        } else {
            Duration::from_millis(2000)
        };
        if cal.step_started.elapsed() < settle {
            return;
        }
        let (dev_id, fan_id, duty) = (
            cal.device_id.clone(),
            cal.fan_id.clone(),
            cal.steps[cal.step_idx],
        );
        let measured_rpm = self
            .device_mut(&dev_id)
            .and_then(|d| d.cooling())
            .and_then(|c| {
                c.refresh();
                c.fans()
                    .into_iter()
                    .find(|f| f.id == fan_id)
                    .and_then(|f| f.rpm)
            })
            .unwrap_or(0);

        let mut next_step: Option<u8> = None;
        let mut finished_samples: Option<Vec<(u8, u32)>> = None;
        if let Some(ref mut cal) = self.fans.calibration {
            cal.samples.push((duty, measured_rpm));
            cal.step_idx += 1;
            if cal.step_idx < cal.steps.len() {
                next_step = Some(cal.steps[cal.step_idx]);
                cal.step_started = Instant::now();
            } else {
                finished_samples = Some(cal.samples.clone());
            }
        }

        if let Some(next_duty) = next_step {
            let _ = self.set_device_fan(&dev_id, Some(&fan_id), FanTarget::Fixed(next_duty));
            self.push_state_if_visible(proxy);
        } else if let Some(samples) = finished_samples {
            self.fans.calibration = None;
            let _ = self.set_device_fan(&dev_id, Some(&fan_id), FanTarget::Auto);
            let result = FanCalibration::from_samples(samples);
            self.config
                .fan_calibrations
                .insert(fan_rule_key(&dev_id, &fan_id), result);
            self.apply_profile_fan_rules();
            self.persist_config();
            self.push_state_if_visible(proxy);
        }
    }

    pub(crate) fn restore_hardware_on_exit(&mut self) {
        self.stop_players();
        self.mic_meter = None;
        self.restore_power_plan();
        self.openrgb_server = None;
        self.input_engine.stop();
        reset_held_state();

        let lighting_cfgs = self.config.active_profile_mut().device_lighting.clone();
        for dev in &mut self.driver_devices {
            let id = dev.info().id;
            if let Some(lighting) = dev.lighting() {
                release_device_lighting(lighting, lighting_cfgs.get(&id));
            }
        }
        let mut remaining_cooling = Vec::new();
        for dev in &mut self.driver_devices {
            let id = dev.info().id;
            if let Some(c) = dev.cooling()
                && c.overridden()
                && let Err(e) = c.restore_firmware_control()
            {
                error!("Ventilateurs de {id} non rendus au firmware à la fermeture : {e}");
                remaining_cooling.push(id);
            }
        }

        let to_restore = self.curve_restore_configs();
        let mut remaining_wmi = Vec::new();
        for (dev_id, cfg) in to_restore {
            let applied = self
                .curve_cooling_for_mut(&dev_id)
                .map(|fc| fc.apply_channel_curve(&cfg))
                .unwrap_or_else(|| Err(anyhow::anyhow!("Contrôleur {dev_id} absent")));
            if let Err(e) = applied {
                error!(
                    "Restauration ventilateur {:?} ({dev_id}) impossible à la fermeture : {e}",
                    cfg.header
                );
                remaining_wmi.push(cfg);
            }
        }
        for st in self.curve_states.values_mut() {
            for tracker in &mut st.trackers {
                tracker.reset();
            }
        }
        let remaining_superio = opengear_mainboard::saved_superio_states();
        self.restore_stale_cooling();
        let remaining = self.with_stale_entries(fan_watchdog::FanOverrideMarker {
            pid: std::process::id(),
            wmi_restore: remaining_wmi,
            superio_restore: remaining_superio,
            cooling_devices: remaining_cooling,
        });
        if let Some(path) = &self.fans.marker_path {
            // An empty marker deletes the file.
            fan_watchdog::write_marker_at(path, &remaining);
        }
    }

    pub(crate) fn refresh_curve_states(&mut self) {
        let fresh = collect_curve_states(&mut self.driver_devices);
        let prev = std::mem::take(&mut self.curve_states);
        for (id, mut st) in fresh {
            if let Some(old) = prev.get(&id)
                && old.channels.len() == st.channels.len()
            {
                st.channels = old.channels.clone();
                st.trackers = old.trackers.clone();
            }
            self.curve_states.insert(id, st);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opengear_core::AppConfig;

    #[test]
    fn fans_do_not_follow_a_frozen_temperature() {
        let engine = BackendEngine::new_headless(
            std::env::temp_dir().join("opengear-frozen-sensor-test.toml"),
            AppConfig::default(),
            Vec::new(),
        );
        let set = |age: u64| {
            *engine.shared_sensors.lock().unwrap() = HardwareSensorsSnapshot {
                cpu_temp_c: Some(45.0),
                read_at: Instant::now().checked_sub(Duration::from_secs(age)),
                ..Default::default()
            };
            engine.sensor_readings().cpu
        };
        assert_eq!(set(3), Some(45.0));
        assert_eq!(set(60), None);
    }
}
