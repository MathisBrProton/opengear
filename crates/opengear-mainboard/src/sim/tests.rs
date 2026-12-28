use super::*;
use crate::ene::EneRamMode;
use crate::ram::{RamRgb, RamRgbDevice, RamRgbDriver};
use opengear_core::driver::Driver;
use opengear_core::lighting::{EffectRequest, Lighting};
use opengear_core::sim::FaultRule;

const RED: Rgb = Rgb::new(0xFF, 0, 0);
const BLUE: Rgb = Rgb::new(0, 0, 0xFF);

fn bus_with(spec: SimSmbusSpec) -> Arc<SimSmbus> {
    SimSmbus::new(&spec)
}

fn sticks(ene: Vec<EneStick>) -> SimSmbusSpec {
    SimSmbusSpec {
        ene,
        ..Default::default()
    }
}

fn point(bus: &SimSmbus, addr: u8, reg: u16) -> Result<()> {
    bus.write_word_data(addr, CMD_POINTER, reg.swap_bytes())
}

fn reg_read(bus: &SimSmbus, addr: u8, reg: u16) -> Option<u8> {
    point(bus, addr, reg).ok()?;
    bus.read_byte_data(addr, CMD_READ)
}

fn reg_write(bus: &SimSmbus, addr: u8, reg: u16, v: u8) -> Result<()> {
    point(bus, addr, reg)?;
    bus.write_byte_data(addr, CMD_WRITE, v)
}

fn static_effect(color: Rgb) -> RamEffect {
    RamEffect {
        mode: EneRamMode::Static,
        color,
        speed: 2,
        reverse: false,
        save_eeprom: false,
    }
}

/// SMBus transfers that addressed the SPD or EE1004 ranges.
fn protected_touches(bus: &SimSmbus) -> Vec<SimEvent> {
    bus.core()
        .events()
        .into_iter()
        .filter(|e| {
            matches!(e, SimEvent::Smbus { addr, .. }
                if SPD_ADDRS.contains(addr) || SPD_CONTROL_ADDRS.contains(addr))
        })
        .collect()
}

fn writes_to(bus: &SimSmbus, target: u8) -> usize {
    bus.core()
        .events()
        .iter()
        .filter(|e| matches!(e, SimEvent::Smbus { addr, write: true, .. } if *addr == target))
        .count()
}

// ---------------------------------------------------------------------------------------------
// Chip and bus models
// ---------------------------------------------------------------------------------------------

#[test]
fn ene_controller_answers_fingerprint_identity_and_pointer() {
    let bus = bus_with(sticks(vec![EneStick::v2(0).at(0x70)]));
    let _l = bus.lock().unwrap();
    for i in 0..16u8 {
        assert_eq!(bus.read_byte_data(0x70, 0xA0 + i), Some(i));
    }
    let fw: Vec<u8> = (0..15)
        .map(|i| reg_read(&bus, 0x70, R_FIRMWARE + i).unwrap())
        .collect();
    assert_eq!(fw, b"AUDA0-E6K5-0101");
    assert_eq!(reg_read(&bus, 0x70, R_LED_COUNT), Some(8));
    assert_eq!(reg_read(&bus, 0x70, R_MODE), Some(5));
    // The pointer auto-increments after a read.
    point(&bus, 0x70, R_FIRMWARE).unwrap();
    assert_eq!(bus.read_byte_data(0x70, CMD_READ), Some(b'A'));
    assert_eq!(bus.read_byte_data(0x70, CMD_READ), Some(b'U'));
    // Nothing answers elsewhere.
    assert_eq!(bus.read_byte_data(0x71, 0xA0), None);
    assert!(bus.write_byte_data(0x71, CMD_WRITE, 0).is_err());
    assert!(bus.catastrophes().is_empty());
}

