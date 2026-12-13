//! HXi / RMi PSU firmware: PMBus tunneled over HID.
//!
//! Wire format (`corsair_cooling.md`): output report `[0x00, op, register, data…]`, op `0x02` =
//! write, `0x03` = read; reply `[op, register, data…]`. Registers: `PAGE 0x00`, `FAN_COMMAND_1
//! 0x3B` (duty %), `FAN_MODE 0xF0`, `MFR_12V_OCP_MODE 0xD8`, telemetry in LINEAR11.
//!
//! Assumptions:
//! - assumption: `PAGE` accepts `0..=2` (12 V, 5 V, 3.3 V); any other value is acknowledged and
//!   ignored (no PMBus NACK on this tunnel).
//! - assumption: `FAN_MODE` and `FAN_COMMAND_1` are paged registers and only page 0's drive the
//!   fan: a fan write while the PSU sits on a rail page is acknowledged, lands on that rail's
//!   copy and never reaches the fan (the driver's "PSU left on a rail page" hazard).
//! - assumption: `FAN_MODE` `0x00` = firmware (zero-RPM curve), any other value = manual; manual
//!   runs at whatever `FAN_COMMAND_1` holds at that moment.
//! - assumption: `FAN_COMMAND_1` powers on at 0 % (PMBus leaves the default to the vendor) and
//!   keeps any value written, even above 100 or under the 40 % floor.
//! - assumption: `MFR_12V_OCP_MODE` stores any byte written (no validation), power-on value 1.
//! - assumption: unknown registers read as zeros; an unknown op byte gets no reply.

use super::{Chan, Firmware, SIM_PSU_FAN_FLOOR_PCT, SimPort, lock};
use crate::model::COOLING_DRIVER_NAME;
use crate::psu::{CorsairPsuDevice, psu_model_name};
use opengear_core::driver::Device;
use opengear_core::sim::{FanRole, SimChannel, SimCore, SimHardware};
use std::sync::{Arc, Mutex};

const OP_WRITE: u8 = 0x02;
const OP_READ: u8 = 0x03;

const PAGE: u8 = 0x00;
const FAN_COMMAND_1: u8 = 0x3B;
const READ_VIN: u8 = 0x88;
const READ_VOUT: u8 = 0x8B;
const READ_IOUT: u8 = 0x8C;
const READ_TEMP_1: u8 = 0x8D;
const READ_TEMP_2: u8 = 0x8E;
const READ_FAN_RPM: u8 = 0x90;
const READ_POUT: u8 = 0x96;
const OCP_MODE: u8 = 0xD8;
const TOTAL_POUT: u8 = 0xEE;
const FAN_MODE: u8 = 0xF0;

const PAGES: usize = 3;

struct State {
    page: u8,
    fan_mode: [u8; PAGES],
    fan_cmd: [u8; PAGES],
    ocp: u8,
    fan: Chan,
}

/// Simulated Corsair HXi / RMi PSU.
pub struct PsuSim {
    core: SimCore,
    pid: u16,
    serial: String,
    state: Mutex<State>,
}

/// LINEAR11 with a fixed exponent of -2 (quarter units), enough for every simulated reading.
fn linear11(v: f32) -> [u8; 2] {
    let mant = ((v * 4.0).round() as i16).clamp(-1024, 1023) as u16 & 0x07FF;
    let exp = ((-2i16) as u16 & 0x1F) << 11;
    (exp | mant).to_le_bytes()
}

fn reg_name(reg: u8) -> String {
    match reg {
        PAGE => "page".into(),
        FAN_COMMAND_1 => "fan_cmd".into(),
        FAN_MODE => "fan_mode".into(),
        OCP_MODE => "ocp".into(),
        READ_VIN => "vin".into(),
        READ_VOUT => "vout".into(),
        READ_IOUT => "iout".into(),
        READ_TEMP_1 => "temp1".into(),
        READ_TEMP_2 => "temp2".into(),
        READ_FAN_RPM => "fan_rpm".into(),
        READ_POUT => "pout".into(),
        TOTAL_POUT => "total_pout".into(),
        other => format!("reg_0x{other:02X}"),
    }
}

