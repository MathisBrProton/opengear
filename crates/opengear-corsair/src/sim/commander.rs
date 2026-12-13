//! Commander Pro / Obsidian 1000D firmware (`corsair_cooling.md`, "Commands" table).
//!
//! Output report `[0x00, cmd, b1, b2, …]` (63-byte payload); 16-byte replies `[status, data…]`
//! with status `0x00` OK, `0x01` unsupported, `0x10` invalid argument, `0x11` no sensor,
//! `0x12` no manual PWM.
//!
//! Assumptions:
//! - assumption: `CTL_SET_FAN_FPWM` applies the duty as sent (above 100 too) on any channel
//!   `0..=5`, connected or not; `CTL_SET_FAN_CURVE` hands the channel to the firmware whatever
//!   the curve points are.
//! - assumption: a channel index above 5 gets `0x10` and changes nothing.
//! - assumption: lighting commands (`0x32..=0x38`) are acknowledged and ignored; any other
//!   opcode gets `0x01`.
//! - assumption: a DC (3-pin) channel has the same 30 % floor as a PWM one.
//! - assumption: voltage rails (`0x12`, `b1 = 0..=2`) answer BE millivolts in `b[1..=2]`.

use super::{Chan, Firmware, SimPort, lock};
use crate::commander::CorsairCommanderProDevice;
use opengear_core::driver::Device;
use opengear_core::sim::{SimChannel, SimCore, SimHardware};
use std::sync::{Arc, Mutex};

const GET_FW: u8 = 0x02;
const GET_TMP_CNCT: u8 = 0x10;
const GET_TMP: u8 = 0x11;
const GET_VOLT: u8 = 0x12;
const GET_FAN_CNCT: u8 = 0x20;
const GET_FAN_RPM: u8 = 0x21;
const GET_FAN_PWM: u8 = 0x22;
const SET_FAN_FPWM: u8 = 0x23;
const SET_FAN_CURVE: u8 = 0x25;

const OK: u8 = 0x00;
const UNSUPPORTED: u8 = 0x01;
const INVALID_ARG: u8 = 0x10;
const NO_SENSOR: u8 = 0x11;
const NO_MANUAL_PWM: u8 = 0x12;

/// Thermistors 0 and 1 connected, 2 and 3 empty.
const TEMPS_CENTI_C: [Option<i16>; 4] = [Some(3150), Some(2875), None, None];

/// Simulated Commander Pro: six fan channels, `fans[i]` = connection type of channel `i`.
pub struct CommanderProSim {
    core: SimCore,
    pid: u16,
    serial: String,
    fans: [u8; 6],
    chans: Mutex<Vec<Chan>>,
}

impl CommanderProSim {
    pub fn new(pid: u16, serial: &str, fans: [u8; 6]) -> Self {
        assert!(
            crate::commander::cpro_model_name(pid).is_some(),
            "PID Commander inconnu {pid:04X}"
        );
        Self {
            core: SimCore::new(format!("corsair_cpro_{pid:04X}_{serial}")),
            pid,
            serial: serial.to_string(),
            fans,
            chans: Mutex::new((0..6).map(|i| Chan::fan(format!("fan_{i}"))).collect()),
        }
    }

    pub(crate) fn open_device(self: &Arc<Self>) -> Box<dyn Device> {
        let mut d = CorsairCommanderProDevice::from_io_with_pid(
            self.core.id().to_string(),
            self.pid,
            crate::commander::cpro_model_name(self.pid)
                .unwrap_or("Corsair Commander Pro")
                .to_string(),
            self.serial.clone(),
            SimPort::boxed(self),
        );
        d.probe_initial();
        Box::new(d)
    }
}

impl SimHardware for CommanderProSim {
    fn core(&self) -> &SimCore {
        &self.core
    }

    /// Connected channels only: an empty header drives nothing.
    fn channels(&self) -> Vec<SimChannel> {
        lock(&self.chans)
            .iter()
            .zip(self.fans)
            .filter(|(_, t)| *t != 0)
            .map(|(c, _)| c.view())
            .collect()
    }
}

impl Firmware for CommanderProSim {
    fn op(&self, frame: &[u8]) -> (String, bool) {
        let (name, write) = match frame.first().copied().unwrap_or(0) {
            GET_FW => ("get_fw", false),
            GET_TMP_CNCT => ("get_temp_cnct", false),
            GET_TMP => ("get_temp", false),
            GET_VOLT => ("get_volt", false),
            GET_FAN_CNCT => ("get_fan_cnct", false),
            GET_FAN_RPM => ("get_rpm", false),
            GET_FAN_PWM => ("get_pwm", false),
            SET_FAN_FPWM => ("set_pwm", true),
            SET_FAN_CURVE => ("set_curve", true),
            0x30..=0x3F => ("led", true),
            _ => ("unknown", false),
        };
        (format!("cpro.{name}"), write)
    }

