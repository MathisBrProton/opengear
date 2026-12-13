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
//! - Read before write: the protocol exposes no readable setpoint, so a manual speed is only sent
//!   after the targeted channel answered a speed read (`0x31` / `0x41`); every write must be
//!   acknowledged with its own opcode echoed in byte 0, otherwise it is reported as failed.
//!   `probe_initial()` / `refresh_readings()` are the read-only diagnostic path.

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

    /// Send a write command and require the device to echo its opcode in byte 0.
    fn command(&self, cmd: u8, payload: &[u8]) -> Result<()> {
        let rx = self.exchange(cmd, payload)?;
        if rx[0] != cmd {
            bail!(
                "Corsair Asetek Pro : commande 0x{cmd:02X} non acquittée (réponse 0x{:02X})",
                rx[0]
            );
        }
        Ok(())
    }

    /// Read a reply and require byte 0 to echo `cmd`.
    fn read(&self, cmd: u8, payload: &[u8]) -> Result<[u8; 64]> {
        let rx = self.exchange(cmd, payload)?;
        if rx[0] != cmd {
            bail!("Corsair Asetek Pro : réponse inattendue à 0x{cmd:02X}");
        }
        Ok(rx)
    }

    fn read_pump_rpm(&mut self) -> Result<u32> {
        let p = self.read(CMD_GET_PUMP_SPEED, &[])?;
        let rpm = u16::from_be_bytes([p[3], p[4]]) as u32;
        self.pump_rpm = Some(rpm);
        Ok(rpm)
    }

    fn read_fan_rpm(&mut self, idx: usize) -> Result<u32> {
        let f = self.read(CMD_GET_FAN_SPEED, &[idx as u8])?;
        let rpm = u16::from_be_bytes([f[4], f[5]]) as u32;
        if let Some(slot) = self.fan_rpms.get_mut(idx) {
            *slot = rpm;
        }
        Ok(rpm)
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
        let _ = self.read_pump_rpm();
        for i in 0..self.fan_count {
            let _ = self.read_fan_rpm(i);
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

impl CorsairAsetekDevice {
    fn set_channel(&mut self, id: &str, clamped: FanTarget) -> Result<()> {
        if id == "pump" {
            match clamped {
                FanTarget::Auto => {
                    self.command(CMD_SET_PUMP_MODE, &[0x01])?; // Balanced
                    self.pump_manual_pct = None;
                }
                FanTarget::Fixed(pct) => {
                    let safe = pct.clamp(ASETEK_MIN_PUMP_PCT, 100);
                    self.read_pump_rpm()
                        .context("Lecture de la pompe avant écriture")?;
                    self.pump_manual_pct = Some(safe);
                    self.command(CMD_SET_PUMP_SPEED, &[safe])?;
                }
            }
        } else if let Some(idx) = id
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
                    self.command(CMD_SET_FAN_CURVE, &curve)?;
                    self.fan_manual_pct[idx] = None;
                }
                FanTarget::Fixed(pct) => {
                    let safe = pct.clamp(ASETEK_MIN_FAN_PCT, 100);
                    self.read_fan_rpm(idx)
                        .context("Lecture du ventilateur avant écriture")?;
                    self.fan_manual_pct[idx] = Some(safe);
                    self.command(CMD_SET_FAN_PWM, &[idx as u8, safe])?;
                }
            }
        }
        Ok(())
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

    /// Every matching channel is attempted even when an earlier one fails (a restore must reach
    /// the fans even if the pump does not acknowledge); the first error is returned at the end.
    /// A channel's manual flag is only cleared once its Auto command was acknowledged.
    fn set_fan(&mut self, fan: Option<&str>, target: FanTarget) -> Result<()> {
        let infos = self.fans();
        let mut matched = false;
        let mut first_err = None;
        for info in &infos {
            if fan.is_some_and(|id| id != info.id) {
                continue;
            }
            matched = true;
            let clamped = clamp_target(info, target);
            if let Err(e) = self.set_channel(&info.id, clamped) {
                tracing::warn!("Canal Asetek {} : {e:#}", info.id);
                first_err.get_or_insert(e);
            }
        }
        if !matched {
            bail!("Canal ventilateur Asetek introuvable : {:?}", fan);
        }
        first_err.map_or(Ok(()), Err)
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
        self.command(CMD_KEEPALIVE, &[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
    use std::sync::{Arc, Mutex};

    type Writes = Arc<Mutex<Vec<Vec<u8>>>>;

    struct MockAsetekHid {
        writes: Writes,
        /// Read commands (`0x31`, `0x41`, `0xA9`) get no answer.
        reads_dead: Arc<AtomicBool>,
        /// This opcode (0 = none) gets no acknowledgement.
        silent_cmd: Arc<AtomicU8>,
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
            let is_read = matches!(
                cmd,
                CMD_GET_PUMP_SPEED | CMD_GET_FAN_SPEED | CMD_GET_LIQUID_TEMP
            );
            let silent = self.silent_cmd.load(Ordering::SeqCst);
            if (is_read && self.reads_dead.load(Ordering::SeqCst)) || (silent != 0 && cmd == silent)
            {
                return Ok(0);
            }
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

    fn mock_asetek() -> (CorsairAsetekDevice, Writes, Arc<AtomicBool>) {
        mock_asetek_with(Arc::new(AtomicU8::new(0)))
    }

    fn mock_asetek_with(
        silent_cmd: Arc<AtomicU8>,
    ) -> (CorsairAsetekDevice, Writes, Arc<AtomicBool>) {
        let writes: Writes = Arc::new(Mutex::new(Vec::new()));
        let reads_dead = Arc::new(AtomicBool::new(false));
        let dev = CorsairAsetekDevice::from_io(
            "corsair_cooling_asetek_test".into(),
            "Corsair H150i PRO".into(),
            "S1".into(),
            3,
            Box::new(MockAsetekHid {
                writes: writes.clone(),
                reads_dead: reads_dead.clone(),
                silent_cmd,
            }),
        );
        (dev, writes, reads_dead)
    }

    /// Opcodes of the frames written since the last call.
    fn opcodes(writes: &Writes) -> Vec<u8> {
        writes.lock().unwrap().drain(..).map(|w| w[1]).collect()
    }

    #[test]
    fn asetek_crc16_and_safety_floors() {
        assert_ne!(crc16_asetek(&[CMD_KEEPALIVE]), 0);
        let (mut dev, writes, _) = mock_asetek();
        dev.probe_initial();
        assert_eq!(dev.firmware.as_deref(), Some("1.0.4.0"));
        assert_eq!(dev.liquid_temp_c, Some(32.4));
        assert_eq!(dev.pump_rpm, Some(2160));
        opcodes(&writes);

        dev.set_fan(Some("pump"), FanTarget::Fixed(10)).unwrap();
        assert_eq!(dev.pump_manual_pct, Some(ASETEK_MIN_PUMP_PCT));
        let pump_frame = writes.lock().unwrap().last().unwrap().clone();
        assert_eq!(
            &pump_frame[1..3],
            &[CMD_SET_PUMP_SPEED, ASETEK_MIN_PUMP_PCT]
        );
        assert_eq!(
            opcodes(&writes),
            [CMD_GET_PUMP_SPEED, CMD_SET_PUMP_SPEED],
            "lecture de la pompe avant l'écriture"
        );

        dev.set_fan(Some("fan_0"), FanTarget::Fixed(5)).unwrap();
        assert_eq!(dev.fan_manual_pct[0], Some(ASETEK_MIN_FAN_PCT));
        assert_eq!(opcodes(&writes), [CMD_GET_FAN_SPEED, CMD_SET_FAN_PWM]);

        dev.restore_firmware_control().unwrap();
        assert!(!dev.overridden());
    }

    #[test]
    fn no_manual_write_without_a_successful_read_but_restore_still_works() {
        let (mut dev, writes, reads_dead) = mock_asetek();
        reads_dead.store(true, Ordering::SeqCst);
        assert!(dev.set_fan(Some("pump"), FanTarget::Fixed(80)).is_err());
        assert!(dev.set_fan(Some("fan_1"), FanTarget::Fixed(80)).is_err());
        assert!(!dev.overridden());
        let sent = opcodes(&writes);
        assert!(
            !sent.contains(&CMD_SET_PUMP_SPEED) && !sent.contains(&CMD_SET_FAN_PWM),
            "{sent:02X?}"
        );

        // Giving control back to the firmware never depends on a prior read.
        dev.restore_firmware_control().unwrap();
        let sent = opcodes(&writes);
        assert!(sent.contains(&CMD_SET_PUMP_MODE) && sent.contains(&CMD_SET_FAN_CURVE));
    }

    #[test]
    fn restore_reaches_every_fan_even_when_the_pump_does_not_answer() {
        let silent = Arc::new(AtomicU8::new(0));
        let (mut dev, writes, _) = mock_asetek_with(silent.clone());
        dev.set_fan(None, FanTarget::Fixed(70)).unwrap();
        assert!(dev.overridden());
        opcodes(&writes);

        silent.store(CMD_SET_PUMP_MODE, Ordering::SeqCst);
        assert!(
            dev.restore_firmware_control().is_err(),
            "l'erreur pompe est remontée"
        );
        let sent = opcodes(&writes);
        assert_eq!(
            sent.iter().filter(|&&c| c == CMD_SET_FAN_CURVE).count(),
            3,
            "courbe envoyée aux 3 ventilateurs : {sent:02X?}"
        );
        assert!(dev.fan_manual_pct.iter().all(Option::is_none));
        assert!(dev.pump_manual_pct.is_some(), "pompe toujours signalée");
        assert!(dev.overridden(), "le chien de garde réessaiera");

        silent.store(0, Ordering::SeqCst);
        dev.restore_firmware_control().unwrap();
        assert!(!dev.overridden());
    }

    /// Real-hardware check: pre-read, manual fan write acknowledged, firmware restored.
    #[test]
    #[ignore = "nécessite un AIO Corsair Asetek Pro réel"]
    fn hardware_asetek_round_trip() {
        let mut devs = CorsairAsetekDevice::discover_all();
        let dev = devs.first_mut().expect("aucun AIO Asetek détecté");
        dev.set_fan(Some("fan_0"), FanTarget::Fixed(60)).unwrap();
        dev.restore_firmware_control().unwrap();
        assert!(!dev.overridden());
    }
}
