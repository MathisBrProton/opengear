//! Tests of the simulated mouse (framing, features, flash, faults) and lab runs of the real
//! driver against it, including regression tests of the lab findings fixed in the driver.

use super::*;
use crate::mouse::backup_key_for;
use crate::onboard::backup_path_for;
use opengear_core::driver::{DeviceKind, Value, setting_ids};
use opengear_core::sim::{FaultRule, use_data_root};
use opengear_core::{OnboardMacroStep, OnboardProfilePatch};
use std::path::PathBuf;

const IDX_ROOT: u8 = 0;
const IDX_FEATURE_SET: u8 = 1;
const IDX_2201: u8 = 4;
const IDX_2121: u8 = 5;
const IDX_8100: u8 = 7;
const SW: u8 = 0x0A;
const NEW_STAGES: [u16; 5] = [500, 1000, 2000, 4000, 8000];

/// Backups of every lab test go to one temp folder per test process.
fn lab_root() -> PathBuf {
    use_data_root(
        std::env::temp_dir().join(format!("opengear_lab_logitech_{}", std::process::id())),
    )
}

fn bench(name: &str) -> (Arc<SimLogitechMouse>, SimLogitechDriver) {
    bench_spec(SimMouseSpec::wired(name))
}

fn bench_spec(spec: SimMouseSpec) -> (Arc<SimLogitechMouse>, SimLogitechDriver) {
    lab_root();
    let m = SimLogitechMouse::new(spec);
    (m.clone(), SimLogitechDriver::new(vec![m]))
}

fn discover_one(drv: &SimLogitechDriver) -> Box<dyn Device> {
    let mut devs = drv.discover();
    assert_eq!(devs.len(), 1, "exactly one simulated mouse expected");
    devs.remove(0)
}

fn long(idx: u8, func: u8, params: &[u8]) -> Vec<u8> {
    let mut f = vec![0u8; LONG_LEN];
    f[..4].copy_from_slice(&[REPORT_ID_LONG, WIRED_INDEX, idx, (func << 4) | SW]);
    f[4..4 + params.len()].copy_from_slice(params);
    f
}

/// Send one report and take the answer, if the mouse gave one.
fn ask(io: &dyn HidIo, frame: &[u8]) -> Option<Vec<u8>> {
    io.write(frame).unwrap();
    let mut buf = [0u8; 64];
    let n = io.read_timeout(&mut buf, 10).unwrap();
    (n > 0).then(|| buf[..n].to_vec())
}

fn payload(r: &[u8]) -> &[u8] {
    &r[4..]
}

fn hidpp_error(r: &[u8]) -> Option<u8> {
    (r[2] == 0xFF).then_some(r[5])
}

fn sector_range(m: &SimLogitechMouse, sector: u16) -> std::ops::Range<usize> {
    let spec = m.spec();
    let off = spec.sector_offset(sector);
    off..off + spec.sector_size as usize
}

fn original_sector(m: &SimLogitechMouse, sector: u16) -> Vec<u8> {
    m.flash().unwrap().original[sector_range(m, sector)].to_vec()
}

/// The original image with `sector` holding `bytes` (resealed).
fn image_with(m: &SimLogitechMouse, sector: u16, edit: impl FnOnce(&mut [u8])) -> Vec<u8> {
    let mut img = m.flash().unwrap().original;
    let range = sector_range(m, sector);
    edit(&mut img[range.clone()]);
    seal(&mut img[range]);
    img
}

fn set_stages(s: &mut [u8], stages: &[u16; 5]) {
    for (i, v) in stages.iter().enumerate() {
        s[3 + i * 2..5 + i * 2].copy_from_slice(&v.to_le_bytes());
    }
}

fn patch_stages(stages: &[u16; 5]) -> OnboardProfilePatch {
    OnboardProfilePatch {
        dpi_stages: Some(stages.to_vec()),
        ..Default::default()
    }
}

fn backup_bytes(m: &SimLogitechMouse, file: &str) -> Vec<u8> {
    let spec = m.spec();
    let key = backup_key_for(LOGITECH_VID, spec.pid, WIRED_INDEX, &spec.name);
    let path = backup_path_for(&key, file).expect("backup file");
    assert!(
        path.starts_with(lab_root()),
        "backup outside the lab data root: {}",
        path.display()
    );
    std::fs::read(path).unwrap()
}

/// The profile backup of sector 1 exists (in the lab root) and holds the original bytes.
fn assert_profile_backup(m: &SimLogitechMouse, dev: &mut Box<dyn Device>) {
    let backups = dev.onboard().unwrap().onboard_backups();
    let prof = backups
        .iter()
        .find(|b| b.tag == "profil" && b.sector_hex == "0x0001")
        .expect("profile backup written before the flash");
    assert_eq!(backup_bytes(m, &prof.file), original_sector(m, 1));
}

fn assert_original_or_intended(m: &SimLogitechMouse, intended: &[u8]) {
    let f = m.flash().unwrap();
    assert!(
        f.current == f.original || f.current == intended,
        "flash differs from both the original and the intended image (sectors touched: {:?})",
        changed_sectors(m, &f.current, &f.original)
    );
}

fn changed_sectors(m: &SimLogitechMouse, a: &[u8], b: &[u8]) -> Vec<u16> {
    let spec = m.spec();
    (0..u16::from(spec.sector_count))
        .filter(|&s| a[sector_range(m, s)] != b[sector_range(m, s)])
        .collect()
}

// ---------------------------------------------------------------- firmware model

