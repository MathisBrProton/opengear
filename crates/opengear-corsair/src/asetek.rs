//! Corsair Asetek Pro (`0x0C12..0x0C16`) USB HID AIO liquid coolers.
//!
//! Protocol verified from `Corsair.Module.AsetekCooler.dll`:
//! - CRC-16 polynomial `0x8408` (reversed CCITT)
//! - Opcodes: `0x30` SetPumpSpeed, `0x31` GetPumpSpeed, `0x32` SetPumpMode, `0x40` SetFanCurve,
//!   `0x41` GetFanSpeed, `0x42` SetFanSpeedPWM, `0x80` KeepAlive, `0xA9` GetLiquidTemp, `0xAA` GetFw.
//!
//! Safety guarantees (`AGENTS.md` §3):
//! - Pump floor >= `45%` (`ASETEK_MIN_PUMP_PCT`).
//! - Fan floor >= `30%` (`ASETEK_MIN_FAN_PCT`).
//! - `keep_alive_interval = Some(10s)` sends `0x80`.
//! - `restore_firmware_control()` restores balanced pump mode + hardware curve, also called on `Drop`.

use crate::model::COOLING_DRIVER_NAME;
use crate::proto::CORSAIR_VID;
use crate::transport::HidIo;
use anyhow::{Context, Result, bail};
use hidapi::HidApi;
use opengear_core::driver::{Connection, Device, DeviceInfo, DeviceKind, DeviceSpec};
use opengear_core::fans::{Cooling, FanInfo, FanTarget, clamp_target};
use std::ffi::CString;
use std::time::Duration;

pub const ASETEK_MIN_PUMP_PCT: u8 = 45;
pub const ASETEK_MIN_FAN_PCT: u8 = 30;

const CMD_SET_PUMP_SPEED: u8 = 0x30;
const CMD_GET_PUMP_SPEED: u8 = 0x31;
const CMD_SET_PUMP_MODE: u8 = 0x32;
const CMD_SET_FAN_CURVE: u8 = 0x40;
const CMD_GET_FAN_SPEED: u8 = 0x41;
const CMD_SET_FAN_PWM: u8 = 0x42;
const CMD_KEEPALIVE: u8 = 0x80;
const CMD_GET_LIQUID_TEMP: u8 = 0xA9;
const CMD_GET_FW_VER: u8 = 0xAA;

pub struct AsetekModel {
    pub pid: u16,
    pub name: &'static str,
    pub fan_count: usize,
}

const ASETEK_MODELS: &[AsetekModel] = &[
    AsetekModel {
        pid: 0x0C12,
        name: "Corsair H150i PRO",
        fan_count: 3,
    },
    AsetekModel {
        pid: 0x0C13,
        name: "Corsair H115i PRO",
        fan_count: 2,
    },
    AsetekModel {
        pid: 0x0C14,
        name: "Corsair H110i PRO",
        fan_count: 2,
    },
    AsetekModel {
        pid: 0x0C15,
        name: "Corsair H100i PRO",
        fan_count: 2,
    },
    AsetekModel {
        pid: 0x0C16,
        name: "Corsair H80i PRO",
        fan_count: 2,
    },
];

pub fn asetek_model(pid: u16) -> Option<&'static AsetekModel> {
    ASETEK_MODELS.iter().find(|m| m.pid == pid)
}

