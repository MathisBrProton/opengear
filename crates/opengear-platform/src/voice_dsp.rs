//! Parameter block shared by OpenGear and its Windows Audio Processing Object
//! (`opengear_audio_apo.dll`, which includes this file): presets, sanitising, binary
//! persistence and the seqlocked shared-memory word layout. The real-time DSP chain itself
//! lives in the APO (`tools/opengear-audio-apo/src/dsp.rs`).

pub const VOICE_PARAMS_MAGIC: u32 = 0x4F47_5641; // "OGVA"
/// Version 2: `nr_strength_db` is an attenuation limit (see there), and `nr_model` is added at the
/// end.
pub const VOICE_PARAMS_VERSION: u32 = 2;
/// Highest noise attenuation limit: beyond, what is left cannot be heard under a voice.
pub const NR_MAX_DB: f32 = 40.0;
pub const MAX_CHANNELS: usize = 8;

/// Values of [`VoiceDspParams::nr_model`]: RNNoise (light, 20 ms of delay) or DeepFilterNet3
/// (cleaner, 40 ms).
pub const NR_RNNOISE: u32 = 0;
pub const NR_DEEP_FILTER: u32 = 1;

/// The three voice EQ filters, shared by the DSP chain and the calibration that sets their gains:
/// low shelf, peaking, high shelf.
pub const VEQ_LOW_HZ: f32 = 180.0;
pub const VEQ_MID_HZ: f32 = 1200.0;
pub const VEQ_MID_Q: f32 = 0.8;
pub const VEQ_HIGH_HZ: f32 = 5500.0;
pub const VEQ_SHELF_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// POD parameter block shared between `OpenGear.exe` and `opengear_audio_apo.dll`
/// (via `Global\OpenGearVoiceApoState` shared memory and `%ProgramData%\OpenGear\voice_apo.bin`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoiceDspParams {
    pub magic: u32,
    pub version: u32,
    /// Monotonic counter (odd while being written in shared memory; even when stable).
    pub seq: u32,
    pub enabled: u32,
    pub gain_db: f32,
    pub hpf_enabled: u32,
    pub hpf_freq_hz: f32,
    pub nr_enabled: u32,
    /// Most the noise is lowered, in dB. In version 1 blocks it only set how sure the voice
    /// detector had to be, the noise being always removed in full.
    pub nr_strength_db: f32,
    pub gate_enabled: u32,
    pub gate_thresh_db: f32,
    pub gate_ratio: f32,
    pub veq_enabled: u32,
    pub veq_low_db: f32,
    pub veq_mid_db: f32,
    pub veq_high_db: f32,
    pub deesser_enabled: u32,
    pub deesser_thresh_db: f32,
    pub comp_enabled: u32,
    pub comp_thresh_db: f32,
    pub comp_ratio: f32,
    pub comp_makeup_db: f32,
    pub limiter_boost_db: f32,
    /// Incremented by `opengear_audio_apo.dll` inside `audiodg.exe` to confirm live processing.
    pub heartbeat: u32,
    /// Denoiser: [`NR_RNNOISE`] or [`NR_DEEP_FILTER`].
    pub nr_model: u32,
}

/// Number of little-endian `u32` words in a [`VoiceDspParams`] block.
pub const PARAMS_WORDS: usize = std::mem::size_of::<VoiceDspParams>() / 4;
/// Word index of `seq` (seqlock: odd while `OpenGear.exe` rewrites the shared block).
pub const SEQ_WORD: usize = 2;
/// Word index of `heartbeat` (only ever written by the APO).
pub const HEARTBEAT_WORD: usize = std::mem::offset_of!(VoiceDspParams, heartbeat) / 4;

impl Default for VoiceDspParams {
    fn default() -> Self {
        Self {
            magic: VOICE_PARAMS_MAGIC,
            version: VOICE_PARAMS_VERSION,
            seq: 0,
            enabled: 0,
            gain_db: 0.0,
            hpf_enabled: 1,
            hpf_freq_hz: 100.0,
            nr_enabled: 1,
            nr_strength_db: 30.0,
            gate_enabled: 1,
            gate_thresh_db: -42.0,
            gate_ratio: 4.0,
            veq_enabled: 1,
            veq_low_db: 0.0,
            veq_mid_db: 0.0,
            veq_high_db: 0.0,
            deesser_enabled: 1,
            deesser_thresh_db: -20.0,
            comp_enabled: 1,
            comp_thresh_db: -20.0,
            comp_ratio: 3.0,
            comp_makeup_db: 0.0,
            limiter_boost_db: 0.0,
            heartbeat: 0,
            nr_model: NR_DEEP_FILTER,
        }
    }
}

