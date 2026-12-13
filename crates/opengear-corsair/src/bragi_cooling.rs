//! Bragi v2 modern cooling & iCUE LINK hub support (`Commander CORE`, `Commander CORE XT`,
//! `Commander DUO`, `iCUE LINK System Hub`).
//!
//! Uses Bragi v2 files (`0x16` connection types, `0x17` actual RPMs, `0x18` target PWM,
//! `0x21` temperature sensors, `0x30` target rotation mode) and `CMD_KEEPALIVE (0x12)` every 25 s.
//! Table layout and the open questions are in `docs/protocols/corsair_bragi.md`.
//!
//! Fan control of a hub is NOT exposed by the stable `corsair` driver (which keeps the hub's
//! lighting): it is a separate [`CorsairHubCoolingDevice`] discovered by the experimental
//! `corsair_cooling` driver until validated on hardware. Both devices open the same HID
//! interface; the transport serialises their requests (`bus_lock_for`) and the cooling device
//! uses its own buffer slot (`HANDLE_COOLING_FILES`) so it never closes the lighting buffer.
//!
//! Safety guarantees:
//! - Pump channels, and every channel that may be a pump (unknown connection type, AIO pump
//!   slot, no type table), are clamped to `>= 45%` (`MIN_PUMP_PWM_PCT`).
//! - Known fan channels are clamped to `>= 30%` (`MIN_FAN_PWM_PCT`).
//! - Read before write: both target tables are read first and written back with the header and
//!   every unknown byte exactly as read; only the targeted values change. Nothing is written if a
//!   table cannot be read or has an unexpected layout. Every write is read back and verified.
//! - iCUE LINK hubs enforce current-limiting brightness scaling when LED count exceeds 238.
//! - `restore_firmware_control()` restores hardware curve mode on every channel of the table and
//!   is called automatically on drop and by the crash watchdog.
//! - Read-only `probe()` never writes to any file or property.

use crate::model::COOLING_DRIVER_NAME;
use crate::proto::*;
use crate::transport::{BragiHidCandidate, BragiTransport};
use anyhow::{Context, Result, bail};
use opengear_core::Rgb;
use opengear_core::driver::{Connection, Device, DeviceInfo, DeviceKind, DeviceSpec};
use opengear_core::fans::{Cooling, FanInfo, FanTarget, clamp_target};
use std::ops::Range;
use std::time::Duration;
use tracing::{debug, warn};

/// Safety floor for AIO/LINK pump channels (matches AGENTS.md §3).
pub const MIN_PUMP_PWM_PCT: u8 = 45;
/// Safety floor for direct PWM fan channels (matches AGENTS.md §3).
pub const MIN_FAN_PWM_PCT: u8 = 30;

/// Bragi `CoolersTargetRotationMode` values (`FileId 0x30`).
pub const COOLER_MODE_FIXED_PCT: u8 = 0x00;
pub const COOLER_MODE_HW_CURVE: u8 = 0x01;

/// Connection type reported for a pump in `FILE_COOLERS_CONNECTION_TYPES (0x16)`.
const CONNECTION_TYPE_PUMP: u8 = 0x08;
/// Connection types known to be plain fans. Any other connected type may be a pump.
const KNOWN_FAN_CONNECTION_TYPES: &[u8] = &[0x07];

/// Width of a value in the target PWM table (`0x18`, percent, LE) and the mode table (`0x30`).
const PWM_VALUE_LEN: usize = 2;
const MODE_VALUE_LEN: usize = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoolerChannelKind {
    Disconnected,
    Fan,
    Pump,
    /// Connected, but the connection type does not prove it is a fan: may be a pump.
    Unknown,
}

impl CoolerChannelKind {
    /// Minimum manual duty. Fail safe: only a channel proven to be a fan gets the fan floor.
    pub fn min_pct(self) -> u8 {
        match self {
            Self::Fan => MIN_FAN_PWM_PCT,
            Self::Pump | Self::Unknown | Self::Disconnected => MIN_PUMP_PWM_PCT,
        }
    }
}

/// Classify one hub channel from its connection type (`None` when the hub returned no type
/// table) and its measured RPM.
pub fn classify_channel(
    pid: u16,
    idx: usize,
    raw_type: Option<u8>,
    rpm: Option<u32>,
) -> CoolerChannelKind {
    // Commander CORE ships with an AIO: slot 0 is its pump.
    let aio_pump_slot = matches!(pid, PID_COMMANDER_CORE | PID_COMMANDER_CORE_2) && idx == 0;
    match raw_type {
        Some(0x00 | 0x01) => CoolerChannelKind::Disconnected,
        Some(CONNECTION_TYPE_PUMP) => CoolerChannelKind::Pump,
        _ if aio_pump_slot => CoolerChannelKind::Pump,
        Some(t) if KNOWN_FAN_CONNECTION_TYPES.contains(&t) => CoolerChannelKind::Fan,
        Some(_) => CoolerChannelKind::Unknown,
        None if rpm.unwrap_or(0) > 0 => CoolerChannelKind::Unknown,
        None => CoolerChannelKind::Disconnected,
    }
}

