//! Logitech Blue VO!CE APO microphone DSP controller (`logi_audio_dts_studio_capture_apo.dll`).
//!
//! PropertySet GUID & PIDs verified via REA Ghidra 12.2 on `logi_audio_dts_studio_capture_apo.dll`:
//! - APO CLSID: `{4BD94DA9-BE3B-4523-9072-6EAD0AF5505E}`
//! - PropertySet FMTID: `{BA8CAF9F-6B5A-4DDE-830B-29E9EAF6E293}`
//! - `VT_I4` toggles: `100` (`micopt.enable`), `200` (`dpop.enable`), `300` (`nr.enable`),
//!   `400` (`exp.enable`), `500` (`veq.enable`), `600` (`des.enable`), `700` (`comp.enable`).
//! - `VT_R4` floats: `102` (`micopt.volume`), `201` (`dpop.freq`), `302` (`nr.sensitivity`),
//!   `304` (`nr.attenuation_max`), `404` (`exp.ratio`), `405` (`exp.thresh`),
//!   `501`/`504`/`507` (`veq.low/mid/high_gain`), `604` (`des.thresh`),
//!   `703`/`704`/`705` (`comp.ratio/thresh/makeup`), `800` (`lim.boost`).

use anyhow::{Context, Result, bail};
use opengear_core::driver::{ChoiceOption, Section, Setting, Value};
use opengear_platform::audio_fx::{
    GuidParts, find_capture_endpoint_with_apo, read_fx_f32, read_fx_i32, write_fx_f32, write_fx_i32,
};

pub const BLUEVOICE_APO_CLSID: &str = "{4BD94DA9-BE3B-4523-9072-6EAD0AF5505E}";
pub const BLUEVOICE_FMTID: GuidParts = (
    0xBA8C_AF9F,
    0x6B5A,
    0x4DDE,
    [0x83, 0x0B, 0x29, 0xE9, 0xEA, 0xF6, 0xE2, 0x93],
);

// Verified PROPERTYKEY PIDs from CDTSStudioAPOGFX
pub const PID_ENABLE: u32 = 100; // micopt.enable (VT_I4)
pub const PID_VOLUME: u32 = 102; // micopt.volume (VT_R4)
pub const PID_HPF_ENABLE: u32 = 200; // dpop.enable (VT_I4)
pub const PID_HPF_FREQ: u32 = 201; // dpop.freq (VT_R4)
pub const PID_NR_ENABLE: u32 = 300; // nr.enable (VT_I4)
pub const PID_NR_SENSITIVITY: u32 = 302; // nr.sensitivity (VT_R4)
pub const PID_NR_ATTENUATION: u32 = 304; // nr.attenuation_max (VT_R4)
pub const PID_GATE_ENABLE: u32 = 400; // exp.enable (VT_I4)
pub const PID_GATE_RATIO: u32 = 404; // exp.ratio (VT_R4)
pub const PID_GATE_THRESH: u32 = 405; // exp.thresh (VT_R4)
pub const PID_VEQ_ENABLE: u32 = 500; // veq.enable (VT_I4)
pub const PID_VEQ_LOW_GAIN: u32 = 501; // veq.low_gain (VT_R4)
pub const PID_VEQ_MID_GAIN: u32 = 504; // veq.mid_gain (VT_R4)
pub const PID_VEQ_HIGH_GAIN: u32 = 507; // veq.high_gain (VT_R4)
pub const PID_DEESSER_ENABLE: u32 = 600; // des.enable (VT_I4)
pub const PID_DEESSER_THRESH: u32 = 604; // des.thresh (VT_R4)
pub const PID_COMP_ENABLE: u32 = 700; // comp.enable (VT_I4)
pub const PID_COMP_RATIO: u32 = 703; // comp.ratio (VT_R4)
pub const PID_COMP_THRESH: u32 = 704; // comp.thresh (VT_R4)
pub const PID_COMP_MAKEUP: u32 = 705; // comp.makeup (VT_R4)
pub const PID_LIMITER_BOOST: u32 = 800; // lim.boost (VT_R4)