#[test]
fn crc_is_ccitt_false() {
    assert_eq!(crc16(b"123456789"), 0x29B1);
    let m = SimLogitechMouse::new(SimMouseSpec::wired("unit-crc"));
    for s in 0..=5 {
        assert!(crc_ok(&m.sector(s).unwrap()), "factory sector {s} sealed");
    }
    assert!(
        m.sector(7).unwrap().iter().all(|&b| b == 0xFF),
        "free sector blank"
    );
}

#[test]
fn framing_ping_short_request_long_answer_and_routing() {
    let m = SimLogitechMouse::new(SimMouseSpec::wired("unit-framing"));
    let io = m.open_hid();
    let mut short = vec![
        REPORT_ID_SHORT,
        WIRED_INDEX,
        IDX_ROOT,
        0x10 | SW,
        0,
        0,
        0xAA,
    ];
    let r = ask(&*io, &short).unwrap();
    assert_eq!(r.len(), LONG_LEN);
    assert_eq!(&r[..7], &[REPORT_ID_LONG, 0xFF, 0x00, 0x1A, 4, 2, 0xAA]);
    short[1] = 0x01;
    assert!(ask(&*io, &short).is_none(), "receiver slot index ignored");
    assert!(
        io.write(&short[..5]).is_err(),
        "short report of wrong length"
    );
    assert!(io.write(&[0x12; LONG_LEN]).is_err(), "unknown report id");
}

#[test]
fn feature_lookup_and_feature_set_enumeration() {
    let m = SimLogitechMouse::new(SimMouseSpec::wired("unit-features"));
    let io = m.open_hid();
    let r = ask(&*io, &long(IDX_ROOT, 0, &[0x81, 0x00])).unwrap();
    assert_eq!(&payload(&r)[..3], &[IDX_8100, 0, 0]);
    let r = ask(&*io, &long(IDX_ROOT, 0, &[0x10, 0x04])).unwrap();
    assert_eq!(payload(&r)[0], 0, "absent feature resolves to index 0");
    let r = ask(&*io, &long(IDX_FEATURE_SET, 0, &[])).unwrap();
    assert_eq!(payload(&r)[0], 7, "count excludes the root feature");
    let r = ask(&*io, &long(IDX_FEATURE_SET, 1, &[IDX_2121])).unwrap();
    assert_eq!(&payload(&r)[..2], &[0x21, 0x21]);
    let r = ask(&*io, &long(IDX_FEATURE_SET, 1, &[8])).unwrap();
    assert_eq!(hidpp_error(&r), Some(ERR_INVALID_ARGUMENT));
}

#[test]
fn error_reports_hidpp20_and_hidpp10() {
    let m = SimLogitechMouse::new(SimMouseSpec::wired("unit-errors"));
    let io = m.open_hid();
    let r = ask(&*io, &long(0x40, 0, &[])).unwrap();
    assert_eq!(
        &r[..6],
        &[0x11, 0xFF, 0xFF, 0x40, SW, ERR_INVALID_FEATURE_INDEX]
    );
    let r = ask(&*io, &long(IDX_ROOT, 5, &[])).unwrap();
    assert_eq!(
        &r[..6],
        &[0x11, 0xFF, 0xFF, 0x00, 0x50 | SW, ERR_INVALID_FUNCTION]
    );
    let get_register = [REPORT_ID_SHORT, WIRED_INDEX, 0x81, 0x02, 0, 0, 0];
    let r = ask(&*io, &get_register).unwrap();
    assert_eq!(
        r,
        vec![0x10, 0xFF, 0x8F, 0x81, 0x02, ERR10_INVALID_SUBID, 0]
    );
}

#[test]
fn memory_read_bounds_and_rom() {
    let m = SimLogitechMouse::new(SimMouseSpec::wired("unit-read"));
    let io = m.open_hid();
    let dir = m.sector(0).unwrap();
    let r = ask(&*io, &long(IDX_8100, 5, &[0, 0, 0, 0])).unwrap();
    assert_eq!(payload(&r), &dir[..16]);
    let r = ask(&*io, &long(IDX_8100, 5, &[0, 0, 0, 239])).unwrap();
    assert_eq!(payload(&r), &dir[239..]);
    let r = ask(&*io, &long(IDX_8100, 5, &[0, 0, 0, 240])).unwrap();
    assert_eq!(
        hidpp_error(&r),
        Some(ERR_INVALID_ARGUMENT),
        "read past the end"
    );
    let r = ask(&*io, &long(IDX_8100, 5, &[0x01, 0x01, 0, 0])).unwrap();
    assert_eq!(payload(&r), &m.sector(0x0101).unwrap()[..16]);
    for bad in [[0x01, 0x02], [0x00, 16]] {
        let r = ask(&*io, &long(IDX_8100, 5, &[bad[0], bad[1], 0, 0])).unwrap();
        assert_eq!(hidpp_error(&r), Some(ERR_INVALID_ARGUMENT));
    }
}