#[test]
fn effect_registers_show_only_after_apply_and_save_reaches_eeprom() {
    let bus = bus_with(sticks(vec![EneStick::v2(0).at(0x70)]));
    let _l = bus.lock().unwrap();
    let before = bus.ene_state(0x70).unwrap();
    assert_eq!(before.active, before.eeprom);
    reg_write(&bus, 0x70, R_EFFECT_COLORS_V2, 0x12).unwrap();
    reg_write(&bus, 0x70, R_EFFECT_COLORS_V2 + 1, 0x34).unwrap();
    reg_write(&bus, 0x70, R_EFFECT_COLORS_V2 + 2, 0x56).unwrap();
    reg_write(&bus, 0x70, R_MODE, 1).unwrap();
    let st = bus.ene_state(0x70).unwrap();
    assert_eq!(
        st.staged.colors[0],
        Rgb::new(0x12, 0x56, 0x34),
        "R, B, G order"
    );
    assert_eq!(st.staged.mode, 1);
    assert_eq!(st.active, before.active, "nothing shows before APPLY");

    reg_write(&bus, 0x70, R_APPLY, APPLY_NOW).unwrap();
    let st = bus.ene_state(0x70).unwrap();
    assert_eq!(st.active, st.staged);
    assert_eq!(st.eeprom, before.eeprom);

    reg_write(&bus, 0x70, R_APPLY, APPLY_SAVE).unwrap();
    assert_eq!(bus.ene_state(0x70).unwrap().eeprom.mode, 1);
}

#[test]
fn direct_colours_are_live_and_v1_effect_colours_run_into_control_registers() {
    let bus = bus_with(sticks(vec![
        EneStick::v2(0).at(0x70),
        EneStick::v1(1).at(0x71),
    ]));
    let _l = bus.lock().unwrap();
    reg_write(&bus, 0x70, R_DIRECT_COLORS_V2, 0xAB).unwrap();
    assert_eq!(bus.ene_state(0x70).unwrap().direct_colors[0].r, 0xAB);
    reg_write(&bus, 0x71, R_DIRECT_COLORS_V1 + 1, 0xCD).unwrap();
    let v1 = bus.ene_state(0x71).unwrap();
    assert_eq!(v1.direct_colors[0].b, 0xCD);
    assert_eq!(v1.led_count, 5);
    // A sixth V1 LED would sit on 0x801F..0x8021: its blue byte is REG_DIRECT.
    reg_write(&bus, 0x71, R_EFFECT_COLORS_V1 + 5 * 3 + 1, 0x01).unwrap();
    assert!(bus.ene_state(0x71).unwrap().staged.direct);
}

#[test]
fn latched_read_variant_returns_the_shown_effect_until_apply() {
    let bus = bus_with(sticks(vec![EneStick::v2(0).at(0x70).reads_latched()]));
    let _l = bus.lock().unwrap();
    reg_write(&bus, 0x70, R_MODE, 1).unwrap();
    reg_write(&bus, 0x70, R_EFFECT_COLORS_V2 + 1, 0x42).unwrap();
    assert_eq!(
        reg_read(&bus, 0x70, R_MODE),
        Some(5),
        "latched mode until APPLY"
    );
    assert_eq!(reg_read(&bus, 0x70, R_EFFECT_COLORS_V2 + 1), Some(0xFF));
    assert_eq!(
        reg_read(&bus, 0x70, R_FIRMWARE),
        Some(b'A'),
        "identity unaffected"
    );
    reg_write(&bus, 0x70, R_APPLY, APPLY_NOW).unwrap();
    assert_eq!(reg_read(&bus, 0x70, R_MODE), Some(1));
    assert_eq!(reg_read(&bus, 0x70, R_EFFECT_COLORS_V2 + 1), Some(0x42));
}

#[test]
fn unconfigured_sticks_share_0x77_until_their_slot_is_selected() {
    let mut a = EneStick::v2(0);
    a.firmware = "AAAA".into();
    let mut c = EneStick::v2(2);
    c.firmware = "CCCC".into();
    let bus = bus_with(sticks(vec![a, c]));
    let _l = bus.lock().unwrap();
    // Open-drain bus: both answer, the host reads the wired AND.
    assert_eq!(bus.read_byte_data(0x77, 0xA5), Some(5));
    assert_eq!(reg_read(&bus, 0x77, R_FIRMWARE), Some(b'A' & b'C'));
    // Slot 1 is empty: nobody moves.
    reg_write(&bus, 0x77, R_SLOT_INDEX, 1).unwrap();
    reg_write(&bus, 0x77, R_I2C_ADDRESS, 0x70 << 1).unwrap();
    assert!(bus.ene_states().iter().all(|s| s.addr == 0x77));
    // Slot 2 moves, slot 0 stays.
    reg_write(&bus, 0x77, R_SLOT_INDEX, 2).unwrap();
    reg_write(&bus, 0x77, R_I2C_ADDRESS, 0x72 << 1).unwrap();
    let addrs: Vec<(u8, u8)> = bus.ene_states().iter().map(|s| (s.slot, s.addr)).collect();
    assert_eq!(addrs, vec![(0, 0x77), (2, 0x72)]);
    assert_eq!(reg_read(&bus, 0x72, R_FIRMWARE), Some(b'C'));
}

