//! Cooling scenarios: fans and pumps driven like a user would, with crashes, unplugs and faults.
//!
//! Bench: one simulated device of every Corsair cooling family (Asetek and Platinum AIOs, HXi
//! PSU, Bragi hub with fan/pump/unknown slots, Commander Pro), discovered by the real drivers.

use super::{Lab, assert_all_released, assert_marker_covers_hardware, is_released};
use crate::drivers::sim::{SimCorsairSpec, corsair_bench};
use opengear_core::sim::{Fault, FaultRule, SimEvent};
use serde_json::json;

fn bench(tag: &str) -> Lab {
    let (drivers, world) = corsair_bench(&SimCorsairSpec::one_of_each());
    let lab = Lab::start(tag, drivers, world);
    let open: Vec<String> = lab.eng.driver_devices.iter().map(|d| d.info().id).collect();
    for hw in &lab.world {
        assert!(
            open.iter().any(|id| id == hw.core().id()),
            "{} not discovered (open: {open:?})",
            hw.core().id()
        );
    }
    lab
}

fn world_ids(lab: &Lab) -> Vec<String> {
    lab.world
        .iter()
        .map(|h| h.core().id().to_string())
        .collect()
}

fn fans_of(lab: &mut Lab, id: &str) -> Vec<String> {
    lab.eng
        .device_mut(id)
        .and_then(|d| d.cooling())
        .map(|c| c.fans().into_iter().map(|f| f.id).collect())
        .unwrap_or_default()
}

/// The user moves every fan slider of every device to `pct`; returns the failures.
fn set_every_fan(lab: &mut Lab, pct: u8) -> Vec<String> {
    let mut failures = Vec::new();
    for id in world_ids(lab) {
        for fan in fans_of(lab, &id) {
            let payload = json!({ "device": id, "fan": fan, "target": pct });
            if let Err(e) = lab.cmd("device_fan_set", payload) {
                failures.push(format!("{id}/{fan}: {e}"));
            }
        }
    }
    failures
}

fn manual_devices(lab: &Lab) -> Vec<String> {
    lab.world
        .iter()
        .filter(|h| h.channels().iter().any(|c| !is_released(c)))
        .map(|h| h.core().id().to_string())
        .collect()
}

#[test]
fn user_forces_every_fan_below_its_floor_then_quits() {
    let mut lab = bench("cool_quit");
    assert_eq!(set_every_fan(&mut lab, 0), Vec::<String>::new());
    // Every family really went manual, clamped to its floor (checked on every command).
    assert_eq!(manual_devices(&lab).len(), lab.world.len());
    let stopped = lab.exit();
    assert_all_released(&stopped.world);
    assert!(stopped.marker().is_none(), "marker left after a clean exit");
}

#[test]
fn crash_then_watchdog_gives_every_fan_back() {
    let mut lab = bench("cool_crash");
    assert!(set_every_fan(&mut lab, 55).is_empty());
    let manual = manual_devices(&lab);
    let stopped = lab.crash();
    let marker = stopped.marker().expect("crash marker");
    for id in &manual {
        assert!(
            marker.cooling_devices.contains(id),
            "{id} missing from marker"
        );
    }
    stopped.run_watchdog();
    assert_all_released(&stopped.world);
    assert!(stopped.marker().is_none());
}

#[test]
fn device_unplugged_during_the_crash_is_restored_at_next_launch() {
    let mut lab = bench("cool_unplug");
    assert!(set_every_fan(&mut lab, 60).is_empty());
    let aio = lab.world[0].clone();
    let aio_id = aio.core().id().to_string();
    let stopped = lab.crash();
    aio.core().set_connected(false);
    stopped.run_watchdog();
    // Everything reachable was restored; the unplugged AIO stays listed.
    let marker = stopped.marker().expect("marker keeps the unplugged device");
    assert_eq!(marker.cooling_devices, vec![aio_id]);
    aio.core().set_connected(true);
    aio.core().clear_events();
    // Next launch: the AIO is given back before the profile's saved fan rules run again.
    let lab = stopped.relaunch();
    assert!(
        aio.core()
            .events()
            .iter()
            .any(|e| matches!(e, SimEvent::FanFirmware { .. })),
        "the AIO left manual by the crashed session was not given back at launch"
    );
    assert!(lab.eng.fans.stale_marker.cooling_devices.is_empty());
    let stopped = lab.exit();
    assert_all_released(&stopped.world);
    assert!(stopped.marker().is_none());
}