#[test]
fn write_session_erases_then_commits_each_packet() {
    let m = SimLogitechMouse::new(SimMouseSpec::wired("unit-write"));
    let io = m.open_hid();
    m.core().clear_events();
    let base = m.spec().sector_offset(1) as u32;
    // ROM and out-of-range targets are refused.
    for p in [
        [0x01, 0x01, 0, 0, 0, 255],
        [0, 1, 0, 0, 1, 0],
        [0, 1, 0, 0, 0, 0],
    ] {
        let r = ask(&*io, &long(IDX_8100, 6, &p)).unwrap();
        assert_eq!(hidpp_error(&r), Some(ERR_INVALID_ARGUMENT));
    }
    let r = ask(&*io, &long(IDX_8100, 7, &[0; 16])).unwrap();
    assert_eq!(
        hidpp_error(&r),
        Some(ERR_INVALID_ARGUMENT),
        "data without session"
    );

    ask(&*io, &long(IDX_8100, 6, &[0, 1, 0, 0, 0, 255])).unwrap();
    assert!(
        m.sector(1).unwrap().iter().all(|&b| b == 0xFF),
        "erased at start"
    );
    let r = ask(&*io, &long(IDX_8100, 6, &[0, 2, 0, 0, 0, 255])).unwrap();
    assert_eq!(hidpp_error(&r), Some(ERR_BUSY), "one session at a time");
    for i in 0..16u8 {
        let r = ask(&*io, &long(IDX_8100, 7, &[i; 16])).unwrap();
        assert_eq!(hidpp_error(&r), None);
    }
    let r = ask(&*io, &long(IDX_8100, 7, &[0xEE; 16])).unwrap();
    assert_eq!(
        hidpp_error(&r),
        Some(ERR_INVALID_ARGUMENT),
        "past the count"
    );
    ask(&*io, &long(IDX_8100, 8, &[])).unwrap();
    let r = ask(&*io, &long(IDX_8100, 8, &[])).unwrap();
    assert_eq!(
        hidpp_error(&r),
        Some(ERR_INVALID_ARGUMENT),
        "no session left"
    );

    let s = m.sector(1).unwrap();
    assert_eq!(&s[..16], &[0u8; 16]);
    assert_eq!(&s[240..], &[15u8; 15], "last packet truncated to the count");
    let flash_writes: Vec<_> = m
        .core()
        .events()
        .into_iter()
        .filter_map(|e| match e {
            SimEvent::FlashWrite { offset, len } => Some((offset, len)),
            _ => None,
        })
        .collect();
    assert_eq!(flash_writes[0], (base, 255), "erase");
    assert_eq!(flash_writes[1], (base, 16));
    assert_eq!(*flash_writes.last().unwrap(), (base + 240, 15));
    assert_eq!(flash_writes.len(), 17);
}

#[test]
fn fault_io_error_applies_nothing() {
    let m = SimLogitechMouse::new(SimMouseSpec::wired("unit-ioerr"));
    let io = m.open_hid();
    m.core()
        .inject(FaultRule::new("hidpp.2121.set_mode", Fault::IoError));
    assert!(io.write(&long(IDX_2121, 2, &[0x02])).is_err());
    assert_eq!(m.wheel_mode(), 0x00);
    assert!(
        !m.core()
            .events()
            .iter()
            .any(|e| matches!(e, SimEvent::Write { .. }))
    );
    assert!(ask(&*io, &long(IDX_2121, 2, &[0x02])).is_some());
    assert_eq!(m.wheel_mode(), 0x02);
}

#[test]
fn fault_no_reply_applies_silently() {
    let m = SimLogitechMouse::new(SimMouseSpec::wired("unit-noreply"));
    let io = m.open_hid();
    m.core()
        .inject(FaultRule::new("hidpp.2201.set_dpi", Fault::NoReply));
    assert!(ask(&*io, &long(IDX_2201, 3, &[0, 0x06, 0x40])).is_none());
    assert_eq!(m.dpi(), 1600);
    assert!(m.core().events().contains(&SimEvent::Write {
        what: "hidpp.2201.set_dpi".into()
    }));
}

#[test]
fn fault_corrupt_garbles_reads_and_write_answers() {
    let m = SimLogitechMouse::new(SimMouseSpec::wired("unit-corrupt"));
    let io = m.open_hid();
    m.core()
        .inject(FaultRule::new("hidpp.8100.read", Fault::Corrupt));
    let r = ask(&*io, &long(IDX_8100, 5, &[0, 1, 0, 0])).unwrap();
    let good = m.sector(1).unwrap();
    assert_eq!(payload(&r)[0], good[0] ^ 0xA5);
    assert_eq!(&payload(&r)[1..16], &good[1..16]);
    m.core()
        .inject(FaultRule::new("hidpp.2121.set_mode", Fault::Corrupt));
    let r = ask(&*io, &long(IDX_2121, 2, &[0x02])).unwrap();
    assert_eq!(r[3], 0x30 | SW, "answer to the wrong function");
    assert_eq!(m.wheel_mode(), 0x02, "the request itself was applied");
}

#[test]
fn fault_disconnect_interrupts_a_write_and_kills_the_handle() {
    let m = SimLogitechMouse::new(SimMouseSpec::wired("unit-unplug"));
    let io = m.open_hid();
    m.core()
        .inject(FaultRule::new("hidpp.8100.write_data", Fault::Disconnect).after(2));
    ask(&*io, &long(IDX_8100, 1, &[2])).unwrap(); // host mode (volatile)
    ask(&*io, &long(IDX_8100, 6, &[0, 1, 0, 0, 0, 255])).unwrap();
    ask(&*io, &long(IDX_8100, 7, &[0xAB; 16])).unwrap();
    ask(&*io, &long(IDX_8100, 7, &[0xCD; 16])).unwrap();
    assert!(io.write(&long(IDX_8100, 7, &[0xEF; 16])).is_err());
    assert!(!m.core().is_connected());
    let s = m.sector(1).unwrap();
    assert_eq!(&s[..32], &[[0xAB; 16], [0xCD; 16]].concat()[..]);
    assert!(
        s[32..].iter().all(|&b| b == 0xFF),
        "rest erased, never written"
    );
    assert!(io.write(&long(IDX_ROOT, 1, &[0, 0, 1])).is_err());

    m.core().set_connected(true);
    let mut buf = [0u8; 64];
    assert!(
        io.read_timeout(&mut buf, 1).is_err(),
        "old handle stays dead"
    );
    let io2 = m.open_hid();
    let r = ask(&*io2, &long(IDX_8100, 7, &[0; 16])).unwrap();
    assert_eq!(hidpp_error(&r), Some(ERR_INVALID_ARGUMENT), "session lost");
    assert_eq!(m.onboard_mode(), 1, "power-on default: onboard");
}