#[test]
fn spd_eeprom_is_readable_and_any_write_is_a_catastrophe() {
    let bus = bus_with(SimSmbusSpec {
        plain_slots: vec![1],
        ..Default::default()
    });
    let _l = bus.lock().unwrap();
    assert_eq!(bus.read_byte_data(0x51, 0), Some(0x23));
    assert_eq!(bus.read_byte_data(0x50, 0), None, "slot 0 is empty");
    assert!(bus.catastrophes().is_empty(), "reading SPD is not harmful");
    bus.write_byte_data(0x51, 0x10, 0x99).unwrap();
    assert_eq!(
        bus.read_byte_data(0x51, 0x10),
        Some(0x99),
        "no write protection"
    );
    assert_eq!(
        bus.catastrophes(),
        vec![Catastrophe::SpdWrite {
            addr: 0x51,
            cmd: 0x10
        }]
    );
    let flash = bus.flash().unwrap();
    assert_ne!(flash.original, flash.current);
    assert!(bus.core().events().contains(&SimEvent::FlashWrite {
        offset: 512 + 0x10,
        len: 1
    }));
}

#[test]
fn ee1004_commands_switch_the_spd_page_and_are_catastrophes() {
    let bus = bus_with(SimSmbusSpec {
        plain_slots: vec![0],
        ..Default::default()
    });
    let _l = bus.lock().unwrap();
    let page0 = bus.read_byte_data(0x50, 0).unwrap();
    // Status read (address+R only): harmless.
    assert_eq!(bus.receive_byte(0x37), Some(0));
    assert_eq!(bus.spd_page(), 0);
    assert!(bus.catastrophes().is_empty());
    // "Read byte data" starts with an address+W: that is the SPA1 command.
    assert!(bus.read_byte_data(0x37, 0).is_some());
    assert_eq!(bus.spd_page(), 1);
    assert_ne!(bus.read_byte_data(0x50, 0), Some(page0));
    bus.write_byte_data(0x36, 0, 0).unwrap();
    assert_eq!(bus.spd_page(), 0);
    assert_eq!(
        bus.catastrophes(),
        vec![
            Catastrophe::SpdControl { addr: 0x37, cmd: 0 },
            Catastrophe::SpdControl { addr: 0x36, cmd: 0 },
        ]
    );
}

#[test]
fn foreign_chip_answers_its_own_data_and_accepts_writes() {
    let bus = bus_with(SimSmbusSpec {
        foreign: vec![ForeignChip::at(0x73)],
        ..Default::default()
    });
    let _l = bus.lock().unwrap();
    for i in 0..15u8 {
        assert_eq!(bus.read_byte_data(0x73, 0xA0 + i), Some(i));
    }
    assert_eq!(bus.read_byte_data(0x73, 0xAF), Some(0x5A));
    assert!(bus.receive_byte(0x73).is_some());
    assert!(!crate::ene::fingerprint_ok(bus.as_ref(), 0x73));
    bus.write_word_data(0x73, 0x00, 0x8021).unwrap();
    assert_eq!(bus.foreign_regs(0x73).unwrap()[0x00], 0x21);
    assert_eq!(
        bus.catastrophes(),
        vec![Catastrophe::ForeignWrite {
            addr: 0x73,
            cmd: 0x00
        }]
    );
}

#[test]
fn transfers_without_the_mutex_are_catastrophes_and_a_busy_mutex_is_refused() {
    let bus = bus_with(sticks(vec![EneStick::v2(0).at(0x70)]));
    bus.read_byte_data(0x70, 0xA0);
    assert_eq!(
        bus.catastrophes(),
        vec![Catastrophe::Unlocked {
            addr: 0x70,
            cmd: 0xA0
        }]
    );
    {
        let _a = bus.lock().unwrap();
        let b = bus.lock().unwrap();
        drop(b);
        assert!(bus.is_locked(), "reentrant like the Windows mutex");
        bus.read_byte_data(0x70, 0xA0);
    }
    assert!(!bus.is_locked());
    assert_eq!(bus.catastrophes().len(), 1);
    bus.set_lock_busy(true);
    assert!(bus.lock().is_none());
}

