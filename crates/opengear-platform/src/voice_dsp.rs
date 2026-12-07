//! Pure-Rust, zero-allocation real-time voice DSP chain for OpenGear's self-contained
//! Windows Audio Processing Object (`opengear_audio_apo.dll`).
//!
//! Processing order (matching broadcast vocal chains):
//! 1. Input Gain (`gain_db`)
//! 2. High-Pass Filter / De-Popper (2nd-order Butterworth, 50–250 Hz)
//! 3. Adaptive Noise Reduction (floor tracker + smooth broadband attenuation)
//! 4. Noise Gate / Expander (RMS envelope + smooth attack/hold/release)
//! 5. 3-Band Parametric Voice EQ (Low Shelf 180 Hz, Mid Peak 1.2 kHz, High Shelf 5.5 kHz)
//! 6. De-Esser (6.5 kHz bandpass sidechain + dynamic sibilance attenuation)
//! 7. Compressor (feed-forward RMS/peak + makeup gain)
//! 8. Output Limiter (boost + soft-knee brickwall cap at -0.5 dBFS)

use nnnoiseless::DenoiseState;
use std::f32::consts::PI;

pub const VOICE_PARAMS_MAGIC: u32 = 0x4F47_5641; // "OGVA"
pub const VOICE_PARAMS_VERSION: u32 = 1;
pub const MAX_CHANNELS: usize = 8;
const RNNOISE_FRAME: usize = DenoiseState::FRAME_SIZE; // 480 samples (10 ms @ 48 kHz)
const RNNOISE_MAX_CH: usize = 2;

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
}

/// Number of little-endian `u32` words in a [`VoiceDspParams`] block.
pub const PARAMS_WORDS: usize = std::mem::size_of::<VoiceDspParams>() / 4;
/// Word index of `seq` (seqlock: odd while `OpenGear.exe` rewrites the shared block).
pub const SEQ_WORD: usize = 2;
/// Word index of `heartbeat` (only ever written by the APO).
pub const HEARTBEAT_WORD: usize = PARAMS_WORDS - 1;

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
            nr_strength_db: 8.0,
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
        }
    }
}

impl VoiceDspParams {
    pub fn apply_preset(&mut self, preset: &str) -> bool {
        let (low, mid, high, hpf, nr, gate_th, comp_th, comp_r, boost) = match preset {
            "broadcaster1" => (3.0f32, 0.5, 2.5, 100.0, 10.0, -42.0, -20.0, 3.0, 2.0),
            "broadcaster2" => (1.5, 2.0, 4.0, 110.0, 12.0, -38.0, -18.0, 3.5, 3.0),
            "discord" => (-1.0, 3.0, 2.5, 120.0, 14.0, -36.0, -22.0, 2.5, 1.5),
            "fm_radio" => (5.0, -1.0, 4.5, 80.0, 8.0, -45.0, -16.0, 4.5, 4.0),
            "default" => (0.0, 0.0, 0.0, 80.0, 4.0, -45.0, -24.0, 2.0, 0.0),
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
        self.limiter_boost_db = boost;
        true
    }

    pub fn sanitized(mut self) -> Self {
        self.magic = VOICE_PARAMS_MAGIC;
        self.version = VOICE_PARAMS_VERSION;
        self.gain_db = self.gain_db.clamp(-12.0, 20.0);
        self.hpf_freq_hz = self.hpf_freq_hz.clamp(50.0, 250.0);
        self.nr_strength_db = self.nr_strength_db.clamp(0.0, 24.0);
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
        out
    }

    pub fn from_bytes(buf: &[u8]) -> Option<Self> {
        if buf.len() < std::mem::size_of::<Self>() {
            return None;
        }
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
        if magic != VOICE_PARAMS_MAGIC || version != VOICE_PARAMS_VERSION {
            return None;
        }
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
                nr_strength_db: rf(r()),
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
            }
            .sanitized(),
        )
    }
}

#[derive(Debug, Clone, Copy)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: [f32; MAX_CHANNELS],
    z2: [f32; MAX_CHANNELS],
}

