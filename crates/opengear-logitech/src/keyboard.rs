use crate::features::*;
use crate::hidpp::{
    BatteryInfo, HidppError, HidppTransport, TAG_POWER_OFF_TIMEOUT, TAG_POWER_SAVING_TIMEOUT,
    estimate_rated_battery_hours, read_battery_info, read_global_setting_u8,
    write_global_setting_u8,
};
use opengear_core::Rgb;
use serde::{Deserialize, Serialize};
use tracing::info;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeyboardRgbMode {
    Off,
    Fixed,
    Breathing,
    Cycle,
    Wave,
}

/// Version of a feature as reported by the device's feature table (0 if unknown).
fn feature_version(t: &HidppTransport, id: u16) -> u8 {
    t.features
        .iter()
        .find(|f| f.id == id)
        .map_or(0, |f| f.version)
}

// `0x1982` Backlight, per Logitech's public "x1982 - Backlight" spec (v2 and v3).
// getBacklightConfig (fn 0): byte 0 bit 0 `bcklEn`; byte 1 options (bit 0 wow, bit 1 crown,
// bit 2 pwrSave, bits 3..4 bcklMode in v3); byte 2 option support bits (bit 3 autoMode_s,
// bit 5 permManualMode_s, v3); bytes 3..4 effect list; v3 adds byte 5 level (0..=7) and
// three 16-bit little-endian durations in bytes 6..=11 (valid range 0x0001..=0x05A0).
// setBacklightConfig (fn 1) is persistent: [configuration, options, effect (v2+, 0xFF =
// unchanged), level (v3), durations (v3)].
const BL_MODE_AUTO: u8 = 1;
const BL_MODE_TEMP_MANUAL: u8 = 2;
const BL_MODE_PERM_MANUAL: u8 = 3;
const BL_MAX_LEVEL: u8 = 7;

fn backlight_mode(config: &[u8]) -> u8 {
    (config[1] >> 3) & 0x03
}

/// Brightness percentage from a getBacklightConfig response.
pub(crate) fn backlight_pct(config: &[u8], version: u8) -> Option<u8> {
    let enabled = config.first()? & 0x01 != 0;
    if !enabled {
        return Some(0);
    }
    if version >= 3 && config.len() >= 6 && backlight_mode(config) == BL_MODE_PERM_MANUAL {
        let level = config[5].min(BL_MAX_LEVEL);
        return Some(((u16::from(level) * 100 + 3) / u16::from(BL_MAX_LEVEL)) as u8);
    }
    Some(100)
}

/// setBacklightConfig payload that only changes the enable bit (and, on v3 devices that
/// support the permanent manual mode, the level); every other field is copied from `config`.
/// `None` if the read configuration is too short or holds values the device would reject.
pub(crate) fn backlight_set_config(config: &[u8], version: u8, pct: u8) -> Option<Vec<u8>> {
    if config.len() < 5 {
        return None;
    }
    let on = pct > 0;
    let configuration = (config[0] & !0x01) | u8::from(on);
    if version < 2 {
        return Some(vec![configuration, config[1] & 0x07]);
    }
    if version == 2 {
        return Some(vec![configuration, config[1] & 0x07, 0xFF]);
    }
    if config.len() < 12 {
        return None;
    }
    let support = config[2];
    let perm_supported = support & 0x20 != 0;
    let auto_supported = support & 0x08 != 0;
    let mut mode = backlight_mode(config);
    let mut level = config[5].min(BL_MAX_LEVEL);
    if on && perm_supported {
        mode = BL_MODE_PERM_MANUAL;
        level = ((u16::from(pct.min(100)) * u16::from(BL_MAX_LEVEL) + 50) / 100).max(1) as u8;
    } else if mode == BL_MODE_TEMP_MANUAL {
        // The spec forbids software from selecting the temporary manual mode.
        mode = if auto_supported {
            BL_MODE_AUTO
        } else if perm_supported {
            BL_MODE_PERM_MANUAL
        } else {
            return None;
        };
    }
    let durations = &config[6..12];
    let valid = durations
        .as_chunks::<2>()
        .0
        .iter()
        .all(|&d| (1..=0x05A0).contains(&u16::from_le_bytes(d)));
    if !valid {
        return None;
    }
    let options = (config[1] & 0x07) | (mode << 3);
    let mut payload = vec![configuration, options, 0xFF, level];
    payload.extend_from_slice(durations);
    Some(payload)
}

