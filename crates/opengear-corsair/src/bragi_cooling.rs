//! Bragi v2 modern cooling & iCUE LINK hub support (`Commander CORE`, `Commander CORE XT`,
//! `Commander DUO`, `iCUE LINK System Hub`).
//!
//! Uses Bragi v2 file handles (`0x16` connection types, `0x17` actual RPMs, `0x18` target PWM,
//! `0x21` temperature sensors, `0x30` target rotation mode) and `CMD_KEEPALIVE (0x12)` every 25 s.
//!
//! Safety guarantees:
//! - Pump channels are clamped to `>= 45%` (`MIN_PUMP_PWM_PCT`).
//! - Fan channels are clamped to `>= 30%` (`MIN_FAN_PWM_PCT`).
//! - iCUE LINK hubs enforce current-limiting brightness scaling when LED count exceeds 238.
//! - `restore_firmware_control()` restores hardware curve mode and is called automatically on drop.
//! - Read-only `probe()` never writes to any file or property.

use crate::proto::*;
use crate::transport::BragiTransport;
use anyhow::{Context, Result, bail};
use opengear_core::Rgb;
use opengear_core::fans::{FanInfo, FanTarget, clamp_target};
use std::time::Duration;
use tracing::{debug, warn};

/// Safety floor for AIO/LINK pump channels (matches AGENTS.md §3).
pub const MIN_PUMP_PWM_PCT: u8 = 45;
/// Safety floor for direct PWM fan channels (matches AGENTS.md §3).
pub const MIN_FAN_PWM_PCT: u8 = 30;

/// Bragi `CoolersTargetRotationMode` values (`FileId 0x30`).
pub const COOLER_MODE_FIXED_PCT: u8 = 0x00;
pub const COOLER_MODE_HW_CURVE: u8 = 0x01;

/// Connection type codes reported in `FILE_COOLERS_CONNECTION_TYPES (0x16)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoolerChannelKind {
    Disconnected,
    Fan,
    Pump,
}

#[derive(Debug, Clone)]
pub struct BragiCoolerChannel {
    pub index: u8,
    pub id: String,
    pub name: String,
    pub kind: CoolerChannelKind,
    pub rpm: Option<u32>,
    pub target_pct: Option<u8>,
}

/// Live state for a Bragi v2 cooling hub (`Commander CORE`, `CORE XT`, `DUO`, `iCUE LINK Hub`).
#[derive(Debug, Clone)]
pub struct BragiCoolingState {
    pub pid: u16,
    pub channels: Vec<BragiCoolerChannel>,
    pub temps_c: Vec<f32>,
    pub overridden: bool,
}

impl BragiCoolingState {
    /// Read-only probe of connected fans/pumps, RPMs, and temperature sensors.
    pub fn probe(t: &mut BragiTransport, pid: u16) -> Self {
        let conn_raw = t
            .read_file(FILE_COOLERS_CONNECTION_TYPES)
            .unwrap_or_default();
        let rpm_raw = t.read_file(FILE_COOLERS_ACTUAL_RPMS).unwrap_or_default();
        let temp_raw = t
            .read_file(FILE_TEMPERATURE_MEASUREMENTS)
            .unwrap_or_default();

        let channels = parse_bragi_cooler_channels(&conn_raw, &rpm_raw, pid);
        let temps_c = parse_bragi_temperatures(&temp_raw);
        debug!(
            "Bragi cooling probe PID 0x{:04X}: {} canaux, {} sondes temp",
            pid,
            channels.len(),
            temps_c.len()
        );
        Self {
            pid,
            channels,
            temps_c,
            overridden: false,
        }
    }