const BV_ENABLE: &str = "logitech.bv.enable";
const BV_PRESET: &str = "logitech.bv.preset";
const BV_VOLUME: &str = "logitech.bv.volume";
const BV_HPF_ENABLE: &str = "logitech.bv.hpf_enable";
const BV_HPF_FREQ: &str = "logitech.bv.hpf_freq";
const BV_NR_ENABLE: &str = "logitech.bv.nr_enable";
const BV_NR_SENS: &str = "logitech.bv.nr_sensitivity";
const BV_GATE_ENABLE: &str = "logitech.bv.gate_enable";
const BV_GATE_THRESH: &str = "logitech.bv.gate_thresh";
const BV_VEQ_ENABLE: &str = "logitech.bv.veq_enable";
const BV_VEQ_LOW: &str = "logitech.bv.veq_low";
const BV_VEQ_MID: &str = "logitech.bv.veq_mid";
const BV_VEQ_HIGH: &str = "logitech.bv.veq_high";
const BV_DEESSER_ENABLE: &str = "logitech.bv.deesser_enable";
const BV_DEESSER_THRESH: &str = "logitech.bv.deesser_thresh";
const BV_COMP_ENABLE: &str = "logitech.bv.comp_enable";
const BV_COMP_THRESH: &str = "logitech.bv.comp_thresh";
const BV_COMP_RATIO: &str = "logitech.bv.comp_ratio";
const BV_LIMITER_BOOST: &str = "logitech.bv.limiter_boost";

#[derive(Debug, Clone)]
pub struct BlueVoiceState {
    pub endpoint_id: String,
    pub enabled: bool,
    pub preset: String,
    pub volume_db: f32,
    pub hpf_enabled: bool,
    pub hpf_freq_hz: f32,
    pub nr_enabled: bool,
    pub nr_sensitivity: f32,
    pub gate_enabled: bool,
    pub gate_thresh_db: f32,
    pub veq_enabled: bool,
    pub veq_low_db: f32,
    pub veq_mid_db: f32,
    pub veq_high_db: f32,
    pub deesser_enabled: bool,
    pub deesser_thresh_db: f32,
    pub comp_enabled: bool,
    pub comp_thresh_db: f32,
    pub comp_ratio: f32,
    pub limiter_boost_db: f32,
}

impl BlueVoiceState {
    /// Discover the Blue VO!CE APO on the system's Logitech capture endpoint and read its current settings.
    pub fn probe() -> Option<Self> {
        let ep = find_capture_endpoint_with_apo(BLUEVOICE_APO_CLSID)?;
        let rd_b = |pid: u32, def: bool| {
            read_fx_i32(&ep, BLUEVOICE_FMTID, pid)
                .map(|v| v != 0)
                .unwrap_or(def)
        };
        let rd_f = |pid: u32, def: f32| read_fx_f32(&ep, BLUEVOICE_FMTID, pid).unwrap_or(def);
        Some(Self {
            endpoint_id: ep.clone(),
            enabled: rd_b(PID_ENABLE, false),
            preset: "custom".into(),
            volume_db: rd_f(PID_VOLUME, 0.0).clamp(-12.0, 20.0),
            hpf_enabled: rd_b(PID_HPF_ENABLE, true),
            hpf_freq_hz: rd_f(PID_HPF_FREQ, 100.0).clamp(50.0, 250.0),
            nr_enabled: rd_b(PID_NR_ENABLE, true),
            nr_sensitivity: rd_f(PID_NR_SENSITIVITY, 6.0).clamp(0.0, 24.0),
            gate_enabled: rd_b(PID_GATE_ENABLE, true),
            gate_thresh_db: rd_f(PID_GATE_THRESH, -40.0).clamp(-60.0, 0.0),
            veq_enabled: rd_b(PID_VEQ_ENABLE, true),
            veq_low_db: rd_f(PID_VEQ_LOW_GAIN, 0.0).clamp(-12.0, 12.0),
            veq_mid_db: rd_f(PID_VEQ_MID_GAIN, 0.0).clamp(-12.0, 12.0),
            veq_high_db: rd_f(PID_VEQ_HIGH_GAIN, 0.0).clamp(-12.0, 12.0),
            deesser_enabled: rd_b(PID_DEESSER_ENABLE, true),
            deesser_thresh_db: rd_f(PID_DEESSER_THRESH, -20.0).clamp(-40.0, 0.0),
            comp_enabled: rd_b(PID_COMP_ENABLE, true),
            comp_thresh_db: rd_f(PID_COMP_THRESH, -20.0).clamp(-40.0, 0.0),
            comp_ratio: rd_f(PID_COMP_RATIO, 3.0).clamp(1.0, 10.0),
            limiter_boost_db: rd_f(PID_LIMITER_BOOST, 0.0).clamp(0.0, 12.0),
        })
    }