impl PsuSim {
    pub fn new(pid: u16, serial: &str) -> Self {
        assert!(psu_model_name(pid).is_some(), "PID PSU inconnu {pid:04X}");
        Self {
            core: SimCore::new(format!("{COOLING_DRIVER_NAME}_psu_{pid:04X}_{serial}")),
            pid,
            serial: serial.to_string(),
            state: Mutex::new(State {
                page: 0,
                fan_mode: [0; PAGES],
                fan_cmd: [0; PAGES],
                ocp: 1,
                fan: Chan::new("psu_fan", FanRole::Fan, SIM_PSU_FAN_FLOOR_PCT),
            }),
        }
    }

    pub(crate) fn open_device(self: &Arc<Self>) -> Box<dyn Device> {
        let mut d = CorsairPsuDevice::from_io(
            self.core.id().to_string(),
            psu_model_name(self.pid)
                .unwrap_or("Corsair PSU")
                .to_string(),
            self.serial.clone(),
            SimPort::boxed(self),
        );
        if let Err(e) = d.refresh_telemetry() {
            tracing::warn!("Alimentation simulée {} : {e:#}", self.core.id());
        }
        Box::new(d)
    }

    /// PMBus page currently selected (lab diagnostics).
    pub fn page(&self) -> u8 {
        lock(&self.state).page
    }

    /// Raw `MFR_12V_OCP_MODE` byte.
    pub fn ocp_mode(&self) -> u8 {
        lock(&self.state).ocp
    }

    fn sync_fan(&self, st: &mut State) {
        if st.fan_mode[0] == 0 {
            st.fan.auto(&self.core);
        } else {
            let pct = st.fan_cmd[0];
            st.fan.manual(&self.core, pct);
        }
    }
}

impl SimHardware for PsuSim {
    fn core(&self) -> &SimCore {
        &self.core
    }

    fn channels(&self) -> Vec<SimChannel> {
        vec![lock(&self.state).fan.view()]
    }
}

impl Firmware for PsuSim {
    fn op(&self, frame: &[u8]) -> (String, bool) {
        let reg = reg_name(frame.get(1).copied().unwrap_or(0));
        match frame.first().copied() {
            Some(OP_WRITE) => (format!("psu.{reg}.write"), true),
            Some(OP_READ) => (format!("psu.{reg}.read"), false),
            other => (format!("psu.op_0x{:02X}", other.unwrap_or(0)), false),
        }
    }

