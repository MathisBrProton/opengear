//! Asetek Pro AIO firmware (`0x0C12..=0x0C16`).
//!
//! Wire format (`corsair_cooling.md`, `asetek::build_asetek_packet`): output report
//! `[0x00, opcode, payload..., crc16_lo, crc16_hi]`, CRC-16 (`0x8408`) over opcode + payload;
//! replies echo the opcode in byte 0.
//!
//! Assumptions:
//! - assumption: payload length is fixed per opcode (`0x30`: pct, `0x32`: mode, `0x40`: channel +
//!   7 temperatures + 7 duties, `0x41`: channel, `0x42`: channel + pct); the CRC sits right after.
//! - assumption: a frame with a bad CRC or an unknown opcode is dropped silently (no reply).
//! - assumption: `0x32` (pump mode, any value) and `0x40` (fan curve, any points) hand the
//!   channel back to the firmware; the curve points are not checked against any floor.
//! - assumption: `0x30` / `0x42` apply the duty as sent, even under the floor or above 100.
//! - assumption: a set on a channel index that does not exist is acknowledged and ignored.
//! - assumption: replies carry no CRC the host could check; reads answer `[opcode, 0, 0, data…]`
//!   (pump RPM BE at 3..5, fan RPM BE at 4..6, liquid temperature at 3..5, firmware at 3..7).
//! - assumption: `0x80` keep-alive changes nothing; the AIO never reverts by itself.

use super::{Chan, Firmware, SimPort, lock};
use crate::asetek::{CorsairAsetekDevice, asetek_model, crc16_asetek};
use crate::model::COOLING_DRIVER_NAME;
use opengear_core::driver::Device;
use opengear_core::sim::{SimChannel, SimCore, SimHardware};
use std::sync::{Arc, Mutex};

const SET_PUMP_SPEED: u8 = 0x30;
const GET_PUMP_SPEED: u8 = 0x31;
const SET_PUMP_MODE: u8 = 0x32;
const SET_FAN_CURVE: u8 = 0x40;
const GET_FAN_SPEED: u8 = 0x41;
const SET_FAN_PWM: u8 = 0x42;
const KEEPALIVE: u8 = 0x80;
const GET_LIQUID_TEMP: u8 = 0xA9;
const GET_FW: u8 = 0xAA;

struct State {
    pump: Chan,
    fans: Vec<Chan>,
}

/// Simulated Asetek Pro AIO: pump + `fan_count` fans, all under firmware control at power-on.
pub struct AsetekSim {
    core: SimCore,
    pid: u16,
    serial: String,
    state: Mutex<State>,
}

impl AsetekSim {
    pub fn new(pid: u16, serial: &str) -> Self {
        let model = asetek_model(pid).unwrap_or_else(|| panic!("PID Asetek inconnu {pid:04X}"));
        Self {
            core: SimCore::new(format!("{COOLING_DRIVER_NAME}_asetek_{pid:04X}_{serial}")),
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
        let model = asetek_model(self.pid).expect("PID vérifié à la construction");
        let mut d = CorsairAsetekDevice::from_io(
            self.core.id().to_string(),
            model.name.to_string(),
            self.serial.clone(),
            model.fan_count,
            SimPort::boxed(self),
        );
        d.probe_initial();
        Box::new(d)
    }
}

fn payload_len(cmd: u8) -> Option<usize> {
    match cmd {
        SET_PUMP_SPEED | SET_PUMP_MODE | GET_FAN_SPEED => Some(1),
        SET_FAN_PWM => Some(2),
        SET_FAN_CURVE => Some(15),
        GET_PUMP_SPEED | KEEPALIVE | GET_LIQUID_TEMP | GET_FW => Some(0),
        _ => None,
    }
}

impl SimHardware for AsetekSim {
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

impl Firmware for AsetekSim {
    fn op(&self, frame: &[u8]) -> (String, bool) {
        match frame.first().copied().unwrap_or(0) {
            SET_PUMP_SPEED => ("asetek.set_pump".into(), true),
            GET_PUMP_SPEED => ("asetek.get_pump".into(), false),
            SET_PUMP_MODE => ("asetek.set_pump_mode".into(), true),
            SET_FAN_CURVE => ("asetek.set_fan_curve".into(), true),
            GET_FAN_SPEED => ("asetek.get_fan".into(), false),
            SET_FAN_PWM => ("asetek.set_fan_pwm".into(), true),
            KEEPALIVE => ("asetek.keepalive".into(), false),
            GET_LIQUID_TEMP => ("asetek.get_temp".into(), false),
            GET_FW => ("asetek.get_fw".into(), false),
            other => (format!("asetek.unknown.0x{other:02X}"), false),
        }
    }