    pub fn settings(&self) -> Vec<Setting> {
        vec![
            Setting::toggle(
                BV_ENABLE,
                "Blue VO!CE (filtres micro)",
                Section::Audio,
                self.enabled,
            )
            .help("Active le traitement vocal Blue VO!CE en temps réel sur ton micro."),
            Setting::choice(
                BV_PRESET,
                "Préréglage Blue VO!CE",
                Section::Audio,
                vec![
                    ChoiceOption::new("broadcaster1", "Broadcaster 1 (Chaud & équilibré)"),
                    ChoiceOption::new("broadcaster2", "Broadcaster 2 (Présence & clarté)"),
                    ChoiceOption::new("discord", "Voix claire / Discord"),
                    ChoiceOption::new("fm_radio", "Station FM"),
                    ChoiceOption::new("default", "Plat (Neutre)"),
                    ChoiceOption::new("custom", "Personnalisé"),
                ],
                &self.preset,
            ),
            Setting::slider(
                BV_VOLUME,
                "Blue VO!CE : Gain micro",
                Section::Audio,
                (-12.0, 20.0, 0.5),
                "dB",
                f64::from(self.volume_db),
            ),
            Setting::toggle(
                BV_HPF_ENABLE,
                "Blue VO!CE : Filtre passe-haut / De-Popper",
                Section::Audio,
                self.hpf_enabled,
            ),
            Setting::slider(
                BV_HPF_FREQ,
                "Blue VO!CE : Fréquence passe-haut",
                Section::Audio,
                (50.0, 250.0, 5.0),
                "Hz",
                f64::from(self.hpf_freq_hz),
            )
            .expert(),
            Setting::toggle(
                BV_NR_ENABLE,
                "Blue VO!CE : Réduction de bruit",
                Section::Audio,
                self.nr_enabled,
            ),
            Setting::slider(
                BV_NR_SENS,
                "Blue VO!CE : Sensibilité réduction de bruit",
                Section::Audio,
                (0.0, 24.0, 0.5),
                "dB",
                f64::from(self.nr_sensitivity),
            )
            .expert(),
            Setting::toggle(
                BV_GATE_ENABLE,
                "Blue VO!CE : Noise Gate / Expander",
                Section::Audio,
                self.gate_enabled,
            ),
            Setting::slider(
                BV_GATE_THRESH,
                "Blue VO!CE : Seuil Noise Gate",
                Section::Audio,
                (-60.0, 0.0, 1.0),
                "dB",
                f64::from(self.gate_thresh_db),
            )
            .expert(),
            Setting::toggle(
                BV_VEQ_ENABLE,
                "Blue VO!CE : Égaliseur voix (3 bandes)",
                Section::Audio,
                self.veq_enabled,
            ),
            Setting::slider(
                BV_VEQ_LOW,
                "Blue VO!CE EQ : Graves",
                Section::Audio,
                (-12.0, 12.0, 0.5),
                "dB",
                f64::from(self.veq_low_db),
            ),
            Setting::slider(
                BV_VEQ_MID,
                "Blue VO!CE EQ : Médiums",
                Section::Audio,
                (-12.0, 12.0, 0.5),
                "dB",
                f64::from(self.veq_mid_db),
            ),
            Setting::slider(
                BV_VEQ_HIGH,
                "Blue VO!CE EQ : Aigus",
                Section::Audio,
                (-12.0, 12.0, 0.5),
                "dB",
                f64::from(self.veq_high_db),
            ),
            Setting::toggle(
                BV_DEESSER_ENABLE,
                "Blue VO!CE : De-Esser",
                Section::Audio,
                self.deesser_enabled,
            )
            .expert(),
            Setting::slider(
                BV_DEESSER_THRESH,
                "Blue VO!CE : Seuil De-Esser",
                Section::Audio,
                (-40.0, 0.0, 1.0),
                "dB",
                f64::from(self.deesser_thresh_db),
            )
            .expert(),
            Setting::toggle(
                BV_COMP_ENABLE,
                "Blue VO!CE : Compresseur",
                Section::Audio,
                self.comp_enabled,
            )
            .expert(),
            Setting::slider(
                BV_COMP_THRESH,
                "Blue VO!CE : Seuil Compresseur",
                Section::Audio,
                (-40.0, 0.0, 1.0),
                "dB",
                f64::from(self.comp_thresh_db),
            )
            .expert(),
            Setting::slider(
                BV_COMP_RATIO,
                "Blue VO!CE : Ratio Compresseur",
                Section::Audio,
                (1.0, 10.0, 0.5),
                ":1",
                f64::from(self.comp_ratio),
            )
            .expert(),
            Setting::slider(
                BV_LIMITER_BOOST,
                "Blue VO!CE : Boost Limiteur",
                Section::Audio,
                (0.0, 12.0, 0.5),
                "dB",
                f64::from(self.limiter_boost_db),
            )
            .expert(),
        ]
    }