#[derive(Debug, Clone)]
pub struct BragiCoolerChannel {
    pub index: u8,
    pub id: String,
    pub name: String,
    pub kind: CoolerChannelKind,
    /// Raw connection type from file `0x16`, for diagnostics.
    pub raw_type: Option<u8>,
    pub rpm: Option<u32>,
    pub target_pct: Option<u8>,
}

impl BragiCoolerChannel {
    fn fan_info(&self) -> FanInfo {
        FanInfo {
            id: self.id.clone(),
            name: self.name.clone(),
            rpm: self.rpm,
            max_rpm: None,
            min_pct: self.kind.min_pct(),
            manual_pct: self.target_pct,
        }
    }
}

/// A Bragi cooler table exactly as read from the hub: `[header_lo, header_hi, count, entries...]`.
/// Every entry has the same length; the value OpenGear changes is the last `value_len` bytes of
/// an entry (little endian). The header, any leading entry bytes (e.g. a channel index) and the
/// other entries are written back untouched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoolerTable {
    bytes: Vec<u8>,
    entry_len: usize,
    value_len: usize,
}

impl CoolerTable {
    pub fn parse(raw: &[u8], value_len: usize) -> Result<Self> {
        let Some(&count) = raw.get(2) else {
            bail!("Table Bragi trop courte ({} octets)", raw.len());
        };
        let count = count as usize;
        let body = raw.len() - 3;
        if count == 0 || !body.is_multiple_of(count) {
            bail!(
                "Format de table Bragi inattendu ({count} entrées, {} octets)",
                raw.len()
            );
        }
        let entry_len = body / count;
        if !(value_len..=value_len + 2).contains(&entry_len) {
            bail!("Entrées de table Bragi de {entry_len} octets : format inconnu");
        }
        Ok(Self {
            bytes: raw.to_vec(),
            entry_len,
            value_len,
        })
    }

    pub fn count(&self) -> usize {
        self.bytes[2] as usize
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    fn value_range(&self, idx: usize) -> Option<Range<usize>> {
        (idx < self.count()).then(|| {
            let end = 3 + (idx + 1) * self.entry_len;
            end - self.value_len..end
        })
    }

    pub fn value(&self, idx: usize) -> Option<u16> {
        let range = self.value_range(idx)?;
        Some(
            self.bytes[range]
                .iter()
                .rev()
                .fold(0u16, |acc, &b| (acc << 8) | u16::from(b)),
        )
    }

    /// Refuse a table whose current values do not all pass `known`: the entry layout was guessed
    /// from its length, so values outside the expected domain mean the guess is wrong (e.g. an
    /// `(index, pct)` u8 layout read as one u16) and writing it would corrupt the file.
    pub fn check_values(&self, what: &str, known: impl Fn(u16) -> bool) -> Result<()> {
        if let Some((idx, v)) = (0..self.count())
            .filter_map(|i| Some((i, self.value(i)?)))
            .find(|&(_, v)| !known(v))
        {
            bail!("Table Bragi {what} non reconnue (canal {idx} = {v}) : écriture refusée");
        }
        Ok(())
    }

    pub fn set_value(&mut self, idx: usize, value: u16) -> Result<()> {
        let range = self
            .value_range(idx)
            .with_context(|| format!("Canal {idx} absent de la table Bragi"))?;
        for (i, b) in self.bytes[range].iter_mut().enumerate() {
            *b = (value >> (8 * i)) as u8;
        }
        Ok(())
    }
}

fn known_pwm(v: u16) -> bool {
    v <= 100
}

fn known_mode(v: u16) -> bool {
    v == u16::from(COOLER_MODE_FIXED_PCT) || v == u16::from(COOLER_MODE_HW_CURVE)
}

fn read_table(t: &mut BragiTransport, file_id: u16, value_len: usize) -> Result<CoolerTable> {
    let raw = t
        .read_file_via(HANDLE_COOLING_FILES, file_id)
        .with_context(|| format!("Lecture du fichier Bragi 0x{file_id:04X}"))?;
    CoolerTable::parse(&raw, value_len)
        .with_context(|| format!("Fichier Bragi 0x{file_id:04X} : {raw:02X?}"))
}

/// Write `table` back to `file_id`, then read it again and check the values at `checked`.
fn write_table_verified(
    t: &mut BragiTransport,
    file_id: u16,
    table: &CoolerTable,
    checked: &[usize],
) -> Result<()> {
    t.write_file_via(HANDLE_COOLING_FILES, file_id, table.as_bytes())
        .with_context(|| format!("Écriture du fichier Bragi 0x{file_id:04X}"))?;
    let back = read_table(t, file_id, table.value_len)?;
    if let Some(&idx) = checked.iter().find(|&&i| back.value(i) != table.value(i)) {
        bail!(
            "Le hub n'a pas confirmé le canal {idx} du fichier Bragi 0x{file_id:04X} \
             (écrit {:?}, relu {:?})",
            table.value(idx),
            back.value(idx)
        );
    }
    Ok(())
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
        let mut read = |file_id| {
            t.read_file_via(HANDLE_COOLING_FILES, file_id)
                .unwrap_or_default()
        };
        let conn_raw = read(FILE_COOLERS_CONNECTION_TYPES);
        let rpm_raw = read(FILE_COOLERS_ACTUAL_RPMS);
        let temp_raw = read(FILE_TEMPERATURE_MEASUREMENTS);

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
        if let Ok(rpm_raw) = t.read_file_via(HANDLE_COOLING_FILES, FILE_COOLERS_ACTUAL_RPMS) {
            let rpms = parse_bragi_rpms(&rpm_raw);
            for ch in &mut self.channels {
                if let Some(&rpm) = rpms.get(ch.index as usize) {
                    ch.rpm = Some(rpm);
                }
            }
        }
        if let Ok(temp_raw) = t.read_file_via(HANDLE_COOLING_FILES, FILE_TEMPERATURE_MEASUREMENTS) {
            self.temps_c = parse_bragi_temperatures(&temp_raw);
        }
    }

