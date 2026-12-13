use crate::features::*;
pub use crate::hidpp::{BatteryInfo, BatteryState};
use crate::hidpp::{
    HidppError, HidppTransport, TAG_POWER_OFF_TIMEOUT, TAG_POWER_SAVING_TIMEOUT,
    estimate_rated_battery_hours, read_battery_info, read_global_setting_u8,
    write_global_setting_u8, write_led_zone_raw,
};
use crate::onboard::{OnboardMemoryDesc, OnboardProfile};
use opengear_core::Rgb;
use serde::{Deserialize, Serialize};
use tracing::{debug, info};

/// `0x2121` HiRes Wheel mode byte, per Logitech's public "x2121 - HiRes Wheel" spec (v0/v1):
/// bit 0 `target` (1 = wheel reported as HID++ notifications instead of native HID, i.e. the
/// wheel stops scrolling in Windows), bit 1 `resolution`, bit 2 `invert`, bit 3 `analytics` (v1).
pub const WHEEL_MODE_TARGET_HIDPP: u8 = 0x01;
pub const WHEEL_MODE_HIRES: u8 = 0x02;
pub const WHEEL_MODE_INVERT: u8 = 0x04;
/// getWheelCapability byte 1 bit 2 (`hasInvert`).
const WHEEL_CAP_HAS_INVERT: u8 = 0x04;

