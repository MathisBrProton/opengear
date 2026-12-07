//! Corsair Platinum (`0x0C17..0x0C19`), Pro XT (`0x0C20..0x0C30`), and Elite (`0x0C34..0x0C41`)
//! USB HID AIO liquid coolers (CoolIT/Platinum HID protocol).
//!
//! Safety guarantees (`AGENTS.md` §3):
//! - Pump channel is clamped to `>= 45%` (`PLATINUM_MIN_PUMP_PCT`).
//! - Fan channels are clamped to `>= 30%` (`PLATINUM_MIN_FAN_PCT`).
//! - Restoring control writes the balanced pump mode and runs every fan at full duty: the
//!   firmware-curve encoding of this protocol is undocumented (`docs/protocols/corsair_cooling.md`),
//!   and a curve-mode byte without curve points could stop the fans. Fail-safe until validated
//!   on hardware.
//! - `Drop` automatically restores firmware control when overridden.

use crate::model::COOLING_DRIVER_NAME;
use crate::proto::CORSAIR_VID;
use crate::transport::HidIo;
use anyhow::{Context, Result, bail};
use hidapi::HidApi;
use opengear_core::Rgb;
use opengear_core::driver::{Connection, Device, DeviceInfo, DeviceKind, DeviceSpec};
use opengear_core::fans::{Cooling, FanInfo, FanTarget, clamp_target};
use opengear_core::lighting::{Lighting, Zone};
use std::ffi::CString;

pub const PLATINUM_MIN_PUMP_PCT: u8 = 45;
pub const PLATINUM_MIN_FAN_PCT: u8 = 30;

const REPORT_LEN: usize = 65; // [0x00, 0x3F, seq_flags, ... , crc8]
const HEADER_MAGIC: u8 = 0x3F;

// Verified opcodes from Corsair.Module.PlatinumDevices.dll
const CMD_GET_STATUS: u8 = 0x00;
const CMD_SET_PUMP_FAN: u8 = 0x80;
const CMD_SET_LED_MODE: u8 = 0x81;

pub struct PlatinumModel {
    pub pid: u16,
    pub name: &'static str,
    pub fan_count: usize,
    pub led_count: usize,
}

const PLATINUM_MODELS: &[PlatinumModel] = &[
    PlatinumModel {
        pid: 0x0C17,
        name: "Corsair H115i RGB Platinum",
        fan_count: 2,
        led_count: 16,
    },
    PlatinumModel {
        pid: 0x0C18,
        name: "Corsair H100i RGB Platinum",
        fan_count: 2,
        led_count: 16,
    },
    PlatinumModel {
        pid: 0x0C19,
        name: "Corsair H100i RGB Platinum SE",
        fan_count: 2,
        led_count: 16,
    },
    PlatinumModel {
        pid: 0x0C20,
        name: "Corsair H100i RGB PRO XT",
        fan_count: 2,
        led_count: 16,
    },
    PlatinumModel {
        pid: 0x0C21,
        name: "Corsair H115i RGB PRO XT",
        fan_count: 2,
        led_count: 16,
    },
    PlatinumModel {
        pid: 0x0C22,
        name: "Corsair H150i RGB PRO XT",
        fan_count: 3,
        led_count: 16,
    },
    PlatinumModel {
        pid: 0x0C29,
        name: "Corsair H60i RGB PRO XT",
        fan_count: 1,
        led_count: 16,
    },
    PlatinumModel {
        pid: 0x0C34,
        name: "Corsair H100i RGB ELITE",
        fan_count: 2,
        led_count: 16,
    },
    PlatinumModel {
        pid: 0x0C35,
        name: "Corsair H115i RGB ELITE",
        fan_count: 2,
        led_count: 16,
    },
    PlatinumModel {
        pid: 0x0C36,
        name: "Corsair H150i RGB ELITE",
        fan_count: 3,
        led_count: 16,
    },
    PlatinumModel {
        pid: 0x0C40,
        name: "Corsair H100i RGB ELITE White",
        fan_count: 2,
        led_count: 16,
    },
    PlatinumModel {
        pid: 0x0C41,
        name: "Corsair H150i RGB ELITE White",
        fan_count: 3,
        led_count: 16,
    },
];