    pub fn fans(&self) -> Vec<FanInfo> {
        self.channels
            .iter()
            .filter(|ch| ch.kind != CoolerChannelKind::Disconnected)
            .map(BragiCoolerChannel::fan_info)
            .collect()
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

        let mut targets: Vec<Option<u8>> = self.channels.iter().map(|c| c.target_pct).collect();
        let mut matched = false;
        for (ch, slot) in self.channels.iter().zip(targets.iter_mut()) {
            if ch.kind == CoolerChannelKind::Disconnected || fan.is_some_and(|id| id != ch.id) {
                continue;
            }
            matched = true;
            *slot = match clamp_target(&ch.fan_info(), target) {
                FanTarget::Auto => None,
                FanTarget::Fixed(p) => Some(p.clamp(ch.kind.min_pct(), 100)),
            };
        }
        if !matched {
            bail!(
                "Canal ventilateur introuvable sur le hub Corsair Bragi ({:?})",
                fan
            );
        }
        if targets.iter().all(Option::is_none) {
            return self.restore_firmware_control(t);
        }

        // Read before write: nothing is sent unless both tables were read and understood.
        let mut pwm = read_table(t, FILE_COOLERS_TARGET_ROTATION, PWM_VALUE_LEN)
            .context("Lecture des consignes ventilateurs avant écriture")?;
        let mut modes = read_table(t, FILE_COOLERS_TARGET_MODE, MODE_VALUE_LEN)
            .context("Lecture du mode ventilateurs avant écriture")?;
        pwm.check_values("des consignes (%)", known_pwm)?;
        modes.check_values("des modes", known_mode)?;
        let mut fixed = Vec::new();
        for (ch, tgt) in self.channels.iter().zip(&targets) {
            if let Some(pct) = *tgt {
                pwm.set_value(ch.index as usize, u16::from(pct))?;
                fixed.push(ch.index as usize);
            }
        }
        for idx in 0..modes.count() {
            let mode = if fixed.contains(&idx) {
                COOLER_MODE_FIXED_PCT
            } else {
                COOLER_MODE_HW_CURVE
            };
            modes.set_value(idx, u16::from(mode))?;
        }
        if let Some(&idx) = fixed.iter().find(|&&i| i >= modes.count()) {
            bail!("Canal {idx} absent de la table de mode Bragi : écriture refusée");
        }
        let every_mode: Vec<usize> = (0..modes.count()).collect();

        for (ch, tgt) in self.channels.iter_mut().zip(targets) {
            ch.target_pct = tgt;
        }
        // Mark the override BEFORE the first write: a partial write must still be given back to
        // the firmware by `Drop` and the crash watchdog.
        self.overridden = true;
        // Target PWM table (0x18) first, then the mode table (0x30): a channel is never switched
        // to FIXED mode before its (clamped) PWM value is stored and confirmed.
        let written = write_table_verified(t, FILE_COOLERS_TARGET_ROTATION, &pwm, &fixed)
            .and_then(|()| write_table_verified(t, FILE_COOLERS_TARGET_MODE, &modes, &every_mode));
        // The tables are only staged until `ApplySubsystemSettings`: a failed apply is a failed
        // write (the hub may run the old or the new configuration).
        let written = written.and_then(|()| {
            t.send_command(CMD_APPLY_SUBSYSTEM_SETTINGS, &[])
                .map(drop)
                .context("Application des consignes ventilateurs hub Bragi")
        });
        if let Err(e) = written {
            if let Err(restore) = self.restore_firmware_control(t) {
                warn!("Retour firmware après échec d'écriture Bragi impossible : {restore:#}");
            }
            return Err(e);
        }
        Ok(())
    }