#[test]
fn external_replug_powers_the_mouse_on_again() {
    let m = SimLogitechMouse::new(SimMouseSpec::wired("unit-replug"));
    let io = m.open_hid();
    ask(&*io, &long(IDX_2121, 2, &[0x06])).unwrap();
    m.core().set_connected(false);
    m.core().set_connected(true);
    let io2 = m.open_hid();
    assert_eq!(m.wheel_mode(), 0x00, "volatile wheel mode reset");
    assert!(io.write(&long(IDX_ROOT, 1, &[0, 0, 1])).is_err());
    assert!(ask(&*io2, &long(IDX_ROOT, 1, &[0, 0, 1])).is_some());
}

#[test]
fn wheel_mode_rejects_reserved_bits_and_dpi_must_be_on_step() {
    let m = SimLogitechMouse::new(SimMouseSpec::wired("unit-wheel-dpi"));
    let io = m.open_hid();
    let r = ask(&*io, &long(IDX_2121, 2, &[0x12])).unwrap();
    assert_eq!(hidpp_error(&r), Some(ERR_INVALID_ARGUMENT));
    assert_eq!(m.wheel_mode(), 0x00);
    let r = ask(&*io, &long(IDX_2121, 0, &[])).unwrap();
    assert_eq!(payload(&r)[1] & 0x04, 0x04, "hasInvert");
    let r = ask(&*io, &long(IDX_2201, 3, &[0, 0x06, 0x59])).unwrap(); // 1625
    assert_eq!(hidpp_error(&r), Some(ERR_INVALID_ARGUMENT));
    let r = ask(&*io, &long(IDX_2201, 2, &[0])).unwrap();
    assert_eq!(
        &payload(&r)[..3],
        &[0, 0x03, 0x20],
        "factory profile 1 stage 1 = 800"
    );
}

// ---------------------------------------------------------------- lab: real driver on the model

#[test]
fn driver_discovers_the_wired_mouse_and_reads_factory_profiles() {
    lab_root();
    let (drv, world) = sim_mouse_bench(SimMouseSpec::wired("lab-discover"));
    assert_eq!(drv.name(), "logitech");
    assert!(!drv.experimental());
    let mut devs = drv.discover();
    assert_eq!(devs.len(), 1);
    let dev = &mut devs[0];
    let info = dev.info();
    assert_eq!(info.id, world[0].core().id());
    assert_eq!(info.kind, DeviceKind::Mouse);
    assert_eq!(info.model, "lab-discover");

    let ob = dev.onboard().unwrap();
    let mem = ob.onboard_info().unwrap();
    assert_eq!(mem.mode.as_deref(), Some("onboard"));
    assert_eq!(
        (mem.profile_count, mem.button_count, mem.active_profile),
        (5, 11, 1)
    );
    let profiles = ob.onboard_profiles();
    assert_eq!(profiles.len(), 5);
    assert_eq!(profiles[0].dpi_stages, vec![400, 800, 1600, 3200, 6400]);
    assert_eq!(profiles[1].dpi_stages, vec![450, 850, 1650, 3250, 6450]);
    assert_eq!(profiles[0].name, "Usine 1");
    assert_eq!(profiles[0].report_rate_hz, Some(1000));
    assert!(
        profiles
            .iter()
            .all(|p| !p.from_rom && p.crc_valid == Some(true))
    );
    assert_eq!(profiles[0].buttons[FOREIGN_MACRO_BUTTON].hex, "00060000");

    let p = dev.pointer().unwrap().pointer_info().unwrap();
    assert_eq!(
        (p.dpi_x, p.min_dpi, p.max_dpi, p.step_dpi),
        (800, 100, 25_600, 50)
    );
    assert_eq!(p.report_rate_hz, Some(1000));
}

#[test]
fn profile_flash_writes_exactly_the_intended_image() {
    let (m, drv) = bench("lab-flash-ok");
    let mut dev = discover_one(&drv);
    m.core().clear_events();
    dev.onboard()
        .unwrap()
        .write_onboard_profile(0, &patch_stages(&NEW_STAGES))
        .unwrap();
    let intended = image_with(&m, 1, |s| set_stages(s, &NEW_STAGES));
    assert_eq!(m.flash().unwrap().current, intended);
    let range = sector_range(&m, 1);
    for e in m.core().events() {
        if let SimEvent::FlashWrite { offset, len } = e {
            let (o, l) = (offset as usize, len as usize);
            assert!(
                range.start <= o && o + l <= range.end,
                "write outside sector 1"
            );
        }
    }
    assert_profile_backup(&m, &mut dev);
    assert!(
        dev.onboard()
            .unwrap()
            .onboard_backups()
            .iter()
            .any(|b| b.tag == "repertoire")
    );
    assert_eq!(m.dpi(), 1000, "firmware reloaded the flashed profile");
    let ob = dev.onboard().unwrap();
    ob.reload_onboard_profiles().unwrap();
    assert_eq!(ob.onboard_profiles()[0].dpi_stages, NEW_STAGES.to_vec());
}

