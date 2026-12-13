//! Corsair HXi & RMi series USB HID Power Supply Units (`0x1C03..0x1C27`).
//!
//! Speaks HID-tunneled PMBus (`Corsair.Module.HidDevices.dll`):
//! - Read-only telemetry: AC input voltage (`0x88`), 12V/5V/3.3V rails via `PAGE (0x00)` +
//!   `READ_VOUT (0x8B)` / `READ_IOUT (0x8C)` / `READ_POUT (0x96)`, VRM & case temperatures
//!   (`0x8D`/`0x8E`), fan RPM (`0x90`), total power (`0xEE`).
//! - Fan control (`FAN_MODE = 0xF0`, `FAN_COMMAND_1 = 0x3B`): clamped to `>= 40%`
//!   (`PSU_MIN_FAN_PCT`, matching iCUE's `MinPercentValue = 0x28`), auto Zero-RPM firmware
//!   control restored on `restore_firmware_control()` AND `Drop`.
//! - 12V OCP single-rail / multi-rail toggle (`MFR_12V_OCP_MODE = 0xD8`) exposed via `settings()`:
//!   read before write, read back after write, previous value written back on mismatch.
//! - `PAGE` selections are read back. After the per-rail readings the PSU is returned to `PAGE 0`
//!   (one retry); a failure is returned as an error and blocks every fan/OCP write.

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