    /// Refresh RPMs and temperatures (read-only).
    pub fn refresh(&mut self, t: &mut BragiTransport) {
        if let Ok(rpm_raw) = t.read_file(FILE_COOLERS_ACTUAL_RPMS) {
            let rpms = parse_bragi_rpms(&rpm_raw);
            for ch in &mut self.channels {
                if let Some(&rpm) = rpms.get(ch.index as usize) {
                    ch.rpm = Some(rpm);
                }
            }
        }
        if let Ok(temp_raw) = t.read_file(FILE_TEMPERATURE_MEASUREMENTS) {
            self.temps_c = parse_bragi_temperatures(&temp_raw);
        }
    }

    pub fn fans(&self) -> Vec<FanInfo> {
        let mut out = Vec::new();
        for ch in &self.channels {
            if ch.kind == CoolerChannelKind::Disconnected {
                continue;
            }
            let min_pct = match ch.kind {
                CoolerChannelKind::Pump => MIN_PUMP_PWM_PCT,
                _ => MIN_FAN_PWM_PCT,
            };
            out.push(FanInfo {
                id: ch.id.clone(),
                name: ch.name.clone(),
                rpm: ch.rpm,
                max_rpm: None,
                min_pct,
                manual_pct: ch.target_pct,
            });
        }
        out
    }

    pub fn set_fan(
        &mut self,
        t: &mut BragiTransport,
        fan: Option<&str>,
        target: FanTarget,
    ) -> Result<()> {
        if matches!(target, FanTarget::Auto) && fan.is_none() {
            return self.restore_firmware_control(t);
        }

        let matching_indices: Vec<usize> = self
            .channels
            .iter()
            .enumerate()
            .filter(|(_, ch)| {
                ch.kind != CoolerChannelKind::Disconnected && fan.is_none_or(|id| id == ch.id)
            })
            .map(|(i, _)| i)
            .collect();

        if matching_indices.is_empty() {
            bail!(
                "Canal ventilateur introuvable sur le hub Corsair Bragi ({:?})",
                fan
            );
        }

        for idx in matching_indices {
            let ch = &mut self.channels[idx];
            let floor = match ch.kind {
                CoolerChannelKind::Pump => MIN_PUMP_PWM_PCT,
                _ => MIN_FAN_PWM_PCT,
            };
            let info = FanInfo {
                id: ch.id.clone(),
                name: ch.name.clone(),
                rpm: ch.rpm,
                max_rpm: None,
                min_pct: floor,
                manual_pct: ch.target_pct,
            };
            match clamp_target(&info, target) {
                FanTarget::Auto => {
                    ch.target_pct = None;
                }
                FanTarget::Fixed(p) => {
                    ch.target_pct = Some(p);
                }
            }
        }

        let any_manual = self.channels.iter().any(|c| c.target_pct.is_some());
        if !any_manual {
            return self.restore_firmware_control(t);
        }

        // Mark the override BEFORE the first write: a partial write must still be given back to
        // the firmware by `Drop` and the crash watchdog.
        self.overridden = true;
        // Target PWM table (0x18) first, then the mode table (0x30): the hub must never run in
        // FIXED mode with a stale or unknown PWM table.
        let pwm_payload = encode_target_pwms(&self.channels);
        let mode_payload = encode_target_modes(&self.channels);
        let written = t
            .write_file(FILE_COOLERS_TARGET_ROTATION, &pwm_payload)
            .context("Écriture vitesses ventilateurs Bragi")
            .and_then(|()| {
                t.write_file(FILE_COOLERS_TARGET_MODE, &mode_payload)
                    .context("Écriture mode ventilateurs Bragi")
            });
        if let Err(e) = written {
            if let Err(restore) = self.restore_firmware_control(t) {
                warn!("Retour firmware après échec d'écriture Bragi impossible : {restore:#}");
            }
            return Err(e);
        }
        let _ = t.send_command(CMD_APPLY_SUBSYSTEM_SETTINGS, &[]);
        Ok(())
    }