#[test]
fn rediscovery_shares_the_flash_and_skips_unplugged_mice() {
    let (m, drv) = bench("lab-rediscover");
    discover_one(&drv)
        .onboard()
        .unwrap()
        .write_onboard_profile(1, &patch_stages(&NEW_STAGES))
        .unwrap();
    let mut second = discover_one(&drv);
    assert_eq!(
        second.onboard().unwrap().onboard_profiles()[1].dpi_stages,
        NEW_STAGES.to_vec()
    );

    m.core().set_connected(false);
    assert!(drv.discover().is_empty(), "unplugged mouse not discovered");
    assert!(second.onboard().unwrap().reload_onboard_profiles().is_err());
    m.core().set_connected(true);
    let mut third = discover_one(&drv);
    assert_eq!(
        third.onboard().unwrap().onboard_profiles()[1].dpi_stages,
        NEW_STAGES.to_vec(),
        "flash survives the replug"
    );
    assert!(
        second.onboard().unwrap().reload_onboard_profiles().is_err(),
        "device object from before the replug stays dead"
    );
}

/// A profile flash run under faults: the mouse, its driver, the device object, the write
/// result and the image the write was meant to produce.
struct FaultRun {
    m: Arc<SimLogitechMouse>,
    drv: SimLogitechDriver,
    dev: Box<dyn Device>,
    res: anyhow::Result<()>,
    intended: Vec<u8>,
}

/// Flash new DPI stages into profile 1 with `rules` armed.
fn flash_under_faults(name: &str, rules: &[FaultRule]) -> FaultRun {
    let (m, drv) = bench(name);
    let mut dev = discover_one(&drv);
    for r in rules {
        m.core().inject(r.clone());
    }
    let res = dev
        .onboard()
        .unwrap()
        .write_onboard_profile(0, &patch_stages(&NEW_STAGES));
    let intended = image_with(&m, 1, |s| set_stages(s, &NEW_STAGES));
    FaultRun {
        m,
        drv,
        dev,
        res,
        intended,
    }
}

#[test]
fn no_reply_mid_write_is_rolled_back() {
    let rule = FaultRule::new("hidpp.8100.write_data", Fault::NoReply).after(5);
    let FaultRun {
        m,
        mut dev,
        res,
        intended,
        ..
    } = flash_under_faults("lab-noreply", &[rule]);
    assert!(res.is_err(), "the failed write is reported");
    assert_original_or_intended(&m, &intended);
    assert_profile_backup(&m, &mut dev);
}

#[test]
fn io_error_mid_write_is_rolled_back() {
    let rule = FaultRule::new("hidpp.8100.write_data", Fault::IoError).after(5);
    let FaultRun {
        m,
        mut dev,
        res,
        intended,
        ..
    } = flash_under_faults("lab-ioerror", &[rule]);
    assert!(res.is_err());
    assert_original_or_intended(&m, &intended);
    assert_profile_backup(&m, &mut dev);
}

#[test]
fn corrupt_answer_mid_write_is_rolled_back() {
    let rule = FaultRule::new("hidpp.8100.write_data", Fault::Corrupt).after(5);
    let FaultRun {
        m,
        mut dev,
        res,
        intended,
        ..
    } = flash_under_faults("lab-corrupt-w", &[rule]);
    assert!(res.is_err());
    assert_original_or_intended(&m, &intended);
    assert_profile_backup(&m, &mut dev);
}

#[test]
fn corrupt_readback_is_caught_by_verification() {
    // 16 reads of the directory, 16 of the target sector, then the verification read-back.
    let rule = FaultRule::new("hidpp.8100.read", Fault::Corrupt).after(32);
    let FaultRun {
        m,
        mut dev,
        res,
        intended,
        ..
    } = flash_under_faults("lab-corrupt-r", &[rule]);
    assert!(res.is_err(), "a read-back mismatch is reported");
    assert_original_or_intended(&m, &intended);
    assert_profile_backup(&m, &mut dev);
}

#[test]
fn disconnect_mid_write_leaves_a_partial_sector_that_the_backup_restores() {
    let rule = FaultRule::new("hidpp.8100.write_data", Fault::Disconnect).after(5);
    let FaultRun {
        m,
        drv,
        res,
        intended,
        ..
    } = flash_under_faults("lab-unplug", &[rule]);
    assert!(res.is_err());
    assert!(!m.core().is_connected());
    let f = m.flash().unwrap();
    let s = &f.current[sector_range(&m, 1)];
    assert_eq!(&s[..80], &intended[sector_range(&m, 1)][..80]);
    assert!(
        s[80..].iter().all(|&b| b == 0xFF),
        "real flash: half written"
    );
    assert!(f.current != f.original && f.current != intended);

    m.core().set_connected(true);
    let mut dev = discover_one(&drv);
    assert_profile_backup(&m, &mut dev);
    let ob = dev.onboard().unwrap();
    let file = ob
        .onboard_backups()
        .into_iter()
        .find(|b| b.tag == "profil" && b.sector_hex == "0x0001")
        .unwrap()
        .file;
    ob.restore_onboard_backup(&file).unwrap();
    assert_eq!(m.flash().unwrap().current, f.original);
}