pub fn platinum_model(pid: u16) -> Option<&'static PlatinumModel> {
    PLATINUM_MODELS.iter().find(|m| m.pid == pid)
}

/// CRC-8 with polynomial `0x07` over bytes `1..63` (Platinum/CoolIT framing).
pub fn crc8_platinum(data: &[u8]) -> u8 {
    let mut crc: u8 = 0x00;
    for &b in data {
        crc ^= b;
        for _ in 0..8 {
            if crc & 0x80 != 0 {
                crc = (crc << 1) ^ 0x07;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

/// Build a 65-byte Platinum HID command packet with sequence counter and trailing CRC-8.
pub fn build_platinum_packet(seq: u8, cmd: u8, payload: &[u8]) -> [u8; REPORT_LEN] {
    let mut pkt = [0u8; REPORT_LEN];
    pkt[0] = 0x00; // HID report ID
    pkt[1] = HEADER_MAGIC;
    pkt[2] = (seq << 3) | (cmd & 0x07);
    pkt[3] = cmd;
    let copy = payload.len().min(REPORT_LEN - 5);
    pkt[4..4 + copy].copy_from_slice(&payload[..copy]);
    pkt[REPORT_LEN - 1] = crc8_platinum(&pkt[2..REPORT_LEN - 1]);
    pkt
}

/// Parse liquid temperature (1/256 °C fixed-point at bytes `[7..9]`), fan RPMs, and pump RPM.
pub fn parse_platinum_status(rx: &[u8], fan_count: usize) -> (Option<f32>, Vec<u32>, Option<u32>) {
    if rx.len() < 32 {
        return (None, vec![0; fan_count], None);
    }
    let temp = {
        let frac = rx[7] as f32 / 256.0;
        let whole = rx[8] as i8 as f32;
        let c = whole + frac;
        (-10.0..=110.0)
            .contains(&c)
            .then_some((c * 10.0).round() / 10.0)
    };
    let mut fan_rpms = Vec::with_capacity(fan_count);
    for i in 0..fan_count {
        let off = 15 + i * 7;
        let rpm = if off + 1 < rx.len() {
            u16::from_le_bytes([rx[off], rx[off + 1]]) as u32
        } else {
            0
        };
        fan_rpms.push(rpm);
    }
    let pump_rpm = (rx.len() >= 31).then(|| u16::from_le_bytes([rx[29], rx[30]]) as u32);
    (temp, fan_rpms, pump_rpm)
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

pub struct CorsairPlatinumDevice {
    id: String,
    model: String,
    serial: String,
    firmware: Option<String>,
    io: Box<dyn HidIo>,
    seq: u8,
    fan_count: usize,
    led_count: usize,
    liquid_temp_c: Option<f32>,
    fan_rpms: Vec<u32>,
    pump_rpm: Option<u32>,
    fan_manual_pct: Vec<Option<u8>>,
    pump_manual_pct: Option<u8>,
}

impl CorsairPlatinumDevice {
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
            let Some(spec) = platinum_model(pid) else {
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
                format!("{COOLING_DRIVER_NAME}_platinum_{pid:04X}_{serial}"),
                model,
                serial,
                spec.fan_count,
                spec.led_count,
                Box::new(HidApiRaw(dev)),
            );
            d.refresh_readings();
            out.push(d);
        }
        out
    }

    pub(crate) fn from_io(
        id: String,
        model: String,
        serial: String,
        fan_count: usize,
        led_count: usize,
        io: Box<dyn HidIo>,
    ) -> Self {
        Self {
            id,
            model,
            serial,
            firmware: None,
            io,
            seq: 1,
            fan_count,
            led_count,
            liquid_temp_c: None,
            fan_rpms: vec![0; fan_count],
            pump_rpm: None,
            fan_manual_pct: vec![None; fan_count],
            pump_manual_pct: None,
        }
    }

    fn next_seq(&mut self) -> u8 {
        let s = self.seq;
        self.seq = self.seq.wrapping_add(1) & 0x1F;
        if self.seq == 0 {
            self.seq = 1;
        }
        s
    }

    fn exchange(&mut self, cmd: u8, payload: &[u8]) -> Result<[u8; 64]> {
        let seq = self.next_seq();
        let tx = build_platinum_packet(seq, cmd, payload);
        self.io
            .write(&tx)
            .context("Écriture HID Corsair Platinum AIO")?;
        let mut rx = [0u8; 65];
        let n = self
            .io
            .read_timeout(&mut rx, 250)
            .context("Lecture HID Corsair Platinum AIO")?;
        if n == 0 {
            bail!("Délai dépassé sur Corsair Platinum AIO");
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

    pub(crate) fn refresh_readings(&mut self) {
        if let Ok(rx) = self.exchange(CMD_GET_STATUS, &[]) {
            if rx[2] > 0 || rx[3] > 0 {
                self.firmware = Some(format!("{}.{}.{}", rx[2] >> 4, rx[2] & 0x0F, rx[3]));
            }
            let (temp, fans, pump) = parse_platinum_status(&rx, self.fan_count);
            self.liquid_temp_c = temp;
            self.fan_rpms = fans;
            self.pump_rpm = pump;
        }
    }

    fn write_cooling_state(&mut self) -> Result<()> {
        let payload = self.cooling_payload();
        self.exchange(CMD_SET_PUMP_FAN, &payload)?;
        Ok(())
    }

    /// `[pump_mode, pump_pwm, fan0_mode, fan0_pwm, fan1_mode, fan1_pwm, ...]`.
    /// Fans never get the curve mode (`0x00`): it would need curve points this driver does not
    /// know how to encode, so a fan outside manual control runs at fixed full duty instead.
    fn cooling_payload(&self) -> Vec<u8> {
        let mut payload = Vec::with_capacity(2 + self.fan_count * 2);
        match self.pump_manual_pct {
            Some(pct) => {
                payload.push(0x02);
                payload.push(((pct.clamp(PLATINUM_MIN_PUMP_PCT, 100) as u16 * 255) / 100) as u8);
            }
            None => {
                payload.push(0x01); // Balanced hardware pump mode
                payload.push(0x00);
            }
        }
        for &m in &self.fan_manual_pct {
            match m {
                Some(pct) => {
                    payload.push(0x02);
                    payload.push(((pct.clamp(PLATINUM_MIN_FAN_PCT, 100) as u16 * 255) / 100) as u8);
                }
                None => {
                    payload.push(0x02); // Fixed PWM
                    payload.push(0xFF); // 100 % (fail-safe, see module docs)
                }
            }
        }
        payload
    }
}

impl Drop for CorsairPlatinumDevice {
    fn drop(&mut self) {
        if self.overridden() {
            let _ = self.restore_firmware_control();
        }
    }
}

impl Device for CorsairPlatinumDevice {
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

    fn lighting(&mut self) -> Option<&mut dyn Lighting> {
        Some(self as &mut dyn Lighting)
    }
}

impl Cooling for CorsairPlatinumDevice {
    fn fans(&self) -> Vec<FanInfo> {
        let mut out = vec![FanInfo {
            id: "pump".into(),
            name: "Pompe AIO".into(),
            rpm: self.pump_rpm,
            max_rpm: None,
            min_pct: PLATINUM_MIN_PUMP_PCT,
            manual_pct: self.pump_manual_pct,
        }];
        for i in 0..self.fan_count {
            out.push(FanInfo {
                id: format!("fan_{i}"),
                name: format!("Ventilateur radiateur #{}", i + 1),
                rpm: self.fan_rpms.get(i).copied(),
                max_rpm: None,
                min_pct: PLATINUM_MIN_FAN_PCT,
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
                self.pump_manual_pct = match clamped {
                    FanTarget::Auto => None,
                    FanTarget::Fixed(p) => Some(p),
                };
            } else if let Some(idx) = info
                .id
                .strip_prefix("fan_")
                .and_then(|s| s.parse::<usize>().ok())
                && idx < self.fan_manual_pct.len()
            {
                self.fan_manual_pct[idx] = match clamped {
                    FanTarget::Auto => None,
                    FanTarget::Fixed(p) => Some(p),
                };
            }
        }
        if !matched {
            bail!("Canal ventilateur Platinum introuvable : {:?}", fan);
        }
        self.write_cooling_state()
    }

    fn overridden(&self) -> bool {
        self.pump_manual_pct.is_some() || self.fan_manual_pct.iter().any(|p| p.is_some())
    }

    fn restore_firmware_control(&mut self) -> Result<()> {
        self.pump_manual_pct = None;
        self.fan_manual_pct.fill(None);
        self.write_cooling_state()
    }
}

impl Lighting for CorsairPlatinumDevice {
    fn zones(&self) -> Vec<Zone> {
        vec![Zone::linear(
            "aio_rgb",
            "Tête de pompe & anneau",
            self.led_count,
            0.5,
        )]
    }

    fn set_frame(&mut self, colors: &[Rgb]) -> Result<()> {
        let count = colors.len().min(self.led_count).min(16);
        let mut payload = Vec::with_capacity(2 + count * 3);
        payload.push(0x01); // Direct software RGB mode
        payload.push(count as u8);
        for c in &colors[..count] {
            payload.push(c.r);
            payload.push(c.g);
            payload.push(c.b);
        }
        self.exchange(CMD_SET_LED_MODE, &payload)?;
        Ok(())
    }

    fn release(&mut self) -> Result<()> {
        let _ = self.exchange(CMD_SET_LED_MODE, &[0x00, 0x00]);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct MockPlatinumHid {
        writes: Arc<Mutex<Vec<Vec<u8>>>>,
    }

    impl HidIo for MockPlatinumHid {
        fn write(&self, data: &[u8]) -> std::result::Result<usize, hidapi::HidError> {
            self.writes.lock().unwrap().push(data.to_vec());
            Ok(data.len())
        }

        fn read_timeout(
            &self,
            buf: &mut [u8],
            _timeout_ms: i32,
        ) -> std::result::Result<usize, hidapi::HidError> {
            let mut rx = [0u8; 64];
            rx[2] = 0x10;
            rx[3] = 0x09;
            rx[7] = 128; // 0.5 C
            rx[8] = 33; // 33.5 C
            rx[15..17].copy_from_slice(&1250u16.to_le_bytes());
            rx[22..24].copy_from_slice(&1260u16.to_le_bytes());
            rx[29..31].copy_from_slice(&2450u16.to_le_bytes());
            let n = rx.len().min(buf.len());
            buf[..n].copy_from_slice(&rx[..n]);
            Ok(n)
        }
    }

    #[test]
    fn platinum_enforces_pump_and_fan_floors_and_parses_telemetry() {
        let writes = Arc::new(Mutex::new(Vec::new()));
        let mut dev = CorsairPlatinumDevice::from_io(
            "corsair_platinum_test".into(),
            "Corsair H100i RGB Platinum".into(),
            "S1".into(),
            2,
            16,
            Box::new(MockPlatinumHid {
                writes: writes.clone(),
            }),
        );
        dev.refresh_readings();
        assert_eq!(dev.liquid_temp_c, Some(33.5));
        assert_eq!(dev.pump_rpm, Some(2450));
        assert_eq!(dev.fan_rpms, [1250, 1260]);

        dev.set_fan(Some("pump"), FanTarget::Fixed(10)).unwrap();
        assert_eq!(dev.pump_manual_pct, Some(PLATINUM_MIN_PUMP_PCT));
        dev.set_fan(Some("fan_0"), FanTarget::Fixed(5)).unwrap();
        assert_eq!(dev.fan_manual_pct[0], Some(PLATINUM_MIN_FAN_PCT));
        assert!(dev.overridden());

        // Fan 1 is not under manual control while fan 0 is: it must run at full duty, never
        // in the curve mode without curve points.
        assert_eq!(&dev.cooling_payload()[4..6], &[0x02, 0xFF]);

        dev.restore_firmware_control().unwrap();
        assert!(!dev.overridden());
        assert_eq!(dev.pump_manual_pct, None);
        let restored = dev.cooling_payload();
        assert_eq!(&restored[..2], &[0x01, 0x00], "pompe en mode équilibré");
        assert!(
            restored[2..].chunks(2).all(|f| f == [0x02, 0xFF]),
            "ventilateurs à 100 % : {restored:02X?}"
        );
    }
}