#[derive(Debug, Clone)]
pub struct LogitechKeyboardInfo {
    pub id: String,
    pub vid: u16,
    pub pid: u16,
    pub device_index: u8,
    pub name: String,
    pub proto_version: String,
    pub firmware: Vec<String>,
    pub features: Vec<FeatureEntry>,
    pub battery: Option<BatteryInfo>,
    pub supports_rgb_effects: bool,
    pub rgb_cluster_count: u8,
    pub supports_brightness: bool,
    pub brightness_pct: Option<u8>,
    pub supports_game_mode: bool,
    pub game_mode_enabled: Option<bool>,
    pub supports_fn_inversion: bool,
    pub fn_inversion: Option<bool>,
    pub supports_per_key_rgb: bool,
    pub supports_analog_keys: bool,
    pub kb_layout: Option<u8>,
    pub power_off_minutes: Option<u8>,
    pub power_saving_minutes: Option<u8>,
}

/// Universal Logitech G Keyboard HID++ 2.0 driver (`0x8071` RGB Effects, `0x8040` Brightness, `0x4521`/`0x4522` Game Mode).
pub struct LogitechKeyboard {
    pub(crate) transport: HidppTransport,
    max_brightness: u16,
    pub info: LogitechKeyboardInfo,
    pub(crate) last_frame: Vec<Rgb>,
}

impl LogitechKeyboard {
    /// Discover and connect to ALL Logitech HID++ 2.0 keyboards on `0xFF00` or `0xFF43`.
    pub fn connect_all() -> Vec<Self> {
        let mut seen = std::collections::BTreeSet::new();
        let mut out = Vec::new();
        for (up, usage) in [(0xFF00u16, Some(0x0002u16)), (0xFF43u16, Some(0x0202u16))] {
            for transport in HidppTransport::open_all_matching(up, usage) {
                if transport.proto_major == 0 || !Self::is_keyboard(&transport) {
                    continue;
                }
                let key = (transport.vid, transport.pid, transport.device_index);
                if seen.insert(key) {
                    out.push(Self::from_transport(transport));
                }
            }
        }
        out
    }

    pub fn is_keyboard(t: &HidppTransport) -> bool {
        // Explicit HID++ 2.0 DeviceType: 0 = Keyboard, 3 = Mouse, 8 = Headset.
        if let Some(dt) = t.read_device_type() {
            return dt == 0;
        }
        // Fallback: has RGB_EFFECTS (0x8071), COLOR_LED_EFFECTS (0x8070), or DISABLE_KEYS
        // and NO mouse DPI or headset audio feature.
        let has_dpi = t.get_feature_index(FEAT_ADJUSTABLE_DPI).is_some()
            || t.get_feature_index(FEAT_EXTENDED_ADJUSTABLE_DPI).is_some();
        let has_hs = t.get_feature_index(FEAT_SIDETONE).is_some()
            || t.get_feature_index(FEAT_HEADSET_AUDIO_SIDETONE).is_some()
            || t.get_feature_index(FEAT_HEADSET_OUT).is_some()
            || t.get_feature_index(FEAT_EQUALIZER).is_some();
        let has_kb_feat = t.get_feature_index(FEAT_RGB_EFFECTS).is_some()
            || t.get_feature_index(FEAT_COLOR_LED_EFFECTS).is_some()
            || t.get_feature_index(FEAT_DISABLE_KEYS).is_some()
            || t.get_feature_index(FEAT_DISABLE_KEYS_BY_USAGE).is_some();
        !has_dpi && !has_hs && has_kb_feat
    }