/// `MFR_12V_OCP_MODE` values accepted by the PSU.
fn valid_ocp_mode(v: u8) -> bool {
    v == 1 || v == 2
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
            if let Err(e) = d.refresh_telemetry() {
                tracing::warn!("Alimentation Corsair {pid:04X} : {e:#}");
            }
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
        self.select_page(page).ok()?;
        let volts = self.read_linear11(PMBUS_READ_VOUT)?;
        let amps = self.read_linear11(PMBUS_READ_IOUT).unwrap_or(0.0);
        let watts = self.read_linear11(PMBUS_READ_POUT).unwrap_or(volts * amps);
        Some(PsuRailReading { volts, amps, watts })
    }

    /// Write `PAGE` then read it back: a PSU left on a rail page would apply the next
    /// (paged) command to that rail.
    fn select_page(&self, page: u8) -> Result<()> {
        self.pmbus_exchange(OP_WRITE, PMBUS_PAGE, &[page])?;
        let rx = self.pmbus_exchange(OP_READ, PMBUS_PAGE, &[])?;
        if rx[2] != page {
            bail!(
                "PAGE {page} non confirmée par l'alimentation (lue : {})",
                rx[2]
            );
        }
        Ok(())
    }

    /// Return to `PAGE 0` (12 V / global registers), retrying once. Never silent: the error is
    /// returned so no write is sent while the PSU may still be on a rail page.
    fn return_to_page0(&self) -> Result<()> {
        if let Err(first) = self.select_page(0) {
            tracing::warn!("Retour PAGE 0 alimentation Corsair : {first:#}, nouvel essai");
            self.select_page(0)
                .context("Alimentation Corsair restée sur une autre PAGE PMBus")?;
        }
        Ok(())
    }

    /// `FAN_COMMAND_1 = pct`, `FAN_MODE = manual`, then `FAN_COMMAND_1` read back (a standard
    /// PMBus read; the PSU answers with the duty it holds). The duty goes first: manual mode
    /// runs at whatever `FAN_COMMAND_1` holds, which may be a stale or power-on value (0 %).
    fn write_manual_duty(&self, pct: u8) -> Result<()> {
        self.pmbus_exchange(OP_WRITE, PMBUS_FAN_COMMAND_1, &[pct])?;
        self.pmbus_exchange(OP_WRITE, PMBUS_FAN_MODE, &[0x01])?;
        let back = self.pmbus_exchange(OP_READ, PMBUS_FAN_COMMAND_1, &[])?[2];
        if back != pct {
            bail!(
                "L'alimentation n'a pas confirmé la consigne ventilateur ({pct} %, relu {back} %)"
            );
        }
        Ok(())
    }

    fn read_ocp_mode(&self) -> Result<u8> {
        let rx = self.pmbus_exchange(OP_READ, PMBUS_MFR_12V_OCP_MODE, &[])?;
        if !valid_ocp_mode(rx[2]) {
            bail!("Mode OCP inattendu lu sur l'alimentation : {}", rx[2]);
        }
        Ok(rx[2])
    }

    /// Read-only telemetry. Rails are read page by page, then the PSU is put back on `PAGE 0`;
    /// failing to do so is reported as an error (after one retry).
    pub(crate) fn refresh_telemetry(&mut self) -> Result<()> {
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
        self.return_to_page0()?;
        if let Ok(mode) = self.read_ocp_mode() {
            self.telemetry.ocp_mode = Some(mode);
        }
        Ok(())
    }

    fn refresh_logged(&mut self) {
        if let Err(e) = self.refresh_telemetry() {
            tracing::warn!("Alimentation Corsair {} : {e:#}", self.model);
        }
    }

    /// Read the current OCP mode, write `mode`, read it back. On mismatch the previous value is
    /// written back and an error is returned.
    fn set_ocp_mode(&mut self, mode: u8) -> Result<()> {
        if !valid_ocp_mode(mode) {
            bail!("Mode OCP invalide (1 ou 2 attendu)");
        }
        self.return_to_page0()?;
        let previous = self
            .read_ocp_mode()
            .context("Lecture du mode OCP avant écriture")?;
        self.telemetry.ocp_mode = Some(previous);
        if previous == mode {
            return Ok(());
        }
        self.pmbus_exchange(OP_WRITE, PMBUS_MFR_12V_OCP_MODE, &[mode])?;
        let readback = self.read_ocp_mode();
        if matches!(readback, Ok(v) if v == mode) {
            self.telemetry.ocp_mode = Some(mode);
            return Ok(());
        }
        let rollback = self
            .pmbus_exchange(OP_WRITE, PMBUS_MFR_12V_OCP_MODE, &[previous])
            .and_then(|_| self.read_ocp_mode());
        match rollback {
            Ok(v) if v == previous => {
                self.telemetry.ocp_mode = Some(previous);
                bail!("Mode OCP non confirmé par l'alimentation (valeur précédente restaurée)")
            }
            _ => {
                self.telemetry.ocp_mode = None;
                bail!(
                    "Mode OCP non confirmé par l'alimentation et restauration de la valeur précédente ({previous}) non vérifiée"
                )
            }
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
        self.refresh_logged();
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
                .filter(|&v| valid_ocp_mode(v))
                .context("Mode OCP invalide (1 ou 2 attendu)")?;
            return self.set_ocp_mode(mode);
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
        self.refresh_logged();
    }

    fn set_fan(&mut self, fan: Option<&str>, target: FanTarget) -> Result<()> {
        if fan.is_some_and(|id| id != "psu_fan") {
            bail!("Canal ventilateur alimentation introuvable : {:?}", fan);
        }
        let info = self.fans().remove(0);
        match clamp_target(&info, target) {
            FanTarget::Auto => {
                // Giving the fan back to the firmware is the safe direction: still send it when
                // PAGE 0 cannot be confirmed, but keep the override flag (watchdog retries).
                let page = self.return_to_page0();
                self.pmbus_exchange(OP_WRITE, PMBUS_FAN_MODE, &[0x00])?;
                page?;
                self.fan_manual_pct = None;
            }
            FanTarget::Fixed(pct) => {
                let safe = pct.clamp(PSU_MIN_FAN_PCT, 100);
                self.return_to_page0()?;
                // Flag the override BEFORE the first write: a half-applied manual mode must
                // still be given back to the firmware by `Drop` and the watchdog.
                self.fan_manual_pct = Some(safe);
                if let Err(e) = self.write_manual_duty(safe) {
                    // Manual mode with an unknown duty: hand the fan back to the firmware now
                    // rather than waiting for `Drop` or the watchdog.
                    match self.pmbus_exchange(OP_WRITE, PMBUS_FAN_MODE, &[0x00]) {
                        Ok(_) => self.fan_manual_pct = None,
                        Err(r) => tracing::warn!(
                            "Retour du ventilateur alimentation au firmware impossible : {r:#}"
                        ),
                    }
                    return Err(e);
                }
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

    /// Simulated PSU registers, shared with the test so it can inject faults.
    #[derive(Default)]
    struct PsuRegs {
        writes: Vec<Vec<u8>>,
        page: u8,
        ocp: u8,
        /// Number of upcoming `PAGE` writes the PSU silently ignores.
        ignore_page_writes: usize,
        /// `MFR_12V_OCP_MODE` writes are ignored (register reads back unchanged).
        ocp_read_only: bool,
        fan_mode: u8,
        fan_command: u8,
        /// `FAN_COMMAND_1` writes get no answer.
        fan_command_silent: bool,
        /// `FAN_COMMAND_1` writes are acknowledged but ignored.
        fan_command_read_only: bool,
    }

    struct MockPsuHid(Arc<Mutex<PsuRegs>>);

    impl HidIo for MockPsuHid {
        fn write(&self, data: &[u8]) -> std::result::Result<usize, hidapi::HidError> {
            let mut r = self.0.lock().unwrap();
            r.writes.push(data.to_vec());
            if data[1] == OP_WRITE {
                match data[2] {
                    PMBUS_PAGE if r.ignore_page_writes > 0 => r.ignore_page_writes -= 1,
                    PMBUS_PAGE => r.page = data[3],
                    PMBUS_MFR_12V_OCP_MODE if !r.ocp_read_only => r.ocp = data[3],
                    PMBUS_FAN_MODE => r.fan_mode = data[3],
                    PMBUS_FAN_COMMAND_1 if !r.fan_command_read_only => r.fan_command = data[3],
                    _ => {}
                }
            }
            Ok(data.len())
        }

        fn read_timeout(
            &self,
            buf: &mut [u8],
            _timeout_ms: i32,
        ) -> std::result::Result<usize, hidapi::HidError> {
            let r = self.0.lock().unwrap();
            let last = r.writes.last().cloned().unwrap_or_default();
            let reg = last.get(2).copied().unwrap_or(0);
            if r.fan_command_silent && last.get(1) == Some(&OP_WRITE) && reg == PMBUS_FAN_COMMAND_1
            {
                return Ok(0);
            }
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
                PMBUS_PAGE => rx[2] = r.page,
                PMBUS_MFR_12V_OCP_MODE => rx[2] = r.ocp,
                PMBUS_FAN_MODE => rx[2] = r.fan_mode,
                PMBUS_FAN_COMMAND_1 => rx[2] = r.fan_command,
                _ => {}
            }
            let n = rx.len().min(buf.len());
            buf[..n].copy_from_slice(&rx[..n]);
            Ok(n)
        }
    }

    fn mock_psu() -> (CorsairPsuDevice, Arc<Mutex<PsuRegs>>) {
        let regs = Arc::new(Mutex::new(PsuRegs {
            ocp: 2, // Multi-rail
            ..Default::default()
        }));
        let dev = CorsairPsuDevice::from_io(
            "corsair_cooling_psu_test".into(),
            "Corsair HX1000i".into(),
            "S1".into(),
            Box::new(MockPsuHid(regs.clone())),
        );
        (dev, regs)
    }

    /// `(op, reg, data0)` of every frame written since the last call.
    fn take_frames(regs: &Arc<Mutex<PsuRegs>>) -> Vec<(u8, u8, u8)> {
        let mut r = regs.lock().unwrap();
        r.writes.drain(..).map(|w| (w[1], w[2], w[3])).collect()
    }

    #[test]
    fn psu_decodes_linear11_and_enforces_40pct_floor() {
        assert!((decode_pmbus_linear11((0x1Eu16 << 11) | 48) - 12.0).abs() < 0.01);
        let (mut dev, regs) = mock_psu();
        dev.refresh_telemetry().unwrap();
        assert_eq!(dev.telemetry.vin_v, Some(230.0));
        assert_eq!(dev.telemetry.total_watts, Some(240.0));
        assert_eq!(dev.telemetry.fan_rpm, Some(800));
        assert_eq!(dev.telemetry.ocp_mode, Some(2));
        assert_eq!(regs.lock().unwrap().page, 0, "PAGE 0 après les rails");

        // 15% must be clamped to PSU_MIN_FAN_PCT (40%).
        dev.set_fan(Some("psu_fan"), FanTarget::Fixed(15)).unwrap();
        assert_eq!(dev.fan_manual_pct, Some(PSU_MIN_FAN_PCT));
        assert!(dev.overridden());
        assert!(
            take_frames(&regs).contains(&(OP_WRITE, PMBUS_FAN_COMMAND_1, PSU_MIN_FAN_PCT)),
            "FAN_COMMAND_1 doit porter le plancher"
        );

        dev.restore_firmware_control().unwrap();
        assert!(!dev.overridden());
    }

    #[test]
    fn page0_failure_is_retried_once_then_reported() {
        let (mut dev, regs) = mock_psu();
        // One ignored PAGE 0 write after the 3.3 V rail: the retry fixes it.
        dev.read_rail(2).unwrap();
        regs.lock().unwrap().ignore_page_writes = 1;
        dev.return_to_page0().unwrap();
        assert_eq!(regs.lock().unwrap().page, 0);

        // Two ignored writes: error, and no fan write is sent while the page is unknown.
        dev.read_rail(2).unwrap();
        regs.lock().unwrap().ignore_page_writes = 2;
        take_frames(&regs);
        assert!(dev.set_fan(Some("psu_fan"), FanTarget::Fixed(60)).is_err());
        assert!(!dev.overridden());
        assert!(
            !take_frames(&regs)
                .iter()
                .any(|&(op, reg, _)| op == OP_WRITE && reg != PMBUS_PAGE),
            "aucune écriture hors PAGE tant que PAGE 0 n'est pas confirmée"
        );

        // Same through the telemetry refresh (3 rail selections + 2 attempts to return to
        // PAGE 0 ignored): the error is returned, never swallowed.
        regs.lock().unwrap().ignore_page_writes = 5;
        assert!(dev.refresh_telemetry().is_err());
    }

    #[test]
    fn ocp_write_is_read_back_and_rolled_back_on_mismatch() {
        let (mut dev, regs) = mock_psu();
        dev.refresh_telemetry().unwrap();

        dev.apply_setting(SETTING_OCP_MODE, &Value::Text("1".into()))
            .unwrap();
        assert_eq!(regs.lock().unwrap().ocp, 1);
        assert_eq!(dev.telemetry.ocp_mode, Some(1));
        let frames = take_frames(&regs);
        let write = frames
            .iter()
            .position(|&f| f == (OP_WRITE, PMBUS_MFR_12V_OCP_MODE, 1))
            .expect("écriture OCP");
        assert!(
            frames[..write]
                .iter()
                .any(|&(op, reg, _)| op == OP_READ && reg == PMBUS_MFR_12V_OCP_MODE),
            "lecture avant écriture"
        );
        assert!(
            frames[write + 1..]
                .iter()
                .any(|&(op, reg, _)| op == OP_READ && reg == PMBUS_MFR_12V_OCP_MODE),
            "relecture après écriture"
        );

        // The PSU ignores the write: error, previous value written back.
        regs.lock().unwrap().ocp_read_only = true;
        let err = dev
            .apply_setting(SETTING_OCP_MODE, &Value::Text("2".into()))
            .unwrap_err();
        assert!(err.to_string().contains("restaurée"), "{err:#}");
        assert!(
            take_frames(&regs).contains(&(OP_WRITE, PMBUS_MFR_12V_OCP_MODE, 1)),
            "valeur précédente réécrite"
        );
        assert_eq!(dev.telemetry.ocp_mode, Some(1));

        // Invalid values never reach the PSU.
        assert!(
            dev.apply_setting(SETTING_OCP_MODE, &Value::Text("3".into()))
                .is_err()
        );
        assert!(take_frames(&regs).is_empty());
    }

    #[test]
    fn manual_fan_duty_is_read_back_and_failures_return_to_firmware_mode() {
        let (mut dev, regs) = mock_psu();
        dev.set_fan(Some("psu_fan"), FanTarget::Fixed(60)).unwrap();
        let frames = take_frames(&regs);
        let write = frames
            .iter()
            .position(|&f| f == (OP_WRITE, PMBUS_FAN_COMMAND_1, 60))
            .expect("écriture FAN_COMMAND_1");
        assert!(
            frames[write + 1..]
                .iter()
                .any(|&(op, reg, _)| op == OP_READ && reg == PMBUS_FAN_COMMAND_1),
            "relecture de la consigne"
        );
        assert_eq!(regs.lock().unwrap().fan_mode, 0x01);
        assert!(dev.overridden());

        // FAN_COMMAND_1 unanswered, then ignored: FAN_MODE goes straight back to firmware.
        for silent in [true, false] {
            {
                let mut r = regs.lock().unwrap();
                r.fan_command_silent = silent;
                r.fan_command_read_only = !silent;
                r.fan_command = 60; // the previous manual duty
            }
            take_frames(&regs);
            assert!(dev.set_fan(Some("psu_fan"), FanTarget::Fixed(80)).is_err());
            assert_eq!(
                take_frames(&regs).last(),
                Some(&(OP_WRITE, PMBUS_FAN_MODE, 0x00)),
                "retour firmware immédiat"
            );
            assert_eq!(regs.lock().unwrap().fan_mode, 0x00);
            assert!(!dev.overridden(), "retour firmware confirmé");
        }
    }

    /// Real-hardware check (read-only): telemetry, return to PAGE 0 confirmed. The OCP write
    /// path is deliberately not exercised automatically.
    #[test]
    #[ignore = "nécessite une alimentation Corsair HXi/RMi réelle"]
    fn hardware_psu_telemetry_returns_to_page0() {
        let mut psus = CorsairPsuDevice::discover_all();
        let psu = psus
            .first_mut()
            .expect("aucune alimentation Corsair détectée");
        psu.refresh_telemetry().unwrap();
        assert!(psu.telemetry.vin_v.is_some());
    }
}