    pub fn owns_setting(id: &str) -> bool {
        id.starts_with("logitech.bv.")
    }

    fn apply_preset(&mut self, name: &str) -> Result<()> {
        let (low, mid, high, hpf, nr, gate_th, comp_th, comp_r, boost) = match name {
            "broadcaster1" => (
                3.0f32, 0.5f32, 2.5f32, 100.0f32, 8.0f32, -42.0f32, -20.0f32, 3.0f32, 2.0f32,
            ),
            "broadcaster2" => (1.5, 2.0, 4.0, 110.0, 10.0, -38.0, -18.0, 3.5, 3.0),
            "discord" => (-1.0, 3.0, 2.5, 120.0, 12.0, -36.0, -22.0, 2.5, 1.5),
            "fm_radio" => (5.0, -1.0, 4.5, 80.0, 6.0, -45.0, -16.0, 4.5, 4.0),
            "default" => (0.0, 0.0, 0.0, 80.0, 4.0, -45.0, -24.0, 2.0, 0.0),
            _ => {
                self.preset = "custom".into();
                return Ok(());
            }
        };
        let ep = &self.endpoint_id;
        write_fx_i32(ep, BLUEVOICE_FMTID, PID_ENABLE, 1)?;
        write_fx_i32(ep, BLUEVOICE_FMTID, PID_HPF_ENABLE, 1)?;
        write_fx_f32(ep, BLUEVOICE_FMTID, PID_HPF_FREQ, hpf)?;
        write_fx_i32(ep, BLUEVOICE_FMTID, PID_NR_ENABLE, 1)?;
        write_fx_f32(ep, BLUEVOICE_FMTID, PID_NR_SENSITIVITY, nr)?;
        write_fx_i32(ep, BLUEVOICE_FMTID, PID_GATE_ENABLE, 1)?;
        write_fx_f32(ep, BLUEVOICE_FMTID, PID_GATE_THRESH, gate_th)?;
        write_fx_i32(ep, BLUEVOICE_FMTID, PID_VEQ_ENABLE, 1)?;
        write_fx_f32(ep, BLUEVOICE_FMTID, PID_VEQ_LOW_GAIN, low)?;
        write_fx_f32(ep, BLUEVOICE_FMTID, PID_VEQ_MID_GAIN, mid)?;
        write_fx_f32(ep, BLUEVOICE_FMTID, PID_VEQ_HIGH_GAIN, high)?;
        write_fx_i32(ep, BLUEVOICE_FMTID, PID_DEESSER_ENABLE, 1)?;
        write_fx_i32(ep, BLUEVOICE_FMTID, PID_COMP_ENABLE, 1)?;
        write_fx_f32(ep, BLUEVOICE_FMTID, PID_COMP_THRESH, comp_th)?;
        write_fx_f32(ep, BLUEVOICE_FMTID, PID_COMP_RATIO, comp_r)?;
        write_fx_f32(ep, BLUEVOICE_FMTID, PID_LIMITER_BOOST, boost)?;

        self.enabled = true;
        self.preset = name.to_string();
        self.hpf_enabled = true;
        self.hpf_freq_hz = hpf;
        self.nr_enabled = true;
        self.nr_sensitivity = nr;
        self.gate_enabled = true;
        self.gate_thresh_db = gate_th;
        self.veq_enabled = true;
        self.veq_low_db = low;
        self.veq_mid_db = mid;
        self.veq_high_db = high;
        self.deesser_enabled = true;
        self.comp_enabled = true;
        self.comp_thresh_db = comp_th;
        self.comp_ratio = comp_r;
        self.limiter_boost_db = boost;
        Ok(())
    }

