//! Onboard-memory scenarios: the user flashes a mouse profile from the UI while the simulated
//! mouse fails at every step of the write. The flash must always end as the original or the
//! intended image, or, when the mouse vanished mid-write, the error must be reported and the
//! backup taken before the write must bring the original back from the UI.

use super::Lab;
use crate::drivers::sim::{SimMouseSpec, logitech_mouse_bench};
use opengear_core::sim::{Fault, FaultRule, SimEvent};
use serde_json::{Value, json};

struct Mouse {
    lab: Lab,
    id: String,
}

fn bench(name: &str) -> Mouse {
    let spec = SimMouseSpec::wired(name);
    let id = spec.device_id();
    let (drivers, world) = logitech_mouse_bench(spec);
    let lab = Lab::start("onboard", drivers, world);
    assert!(
        lab.eng.driver_devices.iter().any(|d| d.info().id == id),
        "mouse {id} not discovered"
    );
    Mouse { lab, id }
}

impl Mouse {
    fn flash(&self) -> (Vec<u8>, Vec<u8>) {
        let f = self.lab.world[0].flash().expect("mouse flash");
        (f.original, f.current)
    }

    /// The user changes the report rate and the DPI stages of profile 1 and clicks "Flasher".
    fn flash_profile(&mut self) -> Result<Value, String> {
        self.lab.cmd(
            "device_onboard_flash_profile",
            json!({
                "device_id": self.id,
                "index": 0,
                "report_rate_hz": 500,
                "dpi_stages": [800, 1600, 3200],
            }),
        )
    }

    fn flash_writes(&self) -> usize {
        self.lab.world[0]
            .core()
            .events()
            .iter()
            .filter(
                |e| matches!(e, SimEvent::Write { what } if what.starts_with("hidpp.8100.write")),
            )
            .count()
    }

    fn backups(&mut self) -> Vec<String> {
        let res = self
            .lab
            .cmd("device_list_backups", json!({ "device_id": self.id }))
            .expect("list backups");
        res["backups"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|b| b["file"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    }
}

fn intended_image() -> (Vec<u8>, usize) {
    let mut m = bench("SIM LAB intended");
    m.flash_profile().expect("clean flash");
    let (original, current) = m.flash();
    assert_ne!(original, current, "the flash changed nothing");
    (current, m.flash_writes())
}

#[test]
fn user_flashes_a_profile_and_a_backup_is_kept() {
    let mut m = bench("SIM LAB clean");
    m.flash_profile().expect("flash");
    let (original, current) = m.flash();
    assert_ne!(original, current);
    assert!(!m.backups().is_empty(), "no backup taken before the write");
}

#[test]
fn any_fault_during_a_flash_ends_original_intended_or_restorable() {
    let (intended, writes) = intended_image();
    assert!(writes > 2);
    let mut restored = 0;
    for fault in [
        Fault::NoReply,
        Fault::IoError,
        Fault::Corrupt,
        Fault::Disconnect,
    ] {
        for skip in 0..writes {
            let mut m = bench(&format!("SIM LAB {fault:?} {skip}"));
            let hw = m.lab.world[0].clone();
            hw.core()
                .inject(FaultRule::new("hidpp.8100.write", fault).after(skip));
            let res = m.flash_profile();
            hw.core().clear_faults();
            let (original, current) = m.flash();
            if current == intended || current == original {
                assert!(
                    res.is_err() || current == intended,
                    "{fault:?}@{skip}: reported success but the flash is the original"
                );
                continue;
            }
            // Half-written flash: only acceptable when the mouse vanished mid-write, the error
            // was reported, and the pre-write backup restores the original from the UI.
            assert_eq!(
                fault,
                Fault::Disconnect,
                "{fault:?}@{skip}: flash left mixed"
            );
            assert!(
                res.is_err(),
                "{fault:?}@{skip}: half-written flash reported as OK"
            );
            hw.core().set_connected(true);
            m.lab.cmd("reconnect_all", json!({})).expect("reconnect");
            let backup = m
                .backups()
                .into_iter()
                .max()
                .expect("a backup must exist for a half-written flash");
            m.lab
                .cmd(
                    "device_restore_backup",
                    json!({ "device_id": m.id, "file": backup }),
                )
                .unwrap_or_else(|e| panic!("{fault:?}@{skip}: restore failed: {e}"));
            assert_eq!(
                m.flash().1,
                original,
                "{fault:?}@{skip}: restore incomplete"
            );
            restored += 1;
        }
    }
    assert!(
        restored > 0,
        "the unplug-then-restore path was never exercised"
    );
}