    fn handle(&self, frame: &[u8]) -> Option<Vec<u8>> {
        let cmd = *frame.first()?;
        let b = |i: usize| frame.get(i).copied().unwrap_or(0);
        let mut r = vec![0u8; 16];
        let mut chans = lock(&self.chans);
        let ch = usize::from(b(1));
        r[0] = match cmd {
            GET_FW => {
                r[1..4].copy_from_slice(&[0, 9, 212]);
                OK
            }
            GET_TMP_CNCT => {
                for (i, t) in TEMPS_CENTI_C.iter().enumerate() {
                    r[1 + i] = u8::from(t.is_some());
                }
                OK
            }
            GET_TMP => match TEMPS_CENTI_C.get(ch) {
                None => INVALID_ARG,
                Some(None) => NO_SENSOR,
                Some(Some(t)) => {
                    r[1..3].copy_from_slice(&t.to_be_bytes());
                    OK
                }
            },
            GET_VOLT => match [12_050u16, 5_020, 3_310].get(ch) {
                None => INVALID_ARG,
                Some(mv) => {
                    r[1..3].copy_from_slice(&mv.to_be_bytes());
                    OK
                }
            },
            GET_FAN_CNCT => {
                r[1..7].copy_from_slice(&self.fans);
                OK
            }
            GET_FAN_RPM | GET_FAN_PWM | SET_FAN_FPWM | SET_FAN_CURVE if ch >= 6 => INVALID_ARG,
            GET_FAN_RPM => {
                let rpm = if self.fans[ch] == 0 {
                    0
                } else {
                    chans[ch].rpm(900, 2000)
                };
                r[1..3].copy_from_slice(&rpm.to_be_bytes());
                OK
            }
            GET_FAN_PWM => match chans[ch].duty() {
                Some(pct) => {
                    r[1] = pct;
                    OK
                }
                None => NO_MANUAL_PWM,
            },
            SET_FAN_FPWM => {
                chans[ch].manual(&self.core, b(2));
                OK
            }
            SET_FAN_CURVE => {
                chans[ch].auto(&self.core);
                OK
            }
            0x32..=0x38 => OK,
            _ => UNSUPPORTED,
        };
        Some(r)
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_util::{channel, check_fault_kinds, roundtrip};
    use super::*;
    use crate::commander::{encode_cpro_auto_curve, encode_cpro_cmd};

    fn sim() -> Arc<CommanderProSim> {
        Arc::new(CommanderProSim::new(0x0C10, "C1", [2, 1, 0, 0, 0, 2]))
    }

    #[test]
    fn connected_channels_only_and_initial_curve_mode() {
        let s = sim();
        assert_eq!(s.core().id(), "corsair_cpro_0C10_C1");
        let ids: Vec<_> = s.channels().into_iter().map(|c| c.id).collect();
        assert_eq!(ids, ["fan_0", "fan_1", "fan_5"]);
        let r = roundtrip(&s, &encode_cpro_cmd(GET_FAN_PWM, 0, 0, 0)).unwrap();
        assert_eq!((r.len(), r[0]), (16, NO_MANUAL_PWM));
        let r = roundtrip(&s, &encode_cpro_cmd(GET_FAN_CNCT, 0, 0, 0)).unwrap();
        assert_eq!(r[..7], [OK, 2, 1, 0, 0, 0, 2]);
    }

    #[test]
    fn set_pwm_applies_unclamped_and_curve_restores() {
        let s = sim();
        assert_eq!(
            roundtrip(&s, &encode_cpro_cmd(SET_FAN_FPWM, 0, 5, 0)).unwrap()[0],
            OK
        );
        assert_eq!(channel(&*s, "fan_0").duty_pct, Some(5));
        assert_eq!(
            roundtrip(&s, &encode_cpro_cmd(GET_FAN_PWM, 0, 0, 0)).unwrap()[..2],
            [OK, 5]
        );
        roundtrip(&s, &encode_cpro_cmd(SET_FAN_FPWM, 5, 180, 0)).unwrap();
        assert_eq!(channel(&*s, "fan_5").duty_pct, Some(180));
        roundtrip(&s, &encode_cpro_auto_curve(0)).unwrap();
        roundtrip(&s, &encode_cpro_auto_curve(5)).unwrap();
        assert!(s.channels().iter().all(|c| c.firmware_control));
        assert_eq!(
            roundtrip(&s, &encode_cpro_cmd(SET_FAN_FPWM, 6, 50, 0)).unwrap()[0],
            INVALID_ARG
        );
        assert_eq!(
            roundtrip(&s, &encode_cpro_cmd(0x99, 0, 0, 0)).unwrap()[0],
            UNSUPPORTED
        );
        assert_eq!(
            roundtrip(&s, &encode_cpro_cmd(GET_TMP, 3, 0, 0)).unwrap()[0],
            NO_SENSOR
        );
    }

    #[test]
    fn every_fault_kind() {
        let s = sim();
        check_fault_kinds(
            &s,
            "cpro.set_pwm",
            &encode_cpro_cmd(SET_FAN_FPWM, 1, 66, 0),
            |s| channel(s, "fan_1").duty_pct == Some(66),
            |s| lock(&s.chans)[1].auto(s.core()),
        );
    }
}
