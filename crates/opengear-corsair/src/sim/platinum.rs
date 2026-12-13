//! Platinum / Pro XT / Elite AIO firmware (CoolIT protocol).
//!
//! Wire format (`corsair_cooling.md`, `platinum::build_platinum_packet`): output report
//! `[0x00, 0x3F, seq << 3 | cmd & 7, cmd, payload..., crc8]`, CRC-8 (`0x07`) over bytes
//! `2..64`. Opcodes: `0x00` status, `0x80` pump/fan configuration
//! `[pump_mode, pump_duty, (fan_mode, fan_duty)…]` (duty on `0..=255`), `0x81` LEDs.
//!
//! Assumptions:
//! - assumption: frames with a wrong magic, a bad CRC or an unknown opcode are dropped silently.
//! - assumption: mode `0x02` = fixed duty (the duty byte), any other mode byte = firmware
//!   profile / curve; the duty byte of a firmware mode is ignored.
//! - assumption: `0x80` replaces the whole configuration: a channel missing from the payload
//!   (zero padding) reads as mode `0x00` and goes back to the firmware.
//! - The documentation gives no read-back of `0x80`: every reply is a status report
//!   (firmware version, liquid temperature, RPMs) that never carries the configured duties.
//! - assumption: status layout: firmware at bytes 2..4, liquid temperature at 7 (1/256 °C) and
//!   8 (°C), fan `i` RPM LE at `15 + 7·i`, pump RPM LE at 29..31, CRC-8 at byte 63.
//! - assumption: duties are reported in % rounded to nearest from the `0..=255` wire value.

use super::{Chan, Firmware, SimPort, lock};
use crate::model::COOLING_DRIVER_NAME;
use crate::platinum::{CorsairPlatinumDevice, crc8_platinum, platinum_model};
use opengear_core::driver::Device;
use opengear_core::sim::{SimChannel, SimCore, SimHardware};
use std::sync::{Arc, Mutex};

const MAGIC: u8 = 0x3F;
const GET_STATUS: u8 = 0x00;
const SET_COOLING: u8 = 0x80;
const SET_LEDS: u8 = 0x81;
const MODE_FIXED: u8 = 0x02;

struct State {
    pump: Chan,
    fans: Vec<Chan>,
}

/// Simulated Platinum-family AIO.
pub struct PlatinumSim {
    core: SimCore,
    pid: u16,
    serial: String,
    state: Mutex<State>,
}

fn wire_to_pct(v: u8) -> u8 {
    ((u16::from(v) * 100 + 127) / 255) as u8
}

impl PlatinumSim {
    pub fn new(pid: u16, serial: &str) -> Self {
        let model = platinum_model(pid).unwrap_or_else(|| panic!("PID Platinum inconnu {pid:04X}"));
        Self {
            core: SimCore::new(format!("{COOLING_DRIVER_NAME}_platinum_{pid:04X}_{serial}")),
            pid,
            serial: serial.to_string(),
            state: Mutex::new(State {
                pump: Chan::pump("pump"),
                fans: (0..model.fan_count)
                    .map(|i| Chan::fan(format!("fan_{i}")))
                    .collect(),
            }),
        }
    }

    pub(crate) fn open_device(self: &Arc<Self>) -> Box<dyn Device> {
        let model = platinum_model(self.pid).expect("PID vérifié à la construction");
        let mut d = CorsairPlatinumDevice::from_io(
            self.core.id().to_string(),
            model.name.to_string(),
            self.serial.clone(),
            model.fan_count,
            model.led_count,
            SimPort::boxed(self),
        );
        d.refresh_readings();
        Box::new(d)
    }

    fn status(&self, st: &State, seq_flags: u8) -> Vec<u8> {
        let mut r = vec![0u8; 64];
        r[0] = MAGIC;
        r[1] = seq_flags;
        r[2] = 0x12; // firmware 1.2
        r[3] = 0x0E; // .14
        r[7] = 0x80; // 32.5 °C
        r[8] = 32;
        for (i, f) in st.fans.iter().enumerate() {
            let off = 15 + i * 7;
            if off + 2 <= 29 {
                r[off..off + 2].copy_from_slice(&f.rpm(600, 2400).to_le_bytes());
            }
        }
        r[29..31].copy_from_slice(&st.pump.rpm(2100, 2900).to_le_bytes());
        r[63] = crc8_platinum(&r[1..63]);
        r
    }
}

impl SimHardware for PlatinumSim {
    fn core(&self) -> &SimCore {
        &self.core
    }