/// New `0x2121` mode byte with only `flag` (resolution or invert) changed. `target` and any
/// other bit are never touched by OpenGear: it does not consume HID++ wheel notifications.
pub(crate) fn wheel_mode_with(current: u8, flag: u8, on: bool) -> u8 {
    let flag = flag & (WHEEL_MODE_HIRES | WHEEL_MODE_INVERT);
    if on { current | flag } else { current & !flag }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatteryPowerModel {
    pub capacity_mwh: f32,
    pub sensor_mw: f32,
    pub mcu_mw: f32,
    pub radio_mw: f32,
    pub total_mw: f32,
    pub estimated_hours: f32,
}

impl BatteryPowerModel {
    /// Compute remaining runtime from dynamic `battery.xml` power parameters.
    pub fn from_params(
        battery_pct: u8,
        capacity_mwh: f32,
        sensor_mw: f32,
        mcu_mw: f32,
        radio_mw: f32,
    ) -> Self {
        let total_mw = (sensor_mw + mcu_mw + radio_mw).max(0.5);
        let remaining_mwh = capacity_mwh * (battery_pct.min(100) as f32 / 100.0);
        let estimated_hours = remaining_mwh / total_mw;
        Self {
            capacity_mwh,
            sensor_mw,
            mcu_mw,
            radio_mw,
            total_mw,
            estimated_hours,
        }
    }

    /// Fallback exact G HUB power consumption model from `pro_x_wireless_mouse/battery/battery.xml` (`046D:4093`).
    pub fn for_pro_x_wireless(battery_pct: u8, report_rate_hz: u16) -> Self {
        let radio_mw = match report_rate_hz {
            0..=180 => 2.2036,
            181..=350 => 3.0738,
            351..=750 => 4.8142,
            _ => 8.2951,
        };
        Self::from_params(battery_pct, 874.0, 1.5456, 2.3064, radio_mw)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LodLevel {
    Low = 0,
    Medium = 1,
    High = 2,
}

impl LodLevel {
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Low,
            1 => Self::Medium,
            _ => Self::High,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Bas (Low)",
            Self::Medium => "Moyen (Medium)",
            Self::High => "Élevé (High)",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DpiSensorInfo {
    pub extended: bool,
    pub dpi_x: u16,
    pub dpi_y: u16,
    pub default_dpi: u16,
    pub min_dpi: u16,
    pub max_dpi: u16,
    pub step_dpi: u16,
    pub supports_independent_xy: bool,
    pub supports_lod: bool,
    pub lod: Option<LodLevel>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportRateInfo {
    pub extended: bool,
    pub current_hz: u16,
    pub supported_hz: Vec<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OnboardMode {
    Onboard,
    Host,
    Unknown(u8),
}

impl OnboardMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Onboard => "Mémoire embarquée (Onboard)",
            Self::Host => "Mode Logiciel (Host / OpenGear)",
            Self::Unknown(_) => "Inconnu",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OnboardProfilesSummary {
    pub mode: OnboardMode,
    pub profile_count: u8,
    pub button_count: u8,
    pub active_profile: u16,
    pub active_dpi_index: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseLedMode {
    Off,
    Fixed,
    Breathing,
    Cycle,
}

impl MouseLedMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Éteint",
            Self::Fixed => "Statique",
            Self::Breathing => "Respiration",
            Self::Cycle => "Cycle couleur",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LedZoneInfo {
    pub index: u8,
    pub location: String,
    pub num_effects: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartShiftInfo {
    pub enhanced: bool,
    /// `1` = débrayage libre (FreeSpin), `2` = cranté (Ratchet).
    pub wheel_mode: u8,
    pub auto_disengage: u8,
    pub torque: u8,
    pub max_torque: u8,
    pub tunable_torque: bool,
}

#[derive(Debug, Clone)]
pub struct LogitechMouseInfo {
    pub vid: u16,
    pub pid: u16,
    pub device_index: u8,
    pub name: String,
    pub proto_version: String,
    pub firmware: Vec<String>,
    pub features: Vec<FeatureEntry>,
    pub battery: Option<BatteryInfo>,
    pub dpi: Option<DpiSensorInfo>,
    pub report_rate: Option<ReportRateInfo>,
    pub onboard: Option<OnboardProfilesSummary>,
    pub onboard_desc: Option<OnboardMemoryDesc>,
    pub onboard_profiles: Vec<OnboardProfile>,
    pub angle_snapping: Option<bool>,
    pub hybrid_tracking: Option<bool>,
    pub button_swap: Option<bool>,
    /// Raw `0x2121` wheel mode byte (see [`WHEEL_MODE_HIRES`], [`WHEEL_MODE_INVERT`]).
    pub hires_wheel_mode: Option<u8>,
    /// `0x2121` getWheelCapability `hasInvert`: the wheel can invert its native HID reports.
    pub wheel_can_invert: bool,
    pub pointer_speed_raw: Option<u16>,
    pub led_zones: Vec<LedZoneInfo>,
    pub smart_shift: Option<SmartShiftInfo>,
    pub power_off_minutes: Option<u8>,
    pub power_saving_minutes: Option<u8>,
}

pub struct LogitechMouse {
    pub(crate) transport: HidppTransport,
    pub info: LogitechMouseInfo,
    pub(crate) last_frame: Vec<Rgb>,
}

impl LogitechMouse {
    /// Connect to ALL connected Logitech HID++ 2.0 mice (LIGHTSPEED, Unifying, Bolt, wired) simultaneously!
    pub fn connect_all() -> Vec<Self> {
        let mut out = Vec::new();
        for transport in HidppTransport::open_all_matching(0xFF00, Some(0x0002)) {
            if transport.proto_major == 0 {
                continue;
            }
            // Skip keyboards (classified separately by LogitechKeyboard)
            if crate::keyboard::LogitechKeyboard::is_keyboard(&transport) {
                continue;
            }
            out.push(Self::from_transport(transport));
        }
        out
    }

    /// Connect to the first Logitech LIGHTSPEED / Unifying / Wired mouse on Usage Page `0xFF00`.
    pub fn connect() -> Result<Self, HidppError> {
        Self::connect_all()
            .into_iter()
            .next()
            .ok_or(HidppError::DeviceNotFound)
    }

    pub(crate) fn from_transport(transport: HidppTransport) -> Self {
        let name = transport
            .read_device_name()
            .unwrap_or_else(|| transport.product_string.clone());
        let firmware = transport.read_firmware_versions();
        let proto_version = format!("{}.{}", transport.proto_major, transport.proto_minor);

        let mut battery = Self::read_battery_inner(&transport);
        let dpi = Self::read_dpi_inner(&transport);
        let report_rate = Self::read_report_rate_inner(&transport);
        let rr_hz = report_rate.as_ref().map(|r| r.current_hz);
        if let Some(b) = battery.as_mut()
            && let Some(pct) = b.percent
        {
            b.estimated_hours = estimate_rated_battery_hours(transport.pid, &name, pct, rr_hz);
        }
        let onboard = Self::read_onboard_inner(&transport);
        let (onboard_desc, onboard_profiles) = if onboard.is_some() {
            match OnboardProfile::read_all(&transport) {
                Ok((desc, profs)) => (Some(desc), profs),
                Err(_) => (None, Vec::new()),
            }
        } else {
            (None, Vec::new())
        };
        let angle_snapping = Self::read_angle_snapping_inner(&transport);
        let hybrid_tracking = Self::read_hybrid_tracking_inner(&transport);
        let button_swap = Self::read_button_swap_inner(&transport);
        let hires_wheel_mode = Self::read_hires_wheel_inner(&transport);
        let wheel_can_invert =
            hires_wheel_mode.is_some() && Self::read_wheel_can_invert(&transport);
        let pointer_speed_raw = Self::read_pointer_speed_inner(&transport);
        let led_zones = Self::read_led_zones_inner(&transport);
        let smart_shift = Self::read_smart_shift_inner(&transport);
        let power_off_minutes = read_global_setting_u8(&transport, TAG_POWER_OFF_TIMEOUT);
        let power_saving_minutes = read_global_setting_u8(&transport, TAG_POWER_SAVING_TIMEOUT);

        let info = LogitechMouseInfo {
            vid: transport.vid,
            pid: transport.pid,
            device_index: transport.device_index,
            name,
            proto_version,
            firmware,
            features: transport.features.clone(),
            battery,
            dpi,
            report_rate,
            onboard,
            onboard_desc,
            onboard_profiles,
            angle_snapping,
            hybrid_tracking,
            button_swap,
            hires_wheel_mode,
            wheel_can_invert,
            pointer_speed_raw,
            led_zones,
            smart_shift,
            power_off_minutes,
            power_saving_minutes,
        };

        info!(
            "Logitech HID++ connecté : {} (slot 0x{:02X}, HID++ {}, {} features)",
            info.name,
            info.device_index,
            info.proto_version,
            info.features.len()
        );

        Self {
            transport,
            info,
            last_frame: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn from_test_transport(
        transport: HidppTransport,
        led_zones: Vec<LedZoneInfo>,
    ) -> Self {
        let info = LogitechMouseInfo {
            vid: transport.vid,
            pid: transport.pid,
            device_index: transport.device_index,
            name: "Mock Logitech Mouse".into(),
            proto_version: "4.5".into(),
            firmware: Vec::new(),
            features: transport.features.clone(),
            battery: None,
            dpi: None,
            report_rate: None,
            onboard: None,
            onboard_desc: None,
            onboard_profiles: Vec::new(),
            angle_snapping: None,
            hybrid_tracking: None,
            button_swap: None,
            hires_wheel_mode: None,
            wheel_can_invert: false,
            pointer_speed_raw: None,
            led_zones,
            smart_shift: None,
            power_off_minutes: None,
            power_saving_minutes: None,
        };
        Self {
            transport,
            info,
            last_frame: Vec::new(),
        }
    }

    /// Flash an onboard hardware macro into a free flash sector and bind it to `button_idx` in `profile_idx`!
    pub fn flash_onboard_macro(
        &mut self,
        profile_idx: usize,
        button_idx: usize,
        steps: &[crate::onboard::OnboardMacroStep],
    ) -> Result<(), HidppError> {
        let desc = self
            .info
            .onboard_desc
            .clone()
            .ok_or(HidppError::UnsupportedFeature(FEAT_ONBOARD_PROFILES))?;
        // Validate the target BEFORE writing anything to flash.
        let prof = self
            .info
            .onboard_profiles
            .get(profile_idx)
            .ok_or(HidppError::Protocol(0x02, "Index profil hors limites"))?;
        if button_idx >= prof.buttons.len() {
            return Err(HidppError::Protocol(0x02, "Index bouton hors limites"));
        }
        let own_sector = prof.buttons[button_idx].referenced_macro_sector();
        let old_action = prof.buttons[button_idx];
        // Every macro sector referenced by any loaded profile (incl. G HUB's) is off-limits.
        let referenced: Vec<u16> = self
            .info
            .onboard_profiles
            .iter()
            .flat_map(|p| p.buttons.iter().chain(p.gshift_buttons.iter()))
            .filter_map(|b| b.referenced_macro_sector())
            .collect();
        let first = desc.profile_count as u16 + 1;
        let end = (desc.sector_count as u16).min(0x0100);
        let transport = &self.transport;
        let (macro_sector, replace_existing) =
            crate::onboard::pick_macro_sector(first, end, &referenced, own_sector, |s| {
                OnboardProfile::read_sector(transport, s, desc.sector_size)
                    .map(|raw| crate::onboard::is_blank(&raw))
            })?;
        let (action, previous) = OnboardProfile::write_macro_sector(
            &self.transport,
            &desc,
            macro_sector,
            steps,
            replace_existing,
            &self.backup_key(),
        )?;
        self.info.onboard_profiles[profile_idx].buttons[button_idx] = action;
        let flashed = self.write_profile_to_flash(profile_idx);
        if flashed.is_err() {
            self.info.onboard_profiles[profile_idx].buttons[button_idx] = old_action;
        }
        // Profile flash failed: the old profile still points at this sector, so put its previous
        // macro (or blank) back instead of leaving the new one behind it.
        crate::onboard::rollback_on_error(flashed, || {
            crate::onboard::restore_previous_sector(&self.transport, &desc, macro_sector, &previous)
        })?;
        // Both sectors are written and verified: an activation failure is reported, never
        // rolled back (the profile now references the macro).
        self.activate_flashed_profile(profile_idx)
    }

    /// Folder key of this mouse's flash backups (`VID_PID_<device index>_<model name>`,
    /// sanitized by the core store). Sector numbers are shared by every mouse, so backups are
    /// never pruned across devices. Stable across reboots and USB ports (no HID path in it).
    pub fn backup_key(&self) -> String {
        backup_key_for(
            self.info.vid,
            self.info.pid,
            self.info.device_index,
            &self.info.name,
        )
    }

    /// Restore a sector backup written by OpenGear before a flash
    /// (`%APPDATA%\OpenGear\backups\logitech\sec<SSSS>_*.bin`), then reload the profiles.
    pub fn restore_onboard_backup(&mut self, path: &std::path::Path) -> Result<(), HidppError> {
        let desc = self
            .info
            .onboard_desc
            .clone()
            .ok_or(HidppError::UnsupportedFeature(FEAT_ONBOARD_PROFILES))?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let sector = crate::onboard::parse_backup_sector(name)
            .ok_or_else(|| HidppError::Flash(format!("nom de sauvegarde non reconnu : {name}")))?;
        let bytes = std::fs::read(path).map_err(|e| {
            HidppError::Flash(format!("lecture de {} impossible : {e}", path.display()))
        })?;
        let backup_key = self.backup_key();
        OnboardProfile::restore_sector_backup(&self.transport, &desc, sector, &bytes, &backup_key)?;
        self.reload_onboard_profiles()
    }

    pub fn refresh_telemetry(&mut self) {
        self.info.battery = Self::read_battery_inner(&self.transport);
        if let Some(dpi) = Self::read_dpi_inner(&self.transport) {
            self.info.dpi = Some(dpi);
        }
        if let Some(rr) = Self::read_report_rate_inner(&self.transport) {
            self.info.report_rate = Some(rr);
        }
        let rr_hz = self.info.report_rate.as_ref().map(|r| r.current_hz);
        if let Some(b) = self.info.battery.as_mut()
            && let Some(pct) = b.percent
        {
            b.estimated_hours =
                estimate_rated_battery_hours(self.info.pid, &self.info.name, pct, rr_hz);
        }
        if let Some(ob) = Self::read_onboard_inner(&self.transport) {
            self.info.onboard = Some(ob);
        }
        if let Some(ss) = Self::read_smart_shift_inner(&self.transport) {
            self.info.smart_shift = Some(ss);
        }
        if let Some(mins) = read_global_setting_u8(&self.transport, TAG_POWER_OFF_TIMEOUT) {
            self.info.power_off_minutes = Some(mins);
        }
    }

    fn read_battery_inner(t: &HidppTransport) -> Option<BatteryInfo> {
        read_battery_info(t)
    }

    fn parse_dpi_list(bytes: &[u8]) -> (u16, u16, u16) {
        let mut min_dpi = u16::MAX;
        let mut max_dpi = 0u16;
        let mut step_dpi = 50u16;
        let mut i = 0;
        while i + 1 < bytes.len() {
            let v = u16::from_be_bytes([bytes[i], bytes[i + 1]]);
            if v == 0 {
                break;
            }
            if v > 0xE000 {
                step_dpi = (v - 0xE000).max(1);
            } else {
                min_dpi = min_dpi.min(v);
                max_dpi = max_dpi.max(v);
            }
            i += 2;
        }
        if min_dpi == u16::MAX {
            min_dpi = 100;
        }
        if max_dpi == 0 {
            max_dpi = 25600;
        }
        (min_dpi, max_dpi, step_dpi)
    }

    fn read_dpi_inner(t: &HidppTransport) -> Option<DpiSensorInfo> {
        // 1. Try 0x2202 Extended Adjustable DPI (HERO 2: X/Y + LOD!)
        if t.get_feature_index(FEAT_EXTENDED_ADJUSTABLE_DPI).is_some()
            && let Ok(caps) = t.request_feature(FEAT_EXTENDED_ADJUSTABLE_DPI, 0x10, &[0x00])
        {
            let has_y = caps.get(2).is_some_and(|&b| (b & 0x01) != 0);
            let has_lod = caps.get(2).is_some_and(|&b| (b & 0x02) != 0);

            let list_resp = t
                .request_feature(FEAT_EXTENDED_ADJUSTABLE_DPI, 0x20, &[0x00, 0x00])
                .unwrap_or_default();
            let (min_dpi, max_dpi, step_dpi) = if list_resp.len() >= 5 {
                Self::parse_dpi_list(&list_resp[3..])
            } else {
                (100, 32000, 50)
            };

            if let Ok(cur) = t.request_feature(FEAT_EXTENDED_ADJUSTABLE_DPI, 0x50, &[0x00]) {
                debug!("0x2202 getDpi raw: {:02X?}", cur);
                if cur.len() >= 3 {
                    // Byte 0 = sensor index, bytes 1..3 = X DPI, bytes 3..5 = Y DPI (if supported), followed by LOD
                    let dpi_x = u16::from_be_bytes([cur[1], cur[2]]);
                    let dpi_y = if has_y && cur.len() >= 5 {
                        let y = u16::from_be_bytes([cur[3], cur[4]]);
                        if y > 0 { y } else { dpi_x }
                    } else {
                        dpi_x
                    };
                    let lod_idx = if has_y { 5 } else { 3 };
                    let lod = if has_lod && cur.len() > lod_idx {
                        Some(LodLevel::from_u8(cur[lod_idx]))
                    } else {
                        None
                    };
                    return Some(DpiSensorInfo {
                        extended: true,
                        dpi_x,
                        dpi_y,
                        default_dpi: 800,
                        min_dpi,
                        max_dpi,
                        step_dpi,
                        supports_independent_xy: has_y,
                        supports_lod: has_lod,
                        lod,
                    });
                }
            }
        }

        // 2. Standard 0x2201 Adjustable DPI
        if t.get_feature_index(FEAT_ADJUSTABLE_DPI).is_some() {
            let list_resp = t
                .request_feature(FEAT_ADJUSTABLE_DPI, 0x10, &[0x00])
                .unwrap_or_default();
            let (min_dpi, max_dpi, step_dpi) = if list_resp.len() >= 3 {
                Self::parse_dpi_list(&list_resp[1..])
            } else {
                (100, 25600, 50)
            };

            let cur = t.request_feature(FEAT_ADJUSTABLE_DPI, 0x20, &[0x00]).ok()?;
            if cur.len() >= 5 {
                let dpi = u16::from_be_bytes([cur[1], cur[2]]);
                let def = u16::from_be_bytes([cur[3], cur[4]]);
                return Some(DpiSensorInfo {
                    extended: false,
                    dpi_x: dpi,
                    dpi_y: dpi,
                    default_dpi: def,
                    min_dpi,
                    max_dpi,
                    step_dpi,
                    supports_independent_xy: false,
                    supports_lod: false,
                    lod: None,
                });
            }
        }
        None
    }

    fn switch_to_host_mode_if_onboard(&mut self) -> Result<bool, HidppError> {
        if self
            .transport
            .get_feature_index(FEAT_ONBOARD_PROFILES)
            .is_none()
        {
            return Ok(false);
        }
        if matches!(
            self.info.onboard.as_ref().map(|o| o.mode),
            Some(OnboardMode::Host)
        ) {
            return Ok(false);
        }
        self.set_onboard_mode(OnboardMode::Host)?;
        Ok(true)
    }

    /// Executes a volatile RAM write and, when the mouse rejects it with one of the
    /// `onboard_refusals` error codes while in `Onboard` mode, switches `0x8100` volatile mode to
    /// `Host` (never writes flash) and retries once. Any other error is returned as is.
    fn run_host_unlocked<F>(&mut self, onboard_refusals: &[u8], mut op: F) -> Result<(), HidppError>
    where
        F: FnMut(&HidppTransport) -> Result<(), HidppError>,
    {
        match op(&self.transport) {
            Err(HidppError::Protocol(code, _))
                if onboard_refusals.contains(&code)
                    && self.switch_to_host_mode_if_onboard().unwrap_or(false) =>
            {
                op(&self.transport)
            }
            other => other,
        }
    }

    pub fn set_dpi(
        &mut self,
        dpi_x: u16,
        dpi_y: Option<u16>,
        lod: Option<LodLevel>,
    ) -> Result<(), HidppError> {
        let Some(ref info) = self.info.dpi.clone() else {
            return Err(HidppError::UnsupportedFeature(FEAT_ADJUSTABLE_DPI));
        };

        let clamped_x = snap_dpi(dpi_x, info.min_dpi, info.max_dpi, info.step_dpi);
        let clamped_y = snap_dpi(
            dpi_y.unwrap_or(clamped_x),
            info.min_dpi,
            info.max_dpi,
            info.step_dpi,
        );

        // The value is on the sensor's grid: an Invalid Argument (0x02) is a real refusal and is
        // returned, it never switches the mouse to host mode.
        self.run_host_unlocked(DPI_ONBOARD_REFUSALS, |t| {
            if info.extended {
                let x_b = clamped_x.to_be_bytes();
                let mut params = vec![0x00, x_b[0], x_b[1]];
                if info.supports_independent_xy {
                    let y_b = clamped_y.to_be_bytes();
                    params.push(y_b[0]);
                    params.push(y_b[1]);
                }
                if info.supports_lod {
                    let l = lod.or(info.lod).unwrap_or(LodLevel::Medium) as u8;
                    params.push(l);
                }
                t.request_feature(FEAT_EXTENDED_ADJUSTABLE_DPI, 0x60, &params)?;
            } else {
                let x_b = clamped_x.to_be_bytes();
                t.request_feature(FEAT_ADJUSTABLE_DPI, 0x30, &[0x00, x_b[0], x_b[1]])?;
            }
            Ok(())
        })?;

        if let Some(d) = self.info.dpi.as_mut() {
            d.dpi_x = clamped_x;
            d.dpi_y = if d.supports_independent_xy {
                clamped_y
            } else {
                clamped_x
            };
            if d.supports_lod
                && let Some(l) = lod
            {
                d.lod = Some(l);
            }
        }
        Ok(())
    }

    fn ext_rate_idx_to_hz(idx: u8) -> Option<u16> {
        match idx {
            0 => Some(125),
            1 => Some(250),
            2 => Some(500),
            3 => Some(1000),
            4 => Some(2000),
            5 => Some(4000),
            6 => Some(8000),
            _ => None,
        }
    }

    fn hz_to_ext_rate_idx(hz: u16) -> Option<u8> {
        match hz {
            125 => Some(0),
            250 => Some(1),
            500 => Some(2),
            1000 => Some(3),
            2000 => Some(4),
            4000 => Some(5),
            8000 => Some(6),
            _ => None,
        }
    }

    fn read_report_rate_inner(t: &HidppTransport) -> Option<ReportRateInfo> {
        // 1. Try 0x8061 Extended Adjustable Report Rate (up to 4K/8K Hz)
        if t.get_feature_index(FEAT_EXTENDED_REPORT_RATE).is_some() {
            let list_r = t
                .request_feature(FEAT_EXTENDED_REPORT_RATE, 0x10, &[])
                .ok()?;
            // G HUB Feature8061ExtendedAdjustableReportRate::fn1 reads mask at byte 1 (`resp[1]`).
            let flags = if list_r.len() >= 2 {
                list_r[1]
            } else {
                list_r.first().copied().unwrap_or(0)
            };
            let mut supported = Vec::new();
            for bit in 0..7u8 {
                if (flags & (1 << bit)) != 0
                    && let Some(hz) = Self::ext_rate_idx_to_hz(bit)
                {
                    supported.push(hz);
                }
            }
            let cur_r = t
                .request_feature(FEAT_EXTENDED_REPORT_RATE, 0x20, &[])
                .or_else(|_| t.request_feature(FEAT_EXTENDED_REPORT_RATE, 0x20, &[0x00]))
                .ok()?;
            let cur_hz = cur_r
                .first()
                .copied()
                .and_then(Self::ext_rate_idx_to_hz)
                .unwrap_or(1000);
            return Some(ReportRateInfo {
                extended: true,
                current_hz: cur_hz,
                supported_hz: supported,
            });
        }

        // 2. Fallback 0x8060 Adjustable Report Rate (125..1000 Hz)
        if t.get_feature_index(FEAT_REPORT_RATE).is_some() {
            let list_r = t.request_feature(FEAT_REPORT_RATE, 0x00, &[]).ok()?;
            let flags = list_r.first().copied().unwrap_or(0);
            let mut supported = Vec::new();
            for ms in [8u8, 4, 2, 1] {
                if (flags & (1 << (ms - 1))) != 0 {
                    supported.push(1000 / ms as u16);
                }
            }
            let cur_r = t.request_feature(FEAT_REPORT_RATE, 0x10, &[]).ok()?;
            let cur_ms = cur_r.first().copied().unwrap_or(1).max(1);
            return Some(ReportRateInfo {
                extended: false,
                current_hz: 1000 / cur_ms as u16,
                supported_hz: supported,
            });
        }
        None
    }

    fn write_report_rate_raw(
        t: &HidppTransport,
        extended: bool,
        hz: u16,
    ) -> Result<(), HidppError> {
        if extended {
            let idx =
                Self::hz_to_ext_rate_idx(hz).ok_or(HidppError::Protocol(0x02, "Hz invalide"))?;
            t.request_feature(FEAT_EXTENDED_REPORT_RATE, 0x30, &[idx])?;
        } else {
            let ms = match hz {
                125 => 8,
                250 => 4,
                500 => 2,
                1000 => 1,
                _ => return Err(HidppError::Protocol(0x02, "Hz non supporté par 0x8060")),
            };
            t.request_feature(FEAT_REPORT_RATE, 0x20, &[ms])?;
        }
        Ok(())
    }

    pub fn set_report_rate_hz(&mut self, hz: u16) -> Result<(), HidppError> {
        let Some(ref rr) = self.info.report_rate.clone() else {
            return Err(HidppError::UnsupportedFeature(FEAT_REPORT_RATE));
        };
        let mut res = self.run_host_unlocked(RATE_ONBOARD_REFUSALS, |t| {
            Self::write_report_rate_raw(t, rr.extended, hz)
        });
        if let Err(HidppError::Protocol(0x02 | 0x05 | 0x09, _)) = res
            && rr.extended
            && hz <= 1000
            && self.transport.get_feature_index(FEAT_REPORT_RATE).is_some()
        {
            res = self.run_host_unlocked(RATE_ONBOARD_REFUSALS, |t| {
                Self::write_report_rate_raw(t, false, hz)
            });
        }
        res?;
        if let Some(r) = self.info.report_rate.as_mut() {
            r.current_hz = hz;
        }
        Ok(())
    }

    fn read_onboard_inner(t: &HidppTransport) -> Option<OnboardProfilesSummary> {
        t.get_feature_index(FEAT_ONBOARD_PROFILES)?;
        let desc = t.request_feature(FEAT_ONBOARD_PROFILES, 0x00, &[]).ok()?;
        let profile_count = desc.get(3).copied().unwrap_or(0);
        let button_count = desc.get(5).copied().unwrap_or(0);

        let mode_r = t.request_feature(FEAT_ONBOARD_PROFILES, 0x20, &[]).ok()?;
        let mode = match mode_r.first().copied().unwrap_or(0) {
            1 => OnboardMode::Onboard,
            2 => OnboardMode::Host,
            other => OnboardMode::Unknown(other),
        };

        let prof_r = t
            .request_feature(FEAT_ONBOARD_PROFILES, 0x40, &[])
            .unwrap_or_default();
        let active_profile = if prof_r.len() >= 2 {
            u16::from_be_bytes([prof_r[0], prof_r[1]])
        } else {
            1
        };

        let dpi_idx = t
            .request_feature(FEAT_ONBOARD_PROFILES, 0xB0, &[])
            .ok()
            .and_then(|r| r.first().copied())
            .unwrap_or(0);

        Some(OnboardProfilesSummary {
            mode,
            profile_count,
            button_count,
            active_profile,
            active_dpi_index: dpi_idx,
        })
    }

    pub fn set_onboard_mode(&mut self, mode: OnboardMode) -> Result<(), HidppError> {
        let byte = match mode {
            OnboardMode::Onboard => 0x01,
            OnboardMode::Host => 0x02,
            OnboardMode::Unknown(b) => b,
        };
        self.transport
            .request_feature(FEAT_ONBOARD_PROFILES, 0x10, &[byte])?;
        if let Some(ob) = self.info.onboard.as_mut() {
            ob.mode = mode;
        }
        Ok(())
    }

    /// `0x8100` setCurrentProfile with a firmware profile address (a directory entry's sector,
    /// or a ROM address `0x01xx`), as getCurrentProfile reports it. See
    /// [`LogitechMouse::activate_profile_slot`] to select by slot.
    pub fn set_active_profile(&mut self, address: u16) -> Result<(), HidppError> {
        let b = address.to_be_bytes();
        self.transport
            .request_feature(FEAT_ONBOARD_PROFILES, 0x30, &[b[0], b[1]])?;
        if let Some(ob) = self.info.onboard.as_mut() {
            ob.active_profile = address;
        }
        Ok(())
    }

    /// Firmware address of the profile in `slot` (1-based): the sector the directory assigns
    /// to it, or the ROM profile it fell back to; `slot` itself when profiles are not loaded.
    pub fn profile_address(&self, slot: u16) -> u16 {
        self.info
            .onboard_profiles
            .iter()
            .find(|p| u16::from(p.slot_index) == slot)
            .map_or(slot, |p| p.sector_addr)
    }

    /// Slot (1-based) of the profile the firmware reports as current (an address): the slot
    /// loaded from that address (a slot that fell back to ROM `0x0101` matches it too). `None`
    /// when the current profile is none of the slots, e.g. a ROM profile no slot shows, never
    /// the raw address (`0x0101` is not "profil 257").
    pub fn active_slot(&self) -> Option<u16> {
        let ob = self.info.onboard.as_ref()?;
        let addr = ob.active_profile;
        if let Some(p) = self
            .info
            .onboard_profiles
            .iter()
            .find(|p| p.sector_addr == addr)
        {
            return Some(u16::from(p.slot_index));
        }
        // Profiles not loaded: same identity rule as `profile_address`.
        (self.info.onboard_profiles.is_empty() && (1..=u16::from(ob.profile_count)).contains(&addr))
            .then_some(addr)
    }

    /// Make the profile in `slot` (1-based) current, through its directory address.
    pub fn activate_profile_slot(&mut self, slot: u16) -> Result<(), HidppError> {
        self.set_active_profile(self.profile_address(slot))
    }

    pub fn set_active_dpi_stage(&mut self, stage_0based: u8) -> Result<(), HidppError> {
        self.transport
            .request_feature(FEAT_ONBOARD_PROFILES, 0xC0, &[stage_0based])?;
        if let Some(ob) = self.info.onboard.as_mut() {
            ob.active_dpi_index = stage_0based;
        }
        Ok(())
    }

    /// Reload all onboard profiles directly from mouse flash / ROM (`0x8100`).
    pub fn reload_onboard_profiles(&mut self) -> Result<(), HidppError> {
        let (desc, profs) = OnboardProfile::read_all(&self.transport)?;
        self.info.onboard_desc = Some(desc);
        self.info.onboard_profiles = profs;
        Ok(())
    }

    /// Flash an edited onboard profile into the mouse flash memory with CRC-16 CCITT + read-back
    /// verify, then make it current so the firmware applies it.
    pub fn flash_onboard_profile(&mut self, profile_idx_0based: usize) -> Result<(), HidppError> {
        self.write_profile_to_flash(profile_idx_0based)?;
        self.activate_flashed_profile(profile_idx_0based)
    }

    /// Flash an edited onboard profile (backup, write, verify, rollback), without activating it.
    fn write_profile_to_flash(&mut self, profile_idx_0based: usize) -> Result<(), HidppError> {
        let desc = self
            .info
            .onboard_desc
            .clone()
            .ok_or(HidppError::UnsupportedFeature(FEAT_ONBOARD_PROFILES))?;
        if profile_idx_0based >= self.info.onboard_profiles.len() {
            return Err(HidppError::Protocol(0x02, "Index profil hors limites"));
        }
        let enabled_flags: Vec<bool> = self
            .info
            .onboard_profiles
            .iter()
            .map(|p| p.enabled)
            .collect();
        let backup_key = self.backup_key();
        self.info.onboard_profiles[profile_idx_0based].flash_to_mouse(
            &self.transport,
            &desc,
            &enabled_flags,
            &backup_key,
        )
    }

    /// Re-select a just-flashed profile so the firmware reloads it. A failure is reported: the
    /// flash itself is written and verified, only its activation is missing.
    fn activate_flashed_profile(&mut self, profile_idx_0based: usize) -> Result<(), HidppError> {
        let slot = u16::from(self.info.onboard_profiles[profile_idx_0based].slot_index);
        let res = self.activate_profile_slot(slot);
        self.refresh_telemetry();
        res.map_err(|e| {
            HidppError::Flash(format!(
                "profil #{slot} flashé et vérifié, mais son activation a échoué : {e}"
            ))
        })
    }

    fn read_angle_snapping_inner(t: &HidppTransport) -> Option<bool> {
        let r = t.request_feature(FEAT_ANGLE_SNAPPING, 0x00, &[]).ok()?;
        Some(r.first().copied().unwrap_or(0) != 0)
    }

    pub fn set_angle_snapping(&mut self, enabled: bool) -> Result<(), HidppError> {
        self.transport
            .request_feature(FEAT_ANGLE_SNAPPING, 0x10, &[u8::from(enabled)])?;
        self.info.angle_snapping = Some(enabled);
        Ok(())
    }

    fn read_led_zones_inner(t: &HidppTransport) -> Vec<LedZoneInfo> {
        let mut zones = Vec::new();
        if t.get_feature_index(FEAT_COLOR_LED_EFFECTS).is_some() {
            if let Ok(info_r) = t.request_feature(FEAT_COLOR_LED_EFFECTS, 0x00, &[]) {
                let count = info_r.first().copied().unwrap_or(0).min(8);
                for z in 0..count {
                    if let Ok(zr) = t.request_feature(FEAT_COLOR_LED_EFFECTS, 0x10, &[z]) {
                        let loc_id = u16::from_be_bytes([
                            zr.get(1).copied().unwrap_or(0),
                            zr.get(2).copied().unwrap_or(0),
                        ]);
                        let loc = match loc_id {
                            1 => "Primaire",
                            2 => "Logo G",
                            3 => "Côté gauche",
                            4 => "Côté droit",
                            5 => "Combiné",
                            _ => "Zone LED",
                        };
                        zones.push(LedZoneInfo {
                            index: z,
                            location: loc.to_string(),
                            num_effects: zr.get(3).copied().unwrap_or(0),
                        });
                    }
                }
            }
        } else if t.get_feature_index(FEAT_RGB_EFFECTS).is_some()
            && let Ok(info_r) = t.request_feature(FEAT_RGB_EFFECTS, 0x00, &[])
        {
            let count = info_r.first().copied().unwrap_or(0).clamp(1, 8);
            for z in 0..count {
                zones.push(LedZoneInfo {
                    index: z,
                    location: if count == 1 {
                        "Zone RGB".to_string()
                    } else {
                        format!("Zone RGB {}", z + 1)
                    },
                    num_effects: 4,
                });
            }
        }
        zones
    }

    /// Set Color LED effect on a zone via `0x8070` (`fn 0x30`) or fallback `0x8071` (`fn 0x10`).
    pub fn set_led_zone(
        &mut self,
        zone_idx: u8,
        mode: MouseLedMode,
        color: Rgb,
        speed_ms: u16,
    ) -> Result<(), HidppError> {
        let sp = speed_ms.to_be_bytes();
        let params: Vec<u8> = match mode {
            MouseLedMode::Off => vec![zone_idx, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            MouseLedMode::Fixed => vec![
                zone_idx, 0x01, color.r, color.g, color.b, 0, 0, 0, 0, 0, 0, 0,
            ],
            MouseLedMode::Cycle => vec![zone_idx, 0x03, 0, 0, 0, 0, 0, sp[0], sp[1], 100, 0, 0],
            MouseLedMode::Breathing => vec![
                zone_idx, 0x0A, color.r, color.g, color.b, sp[0], sp[1], 0x01, 100, 0, 0, 0,
            ],
        };
        if self
            .transport
            .get_feature_index(FEAT_COLOR_LED_EFFECTS)
            .is_some()
            || self.transport.get_feature_index(FEAT_RGB_EFFECTS).is_some()
        {
            return write_led_zone_raw(&self.transport, true, &params);
        }
        Err(HidppError::UnsupportedFeature(FEAT_COLOR_LED_EFFECTS))
    }

    fn read_smart_shift_inner(t: &HidppTransport) -> Option<SmartShiftInfo> {
        if t.get_feature_index(FEAT_SMART_SHIFT_ENHANCED).is_some() {
            let caps = t
                .request_feature(FEAT_SMART_SHIFT_ENHANCED, 0x00, &[])
                .ok()?;
            let tunable_torque = caps.first().is_some_and(|&f| (f & 0x01) != 0);
            let max_torque = caps.get(3).copied().unwrap_or(100).max(1);
            let cur = t
                .request_feature(FEAT_SMART_SHIFT_ENHANCED, 0x10, &[])
                .ok()?;
            return Some(SmartShiftInfo {
                enhanced: true,
                wheel_mode: cur.first().copied().unwrap_or(2),
                auto_disengage: cur.get(1).copied().unwrap_or(0xFF),
                torque: cur.get(2).copied().unwrap_or(50),
                max_torque,
                tunable_torque,
            });
        }
        if t.get_feature_index(FEAT_SMART_SHIFT).is_some() {
            let cur = t.request_feature(FEAT_SMART_SHIFT, 0x00, &[]).ok()?;
            return Some(SmartShiftInfo {
                enhanced: false,
                wheel_mode: cur.first().copied().unwrap_or(2),
                auto_disengage: cur.get(1).copied().unwrap_or(0xFF),
                torque: 50,
                max_torque: 100,
                tunable_torque: false,
            });
        }
        None
    }

    /// Configure SmartShift wheel mode (`1=FreeSpin`, `2=Ratchet`), auto-disengage threshold & tunable torque.
    pub fn set_smart_shift(
        &mut self,
        wheel_mode: u8,
        auto_disengage: u8,
        torque: Option<u8>,
    ) -> Result<(), HidppError> {
        let Some(ref ss) = self.info.smart_shift.clone() else {
            return Err(HidppError::UnsupportedFeature(FEAT_SMART_SHIFT));
        };
        let tq = torque.unwrap_or(ss.torque).min(ss.max_torque);
        if ss.enhanced {
            self.transport.request_feature(
                FEAT_SMART_SHIFT_ENHANCED,
                0x20,
                &[wheel_mode, auto_disengage, tq],
            )?;
        } else {
            self.transport.request_feature(
                FEAT_SMART_SHIFT,
                0x10,
                &[wheel_mode, auto_disengage],
            )?;
        }
        if let Some(cur) = self.info.smart_shift.as_mut() {
            cur.wheel_mode = wheel_mode;
            cur.auto_disengage = auto_disengage;
            cur.torque = tq;
        }
        Ok(())
    }

    /// Set wireless auto-sleep / power-off timer in minutes (`0 = Never`) via `0x8103`.
    pub fn set_power_off_minutes(&mut self, minutes: u8) -> Result<(), HidppError> {
        write_global_setting_u8(&self.transport, TAG_POWER_OFF_TIMEOUT, minutes)?;
        self.info.power_off_minutes = Some(minutes);
        Ok(())
    }

    /// Set wireless power-saving timeout in minutes (`0 = Never`) via `0x8103` tag `0x0001`.
    pub fn set_power_saving_minutes(&mut self, minutes: u8) -> Result<(), HidppError> {
        write_global_setting_u8(&self.transport, TAG_POWER_SAVING_TIMEOUT, minutes)?;
        self.info.power_saving_minutes = Some(minutes);
        Ok(())
    }

    fn read_hybrid_tracking_inner(t: &HidppTransport) -> Option<bool> {
        let r = t.request_feature(FEAT_HYBRID_TRACKING, 0x00, &[]).ok()?;
        Some(r.first().copied().unwrap_or(0) != 0)
    }

    /// Toggle BHOT (Hybrid Optical-Mechanical Switch power-saving engine) via `0x2400` `fn 1`.
    pub fn set_hybrid_tracking(&mut self, enabled: bool) -> Result<(), HidppError> {
        self.transport
            .request_feature(FEAT_HYBRID_TRACKING, 0x10, &[u8::from(enabled)])?;
        self.info.hybrid_tracking = Some(enabled);
        Ok(())
    }

    fn read_button_swap_inner(t: &HidppTransport) -> Option<bool> {
        let r = t.request_feature(FEAT_BUTTON_SWAP_CANCEL, 0x00, &[]).ok()?;
        Some(r.first().copied().unwrap_or(0) != 0)
    }

    /// Swap primary left/right mouse buttons via `0x2005` `fn 1`.
    pub fn set_button_swap(&mut self, swapped: bool) -> Result<(), HidppError> {
        self.transport
            .request_feature(FEAT_BUTTON_SWAP_CANCEL, 0x10, &[u8::from(swapped)])?;
        self.info.button_swap = Some(swapped);
        Ok(())
    }

    /// `0x2121` getWheelMode (`fn 1`): the raw wheel mode byte.
    fn read_hires_wheel_inner(t: &HidppTransport) -> Option<u8> {
        let r = t.request_feature(FEAT_HIRES_WHEEL, 0x10, &[]).ok()?;
        r.first().copied()
    }

    /// `0x2121` getWheelCapability (`fn 0`): byte 1 bit 2 is `hasInvert`.
    fn read_wheel_can_invert(t: &HidppTransport) -> bool {
        t.request_feature(FEAT_HIRES_WHEEL, 0x00, &[])
            .ok()
            .and_then(|r| r.get(1).copied())
            .is_some_and(|caps| caps & WHEEL_CAP_HAS_INVERT != 0)
    }

    /// Switch the `0x2121` wheel between low and high resolution.
    pub fn set_hires_wheel_resolution(&mut self, hires: bool) -> Result<(), HidppError> {
        self.update_wheel_mode(WHEEL_MODE_HIRES, hires)
    }

    /// Invert the natively reported (HID) wheel direction via `0x2121`.
    pub fn set_wheel_invert(&mut self, inverted: bool) -> Result<(), HidppError> {
        if !self.info.wheel_can_invert {
            return Err(HidppError::UnsupportedFeature(FEAT_HIRES_WHEEL));
        }
        self.update_wheel_mode(WHEEL_MODE_INVERT, inverted)
    }

    /// Read-modify-write of the `0x2121` mode byte: only `flag` changes, every other bit
    /// (notably `target`, which diverts the wheel away from Windows, and v1 `analytics`)
    /// is written back exactly as the device reported it. No write without a fresh read.
    fn update_wheel_mode(&mut self, flag: u8, on: bool) -> Result<(), HidppError> {
        let current = Self::read_hires_wheel_inner(&self.transport)
            .ok_or(HidppError::UnsupportedFeature(FEAT_HIRES_WHEEL))?;
        let next = wheel_mode_with(current, flag, on);
        if next != current {
            self.transport
                .request_feature(FEAT_HIRES_WHEEL, 0x20, &[next])?;
        }
        self.info.hires_wheel_mode = Some(next);
        Ok(())
    }

    fn read_pointer_speed_inner(t: &HidppTransport) -> Option<u16> {
        let r = t.request_feature(FEAT_POINTER_SPEED, 0x00, &[]).ok()?;
        if r.len() >= 2 {
            Some(u16::from_be_bytes([r[0], r[1]]))
        } else {
            None
        }
    }

    /// Set `0x2205` Pointer Motion Scaling (`50..=200%`, encoded as 8.8 fixed point where `256 = 100%`).
    pub fn set_pointer_speed_pct(&mut self, pct: u16) -> Result<(), HidppError> {
        let clamped = pct.clamp(50, 200);
        let raw = ((u32::from(clamped) * 256) / 100) as u16;
        let b = raw.to_be_bytes();
        self.transport
            .request_feature(FEAT_POINTER_SPEED, 0x10, &[b[0], b[1]])?;
        self.info.pointer_speed_raw = Some(raw);
        Ok(())
    }
}

/// Error codes a mouse in onboard mode uses to refuse a DPI write (Logitech internal error,
/// unsupported). Invalid Argument is not one: the value itself is wrong.
const DPI_ONBOARD_REFUSALS: &[u8] = &[0x05, 0x09];
/// Same for report-rate writes: some mice answer Invalid Argument (0x02) in onboard mode.
const RATE_ONBOARD_REFUSALS: &[u8] = &[0x02, 0x05, 0x09];

/// `dpi` clamped to `min..=max` and rounded to the nearest value of the sensor grid
/// `min + k * step` (never above `max`).
pub(crate) fn snap_dpi(dpi: u16, min: u16, max: u16, step: u16) -> u16 {
    let (min32, max32, step32) = (
        u32::from(min),
        u32::from(max.max(min)),
        u32::from(step.max(1)),
    );
    let v = u32::from(dpi).clamp(min32, max32);
    let mut r = min32 + (v - min32 + step32 / 2) / step32 * step32;
    while r > max32 {
        r -= step32;
    }
    r as u16
}

/// See [`LogitechMouse::backup_key`].
pub(crate) fn backup_key_for(vid: u16, pid: u16, device_index: u8, name: &str) -> String {
    opengear_core::backup_device_key(&format!("{vid:04X}_{pid:04X}_{device_index:02X}_{name}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hidpp::HidIo;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    #[test]
    fn backup_key_separates_mice_and_cannot_escape_the_store() {
        let a = backup_key_for(0x046D, 0xC547, 1, "G502 X PLUS");
        let b = backup_key_for(0x046D, 0xC547, 2, "PRO X SUPERLIGHT");
        assert_ne!(a, b);
        assert_eq!(a, "046D_C547_01_G502_X_PLUS");
        let evil = backup_key_for(0x046D, 0xC547, 1, "..\\..\\Windows");
        assert!(!evil.contains(['.', '\\', '/', ':']), "{evil}");
    }

    struct ScriptedHid {
        writes: Mutex<Vec<Vec<u8>>>,
        reads: Mutex<VecDeque<Vec<u8>>>,
    }

    impl ScriptedHid {
        fn new(responses: Vec<Vec<u8>>) -> Self {
            Self {
                writes: Mutex::new(Vec::new()),
                reads: Mutex::new(responses.into()),
            }
        }
    }

    impl HidIo for ScriptedHid {
        fn write(&self, data: &[u8]) -> Result<usize, hidapi::HidError> {
            self.writes.lock().unwrap().push(data.to_vec());
            Ok(data.len())
        }
        fn read_timeout(
            &self,
            buf: &mut [u8],
            _timeout_ms: i32,
        ) -> Result<usize, hidapi::HidError> {
            match self.reads.lock().unwrap().pop_front() {
                Some(r) => {
                    let n = r.len().min(buf.len());
                    buf[..n].copy_from_slice(&r[..n]);
                    Ok(n)
                }
                None => Ok(0),
            }
        }
    }

    fn resp(feat_idx: u8, sw: u8, payload: &[u8]) -> Vec<u8> {
        let mut r = vec![0x11, 0xFF, feat_idx, sw];
        r.extend_from_slice(payload);
        r.resize(20, 0);
        r
    }

    #[test]
    fn battery_1004_slow_charging_vs_almost_full() {
        let io = ScriptedHid::new(vec![
            resp(1, 0x10 | 0x0A, &[92, 0, 2]),
            resp(1, 0x10 | 0x0A, &[55, 0, 4]),
        ]);
        let mut t = HidppTransport::from_io(Box::new(io), 0xFF, true);
        t.features = vec![FeatureEntry {
            index: 1,
            id: FEAT_UNIFIED_BATTERY,
            flags: 0,
            version: 0,
            name: "Unified Battery".into(),
        }];
        let almost = LogitechMouse::read_battery_inner(&t).unwrap();
        assert_eq!(almost.percent, Some(92));
        assert_eq!(almost.state, BatteryState::AlmostFull);

        let slow = LogitechMouse::read_battery_inner(&t).unwrap();
        assert_eq!(slow.percent, Some(55));
        assert_eq!(slow.state, BatteryState::SlowCharging);
    }

    #[test]
    fn dpi_2202_lod_without_independent_xy_and_fallback_to_2201() {
        // Case 1: 0x2202 with has_lod=true, has_y=false -> LOD at byte 3
        let mut caps = [0u8; 16];
        caps[2] = 0x02; // has_lod only
        let io = ScriptedHid::new(vec![
            resp(1, 0x1A, &caps),
            resp(1, 0x2A, &[0, 0, 0, 0x03, 0x20, 0x0C, 0x80]), // min 800..3200
            resp(1, 0x5A, &[0x00, 0x06, 0x40, 0x02]),          // 1600 DPI, LOD=High(2) at byte 3
        ]);
        let mut t = HidppTransport::from_io(Box::new(io), 0xFF, true);
        t.features = vec![FeatureEntry {
            index: 1,
            id: FEAT_EXTENDED_ADJUSTABLE_DPI,
            flags: 0,
            version: 0,
            name: "Ext DPI".into(),
        }];
        let dpi = LogitechMouse::read_dpi_inner(&t).unwrap();
        assert!(dpi.extended);
        assert_eq!(dpi.dpi_x, 1600);
        assert_eq!(dpi.dpi_y, 1600);
        assert_eq!(dpi.lod, Some(LodLevel::High));

        // Case 2: 0x2202 error response -> falls back cleanly to 0x2201
        let err_2202 = vec![0x11, 0xFF, 0xFF, 0x01, 0x1A, 0x05]; // HID++ 2.0 error
        let io2 = ScriptedHid::new(vec![
            err_2202,
            resp(2, 0x1A, &[0, 0x03, 0x20]),
            resp(2, 0x2A, &[0, 0x06, 0x40, 0x03, 0x20]), // 1600 DPI, default 800
        ]);
        let mut t2 = HidppTransport::from_io(Box::new(io2), 0xFF, true);
        t2.features = vec![
            FeatureEntry {
                index: 1,
                id: FEAT_EXTENDED_ADJUSTABLE_DPI,
                flags: 0,
                version: 0,
                name: "Ext DPI".into(),
            },
            FeatureEntry {
                index: 2,
                id: FEAT_ADJUSTABLE_DPI,
                flags: 0,
                version: 0,
                name: "DPI".into(),
            },
        ];
        let dpi2 = LogitechMouse::read_dpi_inner(&t2).unwrap();
        assert!(!dpi2.extended);
        assert_eq!(dpi2.dpi_x, 1600);
        assert_eq!(dpi2.default_dpi, 800);
    }

    #[test]
    fn report_rate_switches_to_host_mode_when_onboard_rejects_write() {
        let mut t = HidppTransport::from_io(
            Box::new(ScriptedHid::new(vec![
                // 1. 0x8060 fn 2 (sw 0xA -> 0x2A) returns HID++ 2.0 error 0x02 (Invalid Argument)
                vec![0x11, 0xFF, 0xFF, 0x01, 0x2A, 0x02],
                // 2. 0x8100 fn 1 (sw 0xA -> 0x1A) succeeds setting Host mode [0x02]
                resp(2, 0x1A, &[]),
                // 3. Retry 0x8060 fn 2 succeeds
                resp(1, 0x2A, &[]),
            ])),
            0xFF,
            true,
        );
        t.features = vec![
            FeatureEntry {
                index: 1,
                id: FEAT_REPORT_RATE,
                flags: 0,
                version: 0,
                name: "ReportRate".into(),
            },
            FeatureEntry {
                index: 2,
                id: FEAT_ONBOARD_PROFILES,
                flags: 0,
                version: 0,
                name: "OnboardProfiles".into(),
            },
        ];

        let mut mouse = LogitechMouse {
            transport: t,
            info: LogitechMouseInfo {
                vid: 0x046D,
                pid: 0x4093,
                device_index: 0x02,
                name: "PRO X Wireless".into(),
                proto_version: "4.5".into(),
                firmware: vec![],
                features: vec![],
                battery: None,
                dpi: None,
                report_rate: Some(ReportRateInfo {
                    extended: false,
                    current_hz: 1000,
                    supported_hz: vec![125, 250, 500, 1000],
                }),
                onboard: Some(OnboardProfilesSummary {
                    mode: OnboardMode::Onboard,
                    profile_count: 5,
                    button_count: 5,
                    active_profile: 1,
                    active_dpi_index: 0,
                }),
                onboard_desc: None,
                onboard_profiles: vec![],
                angle_snapping: None,
                hybrid_tracking: None,
                button_swap: None,
                hires_wheel_mode: None,
                wheel_can_invert: false,
                pointer_speed_raw: None,
                led_zones: vec![],
                smart_shift: None,
                power_off_minutes: None,
                power_saving_minutes: None,
            },
            last_frame: vec![],
        };

        mouse.set_report_rate_hz(500).unwrap();
        assert_eq!(mouse.info.onboard.as_ref().unwrap().mode, OnboardMode::Host);
        assert_eq!(mouse.info.report_rate.as_ref().unwrap().current_hz, 500);
    }

    #[test]
    fn dpi_snaps_to_the_sensor_grid() {
        assert_eq!(snap_dpi(1625, 100, 25_600, 50), 1650);
        assert_eq!(snap_dpi(1624, 100, 25_600, 50), 1600);
        assert_eq!(snap_dpi(30_000, 100, 25_600, 50), 25_600);
        assert_eq!(snap_dpi(50, 100, 25_600, 50), 100);
        assert_eq!(
            snap_dpi(25_590, 100, 25_590, 50),
            25_550,
            "max off the grid"
        );
        assert_eq!(snap_dpi(777, 100, 25_600, 0), 777, "no step advertised");
    }

    #[test]
    fn dpi_invalid_argument_is_returned_without_switching_to_host_mode() {
        let mut t = HidppTransport::from_io(
            Box::new(ScriptedHid::new(vec![
                // 0x2201 fn 3 (sw 0xA -> 0x3A) refused: Invalid Argument
                vec![0x11, 0xFF, 0xFF, 0x01, 0x3A, 0x02],
                // What a host-mode fallback would get: setMode OK, then the retry OK.
                resp(2, 0x1A, &[]),
                resp(1, 0x3A, &[]),
            ])),
            0xFF,
            true,
        );
        t.features = vec![
            FeatureEntry {
                index: 1,
                id: FEAT_ADJUSTABLE_DPI,
                flags: 0,
                version: 0,
                name: "AdjustableDpi".into(),
            },
            FeatureEntry {
                index: 2,
                id: FEAT_ONBOARD_PROFILES,
                flags: 0,
                version: 0,
                name: "OnboardProfiles".into(),
            },
        ];
        let mut mouse = LogitechMouse::from_test_transport(t, Vec::new());
        mouse.info.dpi = Some(DpiSensorInfo {
            extended: false,
            dpi_x: 800,
            dpi_y: 800,
            default_dpi: 800,
            min_dpi: 100,
            max_dpi: 25_600,
            step_dpi: 50,
            supports_independent_xy: false,
            supports_lod: false,
            lod: None,
        });
        mouse.info.onboard = Some(OnboardProfilesSummary {
            mode: OnboardMode::Onboard,
            profile_count: 5,
            button_count: 5,
            active_profile: 1,
            active_dpi_index: 0,
        });
        assert!(mouse.set_dpi(1600, None, None).is_err());
        assert_eq!(
            mouse.info.onboard.as_ref().unwrap().mode,
            OnboardMode::Onboard
        );
        assert_eq!(mouse.info.dpi.as_ref().unwrap().dpi_x, 800);
    }

    #[test]
    fn extended_report_rate_reads_flags_at_byte1_with_nonzero_byte0() {
        let mut t = HidppTransport::from_io(
            Box::new(ScriptedHid::new(vec![
                // 0x8061 fn 1 (sw 0xA -> 0x1A): nonzero resp[0], mask in resp[1] = 0x2F (125..1000 + 4000 Hz)
                resp(1, 0x1A, &[0x07, 0x2F, 0x00]),
                // 0x8061 fn 2 with &[] rejects with 0x02 so reader falls back to &[0x00]
                vec![0x11, 0xFF, 0xFF, 0x01, 0x2A, 0x02],
                // 0x8061 fn 2 with &[0x00]: 4000 Hz (idx 5)
                resp(1, 0x2A, &[0x05, 0x00, 0x00]),
            ])),
            0xFF,
            true,
        );
        t.features = vec![FeatureEntry {
            index: 1,
            id: FEAT_EXTENDED_REPORT_RATE,
            flags: 0,
            version: 0,
            name: "ExtReportRate".into(),
        }];
        let rr = LogitechMouse::read_report_rate_inner(&t).unwrap();
        assert!(rr.extended);
        assert_eq!(rr.current_hz, 4000);
        assert_eq!(rr.supported_hz, vec![125, 250, 500, 1000, 4000]);
    }

    #[test]
    fn hybrid_tracking_button_swap_hires_and_pointer_speed_wire_cmds() {
        let mut t = HidppTransport::from_io(
            Box::new(ScriptedHid::new(vec![
                resp(1, 0x1A, &[]),
                resp(2, 0x1A, &[]),
                // 0x2121 getWheelMode: target=1 (diverted by someone else), low-res
                resp(3, 0x1A, &[0x01]),
                resp(3, 0x2A, &[0x03]),
                resp(4, 0x1A, &[]),
            ])),
            0xFF,
            true,
        );
        t.features = vec![
            FeatureEntry {
                index: 1,
                id: FEAT_HYBRID_TRACKING,
                flags: 0,
                version: 0,
                name: "BHOT".into(),
            },
            FeatureEntry {
                index: 2,
                id: FEAT_BUTTON_SWAP_CANCEL,
                flags: 0,
                version: 0,
                name: "Swap".into(),
            },
            FeatureEntry {
                index: 3,
                id: FEAT_HIRES_WHEEL,
                flags: 0,
                version: 0,
                name: "HiRes".into(),
            },
            FeatureEntry {
                index: 4,
                id: FEAT_POINTER_SPEED,
                flags: 0,
                version: 0,
                name: "Speed".into(),
            },
        ];
        let mut mouse = LogitechMouse::from_test_transport(t, vec![]);
        mouse.set_hybrid_tracking(true).unwrap();
        mouse.set_button_swap(true).unwrap();
        mouse.set_hires_wheel_resolution(true).unwrap();
        mouse.set_pointer_speed_pct(150).unwrap();
        assert_eq!(mouse.info.hybrid_tracking, Some(true));
        assert_eq!(mouse.info.button_swap, Some(true));
        assert_eq!(mouse.info.hires_wheel_mode, Some(0x03));
        assert_eq!(mouse.info.pointer_speed_raw, Some(384));
    }

    /// Records every frame written and answers from a script.
    struct RecordingHid {
        writes: std::sync::Arc<Mutex<Vec<Vec<u8>>>>,
        reads: Mutex<VecDeque<Vec<u8>>>,
    }

    impl HidIo for RecordingHid {
        fn write(&self, data: &[u8]) -> Result<usize, hidapi::HidError> {
            self.writes.lock().unwrap().push(data.to_vec());
            Ok(data.len())
        }
        fn read_timeout(
            &self,
            buf: &mut [u8],
            _timeout_ms: i32,
        ) -> Result<usize, hidapi::HidError> {
            match self.reads.lock().unwrap().pop_front() {
                Some(r) => {
                    let n = r.len().min(buf.len());
                    buf[..n].copy_from_slice(&r[..n]);
                    Ok(n)
                }
                None => Ok(0),
            }
        }
    }

    fn wheel_mouse(
        reads: Vec<Vec<u8>>,
        can_invert: bool,
    ) -> (LogitechMouse, std::sync::Arc<Mutex<Vec<Vec<u8>>>>) {
        let writes = std::sync::Arc::new(Mutex::new(Vec::new()));
        let io = RecordingHid {
            writes: writes.clone(),
            reads: Mutex::new(reads.into()),
        };
        let mut t = HidppTransport::from_io(Box::new(io), 0xFF, true);
        t.features = vec![FeatureEntry {
            index: 5,
            id: FEAT_HIRES_WHEEL,
            flags: 0,
            version: 1,
            name: "HiResWheel".into(),
        }];
        let mut mouse = LogitechMouse::from_test_transport(t, vec![]);
        mouse.info.wheel_can_invert = can_invert;
        (mouse, writes)
    }

    #[test]
    fn wheel_mode_bits_follow_public_x2121_spec() {
        assert_eq!(WHEEL_MODE_TARGET_HIDPP, 0x01);
        assert_eq!(WHEEL_MODE_HIRES, 0x02);
        assert_eq!(WHEEL_MODE_INVERT, 0x04);
        // Only resolution / invert can ever be changed; target (bit 0) and analytics
        // (bit 3) are preserved.
        assert_eq!(wheel_mode_with(0x09, WHEEL_MODE_INVERT, true), 0x0D);
        assert_eq!(wheel_mode_with(0x0F, WHEEL_MODE_HIRES, false), 0x0D);
        assert_eq!(wheel_mode_with(0x00, WHEEL_MODE_TARGET_HIDPP, true), 0x00);
        assert_eq!(wheel_mode_with(0x01, WHEEL_MODE_TARGET_HIDPP, false), 0x01);
    }

    #[test]
    fn wheel_invert_frame_sets_bit2_and_keeps_native_hid_target() {
        let (mut mouse, writes) = wheel_mouse(
            vec![
                // getWheelMode -> hi-res, HID target
                resp(5, 0x1A, &[0x02]),
                // setWheelMode echo
                resp(5, 0x2A, &[0x06]),
            ],
            true,
        );
        mouse.set_wheel_invert(true).unwrap();
        let w = writes.lock().unwrap();
        assert_eq!(w.len(), 2);
        // getWheelMode request: long report, feature index 5, fn 1 | sw id
        assert_eq!(&w[0][..4], &[0x11, 0xFF, 0x05, 0x1A]);
        // setWheelMode: fn 2, mode byte 0x06 = hi-res + invert, target bit 0 stays 0
        assert_eq!(&w[1][..5], &[0x11, 0xFF, 0x05, 0x2A, 0x06]);
        assert_eq!(w[1][4] & WHEEL_MODE_TARGET_HIDPP, 0);
        assert_eq!(mouse.info.hires_wheel_mode, Some(0x06));
    }

    #[test]
    fn wheel_resolution_off_preserves_other_bits() {
        let (mut mouse, writes) =
            wheel_mouse(vec![resp(5, 0x1A, &[0x0E]), resp(5, 0x2A, &[0x0C])], true);
        mouse.set_hires_wheel_resolution(false).unwrap();
        let w = writes.lock().unwrap();
        assert_eq!(&w[1][..5], &[0x11, 0xFF, 0x05, 0x2A, 0x0C]);
    }

    #[test]
    fn wheel_write_is_skipped_without_fresh_read_or_invert_capability() {
        // getWheelMode answers nothing: no setWheelMode may be sent.
        let (mut mouse, writes) = wheel_mouse(vec![], true);
        assert!(mouse.set_hires_wheel_resolution(true).is_err());
        assert!(writes.lock().unwrap().iter().all(|f| f[3] & 0xF0 != 0x20));
        // Device without hasInvert: invert is refused before any I/O.
        let (mut mouse, writes) = wheel_mouse(vec![], false);
        assert!(mouse.set_wheel_invert(true).is_err());
        assert!(writes.lock().unwrap().is_empty());
        // Already in the requested state: no write.
        let (mut mouse, writes) = wheel_mouse(vec![resp(5, 0x1A, &[0x02])], true);
        mouse.set_hires_wheel_resolution(true).unwrap();
        assert_eq!(writes.lock().unwrap().len(), 1);
    }
}
