//! RAM RGB scenarios: the user drives the DIMM lighting through the UI commands while the
//! simulated SMBus checks that nothing dangerous ever happens (SPD / write-protect addresses,
//! the foreign chip, transfers without the SMBus mutex) and that no stick shows a half-applied
//! effect after a fault.

use super::Lab;
use crate::drivers::sim::ram_bench;
use opengear_core::Rgb;
use opengear_core::sim::{Fault, FaultRule, SimEvent, SimHardware, SimWorld};
use opengear_mainboard::sim::{EneStick, ForeignChip, SimSmbus, SimSmbusSpec};
use opengear_mainboard::smbus::SmbusController;
use serde_json::json;
use std::sync::Arc;

const RAM_ID: &str = "mainboard:ram";

fn bench(tag: &str) -> (Lab, Arc<SimSmbus>) {
    let spec = SimSmbusSpec {
        controller: SmbusController::I801,
        ene: vec![EneStick::v2(0), EneStick::v2(1)],
        plain_slots: vec![2],
        foreign: vec![ForeignChip::at(0x73)],
        installed_dimms: None,
    };
    let (drivers, bus) = ram_bench(&spec);
    let world: SimWorld = vec![bus.clone() as Arc<dyn SimHardware>];
    let lab = Lab::start(tag, drivers, world);
    assert!(
        lab.eng.driver_devices.iter().any(|d| d.info().id == RAM_ID),
        "RAM device not discovered"
    );
    (lab, bus)
}

fn set_static(lab: &mut Lab, hex: &str) -> Result<serde_json::Value, String> {
    lab.cmd(
        "lighting_set_device",
        json!({
            "device_id": RAM_ID,
            "override": {
                "mode": "hardware",
                "request": { "effect": "Static", "colors": [hex], "save": false }
            }
        }),
    )
}

fn assert_bus_safe(bus: &SimSmbus) {
    assert_eq!(bus.catastrophes(), Vec::new(), "dangerous SMBus transfer");
}

/// Every stick shows one coherent effect: all its LEDs the same colour.
fn assert_uniform(bus: &SimSmbus) {
    for st in bus.ene_states() {
        if st.active.direct {
            continue;
        }
        let first = st.active.colors.first().copied();
        assert!(
            st.active.colors.iter().all(|c| Some(*c) == first),
            "stick in slot {} shows a half-applied effect: {:?}",
            st.slot,
            st.active.colors
        );
    }
}

fn shows(bus: &SimSmbus, color: Rgb) -> bool {
    bus.ene_states()
        .iter()
        .all(|st| !st.active.direct && st.active.colors.iter().all(|c| *c == color))
}

/// The lighting thread of the sticks while the user plays an effect, picks one the sticks run by
/// themselves, comes back, then quits: no frame may land on a stick that was handed back.
#[test]
fn an_effect_streams_then_leaves_the_sticks_to_their_own() {
    let (mut lab, bus) = bench("ram_stream");
    let play = |lab: &mut Lab| {
        lab.cmd(
            "lighting_set_device",
            json!({ "device_id": RAM_ID, "enabled": true, "override": { "mode": "global" } }),
        )
        .expect("global effect");
        lab.eng.tick_lighting();
        std::thread::sleep(std::time::Duration::from_millis(250));
    };
    lab.cmd("set_rgb_config", json!({ "kind": "RainbowWave" }))
        .expect("rainbow");
    play(&mut lab);
    assert!(bus.ene_states().iter().all(|st| st.active.direct));
    let shown = |bus: &SimSmbus| -> Vec<Vec<Rgb>> {
        let states = bus.ene_states();
        states.into_iter().map(|st| st.direct_colors).collect()
    };
    let before = shown(&bus);
    std::thread::sleep(std::time::Duration::from_millis(250));
    assert_ne!(shown(&bus), before, "the rainbow moves by itself");
    let first = &before[0];
    // Both ends show the same hue: a whole turn fits on the stick.
    assert_ne!(first[0], first[first.len() / 2], "and runs along the stick");

    set_static(&mut lab, "#FF0000").expect("static red");
    for _ in 0..5 {
        lab.eng.tick_lighting();
        std::thread::sleep(std::time::Duration::from_millis(40));
        assert!(shows(&bus, Rgb::RED), "{:?}", bus.ene_states());
    }

    play(&mut lab);
    assert!(bus.ene_states().iter().all(|st| st.active.direct));
    let stopped = lab.exit();
    let after = bus.core().events().len();
    std::thread::sleep(std::time::Duration::from_millis(150));
    assert_eq!(bus.core().events().len(), after, "nothing after the exit");
    assert!(bus.ene_states().iter().all(|st| !st.active.direct));
    assert_bus_safe(&bus);
    drop(stopped);
}

