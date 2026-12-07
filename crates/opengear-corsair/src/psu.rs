//! Corsair HXi & RMi series USB HID Power Supply Units (`0x1C03..0x1C27`).
//!
//! Speaks HID-tunneled PMBus (`Corsair.Module.HidDevices.dll`):
//! - Read-only telemetry: AC input voltage (`0x88`), 12V/5V/3.3V rails via `PAGE (0x00)` +
//!   `READ_VOUT (0x8B)` / `READ_IOUT (0x8C)` / `READ_POUT (0x96)`, VRM & case temperatures
//!   (`0x8D`/`0x8E`), fan RPM (`0x90`), total power (`0xEE`).
//! - Fan control (`FAN_MODE = 0xF0`, `FAN_COMMAND_1 = 0x3B`): clamped to `>= 40%`
//!   (`PSU_MIN_FAN_PCT`, matching iCUE's `MinPercentValue = 0x28`), auto Zero-RPM firmware
//!   control restored on `restore_firmware_control()` AND `Drop`.
//! - 12V OCP single-rail / multi-rail toggle (`MFR_12V_OCP_MODE = 0xD8`) exposed via `settings()`.

use crate::model::COOLING_DRIVER_NAME;
use crate::proto::CORSAIR_VID;
use crate::transport::HidIo;
use anyhow::{Context, Result, bail};
use hidapi::HidApi;
use opengear_core::driver::{
    ChoiceOption, Connection, Device, DeviceInfo, DeviceKind, DeviceSpec, Section, Setting, Value,
};
use opengear_core::fans::{Cooling, FanInfo, FanTarget, clamp_target};
use std::ffi::CString;

/// Minimum manual fan speed for Corsair HXi/RMi PSUs (matches iCUE `MinPercentValue = 0x28`).
pub const PSU_MIN_FAN_PCT: u8 = 40;

const OP_READ: u8 = 0x03;
const OP_WRITE: u8 = 0x02;

const PMBUS_PAGE: u8 = 0x00;
const PMBUS_FAN_COMMAND_1: u8 = 0x3B;
const PMBUS_READ_VIN: u8 = 0x88;
const PMBUS_READ_VOUT: u8 = 0x8B;
const PMBUS_READ_IOUT: u8 = 0x8C;
const PMBUS_READ_TEMP_1: u8 = 0x8D;
const PMBUS_READ_TEMP_2: u8 = 0x8E;
const PMBUS_READ_FAN_RPM: u8 = 0x90;
const PMBUS_READ_POUT: u8 = 0x96;
const PMBUS_MFR_12V_OCP_MODE: u8 = 0xD8;
const PMBUS_TOTAL_POUT: u8 = 0xEE;
const PMBUS_FAN_MODE: u8 = 0xF0;

const SETTING_OCP_MODE: &str = "corsair.psu.ocp_mode";

pub fn psu_model_name(pid: u16) -> Option<&'static str> {
    match pid {
        0x1C03 => Some("Corsair HX750i"),
        0x1C04 => Some("Corsair HX850i"),
        0x1C05 => Some("Corsair HX1000i"),
        0x1C06 => Some("Corsair HX1200i"),
        0x1C07 => Some("Corsair RM650i"),
        0x1C08 => Some("Corsair RM750i"),
        0x1C09 => Some("Corsair RM850i"),
        0x1C0A => Some("Corsair RM1000i"),
        0x1C1E => Some("Corsair HX1000i (2022)"),
        0x1C1F => Some("Corsair HX1500i"),
        0x1C20 => Some("Corsair HX1000i (2023)"),
        0x1C21 => Some("Corsair HX1500i (2023)"),
        0x1C25 => Some("Corsair HX1000i (2025)"),
        0x1C26 => Some("Corsair HX1200i (2025)"),
        0x1C27 => Some("Corsair HX1500i (2025)"),
        _ => None,
    }
}

/// Decode PMBus 16-bit LINEAR11 floating-point format: 5-bit signed exponent + 11-bit signed mantissa.
pub fn decode_pmbus_linear11(raw: u16) -> f32 {
    let mut exp = (raw >> 11) as i16;
    if exp > 15 {
        exp -= 32;
    }
    let mut mant = (raw & 0x07FF) as i16;
    if mant > 1023 {
        mant -= 2048;
    }
    (mant as f32) * 2.0_f32.powi(i32::from(exp))
}

#[derive(Debug, Clone, Default)]
pub struct PsuRailReading {
    pub volts: f32,
    pub amps: f32,
    pub watts: f32,
}