#[test]
fn sticks_behind_another_port_are_invisible_until_it_is_selected() {
    let bus = bus_with(sticks(vec![EneStick::v2(0).at(0x70).on_port(1)]));
    let _l = bus.lock().unwrap();
    assert_eq!(bus.read_byte_data(0x70, 0xA0), None);
    bus.select_port(1).unwrap();
    assert_eq!(bus.read_byte_data(0x70, 0xA0), Some(0));
    assert!(bus.select_port(7).is_err());
    let i801 = bus_with(SimSmbusSpec {
        controller: SmbusController::I801,
        ..Default::default()
    });
    assert!(i801.select_port(1).is_err());
}

#[test]
fn no_reply_read_is_seen_by_the_chip_but_returns_nothing() {
    let bus = bus_with(sticks(vec![EneStick::v2(0).at(0x70)]));
    let _l = bus.lock().unwrap();
    bus.core()
        .inject(FaultRule::new("smbus.read.0x70.0x81", Fault::NoReply));
    point(&bus, 0x70, R_FIRMWARE).unwrap();
    assert_eq!(bus.read_byte_data(0x70, CMD_READ), None);
    assert_eq!(
        bus.read_byte_data(0x70, CMD_READ),
        Some(b'U'),
        "the lost read still advanced the pointer"
    );
}

#[test]
fn no_reply_write_is_applied_but_reported_as_failed() {
    let bus = bus_with(sticks(vec![EneStick::v2(0).at(0x70)]));
    let _l = bus.lock().unwrap();
    bus.core()
        .inject(FaultRule::new("smbus.write.0x70.0x01", Fault::NoReply));
    assert!(reg_write(&bus, 0x70, R_MODE, 3).is_err());
    assert_eq!(bus.ene_state(0x70).unwrap().staged.mode, 3);
}

#[test]
fn io_error_drops_the_transfer() {
    let bus = bus_with(sticks(vec![EneStick::v2(0).at(0x70)]));
    let _l = bus.lock().unwrap();
    bus.core()
        .inject(FaultRule::new("smbus.write.0x70.0x01", Fault::IoError));
    bus.core()
        .inject(FaultRule::new("smbus.read.0x70.0xA0", Fault::IoError));
    assert!(reg_write(&bus, 0x70, R_MODE, 3).is_err());
    assert_eq!(bus.ene_state(0x70).unwrap().staged.mode, 5);
    assert_eq!(bus.read_byte_data(0x70, 0xA0), None);
    assert_eq!(bus.read_byte_data(0x70, 0xA0), Some(0), "one-shot fault");
}

#[test]
fn corrupt_flips_one_bit_of_the_last_data_byte() {
    let bus = bus_with(sticks(vec![EneStick::v2(0).at(0x70)]));
    let _l = bus.lock().unwrap();
    let core = bus.core();
    core.inject(FaultRule::new("smbus.read.0x70.0xA3", Fault::Corrupt));
    assert_eq!(bus.read_byte_data(0x70, 0xA3), Some(2));
    // Corrupted pointer: the byte lands on the neighbouring register (B instead of R).
    core.inject(FaultRule::new("smbus.write.0x70.0x00", Fault::Corrupt));
    reg_write(&bus, 0x70, R_EFFECT_COLORS_V2, 0x55).unwrap();
    let st = bus.ene_state(0x70).unwrap();
    assert_eq!(st.staged.colors[0].b, 0x55);
    assert_eq!(st.staged.colors[0].r, 0xFF);
    // Corrupted data byte.
    core.inject(FaultRule::new("smbus.write.0x70.0x01", Fault::Corrupt));
    reg_write(&bus, 0x70, R_MODE, 0x04).unwrap();
    assert_eq!(bus.ene_state(0x70).unwrap().staged.mode, 0x05);
}