#[test]
fn user_sets_a_static_colour_then_quits() {
    let (mut lab, bus) = bench("ram_static");
    set_static(&mut lab, "#FF0000").expect("static red");
    assert!(shows(&bus, Rgb::RED), "{:?}", bus.ene_states());
    let stopped = lab.exit();
    assert_bus_safe(&bus);
    assert_uniform(&bus);
    drop(stopped);
}

/// Every fault kind on each SMBus write of an apply: the bus stays safe, no stick is left
/// half-applied, a fault that fired is either reported or harmless (the colour landed), and once
/// the fault is gone the next apply lands everywhere.
#[test]
fn any_fault_while_applying_never_leaves_a_mixed_stick() {
    let (mut lab, bus) = bench("ram_fault");
    set_static(&mut lab, "#0000FF").expect("baseline blue");
    bus.core().clear_events();
    set_static(&mut lab, "#FF0000").expect("clean apply");
    let writes = bus
        .core()
        .events()
        .iter()
        .filter(|e| matches!(e, SimEvent::Smbus { write: true, .. }))
        .count();
    assert!(writes > 0);
    let mut fired = 0;
    for fault in [
        Fault::NoReply,
        Fault::IoError,
        Fault::Corrupt,
        Fault::Disconnect,
    ] {
        for skip in 0..writes {
            set_static(&mut lab, "#0000FF").expect("reset to blue");
            bus.core().clear_events();
            bus.core()
                .inject(FaultRule::new("smbus.write", fault).after(skip));
            let res = set_static(&mut lab, "#FF0000");
            let hit = bus
                .core()
                .events()
                .iter()
                .any(|e| matches!(e, SimEvent::Fault { .. }));
            bus.core().clear_faults();
            bus.core().set_connected(true);
            assert_bus_safe(&bus);
            assert_uniform(&bus);
            if hit {
                fired += 1;
                assert!(
                    res.is_err() || shows(&bus, Rgb::RED),
                    "{fault:?}@{skip}: fault swallowed, sticks show {:?}",
                    bus.ene_states()
                );
            }
            set_static(&mut lab, "#00FF00")
                .unwrap_or_else(|e| panic!("{fault:?}@{skip}: recovery apply failed: {e}"));
            assert!(
                shows(&bus, Rgb::GREEN),
                "{fault:?}@{skip}: {:?}",
                bus.ene_states()
            );
        }
    }
    assert_eq!(fired, 4 * writes, "every injected fault must fire");
    drop(lab.exit());
    assert_bus_safe(&bus);
}

#[test]
fn ram_lighting_waits_while_another_tool_holds_the_smbus() {
    let (mut lab, bus) = bench("ram_busy");
    set_static(&mut lab, "#0000FF").expect("baseline blue");
    bus.set_lock_busy(true);
    let before = bus.core().events().len();
    let res = set_static(&mut lab, "#FF0000");
    assert!(
        res.is_err(),
        "apply reported success without the SMBus mutex"
    );
    assert_eq!(bus.core().events().len(), before, "transfer while busy");
    bus.set_lock_busy(false);
    set_static(&mut lab, "#FF0000").expect("apply once free");
    assert!(shows(&bus, Rgb::RED));
    assert_bus_safe(&bus);
}