impl Default for Biquad {
    fn default() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: [0.0; MAX_CHANNELS],
            z2: [0.0; MAX_CHANNELS],
        }
    }
}

impl Biquad {
    fn reset(&mut self) {
        self.z1 = [0.0; MAX_CHANNELS];
        self.z2 = [0.0; MAX_CHANNELS];
    }

    fn set_highpass(&mut self, fs: f32, freq: f32, q: f32) {
        let w0 = 2.0 * PI * (freq.clamp(20.0, fs * 0.45) / fs);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        self.b0 = ((1.0 + cos_w0) * 0.5) / a0;
        self.b1 = -(1.0 + cos_w0) / a0;
        self.b2 = ((1.0 + cos_w0) * 0.5) / a0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    fn set_bandpass(&mut self, fs: f32, freq: f32, q: f32) {
        let w0 = 2.0 * PI * (freq.clamp(100.0, fs * 0.45) / fs);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        self.b0 = alpha / a0;
        self.b1 = 0.0;
        self.b2 = -alpha / a0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    fn set_peaking(&mut self, fs: f32, freq: f32, q: f32, gain_db: f32) {
        if gain_db.abs() < 0.01 {
            self.b0 = 1.0;
            self.b1 = 0.0;
            self.b2 = 0.0;
            self.a1 = 0.0;
            self.a2 = 0.0;
            return;
        }
        let a = 10.0f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * (freq.clamp(20.0, fs * 0.45) / fs);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha / a;
        self.b0 = (1.0 + alpha * a) / a0;
        self.b1 = (-2.0 * cos_w0) / a0;
        self.b2 = (1.0 - alpha * a) / a0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha / a) / a0;
    }

    fn set_low_shelf(&mut self, fs: f32, freq: f32, gain_db: f32) {
        if gain_db.abs() < 0.01 {
            self.b0 = 1.0;
            self.b1 = 0.0;
            self.b2 = 0.0;
            self.a1 = 0.0;
            self.a2 = 0.0;
            return;
        }
        let a = 10.0f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * (freq.clamp(20.0, fs * 0.45) / fs);
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 * 0.5 * 2.0f32.sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
        let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        self.b0 = (a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha)) / a0;
        self.b1 = (2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0)) / a0;
        self.b2 = (a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha)) / a0;
        self.a1 = (-2.0 * ((a - 1.0) + (a + 1.0) * cos_w0)) / a0;
        self.a2 = ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha) / a0;
    }

    fn set_high_shelf(&mut self, fs: f32, freq: f32, gain_db: f32) {
        if gain_db.abs() < 0.01 {
            self.b0 = 1.0;
            self.b1 = 0.0;
            self.b2 = 0.0;
            self.a1 = 0.0;
            self.a2 = 0.0;
            return;
        }
        let a = 10.0f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * (freq.clamp(20.0, fs * 0.45) / fs);
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 * 0.5 * 2.0f32.sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        self.b0 = (a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha)) / a0;
        self.b1 = (-2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0)) / a0;
        self.b2 = (a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha)) / a0;
        self.a1 = (2.0 * ((a - 1.0) - (a + 1.0) * cos_w0)) / a0;
        self.a2 = ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha) / a0;
    }

    #[inline]
    fn process(&mut self, ch: usize, x: f32) -> f32 {
        let y = self.b0 * x + self.z1[ch];
        self.z1[ch] = self.b1 * x - self.a1 * y + self.z2[ch];
        self.z2[ch] = self.b2 * x - self.a2 * y;
        // Flush denormals to avoid CPU spikes in audiodg.exe
        if self.z1[ch].abs() < 1e-24 {
            self.z1[ch] = 0.0;
        }
        if self.z2[ch].abs() < 1e-24 {
            self.z2[ch] = 0.0;
        }
        y
    }
}

#[inline]
fn db_to_lin(db: f32) -> f32 {
    10.0f32.powf(db / 20.0)
}

#[inline]
fn lin_to_db(lin: f32) -> f32 {
    20.0 * lin.max(1e-6).log10()
}