#[derive(Debug, Clone, Default)]
pub struct PsuTelemetry {
    pub vin_v: Option<f32>,
    pub total_watts: Option<f32>,
    pub temp_vrm_c: Option<f32>,
    pub temp_case_c: Option<f32>,
    pub fan_rpm: Option<u32>,
    pub rail_12v: Option<PsuRailReading>,
    pub rail_5v: Option<PsuRailReading>,
    pub rail_3v3: Option<PsuRailReading>,
    /// `1` = Single-rail, `2` = Multi-rail.
    pub ocp_mode: Option<u8>,
}

struct HidApiRaw(hidapi::HidDevice);

impl HidIo for HidApiRaw {
    fn write(&self, data: &[u8]) -> std::result::Result<usize, hidapi::HidError> {
        self.0.write(data)
    }

    fn read_timeout(
        &self,
        buf: &mut [u8],
        timeout_ms: i32,
    ) -> std::result::Result<usize, hidapi::HidError> {
        self.0.read_timeout(buf, timeout_ms)
    }
}

pub struct CorsairPsuDevice {
    id: String,
    model: String,
    serial: String,
    io: Box<dyn HidIo>,
    telemetry: PsuTelemetry,
    fan_manual_pct: Option<u8>,
}

impl CorsairPsuDevice {
    pub fn discover_all() -> Vec<Self> {
        let Ok(api) = HidApi::new() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut seen = Vec::new();
        for info in api.device_list() {
            if info.vendor_id() != CORSAIR_VID {
                continue;
            }
            let pid = info.product_id();
            let Some(default_name) = psu_model_name(pid) else {
                continue;
            };
            let path = info.path().to_string_lossy().to_string();
            if seen.contains(&path) {
                continue;
            }
            let Ok(cpath) = CString::new(info.path().to_bytes()) else {
                continue;
            };
            let Ok(dev) = api.open_path(cpath.as_c_str()) else {
                continue;
            };
            seen.push(path);
            let serial = info.serial_number().unwrap_or("0").trim().to_string();
            let model = info
                .product_string()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(default_name)
                .to_string();
            let mut d = Self::from_io(
                format!("{COOLING_DRIVER_NAME}_psu_{pid:04X}_{serial}"),
                model,
                serial,
                Box::new(HidApiRaw(dev)),
            );
            d.refresh_telemetry();
            out.push(d);
        }
        out
    }

    pub(crate) fn from_io(id: String, model: String, serial: String, io: Box<dyn HidIo>) -> Self {
        Self {
            id,
            model,
            serial,
            io,
            telemetry: PsuTelemetry::default(),
            fan_manual_pct: None,
        }
    }

    fn pmbus_exchange(&self, op: u8, reg: u8, data: &[u8]) -> Result<[u8; 64]> {
        let mut tx = [0u8; 65];
        tx[0] = 0x00;
        tx[1] = op;
        tx[2] = reg;
        let copy = data.len().min(61);
        tx[3..3 + copy].copy_from_slice(&data[..copy]);
        self.io
            .write(&tx)
            .context("Écriture HID alimentation Corsair")?;
        let mut rx = [0u8; 65];
        let n = self
            .io
            .read_timeout(&mut rx, 250)
            .context("Lecture HID alimentation Corsair")?;
        if n == 0 {
            bail!("Délai dépassé sur alimentation Corsair");
        }
        let slice = if n == 65 && rx[0] == 0x00 {
            &rx[1..65]
        } else {
            &rx[..n.min(64)]
        };
        let mut out = [0u8; 64];
        out[..slice.len()].copy_from_slice(slice);
        Ok(out)
    }

    fn read_linear11(&self, reg: u8) -> Option<f32> {
        let rx = self.pmbus_exchange(OP_READ, reg, &[]).ok()?;
        let raw = u16::from_le_bytes([rx[2], rx[3]]);
        Some(decode_pmbus_linear11(raw))
    }

    fn read_rail(&self, page: u8) -> Option<PsuRailReading> {
        self.pmbus_exchange(OP_WRITE, PMBUS_PAGE, &[page]).ok()?;
        let volts = self.read_linear11(PMBUS_READ_VOUT)?;
        let amps = self.read_linear11(PMBUS_READ_IOUT).unwrap_or(0.0);
        let watts = self.read_linear11(PMBUS_READ_POUT).unwrap_or(volts * amps);
        Some(PsuRailReading { volts, amps, watts })
    }