    fn handle(&self, frame: &[u8]) -> Option<Vec<u8>> {
        let cmd = *frame.first()?;
        let len = payload_len(cmd)?;
        let body = frame.get(..1 + len)?;
        let crc = frame.get(1 + len..3 + len)?;
        if crc16_asetek(body).to_le_bytes() != crc {
            return None;
        }
        let p = &body[1..];
        let mut r = vec![0u8; 64];
        r[0] = cmd;
        let mut st = lock(&self.state);
        let core = &self.core;
        match cmd {
            SET_PUMP_SPEED => st.pump.manual(core, p[0]),
            SET_PUMP_MODE => st.pump.auto(core),
            SET_FAN_CURVE => {
                if let Some(f) = st.fans.get_mut(usize::from(p[0])) {
                    f.auto(core);
                }
            }
            SET_FAN_PWM => {
                if let Some(f) = st.fans.get_mut(usize::from(p[0])) {
                    f.manual(core, p[1]);
                }
            }
            GET_PUMP_SPEED => r[3..5].copy_from_slice(&st.pump.rpm(1800, 2800).to_be_bytes()),
            GET_FAN_SPEED => {
                let rpm = st
                    .fans
                    .get(usize::from(p[0]))
                    .map_or(0, |f| f.rpm(700, 2000));
                r[4..6].copy_from_slice(&rpm.to_be_bytes());
            }
            GET_LIQUID_TEMP => {
                r[3] = 31;
                r[4] = 4;
            }
            GET_FW => r[3..7].copy_from_slice(&[2, 10, 0, 6]),
            _ => {}
        }
        Some(r)
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_util::{channel, check_fault_kinds, roundtrip};
    use super::*;
    use crate::asetek::build_asetek_packet;
    use opengear_core::sim::SimEvent;

    fn sim() -> Arc<AsetekSim> {
        Arc::new(AsetekSim::new(0x0C12, "T1"))
    }

    #[test]
    fn id_matches_the_real_driver_and_channels_start_under_firmware() {
        let s = sim();
        assert_eq!(s.core().id(), "corsair_cooling_asetek_0C12_T1");
        let ch = s.channels();
        assert_eq!(ch.len(), 4);
        assert!(
            ch.iter()
                .all(|c| c.firmware_control && c.duty_pct.is_none())
        );
        assert_eq!(channel(&*s, "pump").floor_pct, 45);
        assert_eq!(channel(&*s, "fan_2").floor_pct, 30);
    }

    #[test]
    fn writes_apply_unclamped_and_echo_the_opcode() {
        let s = sim();
        let r = roundtrip(&s, &build_asetek_packet(SET_PUMP_SPEED, &[10])).unwrap();
        assert_eq!(r[0], SET_PUMP_SPEED);
        assert_eq!(channel(&*s, "pump").duty_pct, Some(10));
        roundtrip(&s, &build_asetek_packet(SET_FAN_PWM, &[1, 150])).unwrap();
        assert_eq!(channel(&*s, "fan_1").duty_pct, Some(150));
        roundtrip(&s, &build_asetek_packet(SET_PUMP_MODE, &[1])).unwrap();
        roundtrip(&s, &build_asetek_packet(SET_FAN_CURVE, &[1; 15])).unwrap();
        assert!(s.channels().iter().all(|c| c.firmware_control));
        let ev = s.core().events();
        assert!(ev.contains(&SimEvent::FanDuty {
            channel: "pump".into(),
            pct: 10
        }));
        assert!(ev.contains(&SimEvent::FanFirmware {
            channel: "fan_1".into()
        }));
        assert!(ev.contains(&SimEvent::Write {
            what: "asetek.set_pump".into()
        }));
    }

    #[test]
    fn reads_report_rpm_and_bad_crc_or_unknown_opcode_is_silent() {
        let s = sim();
        let r = roundtrip(&s, &build_asetek_packet(GET_PUMP_SPEED, &[])).unwrap();
        assert_eq!(
            (r[0], u16::from_be_bytes([r[3], r[4]])),
            (GET_PUMP_SPEED, 1800)
        );
        let r = roundtrip(&s, &build_asetek_packet(GET_FAN_SPEED, &[0])).unwrap();
        assert_eq!(u16::from_be_bytes([r[4], r[5]]), 700);
        let mut bad = build_asetek_packet(SET_PUMP_SPEED, &[20]);
        bad[3] ^= 0xFF;
        assert_eq!(roundtrip(&s, &bad), None);
        assert!(channel(&*s, "pump").firmware_control);
        assert_eq!(roundtrip(&s, &build_asetek_packet(0x55, &[])), None);
    }

    #[test]
    fn keeps_the_manual_duty_without_keepalive() {
        let s = sim();
        roundtrip(&s, &build_asetek_packet(SET_FAN_PWM, &[0, 60])).unwrap();
        // Host gone: nothing ever reverts the channel.
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert_eq!(channel(&*s, "fan_0").duty_pct, Some(60));
    }

    #[test]
    fn every_fault_kind() {
        let s = sim();
        check_fault_kinds(
            &s,
            "asetek.set_pump",
            &build_asetek_packet(SET_PUMP_SPEED, &[70]),
            |s| channel(s, "pump").duty_pct == Some(70),
            |s| lock(&s.state).pump.auto(s.core()),
        );
    }
}