#[test]
fn dpi_rate_and_wheel_settings_reach_the_firmware_without_touching_target() {
    let mut spec = SimMouseSpec::wired("lab-settings");
    spec.wheel_mode = 0x08; // analytics on: must survive every write
    let (m, drv) = bench_spec(spec);
    let mut dev = discover_one(&drv);
    dev.pointer().unwrap().set_dpi(1600, None).unwrap();
    assert_eq!(m.dpi(), 1600);
    dev.apply_setting(setting_ids::POLLING_RATE, &Value::Text("500".into()))
        .unwrap();
    assert_eq!(m.report_interval_ms(), 2);

    let ids: Vec<String> = dev.settings().into_iter().map(|s| s.id).collect();
    assert!(ids.iter().any(|i| i == "logitech.hires_scroll"));
    assert!(ids.iter().any(|i| i == "logitech.invert_scroll"));
    for (id, on, expect) in [
        ("logitech.hires_scroll", true, 0x0A),
        ("logitech.invert_scroll", true, 0x0E),
        ("logitech.hires_scroll", false, 0x0C),
        ("logitech.invert_scroll", false, 0x08),
    ] {
        dev.apply_setting(id, &Value::Bool(on)).unwrap();
        assert_eq!(m.wheel_mode(), expect, "{id} = {on}");
    }
    assert!(m.core().events().iter().all(|e| !matches!(
        e,
        SimEvent::Write { what } if what == "hidpp.8100.set_mode"
    )));
}

#[test]
fn macro_flash_writes_exactly_the_intended_image() {
    let (m, drv) = bench("lab-macro");
    let mut dev = discover_one(&drv);
    let steps = [
        OnboardMacroStep::KeyPress(0x04),
        OnboardMacroStep::DelayMs(50),
        OnboardMacroStep::KeyRelease(0x04),
    ];
    dev.onboard()
        .unwrap()
        .write_onboard_macro(0, 9, &steps)
        .unwrap();
    // The G HUB macro sector is referenced: the next free sector is used.
    let free = foreign_macro_sector(&m.spec()) + 1;
    let mut intended = image_with(&m, free, |s| {
        s[..8].copy_from_slice(&[0x20, 0x04, 0x40, 0x00, 0x32, 0x21, 0x04, 0xFF]);
    });
    let range = sector_range(&m, 1);
    intended[range.start + 32 + 9 * 4..range.start + 36 + 9 * 4]
        .copy_from_slice(&[0x00, free as u8, 0x00, 0x00]);
    seal(&mut intended[range]);
    assert_eq!(m.flash().unwrap().current, intended);
}

#[test]
fn never_written_mouse_gets_a_directory_on_first_flash() {
    let mut spec = SimMouseSpec::wired("lab-rom-only");
    spec.directory_written = false;
    let (m, drv) = bench_spec(spec);
    let mut dev = discover_one(&drv);
    let ob = dev.onboard().unwrap();
    assert!(ob.onboard_profiles().iter().all(|p| p.from_rom));
    ob.write_onboard_profile(0, &patch_stages(&NEW_STAGES))
        .unwrap();
    let mut rom1 = m.sector(0x0101).unwrap();
    set_stages(&mut rom1, &NEW_STAGES);
    seal(&mut rom1);
    assert_eq!(m.sector(1).unwrap(), rom1);
    let st = lock(&m.state);
    assert_eq!(
        st.directory(),
        vec![(1, true), (2, false), (3, false), (4, false), (5, false)]
    );
    assert_eq!(
        st.current_profile, 1,
        "firmware switched to the new profile"
    );
    for s in 2..u16::from(st.spec.sector_count) {
        assert!(
            st.sector(s).unwrap().iter().all(|&b| b == 0xFF),
            "sector {s}"
        );
    }
}

// ---------------------------------------------------------------- lab findings (fixed)

/// Lab finding 1: a blank sector used to be "restored" as 0xFF + CRC.
#[test]
fn failed_macro_flash_leaves_the_blank_sector_truly_blank() {
    let (m, drv) = bench("lab-f-macro-blank");
    let mut dev = discover_one(&drv);
    // The macro sector takes 16 packets; the 17th (first of the profile) gets no answer.
    m.core()
        .inject(FaultRule::new("hidpp.8100.write_data", Fault::NoReply).after(16));
    let steps = [
        OnboardMacroStep::KeyPress(0x04),
        OnboardMacroStep::KeyRelease(0x04),
    ];
    let res = dev.onboard().unwrap().write_onboard_macro(0, 9, &steps);
    assert!(res.is_err());
    let f = m.flash().unwrap();
    assert_eq!(
        changed_sectors(&m, &f.current, &f.original),
        Vec::<u16>::new(),
        "flash must be back to its original image"
    );
}

/// Lab finding 2: a single garbled read of the target used to disable the rollback.
#[test]
fn one_corrupted_pre_write_read_does_not_disable_rollback() {
    let rules = [
        // First chunk of the target sector read (after the 16 directory reads).
        FaultRule::new("hidpp.8100.read", Fault::Corrupt).after(16),
        FaultRule::new("hidpp.8100.write_data", Fault::NoReply).after(3),
    ];
    let FaultRun {
        m, res, intended, ..
    } = flash_under_faults("lab-f-corrupt-pre", &rules);
    assert!(res.is_err());
    assert_original_or_intended(&m, &intended);
}

/// Lab finding 3: an off-step DPI used to be refused and flip the mouse to host mode.
#[test]
fn off_step_dpi_does_not_switch_the_mouse_to_host_mode() {
    let (m, drv) = bench("lab-f-dpi-step");
    let mut dev = discover_one(&drv);
    let res = dev.pointer().unwrap().set_dpi(1625, None);
    assert_eq!(
        m.onboard_mode(),
        1,
        "result {res:?}: mouse must stay in onboard mode"
    );
}