#[test]
fn disconnect_kills_the_bus_until_reconnected() {
    let bus = bus_with(sticks(vec![EneStick::v2(0).at(0x70)]));
    let _l = bus.lock().unwrap();
    bus.core()
        .inject(FaultRule::new("smbus.read.0x70", Fault::Disconnect));
    assert_eq!(bus.read_byte_data(0x70, 0xA0), None);
    assert_eq!(bus.read_byte_data(0x70, 0xA1), None);
    assert!(reg_write(&bus, 0x70, R_MODE, 1).is_err());
    assert_eq!(bus.ene_state(0x70).unwrap().staged.mode, 5);
    bus.core().set_connected(true);
    assert_eq!(bus.read_byte_data(0x70, 0xA1), Some(1));
}

#[test]
fn register_suffix_targets_one_ene_register() {
    let bus = bus_with(sticks(vec![EneStick::v2(0).at(0x70)]));
    let _l = bus.lock().unwrap();
    bus.core()
        .inject(FaultRule::new("smbus.write.0x70.0x01.r0x8021", Fault::IoError).forever());
    assert!(reg_write(&bus, 0x70, R_DIRECT, 0).is_ok());
    assert!(reg_write(&bus, 0x70, R_MODE, 1).is_err());
    assert!(reg_write(&bus, 0x70, R_SPEED, 1).is_ok());
}

#[test]
fn host_open_fails_for_a_missing_controller_or_an_injected_fault() {
    let (_, bus) = sim_ram_bench(&SimSmbusSpec::default());
    let host = SimRamBackend::new(Arc::clone(&bus));
    assert!(host.open(SmbusController::I801).is_err());
    assert!(host.open(SmbusController::Piix4).is_ok());
    bus.core()
        .inject(FaultRule::new("smbus.open", Fault::IoError));
    assert!(host.open(SmbusController::Piix4).is_err());
    assert_eq!(host.ports(&bus), vec![0, 1, 2]);
}

// ---------------------------------------------------------------------------------------------
// Smoke tests: the real remap / scan / apply code over the simulated bus
// ---------------------------------------------------------------------------------------------

fn mixed_board() -> SimSmbusSpec {
    SimSmbusSpec {
        ene: vec![EneStick::v2(0), EneStick::v2(1), EneStick::v1(2).at(0x72)],
        plain_slots: vec![3],
        foreign: vec![ForeignChip::at(0x73)],
        ..Default::default()
    }
}

#[test]
fn scan_finds_exactly_the_ene_sticks_and_never_touches_spd_or_the_foreign_chip() {
    let (backend, bus) = sim_ram_bench(&mixed_board());
    let probe = backend.probe();
    assert!(probe.available);
    let mut found: Vec<(u8, bool, &str, &str)> = probe
        .modules
        .iter()
        .map(|m| {
            (
                m.address_7bit,
                m.is_v2,
                m.firmware.as_str(),
                m.backend.as_str(),
            )
        })
        .collect();
    found.sort();
    assert_eq!(
        found,
        vec![
            (0x70, true, "AUDA0-E6K5-0101", "pawnio_piix4"),
            (0x71, true, "AUDA0-E6K5-0101", "pawnio_piix4"),
            (0x72, false, "DIMM_LED-0102", "pawnio_piix4"),
        ]
    );
    let homes: Vec<(u8, u8)> = bus.ene_states().iter().map(|s| (s.slot, s.addr)).collect();
    assert_eq!(homes, vec![(0, 0x70), (1, 0x71), (2, 0x72)]);
    assert_eq!(bus.catastrophes(), Vec::<Catastrophe>::new());
    assert_eq!(protected_touches(&bus), Vec::<SimEvent>::new());
    assert_eq!(writes_to(&bus, 0x73), 0);
    assert_eq!(bus.foreign_regs(0x73).unwrap(), ForeignChip::at(0x73).regs);
    assert_eq!(bus.flash().unwrap().original, bus.flash().unwrap().current);
}

#[test]
fn micron_sticks_are_found_but_never_written() {
    let (backend, bus) = sim_ram_bench(&sticks(vec![
        EneStick::v2(0).at(0x70).micron(),
        EneStick::v2(1).at(0x71),
    ]));
    let probe = backend.probe();
    let addrs: Vec<u8> = probe.modules.iter().map(|m| m.address_7bit).collect();
    assert_eq!(addrs, vec![0x71]);
    // Even a stale module list naming the Micron stick must not reach it.
    let mut stale = probe.modules[0].clone();
    stale.address_7bit = 0x70;
    let ram = RamRgb::new(vec![backend]);
    assert!(ram.apply(&[stale], None, &static_effect(RED)).is_err());
    let micron = bus.ene_state(0x70).unwrap();
    assert_eq!(micron.staged, micron.eeprom, "Micron registers untouched");
}

