//! OpenGear lab (stage 1): the real app engine, driven through the same IPC commands as the UI,
//! on simulated hardware with fault injection.
//!
//! Vendor crates model each device's firmware behind its real transport (feature `sim`, see
//! `opengear_core::sim`); the driver code is the production code. Scenarios act like a user
//! (commands, crash, unplug, restart) and every check reads the *simulated hardware*, never what
//! the driver or the engine believe:
//! - a fan or pump never ran below its documented floor;
//! - whenever hardware is not under firmware control, the crash marker lists it;
//! - after a clean exit, or a crash followed by the watchdog, every fan is back under firmware.
//!
//! Test-only: nothing here is compiled into the application.

mod cooling;
mod onboard;
mod ram;

use crate::fan_watchdog;
use crate::ui::backend::BackendEngine;
use opengear_core::AppConfig;
use opengear_core::driver::Driver;
use opengear_core::sim::{SimChannel, SimEvent, SimWorld};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Per-run scratch folder under the system temp dir; process-wide data root for backups.
fn scratch_dir(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let root = opengear_core::sim::use_data_root(
        std::env::temp_dir().join(format!("opengear_lab_{}", std::process::id())),
    );
    let dir = root.join(format!("{tag}_{}", NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).expect("lab scratch dir");
    dir
}

/// A running app engine on simulated hardware.
pub(crate) struct Lab {
    pub eng: BackendEngine,
    pub world: SimWorld,
    dir: PathBuf,
}

impl Lab {
    /// Start the engine like the app does: discover every driver (experimental ones the user
    /// enabled), with a fresh config and its own crash-marker file.
    pub fn start(tag: &str, drivers: Vec<Box<dyn Driver>>, world: SimWorld) -> Self {
        Self::start_in(scratch_dir(tag), drivers, world)
    }

    fn start_in(dir: PathBuf, drivers: Vec<Box<dyn Driver>>, world: SimWorld) -> Self {
        // Like the app: the profiles saved by a previous session are loaded (their fan rules
        // are applied at startup).
        let config = AppConfig {
            experimental_drivers: experimental_names(&drivers),
            ..AppConfig::load(&dir.join("profiles.toml")).unwrap_or_default()
        };
        let devices = crate::ui::devices::discover_all(&drivers, &config.experimental_drivers);
        let mut eng = BackendEngine::new_headless(dir.join("profiles.toml"), config, devices);
        eng.drivers = drivers;
        eng.fan_marker_path = Some(dir.join("fan_override.json"));
        eng.arm_cooling_on_start();
        Self { eng, world, dir }
    }

    /// Same entry point as the UI (`window.ipc.postMessage` → `handle_cmd`).
    pub fn cmd(&mut self, name: &str, payload: Value) -> Result<Value, String> {
        let res = self.eng.handle_cmd(name, &payload, None);
        self.check_always();
        res
    }

    /// One pass of the backend's periodic cooling work (live speeds, keep-alives, marker sync).
    pub fn tick(&mut self) {
        self.eng.poll_cooling(true);
        self.check_always();
    }

    pub fn marker_path(&self) -> PathBuf {
        self.dir.join("fan_override.json")
    }

    pub fn marker(&self) -> Option<fan_watchdog::FanOverrideMarker> {
        fan_watchdog::read_marker_at(&self.marker_path())
    }

    /// Invariants that must hold after every user action.
    pub fn check_always(&self) {
        assert_floors_respected(&self.world);
        assert_marker_covers_hardware(&self.world, self.marker().as_ref());
    }

    /// Clean exit (window closed / tray "Quitter"): the engine restores, then is dropped.
    pub fn exit(mut self) -> Stopped {
        self.eng.restore_hardware_on_exit();
        let drivers = std::mem::take(&mut self.eng.drivers);
        drop(self.eng);
        Stopped {
            world: self.world,
            drivers,
            dir: self.dir,
        }
    }

    /// The process dies (`taskkill /F`, crash): no restore, no destructor runs.
    pub fn crash(mut self) -> Stopped {
        let drivers = std::mem::take(&mut self.eng.drivers);
        std::mem::forget(self.eng);
        Stopped {
            world: self.world,
            drivers,
            dir: self.dir,
        }
    }
}

/// The app is gone; its hardware, drivers and marker file remain.
pub(crate) struct Stopped {
    pub world: SimWorld,
    drivers: Vec<Box<dyn Driver>>,
    dir: PathBuf,
}

impl Stopped {
    fn marker_path(&self) -> PathBuf {
        self.dir.join("fan_override.json")
    }

    pub fn marker(&self) -> Option<fan_watchdog::FanOverrideMarker> {
        fan_watchdog::read_marker_at(&self.marker_path())
    }

    /// The hidden watchdog process (`opengear --fan-watchdog <pid>`) after its parent died:
    /// rediscover through fresh driver objects and give the marker's devices back to firmware.
    pub fn run_watchdog(&self) -> Vec<String> {
        let Some(marker) = self.marker() else {
            return Vec::new();
        };
        let enabled = experimental_names(&self.drivers);
        let (logs, remaining) = fan_watchdog::restore_from_marker_with(
            &marker,
            |_| Err("pas de BIOS simulé".into()),
            |ids| fan_watchdog::rediscover_and_restore_with(&self.drivers, &enabled, ids),
        );
        write_or_clear(&self.marker_path(), remaining.as_ref());
        logs
    }

    /// Next launch of the app (not elevated): stale-marker recovery, then a fresh engine on the
    /// same data folder.
    pub fn relaunch(self) -> Lab {
        if let Some(marker) = self.marker() {
            let enabled = experimental_names(&self.drivers);
            let (_, remaining) = fan_watchdog::recover_marker_with(
                &marker,
                false,
                |m| (Vec::new(), Some(m.clone())),
                |ids| fan_watchdog::rediscover_and_restore_with(&self.drivers, &enabled, ids),
            );
            write_or_clear(&self.marker_path(), remaining.as_ref());
        }
        Lab::start_in(self.dir, self.drivers, self.world)
    }
}

fn write_or_clear(path: &Path, marker: Option<&fan_watchdog::FanOverrideMarker>) {
    match marker {
        Some(m) => fan_watchdog::write_marker_at(path, m),
        None => fan_watchdog::clear_marker_at(path),
    }
}

/// The lab enables every experimental driver it is given, as a user opting in would.
fn experimental_names(drivers: &[Box<dyn Driver>]) -> BTreeSet<String> {
    drivers
        .iter()
        .filter(|d| d.experimental())
        .map(|d| d.name().to_string())
        .collect()
}

// ---- Invariants (read the simulated hardware only) -------------------------------------------

/// No fan or pump ever ran below the floor documented for its hardware.
pub(crate) fn assert_floors_respected(world: &SimWorld) {
    for hw in world {
        let floors: Vec<_> = hw
            .channels()
            .into_iter()
            .map(|c| (c.id, c.floor_pct))
            .collect();
        for ev in hw.core().events() {
            if let SimEvent::FanDuty { channel, pct } = &ev {
                let floor = floors
                    .iter()
                    .find(|(id, _)| id == channel)
                    .map(|(_, f)| *f)
                    .unwrap_or(45);
                assert!(
                    *pct >= floor,
                    "{}: channel {channel} ran at {pct} % (floor {floor} %)",
                    hw.core().id()
                );
            }
        }
    }
}

/// A channel needs no further care: the firmware drives it, or it is pinned at full speed (the
/// documented fail-safe of hardware without a firmware fan mode, e.g. Platinum fans).
pub(crate) fn is_released(c: &SimChannel) -> bool {
    c.firmware_control || c.duty_pct == Some(100)
}

/// Every device with a channel that is not released is listed in the crash marker, so a crash
/// at this instant would still be recovered.
pub(crate) fn assert_marker_covers_hardware(
    world: &SimWorld,
    marker: Option<&fan_watchdog::FanOverrideMarker>,
) {
    for hw in world {
        let manual: Vec<_> = hw
            .channels()
            .into_iter()
            .filter(|c| !is_released(c))
            .map(|c| c.id)
            .collect();
        if manual.is_empty() {
            continue;
        }
        let listed =
            marker.is_some_and(|m| m.cooling_devices.iter().any(|id| id == hw.core().id()));
        assert!(
            listed,
            "{}: channels {manual:?} are under manual control but the crash marker does not list \
             the device (a crash now would leave them there)",
            hw.core().id()
        );
    }
}

/// Every channel of every device is released (firmware control or full-speed fail-safe).
pub(crate) fn assert_all_released(world: &SimWorld) {
    for hw in world {
        for c in hw.channels() {
            assert!(
                is_released(&c),
                "{}: channel {} left at {:?} % instead of firmware control",
                hw.core().id(),
                c.id,
                c.duty_pct
            );
        }
    }
}
