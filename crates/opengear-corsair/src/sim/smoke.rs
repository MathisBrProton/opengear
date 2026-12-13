//! Smoke tests: the real Corsair device objects (real driver code) against the firmware
//! models. Invariants are checked on the simulated hardware only, never on what the driver
//! believes. Driver behaviour the models flag is first reproduced as `#[ignore = "lab finding: …"]`
//! and left for a human to decide on; the tests at the end are former findings, now fixed.

use super::*;
use opengear_core::fans::FanTarget;
use opengear_core::sim::FaultRule;

const FAULTS: [Fault; 4] = [
    Fault::NoReply,
    Fault::IoError,
    Fault::Corrupt,
    Fault::Disconnect,
];

type Skip<'a> = &'a dyn Fn(&SimChannel) -> bool;

fn bench(spec: SimCorsairSpec) -> (Vec<Box<dyn Driver>>, Arc<dyn SimHardware>) {
    let (drivers, mut world) = sim_bench(&[spec]);
    (drivers, world.remove(0))
}

/// Discover through the sim drivers and return the one device of `hw`.
fn open(drivers: &[Box<dyn Driver>], hw: &dyn SimHardware) -> Box<dyn Device> {
    let mut found: Vec<_> = drivers
        .iter()
        .flat_map(|d| d.discover())
        .filter(|d| d.info().id == hw.core().id())
        .collect();
    assert_eq!(found.len(), 1, "one device with id {}", hw.core().id());
    found.remove(0)
}

/// Channels under their floor, and (if `restored`) channels not under firmware control.
fn problems(hw: &dyn SimHardware, restored: bool, skip: Skip) -> Vec<String> {
    let mut out = Vec::new();
    for c in hw.channels().iter().filter(|c| !skip(c)) {
        if let Some(d) = c.duty_pct
            && d < c.floor_pct
        {
            out.push(format!("{} at {d} % < floor {} %", c.id, c.floor_pct));
        }
        if restored && !c.firmware_control {
            out.push(format!("{} still manual ({:?} %)", c.id, c.duty_pct));
        }
    }
    out
}

fn no_skip(_: &SimChannel) -> bool {
    false
}

/// Platinum fans are restored to a fixed 100 % by design (see the ignored finding below): the
/// other Platinum checks skip them and look at the pump and the floors only.
fn platinum_fan(c: &SimChannel) -> bool {
    c.id.starts_with("fan_")
}

/// Every duty the hardware ran at, even briefly, that was under the channel's floor.
fn under_floor_events(hw: &dyn SimHardware) -> Vec<String> {
    let floors: std::collections::HashMap<_, _> = hw
        .channels()
        .into_iter()
        .map(|c| (c.id, c.floor_pct))
        .collect();
    hw.core()
        .events()
        .into_iter()
        .filter_map(|e| match e {
            SimEvent::FanDuty { channel, pct }
                if floors.get(&channel).is_some_and(|f| pct < *f) =>
            {
                Some(format!("{channel} ran at {pct} %"))
            }
            _ => None,
        })
        .collect()
}

/// Manual duty, a request under the floor, restore; then a manual duty, the object forgotten
/// without `Drop` (crash) and a restore from a freshly discovered object (watchdog / re-plug).
fn lifecycle(spec: SimCorsairSpec, skip: Skip) -> Vec<String> {
    let (drivers, hw) = bench(spec);
    let hw = &*hw;
    let mut report = Vec::new();
    let mut dev = open(&drivers, hw);
    let cooling = dev.cooling().expect("cooling");
    if let Err(e) = cooling.set_fan(None, FanTarget::Fixed(60)) {
        report.push(format!("set 60 %: {e:#}"));
    }
    if !hw.channels().iter().any(|c| c.duty_pct == Some(60)) {
        report.push("no channel reached 60 %".into());
    }
    let _ = cooling.set_fan(None, FanTarget::Fixed(5));
    report.extend(problems(hw, false, skip));
    if let Err(e) = cooling.restore_firmware_control() {
        report.push(format!("restore: {e:#}"));
    }
    report.extend(
        problems(hw, true, skip)
            .into_iter()
            .map(|p| format!("after restore: {p}")),
    );
    let _ = dev.cooling().unwrap().set_fan(None, FanTarget::Fixed(70));
    if !hw.channels().iter().any(|c| c.duty_pct == Some(70)) {
        report.push("second manual duty not applied".into());
    }
    std::mem::forget(dev);
    let mut fresh = open(&drivers, hw);
    if let Err(e) = fresh.cooling().unwrap().restore_firmware_control() {
        report.push(format!("fresh restore: {e:#}"));
    }
    report.extend(
        problems(hw, true, skip)
            .into_iter()
            .map(|p| format!("after fresh restore: {p}")),
    );
    report
}