impl VoiceDspParams {
    pub fn apply_preset(&mut self, preset: &str) -> bool {
        let (low, mid, high, hpf, nr, gate_th, comp_th, comp_r, boost) = match preset {
            "broadcaster1" => (3.0f32, 0.5, 2.5, 100.0, 30.0, -42.0, -20.0, 3.0, 2.0),
            "broadcaster2" => (1.5, 2.0, 4.0, 110.0, 30.0, -38.0, -18.0, 3.5, 3.0),
            "discord" => (-1.0, 3.0, 2.5, 120.0, 40.0, -36.0, -22.0, 2.5, 1.5),
            "fm_radio" => (5.0, -1.0, 4.5, 80.0, 30.0, -45.0, -16.0, 4.5, 4.0),
            "default" => (0.0, 0.0, 0.0, 80.0, 20.0, -45.0, -24.0, 2.0, 0.0),
            _ => return false,
        };
        self.enabled = 1;
        self.hpf_enabled = 1;
        self.hpf_freq_hz = hpf;
        self.nr_enabled = 1;
        self.nr_strength_db = nr;
        self.gate_enabled = 1;
        self.gate_thresh_db = gate_th;
        self.veq_enabled = 1;
        self.veq_low_db = low;
        self.veq_mid_db = mid;
        self.veq_high_db = high;
        self.deesser_enabled = 1;
        self.comp_enabled = 1;
        self.comp_thresh_db = comp_th;
        self.comp_ratio = comp_r;
        // Set by the calibration for its own threshold, and not shown in the UI.
        self.comp_makeup_db = 0.0;
        self.limiter_boost_db = boost;
        true
    }

    pub fn sanitized(mut self) -> Self {
        self.magic = VOICE_PARAMS_MAGIC;
        self.version = VOICE_PARAMS_VERSION;
        self.gain_db = self.gain_db.clamp(-12.0, 20.0);
        self.hpf_freq_hz = self.hpf_freq_hz.clamp(50.0, 250.0);
        self.nr_strength_db = self.nr_strength_db.clamp(0.0, NR_MAX_DB);
        self.nr_model = self.nr_model.min(NR_DEEP_FILTER);
        self.gate_thresh_db = self.gate_thresh_db.clamp(-60.0, 0.0);
        self.gate_ratio = self.gate_ratio.clamp(1.0, 10.0);
        self.veq_low_db = self.veq_low_db.clamp(-12.0, 12.0);
        self.veq_mid_db = self.veq_mid_db.clamp(-12.0, 12.0);
        self.veq_high_db = self.veq_high_db.clamp(-12.0, 12.0);
        self.deesser_thresh_db = self.deesser_thresh_db.clamp(-40.0, 0.0);
        self.comp_thresh_db = self.comp_thresh_db.clamp(-40.0, 0.0);
        self.comp_ratio = self.comp_ratio.clamp(1.0, 10.0);
        self.comp_makeup_db = self.comp_makeup_db.clamp(0.0, 12.0);
        self.limiter_boost_db = self.limiter_boost_db.clamp(0.0, 12.0);
        self
    }

    pub fn to_bytes(self) -> [u8; std::mem::size_of::<Self>()] {
        let mut out = [0u8; std::mem::size_of::<Self>()];
        let mut off = 0usize;
        let mut w = |v: u32| {
            out[off..off + 4].copy_from_slice(&v.to_le_bytes());
            off += 4;
        };
        w(self.magic);
        w(self.version);
        w(self.seq);
        w(self.enabled);
        w(self.gain_db.to_bits());
        w(self.hpf_enabled);
        w(self.hpf_freq_hz.to_bits());
        w(self.nr_enabled);
        w(self.nr_strength_db.to_bits());
        w(self.gate_enabled);
        w(self.gate_thresh_db.to_bits());
        w(self.gate_ratio.to_bits());
        w(self.veq_enabled);
        w(self.veq_low_db.to_bits());
        w(self.veq_mid_db.to_bits());
        w(self.veq_high_db.to_bits());
        w(self.deesser_enabled);
        w(self.deesser_thresh_db.to_bits());
        w(self.comp_enabled);
        w(self.comp_thresh_db.to_bits());
        w(self.comp_ratio.to_bits());
        w(self.comp_makeup_db.to_bits());
        w(self.limiter_boost_db.to_bits());
        w(self.heartbeat);
        w(self.nr_model);
        out
    }