    /// Give every channel back to the hub's hardware curve. `overridden` is only cleared once
    /// the write succeeded, so a failure keeps the device in the watchdog's restore marker.
    pub fn restore_firmware_control(&mut self, t: &mut BragiTransport) -> Result<()> {
        for ch in &mut self.channels {
            ch.target_pct = None;
        }
        let mode_payload = encode_target_modes(&self.channels);
        let written = t.write_file(FILE_COOLERS_TARGET_MODE, &mode_payload);
        let _ = t.send_command(CMD_APPLY_SUBSYSTEM_SETTINGS, &[]);
        written.context("Restauration mode firmware hub Bragi")?;
        self.overridden = false;
        Ok(())
    }

    pub fn keep_alive_interval(&self) -> Option<Duration> {
        Some(Duration::from_secs(25))
    }

    pub fn keep_alive(&mut self, t: &mut BragiTransport) -> Result<()> {
        t.send_keepalive()?;
        self.refresh(t);
        Ok(())
    }
}

/// iCUE LINK System Hub (`0x0C3F`) brightness current-limiting scale factor.
/// Mirrors the hardware safety curve: full brightness up to 238 LEDs, linearly stepped down
/// to 22% at 519+ LEDs to prevent bus overcurrent.
pub fn icue_link_brightness_scale(led_count: usize) -> f32 {
    const TABLE: &[(usize, f32)] = &[
        (238, 1.00),
        (260, 0.90),
        (300, 0.72),
        (360, 0.50),
        (440, 0.34),
        (519, 0.22),
    ];
    if led_count <= TABLE[0].0 {
        return 1.0;
    }
    for pair in TABLE.windows(2) {
        let (x0, y0) = pair[0];
        let (x1, y1) = pair[1];
        if led_count <= x1 {
            let t = (led_count - x0) as f32 / (x1 - x0) as f32;
            return y0 + t * (y1 - y0);
        }
    }
    0.22
}

/// Apply iCUE LINK current-limiting brightness reduction to an RGB frame in place.
pub fn apply_icue_link_current_limit(frame: &mut [Rgb]) {
    let scale = icue_link_brightness_scale(frame.len());
    if scale >= 0.999 {
        return;
    }
    for c in frame.iter_mut() {
        c.r = ((c.r as f32) * scale).round() as u8;
        c.g = ((c.g as f32) * scale).round() as u8;
        c.b = ((c.b as f32) * scale).round() as u8;
    }
}

/// Parse `FILE_COOLERS_CONNECTION_TYPES (0x16)` and `FILE_COOLERS_ACTUAL_RPMS (0x17)`.
///
/// Header format: `[magic_lo, magic_hi, count, type_0, type_1, ...]` (or raw `[count, ...]`).
pub fn parse_bragi_cooler_channels(
    conn_raw: &[u8],
    rpm_raw: &[u8],
    pid: u16,
) -> Vec<BragiCoolerChannel> {
    let rpms = parse_bragi_rpms(rpm_raw);
    let types: &[u8] = if conn_raw.len() >= 4 {
        let count = conn_raw[2] as usize;
        let end = (3 + count).min(conn_raw.len());
        &conn_raw[3..end]
    } else {
        &[]
    };

    let default_slots = match pid {
        PID_COMMANDER_DUO => 2,
        PID_ICUE_LINK_HUB => 14,
        _ => 7, // Commander CORE / CORE XT: slot 0 = pump (CORE) or fan 1, slots 1..6 = fans
    };
    let slot_count = if !types.is_empty() {
        types.len().min(24)
    } else {
        rpms.len().min(24).max(default_slots)
    };

    let mut out = Vec::with_capacity(slot_count);
    for idx in 0..slot_count {
        let raw_type = types.get(idx).copied().unwrap_or(0x07);
        let rpm = rpms.get(idx).copied();
        let is_core_pump = matches!(pid, PID_COMMANDER_CORE | PID_COMMANDER_CORE_2) && idx == 0;
        let kind = if !types.is_empty() {
            match raw_type {
                0x00 | 0x01 => CoolerChannelKind::Disconnected,
                0x08 => CoolerChannelKind::Pump,
                _ if is_core_pump => CoolerChannelKind::Pump,
                _ => CoolerChannelKind::Fan,
            }
        } else if is_core_pump {
            CoolerChannelKind::Pump
        } else if rpm.unwrap_or(0) > 0 {
            CoolerChannelKind::Fan
        } else {
            CoolerChannelKind::Disconnected
        };
        let (id, name) = match kind {
            CoolerChannelKind::Pump => (format!("pump_{idx}"), "Pompe AIO".to_string()),
            _ => (format!("fan_{idx}"), format!("Ventilateur {}", idx + 1)),
        };
        out.push(BragiCoolerChannel {
            index: idx as u8,
            id,
            name,
            kind,
            rpm,
            target_pct: None,
        });
    }
    out
}

