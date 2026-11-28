//! Legacy Corsair USB / Wireless RF Headsets (Void Pro / Void Elite / HS70 / HS70 Pro).
//!
//! Protocol verified from `LegacyProtocols.dll`:
//! - Input reports: `0x64` State (battery & charging), `0x65` DeviceMode, `0x66` FwVersion.
//! - Output reports: `0xC8` SetOperatingMode, `0xC9` RequestData, `0xCA` SetValue
//!   (`EqIndex=1, Surround=2, Mic=3, AudioInd=4, Sidetone=5`), `0xCB` DirectLedControl.

use crate::model::{CORSAIR_EQ_FREQS_HZ, CORSAIR_EQ_PRESETS};
use crate::proto::CORSAIR_VID;
use crate::transport::HidIo;
use anyhow::{Context, Result, bail};
use hidapi::HidApi;
use opengear_core::Rgb;
use opengear_core::audio::{EqInfo, EqPresetInfo, Equalizer};
use opengear_core::driver::{
    ChoiceOption, Connection, Device, DeviceInfo, DeviceKind, DeviceSpec, DeviceStatus, Section,
    Setting, Value, setting_ids,
};
use opengear_core::lighting::{Lighting, Zone};
use std::ffi::CString;

const REPORT_SET_MODE: u8 = 0xC8;
const REPORT_REQUEST_DATA: u8 = 0xC9;
const REPORT_SET_VALUE: u8 = 0xCA;
const REPORT_DIRECT_LED: u8 = 0xCB;

const PARAM_EQ_INDEX: u8 = 0x01;
const PARAM_SURROUND: u8 = 0x02;
const PARAM_MIC: u8 = 0x03;
const PARAM_AUDIO_IND: u8 = 0x04;
const PARAM_SIDETONE: u8 = 0x05;

const SETTING_SURROUND: &str = "corsair.legacy_headset.surround";
const SETTING_AUDIO_IND: &str = "corsair.legacy_headset.audio_ind";
const SETTING_EQ_PRESET: &str = "corsair.legacy_headset.eq_preset";

pub struct LegacyHeadsetModel {
    pub pid: u16,
    pub name: &'static str,
    pub has_rgb: bool,
    pub wireless: bool,
}

const LEGACY_HEADSETS: &[LegacyHeadsetModel] = &[
    LegacyHeadsetModel {
        pid: 0x0A14,
        name: "Corsair VOID PRO Wireless",
        has_rgb: true,
        wireless: true,
    },
    LegacyHeadsetModel {
        pid: 0x0A16,
        name: "Corsair VOID PRO USB",
        has_rgb: true,
        wireless: false,
    },
    LegacyHeadsetModel {
        pid: 0x0A17,
        name: "Corsair VOID PRO Wireless SE",
        has_rgb: true,
        wireless: true,
    },
    LegacyHeadsetModel {
        pid: 0x0A38,
        name: "Corsair HS70 Wireless",
        has_rgb: false,
        wireless: true,
    },
    LegacyHeadsetModel {
        pid: 0x0A4F,
        name: "Corsair HS70 PRO Wireless",
        has_rgb: false,
        wireless: true,
    },
    LegacyHeadsetModel {
        pid: 0x0A51,
        name: "Corsair VOID ELITE Wireless",
        has_rgb: true,
        wireless: true,
    },
    LegacyHeadsetModel {
        pid: 0x0A52,
        name: "Corsair VOID ELITE USB",
        has_rgb: true,
        wireless: false,
    },
    LegacyHeadsetModel {
        pid: 0x0A55,
        name: "Corsair VOID ELITE Wireless",
        has_rgb: true,
        wireless: true,
    },
];

pub fn legacy_headset_model(pid: u16) -> Option<&'static LegacyHeadsetModel> {
    LEGACY_HEADSETS.iter().find(|m| m.pid == pid)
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

pub struct CorsairLegacyHeadsetDevice {
    id: String,
    model: String,
    serial: String,
    wireless: bool,
    has_rgb: bool,
    io: Box<dyn HidIo>,
    battery_pct: Option<u8>,
    charging: Option<bool>,
    sidetone_pct: u8,
    surround_on: bool,
    audio_ind_on: bool,
    eq_preset: u8,
}