    /// Give every channel of the mode table back to the hub's hardware curve. `overridden` is
    /// set for the whole attempt and only cleared once the mode table was confirmed AND applied,
    /// so a failure (even on a freshly discovered device) keeps the device in the watchdog's
    /// restore marker.
    pub fn restore_firmware_control(&mut self, t: &mut BragiTransport) -> Result<()> {
        self.overridden = true;
        for ch in &mut self.channels {
            ch.target_pct = None;
        }
        let mut modes = read_table(t, FILE_COOLERS_TARGET_MODE, MODE_VALUE_LEN)
            .context("Restauration mode firmware hub Bragi")?;
        modes.check_values("des modes", known_mode)?;
        for idx in 0..modes.count() {
            modes.set_value(idx, u16::from(COOLER_MODE_HW_CURVE))?;
        }
        let every_mode: Vec<usize> = (0..modes.count()).collect();
        let written = write_table_verified(t, FILE_COOLERS_TARGET_MODE, &modes, &every_mode);
        // Apply even after a failed write: whatever reached the hub goes towards the curve.
        let applied = t.send_command(CMD_APPLY_SUBSYSTEM_SETTINGS, &[]);
        written.context("Restauration mode firmware hub Bragi")?;
        applied.context("Application du mode firmware hub Bragi")?;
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

/// Fan/pump control of a Bragi cooling hub, discovered by the experimental `corsair_cooling`
/// driver. The hub's lighting stays on the stable `corsair` driver (`CorsairDevice`).
pub struct CorsairHubCoolingDevice {
    id: String,
    model: String,
    firmware: Option<String>,
    transport: BragiTransport,
    state: BragiCoolingState,
}

impl CorsairHubCoolingDevice {
    pub fn discover_all() -> Vec<Self> {
        let Ok(cands) = BragiTransport::enumerate_candidates() else {
            return Vec::new();
        };
        cands
            .iter()
            .filter(|c| is_bragi_cooling_hub_pid(c.pid))
            .filter_map(|c| match Self::open(c) {
                Ok(d) => Some(d),
                Err(e) => {
                    debug!("Hub Corsair {:04X} ignoré (refroidissement) : {e}", c.pid);
                    None
                }
            })
            .collect()
    }

    fn open(cand: &BragiHidCandidate) -> Result<Self, BragiError> {
        let mut transport = BragiTransport::open_candidate(cand, 0)?;
        let firmware = match transport.get_property(PROP_APP_VER) {
            Err(e @ (BragiError::Hid(_) | BragiError::Timeout)) => return Err(e),
            other => other.ok().map(format_fw_version),
        };
        let uniq = crate::device::device_uniq(&transport.serial, &transport.path);
        Ok(Self::from_transport(
            hub_cooling_id(cand.pid, &uniq),
            cand.product_name.clone(),
            firmware,
            transport,
            cand.pid,
        ))
    }

    pub(crate) fn from_transport(
        id: String,
        product_name: String,
        firmware: Option<String>,
        mut transport: BragiTransport,
        pid: u16,
    ) -> Self {
        let state = BragiCoolingState::probe(&mut transport, pid);
        Self {
            id,
            model: format!("{product_name} (ventilateurs)"),
            firmware,
            transport,
            state,
        }
    }
}

/// Device id of a hub's cooling device: prefixed by the experimental driver's name so the fan
/// watchdog rediscovers it through `corsair_cooling`.
pub(crate) fn hub_cooling_id(pid: u16, uniq: &str) -> String {
    format!("{COOLING_DRIVER_NAME}_bragi_{pid:04X}_{uniq}")
}

impl Drop for CorsairHubCoolingDevice {
    fn drop(&mut self) {
        if self.state.overridden
            && let Err(e) = self.state.restore_firmware_control(&mut self.transport)
        {
            warn!("Hub Corsair : retour firmware à la fermeture impossible : {e:#}");
        }
    }
}

impl Device for CorsairHubCoolingDevice {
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

    fn refresh_status(&mut self) {
        self.state.refresh(&mut self.transport);
    }

    fn specs(&self) -> Vec<DeviceSpec> {
        self.state
            .temps_c
            .iter()
            .enumerate()
            .map(|(idx, t)| {
                DeviceSpec::simple(
                    format!("Température sonde #{}", idx + 1),
                    format!("{t:.1} °C"),
                )
            })
            .collect()
    }

    fn cooling(&mut self) -> Option<&mut dyn Cooling> {
        Some(self as &mut dyn Cooling)
    }

    fn diagnostic_lines(&self) -> Vec<String> {
        self.state
            .channels
            .iter()
            .map(|ch| {
                format!(
                    "Canal {} : type {} -> {:?} (plancher {} %)",
                    ch.index,
                    ch.raw_type
                        .map_or_else(|| "absent".to_string(), |t| format!("0x{t:02X}")),
                    ch.kind,
                    ch.kind.min_pct()
                )
            })
            .collect()
    }
}

impl Cooling for CorsairHubCoolingDevice {
    fn fans(&self) -> Vec<FanInfo> {
        self.state.fans()
    }

    fn refresh(&mut self) {
        self.state.refresh(&mut self.transport);
    }

    fn set_fan(&mut self, fan: Option<&str>, target: FanTarget) -> Result<()> {
        self.state.set_fan(&mut self.transport, fan, target)
    }

    fn overridden(&self) -> bool {
        self.state.overridden
    }

    fn restore_firmware_control(&mut self) -> Result<()> {
        self.state.restore_firmware_control(&mut self.transport)
    }

    fn keep_alive_interval(&self) -> Option<Duration> {
        self.state.keep_alive_interval()
    }

    fn keep_alive(&mut self) -> Result<()> {
        self.state.keep_alive(&mut self.transport)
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
/// Header format: `[magic_lo, magic_hi, count, type_0, type_1, ...]`.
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

    (0..slot_count)
        .map(|idx| {
            let raw_type = types.get(idx).copied();
            let rpm = rpms.get(idx).copied();
            let kind = classify_channel(pid, idx, raw_type, rpm);
            let (id, name) = match kind {
                CoolerChannelKind::Pump => (format!("pump_{idx}"), "Pompe AIO".to_string()),
                CoolerChannelKind::Unknown => (
                    format!("fan_{idx}"),
                    format!("Canal {} (type inconnu, plancher pompe)", idx + 1),
                ),
                _ => (format!("fan_{idx}"), format!("Ventilateur {}", idx + 1)),
            };
            BragiCoolerChannel {
                index: idx as u8,
                id,
                name,
                kind,
                raw_type,
                rpm,
                target_pct: None,
            }
        })
        .collect()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::HidIo;
    use std::collections::{HashMap, VecDeque};
    use std::sync::{Arc, Mutex};

    /// Simulated Bragi hub file system: buffer handles, file reads and single-packet writes.
    #[derive(Default)]
    struct HubSim {
        files: HashMap<u16, Vec<u8>>,
        open: HashMap<u8, (u16, usize)>,
        replies: VecDeque<Vec<u8>>,
        /// Every frame written by the host, Report ID included.
        frames: Vec<Vec<u8>>,
        /// WRITE_DATA is answered with an error.
        fail_writes: bool,
        /// WRITE_DATA is acknowledged but the file keeps its old content.
        ignore_writes_to: Option<u16>,
    }

    impl HubSim {
        fn handle(&mut self, f: &[u8]) -> Vec<u8> {
            // Windows strips the zero Report ID: replies start with the Bragi magic byte.
            let (magic, cmd) = (f[1], f[2]);
            let mut reply = vec![magic, cmd, ERR_OK];
            match cmd {
                CMD_CLOSE_HANDLE => {
                    self.open.remove(&f[4]);
                }
                CMD_OPEN_HANDLE => {
                    let file = u16::from_le_bytes([f[4], f[5]]);
                    if self.files.contains_key(&file) {
                        self.open.insert(f[3], (file, 0));
                    } else {
                        reply[2] = ERR_NOT_SUPPORTED;
                    }
                }
                CMD_PROBE_HANDLE => match self.open.get(&f[3]) {
                    Some(&(file, _)) => {
                        let size = self.files[&file].len() as u32;
                        reply.extend_from_slice(&[0, 0]);
                        reply.extend_from_slice(&size.to_le_bytes());
                    }
                    None => reply[2] = ERR_FAILED_OR_OPEN,
                },
                CMD_READ_DATA => match self.open.get_mut(&f[3]) {
                    Some((file, pos)) => {
                        let data = &self.files[file];
                        let take = (data.len() - *pos).min(61);
                        reply.extend_from_slice(&data[*pos..*pos + take]);
                        *pos += take;
                    }
                    None => reply[2] = ERR_FAILED_OR_OPEN,
                },
                CMD_WRITE_DATA => match self.open.get(&f[3]) {
                    _ if self.fail_writes => reply[2] = ERR_NOT_SUPPORTED,
                    Some(&(file, _)) => {
                        let len = u32::from_le_bytes([f[4], f[5], f[6], f[7]]) as usize;
                        assert!(len <= f.len() - 8, "table sur un seul paquet attendue");
                        if self.ignore_writes_to != Some(file) {
                            self.files.insert(file, f[8..8 + len].to_vec());
                        }
                    }
                    None => reply[2] = ERR_FAILED_OR_OPEN,
                },
                _ => {}
            }
            reply
        }
    }

    struct SimIo(Arc<Mutex<HubSim>>);

    impl HidIo for SimIo {
        fn write(&self, data: &[u8]) -> Result<usize, hidapi::HidError> {
            let mut sim = self.0.lock().unwrap();
            sim.frames.push(data.to_vec());
            let reply = sim.handle(data);
            sim.replies.push_back(reply);
            Ok(data.len())
        }

        fn read_timeout(
            &self,
            buf: &mut [u8],
            _timeout_ms: i32,
        ) -> Result<usize, hidapi::HidError> {
            let Some(r) = self.0.lock().unwrap().replies.pop_front() else {
                return Ok(0);
            };
            let n = r.len().min(buf.len());
            buf[..n].copy_from_slice(&r[..n]);
            Ok(n)
        }
    }

    /// Hub with a pump (slot 0), a fan (slot 1) and an empty slot (2). The target tables use an
    /// unusual header and entry layout on purpose: it must survive the writes unchanged.
    fn sim_hub() -> Arc<Mutex<HubSim>> {
        let mut sim = HubSim::default();
        sim.files.insert(
            FILE_COOLERS_CONNECTION_TYPES,
            vec![0x09, 0x00, 3, 0x08, 0x07, 0x01],
        );
        sim.files.insert(
            FILE_COOLERS_ACTUAL_RPMS,
            vec![0x06, 0x00, 3, 0x60, 0x09, 0xB0, 0x04, 0, 0],
        );
        sim.files.insert(
            FILE_TEMPERATURE_MEASUREMENTS,
            vec![0x10, 0x00, 1, 0x00, 0x3B, 0x01],
        );
        // [hdr AB CD, 3 entries of (index, pct_lo, pct_hi)]
        sim.files.insert(
            FILE_COOLERS_TARGET_ROTATION,
            vec![0xAB, 0xCD, 3, 0, 50, 0, 1, 40, 0, 2, 0x37, 0x00],
        );
        // [hdr 12 34, 3 entries of (index, mode)]
        sim.files.insert(
            FILE_COOLERS_TARGET_MODE,
            vec![0x12, 0x34, 3, 0, 1, 1, 1, 2, 1],
        );
        Arc::new(Mutex::new(sim))
    }

    fn sim_transport(sim: &Arc<Mutex<HubSim>>) -> BragiTransport {
        BragiTransport::from_io(Box::new(SimIo(sim.clone())), 0, 65, 65)
    }

    fn probed(sim: &Arc<Mutex<HubSim>>) -> (BragiCoolingState, BragiTransport) {
        let mut t = sim_transport(sim);
        let state = BragiCoolingState::probe(&mut t, PID_COMMANDER_CORE_XT);
        sim.lock().unwrap().frames.clear();
        (state, t)
    }

    /// `(command, file or handle)` of the frames written since the last call.
    fn take_ops(sim: &Arc<Mutex<HubSim>>) -> Vec<(u8, u16)> {
        let mut s = sim.lock().unwrap();
        let open: Vec<(u8, u16)> = s
            .frames
            .drain(..)
            .map(|f| match f[2] {
                CMD_OPEN_HANDLE => (CMD_OPEN_HANDLE, u16::from_le_bytes([f[4], f[5]])),
                cmd => (cmd, 0),
            })
            .collect();
        open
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
    fn anything_that_may_be_a_pump_gets_the_pump_floor() {
        // iCUE LINK hub: pump, known fan, unknown type 0x05, disconnected.
        let chs = parse_bragi_cooler_channels(
            &[0x16, 0x00, 4, 0x08, 0x07, 0x05, 0x00],
            &[],
            PID_ICUE_LINK_HUB,
        );
        let kinds: Vec<_> = chs.iter().map(|c| c.kind).collect();
        assert_eq!(
            kinds,
            [
                CoolerChannelKind::Pump,
                CoolerChannelKind::Fan,
                CoolerChannelKind::Unknown,
                CoolerChannelKind::Disconnected
            ]
        );
        let state = BragiCoolingState {
            pid: PID_ICUE_LINK_HUB,
            channels: chs,
            temps_c: Vec::new(),
            overridden: false,
        };
        let floors: Vec<u8> = state.fans().iter().map(|f| f.min_pct).collect();
        assert_eq!(
            floors,
            [MIN_PUMP_PWM_PCT, MIN_FAN_PWM_PCT, MIN_PUMP_PWM_PCT]
        );

        // Commander CORE AIO pump slot, even when it reports a fan type.
        assert_eq!(
            classify_channel(PID_COMMANDER_CORE, 0, Some(0x07), None),
            CoolerChannelKind::Pump
        );
        assert_eq!(
            classify_channel(PID_COMMANDER_CORE_2, 0, None, None),
            CoolerChannelKind::Pump
        );
        // No type table: a spinning channel may be a pump.
        assert_eq!(
            classify_channel(PID_COMMANDER_DUO, 1, None, Some(1500)),
            CoolerChannelKind::Unknown
        );
        assert_eq!(
            classify_channel(PID_COMMANDER_DUO, 1, None, Some(0)),
            CoolerChannelKind::Disconnected
        );
        assert_eq!(CoolerChannelKind::Unknown.min_pct(), MIN_PUMP_PWM_PCT);
    }

    #[test]
    fn unknown_channel_is_written_with_the_pump_floor() {
        let sim = sim_hub();
        sim.lock().unwrap().files.insert(
            FILE_COOLERS_CONNECTION_TYPES,
            vec![0x09, 0x00, 3, 0x08, 0x05, 0x01],
        );
        let (mut state, mut t) = probed(&sim);
        assert_eq!(state.channels[1].kind, CoolerChannelKind::Unknown);
        state
            .set_fan(&mut t, Some("fan_1"), FanTarget::Fixed(30))
            .unwrap();
        let pwm = sim.lock().unwrap().files[&FILE_COOLERS_TARGET_ROTATION].clone();
        assert_eq!(&pwm[6..9], &[1, MIN_PUMP_PWM_PCT, 0]);
    }

    #[test]
    fn writes_keep_the_header_and_unknown_bytes_read_from_the_hub() {
        let sim = sim_hub();
        let (mut state, mut t) = probed(&sim);
        state
            .set_fan(&mut t, Some("fan_1"), FanTarget::Fixed(60))
            .unwrap();
        assert!(state.overridden);

        let files = sim.lock().unwrap().files.clone();
        assert_eq!(
            files[&FILE_COOLERS_TARGET_ROTATION],
            [0xAB, 0xCD, 3, 0, 50, 0, 1, 60, 0, 2, 0x37, 0x00],
            "seule la consigne du canal 1 change"
        );
        assert_eq!(
            files[&FILE_COOLERS_TARGET_MODE],
            [
                0x12,
                0x34,
                3,
                0,
                COOLER_MODE_HW_CURVE,
                1,
                COOLER_MODE_FIXED_PCT,
                2,
                COOLER_MODE_HW_CURVE
            ]
        );

        // Both tables read before the first write (then 0x18 reopened to be written); PWM
        // table written before the mode table.
        let ops = take_ops(&sim);
        let first_write = ops.iter().position(|o| o.0 == CMD_WRITE_DATA).unwrap();
        let opened: Vec<u16> = ops[..first_write]
            .iter()
            .filter(|o| o.0 == CMD_OPEN_HANDLE)
            .map(|o| o.1)
            .collect();
        assert_eq!(
            opened,
            [
                FILE_COOLERS_TARGET_ROTATION,
                FILE_COOLERS_TARGET_MODE,
                FILE_COOLERS_TARGET_ROTATION
            ]
        );
        let written: Vec<u16> = ops
            .windows(2)
            .filter(|w| w[0].0 == CMD_OPEN_HANDLE && w[1].0 == CMD_WRITE_DATA)
            .map(|w| w[0].1)
            .collect();
        assert_eq!(
            written,
            [FILE_COOLERS_TARGET_ROTATION, FILE_COOLERS_TARGET_MODE]
        );

        state.restore_firmware_control(&mut t).unwrap();
        assert!(!state.overridden);
        assert_eq!(
            sim.lock().unwrap().files[&FILE_COOLERS_TARGET_MODE],
            [0x12, 0x34, 3, 0, 1, 1, 1, 2, 1]
        );
    }

    #[test]
    fn cooling_files_use_their_own_buffer_slot() {
        let sim = sim_hub();
        let (mut state, mut t) = probed(&sim);
        state
            .set_fan(&mut t, Some("pump_0"), FanTarget::Fixed(5))
            .unwrap();
        let frames = sim.lock().unwrap().frames.clone();
        assert!(
            frames
                .iter()
                .filter(|f| matches!(
                    f[2],
                    CMD_OPEN_HANDLE | CMD_READ_DATA | CMD_WRITE_DATA | CMD_PROBE_HANDLE
                ))
                .all(|f| f[3] == HANDLE_COOLING_FILES),
            "le tampon d'éclairage (0) ne doit jamais être touché"
        );
        assert!(
            frames
                .iter()
                .filter(|f| f[2] == CMD_CLOSE_HANDLE)
                .all(|f| f[4] == HANDLE_COOLING_FILES)
        );
        // Pump clamped to 45 %.
        let pwm = sim.lock().unwrap().files[&FILE_COOLERS_TARGET_ROTATION].clone();
        assert_eq!(&pwm[3..6], &[0, MIN_PUMP_PWM_PCT, 0]);
    }

    #[test]
    fn nothing_is_written_when_a_table_is_unreadable_or_malformed() {
        for broken in [
            None,                                              // mode table missing
            Some(vec![0x12, 0x34, 3, 0, 1]),                   // truncated
            Some(vec![0x12, 0x34, 2, 1, 2, 3, 4, 5, 6, 7, 8]), // 4-byte mode entries
        ] {
            let sim = sim_hub();
            {
                let mut s = sim.lock().unwrap();
                match broken {
                    None => {
                        s.files.remove(&FILE_COOLERS_TARGET_MODE);
                    }
                    Some(raw) => {
                        s.files.insert(FILE_COOLERS_TARGET_MODE, raw);
                    }
                }
            }
            let (mut state, mut t) = probed(&sim);
            assert!(
                state
                    .set_fan(&mut t, Some("fan_1"), FanTarget::Fixed(60))
                    .is_err()
            );
            assert!(!state.overridden, "rien n'a été écrit");
            assert!(!take_ops(&sim).iter().any(|o| o.0 == CMD_WRITE_DATA));
        }
    }

    #[test]
    fn tables_with_unknown_values_are_never_written() {
        // `(index, pct)` u8 entries have the length of one u16 value: read as u16 the
        // percentages become 50 << 8 etc., which must be refused, not patched.
        let index_pct_layout = (
            FILE_COOLERS_TARGET_ROTATION,
            vec![0xAB, 0xCD, 3, 0, 50, 1, 40, 2, 60],
        );
        // A mode the protocol notes do not document (0x05).
        let unknown_mode = (
            FILE_COOLERS_TARGET_MODE,
            vec![0x12, 0x34, 3, 0, 1, 1, 5, 2, 1],
        );
        for (file, raw) in [index_pct_layout, unknown_mode.clone()] {
            let sim = sim_hub();
            sim.lock().unwrap().files.insert(file, raw);
            let (mut state, mut t) = probed(&sim);
            let err = state
                .set_fan(&mut t, Some("fan_1"), FanTarget::Fixed(60))
                .unwrap_err();
            assert!(format!("{err:#}").contains("non reconnue"), "{err:#}");
            assert!(!state.overridden, "rien n'a été écrit");
            assert!(!take_ops(&sim).iter().any(|o| o.0 == CMD_WRITE_DATA));
        }

        // The restore path validates the mode table too.
        let sim = sim_hub();
        sim.lock()
            .unwrap()
            .files
            .insert(unknown_mode.0, unknown_mode.1);
        let (mut state, mut t) = probed(&sim);
        state.overridden = true;
        assert!(state.restore_firmware_control(&mut t).is_err());
        assert!(state.overridden, "le chien de garde réessaiera");
        assert!(!take_ops(&sim).iter().any(|o| o.0 == CMD_WRITE_DATA));
    }

    #[test]
    fn failed_writes_keep_the_override_flag_for_the_watchdog() {
        let sim = sim_hub();
        let (mut state, mut t) = probed(&sim);
        sim.lock().unwrap().fail_writes = true;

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
        sim.lock().unwrap().fail_writes = false;
        state.restore_firmware_control(&mut t).unwrap();
        assert!(!state.overridden);
    }

    #[test]
    fn unconfirmed_pwm_write_is_reported_and_given_back_to_the_firmware() {
        let sim = sim_hub();
        let (mut state, mut t) = probed(&sim);
        sim.lock().unwrap().ignore_writes_to = Some(FILE_COOLERS_TARGET_ROTATION);
        let err = state
            .set_fan(&mut t, Some("fan_1"), FanTarget::Fixed(60))
            .unwrap_err();
        assert!(format!("{err:#}").contains("pas confirmé"), "{err:#}");
        // The mode table was never switched to FIXED and the restore succeeded.
        assert_eq!(
            sim.lock().unwrap().files[&FILE_COOLERS_TARGET_MODE],
            [0x12, 0x34, 3, 0, 1, 1, 1, 2, 1]
        );
        assert!(!state.overridden);
    }

    #[test]
    fn cooler_table_patches_only_the_value_bytes() {
        // 1-byte entries (no index byte) and 2-byte values without index.
        let mut modes = CoolerTable::parse(&[0x01, 0x02, 2, 1, 1], 1).unwrap();
        modes.set_value(1, 0).unwrap();
        assert_eq!(modes.as_bytes(), [0x01, 0x02, 2, 1, 0]);
        let mut pwm = CoolerTable::parse(&[0x01, 0x02, 2, 30, 0, 40, 0], 2).unwrap();
        pwm.set_value(0, 300).unwrap();
        assert_eq!(pwm.as_bytes(), [0x01, 0x02, 2, 0x2C, 0x01, 40, 0]);
        assert_eq!(pwm.value(1), Some(40));
        assert!(pwm.set_value(2, 50).is_err());
        assert!(CoolerTable::parse(&[0x01, 0x02], 1).is_err());
        assert!(CoolerTable::parse(&[0x01, 0x02, 0], 1).is_err());
    }

    #[test]
    fn hub_cooling_device_belongs_to_the_experimental_driver() {
        let sim = sim_hub();
        let dev = CorsairHubCoolingDevice::from_transport(
            hub_cooling_id(PID_COMMANDER_CORE_XT, "SERIAL1"),
            "Commander CORE XT".into(),
            None,
            sim_transport(&sim),
            PID_COMMANDER_CORE_XT,
        );
        let id = dev.info().id;
        assert_eq!(id, "corsair_cooling_bragi_0C2A_SERIAL1");
        // Same rule as the fan watchdog: `<driver>_<rest>` belongs to `<driver>`.
        assert!(
            id.strip_prefix(COOLING_DRIVER_NAME)
                .is_some_and(|r| r.starts_with('_'))
        );
        assert_eq!(dev.info().kind, DeviceKind::Cooler);
        assert_eq!(dev.fans().len(), 2);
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

    /// Real-hardware check (run manually with a hub connected and the experimental driver's
    /// warnings understood): probe, set one fan to 60 %, read the tables back, restore.
    #[test]
    #[ignore = "nécessite un hub Corsair Commander / iCUE LINK réel"]
    fn hardware_hub_round_trip() {
        let mut devs = CorsairHubCoolingDevice::discover_all();
        let dev = devs.first_mut().expect("aucun hub Corsair détecté");
        let fan = dev
            .fans()
            .into_iter()
            .find(|f| f.min_pct == MIN_FAN_PWM_PCT)
            .expect("aucun ventilateur identifié");
        dev.set_fan(Some(&fan.id), FanTarget::Fixed(60)).unwrap();
        dev.restore_firmware_control().unwrap();
        assert!(!dev.overridden());
    }
}