/// Parse `FILE_COOLERS_ACTUAL_RPMS (0x17)`: `[hdr0, hdr1, count, rpm0_lo, rpm0_hi, ...]`.
pub fn parse_bragi_rpms(raw: &[u8]) -> Vec<u32> {
    if raw.len() < 5 {
        return Vec::new();
    }
    let count = raw[2] as usize;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let off = 3 + i * 2;
        if off + 1 >= raw.len() {
            break;
        }
        out.push(u16::from_le_bytes([raw[off], raw[off + 1]]) as u32);
    }
    out
}

/// Parse `FILE_TEMPERATURE_MEASUREMENTS (0x21)`: `[hdr0, hdr1, count, (connected, t_lo, t_hi)...]`.
/// Temperature is reported in tenths of °C (signed/unsigned 16-bit LE).
pub fn parse_bragi_temperatures(raw: &[u8]) -> Vec<f32> {
    if raw.len() < 6 {
        return Vec::new();
    }
    let count = raw[2] as usize;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let off = 3 + i * 3;
        if off + 2 >= raw.len() {
            break;
        }
        if raw[off] == 0x00 {
            let raw_t = i16::from_le_bytes([raw[off + 1], raw[off + 2]]);
            let c = raw_t as f32 / 10.0;
            if (-20.0..=125.0).contains(&c) {
                out.push(c);
            }
        }
    }
    out
}

/// Encode `FILE_COOLERS_TARGET_MODE (0x30)` payload: `[0x18, 0x00, count, (idx, mode)...]`.
pub fn encode_target_modes(channels: &[BragiCoolerChannel]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(3 + channels.len() * 2);
    buf.push(0x18);
    buf.push(0x00);
    buf.push(channels.len() as u8);
    for ch in channels {
        buf.push(ch.index);
        buf.push(if ch.target_pct.is_some() {
            COOLER_MODE_FIXED_PCT
        } else {
            COOLER_MODE_HW_CURVE
        });
    }
    buf
}