/// Lab finding 4: restoring a backup used to overwrite the sector without a backup.
#[test]
fn backup_restore_backs_up_the_overwritten_content() {
    let (m, drv) = bench("lab-f-restore");
    let mut dev = discover_one(&drv);
    let ob = dev.onboard().unwrap();
    ob.write_onboard_profile(0, &patch_stages(&NEW_STAGES))
        .unwrap();
    let edited = m.sector(1).unwrap();
    let file = ob
        .onboard_backups()
        .into_iter()
        .find(|b| b.tag == "profil")
        .unwrap()
        .file;
    ob.restore_onboard_backup(&file).unwrap();
    assert_eq!(m.sector(1).unwrap(), original_sector(&m, 1));
    let kept = ob
        .onboard_backups()
        .iter()
        .any(|b| backup_bytes(&m, &b.file) == edited);
    assert!(kept, "the overwritten content must be backed up first");
}

/// Lab finding 5: unused stages (0) used to be rewritten as 3200/6400.
#[test]
fn unused_dpi_stages_survive_a_profile_flash() {
    let (m, drv) = bench("lab-f-stages");
    let mut dev = discover_one(&drv);
    let slot = usize::from(THREE_STAGE_PROFILE) - 1;
    let patch = OnboardProfilePatch {
        report_rate_hz: Some(500),
        ..Default::default()
    };
    dev.onboard()
        .unwrap()
        .write_onboard_profile(slot, &patch)
        .unwrap();
    let intended = image_with(&m, u16::from(THREE_STAGE_PROFILE), |s| s[0] = 2);
    assert_eq!(
        profile_stages(&m.sector(u16::from(THREE_STAGE_PROFILE)).unwrap()),
        profile_stages(&intended[sector_range(&m, u16::from(THREE_STAGE_PROFILE))]),
    );
    assert_eq!(m.flash().unwrap().current, intended);
}

/// Make sector 1 genuinely corrupted in flash (one byte flipped, CRC now wrong), through raw
/// HID++ frames (test setup, not the driver). Returns its bytes.
fn corrupt_slot_1(m: &Arc<SimLogitechMouse>) -> Vec<u8> {
    let mut bad = m.sector(1).unwrap();
    bad[100] ^= 0xFF;
    raw_write_sector(&*m.open_hid(), 1, &bad);
    m.core().clear_events();
    bad
}

fn flash_writes(m: &SimLogitechMouse) -> usize {
    m.core()
        .events()
        .iter()
        .filter(|e| matches!(e, SimEvent::FlashWrite { .. }))
        .count()
}

#[test]
fn corrupted_slot_reading_the_same_twice_is_repaired_with_a_backup_of_its_bytes() {
    let (m, drv) = bench("lab-repair-slot");
    let bad = corrupt_slot_1(&m);
    let mut dev = discover_one(&drv);
    assert!(dev.onboard().unwrap().onboard_profiles()[0].from_rom);
    dev.onboard()
        .unwrap()
        .write_onboard_profile(0, &patch_stages(&NEW_STAGES))
        .unwrap();
    let mut repaired = m.sector(0x0101).unwrap();
    set_stages(&mut repaired, &NEW_STAGES);
    seal(&mut repaired);
    assert_eq!(m.sector(1).unwrap(), repaired);
    let prof = dev
        .onboard()
        .unwrap()
        .onboard_backups()
        .into_iter()
        .find(|b| b.tag == "profil" && b.sector_hex == "0x0001")
        .expect("backup of the corrupted bytes");
    assert_eq!(backup_bytes(&m, &prof.file), bad);
}

#[test]
fn failed_repair_of_a_corrupted_slot_puts_its_exact_bytes_back() {
    let (m, drv) = bench("lab-repair-rollback");
    let bad = corrupt_slot_1(&m);
    let mut dev = discover_one(&drv);
    m.core()
        .inject(FaultRule::new("hidpp.8100.write_data", Fault::NoReply).after(3));
    let res = dev
        .onboard()
        .unwrap()
        .write_onboard_profile(0, &patch_stages(&NEW_STAGES));
    assert!(res.is_err());
    assert_eq!(
        m.sector(1).unwrap(),
        bad,
        "rollback restores what was there"
    );
}

#[test]
fn differing_reads_of_a_corrupted_target_refuse_the_flash_before_any_write() {
    let (m, drv) = bench("lab-unstable-target");
    let bad = corrupt_slot_1(&m);
    let mut dev = discover_one(&drv);
    m.core().clear_events();
    // The first read of the target (after the 16 directory reads) is garbled in transfer.
    m.core()
        .inject(FaultRule::new("hidpp.8100.read", Fault::Corrupt).after(16));
    let err = dev
        .onboard()
        .unwrap()
        .write_onboard_profile(0, &patch_stages(&NEW_STAGES))
        .unwrap_err()
        .to_string();
    assert!(err.contains("aucune écriture"), "{err}");
    assert_eq!(flash_writes(&m), 0, "nothing written");
    assert!(
        dev.onboard().unwrap().onboard_backups().is_empty(),
        "no backup of a garbled transfer"
    );
    assert_eq!(m.sector(1).unwrap(), bad);
}