impl CorsairLegacyHeadsetDevice {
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
            let Some(spec) = legacy_headset_model(pid) else {
                continue;
            };
            // Vendor control interface on legacy Corsair headsets uses UsagePage >= 0xFF00.
            if info.usage_page() < 0xFF00 {
                continue;
            }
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
                format!("corsair_legacy_hs_{pid:04X}_{serial}"),
                model,
                serial,
                spec.wireless,
                spec.has_rgb,
                Box::new(HidApiRaw(dev)),
            );
            d.poll_battery();
            out.push(d);
        }
        out
    }

    pub(crate) fn from_io(
        id: String,
        model: String,
        serial: String,
        wireless: bool,
        has_rgb: bool,
        io: Box<dyn HidIo>,
    ) -> Self {
        Self {
            id,
            model,
            serial,
            wireless,
            has_rgb,
            io,
            battery_pct: None,
            charging: None,
            sidetone_pct: 0,
            surround_on: false,
            audio_ind_on: true,
            eq_preset: 0,
        }
    }

    fn send_cmd(&self, report_id: u8, payload: &[u8]) -> Result<()> {
        let mut pkt = [0u8; 64];
        pkt[0] = report_id;
        let copy = payload.len().min(63);
        pkt[1..1 + copy].copy_from_slice(&payload[..copy]);
        self.io
            .write(&pkt)
            .context("Écriture HID casque Corsair Legacy")?;
        Ok(())
    }

    pub(crate) fn poll_battery(&mut self) {
        if !self.wireless {
            return;
        }
        if self.send_cmd(REPORT_REQUEST_DATA, &[0x64]).is_err() {
            return;
        }
        let mut rx = [0u8; 64];
        if let Ok(n) = self.io.read_timeout(&mut rx, 120)
            && n >= 5
            && rx[0] == 0x64
        {
            let raw = rx[2];
            let pct = (raw & 0x7F).min(100);
            self.battery_pct = Some(pct);
            self.charging = Some((raw & 0x80) != 0 || rx[4] == 4 || rx[4] == 5);
        }
    }

    pub fn set_sidetone(&mut self, pct: u8) -> Result<()> {
        let clamped = pct.min(100);
        // Legacy headsets map 0..100% to 0xC8..0xFF (200..255)
        let wire = 200u8.saturating_add(((u16::from(clamped) * 55) / 100) as u8);
        self.send_cmd(REPORT_SET_VALUE, &[PARAM_SIDETONE, wire])?;
        self.sidetone_pct = clamped;
        Ok(())
    }

    pub fn set_surround(&mut self, enabled: bool) -> Result<()> {
        self.send_cmd(REPORT_SET_VALUE, &[PARAM_SURROUND, u8::from(enabled)])?;
        self.surround_on = enabled;
        Ok(())
    }

    pub fn set_audio_indication(&mut self, enabled: bool) -> Result<()> {
        self.send_cmd(REPORT_SET_VALUE, &[PARAM_AUDIO_IND, u8::from(enabled)])?;
        self.audio_ind_on = enabled;
        Ok(())
    }

    pub fn set_eq_preset(&mut self, idx: u8) -> Result<()> {
        let clamped = idx.min(4);
        self.send_cmd(REPORT_SET_VALUE, &[PARAM_EQ_INDEX, clamped])?;
        self.eq_preset = clamped;
        Ok(())
    }

    pub fn set_mic_enabled(&mut self, enabled: bool) -> Result<()> {
        self.send_cmd(REPORT_SET_VALUE, &[PARAM_MIC, u8::from(enabled)])?;
        Ok(())
    }
}

impl Device for CorsairLegacyHeadsetDevice {
    fn info(&self) -> DeviceInfo {
        DeviceInfo {
            id: self.id.clone(),
            vendor: "Corsair".into(),
            model: self.model.clone(),
            kind: DeviceKind::Headset,
            connection: if self.wireless {
                Connection::Wireless
            } else {
                Connection::Usb
            },
            firmware: None,
        }
    }

    fn status(&self) -> DeviceStatus {
        DeviceStatus {
            battery_pct: self.battery_pct,
            charging: self.charging,
            ..Default::default()
        }
    }

    fn refresh_status(&mut self) {
        self.poll_battery();
    }

    fn specs(&self) -> Vec<DeviceSpec> {
        vec![DeviceSpec::expert(
            "Numéro de série",
            self.serial.clone(),
            true,
        )]
    }

    fn settings(&self) -> Vec<Setting> {
        vec![
            Setting::slider(
                setting_ids::SIDETONE,
                "Retour micro (sidetone)",
                Section::Audio,
                (0.0, 100.0, 1.0),
                "%",
                f64::from(self.sidetone_pct),
            ),
            Setting::toggle(
                SETTING_SURROUND,
                "Son Surround 7.1 matériel",
                Section::Audio,
                self.surround_on,
            ),
            Setting::toggle(
                SETTING_AUDIO_IND,
                "Annonces vocales / bips",
                Section::Audio,
                self.audio_ind_on,
            ),
            Setting::choice(
                SETTING_EQ_PRESET,
                "Préréglage égaliseur matériel",
                Section::Audio,
                CORSAIR_EQ_PRESETS
                    .iter()
                    .enumerate()
                    .map(|(i, (name, _))| ChoiceOption::new(i.to_string(), *name))
                    .collect(),
                &self.eq_preset.to_string(),
            ),
        ]
    }

    fn apply_setting(&mut self, id: &str, value: &Value) -> Result<()> {
        match id {
            setting_ids::SIDETONE => {
                let pct = value.as_f64().context("nombre attendu")? as u8;
                self.set_sidetone(pct)
            }
            SETTING_SURROUND => self.set_surround(value.as_bool().context("booléen attendu")?),
            SETTING_AUDIO_IND => {
                self.set_audio_indication(value.as_bool().context("booléen attendu")?)
            }
            SETTING_EQ_PRESET => {
                let idx: u8 = value
                    .as_str()
                    .and_then(|s| s.parse().ok())
                    .context("choix EQ invalide")?;
                self.set_eq_preset(idx)
            }
            _ => bail!("Réglage casque Corsair inconnu : {id}"),
        }
    }

