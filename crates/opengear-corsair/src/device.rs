use crate::k70_tkl::LightingEndpoint;
use crate::keymap::{
    K70_TKL_KEYS, K70_TKL_LED_COUNT, KeyDef, KeyboardLayoutDesc, keys_for_layout, layout_for_device,
};
use crate::proto::*;
use crate::transport::{BragiHidCandidate, BragiTransport};
use opengear_core::lighting::FrameSink;
use opengear_core::{KeyboardLayout, OperatingMode, PollingRate, Rgb, RgbEffectConfig};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CorsairDeviceKind {
    Keyboard,
    Mouse,
    Headset,
    CoolerHub,
    Dongle,
    Generic,
}

impl CorsairDeviceKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Keyboard => "Clavier",
            Self::Mouse => "Souris",
            Self::Headset => "Casque Audio",
            Self::CoolerHub => "Refroidissement / Hub",
            Self::Dongle => "Récepteur SLIPSTREAM",
            Self::Generic => "Périphérique Bragi",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CorsairMouseCaps {
    pub dpi_stages: [u16; 5],
    pub sniper_dpi: Option<u16>,
    pub active_stage: u8,
    pub current_dpi_x: Option<u16>,
    pub current_dpi_y: Option<u16>,
    pub independent_xy: bool,
    pub lift_height: Option<u8>,
    pub motion_sync: Option<bool>,
    pub ripple_control: Option<bool>,
    pub angle_snapping: Option<bool>,
    pub power_saving_enabled: Option<bool>,
    pub motion_power_saving: Option<bool>,
    pub sensor_power_mode: Option<u8>,
    pub button_debounce_algo: Option<u8>,
    pub wireless_pollrate: Option<PollingRate>,
    pub wireless_pollrate_support: Option<u32>,
    pub auto_sleep_enabled: Option<bool>,
    pub auto_sleep_min: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CorsairHeadsetCaps {
    pub sidetone_muted: Option<bool>,
    pub sidetone_pct: Option<u8>,
    pub mic_muted: Option<bool>,
    pub mic_level_pct: Option<u8>,
    pub active_eq_preset: Option<u8>,
    pub anc_mode: Option<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CorsairCoolerCaps {
    pub product_line_id: Option<u32>,
    pub pump_version_id: Option<u32>,
    pub radiator_size: Option<u32>,
    pub corsair_device_id: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct CorsairDeviceInfo {
    pub id: String,
    pub vid: u16,
    pub pid: u16,
    pub subdevice_id: u8,
    pub product_name: String,
    pub serial: String,
    pub kind: CorsairDeviceKind,
    pub firmware_version: String,
    pub bootloader_version: String,
    pub layout: KeyboardLayout,
    pub mode: OperatingMode,
    pub pollrate: Option<PollingRate>,
    pub max_pollrate: Option<PollingRate>,
    pub hw_brightness_raw: Option<u32>,
    pub brightness_is_coarse: bool,
    pub out_report_len: usize,
    pub in_report_len: usize,
    pub lighting_endpoint: LightingEndpoint,
    pub generic_led_count: usize,
    pub battery_pct: Option<u8>,
    pub battery_status: Option<u8>,
    // Keyboard Bragi v2 properties
    pub hw_winlock: Option<bool>,
    pub winlock_shortcuts_mask: Option<u8>,
    pub debounce_enabled: Option<bool>,
    pub debounce_timeout_ms: Option<u8>,
    pub release_debounce_enabled: Option<bool>,
    pub release_debounce_timeout_ms: Option<u8>,
    pub esports_switch_on: Option<bool>,
    pub active_hw_profile: Option<u8>,
    pub storage_total_kb: Option<u32>,
    pub storage_free_kb: Option<u32>,
    pub flashtap_supported: bool,
    /// Current FlashTap (hardware SOCD) state, when the firmware exposes it as a 0/1 switch.
    pub flashtap_enabled: Option<bool>,
    /// FlashTap priority mode (`0=Neutral`, `1=LastPriority`, `2=FirstPriority`).
    pub flashtap_mode: Option<u8>,
    /// Raw answer to the FlashTap property probe (value or error), for diagnostics.
    pub flashtap_probe: String,
    pub rapid_trigger_supported: bool,
    pub rapid_trigger_enabled: Option<bool>,
    pub game_mode_enabled: Option<bool>,
    pub frow_lock_enabled: Option<bool>,
    pub ms_dynamic_lighting: Option<u8>,
    pub screen_brightness_pct: Option<u8>,
    // Onboard Flash HWP profiles decoded from Bragi filesystem (0x000F -> 0xF11E -> 0x6C69)
    pub hwp_profiles: Vec<crate::hwp::HwpProfileInfo>,
    // Mouse / Headset / Cooler capabilities
    pub mouse: Option<CorsairMouseCaps>,
    pub headset: Option<CorsairHeadsetCaps>,
    pub cooler: Option<CorsairCoolerCaps>,
}

/// Universal Corsair Bragi v2 device driver — automatically discovers & adapts to
/// keyboards, mice, headsets, wireless SLIPSTREAM subdevices, and coolers/hubs.
pub struct CorsairDevice {
    pub(crate) transport: SharedTransport,
    pub info: CorsairDeviceInfo,
    lighting_handle_open: bool,
    last_keepalive: Instant,
    restore_hw_on_drop: bool,
}

/// The transport of a device, shared with the thread that streams its frames. Each call is one
/// whole exchange (or one whole frame): the two never mix their packets.
#[derive(Clone)]
pub(crate) struct SharedTransport(Arc<Mutex<BragiTransport>>);

impl SharedTransport {
    pub(crate) fn new(transport: BragiTransport) -> Self {
        Self(Arc::new(Mutex::new(transport)))
    }

    /// Keep the transport for the whole of `f` (a flash session…).
    pub(crate) fn with<R>(&self, f: impl FnOnce(&mut BragiTransport) -> R) -> R {
        f(&mut self.0.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn get_property(&self, prop: u8) -> Result<u32, BragiError> {
        self.with(|t| t.get_property(prop))
    }

    fn set_property(&self, prop: u8, val: u16) -> Result<(), BragiError> {
        self.with(|t| t.set_property(prop, val))
    }

    fn open_handle(&self, handle: u8, resource: u16) -> Result<u8, BragiError> {
        self.with(|t| t.open_handle(handle, resource))
    }

    fn close_handle(&self, handle: u8) -> Result<(), BragiError> {
        self.with(|t| t.close_handle(handle))
    }

    fn write_handle_data(&self, handle: u8, data: &[u8]) -> Result<(), BragiError> {
        self.with(|t| t.write_handle_data(handle, data))
    }

    fn set_property_ext(&self, prop: u16, val: u32) -> Result<(), BragiError> {
        self.with(|t| t.set_property_ext(prop, val))
    }

    fn set_property_u32(&self, prop: u8, val: u32) -> Result<(), BragiError> {
        self.with(|t| t.set_property_u32(prop, val))
    }

    fn drain_input(&self) {
        self.with(BragiTransport::drain_input);
    }

    fn reopen(&self) -> Result<(), BragiError> {
        self.with(BragiTransport::reopen)
    }

    fn send_keepalive(&self) -> Result<(), BragiError> {
        self.with(BragiTransport::send_keepalive)
    }
}

/// How often a device in software mode wants to hear from us, whatever else is sent.
const KEEPALIVE: Duration = Duration::from_secs(45);

pub(crate) struct KeyboardSink {
    transport: SharedTransport,
    endpoint: LightingEndpoint,
    keymap: (usize, Vec<KeyDef>),
    last_keepalive: Instant,
}

impl FrameSink for KeyboardSink {
    fn show(&mut self, colors: &[Rgb]) -> anyhow::Result<Duration> {
        if self.last_keepalive.elapsed() >= KEEPALIVE {
            if let Err(e) = self.transport.send_keepalive() {
                warn!("Keepalive Bragi échoué: {e}");
            }
            self.last_keepalive = Instant::now();
        }
        let frame = keyboard_frame(&self.keymap, colors);
        self.transport
            .write_handle_data(HANDLE_LIGHTING, &frame_payload(self.endpoint, &frame))?;
        Ok(Duration::ZERO)
    }
}

/// LED buffer of a keyboard from the colours of its keys.
pub(crate) fn keyboard_frame((led_count, keys): &(usize, Vec<KeyDef>), colors: &[Rgb]) -> Vec<Rgb> {
    let mut frame = vec![Rgb::BLACK; *led_count];
    for (key, &col) in keys.iter().zip(colors) {
        if let Some(led) = frame.get_mut(key.led_index) {
            *led = col;
        }
    }
    frame
}

fn frame_payload(endpoint: LightingEndpoint, frame: &[Rgb]) -> Vec<u8> {
    match endpoint {
        LightingEndpoint::Triplets0x22 => [0x12, 0x00]
            .into_iter()
            .chain(frame.iter().flat_map(|c| [c.r, c.g, c.b]))
            .collect(),
        LightingEndpoint::Planar0x01 => (frame.iter().map(|c| c.r))
            .chain(frame.iter().map(|c| c.g))
            .chain(frame.iter().map(|c| c.b))
            .collect(),
    }
}

/// Stable per-device suffix for ids: the USB serial, or a FNV-1a hash of the HID path when the
/// device has none (identical devices without serial stay distinct).
pub(crate) fn device_uniq(serial: &str, path: &str) -> String {
    if !serial.trim().is_empty() {
        return serial.trim().to_string();
    }
    let mut h: u32 = 0x811C_9DC5;
    for b in path.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    format!("{h:08X}")
}

impl CorsairDevice {
    /// Discover and connect to ALL connected Corsair Bragi v2 devices (wired + SLIPSTREAM wireless subdevices).
    pub fn connect_all() -> Vec<Self> {
        let mut devices = Vec::new();
        let Ok(candidates) = BragiTransport::enumerate_candidates() else {
            return devices;
        };

        for cand in candidates {
            // 1. Open primary host/wired interface (subdevice 0)
            match Self::open_and_probe(&cand, 0) {
                Ok((dev, subdev_bitmap)) => {
                    devices.push(dev);
                    // 2. Probe any connected SLIPSTREAM wireless subdevices (bits 1..=7 in 0x36)
                    if subdev_bitmap != 0 {
                        for slot in 1..=7u8 {
                            if (subdev_bitmap & (1u32 << slot)) != 0
                                && let Ok((sub_dev, _)) = Self::open_and_probe(&cand, slot)
                            {
                                devices.push(sub_dev);
                            }
                        }
                    }
                }
                Err(e) => {
                    debug!(
                        "Corsair candidate {:04X}:{:04X} ignoré : {e}",
                        cand.vid, cand.pid
                    );
                }
            }
        }
        devices
    }

    fn open_and_probe(
        cand: &BragiHidCandidate,
        subdevice_id: u8,
    ) -> Result<(Self, u32), BragiError> {
        let mut transport = BragiTransport::open_candidate(cand, subdevice_id)?;

        // Probe real device VID/PID (essential for wireless subdevices behind a SLIPSTREAM dongle).
        // Fail fast on hard HID I/O or timeout errors so a dead/disconnected device never presents
        // as a fake `Generic` `FW 0.0.0` device after 35 timeouts.
        let vid_probe = transport.get_property(PROP_VID);
        if matches!(
            vid_probe,
            Err(BragiError::Hid(_)) | Err(BragiError::Timeout)
        ) {
            return Err(vid_probe.unwrap_err());
        }
        let vid = vid_probe
            .ok()
            .filter(|&v| v > 0 && v <= 0xFFFF)
            .map(|v| v as u16)
            .unwrap_or(transport.vid);
        let pid = transport
            .get_property(PROP_PID)
            .ok()
            .filter(|&v| v > 0 && v <= 0xFFFF)
            .map(|v| v as u16)
            .unwrap_or(transport.pid);

        let initial_mode_raw = match transport.get_property(PROP_MODE) {
            Ok(v) => v,
            Err(e @ BragiError::Hid(_)) | Err(e @ BragiError::Timeout) => return Err(e),
            Err(_) => MODE_HARDWARE as u32,
        };
        let mode = if initial_mode_raw == MODE_SOFTWARE as u32 {
            OperatingMode::Software
        } else {
            OperatingMode::Hardware
        };

        let fw_raw = transport.get_property(PROP_APP_VER).unwrap_or(0);
        let bld_raw = transport.get_property(PROP_BLD_VER).unwrap_or(0);
        let layout_raw = transport.get_property(PROP_HWLAYOUT).ok();
        let poll_raw = transport.get_property(PROP_POLLRATE).ok();
        let max_poll_raw = transport.get_property(PROP_MAX_POLLRATE).ok();

        let (hw_brightness_raw, brightness_is_coarse) =
            match transport.get_property(PROP_BRIGHTNESS) {
                Ok(v) => (Some(v), false),
                Err(_) => match transport.get_property(PROP_BRIGHTNESS_COARSE) {
                    Ok(v) => (Some(v), true),
                    Err(_) => (None, false),
                },
            };

        let battery_pct = transport
            .get_property(PROP_BATTERY_LEVEL)
            .ok()
            .map(|v| ((v.min(1000)) / 10) as u8);
        let battery_status = transport
            .get_property(PROP_BATTERY_STATUS)
            .ok()
            .map(|v| v as u8);

        let subdev_bitmap = if subdevice_id == 0 {
            transport
                .get_property(PROP_CONNECTED_SUBDEVICES)
                .unwrap_or(0)
        } else {
            0
        };

        // Keyboard probes
        let hw_winlock = transport
            .get_property(PROP_WINLOCK_ENABLED)
            .ok()
            .map(|v| v != 0);
        let winlock_shortcuts_mask = transport
            .get_property(PROP_WINLOCK_DISABLED_SHORTCUTS)
            .ok()
            .map(|v| v as u8);
        let debounce_enabled = transport
            .get_property(PROP_PRESS_DEBOUNCE_ENABLED)
            .ok()
            .map(|v| v != 0);
        let debounce_timeout_ms = transport
            .get_property(PROP_PRESS_DEBOUNCE_TIMEOUT)
            .ok()
            .map(|v| v as u8);
        let release_debounce_enabled = transport
            .get_property(PROP_RELEASE_DEBOUNCE_ENABLED)
            .ok()
            .map(|v| v != 0);
        let release_debounce_timeout_ms = transport
            .get_property(PROP_RELEASE_DEBOUNCE_TIMEOUT)
            .ok()
            .map(|v| v as u8);
        let esports_switch_on = transport
            .get_property(PROP_ESPORTS_SWITCH_POS)
            .ok()
            .map(|v| v != 0);
        let active_hw_profile = transport
            .get_property(PROP_ACTIVE_HW_PROFILE)
            .ok()
            .map(|v| v as u8);
        let storage_total_kb = transport
            .get_property(PROP_TOTAL_STORAGE_SIZE)
            .ok()
            .map(|v| v / 1024);
        let storage_free_kb = transport
            .get_property(PROP_FREE_STORAGE_SIZE)
            .ok()
            .map(|v| v / 1024);
        // Only treat 0xFB as FlashTap if it really behaves like an on/off switch.
        let flashtap_raw = transport.get_property(PROP_FLASHTAP_ENABLED);
        let flashtap_probe = match &flashtap_raw {
            Ok(v) => format!("0x{v:X}"),
            Err(e) => e.to_string(),
        };
        info!(
            "{} : propriété FlashTap 0x{:02X} -> {}",
            transport.product_name, PROP_FLASHTAP_ENABLED, flashtap_probe
        );
        let flashtap_enabled = flashtap_raw.ok().and_then(flashtap_state_from_raw);
        let flashtap_supported = flashtap_enabled.is_some();
        let flashtap_mode = if flashtap_supported {
            transport
                .get_property(PROP_FLASHTAP_MODE)
                .ok()
                .filter(|&v| v <= 2)
                .map(|v| v as u8)
        } else {
            None
        };
        let rapid_trigger_enabled = transport
            .get_property(PROP_RAPID_TRIGGER_ENABLED)
            .ok()
            .and_then(flashtap_state_from_raw);
        let rapid_trigger_supported = rapid_trigger_enabled.is_some();
        let game_mode_enabled = transport
            .get_property(PROP_GAME_MODE_ENABLED)
            .ok()
            .and_then(flashtap_state_from_raw);
        let frow_lock_enabled = transport
            .get_property_ext(PROP_EXT_FROW_LOCK_ENABLED)
            .ok()
            .and_then(flashtap_state_from_raw);
        let ms_dynamic_lighting = transport
            .get_property(PROP_MS_DYNAMIC_LIGHTING_MODE)
            .ok()
            .map(|v| v as u8);
        let screen_brightness_pct = transport
            .get_property_ext(PROP_EXT_SCREEN_BRIGHTNESS)
            .ok()
            .map(|v| (v.min(1000) / 10) as u8);

        // Mouse probes
        let mouse = if let Ok(s1) = transport.get_property(PROP_DPI_STAGE_1) {
            let s2 = transport.get_property(PROP_DPI_STAGE_2).unwrap_or(800);
            let s3 = transport.get_property(PROP_DPI_STAGE_3).unwrap_or(1600);
            let s4 = transport.get_property(PROP_DPI_STAGE_4).unwrap_or(3200);
            let s5 = transport.get_property(PROP_DPI_STAGE_5).unwrap_or(6400);
            let sniper_dpi = transport
                .get_property(PROP_DPI_STAGE_SNIPER)
                .ok()
                .map(|v| v as u16);
            let active_stage = transport.get_property(PROP_DPI_CURRENT_STAGE).unwrap_or(0) as u8;
            let current_dpi_x = transport
                .get_property(PROP_DPI_CURRENT_X)
                .or_else(|_| transport.get_property(PROP_DPI_CURRENT))
                .ok()
                .map(|v| v as u16);
            let current_dpi_y = transport
                .get_property(PROP_DPI_CURRENT_Y)
                .ok()
                .map(|v| v as u16);
            let independent_xy = transport.get_property(PROP_DPI_STAGE_1_X).is_ok()
                && transport.get_property(PROP_DPI_STAGE_1_Y).is_ok();
            let lift_height = transport
                .get_property(PROP_LIFT_HEIGHT)
                .ok()
                .filter(|&v| (1..=7).contains(&v))
                .map(|v| v as u8);
            let motion_sync = transport
                .get_property_ext(PROP_EXT_MOTION_SYNC)
                .ok()
                .map(|v| v != 0);
            let ripple_control = transport
                .get_property_ext(PROP_EXT_RIPPLE_CONTROL)
                .ok()
                .map(|v| v != 0);
            let angle_snapping = transport
                .get_property(PROP_ANGLE_SNAPPING_ENABLED)
                .ok()
                .map(|v| v != 0);
            let power_saving_enabled = transport
                .get_property(PROP_POWER_SAVING_ENABLED)
                .ok()
                .map(|v| v != 0);
            let motion_power_saving = transport
                .get_property(PROP_MOTION_BASED_POWER_SAVING)
                .ok()
                .map(|v| v != 0);
            let sensor_power_mode = transport
                .get_property(PROP_MOUSE_SENSOR_POWER_MODE)
                .ok()
                .map(|v| v as u8);
            let button_debounce_algo = transport
                .get_property(PROP_BUTTON_DEBOUNCE_ALGORITHM)
                .ok()
                .filter(|&v| v <= 1)
                .map(|v| v as u8);
            let wireless_pollrate = transport
                .get_property(PROP_WIRELESS_POLLING_RATE)
                .ok()
                .and_then(pollrate_from_wire);
            let wireless_pollrate_support = transport
                .get_property(PROP_WIRELESS_POLLING_RATE_SUPPORT)
                .ok();
            let auto_sleep_enabled = transport
                .get_property(PROP_AUTO_SLEEP_ENABLED)
                .ok()
                .map(|v| v != 0);
            let auto_sleep_min = transport
                .get_property(PROP_AUTO_SLEEP_TIMEOUT)
                .ok()
                .map(|v| (v / 60000).max(1) as u16);
            Some(CorsairMouseCaps {
                dpi_stages: [s1 as u16, s2 as u16, s3 as u16, s4 as u16, s5 as u16],
                sniper_dpi,
                active_stage,
                current_dpi_x,
                current_dpi_y,
                independent_xy,
                lift_height,
                motion_sync,
                ripple_control,
                angle_snapping,
                power_saving_enabled,
                motion_power_saving,
                sensor_power_mode,
                button_debounce_algo,
                wireless_pollrate,
                wireless_pollrate_support,
                auto_sleep_enabled,
                auto_sleep_min,
            })
        } else {
            None
        };

        // Headset probes
        let sidetone_lvl = transport.get_property(PROP_SIDETONE_LEVEL).ok();
        let sidetone_mut = transport.get_property(PROP_SIDETONE_MUTED).ok();
        let mic_mut = transport.get_property(PROP_MIC_MUTED).ok();
        let anc_raw = transport.get_property(PROP_ANC_MODE).ok();
        let eq_raw = transport.get_property(PROP_ACTIVE_EQ_PRESET).ok();
        let headset = if sidetone_lvl.is_some()
            || sidetone_mut.is_some()
            || mic_mut.is_some()
            || anc_raw.is_some()
            || eq_raw.is_some()
        {
            Some(CorsairHeadsetCaps {
                sidetone_muted: sidetone_mut.map(|v| v != 0),
                sidetone_pct: sidetone_lvl.map(|v| ((v.min(1000)) / 10) as u8),
                mic_muted: mic_mut.map(|v| v != 0),
                mic_level_pct: transport
                    .get_property(PROP_MIC_LEVEL)
                    .ok()
                    .map(|v| ((v.min(1000)) / 10) as u8),
                active_eq_preset: eq_raw.map(|v| v as u8),
                anc_mode: anc_raw.filter(|&v| v <= 2).map(|v| v as u8),
            })
        } else {
            None
        };

        // Cooler / Hub probes
        let cooler_rad = transport.get_property(PROP_COOLER_RADIATOR_SIZE).ok();
        let cooler_pump = transport.get_property(PROP_COOLER_PUMP_VERSION).ok();
        let corsair_device_id = transport.get_property(PROP_CORSAIR_DEVICE_ID).ok();
        let cooler =
            if cooler_rad.is_some() || cooler_pump.is_some() || is_bragi_cooling_hub_pid(pid) {
                Some(CorsairCoolerCaps {
                    product_line_id: transport.get_property(PROP_COOLER_PRODUCT_LINE).ok(),
                    pump_version_id: cooler_pump,
                    radiator_size: cooler_rad,
                    corsair_device_id,
                })
            } else {
                None
            };

        // Classify device type from probed hardware capabilities (with known Bragi hub PIDs)
        let lower_name = transport.product_name.to_ascii_lowercase();
        let kind = if mouse.is_some() || lower_name.contains("mouse") {
            CorsairDeviceKind::Mouse
        } else if headset.is_some()
            || lower_name.contains("headset")
            || lower_name.contains("virtuoso")
            || lower_name.contains("hs80")
        {
            CorsairDeviceKind::Headset
        } else if cooler.is_some()
            || is_bragi_cooling_hub_pid(pid)
            || lower_name.contains("commander")
            || lower_name.contains("icue link")
            || lower_name.contains("capellix")
        {
            CorsairDeviceKind::CoolerHub
        } else if subdev_bitmap != 0 && layout_raw.is_none() && hw_winlock.is_none() {
            CorsairDeviceKind::Dongle
        } else if layout_raw.is_some()
            || hw_winlock.is_some()
            || lower_name.contains("keyboard")
            || lower_name.contains("k70")
            || lower_name.contains("k65")
            || lower_name.contains("k100")
        {
            CorsairDeviceKind::Keyboard
        } else {
            CorsairDeviceKind::Generic
        };

        let (lighting_endpoint, generic_led_count) = match kind {
            CorsairDeviceKind::CoolerHub => (LightingEndpoint::Triplets0x22, 34),
            CorsairDeviceKind::Mouse => (LightingEndpoint::Planar0x01, 4),
            CorsairDeviceKind::Headset => (LightingEndpoint::Planar0x01, 2),
            _ => (LightingEndpoint::Planar0x01, 0),
        };

        let display_name = if subdevice_id > 0 {
            format!(
                "Corsair {} Sans-fil (0x{:04X} #{subdevice_id})",
                kind.label(),
                pid
            )
        } else {
            transport.product_name.clone()
        };

        let uniq = device_uniq(&transport.serial, &transport.path);
        let id = format!("corsair_{:04X}_{:04X}_sub{}_{uniq}", vid, pid, subdevice_id);

        let info = CorsairDeviceInfo {
            id,
            vid,
            pid,
            subdevice_id,
            product_name: display_name,
            serial: transport.serial.clone(),
            kind,
            firmware_version: format_fw_version(fw_raw),
            bootloader_version: format_fw_version(bld_raw),
            layout: layout_from_wire(layout_raw.unwrap_or(0)),
            mode,
            pollrate: poll_raw.and_then(pollrate_from_wire),
            max_pollrate: max_poll_raw.and_then(pollrate_from_wire),
            hw_brightness_raw,
            brightness_is_coarse,
            out_report_len: transport.out_report_len(),
            in_report_len: transport.in_report_len(),
            lighting_endpoint,
            generic_led_count,
            battery_pct,
            battery_status,
            hw_winlock,
            winlock_shortcuts_mask,
            debounce_enabled,
            debounce_timeout_ms,
            release_debounce_enabled,
            release_debounce_timeout_ms,
            esports_switch_on,
            active_hw_profile,
            storage_total_kb,
            storage_free_kb,
            flashtap_supported,
            flashtap_enabled,
            flashtap_mode,
            flashtap_probe,
            rapid_trigger_supported,
            rapid_trigger_enabled,
            game_mode_enabled,
            frow_lock_enabled,
            ms_dynamic_lighting,
            screen_brightness_pct,
            hwp_profiles: Vec::new(),
            mouse,
            headset,
            cooler,
        };

        info!(
            "Corsair Bragi détecté : {} [{}] ({:04X}:{:04X}, sub={}, FW {})",
            info.product_name,
            info.kind.label(),
            info.vid,
            info.pid,
            info.subdevice_id,
            info.firmware_version
        );

        // A hub's fans/pump are NOT controlled here: they belong to the experimental
        // `corsair_cooling` driver (`bragi_cooling::CorsairHubCoolingDevice`) until validated
        // on hardware. This device only carries the hub's lighting.
        let mut dev = Self {
            transport: SharedTransport::new(transport),
            info,
            lighting_handle_open: false,
            last_keepalive: Instant::now(),
            restore_hw_on_drop: true,
        };
        if dev.info.kind == CorsairDeviceKind::Keyboard && dev.info.storage_total_kb.is_some() {
            let _ = dev.reload_hwp_profiles();
        }
        Ok((dev, subdev_bitmap))
    }

    /// Read all onboard hardware profiles from Bragi v2 Flash (safe read-only session).
    pub fn reload_hwp_profiles(&mut self) -> Result<(), BragiError> {
        let profs = self.with_flash_session(crate::hwp::read_all_hwp_profiles)?;
        self.info.hwp_profiles = profs;
        Ok(())
    }

    /// Flash a new onboard Hardware Lighting Effect (and optional name) directly into the keyboard's internal flash!
    #[allow(clippy::too_many_arguments)] // same parameters as `hwp`, which this only forwards to
    pub fn flash_hwp_lighting(
        &mut self,
        profile_idx: usize,
        kind: crate::hwp::HwpLightingKind,
        primary: Rgb,
        secondary: Rgb,
        speed: u8,
        direction: u8,
        new_name: Option<&str>,
    ) -> Result<(), BragiError> {
        let prof = self
            .info
            .hwp_profiles
            .get(profile_idx)
            .cloned()
            .ok_or(BragiError::Protocol(0x01, "Index profil matériel invalide"))?;

        self.with_flash_session(|t| {
            crate::hwp::flash_hwp_profile_lighting(
                t, &prof, kind, primary, secondary, speed, direction, new_name,
            )
        })?;
        // Reload profiles & re-trigger active HW profile so MCU immediately renders the new flash effect!
        let _ = self.reload_hwp_profiles();
        let active = self.info.active_hw_profile.unwrap_or(0);
        let _ = self.set_active_hw_profile(active);
        Ok(())
    }

    pub fn set_restore_hw_on_drop(&mut self, restore: bool) {
        self.restore_hw_on_drop = restore;
    }

    pub fn hw_brightness_pct(&self) -> u8 {
        match self.info.hw_brightness_raw {
            Some(v) if self.info.brightness_is_coarse => match v {
                0 => 0,
                1 => 33,
                2 => 66,
                _ => 100,
            },
            Some(v) => ((v.min(1000)) / 10) as u8,
            None => 100,
        }
    }

    pub fn set_mode(&mut self, mode: OperatingMode) -> Result<(), BragiError> {
        if mode == OperatingMode::Hardware {
            let _ = self.transport.close_handle(HANDLE_LIGHTING);
            self.lighting_handle_open = false;
        }
        if self.info.mode == mode {
            if mode == OperatingMode::Software {
                self.ensure_lighting_handle()?;
            }
            return Ok(());
        }
        let wire = match mode {
            OperatingMode::Hardware => MODE_HARDWARE,
            OperatingMode::Software => MODE_SOFTWARE,
        };
        self.transport.set_property(PROP_MODE, wire)?;
        self.info.mode = mode;

        if mode == OperatingMode::Software {
            self.ensure_lighting_handle()?;
            if self.info.hw_brightness_raw == Some(0) {
                let _ = self.set_hw_brightness_pct(100);
            }
            self.last_keepalive = Instant::now();
        }
        Ok(())
    }

    fn ensure_lighting_handle(&mut self) -> Result<(), BragiError> {
        if self.lighting_handle_open {
            return Ok(());
        }
        let res = match self.info.lighting_endpoint {
            LightingEndpoint::Triplets0x22 => RES_LIGHTING_TRIPLETS,
            LightingEndpoint::Planar0x01 => RES_LIGHTING_PLANAR,
        };
        let code = self.transport.open_handle(HANDLE_LIGHTING, res)?;
        if code != ERR_OK {
            let (alt_ep, alt_res) = match self.info.lighting_endpoint {
                LightingEndpoint::Triplets0x22 => {
                    (LightingEndpoint::Planar0x01, RES_LIGHTING_PLANAR)
                }
                LightingEndpoint::Planar0x01 => {
                    (LightingEndpoint::Triplets0x22, RES_LIGHTING_TRIPLETS)
                }
            };
            let code2 = self.transport.open_handle(HANDLE_LIGHTING, alt_res)?;
            if code2 != ERR_OK {
                return Err(BragiError::from_code(code2));
            }
            self.info.lighting_endpoint = alt_ep;
        }
        self.lighting_handle_open = true;
        Ok(())
    }

    pub fn set_pollrate(&mut self, rate: PollingRate) -> Result<(), BragiError> {
        if let Some(max) = self.info.max_pollrate
            && rate > max
        {
            return Err(BragiError::PollrateExceedsMax(rate.hz(), max.hz()));
        }
        if self.info.pollrate == Some(rate) {
            return Ok(());
        }
        let send_res = self
            .transport
            .set_property(PROP_POLLRATE, pollrate_to_wire(rate));

        // Changing USB polling rate on AXON/Bragi keyboards triggers a USB re-enumeration that
        // invalidates the open HID handle (`os error 1167`). Wait briefly and re-open cleanly.
        if !self.transport.with(|t| t.path.starts_with("mock://")) {
            match send_res {
                Ok(()) | Err(BragiError::Hid(_)) | Err(BragiError::Timeout) => {
                    let was_sw = self.info.mode == OperatingMode::Software;
                    self.lighting_handle_open = false;
                    std::thread::sleep(Duration::from_millis(450));
                    self.transport.reopen()?;
                    if was_sw {
                        // USB re-enumeration drops the MCU's software mode and clears LED RAM:
                        // run the full Software transition (PROP_MODE + CTRL_REG + HANDLE_LIGHTING).
                        self.info.mode = OperatingMode::Hardware;
                        if self.set_mode(OperatingMode::Software).is_err() {
                            std::thread::sleep(Duration::from_millis(150));
                            let _ = self.set_mode(OperatingMode::Software);
                        }
                    }
                    let actual = self
                        .transport
                        .get_property(PROP_POLLRATE)
                        .ok()
                        .and_then(pollrate_from_wire);
                    if let Err(orig_err) = send_res
                        && actual != Some(rate)
                    {
                        return Err(orig_err);
                    }
                }
                Err(e) => return Err(e),
            }
        } else {
            send_res?;
        }

        self.info.pollrate = Some(rate);
        Ok(())
    }

    pub fn set_hw_brightness_pct(&mut self, pct: u8) -> Result<(), BragiError> {
        let pct = pct.min(100);
        if self.info.brightness_is_coarse {
            let level = match pct {
                0 => 0,
                1..=33 => 1,
                34..=66 => 2,
                _ => 3,
            };
            self.transport.set_property(PROP_BRIGHTNESS_COARSE, level)?;
            self.info.hw_brightness_raw = Some(level as u32);
        } else {
            let val = (pct as u16) * 10;
            self.transport.set_property(PROP_BRIGHTNESS, val)?;
            self.info.hw_brightness_raw = Some(val as u32);
        }
        Ok(())
    }

    pub fn set_hw_winlock(&mut self, enabled: bool) -> Result<(), BragiError> {
        self.transport
            .set_property(PROP_WINLOCK_ENABLED, u16::from(enabled))?;
        self.info.hw_winlock = Some(enabled);
        Ok(())
    }

    /// Enable / disable FlashTap (hardware SOCD: the most recent of the two opposing keys wins,
    /// resolved inside the keyboard, invisible to anti-cheats).
    ///
    /// Defensive: the property must currently hold 0 or 1 (anything else means it is not a plain
    /// switch on this firmware and nothing is written), and the new value is read back.
    pub fn set_flashtap(&mut self, enabled: bool) -> Result<(), BragiError> {
        let current = self.transport.get_property(PROP_FLASHTAP_ENABLED)?;
        if flashtap_state_from_raw(current).is_none() {
            return Err(BragiError::Protocol(
                ERR_INVALID_VALUE,
                "Valeur FlashTap inattendue sur ce firmware : écriture refusée",
            ));
        }
        self.transport
            .set_property(PROP_FLASHTAP_ENABLED, u16::from(enabled))?;
        let readback = self.transport.get_property(PROP_FLASHTAP_ENABLED)?;
        if flashtap_state_from_raw(readback) != Some(enabled) {
            return Err(BragiError::Protocol(
                ERR_INVALID_VALUE,
                "Le clavier n'a pas confirmé le changement FlashTap",
            ));
        }
        self.info.flashtap_enabled = Some(enabled);
        Ok(())
    }

    /// Set FlashTap priority mode (`0=Neutral`, `1=LastPriority`, `2=FirstPriority`).
    pub fn set_flashtap_mode(&mut self, mode: u8) -> Result<(), BragiError> {
        let clamped = mode.min(2);
        self.transport
            .set_property(PROP_FLASHTAP_MODE, clamped as u16)?;
        self.info.flashtap_mode = Some(clamped);
        Ok(())
    }

    pub fn set_rapid_trigger(&mut self, enabled: bool) -> Result<(), BragiError> {
        self.transport
            .set_property(PROP_RAPID_TRIGGER_ENABLED, u16::from(enabled))?;
        self.info.rapid_trigger_enabled = Some(enabled);
        Ok(())
    }

    pub fn set_game_mode(&mut self, enabled: bool) -> Result<(), BragiError> {
        self.transport
            .set_property(PROP_GAME_MODE_ENABLED, u16::from(enabled))?;
        self.info.game_mode_enabled = Some(enabled);
        Ok(())
    }

    pub fn set_frow_lock(&mut self, enabled: bool) -> Result<(), BragiError> {
        self.transport
            .set_property_ext(PROP_EXT_FROW_LOCK_ENABLED, u32::from(enabled))?;
        self.info.frow_lock_enabled = Some(enabled);
        Ok(())
    }

    pub fn set_ms_dynamic_lighting(&mut self, mode: u8) -> Result<(), BragiError> {
        self.transport
            .set_property(PROP_MS_DYNAMIC_LIGHTING_MODE, mode as u16)?;
        self.info.ms_dynamic_lighting = Some(mode);
        Ok(())
    }

    pub fn set_screen_brightness_pct(&mut self, pct: u8) -> Result<(), BragiError> {
        let clamped = pct.min(100);
        self.transport
            .set_property_ext(PROP_EXT_SCREEN_BRIGHTNESS, (clamped as u32) * 10)?;
        self.info.screen_brightness_pct = Some(clamped);
        Ok(())
    }

    pub fn set_release_debounce(
        &mut self,
        enabled: bool,
        timeout_ms: u8,
    ) -> Result<(), BragiError> {
        self.transport
            .set_property(PROP_RELEASE_DEBOUNCE_ENABLED, u16::from(enabled))?;
        if enabled {
            self.transport
                .set_property(PROP_RELEASE_DEBOUNCE_TIMEOUT, timeout_ms as u16)?;
        }
        self.info.release_debounce_enabled = Some(enabled);
        self.info.release_debounce_timeout_ms = Some(timeout_ms);
        Ok(())
    }

    /// Refresh live battery level and charging status from the device.
    pub fn refresh_battery(&mut self) {
        if let Ok(v) = self.transport.get_property(PROP_BATTERY_LEVEL) {
            self.info.battery_pct = Some(((v.min(1000)) / 10) as u8);
        }
        if let Ok(s) = self.transport.get_property(PROP_BATTERY_STATUS) {
            self.info.battery_status = Some(s as u8);
        }
    }

    pub fn set_winlock_shortcuts(&mut self, mask: u8) -> Result<(), BragiError> {
        self.transport
            .set_property(PROP_WINLOCK_DISABLED_SHORTCUTS, mask as u16)?;
        self.info.winlock_shortcuts_mask = Some(mask);
        Ok(())
    }

    pub fn set_hw_debounce(&mut self, enabled: bool, timeout_ms: u8) -> Result<(), BragiError> {
        self.transport
            .set_property(PROP_PRESS_DEBOUNCE_ENABLED, u16::from(enabled))?;
        if enabled {
            self.transport
                .set_property(PROP_PRESS_DEBOUNCE_TIMEOUT, timeout_ms as u16)?;
        }
        self.info.debounce_enabled = Some(enabled);
        self.info.debounce_timeout_ms = Some(timeout_ms);
        Ok(())
    }

    pub fn set_active_hw_profile(&mut self, idx: u8) -> Result<(), BragiError> {
        self.transport
            .set_property(PROP_ACTIVE_HW_PROFILE, idx as u16)?;
        self.info.active_hw_profile = Some(idx);
        Ok(())
    }

    pub fn set_indicator_color(&mut self, prop_id: u8, color: Rgb) -> Result<(), BragiError> {
        let packed = (color.r as u32) | ((color.g as u32) << 8) | ((color.b as u32) << 16);
        self.transport.set_property_u32(prop_id, packed)?;
        Ok(())
    }

    /// Execute a batch of flash file operations inside a single Software-mode session,
    /// guaranteed by an RAII guard to restore Hardware mode even on early return or panic.
    pub fn with_flash_session<T, F: FnOnce(&mut BragiTransport) -> Result<T, BragiError>>(
        &mut self,
        f: F,
    ) -> Result<T, BragiError> {
        let was_hw = self.info.mode == OperatingMode::Hardware;
        if self.lighting_handle_open {
            let _ = self.transport.close_handle(HANDLE_LIGHTING);
            self.lighting_handle_open = false;
        }
        if was_hw {
            self.transport.set_property(PROP_MODE, MODE_SOFTWARE)?;
            self.info.mode = OperatingMode::Software;
            std::thread::sleep(Duration::from_millis(60));
            self.transport.drain_input();
        }

        struct FlashModeGuard<'a> {
            dev: &'a mut CorsairDevice,
            restore_hw: bool,
        }
        impl Drop for FlashModeGuard<'_> {
            fn drop(&mut self) {
                self.dev.lighting_handle_open = false;
                if self.restore_hw
                    && self.dev.info.mode == OperatingMode::Software
                    && self
                        .dev
                        .transport
                        .set_property(PROP_MODE, MODE_HARDWARE)
                        .is_ok()
                {
                    self.dev.info.mode = OperatingMode::Hardware;
                }
            }
        }

        let mut guard = FlashModeGuard {
            dev: self,
            restore_hw: was_hw,
        };
        let res = guard.dev.transport.with(f);
        guard.dev.lighting_handle_open = false;
        if was_hw {
            guard.restore_hw = false;
            guard.dev.transport.set_property(PROP_MODE, MODE_HARDWARE)?;
            guard.dev.info.mode = OperatingMode::Hardware;
        }
        res
    }

    // ---- Universal Bragi Mouse Controls ----
    pub fn set_mouse_dpi_stage(&mut self, stage_idx: u8, dpi: u16) -> Result<(), BragiError> {
        let prop = match stage_idx {
            0 => PROP_DPI_STAGE_1,
            1 => PROP_DPI_STAGE_2,
            2 => PROP_DPI_STAGE_3,
            3 => PROP_DPI_STAGE_4,
            4 => PROP_DPI_STAGE_5,
            _ => PROP_DPI_STAGE_SNIPER,
        };
        let clamped = dpi.clamp(100, 30000);
        self.transport.set_property(prop, clamped)?;
        if let Some(m) = self.info.mouse.as_mut() {
            if (stage_idx as usize) < 5 {
                m.dpi_stages[stage_idx as usize] = clamped;
            } else {
                m.sniper_dpi = Some(clamped);
            }
        }
        Ok(())
    }

    pub fn set_mouse_active_stage(&mut self, stage_idx: u8) -> Result<(), BragiError> {
        let idx = stage_idx.min(4);
        self.transport
            .set_property(PROP_DPI_CURRENT_STAGE, idx as u16)?;
        if let Some(m) = self.info.mouse.as_mut() {
            m.active_stage = idx;
            m.current_dpi_x = Some(m.dpi_stages[idx as usize]);
        }
        Ok(())
    }

    pub fn set_mouse_dpi_stage_xy(
        &mut self,
        stage_idx: u8,
        x: u16,
        y: u16,
    ) -> Result<(), BragiError> {
        let cx = x.clamp(100, 30000);
        let cy = y.clamp(100, 30000);
        let indep = self.info.mouse.as_ref().is_some_and(|m| m.independent_xy);
        if indep && cx != cy {
            let (px, py) = match stage_idx {
                0 => (PROP_DPI_STAGE_1_X, PROP_DPI_STAGE_1_Y),
                1 => (PROP_DPI_STAGE_2_X, PROP_DPI_STAGE_2_Y),
                2 => (PROP_DPI_STAGE_3_X, PROP_DPI_STAGE_3_Y),
                3 => (PROP_DPI_STAGE_4_X, PROP_DPI_STAGE_4_Y),
                4 => (PROP_DPI_STAGE_5_X, PROP_DPI_STAGE_5_Y),
                _ => (PROP_DPI_STAGE_SNIPER_X, PROP_DPI_STAGE_SNIPER_Y),
            };
            self.transport.set_property(px, cx)?;
            self.transport.set_property(py, cy)?;
            if let Some(m) = self.info.mouse.as_mut() {
                if (stage_idx as usize) < 5 {
                    m.dpi_stages[stage_idx as usize] = cx;
                } else {
                    m.sniper_dpi = Some(cx);
                }
                if m.active_stage == stage_idx {
                    m.current_dpi_x = Some(cx);
                    m.current_dpi_y = Some(cy);
                }
            }
            return Ok(());
        }
        self.set_mouse_dpi_stage(stage_idx, cx)
    }

    pub fn set_mouse_lift_height(&mut self, level: u8) -> Result<(), BragiError> {
        let clamped = level.clamp(1, 7);
        self.transport
            .set_property(PROP_LIFT_HEIGHT, clamped as u16)?;
        if let Some(m) = self.info.mouse.as_mut() {
            m.lift_height = Some(clamped);
        }
        Ok(())
    }

    pub fn set_mouse_angle_snapping(&mut self, enabled: bool) -> Result<(), BragiError> {
        self.transport
            .set_property(PROP_ANGLE_SNAPPING_ENABLED, u16::from(enabled))?;
        if let Some(m) = self.info.mouse.as_mut() {
            m.angle_snapping = Some(enabled);
        }
        Ok(())
    }

    pub fn set_mouse_motion_sync(&mut self, enabled: bool) -> Result<(), BragiError> {
        self.transport
            .set_property_ext(PROP_EXT_MOTION_SYNC, u32::from(enabled))?;
        if let Some(m) = self.info.mouse.as_mut() {
            m.motion_sync = Some(enabled);
        }
        Ok(())
    }

    pub fn set_mouse_ripple_control(&mut self, enabled: bool) -> Result<(), BragiError> {
        self.transport
            .set_property_ext(PROP_EXT_RIPPLE_CONTROL, u32::from(enabled))?;
        if let Some(m) = self.info.mouse.as_mut() {
            m.ripple_control = Some(enabled);
        }
        Ok(())
    }

    pub fn set_mouse_power_saving(&mut self, enabled: bool) -> Result<(), BragiError> {
        self.transport
            .set_property(PROP_POWER_SAVING_ENABLED, u16::from(enabled))?;
        if let Some(m) = self.info.mouse.as_mut() {
            m.power_saving_enabled = Some(enabled);
        }
        Ok(())
    }

    pub fn set_mouse_motion_power_saving(&mut self, enabled: bool) -> Result<(), BragiError> {
        self.transport
            .set_property(PROP_MOTION_BASED_POWER_SAVING, u16::from(enabled))?;
        if let Some(m) = self.info.mouse.as_mut() {
            m.motion_power_saving = Some(enabled);
        }
        Ok(())
    }

    pub fn set_mouse_auto_sleep(&mut self, enabled: bool, minutes: u16) -> Result<(), BragiError> {
        let clamped_min = minutes.clamp(1, 60);
        self.transport
            .set_property(PROP_AUTO_SLEEP_ENABLED, u16::from(enabled))?;
        if enabled {
            self.transport
                .set_property_u32(PROP_AUTO_SLEEP_TIMEOUT, u32::from(clamped_min) * 60_000)?;
        }
        if let Some(m) = self.info.mouse.as_mut() {
            m.auto_sleep_enabled = Some(enabled);
            m.auto_sleep_min = Some(clamped_min);
        }
        Ok(())
    }

    pub fn set_mouse_sensor_power_mode(&mut self, mode: u8) -> Result<(), BragiError> {
        self.transport
            .set_property(PROP_MOUSE_SENSOR_POWER_MODE, mode as u16)?;
        if let Some(m) = self.info.mouse.as_mut() {
            m.sensor_power_mode = Some(mode);
        }
        Ok(())
    }

    pub fn set_mouse_debounce_algo(&mut self, algo: u8) -> Result<(), BragiError> {
        let clamped = algo.min(1);
        self.transport
            .set_property(PROP_BUTTON_DEBOUNCE_ALGORITHM, clamped as u16)?;
        if let Some(m) = self.info.mouse.as_mut() {
            m.button_debounce_algo = Some(clamped);
        }
        Ok(())
    }

    pub fn set_mouse_wireless_pollrate(&mut self, rate: PollingRate) -> Result<(), BragiError> {
        self.transport
            .set_property(PROP_WIRELESS_POLLING_RATE, pollrate_to_wire(rate))?;
        if let Some(m) = self.info.mouse.as_mut() {
            m.wireless_pollrate = Some(rate);
        }
        Ok(())
    }

    // ---- Universal Bragi Headset Controls ----
    pub fn set_headset_sidetone(&mut self, pct: u8, muted: bool) -> Result<(), BragiError> {
        let clamped = pct.min(100);
        let _ = self
            .transport
            .set_property(PROP_SIDETONE_MUTED, u16::from(muted));
        self.transport
            .set_property(PROP_SIDETONE_LEVEL, (clamped as u16) * 10)?;
        if let Some(h) = self.info.headset.as_mut() {
            h.sidetone_muted = Some(muted);
            h.sidetone_pct = Some(clamped);
        }
        Ok(())
    }

    pub fn set_headset_mic_muted(&mut self, muted: bool) -> Result<(), BragiError> {
        self.transport
            .set_property(PROP_MIC_MUTED, u16::from(muted))?;
        if let Some(h) = self.info.headset.as_mut() {
            h.mic_muted = Some(muted);
        }
        Ok(())
    }

    pub fn set_headset_mic_level(&mut self, pct: u8) -> Result<(), BragiError> {
        let clamped = pct.min(100);
        self.transport
            .set_property(PROP_MIC_LEVEL, (clamped as u16) * 10)?;
        if let Some(h) = self.info.headset.as_mut() {
            h.mic_level_pct = Some(clamped);
        }
        Ok(())
    }

    pub fn set_headset_anc_mode(&mut self, mode: u8) -> Result<(), BragiError> {
        let clamped = mode.min(2);
        self.transport.set_property(PROP_ANC_MODE, clamped as u16)?;
        if let Some(h) = self.info.headset.as_mut() {
            h.anc_mode = Some(clamped);
        }
        Ok(())
    }

    pub fn set_headset_eq_preset(&mut self, preset: u8) -> Result<(), BragiError> {
        let clamped = preset.min(4);
        self.transport
            .set_property(PROP_ACTIVE_EQ_PRESET, clamped as u16)?;
        if let Some(h) = self.info.headset.as_mut() {
            h.active_eq_preset = Some(clamped);
        }
        Ok(())
    }

    pub fn tick_keepalive(&mut self) {
        let interval = if self.info.kind == CorsairDeviceKind::CoolerHub {
            Duration::from_secs(25)
        } else {
            KEEPALIVE
        };
        if self.info.mode == OperatingMode::Software && self.last_keepalive.elapsed() >= interval {
            if let Err(e) = self.transport.send_keepalive() {
                warn!("Keepalive Bragi échoué: {e}");
            }
            self.last_keepalive = Instant::now();
        }
    }

    /// Render an `RgbEffectConfig` to a Corsair Bragi keyboard / RGB device.
    pub fn render_effect(
        &mut self,
        effect: &RgbEffectConfig,
        t_sec: f64,
    ) -> Result<(), BragiError> {
        self.render_custom_frame(|led_idx, nx, ny, _id| effect.sample(led_idx, nx, ny, t_sec))
    }

    /// Render a custom per-key RGB frame (used for Ambilight Screen Sync & Reactive Typing Ripples).
    pub fn render_custom_frame<F>(&mut self, sampler: F) -> Result<(), BragiError>
    where
        F: Fn(usize, f32, f32, &str) -> Rgb,
    {
        if self.info.kind != CorsairDeviceKind::Keyboard {
            return Ok(());
        }
        let layout = layout_for_device(self.info.vid, self.info.pid);
        let (led_count, keys) = match layout {
            Some(l) => (l.led_count, l.keys),
            None => (K70_TKL_LED_COUNT, K70_TKL_KEYS),
        };

        let base_sample = sampler(0, 0.5, 0.5, "");
        let mut frame = vec![base_sample; led_count];
        for key in keys {
            if key.led_index < led_count {
                frame[key.led_index] = sampler(key.led_index, key.norm_x(), key.norm_y(), key.id);
            }
        }
        self.write_raw_frame(&frame)
    }

    pub(crate) fn active_keymap(&self) -> (usize, Vec<KeyDef>) {
        let desc = layout_for_device(self.info.vid, self.info.pid).unwrap_or(KeyboardLayoutDesc {
            name: "Corsair Bragi",
            led_count: K70_TKL_LED_COUNT,
            keys: K70_TKL_KEYS,
        });
        (desc.led_count, keys_for_layout(&desc, self.info.layout))
    }

    /// Take over the LEDs, ready for a frame.
    fn enter_software(&mut self) -> Result<(), BragiError> {
        if self.info.mode != OperatingMode::Software {
            self.set_mode(OperatingMode::Software)?;
        }
        self.ensure_lighting_handle()
    }

    pub(crate) fn write_raw_frame(&mut self, frame: &[Rgb]) -> Result<(), BragiError> {
        self.enter_software()?;
        self.tick_keepalive();
        let payload = frame_payload(self.info.lighting_endpoint, frame);
        self.transport.write_handle_data(HANDLE_LIGHTING, &payload)
    }

    /// Streams the frames of a keyboard, on the same transport as this device.
    pub(crate) fn keyboard_sink(&mut self) -> Result<KeyboardSink, BragiError> {
        self.enter_software()?;
        Ok(KeyboardSink {
            transport: self.transport.clone(),
            endpoint: self.info.lighting_endpoint,
            keymap: self.active_keymap(),
            last_keepalive: Instant::now(),
        })
    }

    #[cfg(test)]
    pub(crate) fn from_test_transport(transport: BragiTransport, info: CorsairDeviceInfo) -> Self {
        Self {
            transport: SharedTransport::new(transport),
            info,
            lighting_handle_open: false,
            last_keepalive: Instant::now(),
            restore_hw_on_drop: false,
        }
    }
}

impl Drop for CorsairDevice {
    fn drop(&mut self) {
        if self.restore_hw_on_drop && self.info.mode == OperatingMode::Software {
            let _ = self.set_mode(OperatingMode::Hardware);
        }
    }
}

/// FlashTap state from the raw `0xFB` property: only 0 / 1 are accepted as a valid switch.
pub(crate) fn flashtap_state_from_raw(raw: u32) -> Option<bool> {
    match raw {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

#[cfg(test)]
mod flashtap_tests {
    use super::flashtap_state_from_raw;

    #[test]
    fn only_boolean_values_are_a_flashtap_switch() {
        assert_eq!(flashtap_state_from_raw(0), Some(false));
        assert_eq!(flashtap_state_from_raw(1), Some(true));
        assert_eq!(flashtap_state_from_raw(2), None);
        assert_eq!(flashtap_state_from_raw(0x0101), None);
    }
}