/// Encode `FILE_COOLERS_TARGET_ROTATION (0x18)` payload: `[0x17, 0x00, count, (idx, pct_lo, pct_hi)...]`.
pub fn encode_target_pwms(channels: &[BragiCoolerChannel]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(3 + channels.len() * 3);
    buf.push(0x17);
    buf.push(0x00);
    buf.push(channels.len() as u8);
    for ch in channels {
        let floor = match ch.kind {
            CoolerChannelKind::Pump => MIN_PUMP_PWM_PCT,
            _ => MIN_FAN_PWM_PCT,
        };
        let pct = ch.target_pct.unwrap_or(floor).clamp(floor, 100);
        let le = (pct as u16).to_le_bytes();
        buf.push(ch.index);
        buf.push(le[0]);
        buf.push(le[1]);
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::HidIo;
    use std::sync::{Arc, Mutex};

    struct MockBragiHubIo {
        writes: Arc<Mutex<Vec<Vec<u8>>>>,
        /// When set, every command is answered with a device error code.
        fail: Arc<Mutex<bool>>,
    }

    impl HidIo for MockBragiHubIo {
        fn write(&self, data: &[u8]) -> Result<usize, hidapi::HidError> {
            self.writes.lock().unwrap().push(data.to_vec());
            Ok(data.len())
        }

        fn read_timeout(
            &self,
            buf: &mut [u8],
            _timeout_ms: i32,
        ) -> Result<usize, hidapi::HidError> {
            let writes = self.writes.lock().unwrap();
            let Some(last) = writes.last() else {
                return Ok(0);
            };
            let magic = last.get(1).copied().unwrap_or(0x08);
            let cmd = last.get(2).copied().unwrap_or(0);
            let status = if *self.fail.lock().unwrap() {
                0x05
            } else {
                ERR_OK
            };
            let reply = [0x00, magic, cmd, status, 0, 0, 0, 0, 0];
            let n = reply.len().min(buf.len());
            buf[..n].copy_from_slice(&reply[..n]);
            Ok(n)
        }
    }

    #[test]
    fn parses_channels_rpms_and_temperatures() {
        // 3 channels: pump (0x08), fan (0x07), disconnected (0x01)
        let conn = [0x16, 0x00, 3, 0x08, 0x07, 0x01];
        let rpms = [
            0x17, 0x00, 3, 0xE8, 0x09, // 2536 RPM
            0xB0, 0x04, // 1200 RPM
            0x00, 0x00,
        ];
        let chs = parse_bragi_cooler_channels(&conn, &rpms, PID_COMMANDER_CORE);
        assert_eq!(chs.len(), 3);
        assert_eq!(chs[0].kind, CoolerChannelKind::Pump);
        assert_eq!(chs[0].rpm, Some(2536));
        assert_eq!(chs[1].kind, CoolerChannelKind::Fan);
        assert_eq!(chs[1].rpm, Some(1200));
        assert_eq!(chs[2].kind, CoolerChannelKind::Disconnected);

        // 2 sensors: 31.5 °C (connected=0), disconnected (1)
        let raw_t = [0x21, 0x00, 2, 0x00, 0x3B, 0x01, 0x01, 0x00, 0x00];
        let temps = parse_bragi_temperatures(&raw_t);
        assert_eq!(temps.len(), 1);
        assert!((temps[0] - 31.5).abs() < 0.01);
    }

    #[test]
    fn enforces_pump_and_fan_safety_floors_and_restores_firmware() {
        let writes = Arc::new(Mutex::new(Vec::new()));
        let mut t = BragiTransport::from_io(
            Box::new(MockBragiHubIo {
                writes: writes.clone(),
                fail: Arc::new(Mutex::new(false)),
            }),
            0,
            65,
            65,
        );
        let mut state = BragiCoolingState {
            pid: PID_COMMANDER_CORE,
            channels: vec![
                BragiCoolerChannel {
                    index: 0,
                    id: "pump_0".into(),
                    name: "Pompe AIO".into(),
                    kind: CoolerChannelKind::Pump,
                    rpm: Some(2400),
                    target_pct: None,
                },
                BragiCoolerChannel {
                    index: 1,
                    id: "fan_1".into(),
                    name: "Ventilateur 2".into(),
                    kind: CoolerChannelKind::Fan,
                    rpm: Some(1100),
                    target_pct: None,
                },
            ],
            temps_c: vec![32.0],
            overridden: false,
        };

        // Attempting 5% on pump must clamp to 45%; attempting 10% on fan must clamp to 30%.
        state
            .set_fan(&mut t, Some("pump_0"), FanTarget::Fixed(5))
            .unwrap();
        assert_eq!(state.channels[0].target_pct, Some(MIN_PUMP_PWM_PCT));
        state
            .set_fan(&mut t, Some("fan_1"), FanTarget::Fixed(10))
            .unwrap();
        assert_eq!(state.channels[1].target_pct, Some(MIN_FAN_PWM_PCT));
        assert!(state.overridden);

        // Restore firmware control clears targets and override flag.
        state.restore_firmware_control(&mut t).unwrap();
        assert!(!state.overridden);
        assert_eq!(state.channels[0].target_pct, None);
        assert_eq!(state.channels[1].target_pct, None);
    }

    fn two_channel_state() -> BragiCoolingState {
        BragiCoolingState {
            pid: PID_COMMANDER_CORE,
            channels: vec![
                BragiCoolerChannel {
                    index: 0,
                    id: "pump_0".into(),
                    name: "Pompe AIO".into(),
                    kind: CoolerChannelKind::Pump,
                    rpm: Some(2400),
                    target_pct: None,
                },
                BragiCoolerChannel {
                    index: 1,
                    id: "fan_1".into(),
                    name: "Ventilateur 2".into(),
                    kind: CoolerChannelKind::Fan,
                    rpm: Some(1100),
                    target_pct: None,
                },
            ],
            temps_c: vec![32.0],
            overridden: false,
        }
    }

    /// Payload of every `write_handle_data` frame, to check which file table came first.
    fn written_tables(writes: &[Vec<u8>]) -> Vec<u8> {
        writes
            .iter()
            .filter_map(|w| {
                // [report_id, magic, CMD_WRITE_DATA, handle, len (4 bytes LE), table_header...]
                if w.get(2) != Some(&CMD_WRITE_DATA) {
                    return None;
                }
                let header = w.get(8).copied()?;
                (header == 0x17 || header == 0x18).then_some(header)
            })
            .collect()
    }

    #[test]
    fn pwm_table_is_written_before_switching_to_fixed_mode() {
        let writes = Arc::new(Mutex::new(Vec::new()));
        let mut t = BragiTransport::from_io(
            Box::new(MockBragiHubIo {
                writes: writes.clone(),
                fail: Arc::new(Mutex::new(false)),
            }),
            0,
            65,
            65,
        );
        let mut state = two_channel_state();
        state
            .set_fan(&mut t, Some("fan_1"), FanTarget::Fixed(60))
            .unwrap();
        let tables = written_tables(&writes.lock().unwrap());
        let pwm = tables.iter().position(|&h| h == 0x17);
        let mode = tables.iter().position(|&h| h == 0x18);
        assert!(
            pwm.is_some() && mode.is_some(),
            "tables écrites : {tables:02X?}"
        );
        assert!(
            pwm < mode,
            "PWM (0x17) doit précéder le mode (0x18) : {tables:02X?}"
        );
    }

    #[test]
    fn failed_writes_keep_the_override_flag_for_the_watchdog() {
        let writes = Arc::new(Mutex::new(Vec::new()));
        let fail = Arc::new(Mutex::new(true));
        let mut t = BragiTransport::from_io(
            Box::new(MockBragiHubIo {
                writes: writes.clone(),
                fail: fail.clone(),
            }),
            0,
            65,
            65,
        );
        let mut state = two_channel_state();

        // Write fails and the automatic restore fails too: the device must stay flagged.
        assert!(
            state
                .set_fan(&mut t, Some("fan_1"), FanTarget::Fixed(60))
                .is_err()
        );
        assert!(state.overridden);

        // A failed explicit restore must report the error and keep the flag.
        assert!(state.restore_firmware_control(&mut t).is_err());
        assert!(state.overridden);

        // Once the hub answers again, the restore clears the flag.
        *fail.lock().unwrap() = false;
        state.restore_firmware_control(&mut t).unwrap();
        assert!(!state.overridden);
    }

    #[test]
    fn icue_link_brightness_reduction_clamps_current() {
        assert!((icue_link_brightness_scale(100) - 1.0).abs() < 1e-4);
        assert!((icue_link_brightness_scale(238) - 1.0).abs() < 1e-4);
        assert!(icue_link_brightness_scale(360) < 0.55);
        assert!((icue_link_brightness_scale(600) - 0.22).abs() < 1e-4);

        let mut frame = vec![Rgb::new(200, 100, 50); 520];
        apply_icue_link_current_limit(&mut frame);
        assert_eq!(frame[0], Rgb::new(44, 22, 11));
    }
}