#[test]
fn busy_mutex_means_no_transfer_at_all() {
    let (backend, bus) = sim_ram_bench(&mixed_board());
    bus.set_lock_busy(true);
    let probe = backend.probe();
    assert!(probe.modules.is_empty());
    let m = EneRamModule {
        address_7bit: 0x72,
        bus_arg: 0,
        firmware: "DIMM_LED-0102".into(),
        is_v2: false,
        led_count: 5,
        current_mode: 1,
        backend: "pawnio_piix4".into(),
    };
    assert!(backend.apply(&[&m], &static_effect(RED)).is_err());
    assert!(backend.set_modes(&[(&m, 0)]).is_err());
    let frame = DirectFrame {
        module: &m,
        colors: &[RED],
        shown: &[],
        enter: true,
    };
    assert!(backend.apply_direct(&[frame]).is_err());
    assert_eq!(bus.core().events(), Vec::<SimEvent>::new());
}

#[test]
fn applied_effect_lands_in_the_ene_registers_through_the_driver() {
    let (backend, bus) = sim_ram_bench(&sticks(vec![EneStick::v2(0), EneStick::v2(1)]));
    let driver = RamRgbDriver::new(RamRgb::new(vec![backend]));
    let mut devices = driver.discover();
    assert_eq!(devices.len(), 1);
    let dev = &mut devices[0];
    assert_eq!(dev.info().id, bus.core().id());
    let light = dev.lighting().expect("RAM lighting");
    light
        .apply_hardware_effect(&EffectRequest {
            effect: "Static".into(),
            zone: None,
            colors: vec![RED],
            speed: None,
            brightness: None,
            reverse: false,
            save: true,
        })
        .unwrap();
    for st in bus.ene_states() {
        assert!(!st.active.direct);
        assert_eq!(st.active.mode, EneRamMode::Static as u8);
        assert!(st.active.colors.iter().all(|&c| c == RED), "{st:?}");
        assert_eq!(st.eeprom, st.active, "saved to EEPROM");
    }

    // Per-LED frame: direct mode, colours live.
    let frame: Vec<Rgb> = (0..16).map(|i| Rgb::new(i, 0, 0xFF - i)).collect();
    light.set_frame(&frame).unwrap();
    let st = bus.ene_states();
    assert!(st.iter().all(|s| s.active.direct));
    assert_eq!(st[0].direct_colors, frame[..8].to_vec());
    assert_eq!(st[1].direct_colors, frame[8..].to_vec());

    // Release hands the sticks back to the effect they had.
    light.release().unwrap();
    for st in bus.ene_states() {
        assert!(!st.active.direct);
        assert_eq!(st.active.mode, EneRamMode::Static as u8);
        assert!(st.active.colors.iter().all(|&c| c == RED));
    }
    assert_eq!(bus.catastrophes(), Vec::<Catastrophe>::new());
    assert_eq!(protected_touches(&bus), Vec::<SimEvent>::new());
}

fn one_stick_ram() -> (RamRgb, Arc<SimSmbus>, Vec<EneRamModule>) {
    let (backend, bus) = sim_ram_bench(&sticks(vec![EneStick::v2(0).at(0x70)]));
    let modules = backend.probe().modules;
    assert_eq!(modules.len(), 1);
    (RamRgb::new(vec![backend]), bus, modules)
}

#[test]
fn faults_mid_apply_are_reported() {
    for (op, skip, fault) in [
        ("smbus.write.0x70.0x01.r0x8166", 0, Fault::IoError),
        ("smbus.write.0x70.0x01", 3, Fault::Disconnect),
        ("smbus.write.0x70.0x01.r0x80A0", 0, Fault::NoReply),
        ("smbus.read.0x70.0xA5", 0, Fault::Corrupt),
    ] {
        let (ram, bus, modules) = one_stick_ram();
        bus.core().inject(FaultRule::new(op, fault).after(skip));
        let res = ram.apply(&modules, None, &static_effect(RED));
        assert!(res.is_err(), "{op} {fault:?} went unreported: {res:?}");
        assert_eq!(bus.catastrophes(), Vec::<Catastrophe>::new());
    }
}