    pub(crate) fn refresh_telemetry(&mut self) {
        self.telemetry.vin_v = self.read_linear11(PMBUS_READ_VIN);
        self.telemetry.temp_vrm_c = self.read_linear11(PMBUS_READ_TEMP_1);
        self.telemetry.temp_case_c = self.read_linear11(PMBUS_READ_TEMP_2);
        self.telemetry.fan_rpm = self
            .read_linear11(PMBUS_READ_FAN_RPM)
            .map(|r| r.max(0.0).round() as u32);
        self.telemetry.total_watts = self.read_linear11(PMBUS_TOTAL_POUT);
        self.telemetry.rail_12v = self.read_rail(0);
        self.telemetry.rail_5v = self.read_rail(1);
        self.telemetry.rail_3v3 = self.read_rail(2);
        let _ = self.pmbus_exchange(OP_WRITE, PMBUS_PAGE, &[0]);
        if let Ok(rx) = self.pmbus_exchange(OP_READ, PMBUS_MFR_12V_OCP_MODE, &[])
            && (rx[2] == 1 || rx[2] == 2)
        {
            self.telemetry.ocp_mode = Some(rx[2]);
        }
    }
}

impl Drop for CorsairPsuDevice {
    fn drop(&mut self) {
        if self.overridden() {
            let _ = self.restore_firmware_control();
        }
    }
}

impl Device for CorsairPsuDevice {
    fn info(&self) -> DeviceInfo {
        DeviceInfo {
            id: self.id.clone(),
            vendor: "Corsair".into(),
            model: self.model.clone(),
            kind: DeviceKind::Other,
            connection: Connection::Usb,
            firmware: None,
        }
    }

    fn refresh_status(&mut self) {
        self.refresh_telemetry();
    }

    fn specs(&self) -> Vec<DeviceSpec> {
        let t = &self.telemetry;
        let mut out = Vec::new();
        if let Some(w) = t.total_watts {
            out.push(DeviceSpec::simple("Puissance totale", format!("{w:.1} W")));
        }
        if let Some(v) = t.vin_v {
            out.push(DeviceSpec::simple("Entrée secteur", format!("{v:.0} V")));
        }
        if let Some(ref r) = t.rail_12v {
            out.push(DeviceSpec::simple(
                "Rail +12 V",
                format!("{:.2} V / {:.1} A ({:.0} W)", r.volts, r.amps, r.watts),
            ));
        }
        if let Some(ref r) = t.rail_5v {
            out.push(DeviceSpec::simple(
                "Rail +5 V",
                format!("{:.2} V / {:.1} A ({:.0} W)", r.volts, r.amps, r.watts),
            ));
        }
        if let Some(ref r) = t.rail_3v3 {
            out.push(DeviceSpec::simple(
                "Rail +3.3 V",
                format!("{:.2} V / {:.1} A ({:.0} W)", r.volts, r.amps, r.watts),
            ));
        }
        if let Some(c) = t.temp_vrm_c {
            out.push(DeviceSpec::simple("Température VRM", format!("{c:.1} °C")));
        }
        if let Some(c) = t.temp_case_c {
            out.push(DeviceSpec::simple(
                "Température boîtier",
                format!("{c:.1} °C"),
            ));
        }
        out.push(DeviceSpec::expert(
            "Numéro de série",
            self.serial.clone(),
            true,
        ));
        out
    }

    fn settings(&self) -> Vec<Setting> {
        let mut out = Vec::new();
        if let Some(ocp) = self.telemetry.ocp_mode {
            out.push(
                Setting::choice(
                    SETTING_OCP_MODE,
                    "Protection 12V OCP",
                    Section::Power,
                    vec![
                        ChoiceOption::new("1", "Mono-rail"),
                        ChoiceOption::new("2", "Multi-rail"),
                    ],
                    &ocp.to_string(),
                )
                .expert()
                .stored_in_device(),
            );
        }
        out
    }

    fn apply_setting(&mut self, id: &str, value: &Value) -> Result<()> {
        if id == SETTING_OCP_MODE {
            let mode: u8 = value
                .as_str()
                .and_then(|s| s.parse().ok())
                .filter(|&v| v == 1 || v == 2)
                .context("Mode OCP invalide (1 ou 2 attendu)")?;
            self.pmbus_exchange(OP_WRITE, PMBUS_MFR_12V_OCP_MODE, &[mode])?;
            self.telemetry.ocp_mode = Some(mode);
            return Ok(());
        }
        bail!("Réglage alimentation inconnu : {id}")
    }

    fn cooling(&mut self) -> Option<&mut dyn Cooling> {
        Some(self as &mut dyn Cooling)
    }
}

impl Cooling for CorsairPsuDevice {
    fn fans(&self) -> Vec<FanInfo> {
        vec![FanInfo {
            id: "psu_fan".into(),
            name: "Ventilateur alimentation".into(),
            rpm: self.telemetry.fan_rpm,
            max_rpm: None,
            min_pct: PSU_MIN_FAN_PCT,
            manual_pct: self.fan_manual_pct,
        }]
    }