    pub(crate) fn from_transport(transport: HidppTransport) -> Self {
        let name = transport
            .read_device_name()
            .unwrap_or_else(|| transport.product_string.clone());
        let firmware = transport.read_firmware_versions();
        let proto_version = format!("{}.{}", transport.proto_major, transport.proto_minor);

        let mut battery = read_battery_info(&transport);
        if let Some(b) = battery.as_mut()
            && let Some(pct) = b.percent
        {
            b.estimated_hours = estimate_rated_battery_hours(transport.pid, &name, pct, None);
        }
        let supports_per_key_rgb = transport.get_feature_index(FEAT_PER_KEY_LIGHTING).is_some()
            || transport
                .get_feature_index(FEAT_PER_KEY_LIGHTING_V1)
                .is_some();
        let supports_rgb_effects = transport.get_feature_index(FEAT_RGB_EFFECTS).is_some()
            || transport
                .get_feature_index(FEAT_COLOR_LED_EFFECTS)
                .is_some();
        let rgb_cluster_count = if transport.get_feature_index(FEAT_RGB_EFFECTS).is_some() {
            transport
                .request_feature(FEAT_RGB_EFFECTS, 0x00, &[])
                .ok()
                .and_then(|r| r.first().copied())
                .unwrap_or(1)
        } else {
            1
        };

        let supports_brightness = transport
            .get_feature_index(FEAT_BRIGHTNESS_CONTROL)
            .is_some()
            || transport.get_feature_index(FEAT_BACKLIGHT).is_some()
            || transport
                .get_feature_index(FEAT_KEYBOARD_BACKLIGHT)
                .is_some();
        let max_brightness = if transport
            .get_feature_index(FEAT_BRIGHTNESS_CONTROL)
            .is_some()
        {
            transport
                .request_feature(FEAT_BRIGHTNESS_CONTROL, 0x00, &[])
                .ok()
                .and_then(|r| {
                    if r.len() >= 2 {
                        let m = u16::from_be_bytes([r[0], r[1]]);
                        Some(m.max(1))
                    } else {
                        None
                    }
                })
                .unwrap_or(1000)
        } else {
            100
        };
        let brightness_pct = if transport
            .get_feature_index(FEAT_BRIGHTNESS_CONTROL)
            .is_some()
        {
            transport
                .request_feature(FEAT_BRIGHTNESS_CONTROL, 0x10, &[])
                .ok()
                .and_then(|r| {
                    if r.len() >= 2 {
                        let raw = u16::from_be_bytes([r[0], r[1]]).min(max_brightness);
                        let pct = ((raw as u32 * 100 + (max_brightness as u32 / 2))
                            / max_brightness as u32)
                            .min(100) as u8;
                        Some(pct)
                    } else {
                        None
                    }
                })
        } else if transport.get_feature_index(FEAT_BACKLIGHT).is_some() {
            transport
                .request_feature(FEAT_BACKLIGHT, 0x00, &[])
                .ok()
                .and_then(|r| backlight_pct(&r, feature_version(&transport, FEAT_BACKLIGHT)))
        } else if transport
            .get_feature_index(FEAT_KEYBOARD_BACKLIGHT)
            .is_some()
        {
            transport
                .request_feature(FEAT_KEYBOARD_BACKLIGHT, 0x00, &[])
                .ok()
                .and_then(|r| {
                    r.get(2)
                        .map(|&lvl| (u16::from(lvl) * 100 / 7).min(100) as u8)
                })
        } else {
            None
        };

        let supports_game_mode = transport.get_feature_index(FEAT_DISABLE_KEYS).is_some()
            || transport
                .get_feature_index(FEAT_DISABLE_KEYS_BY_USAGE)
                .is_some();
        let game_mode_enabled = if transport.get_feature_index(FEAT_DISABLE_KEYS).is_some() {
            transport
                .request_feature(FEAT_DISABLE_KEYS, 0x10, &[0x00])
                .ok()
                .and_then(|r| r.first().map(|&m| (m & 0x07) != 0))
        } else {
            None
        };
        let supports_fn_inversion = transport.get_feature_index(FEAT_FN_INVERSION).is_some()
            || transport
                .get_feature_index(FEAT_MULTI_HOST_FN_INVERSION)
                .is_some();
        let fn_inversion = Self::read_fn_inversion_inner(&transport);
        let supports_analog_keys = transport.get_feature_index(FEAT_ANALOG_KEYS).is_some();
        let kb_layout = transport
            .request_feature(FEAT_KB_LAYOUT, 0x00, &[])
            .ok()
            .and_then(|r| r.first().copied());
        let power_off_minutes = read_global_setting_u8(&transport, TAG_POWER_OFF_TIMEOUT);
        let power_saving_minutes = read_global_setting_u8(&transport, TAG_POWER_SAVING_TIMEOUT);

        let id = format!(
            "logi_kb_{:04X}_{:04X}_s{:02X}",
            transport.vid, transport.pid, transport.device_index
        );
        let info = LogitechKeyboardInfo {
            id,
            vid: transport.vid,
            pid: transport.pid,
            device_index: transport.device_index,
            name,
            proto_version,
            firmware,
            features: transport.features.clone(),
            battery,
            supports_rgb_effects,
            rgb_cluster_count,
            supports_brightness,
            brightness_pct,
            supports_game_mode,
            game_mode_enabled,
            supports_fn_inversion,
            fn_inversion,
            supports_per_key_rgb,
            supports_analog_keys,
            kb_layout,
            power_off_minutes,
            power_saving_minutes,
        };
        info!(
            "Clavier Logitech HID++ connecté : {} (slot 0x{:02X}, {} features)",
            info.name,
            info.device_index,
            info.features.len()
        );
        Self {
            transport,
            max_brightness,
            info,
            last_frame: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn from_test_transport(
        transport: HidppTransport,
        rgb_cluster_count: u8,
        supports_rgb_effects: bool,
    ) -> Self {
        let id = format!(
            "logi_kb_{:04X}_{:04X}_s{:02X}",
            transport.vid, transport.pid, transport.device_index
        );
        let info = LogitechKeyboardInfo {
            id,
            vid: transport.vid,
            pid: transport.pid,
            device_index: transport.device_index,
            name: "Mock Logitech Keyboard".into(),
            proto_version: "4.5".into(),
            firmware: Vec::new(),
            features: transport.features.clone(),
            battery: None,
            supports_rgb_effects,
            rgb_cluster_count,
            supports_brightness: false,
            brightness_pct: None,
            supports_game_mode: false,
            game_mode_enabled: None,
            supports_fn_inversion: false,
            fn_inversion: None,
            supports_per_key_rgb: false,
            supports_analog_keys: false,
            kb_layout: None,
            power_off_minutes: None,
            power_saving_minutes: None,
        };
        Self {
            transport,
            max_brightness: 1000,
            info,
            last_frame: Vec::new(),
        }
    }

    /// Apply RGB lighting effect to one cluster (for `0x8071`) or zone 0 (for `0x8070`).
    pub fn set_cluster_rgb(
        &mut self,
        cluster: u8,
        mode: KeyboardRgbMode,
        color: Rgb,
        speed_ms: u16,
    ) -> Result<(), HidppError> {
        let sp = speed_ms.to_be_bytes();
        if self.transport.get_feature_index(FEAT_RGB_EFFECTS).is_some() {
            let params: Vec<u8> = match mode {
                KeyboardRgbMode::Off => vec![cluster, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                KeyboardRgbMode::Fixed => {
                    vec![
                        cluster, 0x01, color.r, color.g, color.b, 0, 0, 0, 0, 0, 0, 0,
                    ]
                }
                KeyboardRgbMode::Cycle => {
                    vec![cluster, 0x03, 0, 0, 0, 0, 0, sp[0], sp[1], 100, 0, 0]
                }
                KeyboardRgbMode::Wave => {
                    vec![cluster, 0x04, 0, 0, 0, 0, 0, sp[0], sp[1], 1, 100, 0]
                }
                KeyboardRgbMode::Breathing => vec![
                    cluster, 0x0A, color.r, color.g, color.b, sp[0], sp[1], 0x01, 100, 0, 0, 0,
                ],
            };
            self.transport
                .request_feature(FEAT_RGB_EFFECTS, 0x10, &params)?;
            return Ok(());
        }
        if self
            .transport
            .get_feature_index(FEAT_COLOR_LED_EFFECTS)
            .is_some()
        {
            let params: Vec<u8> = match mode {
                KeyboardRgbMode::Off => vec![0, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                KeyboardRgbMode::Fixed => {
                    vec![0, 0x01, color.r, color.g, color.b, 0, 0, 0, 0, 0, 0, 0]
                }
                KeyboardRgbMode::Cycle | KeyboardRgbMode::Wave => {
                    vec![0, 0x03, 0, 0, 0, 0, 0, sp[0], sp[1], 100, 0, 0]
                }
                KeyboardRgbMode::Breathing => {
                    vec![
                        0, 0x0A, color.r, color.g, color.b, sp[0], sp[1], 0x01, 100, 0, 0, 0,
                    ]
                }
            };
            self.transport
                .request_feature(FEAT_COLOR_LED_EFFECTS, 0x30, &params)?;
            return Ok(());
        }
        Err(HidppError::UnsupportedFeature(FEAT_RGB_EFFECTS))
    }

    /// Apply RGB lighting effect via `0x8071` (`RGB_EFFECTS`) or fallback `0x8070` (`COLOR_LED_EFFECTS`).
    pub fn set_rgb_effect(
        &mut self,
        mode: KeyboardRgbMode,
        color: Rgb,
        speed_ms: u16,
    ) -> Result<(), HidppError> {
        if self.transport.get_feature_index(FEAT_RGB_EFFECTS).is_some() {
            // 0x8071 fn 0x10: setClusterEffect(clusterIdx, effectId, R, G, B, ...)
            let clusters = self.info.rgb_cluster_count.clamp(1, 4);
            for cluster in 0..clusters {
                self.set_cluster_rgb(cluster, mode, color, speed_ms)?;
            }
            return Ok(());
        }
        self.set_cluster_rgb(0, mode, color, speed_ms)
    }

    /// Set keyboard backlight brightness (0..=100%) via `0x8040`, or fallback `0x1982`/`0x1983`.
    pub fn set_brightness_pct(&mut self, pct: u8) -> Result<(), HidppError> {
        let clamped = pct.min(100);
        if self
            .transport
            .get_feature_index(FEAT_BRIGHTNESS_CONTROL)
            .is_some()
        {
            let raw_val = (((clamped as u32) * (self.max_brightness as u32) + 50) / 100)
                .min(self.max_brightness as u32) as u16;
            let raw = raw_val.to_be_bytes();
            self.transport
                .request_feature(FEAT_BRIGHTNESS_CONTROL, 0x20, &raw)?;
        } else if self
            .transport
            .get_feature_index(FEAT_KEYBOARD_BACKLIGHT)
            .is_some()
        {
            let level = ((u16::from(clamped) * 7 + 50) / 100).min(7) as u8;
            self.transport.request_feature(
                FEAT_KEYBOARD_BACKLIGHT,
                0x10,
                &[u8::from(clamped > 0), 0x00, level],
            )?;
        } else if self.transport.get_feature_index(FEAT_BACKLIGHT).is_some() {
            // setBacklightConfig is persistent (NVM) and carries the whole configuration:
            // rebuild it from a fresh getBacklightConfig, never from defaults.
            let version = feature_version(&self.transport, FEAT_BACKLIGHT);
            let config = self.transport.request_feature(FEAT_BACKLIGHT, 0x00, &[])?;
            let payload = backlight_set_config(&config, version, clamped).ok_or(
                HidppError::Protocol(0x02, "Configuration du rétroéclairage illisible"),
            )?;
            self.transport
                .request_feature(FEAT_BACKLIGHT, 0x10, &payload)?;
        } else {
            return Err(HidppError::UnsupportedFeature(FEAT_BRIGHTNESS_CONTROL));
        }
        self.info.brightness_pct = Some(clamped);
        Ok(())
    }

    pub fn refresh_telemetry(&mut self) {
        self.info.battery = read_battery_info(&self.transport);
        if let Some(b) = self.info.battery.as_mut()
            && let Some(pct) = b.percent
        {
            b.estimated_hours =
                estimate_rated_battery_hours(self.info.pid, &self.info.name, pct, None);
        }
        if let Some(fn_inv) = Self::read_fn_inversion_inner(&self.transport) {
            self.info.fn_inversion = Some(fn_inv);
        }
        if let Some(mins) = read_global_setting_u8(&self.transport, TAG_POWER_OFF_TIMEOUT) {
            self.info.power_off_minutes = Some(mins);
        }
    }

    fn read_fn_inversion_inner(t: &HidppTransport) -> Option<bool> {
        if let Ok(r) = t.request_feature(FEAT_FN_INVERSION, 0x00, &[]) {
            return Some(r.first().copied().unwrap_or(0) != 0);
        }
        if let Ok(r) = t.request_feature(FEAT_MULTI_HOST_FN_INVERSION, 0x00, &[0x00]) {
            return Some(r.get(1).copied().unwrap_or(0) != 0);
        }
        None
    }

    /// Toggle Fn key inversion via `0x40A2` or `0x40A3` (host 0).
    pub fn set_fn_inversion(&mut self, inverted: bool) -> Result<(), HidppError> {
        if self
            .transport
            .get_feature_index(FEAT_FN_INVERSION)
            .is_some()
        {
            self.transport
                .request_feature(FEAT_FN_INVERSION, 0x10, &[u8::from(inverted)])?;
        } else if self
            .transport
            .get_feature_index(FEAT_MULTI_HOST_FN_INVERSION)
            .is_some()
        {
            self.transport.request_feature(
                FEAT_MULTI_HOST_FN_INVERSION,
                0x10,
                &[0x00, u8::from(inverted)],
            )?;
        } else {
            return Err(HidppError::UnsupportedFeature(FEAT_FN_INVERSION));
        }
        self.info.fn_inversion = Some(inverted);
        Ok(())
    }

    /// Toggle Game Mode / Windows-key lock via `0x4521` (1-byte mask) or `0x4522` (HID usages `0xE3`/`0xE7`).
    pub fn set_game_mode(&mut self, enabled: bool) -> Result<(), HidppError> {
        if self
            .transport
            .get_feature_index(FEAT_DISABLE_KEYS)
            .is_some()
        {
            // Verified in Feature4521DisableKeys::fn2: 1-byte bitmask (bits 0..2 = WinL, WinR, Menu).
            let mask = if enabled { 0x07 } else { 0x00 };
            self.transport
                .request_feature(FEAT_DISABLE_KEYS, 0x20, &[mask])?;
        } else if self
            .transport
            .get_feature_index(FEAT_DISABLE_KEYS_BY_USAGE)
            .is_some()
        {
            if enabled {
                self.transport.request_feature(
                    FEAT_DISABLE_KEYS_BY_USAGE,
                    0x10,
                    &[0xE3, 0xE7, 0x65],
                )?;
            } else {
                self.transport
                    .request_feature(FEAT_DISABLE_KEYS_BY_USAGE, 0x30, &[])?;
            }
        } else {
            return Err(HidppError::UnsupportedFeature(FEAT_DISABLE_KEYS));
        }
        self.info.game_mode_enabled = Some(enabled);
        Ok(())
    }

    /// Set wireless keyboard sleep / power-off timeout in minutes (`0 = Never`) via `0x8103`.
    pub fn set_power_off_minutes(&mut self, minutes: u8) -> Result<(), HidppError> {
        write_global_setting_u8(&self.transport, TAG_POWER_OFF_TIMEOUT, minutes)?;
        self.info.power_off_minutes = Some(minutes);
        Ok(())
    }

    /// Set wireless keyboard power-saving timeout in minutes (`0 = Never`) via `0x8103` tag `0x0001`.
    pub fn set_power_saving_minutes(&mut self, minutes: u8) -> Result<(), HidppError> {
        write_global_setting_u8(&self.transport, TAG_POWER_SAVING_TIMEOUT, minutes)?;
        self.info.power_saving_minutes = Some(minutes);
        Ok(())
    }

    /// Fill all keys via `0x8080` PerKeyLighting v0 (`fn 4` SetAllKeysToColor + `fn 5` Flush).
    pub fn set_all_per_key_color(&mut self, color: Rgb) -> Result<(), HidppError> {
        self.transport.request_feature(
            FEAT_PER_KEY_LIGHTING,
            0x40,
            &[0x00, 0x00, color.r, color.g, color.b],
        )?;
        self.transport
            .request_feature(FEAT_PER_KEY_LIGHTING, 0x50, &[0x00])?;
        Ok(())
    }

    /// Set per-key colors via `0x8081` PerKeyLighting v1 (`fn 1` batches of 4 tuples + `fn 7` FrameEnd).
    pub fn set_per_key_batch(&mut self, keys: &[(u8, Rgb)]) -> Result<(), HidppError> {
        if self
            .transport
            .get_feature_index(FEAT_PER_KEY_LIGHTING_V1)
            .is_none()
        {
            return Err(HidppError::UnsupportedFeature(FEAT_PER_KEY_LIGHTING_V1));
        }
        for chunk in keys.chunks(4) {
            let mut params = [0xFFu8; 16];
            for (i, &(key_id, col)) in chunk.iter().enumerate() {
                let off = i * 4;
                params[off] = key_id;
                params[off + 1] = col.r;
                params[off + 2] = col.g;
                params[off + 3] = col.b;
            }
            self.transport
                .request_feature(FEAT_PER_KEY_LIGHTING_V1, 0x10, &params)?;
        }
        self.transport.request_feature(
            FEAT_PER_KEY_LIGHTING_V1,
            0x70,
            &[0x01, 0x00, 0x00, 0x00, 0x00],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hidpp::HidIo;
    use std::sync::{Arc, Mutex};

    /// v3 getBacklightConfig: enabled, automatic mode, auto + perm manual supported,
    /// level 2, durations 60 s / 30 s / 300 s (5 s units, little endian).
    const CONFIG_V3: [u8; 16] = [
        0x01, 0x08, 0x28, 0x01, 0x00, 0x02, 0x0C, 0x00, 0x06, 0x00, 0x3C, 0x00, 0, 0, 0, 0,
    ];

    #[test]
    fn backlight_v3_payload_copies_config_and_switches_to_permanent_manual() {
        let p = backlight_set_config(&CONFIG_V3, 3, 100).unwrap();
        assert_eq!(
            p,
            vec![0x01, 0x18, 0xFF, 0x07, 0x0C, 0x00, 0x06, 0x00, 0x3C, 0x00]
        );
        // Off: only bcklEn cleared, mode / level / durations untouched.
        let off = backlight_set_config(&CONFIG_V3, 3, 0).unwrap();
        assert_eq!(
            off,
            vec![0x00, 0x08, 0xFF, 0x02, 0x0C, 0x00, 0x06, 0x00, 0x3C, 0x00]
        );
        assert_eq!(backlight_set_config(&CONFIG_V3, 3, 50).unwrap()[3], 4);
        assert_eq!(
            backlight_set_config(&CONFIG_V3, 3, 1).unwrap()[3],
            1,
            "on never means level 0 (= off)"
        );
    }

    #[test]
    fn backlight_v3_refuses_unwritable_configs() {
        let mut zero_durations = CONFIG_V3;
        zero_durations[6..12].fill(0);
        assert_eq!(backlight_set_config(&zero_durations, 3, 100), None);
        assert_eq!(backlight_set_config(&CONFIG_V3[..8], 3, 100), None);
        // Temporary manual mode with nothing else supported: no valid mode to write back.
        let mut temp_only = CONFIG_V3;
        temp_only[1] = 0x10;
        temp_only[2] = 0x10;
        assert_eq!(backlight_set_config(&temp_only, 3, 0), None);
        // Temporary manual + automatic supported: falls back to automatic.
        temp_only[2] = 0x18;
        assert_eq!(backlight_set_config(&temp_only, 3, 0).unwrap()[1], 0x08);
    }

    #[test]
    fn backlight_older_versions_send_only_their_fields() {
        let cfg = [0x00, 0x05, 0x05, 0x7F, 0x00];
        assert_eq!(
            backlight_set_config(&cfg, 2, 80),
            Some(vec![0x01, 0x05, 0xFF])
        );
        assert_eq!(backlight_set_config(&cfg, 0, 80), Some(vec![0x01, 0x05]));
        assert_eq!(backlight_pct(&cfg, 2), Some(0));
        assert_eq!(backlight_pct(&[0x01, 0, 0, 0, 0], 2), Some(100));
        let mut perm = CONFIG_V3;
        perm[1] = 0x18;
        perm[5] = 7;
        assert_eq!(backlight_pct(&perm, 3), Some(100));
        perm[5] = 0;
        assert_eq!(backlight_pct(&perm, 3), Some(0));
    }

    /// Answers every request with an echo; function 0 also returns `config`.
    struct EchoHid {
        writes: Arc<Mutex<Vec<Vec<u8>>>>,
        config: Vec<u8>,
    }

    impl HidIo for EchoHid {
        fn write(&self, data: &[u8]) -> Result<usize, hidapi::HidError> {
            self.writes.lock().unwrap().push(data.to_vec());
            Ok(data.len())
        }
        fn read_timeout(
            &self,
            buf: &mut [u8],
            _timeout_ms: i32,
        ) -> Result<usize, hidapi::HidError> {
            let last = self
                .writes
                .lock()
                .unwrap()
                .last()
                .cloned()
                .unwrap_or_default();
            let mut r = vec![0x11, 0xFF, last[2], last[3]];
            if last[3] & 0xF0 == 0x00 {
                r.extend_from_slice(&self.config);
            }
            r.resize(20, 0);
            buf[..20].copy_from_slice(&r);
            Ok(20)
        }
    }

    #[test]
    fn backlight_write_reads_config_first_then_sends_full_frame() {
        let writes = Arc::new(Mutex::new(Vec::new()));
        let io = EchoHid {
            writes: writes.clone(),
            config: CONFIG_V3.to_vec(),
        };
        let mut t = HidppTransport::from_io(Box::new(io), 0xFF, true);
        t.features = vec![FeatureEntry {
            index: 9,
            id: FEAT_BACKLIGHT,
            flags: 0,
            version: 3,
            name: "Backlight".into(),
        }];
        let mut kb = LogitechKeyboard::from_test_transport(t, 1, false);
        kb.set_brightness_pct(100).unwrap();
        let w = writes.lock().unwrap();
        assert_eq!(w.len(), 2);
        assert_eq!(&w[0][..4], &[0x11, 0xFF, 0x09, 0x0A]);
        assert_eq!(
            &w[1][..14],
            &[
                0x11, 0xFF, 0x09, 0x1A, 0x01, 0x18, 0xFF, 0x07, 0x0C, 0x00, 0x06, 0x00, 0x3C, 0x00
            ]
        );
        assert_eq!(kb.info.brightness_pct, Some(100));
    }
}