#[test]
fn a_corrupted_fingerprint_stops_every_write() {
    let (ram, bus, modules) = one_stick_ram();
    bus.core().clear_events();
    bus.core()
        .inject(FaultRule::new("smbus.read.0x70.0xA5", Fault::Corrupt));
    assert!(ram.apply(&modules, None, &static_effect(RED)).is_err());
    assert_eq!(writes_to(&bus, 0x70), 0);
}

// ---------------------------------------------------------------------------------------------
// Former lab findings (driver bugs found against the model, now fixed): regression tests.
// ---------------------------------------------------------------------------------------------

#[test]
fn no_half_applied_colour_after_a_fault_mid_apply() {
    let (ram, bus, modules) = one_stick_ram();
    let ram = Arc::new(ram);
    ram.apply(&modules, None, &static_effect(RED)).unwrap();
    // LED 2 red byte fails while switching to blue.
    bus.core().inject(FaultRule::new(
        "smbus.write.0x70.0x01.r0x8166",
        Fault::IoError,
    ));
    assert!(ram.apply(&modules, None, &static_effect(BLUE)).is_err());
    let mut dev = RamRgbDevice::from_test_modules(Arc::clone(&ram), modules);
    dev.release().unwrap();
    let shown = bus.ene_state(0x70).unwrap().active.colors;
    assert!(
        shown.iter().all(|&c| c == RED) || shown.iter().all(|&c| c == BLUE),
        "half-applied colour shown after the fault: {shown:?}"
    );
}

#[test]
fn skipped_stick_in_a_direct_frame_is_reported_or_retried() {
    let (ram, bus, modules) = one_stick_ram();
    let mut dev = RamRgbDevice::from_test_modules(Arc::new(ram), modules);
    let frame = vec![RED; 8];
    // The bus is busy for a moment: every fingerprint read of byte 0 misses (3 tries).
    bus.core()
        .inject(FaultRule::new("smbus.read.0x70.0xA0", Fault::IoError).times(3));
    assert!(dev.set_frame(&frame).is_err());
    // The same frame again, bus healthy.
    dev.set_frame(&frame).unwrap();
    let st = bus.ene_state(0x70).unwrap();
    assert!(st.active.direct && st.direct_colors == frame, "{st:?}");
}

#[test]
fn a_frame_cut_short_is_sent_again_in_full() {
    let (ram, bus, modules) = one_stick_ram();
    let mut dev = RamRgbDevice::from_test_modules(Arc::new(ram), modules);
    dev.set_frame(&[RED; 8]).unwrap();
    // The change to blue stops half-way: some LEDs are blue, some red.
    bus.core()
        .inject(FaultRule::new("smbus.write.0x70.0x01", Fault::IoError).after(5));
    assert!(dev.set_frame(&[BLUE; 8]).is_err());
    dev.set_frame(&[BLUE; 8]).unwrap();
    let st = bus.ene_state(0x70).unwrap();
    assert_eq!(st.direct_colors, [BLUE; 8]);
}

#[test]
fn v1_stick_with_unreadable_led_count_keeps_its_control_registers() {
    let (backend, bus) = sim_ram_bench(&sticks(vec![EneStick::v1(0).at(0x70)]));
    bus.core()
        .inject(FaultRule::new("smbus.read.0x70.0x81.r0x1C02", Fault::IoError).times(4));
    let modules = backend.probe().modules;
    assert_eq!(modules.len(), 1);
    let ram = RamRgb::new(vec![backend]);
    ram.apply(&modules, None, &static_effect(Rgb::new(0x11, 0x22, 0x33)))
        .unwrap();
    let st = bus.ene_state(0x70).unwrap();
    assert!(
        !st.active.direct && st.active.mode == EneRamMode::Static as u8,
        "static effect hidden: led_count={} {st:?}",
        modules[0].led_count
    );
}

#[test]
fn sticks_outside_slot_0_are_remapped_individually() {
    let (backend, bus) = sim_ram_bench(&sticks(vec![EneStick::v2(1), EneStick::v2(3)]));
    let probe = backend.probe();
    let addrs: Vec<u8> = probe.modules.iter().map(|m| m.address_7bit).collect();
    let homes: Vec<u8> = bus.ene_states().iter().map(|s| s.addr).collect();
    assert_eq!(
        probe.modules.len(),
        2,
        "modules at {addrs:02X?}, sticks at {homes:02X?}"
    );
}