    pub fn from_bytes(buf: &[u8]) -> Option<Self> {
        if buf.len() < std::mem::offset_of!(Self, nr_model) {
            return None;
        }
        // Not in version 1 blocks.
        let nr_model = buf
            .get(std::mem::offset_of!(Self, nr_model)..)
            .and_then(|b| b.first_chunk())
            .map_or(NR_DEEP_FILTER, |b| u32::from_le_bytes(*b));
        let mut off = 0usize;
        let mut r = || {
            let v = u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]);
            off += 4;
            v
        };
        let rf = |bits: u32| {
            let v = f32::from_bits(bits);
            if v.is_finite() { v } else { 0.0 }
        };
        let magic = r();
        let version = r();
        if magic != VOICE_PARAMS_MAGIC || !(1..=VOICE_PARAMS_VERSION).contains(&version) {
            return None;
        }
        let nr_limit = |v: f32| {
            if version == 1 && v > 0.1 {
                NR_MAX_DB
            } else {
                v
            }
        };
        Some(
            Self {
                magic,
                version,
                seq: r(),
                enabled: r(),
                gain_db: rf(r()),
                hpf_enabled: r(),
                hpf_freq_hz: rf(r()),
                nr_enabled: r(),
                nr_strength_db: nr_limit(rf(r())),
                gate_enabled: r(),
                gate_thresh_db: rf(r()),
                gate_ratio: rf(r()),
                veq_enabled: r(),
                veq_low_db: rf(r()),
                veq_mid_db: rf(r()),
                veq_high_db: rf(r()),
                deesser_enabled: r(),
                deesser_thresh_db: rf(r()),
                comp_enabled: r(),
                comp_thresh_db: rf(r()),
                comp_ratio: rf(r()),
                comp_makeup_db: rf(r()),
                limiter_boost_db: rf(r()),
                heartbeat: r(),
                nr_model,
            }
            .sanitized(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn params_binary_roundtrip_and_sanitization() {
        let mut p = VoiceDspParams {
            comp_makeup_db: 9.0,
            nr_model: NR_RNNOISE,
            ..Default::default()
        };
        assert!(p.apply_preset("broadcaster1"));
        assert_eq!(p.comp_makeup_db, 0.0);
        p.gain_db = 99.0; // out of bounds -> clamped
        let clean = p.sanitized();
        assert_eq!(clean.gain_db, 20.0);
        let bytes = clean.to_bytes();
        let decoded = VoiceDspParams::from_bytes(&bytes).expect("valid decode");
        assert_eq!(decoded, clean);
        assert!(VoiceDspParams::from_bytes(&[0u8; 4]).is_none());
    }

    #[test]
    fn version_1_settings_keep_removing_all_the_noise() {
        let mut bytes = VoiceDspParams {
            nr_strength_db: 12.0,
            gain_db: 5.0,
            ..Default::default()
        }
        .to_bytes();
        bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
        // Version 1 files end with the heartbeat.
        let p = VoiceDspParams::from_bytes(&bytes[..96]).expect("version 1 is still read");
        assert_eq!((p.nr_strength_db, p.gain_db), (NR_MAX_DB, 5.0));
        assert_eq!(p.nr_model, NR_DEEP_FILTER);
        assert_eq!(p.version, VOICE_PARAMS_VERSION);
        // Once saved again, the value is left alone.
        let p = VoiceDspParams {
            nr_strength_db: 12.0,
            ..p
        };
        assert_eq!(VoiceDspParams::from_bytes(&p.to_bytes()), Some(p));
        bytes[4..8].copy_from_slice(&3u32.to_le_bytes());
        assert!(VoiceDspParams::from_bytes(&bytes).is_none());
    }

    #[test]
    fn shared_memory_word_layout_matches_the_struct() {
        let p = VoiceDspParams {
            seq: 0xA0B0_C0D0,
            heartbeat: 0x1122_3344,
            ..Default::default()
        };
        let b = p.to_bytes();
        let word =
            |i: usize| u32::from_le_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]);
        assert_eq!(b.len(), PARAMS_WORDS * 4);
        assert_eq!(word(SEQ_WORD), p.seq);
        assert_eq!(word(HEARTBEAT_WORD), p.heartbeat);
    }
}