/// Real-time vocal DSP processor (no heap allocations after construction).
/// Uses RNNoise (`nnnoiseless`) neural denoising at 48 kHz (1–2 ch) with automatic fallback
/// to the adaptive noise-floor suppressor for non-48 kHz or >2 ch streams.
pub struct VoiceDspChain {
    sample_rate: f32,
    params: VoiceDspParams,
    hpf: Biquad,
    eq_low: Biquad,
    eq_mid: Biquad,
    eq_high: Biquad,
    deesser_sc: Biquad,
    // RNNoise neural denoiser + AI VAD gate state (allocated once at init, 0 allocs on audio thread)
    rnnoise: [Box<DenoiseState<'static>>; RNNOISE_MAX_CH],
    rn_in: [[f32; RNNOISE_FRAME]; RNNOISE_MAX_CH],
    rn_out: [[f32; RNNOISE_FRAME]; RNNOISE_MAX_CH],
    rn_pos: usize,
    vad_prob: f32,
    vad_gain: f32,
    vad_hold_samples: u32,
    // Fallback adaptive noise floor + dynamic envelopes
    nr_env: f32,
    nr_floor: f32,
    nr_gain: f32,
    gate_env: f32,
    gate_gain: f32,
    gate_hold_samples: u32,
    deesser_env: f32,
    deesser_gain: f32,
    comp_env: f32,
    comp_gain: f32,
}

impl VoiceDspChain {
    pub fn new(sample_rate: f32) -> Self {
        let fs = sample_rate.clamp(8_000.0, 192_000.0);
        let mut chain = Self {
            sample_rate: fs,
            params: VoiceDspParams::default(),
            hpf: Biquad::default(),
            eq_low: Biquad::default(),
            eq_mid: Biquad::default(),
            eq_high: Biquad::default(),
            deesser_sc: Biquad::default(),
            rnnoise: [DenoiseState::new(), DenoiseState::new()],
            rn_in: [[0.0; RNNOISE_FRAME]; RNNOISE_MAX_CH],
            rn_out: [[0.0; RNNOISE_FRAME]; RNNOISE_MAX_CH],
            rn_pos: 0,
            vad_prob: 0.0,
            vad_gain: 1.0,
            vad_hold_samples: 0,
            nr_env: 0.0,
            nr_floor: 0.002,
            nr_gain: 1.0,
            gate_env: 0.0,
            gate_gain: 1.0,
            gate_hold_samples: 0,
            deesser_env: 0.0,
            deesser_gain: 1.0,
            comp_env: 0.0,
            comp_gain: 1.0,
        };
        chain.recompute_filters();
        chain
    }

    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let fs = sample_rate.clamp(8_000.0, 192_000.0);
        if (fs - self.sample_rate).abs() > 1.0 {
            self.sample_rate = fs;
            self.reset();
            self.recompute_filters();
        }
    }

    pub fn reset(&mut self) {
        self.hpf.reset();
        self.eq_low.reset();
        self.eq_mid.reset();
        self.eq_high.reset();
        self.deesser_sc.reset();
        self.rn_in = [[0.0; RNNOISE_FRAME]; RNNOISE_MAX_CH];
        self.rn_out = [[0.0; RNNOISE_FRAME]; RNNOISE_MAX_CH];
        self.rn_pos = 0;
        self.vad_prob = 0.0;
        self.vad_gain = 1.0;
        self.vad_hold_samples = 0;
        self.nr_env = 0.0;
        self.nr_floor = 0.002;
        self.nr_gain = 1.0;
        self.gate_env = 0.0;
        self.gate_gain = 1.0;
        self.gate_hold_samples = 0;
        self.deesser_env = 0.0;
        self.deesser_gain = 1.0;
        self.comp_env = 0.0;
        self.comp_gain = 1.0;
    }

    pub fn update_params(&mut self, params: VoiceDspParams) {
        let p = params.sanitized();
        let filters_changed = (p.hpf_freq_hz - self.params.hpf_freq_hz).abs() > 0.01
            || (p.veq_low_db - self.params.veq_low_db).abs() > 0.01
            || (p.veq_mid_db - self.params.veq_mid_db).abs() > 0.01
            || (p.veq_high_db - self.params.veq_high_db).abs() > 0.01;
        self.params = p;
        if filters_changed {
            self.recompute_filters();
        }
    }