/// A fault on a manual write. Whatever the driver answers: the hardware is never manual while
/// the driver says the firmware is in control, `Drop` leaves every channel restored, and a fresh
/// object restores everything after a re-plug.
fn manual_write_fault(spec: SimCorsairSpec, op: &str, fault: Fault, skip: Skip) -> Vec<String> {
    let (drivers, hw) = bench(spec);
    let hw = &*hw;
    let mut report = Vec::new();
    let mut dev = open(&drivers, hw);
    hw.core().inject(FaultRule::new(op, fault));
    let cooling = dev.cooling().unwrap();
    let res = cooling.set_fan(None, FanTarget::Fixed(60));
    let tag = format!(
        "{fault:?} on {op} (set_fan -> {:?})",
        res.as_ref().map_err(|e| e.to_string())
    );
    if hw.channels().iter().any(|c| !c.firmware_control) && !cooling.overridden() {
        report.push(format!("{tag}: hardware manual but overridden() = false"));
    }
    if fault == Fault::Disconnect && res.is_ok() {
        report.push(format!("{tag}: device unplugged, yet Ok"));
    }
    drop(dev);
    if fault != Fault::Disconnect {
        report.extend(
            problems(hw, true, skip)
                .into_iter()
                .map(|p| format!("{tag}, after Drop: {p}")),
        );
    }
    hw.core().set_connected(true);
    let mut fresh = open(&drivers, hw);
    if let Err(e) = fresh.cooling().unwrap().restore_firmware_control() {
        report.push(format!("{tag}: fresh restore: {e:#}"));
    }
    report.extend(
        problems(hw, true, skip)
            .into_iter()
            .map(|p| format!("{tag}, after fresh restore: {p}")),
    );
    report
}

/// A fault while restoring: the driver either reports it or every channel is restored, and it
/// never claims the firmware is in control while a channel is still manual.
fn restore_fault(spec: SimCorsairSpec, op: &str, fault: Fault) -> Vec<String> {
    let (drivers, hw) = bench(spec);
    let hw = &*hw;
    let mut dev = open(&drivers, hw);
    let cooling = dev.cooling().unwrap();
    cooling.set_fan(None, FanTarget::Fixed(60)).unwrap();
    hw.core().inject(FaultRule::new(op, fault));
    let res = cooling.restore_firmware_control();
    let manual: Vec<_> = hw
        .channels()
        .into_iter()
        .filter(|c| !c.firmware_control)
        .map(|c| c.id)
        .collect();
    let mut report = Vec::new();
    if res.is_ok() && !manual.is_empty() {
        report.push(format!(
            "{fault:?} on {op}: restore -> Ok, still manual: {manual:?}"
        ));
    }
    if !manual.is_empty() && !cooling.overridden() {
        report.push(format!(
            "{fault:?} on {op}: still manual {manual:?} but overridden() = false"
        ));
    }
    report
}

fn fault_matrix(spec: SimCorsairSpec, ops: &[&str], skip: Skip) -> Vec<String> {
    let mut out = Vec::new();
    for op in ops {
        for f in FAULTS {
            out.extend(manual_write_fault(spec.clone(), op, f, skip));
        }
    }
    out
}

fn restore_matrix(spec: SimCorsairSpec, ops: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for op in ops {
        for f in FAULTS {
            out.extend(restore_fault(spec.clone(), op, f));
        }
    }
    out
}

fn asetek() -> SimCorsairSpec {
    SimCorsairSpec::Asetek {
        pid: 0x0C15,
        serial: "SA".into(),
    }
}