    fn refresh(&mut self) {
        self.refresh_telemetry();
    }

    fn set_fan(&mut self, fan: Option<&str>, target: FanTarget) -> Result<()> {
        if fan.is_some_and(|id| id != "psu_fan") {
            bail!("Canal ventilateur alimentation introuvable : {:?}", fan);
        }
        let info = self.fans().remove(0);
        match clamp_target(&info, target) {
            FanTarget::Auto => {
                self.pmbus_exchange(OP_WRITE, PMBUS_FAN_MODE, &[0x00])?;
                self.fan_manual_pct = None;
            }
            FanTarget::Fixed(pct) => {
                let safe = pct.clamp(PSU_MIN_FAN_PCT, 100);
                self.pmbus_exchange(OP_WRITE, PMBUS_FAN_MODE, &[0x01])?;
                self.pmbus_exchange(OP_WRITE, PMBUS_FAN_COMMAND_1, &[safe])?;
                self.fan_manual_pct = Some(safe);
            }
        }
        Ok(())
    }

    fn overridden(&self) -> bool {
        self.fan_manual_pct.is_some()
    }

    fn restore_firmware_control(&mut self) -> Result<()> {
        self.set_fan(None, FanTarget::Auto)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct MockPsuHid {
        writes: Arc<Mutex<Vec<Vec<u8>>>>,
    }

    impl HidIo for MockPsuHid {
        fn write(&self, data: &[u8]) -> std::result::Result<usize, hidapi::HidError> {
            self.writes.lock().unwrap().push(data.to_vec());
            Ok(data.len())
        }

        fn read_timeout(
            &self,
            buf: &mut [u8],
            _timeout_ms: i32,
        ) -> std::result::Result<usize, hidapi::HidError> {
            let writes = self.writes.lock().unwrap();
            let reg = writes.last().and_then(|w| w.get(2).copied()).unwrap_or(0);
            let mut rx = [0u8; 64];
            rx[0] = OP_READ;
            rx[1] = reg;
            match reg {
                // LINEAR11: exp=0, mant=230 -> 230.0 V
                PMBUS_READ_VIN => rx[2..4].copy_from_slice(&230u16.to_le_bytes()),
                // LINEAR11: exp=-2 (0x1E << 11), mant=48 -> 12.0 V
                PMBUS_READ_VOUT => rx[2..4].copy_from_slice(&((0x1Eu16 << 11) | 48).to_le_bytes()),
                PMBUS_READ_IOUT => rx[2..4].copy_from_slice(&20u16.to_le_bytes()),
                PMBUS_READ_POUT | PMBUS_TOTAL_POUT => {
                    rx[2..4].copy_from_slice(&240u16.to_le_bytes())
                }
                PMBUS_READ_TEMP_1 => rx[2..4].copy_from_slice(&42u16.to_le_bytes()),
                PMBUS_READ_TEMP_2 => rx[2..4].copy_from_slice(&35u16.to_le_bytes()),
                PMBUS_READ_FAN_RPM => rx[2..4].copy_from_slice(&800u16.to_le_bytes()),
                PMBUS_MFR_12V_OCP_MODE => rx[2] = 2, // Multi-rail
                _ => {}
            }
            let n = rx.len().min(buf.len());
            buf[..n].copy_from_slice(&rx[..n]);
            Ok(n)
        }
    }

    #[test]
    fn psu_decodes_linear11_and_enforces_40pct_floor() {
        assert!((decode_pmbus_linear11((0x1Eu16 << 11) | 48) - 12.0).abs() < 0.01);
        let writes = Arc::new(Mutex::new(Vec::new()));
        let mut dev = CorsairPsuDevice::from_io(
            "corsair_psu_test".into(),
            "Corsair HX1000i".into(),
            "S1".into(),
            Box::new(MockPsuHid {
                writes: writes.clone(),
            }),
        );
        dev.refresh_telemetry();
        assert_eq!(dev.telemetry.vin_v, Some(230.0));
        assert_eq!(dev.telemetry.total_watts, Some(240.0));
        assert_eq!(dev.telemetry.fan_rpm, Some(800));
        assert_eq!(dev.telemetry.ocp_mode, Some(2));

        // 15% must be clamped to PSU_MIN_FAN_PCT (40%).
        dev.set_fan(Some("psu_fan"), FanTarget::Fixed(15)).unwrap();
        assert_eq!(dev.fan_manual_pct, Some(PSU_MIN_FAN_PCT));
        assert!(dev.overridden());

        dev.restore_firmware_control().unwrap();
        assert!(!dev.overridden());
    }
}