#[test]
fn stale_entry_survives_a_new_session_until_the_device_is_back() {
    let mut lab = bench("cool_stale");
    assert!(set_every_fan(&mut lab, 60).is_empty());
    let aio = lab.world[0].clone();
    let aio_id = aio.core().id().to_string();
    let stopped = lab.crash();
    aio.core().set_connected(false);
    stopped.run_watchdog();
    // The app is started again while the AIO is still unplugged. Startup applies the saved fan
    // rules (rewriting the marker), then the user drives another device: the AIO (still manual
    // in hardware) must stay listed throughout.
    let mut lab = stopped.relaunch();
    assert!(
        lab.marker()
            .is_some_and(|m| m.cooling_devices.contains(&aio_id)),
        "startup dropped the stale entry for the unplugged AIO"
    );
    let psu = lab.world[2].core().id().to_string();
    let fan = fans_of(&mut lab, &psu)[0].clone();
    lab.cmd(
        "device_fan_set",
        json!({ "device": psu, "fan": fan, "target": 70 }),
    )
    .unwrap();
    let marker = lab.marker().expect("marker");
    assert!(
        marker.cooling_devices.contains(&aio_id),
        "stale entry for the unplugged AIO was dropped: {:?}",
        marker.cooling_devices
    );
    // The AIO is plugged back while the app runs: it is picked up and handled.
    aio.core().set_connected(true);
    lab.cmd("reconnect_all", json!({})).expect("reconnect");
    lab.tick();
    assert!(lab.eng.fans.stale_marker.cooling_devices.is_empty());
    let stopped = lab.exit();
    assert_all_released(&stopped.world);
    assert!(stopped.marker().is_none());
}

const FAULTS: [Fault; 4] = [
    Fault::NoReply,
    Fault::IoError,
    Fault::Corrupt,
    Fault::Disconnect,
];

/// Every fault kind, hitting the n-th operation of every device while the user sets the fans:
/// whatever fails, hardware left manual is always in the crash marker, nothing runs under its
/// floor, and once the fault is gone a clean exit (plus the watchdog if needed) releases all.
#[test]
fn any_fault_while_setting_fans_is_always_recoverable() {
    let mut failed = 0;
    for fault in FAULTS {
        for skip in 0..14 {
            let mut lab = bench("cool_fault_set");
            for hw in &lab.world {
                hw.core().inject(FaultRule::new("", fault).after(skip));
            }
            failed += usize::from(!set_every_fan(&mut lab, 50).is_empty());
            lab.tick();
            for hw in &lab.world {
                hw.core().clear_faults();
                hw.core().set_connected(true);
            }
            let stopped = lab.exit();
            assert_marker_covers_hardware(&stopped.world, stopped.marker().as_ref());
            stopped.run_watchdog();
            assert!(
                stopped
                    .world
                    .iter()
                    .all(|h| h.channels().iter().all(is_released)),
                "{fault:?} after {skip} ops: {:?}",
                stopped
                    .world
                    .iter()
                    .flat_map(|h| h.channels())
                    .filter(|c| !is_released(c))
                    .collect::<Vec<_>>()
            );
        }
    }
    assert!(failed > 20, "faults barely exercised: {failed} failed runs");
}

/// The restore at exit fails (device mute, broken, unplugged): the marker must keep every device
/// still manual, and the watchdog finishes the job once the device answers again.
#[test]
fn failed_restore_at_exit_is_finished_by_the_watchdog() {
    for fault in FAULTS {
        let mut lab = bench("cool_fault_exit");
        assert!(set_every_fan(&mut lab, 50).is_empty());
        for hw in &lab.world {
            hw.core().inject(FaultRule::new("", fault).forever());
        }
        let stopped = lab.exit();
        assert_marker_covers_hardware(&stopped.world, stopped.marker().as_ref());
        for hw in &stopped.world {
            hw.core().clear_faults();
            hw.core().set_connected(true);
        }
        stopped.run_watchdog();
        assert_all_released(&stopped.world);
        assert!(stopped.marker().is_none(), "{fault:?}: marker left");
    }
}

#[test]
fn keep_alives_never_change_the_requested_duty() {
    let mut lab = bench("cool_tick");
    assert!(set_every_fan(&mut lab, 65).is_empty());
    let before: Vec<_> = lab.world.iter().map(|h| h.channels()).collect();
    for _ in 0..3 {
        lab.tick();
    }
    let after: Vec<_> = lab.world.iter().map(|h| h.channels()).collect();
    assert_eq!(before, after);
    assert_all_released(&lab.exit().world);
}