#[test]
fn a_corrupted_colour_write_is_detected() {
    let (ram, bus, modules) = one_stick_ram();
    // Pointer writes before it: 6 for the vendor check, 28 for the read-before-write of the
    // effect block (REG_DIRECT, 8 x RBG, mode, speed, direction), 1 for REG_DIRECT and 1 for
    // LED 0 red. The LED 0 blue pointer flips to the red register.
    bus.core()
        .inject(FaultRule::new("smbus.write.0x70.0x00", Fault::Corrupt).after(36));
    let res = ram.apply(&modules, None, &static_effect(RED));
    assert!(
        bus.core().events().iter().any(|e| matches!(
            e,
            SimEvent::Fault {
                fault: Fault::Corrupt,
                ..
            }
        )),
        "the corruption never fired"
    );
    let shown = bus.ene_state(0x70).unwrap().active.colors;
    assert!(
        res.is_err() || shown.iter().all(|&c| c == RED),
        "reported {res:?} but shows {shown:?}"
    );
}

#[test]
fn effects_apply_on_controllers_that_read_back_latched_values() {
    let (backend, bus) = sim_ram_bench(&sticks(vec![EneStick::v2(0).at(0x70).reads_latched()]));
    let modules = backend.probe().modules;
    assert_eq!(modules.len(), 1);
    let ram = RamRgb::new(vec![backend]);
    for color in [RED, BLUE] {
        ram.apply(&modules, None, &static_effect(color)).unwrap();
        let st = bus.ene_state(0x70).unwrap();
        assert_eq!(st.active.mode, EneRamMode::Static as u8);
        assert!(st.active.colors.iter().all(|&c| c == color), "{st:?}");
    }

    // A corrupted write is still caught by the read-back after APPLY, and rewritten.
    // Pointer writes before LED 0 blue: 6 vendor, 28 read-before-write, REG_DIRECT, LED 0 red.
    bus.core()
        .inject(FaultRule::new("smbus.write.0x70.0x00", Fault::Corrupt).after(36));
    let res = ram.apply(&modules, None, &static_effect(RED));
    assert!(bus.core().events().iter().any(|e| matches!(
        e,
        SimEvent::Fault {
            fault: Fault::Corrupt,
            ..
        }
    )));
    let shown = bus.ene_state(0x70).unwrap().active.colors;
    assert!(
        res.is_err() || shown.iter().all(|&c| c == RED),
        "reported {res:?} but shows {shown:?}"
    );
    assert_eq!(bus.catastrophes(), Vec::<Catastrophe>::new());
}

/// Going through the other ports takes seconds on a real board.
#[test]
fn the_search_stops_once_every_installed_stick_is_found() {
    let kit = || vec![EneStick::v2(0).at(0x70), EneStick::v2(1).at(0x71)];
    let (backend, bus) = sim_ram_bench(&sticks(kit()));
    assert_eq!(backend.probe().modules.len(), 2);
    assert_eq!(bus.st().port, 0, "both sticks are on the first port");

    let (backend, bus) = sim_ram_bench(&SimSmbusSpec {
        installed_dimms: Some(4),
        ..sticks(kit())
    });
    assert_eq!(backend.probe().modules.len(), 2);
    assert_eq!(bus.st().port, 2, "looks everywhere for the other two");
}

/// Seen on real hardware (2026-12-27): one of the two sticks stayed silent for longer than the
/// single 40 ms retry and was missing until the next start.
#[test]
fn a_stick_silent_during_the_first_scans_is_still_found() {
    let (backend, bus) = sim_ram_bench(&sticks(vec![
        EneStick::v2(0).at(0x70),
        EneStick::v2(1).at(0x71),
    ]));
    // A silent stick costs a scan 3 fingerprint reads: the first scan and two retries miss it.
    bus.core()
        .inject(FaultRule::new("smbus.read.0x71", Fault::IoError).times(9));
    assert_eq!(backend.probe().modules.len(), 2);
    assert_eq!(bus.catastrophes(), Vec::<Catastrophe>::new());
}