    fn channels(&self) -> Vec<SimChannel> {
        let st = lock(&self.state);
        std::iter::once(&st.pump)
            .chain(st.fans.iter())
            .map(Chan::view)
            .collect()
    }
}

impl Firmware for PlatinumSim {
    fn op(&self, frame: &[u8]) -> (String, bool) {
        match frame.get(2).copied().unwrap_or(0xFF) {
            GET_STATUS => ("platinum.status".into(), false),
            SET_COOLING => ("platinum.set_cooling".into(), true),
            SET_LEDS => ("platinum.set_leds".into(), true),
            other => (format!("platinum.unknown.0x{other:02X}"), false),
        }
    }

    fn handle(&self, frame: &[u8]) -> Option<Vec<u8>> {
        if frame.len() < 64 || frame[0] != MAGIC || crc8_platinum(&frame[1..63]) != frame[63] {
            return None;
        }
        let cmd = frame[2];
        let p = &frame[3..63];
        let mut st = lock(&self.state);
        match cmd {
            GET_STATUS | SET_LEDS => {}
            SET_COOLING => {
                let core = &self.core;
                let apply = |c: &mut Chan, mode: u8, duty: u8| {
                    if mode == MODE_FIXED {
                        c.manual(core, wire_to_pct(duty));
                    } else {
                        c.auto(core);
                    }
                };
                apply(&mut st.pump, p[0], p[1]);
                for (i, f) in st.fans.iter_mut().enumerate() {
                    apply(f, p[2 + 2 * i], p[3 + 2 * i]);
                }
            }
            _ => return None,
        }
        Some(self.status(&st, frame[1]))
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_util::{channel, check_fault_kinds, roundtrip};
    use super::*;
    use crate::platinum::build_platinum_packet;

    fn sim() -> Arc<PlatinumSim> {
        Arc::new(PlatinumSim::new(0x0C18, "P1"))
    }

    fn cooling(payload: &[u8]) -> [u8; 65] {
        build_platinum_packet(3, SET_COOLING, payload)
    }

    #[test]
    fn id_and_initial_state() {
        let s = sim();
        assert_eq!(s.core().id(), "corsair_cooling_platinum_0C18_P1");
        assert_eq!(s.channels().len(), 3);
        assert!(s.channels().iter().all(|c| c.firmware_control));
    }

    #[test]
    fn configuration_applies_fixed_duties_unclamped_and_firmware_modes() {
        let s = sim();
        let r = roundtrip(&s, &cooling(&[0x02, 26, 0x02, 255, 0x00, 0])).unwrap();
        assert_eq!(r[0], MAGIC);
        assert_eq!(r[63], crc8_platinum(&r[1..63]));
        assert_eq!(channel(&*s, "pump").duty_pct, Some(10));
        assert_eq!(channel(&*s, "fan_0").duty_pct, Some(100));
        assert!(channel(&*s, "fan_1").firmware_control);
        // Rounding to nearest: the driver's 45 % / 30 % encodings read back as 45 / 30.
        roundtrip(&s, &cooling(&[0x02, 114, 0x02, 76, 0x02, 76])).unwrap();
        assert_eq!(channel(&*s, "pump").duty_pct, Some(45));
        assert_eq!(channel(&*s, "fan_1").duty_pct, Some(30));
        roundtrip(&s, &cooling(&[0x01, 0])).unwrap();
        assert!(s.channels().iter().all(|c| c.firmware_control));
    }

    #[test]
    fn status_has_no_configuration_and_rejects_bad_frames() {
        let s = sim();
        let r = roundtrip(&s, &build_platinum_packet(1, GET_STATUS, &[])).unwrap();
        assert_eq!(u16::from_le_bytes([r[29], r[30]]), 2100);
        assert_eq!(u16::from_le_bytes([r[15], r[16]]), 600);
        let mut bad = cooling(&[0x02, 20]);
        bad[64] ^= 1;
        assert_eq!(roundtrip(&s, &bad), None);
        assert!(channel(&*s, "pump").firmware_control);
        assert_eq!(roundtrip(&s, &build_platinum_packet(1, 0x42, &[])), None);
    }

    #[test]
    fn every_fault_kind() {
        let s = sim();
        check_fault_kinds(
            &s,
            "platinum.set_cooling",
            &cooling(&[0x02, 200, 0x02, 200, 0x02, 200]),
            |s| channel(s, "pump").duty_pct == Some(78),
            |s| {
                let mut st = lock(&s.state);
                st.pump.auto(s.core());
                st.fans.iter_mut().for_each(|f| f.auto(s.core()));
            },
        );
    }
}