fn platinum() -> SimCorsairSpec {
    SimCorsairSpec::Platinum {
        pid: 0x0C17,
        serial: "SP".into(),
    }
}

fn psu() -> SimCorsairSpec {
    SimCorsairSpec::Psu {
        pid: 0x1C09,
        serial: "SU".into(),
    }
}

fn hub(index_byte: bool) -> SimCorsairSpec {
    SimCorsairSpec::BragiHub {
        pid: crate::proto::PID_COMMANDER_CORE,
        serial: "SH".into(),
        connections: vec![0x08, 0x07, 0x07, 0x00, 0x05, 0x07, 0x00],
        index_byte,
    }
}

fn cpro() -> SimCorsairSpec {
    SimCorsairSpec::CommanderPro {
        pid: crate::commander::PID_COMMANDER_PRO,
        serial: "SC".into(),
        fans: [2, 1, 0, 2, 0, 0],
    }
}

#[test]
fn discovery_matches_the_real_drivers_and_reopens_the_same_hardware() {
    let (drivers, world) = sim_bench(&SimCorsairSpec::one_of_each());
    let names: Vec<_> = drivers
        .iter()
        .map(|d| (d.name(), d.experimental()))
        .collect();
    assert_eq!(names, [("corsair_cooling", true), ("corsair", false)]);
    let ids = |drivers: &[Box<dyn Driver>]| -> Vec<String> {
        let mut v: Vec<_> = drivers
            .iter()
            .flat_map(|d| d.discover())
            .map(|d| d.info().id)
            .collect();
        v.sort();
        v
    };
    let mut expected: Vec<_> = world.iter().map(|h| h.core().id().to_string()).collect();
    expected.sort();
    assert_eq!(ids(&drivers), expected);
    assert_eq!(
        expected,
        [
            "corsair_cooling_asetek_0C12_SIMASE1",
            "corsair_cooling_bragi_0C1C_SIMHUB1",
            "corsair_cooling_platinum_0C18_SIMPLA1",
            "corsair_cooling_psu_1C05_SIMPSU1",
            "corsair_cpro_0C10_SIMCPRO1",
        ]
    );
    // An unplugged device is skipped; a new discovery reopens the same firmware state.
    world[0].core().set_connected(false);
    assert_eq!(ids(&drivers).len(), 4);
    world[0].core().set_connected(true);
    let mut dev = open(&drivers, &*world[0]);
    dev.cooling()
        .unwrap()
        .set_fan(Some("pump"), FanTarget::Fixed(80))
        .unwrap();
    std::mem::forget(dev);
    let mut again = open(&drivers, &*world[0]);
    assert_eq!(
        super::test_util::channel(&*world[0], "pump").duty_pct,
        Some(80)
    );
    again.cooling().unwrap().restore_firmware_control().unwrap();
    assert!(world[0].channels().iter().all(|c| c.firmware_control));
}

#[test]
fn cooling_bench_alone() {
    let (driver, world) = sim_cooling_bench(&[asetek(), psu()]);
    assert_eq!(driver.name(), "corsair_cooling");
    assert_eq!(driver.discover().len(), world.len());
}

#[test]
fn lifecycle_asetek() {
    assert_eq!(lifecycle(asetek(), &no_skip), Vec::<String>::new());
}

#[test]
fn lifecycle_platinum_pump_and_floors() {
    assert_eq!(lifecycle(platinum(), &platinum_fan), Vec::<String>::new());
}

#[test]
fn lifecycle_psu() {
    assert_eq!(lifecycle(psu(), &no_skip), Vec::<String>::new());
}

#[test]
fn lifecycle_bragi_hub_with_and_without_index_byte() {
    assert_eq!(lifecycle(hub(true), &no_skip), Vec::<String>::new());
    assert_eq!(lifecycle(hub(false), &no_skip), Vec::<String>::new());
}

#[test]
fn lifecycle_commander_pro() {
    assert_eq!(lifecycle(cpro(), &no_skip), Vec::<String>::new());
}