    fn recompute_filters(&mut self) {
        let fs = self.sample_rate;
        self.hpf
            .set_highpass(fs, self.params.hpf_freq_hz, std::f32::consts::FRAC_1_SQRT_2);
        self.eq_low.set_low_shelf(fs, 180.0, self.params.veq_low_db);
        self.eq_mid
            .set_peaking(fs, 1200.0, 0.8, self.params.veq_mid_db);
        self.eq_high
            .set_high_shelf(fs, 5500.0, self.params.veq_high_db);
        self.deesser_sc.set_bandpass(fs, 6500.0, 2.0);
    }

    /// Process an interleaved 32-bit float audio buffer in-place.
    pub fn process_interleaved_f32(&mut self, samples: &mut [f32], channels: usize) {
        if self.params.enabled == 0 || channels == 0 || channels > MAX_CHANNELS {
            return;
        }
        let frames = samples.len() / channels;
        if frames == 0 {
            return;
        }
        let fs = self.sample_rate;
        let in_gain = db_to_lin(self.params.gain_db);
        let lim_boost = db_to_lin(self.params.limiter_boost_db);
        let comp_makeup = db_to_lin(self.params.comp_makeup_db);

        // Precompute time-constant alphas once per buffer
        let a_fast = (-1.0 / (0.005 * fs)).exp();
        let a_med_rel = (-1.0 / (0.080 * fs)).exp();
        let a_gate_rel = (-1.0 / (0.120 * fs)).exp();
        let a_nr_floor_up = (-1.0 / (2.500 * fs)).exp();
        let a_nr_floor_dn = (-1.0 / (0.050 * fs)).exp();
        let hold_len = (0.040 * fs) as u32;

        let use_rnnoise = self.params.nr_enabled != 0
            && self.params.nr_strength_db > 0.1
            && (fs - 48_000.0).abs() < 100.0
            && channels <= RNNOISE_MAX_CH;
        // AI VAD gate threshold: scales smoothly from 0.25 (gentle) to 0.72 (strict click/TV rejection)
        let vad_thresh = 0.22 + (self.params.nr_strength_db / 24.0).clamp(0.0, 1.0) * 0.50;
        let vad_hold_len = (0.180 * fs) as u32; // 180 ms speech hold so words never clip
        let a_vad_atk = (-1.0 / (0.003 * fs)).exp();
        let a_vad_rel = (-1.0 / (0.090 * fs)).exp();

        for f in 0..frames {
            let base = f * channels;
            // 1 + 2: Input Gain & High-Pass Filter (De-Popper)
            let mut frame_peak = 0.0f32;
            for ch in 0..channels {
                let mut s = samples[base + ch] * in_gain;
                if self.params.hpf_enabled != 0 {
                    s = self.hpf.process(ch, s);
                }
                if use_rnnoise {
                    // Pure phase-coherent RNNoise output (never blend with unaligned raw signal
                    // because RNNoise has an internal 240-sample overlap-add lookahead).
                    let idx = self.rn_pos;
                    let denoised = self.rn_out[ch][idx] * (1.0 / 32768.0);
                    self.rn_in[ch][idx] = s * 32768.0;
                    s = denoised;
                }
                samples[base + ch] = s;
                frame_peak = frame_peak.max(s.abs());
            }
            if use_rnnoise {
                self.rn_pos += 1;
                if self.rn_pos >= RNNOISE_FRAME {
                    let mut max_vad = 0.0f32;
                    for ch in 0..channels {
                        let v =
                            self.rnnoise[ch].process_frame(&mut self.rn_out[ch], &self.rn_in[ch]);
                        max_vad = max_vad.max(v);
                    }
                    self.vad_prob = max_vad;
                    self.rn_pos = 0;
                }
            }

            // 3: AI VAD Gate (crushes mouse clicks, mechanical keyboard, AC & TV when not speaking)
            //    or fallback adaptive noise reduction when not 48 kHz / >2 ch.
            let mut dyn_gain = 1.0f32;
            if use_rnnoise {
                let target_vad = if self.vad_prob >= vad_thresh {
                    self.vad_hold_samples = vad_hold_len;
                    1.0
                } else if self.vad_hold_samples > 0 {
                    self.vad_hold_samples -= 1;
                    1.0
                } else {
                    0.008 // -42 dB silence floor on non-voice transients/clicks
                };
                let alpha = if target_vad > self.vad_gain {
                    a_vad_atk
                } else {
                    a_vad_rel
                };
                self.vad_gain = alpha * self.vad_gain + (1.0 - alpha) * target_vad;
                dyn_gain *= self.vad_gain;
            } else if self.params.nr_enabled != 0 && self.params.nr_strength_db > 0.1 {
                self.nr_env = if frame_peak > self.nr_env {
                    a_fast * self.nr_env + (1.0 - a_fast) * frame_peak
                } else {
                    a_med_rel * self.nr_env + (1.0 - a_med_rel) * frame_peak
                };
                // Track slow minimum envelope as ambient noise floor (capped at -24 dBFS)
                if self.nr_env < self.nr_floor {
                    self.nr_floor =
                        a_nr_floor_dn * self.nr_floor + (1.0 - a_nr_floor_dn) * self.nr_env;
                } else {
                    self.nr_floor = (a_nr_floor_up * self.nr_floor
                        + (1.0 - a_nr_floor_up) * self.nr_env)
                        .min(0.06);
                }
                let snr_db = lin_to_db(self.nr_env) - lin_to_db(self.nr_floor.max(1e-5));
                let target_nr_db = if snr_db < 10.0 {
                    // Smoothly attenuate up to -nr_strength_db when close to noise floor
                    let frac = ((10.0 - snr_db) / 10.0).clamp(0.0, 1.0);
                    -self.params.nr_strength_db * frac * frac
                } else {
                    0.0
                };
                let target_nr_lin = db_to_lin(target_nr_db);
                self.nr_gain = a_fast * self.nr_gain + (1.0 - a_fast) * target_nr_lin;
                dyn_gain *= self.nr_gain;
            }

            // 4: Noise Gate / Expander
            if self.params.gate_enabled != 0 {
                self.gate_env = if frame_peak > self.gate_env {
                    a_fast * self.gate_env + (1.0 - a_fast) * frame_peak
                } else {
                    a_gate_rel * self.gate_env + (1.0 - a_gate_rel) * frame_peak
                };
                let env_db = lin_to_db(self.gate_env);
                let target_gate_lin = if env_db >= self.params.gate_thresh_db {
                    self.gate_hold_samples = hold_len;
                    1.0
                } else if self.gate_hold_samples > 0 {
                    self.gate_hold_samples -= 1;
                    1.0
                } else {
                    let under = self.params.gate_thresh_db - env_db;
                    let atten_db = -(under * (self.params.gate_ratio - 1.0)).min(48.0);
                    db_to_lin(atten_db)
                };
                let alpha = if target_gate_lin > self.gate_gain {
                    a_fast
                } else {
                    a_gate_rel
                };
                self.gate_gain = alpha * self.gate_gain + (1.0 - alpha) * target_gate_lin;
                dyn_gain *= self.gate_gain;
            }

            // Apply NR + Gate, then 5: 3-band Voice EQ, then measure sidechain for De-Esser
            let mut sib_peak = 0.0f32;
            let mut eq_peak = 0.0f32;
            for ch in 0..channels {
                let mut s = samples[base + ch] * dyn_gain;
                if self.params.veq_enabled != 0 {
                    s = self.eq_low.process(ch, s);
                    s = self.eq_mid.process(ch, s);
                    s = self.eq_high.process(ch, s);
                }
                if self.params.deesser_enabled != 0 {
                    let sc = self.deesser_sc.process(ch, s).abs();
                    sib_peak = sib_peak.max(sc);
                }
                samples[base + ch] = s;
                eq_peak = eq_peak.max(s.abs());
            }

            // 6: De-Esser
            let mut post_gain = 1.0f32;
            if self.params.deesser_enabled != 0 {
                self.deesser_env = if sib_peak > self.deesser_env {
                    a_fast * self.deesser_env + (1.0 - a_fast) * sib_peak
                } else {
                    a_med_rel * self.deesser_env + (1.0 - a_med_rel) * sib_peak
                };
                let sib_db = lin_to_db(self.deesser_env);
                let target_des_lin = if sib_db > self.params.deesser_thresh_db {
                    let over = sib_db - self.params.deesser_thresh_db;
                    db_to_lin(-(over * 0.65).min(12.0))
                } else {
                    1.0
                };
                self.deesser_gain = a_fast * self.deesser_gain + (1.0 - a_fast) * target_des_lin;
                post_gain *= self.deesser_gain;
            }

            // 7: Compressor
            if self.params.comp_enabled != 0 && self.params.comp_ratio > 1.01 {
                let level = eq_peak * post_gain;
                self.comp_env = if level > self.comp_env {
                    a_fast * self.comp_env + (1.0 - a_fast) * level
                } else {
                    a_med_rel * self.comp_env + (1.0 - a_med_rel) * level
                };
                let env_db = lin_to_db(self.comp_env);
                let target_comp_lin = if env_db > self.params.comp_thresh_db {
                    let over = env_db - self.params.comp_thresh_db;
                    let reduced = over / self.params.comp_ratio;
                    db_to_lin(reduced - over)
                } else {
                    1.0
                };
                self.comp_gain = a_fast * self.comp_gain + (1.0 - a_fast) * target_comp_lin;
                post_gain *= self.comp_gain * comp_makeup;
            }

            // 8: Limiter (boost + soft-knee brickwall at -0.5 dBFS ≈ 0.944)
            let total = post_gain * lim_boost;
            for ch in 0..channels {
                let mut s = samples[base + ch] * total;
                let a = s.abs();
                if a > 0.85 {
                    // Smooth tanh-style saturation from 0.85 -> 0.95
                    let excess = (a - 0.85) / 0.10;
                    let shaped = 0.85 + 0.10 * excess.tanh();
                    s = s.signum() * shaped.min(0.95);
                }
                samples[base + ch] = s;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(buf: &[f32]) -> f32 {
        let sum: f32 = buf.iter().map(|s| s * s).sum();
        (sum / buf.len().max(1) as f32).sqrt()
    }

    fn sine_wave(freq: f32, fs: f32, amp: f32, len: usize) -> Vec<f32> {
        (0..len)
            .map(|i| amp * (2.0 * PI * freq * (i as f32) / fs).sin())
            .collect()
    }

    #[test]
    fn params_binary_roundtrip_and_sanitization() {
        let mut p = VoiceDspParams::default();
        assert!(p.apply_preset("broadcaster1"));
        p.gain_db = 99.0; // out of bounds -> clamped
        let clean = p.sanitized();
        assert_eq!(clean.gain_db, 20.0);
        let bytes = clean.to_bytes();
        let decoded = VoiceDspParams::from_bytes(&bytes).expect("valid decode");
        assert_eq!(decoded, clean);
        assert!(VoiceDspParams::from_bytes(&[0u8; 4]).is_none());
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

    #[test]
    fn bypass_leaves_buffer_untouched() {
        let mut chain = VoiceDspChain::new(48_000.0);
        let orig = sine_wave(440.0, 48_000.0, 0.5, 480);
        let mut buf = orig.clone();
        chain.process_interleaved_f32(&mut buf, 1);
        assert_eq!(buf, orig);
    }

    #[test]
    fn highpass_attenuates_30hz_rumble_and_preserves_1khz() {
        let mut chain = VoiceDspChain::new(48_000.0);
        let mut p = VoiceDspParams {
            enabled: 1,
            hpf_enabled: 1,
            hpf_freq_hz: 150.0,
            nr_enabled: 0,
            gate_enabled: 0,
            veq_enabled: 0,
            deesser_enabled: 0,
            comp_enabled: 0,
            ..Default::default()
        };
        p.limiter_boost_db = 0.0;
        chain.update_params(p);

        let mut low = sine_wave(30.0, 48_000.0, 0.5, 4800);
        let low_in = rms(&low[2400..]);
        chain.process_interleaved_f32(&mut low, 1);
        let low_out = rms(&low[2400..]);
        assert!(
            low_out < low_in * 0.15,
            "30 Hz rumble not attenuated: in={low_in} out={low_out}"
        );

        chain.reset();
        let mut mid = sine_wave(1000.0, 48_000.0, 0.5, 4800);
        let mid_in = rms(&mid[2400..]);
        chain.process_interleaved_f32(&mut mid, 1);
        let mid_out = rms(&mid[2400..]);
        assert!(
            mid_out > mid_in * 0.90,
            "1 kHz voice attenuated too much: in={mid_in} out={mid_out}"
        );
    }

    #[test]
    fn noise_gate_attenuates_quiet_floor_and_passes_voice() {
        let mut chain = VoiceDspChain::new(48_000.0);
        chain.update_params(VoiceDspParams {
            enabled: 1,
            hpf_enabled: 0,
            nr_enabled: 0,
            gate_enabled: 1,
            gate_thresh_db: -30.0,
            gate_ratio: 6.0,
            veq_enabled: 0,
            deesser_enabled: 0,
            comp_enabled: 0,
            ..Default::default()
        });

        // Quiet noise (-50 dBFS ≈ 0.00316)
        let mut quiet = sine_wave(500.0, 48_000.0, 0.003, 24_000);
        chain.process_interleaved_f32(&mut quiet, 1);
        assert!(rms(&quiet[18_000..]) < 0.0008);

        // Loud voice (-10 dBFS ≈ 0.316)
        let mut loud = sine_wave(500.0, 48_000.0, 0.3, 9_600);
        let loud_in = rms(&loud[4_800..]);
        chain.process_interleaved_f32(&mut loud, 1);
        assert!(rms(&loud[4_800..]) > loud_in * 0.85);
    }

    #[test]
    fn limiter_prevents_clipping_under_heavy_boost() {
        let mut chain = VoiceDspChain::new(48_000.0);
        chain.update_params(VoiceDspParams {
            enabled: 1,
            gain_db: 18.0,
            hpf_enabled: 0,
            nr_enabled: 0,
            gate_enabled: 0,
            veq_enabled: 0,
            deesser_enabled: 0,
            comp_enabled: 0,
            limiter_boost_db: 12.0,
            ..Default::default()
        });
        let mut buf = sine_wave(440.0, 48_000.0, 0.8, 2400);
        chain.process_interleaved_f32(&mut buf, 1);
        let peak = buf.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
        assert!(peak <= 0.951, "limiter failed to cap peak: {peak}");
    }

    #[test]
    fn rnnoise_suppresses_broadband_static_noise_at_48khz() {
        let mut chain = VoiceDspChain::new(48_000.0);
        chain.update_params(VoiceDspParams {
            enabled: 1,
            hpf_enabled: 0,
            nr_enabled: 1,
            nr_strength_db: 24.0,
            gate_enabled: 0,
            veq_enabled: 0,
            deesser_enabled: 0,
            comp_enabled: 0,
            limiter_boost_db: 0.0,
            ..Default::default()
        });
        // Deterministic pseudo-random white noise (~ -30 dBFS)
        let mut seed: u32 = 0x1234_5678;
        let mut noise: Vec<f32> = (0..14_400)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let u = ((seed >> 8) as f32 / (1u32 << 24) as f32) * 2.0 - 1.0;
                u * 0.04
            })
            .collect();
        let in_rms = rms(&noise[9_600..]);
        chain.process_interleaved_f32(&mut noise, 1);
        let out_rms = rms(&noise[9_600..]);
        assert!(
            out_rms < in_rms * 0.50,
            "RNNoise did not suppress broadband noise: in={in_rms} out={out_rms}"
        );
    }
}