#[test]
fn restore_refuses_a_garbled_read_of_the_current_sector() {
    let (m, drv) = bench("lab-restore-unstable");
    let mut dev = discover_one(&drv);
    dev.onboard()
        .unwrap()
        .write_onboard_profile(0, &patch_stages(&NEW_STAGES))
        .unwrap();
    let file = dev
        .onboard()
        .unwrap()
        .onboard_backups()
        .into_iter()
        .find(|b| b.tag == "profil")
        .unwrap()
        .file;
    let bad = corrupt_slot_1(&m);
    m.core()
        .inject(FaultRule::new("hidpp.8100.read", Fault::Corrupt));
    let ob = dev.onboard().unwrap();
    assert!(ob.restore_onboard_backup(&file).is_err());
    assert_eq!(flash_writes(&m), 0);
    assert_eq!(m.sector(1).unwrap(), bad);
    assert!(!ob.onboard_backups().iter().any(|b| b.tag == "remplace"));

    // Clean transfers: the half-written content is backed up, then the backup restored.
    m.core().clear_faults();
    ob.restore_onboard_backup(&file).unwrap();
    assert_eq!(m.sector(1).unwrap(), original_sector(&m, 1));
    let replaced = ob
        .onboard_backups()
        .into_iter()
        .find(|b| b.tag == "remplace")
        .expect("backup of the overwritten bytes");
    assert_eq!(backup_bytes(&m, &replaced.file), bad);
}

#[test]
fn rom_profile_no_slot_shows_is_not_reported_as_a_slot() {
    let (m, drv) = bench("lab-rom-active");
    let mut dev = discover_one(&drv);
    // Another tool selects the ROM profile, which no slot was loaded from.
    let r = ask(&*m.open_hid(), &long(IDX_8100, 3, &[0x01, 0x01])).unwrap();
    assert_eq!(hidpp_error(&r), None);
    let ob = dev.onboard().unwrap();
    ob.reload_onboard_profiles().unwrap();
    assert_eq!(m.current_profile(), 0x0101);
    assert_eq!(ob.onboard_info().unwrap().active_profile, 0);
    assert!(ob.onboard_profiles().iter().all(|p| !p.active));
}

#[test]
fn rom_profile_a_slot_fell_back_to_is_that_slot() {
    let mut spec = SimMouseSpec::wired("lab-rom-slot");
    spec.directory_written = false;
    let (m, drv) = bench_spec(spec);
    let mut dev = discover_one(&drv);
    assert_eq!(m.current_profile(), 0x0101);
    let ob = dev.onboard().unwrap();
    assert_eq!(ob.onboard_info().unwrap().active_profile, 1);
    assert!(ob.onboard_profiles()[0].active);
}

#[test]
fn off_step_dpi_is_rounded_to_the_sensor_grid() {
    let (m, drv) = bench("lab-dpi-round");
    let mut dev = discover_one(&drv);
    dev.pointer().unwrap().set_dpi(1625, None).unwrap();
    assert_eq!(m.dpi(), 1650);
    dev.pointer().unwrap().set_dpi(30_000, None).unwrap();
    assert_eq!(m.dpi(), 25_600);
    assert_eq!(m.onboard_mode(), 1);
}

/// Write `bytes` to `sector` through raw HID++ frames (test setup, not the driver).
fn raw_write_sector(io: &dyn HidIo, sector: u16, bytes: &[u8]) {
    let s = sector.to_be_bytes();
    let n = (bytes.len() as u16).to_be_bytes();
    let r = ask(io, &long(IDX_8100, 6, &[s[0], s[1], 0, 0, n[0], n[1]])).unwrap();
    assert_eq!(hidpp_error(&r), None);
    for chunk in bytes.chunks(16) {
        let mut pkt = [0xFFu8; 16];
        pkt[..chunk.len()].copy_from_slice(chunk);
        let r = ask(io, &long(IDX_8100, 7, &pkt)).unwrap();
        assert_eq!(hidpp_error(&r), None);
    }
    let r = ask(io, &long(IDX_8100, 8, &[])).unwrap();
    assert_eq!(hidpp_error(&r), None);
}

#[test]
fn profile_stored_outside_its_slot_sector_is_activated_by_address() {
    let (m, drv) = bench("lab-moved-profile");
    // As another application may leave it: profile 2 lives in sector 9.
    let io = m.open_hid();
    raw_write_sector(&*io, 9, &m.sector(2).unwrap());
    let mut dir = m.sector(0).unwrap();
    dir[4..6].copy_from_slice(&[0x00, 0x09]);
    seal(&mut dir);
    raw_write_sector(&*io, 0, &dir);
    let sector2 = m.sector(2).unwrap();

    let mut dev = discover_one(&drv);
    let ob = dev.onboard().unwrap();
    assert_eq!(
        ob.onboard_profiles()[1].sector_addr.as_deref(),
        Some("0x0009")
    );
    ob.set_active_onboard_profile(2).unwrap();
    assert_eq!(m.current_profile(), 9);
    assert_eq!(ob.onboard_info().unwrap().active_profile, 2);
    assert!(ob.onboard_profiles()[1].active);

    ob.set_active_onboard_profile(1).unwrap();
    ob.write_onboard_profile(1, &patch_stages(&NEW_STAGES))
        .unwrap();
    assert_eq!(profile_stages(&m.sector(9).unwrap()), NEW_STAGES);
    assert_eq!(m.sector(2).unwrap(), sector2, "stale sector 2 untouched");
    assert_eq!(
        m.current_profile(),
        9,
        "flashed profile activated by address"
    );
    assert_eq!(m.dpi(), 1000);
}

#[test]
fn activation_failure_after_a_flash_is_reported_and_the_flash_kept() {
    let (m, drv) = bench("lab-activate-fail");
    let mut dev = discover_one(&drv);
    m.core()
        .inject(FaultRule::new("hidpp.8100.set_profile", Fault::IoError));
    let err = dev
        .onboard()
        .unwrap()
        .write_onboard_profile(0, &patch_stages(&NEW_STAGES))
        .unwrap_err()
        .to_string();
    assert!(err.contains("activation"), "{err}");
    let intended = image_with(&m, 1, |s| set_stages(s, &NEW_STAGES));
    assert_eq!(m.flash().unwrap().current, intended);
}