#[test]
fn faults_on_manual_writes() {
    let mut out = fault_matrix(asetek(), &["asetek.set_", "asetek.get_"], &no_skip);
    out.extend(fault_matrix(
        platinum(),
        &["platinum.set_cooling", "platinum.status"],
        &platinum_fan,
    ));
    out.extend(fault_matrix(
        psu(),
        &[
            "psu.fan_mode.write",
            "psu.fan_cmd.write",
            "psu.fan_cmd.read",
        ],
        &no_skip,
    ));
    out.extend(fault_matrix(
        hub(true),
        &["bragi.write.0x18", "bragi.write.0x30", "bragi.read.0x30"],
        &no_skip,
    ));
    assert_eq!(out, Vec::<String>::new());
}

#[test]
fn faults_while_restoring() {
    let mut out = restore_matrix(asetek(), &["asetek.set_pump_mode", "asetek.set_fan_curve"]);
    out.extend(restore_matrix(psu(), &["psu.fan_mode.write", "psu.page"]));
    out.extend(restore_matrix(
        hub(true),
        &["bragi.write.0x30", "bragi.read.0x30", "bragi.open"],
    ));
    out.extend(restore_matrix(cpro(), &["cpro.set_curve"]));
    assert_eq!(out, Vec::<String>::new());
}

// ---------------------------------------------------------------------------------------------
// Former lab findings, fixed in the drivers (or accepted, for Platinum fans).
// ---------------------------------------------------------------------------------------------

/// Pump back under firmware, every fan at exactly 100 %, nothing left overridden.
fn platinum_safe_end_state(hw: &dyn SimHardware, cooling: &dyn opengear_core::fans::Cooling) {
    for c in hw.channels() {
        if c.id == "pump" {
            assert!(c.firmware_control, "pump back under firmware");
        } else {
            assert_eq!(c.duty_pct, Some(100), "{}: fail-safe fixed 100 %", c.id);
        }
    }
    assert!(!cooling.overridden(), "restore confirmed: not overridden");
}

/// Accepted fail-safe (no documented firmware fan mode on Platinum): restore runs the fans at
/// a fixed 100 %, from the same object and from a freshly discovered one.
#[test]
fn platinum_restore_reaches_the_documented_fail_safe() {
    let (drivers, hw) = bench(platinum());
    let mut dev = open(&drivers, &*hw);
    let cooling = dev.cooling().unwrap();
    cooling.set_fan(None, FanTarget::Fixed(60)).unwrap();
    cooling.restore_firmware_control().unwrap();
    platinum_safe_end_state(&*hw, cooling);
    cooling.set_fan(None, FanTarget::Fixed(70)).unwrap();
    std::mem::forget(dev);
    let mut fresh = open(&drivers, &*hw);
    let cooling = fresh.cooling().unwrap();
    cooling.restore_firmware_control().unwrap();
    platinum_safe_end_state(&*hw, cooling);
}

#[test]
fn psu_manual_duty_never_dips_under_the_floor() {
    let (drivers, hw) = bench(psu());
    let mut dev = open(&drivers, &*hw);
    let cooling = dev.cooling().unwrap();
    cooling.set_fan(None, FanTarget::Fixed(60)).unwrap();
    cooling.set_fan(None, FanTarget::Fixed(5)).unwrap();
    cooling.restore_firmware_control().unwrap();
    cooling.set_fan(None, FanTarget::Fixed(45)).unwrap();
    cooling.restore_firmware_control().unwrap();
    assert_eq!(under_floor_events(&*hw), Vec::<String>::new());
    assert!(hw.channels().iter().all(|c| c.firmware_control));
}

#[test]
fn bragi_restore_reports_a_failed_apply() {
    assert_eq!(
        restore_matrix(hub(true), &["bragi.apply"]),
        Vec::<String>::new()
    );
}

#[test]
fn bragi_set_fan_reports_a_failed_apply() {
    assert_eq!(
        fault_matrix(hub(true), &["bragi.apply"], &no_skip),
        Vec::<String>::new()
    );
}

#[test]
fn commander_pro_unacknowledged_set_keeps_the_device_overridden() {
    assert_eq!(
        fault_matrix(cpro(), &["cpro.set_pwm"], &no_skip),
        Vec::<String>::new()
    );
}