/// CRC-16 with reversed polynomial `0x8408` (Asetek Pro framing).
pub fn crc16_asetek(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &b in data {
        crc ^= u16::from(b);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0x8408;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

/// Build a 65-byte Asetek HID packet (`[0x00, cmd, payload..., crc_lo, crc_hi]`).
pub fn build_asetek_packet(cmd: u8, payload: &[u8]) -> [u8; 65] {
    let mut pkt = [0u8; 65];
    pkt[0] = 0x00;
    pkt[1] = cmd;
    let copy = payload.len().min(60);
    pkt[2..2 + copy].copy_from_slice(&payload[..copy]);
    let crc = crc16_asetek(&pkt[1..2 + copy]).to_le_bytes();
    pkt[2 + copy] = crc[0];
    pkt[3 + copy] = crc[1];
    pkt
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

pub struct CorsairAsetekDevice {
    id: String,
    model: String,
    serial: String,
    firmware: Option<String>,
    io: Box<dyn HidIo>,
    fan_count: usize,
    liquid_temp_c: Option<f32>,
    pump_rpm: Option<u32>,
    fan_rpms: Vec<u32>,
    pump_manual_pct: Option<u8>,
    fan_manual_pct: Vec<Option<u8>>,
}

impl CorsairAsetekDevice {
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
            let Some(spec) = asetek_model(pid) else {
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
                .unwrap_or(spec.name)
                .to_string();
            let mut d = Self::from_io(
                format!("{COOLING_DRIVER_NAME}_asetek_{pid:04X}_{serial}"),
                model,
                serial,
                spec.fan_count,
                Box::new(HidApiRaw(dev)),
            );
            d.probe_initial();
            out.push(d);
        }
        out
    }

    pub(crate) fn from_io(
        id: String,
        model: String,
        serial: String,
        fan_count: usize,
        io: Box<dyn HidIo>,
    ) -> Self {
        Self {
            id,
            model,
            serial,
            firmware: None,
            io,
            fan_count,
            liquid_temp_c: None,
            pump_rpm: None,
            fan_rpms: vec![0; fan_count],
            pump_manual_pct: None,
            fan_manual_pct: vec![None; fan_count],
        }
    }

    fn exchange(&self, cmd: u8, payload: &[u8]) -> Result<[u8; 64]> {
        let tx = build_asetek_packet(cmd, payload);
        self.io
            .write(&tx)
            .context("Écriture HID Corsair Asetek Pro")?;
        let mut rx = [0u8; 65];
        let n = self
            .io
            .read_timeout(&mut rx, 250)
            .context("Lecture HID Corsair Asetek Pro")?;
        if n == 0 {
            bail!("Délai dépassé sur Corsair Asetek Pro");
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

    pub(crate) fn probe_initial(&mut self) {
        if let Ok(fw) = self.exchange(CMD_GET_FW_VER, &[])
            && fw[0] == CMD_GET_FW_VER
        {
            self.firmware = Some(format!("{}.{}.{}.{}", fw[3], fw[4], fw[5], fw[6]));
        }
        self.refresh_readings();
    }

    fn refresh_readings(&mut self) {
        if let Ok(t) = self.exchange(CMD_GET_LIQUID_TEMP, &[])
            && t[0] == CMD_GET_LIQUID_TEMP
        {
            let c = f32::from(t[3]) + f32::from(t[4]) / 10.0;
            if (-10.0..=110.0).contains(&c) {
                self.liquid_temp_c = Some((c * 10.0).round() / 10.0);
            }
        }
        if let Ok(p) = self.exchange(CMD_GET_PUMP_SPEED, &[])
            && p[0] == CMD_GET_PUMP_SPEED
        {
            self.pump_rpm = Some(u16::from_be_bytes([p[3], p[4]]) as u32);
        }
        for i in 0..self.fan_count {
            if let Ok(f) = self.exchange(CMD_GET_FAN_SPEED, &[i as u8])
                && f[0] == CMD_GET_FAN_SPEED
            {
                self.fan_rpms[i] = u16::from_be_bytes([f[4], f[5]]) as u32;
            }
        }
    }
}

impl Drop for CorsairAsetekDevice {
    fn drop(&mut self) {
        if self.overridden() {
            let _ = self.restore_firmware_control();
        }
    }
}

impl Device for CorsairAsetekDevice {
    fn info(&self) -> DeviceInfo {
        DeviceInfo {
            id: self.id.clone(),
            vendor: "Corsair".into(),
            model: self.model.clone(),
            kind: DeviceKind::Cooler,
            connection: Connection::Usb,
            firmware: self.firmware.clone(),
        }
    }

    fn specs(&self) -> Vec<DeviceSpec> {
        let mut out = Vec::new();
        if let Some(t) = self.liquid_temp_c {
            out.push(DeviceSpec::simple(
                "Température liquide",
                format!("{t:.1} °C"),
            ));
        }
        if let Some(rpm) = self.pump_rpm {
            out.push(DeviceSpec::simple("Pompe", format!("{rpm} RPM")));
        }
        out.push(DeviceSpec::expert(
            "Numéro de série",
            self.serial.clone(),
            true,
        ));
        out
    }

    fn cooling(&mut self) -> Option<&mut dyn Cooling> {
        Some(self as &mut dyn Cooling)
    }
}

impl Cooling for CorsairAsetekDevice {
    fn fans(&self) -> Vec<FanInfo> {
        let mut out = vec![FanInfo {
            id: "pump".into(),
            name: "Pompe AIO".into(),
            rpm: self.pump_rpm,
            max_rpm: None,
            min_pct: ASETEK_MIN_PUMP_PCT,
            manual_pct: self.pump_manual_pct,
        }];
        for i in 0..self.fan_count {
            out.push(FanInfo {
                id: format!("fan_{i}"),
                name: format!("Ventilateur radiateur #{}", i + 1),
                rpm: self.fan_rpms.get(i).copied(),
                max_rpm: None,
                min_pct: ASETEK_MIN_FAN_PCT,
                manual_pct: self.fan_manual_pct[i],
            });
        }
        out
    }

    fn refresh(&mut self) {
        self.refresh_readings();
    }

    fn set_fan(&mut self, fan: Option<&str>, target: FanTarget) -> Result<()> {
        let infos = self.fans();
        let mut matched = false;
        for info in &infos {
            if fan.is_some_and(|id| id != info.id) {
                continue;
            }
            matched = true;
            let clamped = clamp_target(info, target);
            if info.id == "pump" {
                match clamped {
                    FanTarget::Auto => {
                        self.exchange(CMD_SET_PUMP_MODE, &[0x01])?; // Balanced
                        self.pump_manual_pct = None;
                    }
                    FanTarget::Fixed(pct) => {
                        let safe = pct.clamp(ASETEK_MIN_PUMP_PCT, 100);
                        self.exchange(CMD_SET_PUMP_SPEED, &[safe])?;
                        self.pump_manual_pct = Some(safe);
                    }
                }
            } else if let Some(idx) = info
                .id
                .strip_prefix("fan_")
                .and_then(|s| s.parse::<usize>().ok())
                && idx < self.fan_manual_pct.len()
            {
                match clamped {
                    FanTarget::Auto => {
                        // Safe 7-point hardware curve (20..60 °C -> 35..100%)
                        let curve = [
                            idx as u8, 20, 30, 35, 40, 45, 50, 60, 35, 45, 55, 65, 80, 90, 100,
                        ];
                        self.exchange(CMD_SET_FAN_CURVE, &curve)?;
                        self.fan_manual_pct[idx] = None;
                    }
                    FanTarget::Fixed(pct) => {
                        let safe = pct.clamp(ASETEK_MIN_FAN_PCT, 100);
                        self.exchange(CMD_SET_FAN_PWM, &[idx as u8, safe])?;
                        self.fan_manual_pct[idx] = Some(safe);
                    }
                }
            }
        }
        if !matched {
            bail!("Canal ventilateur Asetek introuvable : {:?}", fan);
        }
        Ok(())
    }

    fn overridden(&self) -> bool {
        self.pump_manual_pct.is_some() || self.fan_manual_pct.iter().any(|p| p.is_some())
    }

    fn restore_firmware_control(&mut self) -> Result<()> {
        self.set_fan(None, FanTarget::Auto)
    }

    fn keep_alive_interval(&self) -> Option<Duration> {
        Some(Duration::from_secs(10))
    }

    fn keep_alive(&mut self) -> Result<()> {
        self.exchange(CMD_KEEPALIVE, &[])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct MockAsetekHid {
        writes: Arc<Mutex<Vec<Vec<u8>>>>,
    }

    impl HidIo for MockAsetekHid {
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
            let cmd = writes.last().and_then(|w| w.get(1).copied()).unwrap_or(0);
            let mut rx = [0u8; 64];
            rx[0] = cmd;
            match cmd {
                CMD_GET_FW_VER => rx[3..7].copy_from_slice(&[1, 0, 4, 0]),
                CMD_GET_LIQUID_TEMP => {
                    rx[3] = 32;
                    rx[4] = 4; // 32.4 C
                }
                CMD_GET_PUMP_SPEED => rx[3..5].copy_from_slice(&2160u16.to_be_bytes()),
                CMD_GET_FAN_SPEED => rx[4..6].copy_from_slice(&1100u16.to_be_bytes()),
                _ => {}
            }
            let n = rx.len().min(buf.len());
            buf[..n].copy_from_slice(&rx[..n]);
            Ok(n)
        }
    }

    #[test]
    fn asetek_crc16_and_safety_floors() {
        assert_ne!(crc16_asetek(&[CMD_KEEPALIVE]), 0);
        let writes = Arc::new(Mutex::new(Vec::new()));
        let mut dev = CorsairAsetekDevice::from_io(
            "corsair_asetek_test".into(),
            "Corsair H150i PRO".into(),
            "S1".into(),
            3,
            Box::new(MockAsetekHid {
                writes: writes.clone(),
            }),
        );
        dev.probe_initial();
        assert_eq!(dev.firmware.as_deref(), Some("1.0.4.0"));
        assert_eq!(dev.liquid_temp_c, Some(32.4));
        assert_eq!(dev.pump_rpm, Some(2160));

        dev.set_fan(Some("pump"), FanTarget::Fixed(10)).unwrap();
        assert_eq!(dev.pump_manual_pct, Some(ASETEK_MIN_PUMP_PCT));
        dev.set_fan(Some("fan_0"), FanTarget::Fixed(5)).unwrap();
        assert_eq!(dev.fan_manual_pct[0], Some(ASETEK_MIN_FAN_PCT));

        dev.restore_firmware_control().unwrap();
        assert!(!dev.overridden());
    }
}