    fn handle(&self, frame: &[u8]) -> Option<Vec<u8>> {
        let (&op, &reg) = (frame.first()?, frame.get(1)?);
        let val = frame.get(2).copied().unwrap_or(0);
        let mut st = lock(&self.state);
        let page = usize::from(st.page);
        let mut r = vec![0u8; 64];
        r[0] = op;
        r[1] = reg;
        match op {
            OP_WRITE => {
                match reg {
                    PAGE if usize::from(val) < PAGES => st.page = val,
                    FAN_MODE => st.fan_mode[page] = val,
                    FAN_COMMAND_1 => st.fan_cmd[page] = val,
                    OCP_MODE => st.ocp = val,
                    _ => {}
                }
                r[2] = val;
                self.sync_fan(&mut st);
            }
            OP_READ => {
                let rail = [(12.1, 18.0), (5.0, 3.5), (3.3, 2.0)][page];
                let word = |v: f32| Some(linear11(v));
                let data = match reg {
                    PAGE => {
                        r[2] = st.page;
                        None
                    }
                    FAN_MODE => {
                        r[2] = st.fan_mode[page];
                        None
                    }
                    FAN_COMMAND_1 => {
                        r[2] = st.fan_cmd[page];
                        None
                    }
                    OCP_MODE => {
                        r[2] = st.ocp;
                        None
                    }
                    READ_VIN => word(230.0),
                    READ_VOUT => word(rail.0),
                    READ_IOUT => word(rail.1),
                    READ_POUT => word(rail.0 * rail.1),
                    READ_TEMP_1 => word(41.0),
                    READ_TEMP_2 => word(36.5),
                    READ_FAN_RPM => word(f32::from(st.fan.rpm(0, 2000))),
                    TOTAL_POUT => word(250.0),
                    _ => None,
                };
                if let Some(w) = data {
                    r[2..4].copy_from_slice(&w);
                }
            }
            _ => return None,
        }
        Some(r)
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_util::{channel, check_fault_kinds, roundtrip};
    use super::*;
    use crate::psu::decode_pmbus_linear11;

    fn sim() -> Arc<PsuSim> {
        Arc::new(PsuSim::new(0x1C05, "S1"))
    }

    fn w(reg: u8, v: u8) -> [u8; 4] {
        [0x00, OP_WRITE, reg, v]
    }

    fn r(reg: u8) -> [u8; 3] {
        [0x00, OP_READ, reg]
    }

    #[test]
    fn linear11_round_trips_through_the_driver_decoder() {
        for v in [230.0, 12.0, 3.25, 41.0, 0.0, 250.0] {
            let b = linear11(v);
            assert_eq!(decode_pmbus_linear11(u16::from_le_bytes(b)), v);
        }
    }

    #[test]
    fn manual_mode_runs_whatever_fan_command_holds_unclamped() {
        let s = sim();
        assert_eq!(s.core().id(), "corsair_cooling_psu_1C05_S1");
        roundtrip(&s, &w(FAN_MODE, 1)).unwrap();
        // Power-on FAN_COMMAND_1 = 0: the fan stops until a duty is written.
        assert_eq!(channel(&*s, "psu_fan").duty_pct, Some(0));
        roundtrip(&s, &w(FAN_COMMAND_1, 15)).unwrap();
        assert_eq!(channel(&*s, "psu_fan").duty_pct, Some(15));
        assert_eq!(roundtrip(&s, &r(FAN_COMMAND_1)).unwrap()[2], 15);
        roundtrip(&s, &w(FAN_MODE, 0)).unwrap();
        assert!(channel(&*s, "psu_fan").firmware_control);
        // FAN_COMMAND_1 keeps its value under firmware control.
        roundtrip(&s, &w(FAN_MODE, 1)).unwrap();
        assert_eq!(channel(&*s, "psu_fan").duty_pct, Some(15));
    }

    #[test]
    fn fan_writes_on_a_rail_page_never_reach_the_fan() {
        let s = sim();
        roundtrip(&s, &w(PAGE, 2)).unwrap();
        assert_eq!(roundtrip(&s, &r(PAGE)).unwrap()[2], 2);
        let v = roundtrip(&s, &r(READ_VOUT)).unwrap();
        assert_eq!(
            decode_pmbus_linear11(u16::from_le_bytes([v[2], v[3]])),
            3.25
        );
        roundtrip(&s, &w(FAN_MODE, 1)).unwrap();
        roundtrip(&s, &w(FAN_COMMAND_1, 80)).unwrap();
        assert!(channel(&*s, "psu_fan").firmware_control);
        roundtrip(&s, &w(PAGE, 7)).unwrap();
        assert_eq!(s.page(), 2, "out-of-range PAGE ignored");
        roundtrip(&s, &w(PAGE, 0)).unwrap();
        assert!(channel(&*s, "psu_fan").firmware_control);
    }

    #[test]
    fn ocp_unknown_registers_and_unknown_ops() {
        let s = sim();
        assert_eq!(roundtrip(&s, &r(OCP_MODE)).unwrap()[2], 1);
        roundtrip(&s, &w(OCP_MODE, 9)).unwrap();
        assert_eq!(s.ocp_mode(), 9);
        assert_eq!(roundtrip(&s, &r(0x42)).unwrap()[1..4], [0x42, 0, 0]);
        assert_eq!(roundtrip(&s, &[0x00, 0x07, PAGE]), None);
    }

    #[test]
    fn every_fault_kind() {
        let s = sim();
        check_fault_kinds(
            &s,
            "psu.fan_mode.write",
            &w(FAN_MODE, 1),
            |s| !channel(s, "psu_fan").firmware_control,
            |s| {
                let mut st = lock(&s.state);
                st.fan_mode[0] = 0;
                s.sync_fan(&mut st);
            },
        );
    }
}