    pub fn apply_setting(&mut self, id: &str, value: &Value) -> Result<()> {
        let ep = self.endpoint_id.clone();
        match id {
            BV_ENABLE => {
                let on = value.as_bool().context("booléen attendu")?;
                write_fx_i32(&ep, BLUEVOICE_FMTID, PID_ENABLE, i32::from(on))?;
                self.enabled = on;
            }
            BV_PRESET => {
                let p = value.as_str().context("préréglage attendu")?;
                self.apply_preset(p)?;
            }
            BV_VOLUME => {
                let v = value.as_f64().context("nombre attendu")? as f32;
                write_fx_f32(&ep, BLUEVOICE_FMTID, PID_VOLUME, v)?;
                self.volume_db = v;
            }
            BV_HPF_ENABLE => {
                let on = value.as_bool().context("booléen attendu")?;
                write_fx_i32(&ep, BLUEVOICE_FMTID, PID_HPF_ENABLE, i32::from(on))?;
                self.hpf_enabled = on;
            }
            BV_HPF_FREQ => {
                let v = value.as_f64().context("nombre attendu")? as f32;
                write_fx_f32(&ep, BLUEVOICE_FMTID, PID_HPF_FREQ, v)?;
                self.hpf_freq_hz = v;
            }
            BV_NR_ENABLE => {
                let on = value.as_bool().context("booléen attendu")?;
                write_fx_i32(&ep, BLUEVOICE_FMTID, PID_NR_ENABLE, i32::from(on))?;
                self.nr_enabled = on;
            }
            BV_NR_SENS => {
                let v = value.as_f64().context("nombre attendu")? as f32;
                write_fx_f32(&ep, BLUEVOICE_FMTID, PID_NR_SENSITIVITY, v)?;
                self.nr_sensitivity = v;
            }
            BV_GATE_ENABLE => {
                let on = value.as_bool().context("booléen attendu")?;
                write_fx_i32(&ep, BLUEVOICE_FMTID, PID_GATE_ENABLE, i32::from(on))?;
                self.gate_enabled = on;
            }
            BV_GATE_THRESH => {
                let v = value.as_f64().context("nombre attendu")? as f32;
                write_fx_f32(&ep, BLUEVOICE_FMTID, PID_GATE_THRESH, v)?;
                self.gate_thresh_db = v;
            }
            BV_VEQ_ENABLE => {
                let on = value.as_bool().context("booléen attendu")?;
                write_fx_i32(&ep, BLUEVOICE_FMTID, PID_VEQ_ENABLE, i32::from(on))?;
                self.veq_enabled = on;
            }
            BV_VEQ_LOW => {
                let v = value.as_f64().context("nombre attendu")? as f32;
                write_fx_f32(&ep, BLUEVOICE_FMTID, PID_VEQ_LOW_GAIN, v)?;
                self.veq_low_db = v;
                self.preset = "custom".into();
            }
            BV_VEQ_MID => {
                let v = value.as_f64().context("nombre attendu")? as f32;
                write_fx_f32(&ep, BLUEVOICE_FMTID, PID_VEQ_MID_GAIN, v)?;
                self.veq_mid_db = v;
                self.preset = "custom".into();
            }
            BV_VEQ_HIGH => {
                let v = value.as_f64().context("nombre attendu")? as f32;
                write_fx_f32(&ep, BLUEVOICE_FMTID, PID_VEQ_HIGH_GAIN, v)?;
                self.veq_high_db = v;
                self.preset = "custom".into();
            }
            BV_DEESSER_ENABLE => {
                let on = value.as_bool().context("booléen attendu")?;
                write_fx_i32(&ep, BLUEVOICE_FMTID, PID_DEESSER_ENABLE, i32::from(on))?;
                self.deesser_enabled = on;
            }
            BV_DEESSER_THRESH => {
                let v = value.as_f64().context("nombre attendu")? as f32;
                write_fx_f32(&ep, BLUEVOICE_FMTID, PID_DEESSER_THRESH, v)?;
                self.deesser_thresh_db = v;
            }
            BV_COMP_ENABLE => {
                let on = value.as_bool().context("booléen attendu")?;
                write_fx_i32(&ep, BLUEVOICE_FMTID, PID_COMP_ENABLE, i32::from(on))?;
                self.comp_enabled = on;
            }
            BV_COMP_THRESH => {
                let v = value.as_f64().context("nombre attendu")? as f32;
                write_fx_f32(&ep, BLUEVOICE_FMTID, PID_COMP_THRESH, v)?;
                self.comp_thresh_db = v;
            }
            BV_COMP_RATIO => {
                let v = value.as_f64().context("nombre attendu")? as f32;
                write_fx_f32(&ep, BLUEVOICE_FMTID, PID_COMP_RATIO, v)?;
                self.comp_ratio = v;
            }
            BV_LIMITER_BOOST => {
                let v = value.as_f64().context("nombre attendu")? as f32;
                write_fx_f32(&ep, BLUEVOICE_FMTID, PID_LIMITER_BOOST, v)?;
                self.limiter_boost_db = v;
            }
            other => bail!("Réglage Blue VO!CE inconnu : {other}"),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_state() -> BlueVoiceState {
        BlueVoiceState {
            endpoint_id: "{0.0.1.00000000}.{00000000-0000-0000-0000-000000000000}".into(),
            enabled: true,
            preset: "broadcaster1".into(),
            volume_db: 0.0,
            hpf_enabled: true,
            hpf_freq_hz: 100.0,
            nr_enabled: true,
            nr_sensitivity: 8.0,
            gate_enabled: true,
            gate_thresh_db: -42.0,
            veq_enabled: true,
            veq_low_db: 3.0,
            veq_mid_db: 0.5,
            veq_high_db: 2.5,
            deesser_enabled: true,
            deesser_thresh_db: -20.0,
            comp_enabled: true,
            comp_thresh_db: -20.0,
            comp_ratio: 3.0,
            limiter_boost_db: 2.0,
        }
    }

    #[test]
    fn exposes_all_bluevoice_settings_under_logitech_bv_namespace() {
        let state = dummy_state();
        let settings = state.settings();
        assert_eq!(settings.len(), 19);
        for s in &settings {
            assert!(
                BlueVoiceState::owns_setting(&s.id),
                "unexpected setting id: {}",
                s.id
            );
        }
        assert!(!BlueVoiceState::owns_setting("logitech.sidetone"));
    }
}