    fn lighting(&mut self) -> Option<&mut dyn Lighting> {
        self.has_rgb.then_some(self as &mut dyn Lighting)
    }

    fn equalizer(&mut self) -> Option<&mut dyn Equalizer> {
        Some(self as &mut dyn Equalizer)
    }
}

impl Lighting for CorsairLegacyHeadsetDevice {
    fn zones(&self) -> Vec<Zone> {
        if !self.has_rgb {
            return Vec::new();
        }
        vec![Zone::single("earcups", "Oreillettes RGB", 0.5, 0.5)]
    }

    fn set_frame(&mut self, colors: &[Rgb]) -> Result<()> {
        if !self.has_rgb {
            return Ok(());
        }
        let c = colors.first().copied().unwrap_or(Rgb::BLACK);
        self.send_cmd(REPORT_SET_MODE, &[0x01])?; // Direct LED mode
        self.send_cmd(REPORT_DIRECT_LED, &[c.r, c.g, c.b, c.r, c.g, c.b])
    }

    fn release(&mut self) -> Result<()> {
        let _ = self.send_cmd(REPORT_SET_MODE, &[0x00]);
        Ok(())
    }
}

impl Equalizer for CorsairLegacyHeadsetDevice {
    fn eq_info(&self) -> Option<EqInfo> {
        let active = (self.eq_preset as usize).min(CORSAIR_EQ_PRESETS.len() - 1);
        Some(EqInfo {
            band_count: CORSAIR_EQ_FREQS_HZ.len(),
            min_db: -12,
            max_db: 12,
            frequencies_hz: CORSAIR_EQ_FREQS_HZ.to_vec(),
            gains_db: CORSAIR_EQ_PRESETS[active].1.to_vec(),
            presets: CORSAIR_EQ_PRESETS
                .iter()
                .enumerate()
                .map(|(i, (name, gains))| EqPresetInfo {
                    id: i.to_string(),
                    name: (*name).to_string(),
                    gains_db: gains.to_vec(),
                })
                .collect(),
        })
    }

    fn set_eq_gains(&mut self, gains: &[i8]) -> Result<()> {
        let mut best_idx = 0u8;
        let mut best_dist = i32::MAX;
        for (idx, (_, preset_gains)) in CORSAIR_EQ_PRESETS.iter().enumerate() {
            let dist: i32 = preset_gains
                .iter()
                .zip(gains.iter())
                .map(|(&a, &b)| (i32::from(a) - i32::from(b)).abs())
                .sum();
            if dist < best_dist {
                best_dist = dist;
                best_idx = idx as u8;
            }
        }
        self.set_eq_preset(best_idx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct MockLegacyHsHid {
        writes: Arc<Mutex<Vec<Vec<u8>>>>,
    }

    impl HidIo for MockLegacyHsHid {
        fn write(&self, data: &[u8]) -> std::result::Result<usize, hidapi::HidError> {
            self.writes.lock().unwrap().push(data.to_vec());
            Ok(data.len())
        }

        fn read_timeout(
            &self,
            buf: &mut [u8],
            _timeout_ms: i32,
        ) -> std::result::Result<usize, hidapi::HidError> {
            let rx = [0x64, 0x00, 0x80 | 82, 0x00, 0x04]; // 82%, charging
            let n = rx.len().min(buf.len());
            buf[..n].copy_from_slice(&rx[..n]);
            Ok(n)
        }
    }

    #[test]
    fn legacy_headset_polls_battery_and_sends_controls() {
        let writes = Arc::new(Mutex::new(Vec::new()));
        let mut dev = CorsairLegacyHeadsetDevice::from_io(
            "corsair_legacy_hs_test".into(),
            "Corsair VOID ELITE Wireless".into(),
            "S1".into(),
            true,
            true,
            Box::new(MockLegacyHsHid {
                writes: writes.clone(),
            }),
        );
        dev.poll_battery();
        assert_eq!(dev.status().battery_pct, Some(82));
        assert_eq!(dev.status().charging, Some(true));

        dev.set_sidetone(50).unwrap();
        dev.set_surround(true).unwrap();
        dev.set_frame(&[Rgb::CYAN]).unwrap();
        let w = writes.lock().unwrap();
        assert!(
            w.iter()
                .any(|p| p[0] == REPORT_SET_VALUE && p[1] == PARAM_SIDETONE)
        );
        assert!(
            w.iter()
                .any(|p| p[0] == REPORT_SET_VALUE && p[1] == PARAM_SURROUND && p[2] == 1)
        );
        assert!(w.iter().any(|p| p[0] == REPORT_DIRECT_LED
            && p[1] == Rgb::CYAN.r
            && p[2] == Rgb::CYAN.g
            && p[3] == Rgb::CYAN.b));
    }
}
