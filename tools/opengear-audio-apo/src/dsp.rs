//! Real-time voice DSP chain run by `opengear_audio_apo.dll` inside `audiodg.exe`.
//!
//! Processing order:
//! 1. Input gain, then RNNoise (48 kHz, 1–2 ch) or a delay line of the same length
//! 2. High-pass filter (de-popper, 50–250 Hz)
//! 3. AI VAD gate (RNNoise) or adaptive noise-floor suppressor (other formats)
//! 4. Noise gate / expander
//! 5. 3-band voice EQ (low shelf 180 Hz, mid peak 1.2 kHz, high shelf 5.5 kHz)
//! 6. Split-band de-esser: 6.5 kHz sidechain, gain reduction applied to the band above 5 kHz only
//! 7. Compressor
//! 8. Boost + peak limiter (instant attack, hold, smooth release) with a -1 dBFS ceiling
//! 9. Soft clipper, as a safety stage only (it starts above the limiter ceiling)
//!
//! Latency is constant for a given stream format ([`VoiceDspChain::latency_frames`]): every path,
//! bypass included, goes through the same delay, so toggling a stage never shifts the timeline
//! and `GetLatency` stays true. Enable/disable transitions crossfade over 10 ms and restart the
//! affected state from silence: nothing buffered before a disable can come back. No heap
//! allocation after construction.
//!
//! The parameter block layout is shared with `opengear-platform` (`voice_dsp.rs`); this chain only
//! reads it.

use crate::voice_dsp::{MAX_CHANNELS, VoiceDspParams};
use nnnoiseless::DenoiseState;
use std::f32::consts::{FRAC_1_SQRT_2, PI};

const RN_FRAME: usize = DenoiseState::FRAME_SIZE; // 480 samples (10 ms @ 48 kHz)
const RN_MAX_CH: usize = 2;
/// One frame of input buffering plus RNNoise's own one-frame overlap-add delay (measured: the
/// output of frame `k` is the denoised input of frame `k - 1`).
const RN_LATENCY: usize = 2 * RN_FRAME;
/// Silent frames fed to RNNoise on restart (~20 µs each, only on a restart): they flush its
/// analysis/synthesis memories, its 1728-sample pitch history and let its private DC-blocking
/// biquad (~500-sample time constant) decay to ~-120 dBFS, without reallocating the state.
const RN_FLUSH_FRAMES: usize = 8;
/// RNNoise works on 16-bit PCM magnitudes.
const RN_SCALE: f32 = 32768.0;
/// Limiter ceiling: -1 dBFS.
pub const LIMITER_CEILING: f32 = 0.891_250_9;
/// Safety soft clipper: identity up to the knee (above the limiter ceiling), then tanh up to max.
const CLIP_KNEE: f32 = 0.9;
const CLIP_MAX: f32 = 0.95;
const DEESS_SPLIT_HZ: f32 = 5_000.0;
/// Envelope values below this (-400 dB) are flushed to an exact zero (anti-denormal).
const DENORMAL_FLOOR: f32 = 1e-20;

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

    fn set_identity(&mut self) {
        self.b0 = 1.0;
        self.b1 = 0.0;
        self.b2 = 0.0;
        self.a1 = 0.0;
        self.a2 = 0.0;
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

    fn set_lowpass(&mut self, fs: f32, freq: f32, q: f32) {
        let w0 = 2.0 * PI * (freq.clamp(20.0, fs * 0.45) / fs);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        self.b0 = ((1.0 - cos_w0) * 0.5) / a0;
        self.b1 = (1.0 - cos_w0) / a0;
        self.b2 = ((1.0 - cos_w0) * 0.5) / a0;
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
            return self.set_identity();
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
            return self.set_identity();
        }
        let a = 10.0f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * (freq.clamp(20.0, fs * 0.45) / fs);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() * 0.5 * 2.0f32.sqrt();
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
            return self.set_identity();
        }
        let a = 10.0f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * (freq.clamp(20.0, fs * 0.45) / fs);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() * 0.5 * 2.0f32.sqrt();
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
        self.z1[ch] = flush_denormal(self.b1 * x - self.a1 * y + self.z2[ch]);
        self.z2[ch] = flush_denormal(self.b2 * x - self.a2 * y);
        y
    }
}

/// 4th-order Linkwitz-Riley crossover: low = 2 cascaded Butterworth low-passes, high = 2 cascaded
/// Butterworth high-passes at the same frequency. The two outputs are in phase at every frequency
/// and sum to an allpass, so `low + g·high` has a magnitude between `g` and 1 everywhere.
#[derive(Debug, Clone, Copy, Default)]
struct Lr4Split {
    lp: [Biquad; 2],
    hp: [Biquad; 2],
}

impl Lr4Split {
    fn set(&mut self, fs: f32, freq: f32) {
        for lp in &mut self.lp {
            lp.set_lowpass(fs, freq, FRAC_1_SQRT_2);
        }
        for hp in &mut self.hp {
            hp.set_highpass(fs, freq, FRAC_1_SQRT_2);
        }
    }

    fn reset(&mut self) {
        self.lp
            .iter_mut()
            .chain(&mut self.hp)
            .for_each(Biquad::reset);
    }

    #[inline]
    fn split(&mut self, ch: usize, x: f32) -> (f32, f32) {
        let low = self.lp[0].process(ch, x);
        let low = self.lp[1].process(ch, low);
        let high = self.hp[0].process(ch, x);
        let high = self.hp[1].process(ch, high);
        (low, high)
    }
}

#[inline]
fn flush_denormal(x: f32) -> f32 {
    if x.abs() < DENORMAL_FLOOR { 0.0 } else { x }
}

/// One-pole envelope follower with separate rise/fall coefficients.
#[inline]
fn follow(env: f32, x: f32, a_up: f32, a_down: f32) -> f32 {
    let a = if x > env { a_up } else { a_down };
    flush_denormal(a * env + (1.0 - a) * x)
}

/// Linear ramp of `v` toward `target` by at most `step`.
#[inline]
fn ramp(v: f32, target: f32, step: f32) -> f32 {
    if v < target {
        (v + step).min(target)
    } else {
        (v - step).max(target)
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

/// Final safety stage: identity up to [`CLIP_KNEE`], then a tanh curve that never exceeds
/// [`CLIP_MAX`]. The limiter keeps peaks under [`LIMITER_CEILING`] < knee, so this only acts on
/// non-finite gain corner cases, never in normal operation.
#[inline]
fn soft_clip(s: f32) -> f32 {
    let a = s.abs();
    if a <= CLIP_KNEE {
        return s;
    }
    let range = CLIP_MAX - CLIP_KNEE;
    s.signum() * (CLIP_KNEE + range * ((a - CLIP_KNEE) / range).tanh())
}

#[inline]
fn nr_on(p: &VoiceDspParams) -> bool {
    p.nr_enabled != 0 && p.nr_strength_db > 0.1
}

/// Real-time vocal DSP processor (no heap allocations after construction).
pub struct VoiceDspChain {
    sample_rate: f32,
    channels: usize,
    /// Frames of delay added on every path for this format (constant while the stream runs).
    latency: usize,
    params: VoiceDspParams,
    hpf: Biquad,
    eq_low: Biquad,
    eq_mid: Biquad,
    eq_high: Biquad,
    deess_sc: Biquad,
    /// De-esser band split (matched Linkwitz-Riley pair at [`DEESS_SPLIT_HZ`]).
    deess_split: Lr4Split,
    /// Raw-input delay line aligned with the RNNoise output (bypass and non-RNNoise path).
    dry: [[f32; RN_LATENCY]; RN_MAX_CH],
    dry_pos: usize,
    // RNNoise neural denoiser + VAD gate (allocated once, flushed in place on restart).
    rnnoise: [Box<DenoiseState<'static>>; RN_MAX_CH],
    rn_in: [[f32; RN_FRAME]; RN_MAX_CH],
    rn_out: [[f32; RN_FRAME]; RN_MAX_CH],
    rn_pos: usize,
    rn_running: bool,
    /// Samples since the last RNNoise restart, saturating at [`RN_LATENCY`] (output valid).
    rn_warm: usize,
    /// Crossfade 0 (delay line) → 1 (RNNoise output).
    rn_mix: f32,
    vad_prob: f32,
    vad_gain: f32,
    vad_hold: u32,
    /// The processing stages run (enabled, or fading out after a disable).
    chain_live: bool,
    /// Crossfade 0 (delayed raw input) → 1 (processed).
    wet: f32,
    // Fallback adaptive noise floor + dynamics envelopes.
    nr_env: f32,
    nr_floor: f32,
    nr_gain: f32,
    gate_env: f32,
    gate_gain: f32,
    gate_hold: u32,
    deess_env: f32,
    deess_gain: f32,
    comp_env: f32,
    comp_gain: f32,
    lim_gain: f32,
    lim_hold: u32,
}

impl VoiceDspChain {
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        let mut chain = Self {
            sample_rate: 48_000.0,
            channels: 1,
            latency: 0,
            params: VoiceDspParams::default(),
            hpf: Biquad::default(),
            eq_low: Biquad::default(),
            eq_mid: Biquad::default(),
            eq_high: Biquad::default(),
            deess_sc: Biquad::default(),
            deess_split: Lr4Split::default(),
            dry: [[0.0; RN_LATENCY]; RN_MAX_CH],
            dry_pos: 0,
            rnnoise: [DenoiseState::new(), DenoiseState::new()],
            rn_in: [[0.0; RN_FRAME]; RN_MAX_CH],
            rn_out: [[0.0; RN_FRAME]; RN_MAX_CH],
            rn_pos: 0,
            rn_running: false,
            rn_warm: 0,
            rn_mix: 0.0,
            vad_prob: 0.0,
            vad_gain: 1.0,
            vad_hold: 0,
            chain_live: false,
            wet: 0.0,
            nr_env: 0.0,
            nr_floor: 0.002,
            nr_gain: 1.0,
            gate_env: 0.0,
            gate_gain: 1.0,
            gate_hold: 0,
            deess_env: 0.0,
            deess_gain: 1.0,
            comp_env: 0.0,
            comp_gain: 1.0,
            lim_gain: 1.0,
            lim_hold: 0,
        };
        chain.set_format(sample_rate, channels);
        chain
    }

    /// New stream format (`LockForProcess`): recomputes latency and filters, resets all state.
    pub fn set_format(&mut self, sample_rate: f32, channels: usize) {
        self.sample_rate = sample_rate.clamp(8_000.0, 192_000.0);
        self.channels = channels.clamp(1, MAX_CHANNELS);
        let rn_capable = (self.sample_rate - 48_000.0).abs() < 100.0 && self.channels <= RN_MAX_CH;
        self.latency = if rn_capable { RN_LATENCY } else { 0 };
        self.reset();
        self.recompute_filters();
    }

    /// Delay in frames added by the chain for the current format, on every path (bypass too).
    pub fn latency_frames(&self) -> usize {
        self.latency
    }

    /// [`Self::latency_frames`] in the 100-ns units `IAudioProcessingObject::GetLatency` expects.
    pub fn latency_hns(&self) -> i64 {
        (self.latency_frames() as f64 * 10_000_000.0 / self.sample_rate as f64).round() as i64
    }

    /// Back to silence: delay line, RNNoise and every stage (cheap: RNNoise is flushed lazily on
    /// its next start).
    pub fn reset(&mut self) {
        self.dry = [[0.0; RN_LATENCY]; RN_MAX_CH];
        self.dry_pos = 0;
        self.chain_live = false;
        self.wet = 0.0;
        self.rn_running = false;
        self.rn_mix = 0.0;
        self.reset_stages();
    }

    fn reset_stages(&mut self) {
        self.hpf.reset();
        self.eq_low.reset();
        self.eq_mid.reset();
        self.eq_high.reset();
        self.deess_sc.reset();
        self.deess_split.reset();
        self.reset_nr_fallback();
        self.gate_env = 0.0;
        self.gate_gain = 1.0;
        self.gate_hold = 0;
        self.deess_env = 0.0;
        self.deess_gain = 1.0;
        self.comp_env = 0.0;
        self.comp_gain = 1.0;
        self.lim_gain = 1.0;
        self.lim_hold = 0;
    }

    fn reset_nr_fallback(&mut self) {
        self.nr_env = 0.0;
        self.nr_floor = 0.002;
        self.nr_gain = 1.0;
    }

    /// Starts RNNoise from silence: buffers zeroed and internal memories flushed with silent
    /// frames (no allocation), so no audio from before the last stop can be replayed.
    fn restart_rnnoise(&mut self) {
        self.rn_in = [[0.0; RN_FRAME]; RN_MAX_CH];
        for ch in 0..self.channels.min(RN_MAX_CH) {
            for _ in 0..RN_FLUSH_FRAMES {
                self.rnnoise[ch].process_frame(&mut self.rn_out[ch], &self.rn_in[ch]);
            }
        }
        self.rn_out = [[0.0; RN_FRAME]; RN_MAX_CH];
        self.rn_pos = 0;
        self.rn_warm = 0;
        self.rn_mix = 0.0;
        self.vad_prob = 0.0;
        // Start with the VAD gate open so the first syllable is never chopped.
        self.vad_gain = 1.0;
        self.vad_hold = (0.180 * self.sample_rate) as u32;
        self.rn_running = true;
    }

    pub fn update_params(&mut self, params: VoiceDspParams) {
        let p = params.sanitized();
        let old = self.params;
        let filters_changed = (p.hpf_freq_hz - old.hpf_freq_hz).abs() > 0.01
            || (p.veq_low_db - old.veq_low_db).abs() > 0.01
            || (p.veq_mid_db - old.veq_mid_db).abs() > 0.01
            || (p.veq_high_db - old.veq_high_db).abs() > 0.01;
        self.params = p;
        if filters_changed {
            self.recompute_filters();
        }
        // A stage switched back on restarts from silence instead of resuming stale history
        // (the master switch and RNNoise are handled in `process` with a crossfade).
        let switched_on = |was: u32, now: u32| was == 0 && now != 0;
        if switched_on(old.hpf_enabled, p.hpf_enabled) {
            self.hpf.reset();
        }
        if !nr_on(&old) && nr_on(&p) {
            self.reset_nr_fallback();
        }
        if switched_on(old.gate_enabled, p.gate_enabled) {
            self.gate_env = 0.0;
            self.gate_gain = 1.0;
            self.gate_hold = 0;
        }
        if switched_on(old.veq_enabled, p.veq_enabled) {
            self.eq_low.reset();
            self.eq_mid.reset();
            self.eq_high.reset();
        }
        if switched_on(old.deesser_enabled, p.deesser_enabled) {
            self.deess_sc.reset();
            self.deess_split.reset();
            self.deess_env = 0.0;
            self.deess_gain = 1.0;
        }
        if switched_on(old.comp_enabled, p.comp_enabled) {
            self.comp_env = 0.0;
            self.comp_gain = 1.0;
        }
    }

    fn recompute_filters(&mut self) {
        let fs = self.sample_rate;
        self.hpf
            .set_highpass(fs, self.params.hpf_freq_hz, FRAC_1_SQRT_2);
        self.eq_low.set_low_shelf(fs, 180.0, self.params.veq_low_db);
        self.eq_mid
            .set_peaking(fs, 1200.0, 0.8, self.params.veq_mid_db);
        self.eq_high
            .set_high_shelf(fs, 5500.0, self.params.veq_high_db);
        self.deess_sc.set_bandpass(fs, 6500.0, 2.0);
        self.deess_split.set(fs, DEESS_SPLIT_HZ);
    }

    /// Delays one sample of channel `ch` by [`Self::latency_frames`].
    #[inline]
    fn delay(&mut self, ch: usize, x: f32) -> f32 {
        if self.latency == 0 {
            return x;
        }
        std::mem::replace(&mut self.dry[ch][self.dry_pos], x)
    }

    #[inline]
    fn advance_delay(&mut self) {
        if self.latency != 0 {
            self.dry_pos = (self.dry_pos + 1) % self.latency;
        }
    }

    /// Bypass: only the constant delay, so the timeline matches the processed path.
    fn delay_only(&mut self, samples: &mut [f32]) {
        if self.latency == 0 {
            return;
        }
        for frame in samples.chunks_exact_mut(self.channels) {
            for (ch, s) in frame.iter_mut().enumerate() {
                *s = self.delay(ch, *s);
            }
            self.advance_delay();
        }
    }

    /// Process an interleaved 32-bit float buffer of the current format in place.
    pub fn process(&mut self, samples: &mut [f32]) {
        let channels = self.channels;
        let frames = samples.len() / channels;
        if frames == 0 {
            return;
        }
        let samples = &mut samples[..frames * channels];
        // A NaN/inf from the driver would poison every filter, envelope and RNNoise state until
        // the next LockForProcess: treat it as silence.
        for s in samples.iter_mut() {
            if !s.is_finite() {
                *s = 0.0;
            }
        }
        let enabled = self.params.enabled != 0;
        if enabled && !self.chain_live {
            self.reset_stages();
            self.chain_live = true; // `wet` is 0: fades in from the delayed raw input
        }
        if !self.chain_live {
            self.delay_only(samples);
            return;
        }
        let rn_want = enabled && self.latency != 0 && nr_on(&self.params);
        if rn_want && !self.rn_running {
            self.restart_rnnoise();
        }
        let rn_run = self.rn_running;

        let fs = self.sample_rate;
        let in_gain = db_to_lin(self.params.gain_db);
        let lim_boost = db_to_lin(self.params.limiter_boost_db);
        let comp_makeup = db_to_lin(self.params.comp_makeup_db);
        let hpf_on = self.params.hpf_enabled != 0;
        let veq_on = self.params.veq_enabled != 0;
        let deess_on = self.params.deesser_enabled != 0;
        let comp_on = self.params.comp_enabled != 0 && self.params.comp_ratio > 1.01;
        let fallback_nr = self.latency == 0 && nr_on(&self.params);

        // Time constants, once per buffer.
        let a_fast = (-1.0 / (0.005 * fs)).exp();
        let a_med_rel = (-1.0 / (0.080 * fs)).exp();
        let a_gate_rel = (-1.0 / (0.120 * fs)).exp();
        let a_nr_floor_up = (-1.0 / (2.500 * fs)).exp();
        let a_nr_floor_dn = (-1.0 / (0.050 * fs)).exp();
        let a_lim_rel = (-1.0 / (0.100 * fs)).exp();
        let hold_len = (0.040 * fs) as u32;
        let lim_hold_len = (0.010 * fs) as u32;
        let xfade_step = 1.0 / (0.010 * fs);
        // AI VAD gate threshold: 0.22 (gentle) to 0.72 (strict click/TV rejection).
        let vad_thresh = 0.22 + (self.params.nr_strength_db / 24.0).clamp(0.0, 1.0) * 0.50;
        let vad_hold_len = (0.180 * fs) as u32; // speech hold so words never clip
        let a_vad_atk = (-1.0 / (0.003 * fs)).exp();
        let a_vad_rel = (-1.0 / (0.090 * fs)).exp();
        let wet_target = if enabled { 1.0 } else { 0.0 };

        let mut dry = [0.0f32; MAX_CHANNELS];
        let mut low = [0.0f32; MAX_CHANNELS];
        let mut high = [0.0f32; MAX_CHANNELS];
        for frame in samples.chunks_exact_mut(channels) {
            self.wet = ramp(self.wet, wet_target, xfade_step);
            if rn_run {
                let warm = rn_want && self.rn_warm >= RN_LATENCY;
                self.rn_mix = ramp(self.rn_mix, if warm { 1.0 } else { 0.0 }, xfade_step);
            }

            // 1 + 2: gain, RNNoise or equal delay, high-pass.
            let mut frame_peak = 0.0f32;
            for ch in 0..channels {
                let x = frame[ch];
                let xd = self.delay(ch, x);
                dry[ch] = xd;
                let mut s = xd * in_gain;
                if rn_run {
                    let pos = self.rn_pos;
                    let denoised = self.rn_out[ch][pos] * (1.0 / RN_SCALE);
                    self.rn_in[ch][pos] = x * in_gain * RN_SCALE;
                    s += self.rn_mix * (denoised - s);
                }
                if hpf_on {
                    s = self.hpf.process(ch, s);
                }
                frame[ch] = s;
                frame_peak = frame_peak.max(s.abs());
            }
            self.advance_delay();
            if rn_run {
                self.rn_warm = (self.rn_warm + 1).min(RN_LATENCY);
                self.rn_pos += 1;
                if self.rn_pos == RN_FRAME {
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

            // 3: AI VAD gate, or fallback adaptive noise reduction (formats RNNoise can't take).
            let mut dyn_gain = 1.0f32;
            if rn_run {
                let target = if self.vad_prob >= vad_thresh {
                    self.vad_hold = vad_hold_len;
                    1.0
                } else if self.vad_hold > 0 {
                    self.vad_hold -= 1;
                    1.0
                } else {
                    0.008 // -42 dB floor on non-voice transients/clicks
                };
                let a = if target > self.vad_gain {
                    a_vad_atk
                } else {
                    a_vad_rel
                };
                self.vad_gain = a * self.vad_gain + (1.0 - a) * target;
                dyn_gain *= 1.0 + self.rn_mix * (self.vad_gain - 1.0);
            } else if fallback_nr {
                self.nr_env = follow(self.nr_env, frame_peak, a_fast, a_med_rel);
                // Slow minimum envelope = ambient noise floor (capped at -24 dBFS).
                self.nr_floor = if self.nr_env < self.nr_floor {
                    flush_denormal(
                        a_nr_floor_dn * self.nr_floor + (1.0 - a_nr_floor_dn) * self.nr_env,
                    )
                } else {
                    (a_nr_floor_up * self.nr_floor + (1.0 - a_nr_floor_up) * self.nr_env).min(0.06)
                };
                let snr_db = lin_to_db(self.nr_env) - lin_to_db(self.nr_floor.max(1e-5));
                let target_db = if snr_db < 10.0 {
                    let frac = ((10.0 - snr_db) / 10.0).clamp(0.0, 1.0);
                    -self.params.nr_strength_db * frac * frac
                } else {
                    0.0
                };
                self.nr_gain = a_fast * self.nr_gain + (1.0 - a_fast) * db_to_lin(target_db);
                dyn_gain *= self.nr_gain;
            }

            // 4: noise gate / expander.
            if self.params.gate_enabled != 0 {
                self.gate_env = follow(self.gate_env, frame_peak, a_fast, a_gate_rel);
                let env_db = lin_to_db(self.gate_env);
                let target = if env_db >= self.params.gate_thresh_db {
                    self.gate_hold = hold_len;
                    1.0
                } else if self.gate_hold > 0 {
                    self.gate_hold -= 1;
                    1.0
                } else {
                    let under = self.params.gate_thresh_db - env_db;
                    db_to_lin(-(under * (self.params.gate_ratio - 1.0)).min(48.0))
                };
                let a = if target > self.gate_gain {
                    a_fast
                } else {
                    a_gate_rel
                };
                self.gate_gain = a * self.gate_gain + (1.0 - a) * target;
                dyn_gain *= self.gate_gain;
            }

            // 5: voice EQ, then de-esser sidechain and high band split.
            let mut sib_peak = 0.0f32;
            for ch in 0..channels {
                let mut s = frame[ch] * dyn_gain;
                if veq_on {
                    s = self.eq_low.process(ch, s);
                    s = self.eq_mid.process(ch, s);
                    s = self.eq_high.process(ch, s);
                }
                if deess_on {
                    sib_peak = sib_peak.max(self.deess_sc.process(ch, s).abs());
                    let (lo, hi) = self.deess_split.split(ch, s);
                    low[ch] = lo;
                    high[ch] = hi;
                } else {
                    low[ch] = s;
                    high[ch] = 0.0;
                }
            }

            // 6: split-band de-esser: out = low + g·high on a matched Linkwitz-Riley pair.
            // low + high is allpass (flat magnitude), so g = 1 is transparent in level, the cut is
            // bounded by g at every frequency, and the band well below the split is untouched.
            let mut g = 1.0f32;
            if deess_on {
                self.deess_env = follow(self.deess_env, sib_peak, a_fast, a_med_rel);
                let sib_db = lin_to_db(self.deess_env);
                let target = if sib_db > self.params.deesser_thresh_db {
                    let over = sib_db - self.params.deesser_thresh_db;
                    db_to_lin(-(over * 0.65).min(12.0))
                } else {
                    1.0
                };
                self.deess_gain = a_fast * self.deess_gain + (1.0 - a_fast) * target;
                g = self.deess_gain;
            }
            let mut level = 0.0f32;
            for ch in 0..channels {
                let s = low[ch] + g * high[ch];
                frame[ch] = s;
                level = level.max(s.abs());
            }

            // 7: compressor.
            let mut post_gain = 1.0f32;
            if comp_on {
                self.comp_env = follow(self.comp_env, level, a_fast, a_med_rel);
                let env_db = lin_to_db(self.comp_env);
                let target = if env_db > self.params.comp_thresh_db {
                    let over = env_db - self.params.comp_thresh_db;
                    db_to_lin(over / self.params.comp_ratio - over)
                } else {
                    1.0
                };
                self.comp_gain = a_fast * self.comp_gain + (1.0 - a_fast) * target;
                post_gain = self.comp_gain * comp_makeup;
            }

            // 8: boost + peak limiter. Instant attack (the gain never lets a sample through above
            // the ceiling), 10 ms hold re-armed on every peak, then 100 ms release toward unity:
            // a steady tone gets a constant gain instead of being waveshaped.
            let drive = post_gain * lim_boost;
            let peak = level * drive;
            let target = if peak > LIMITER_CEILING {
                LIMITER_CEILING / peak
            } else {
                1.0
            };
            let released = if self.lim_hold > 0 {
                self.lim_hold -= 1;
                self.lim_gain
            } else {
                1.0 - a_lim_rel * (1.0 - self.lim_gain)
            };
            if target <= released {
                self.lim_gain = target;
                self.lim_hold = lim_hold_len;
            } else {
                self.lim_gain = released;
            }
            let g = drive * self.lim_gain;

            // 9: safety soft clipper, then enable/disable crossfade with the delayed input.
            for ch in 0..channels {
                let s = soft_clip(frame[ch] * g);
                frame[ch] = if self.wet >= 1.0 {
                    s
                } else {
                    dry[ch] + self.wet * (s - dry[ch])
                };
            }
        }

        if !enabled && self.wet <= 0.0 {
            // Fully faded out: idle until the next enable, which restarts from silence.
            self.chain_live = false;
            self.rn_running = false;
            self.rn_mix = 0.0;
        } else if rn_run && !rn_want && self.rn_mix <= 0.0 {
            self.rn_running = false;
        }
    }

    /// RNNoise is currently being run (tests: proves the RNNoise path was exercised).
    #[cfg(test)]
    pub(crate) fn rnnoise_running(&self) -> bool {
        self.rn_running
    }

    #[cfg(test)]
    fn has_subnormal_state(&self) -> bool {
        let sub = |x: f32| x != 0.0 && x.abs() < f32::MIN_POSITIVE;
        let biquads = [
            &self.hpf,
            &self.eq_low,
            &self.eq_mid,
            &self.eq_high,
            &self.deess_sc,
            &self.deess_split.lp[0],
            &self.deess_split.lp[1],
            &self.deess_split.hp[0],
            &self.deess_split.hp[1],
        ];
        [
            self.nr_env,
            self.nr_floor,
            self.gate_env,
            self.deess_env,
            self.comp_env,
            self.vad_gain,
            self.lim_gain,
        ]
        .into_iter()
        .chain(biquads.iter().flat_map(|b| b.z1.into_iter().chain(b.z2)))
        .any(sub)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f32 = 48_000.0;

    fn rms(buf: &[f32]) -> f32 {
        let sum: f32 = buf.iter().map(|s| s * s).sum();
        (sum / buf.len().max(1) as f32).sqrt()
    }

    fn sine(freq: f32, amp: f32, len: usize) -> Vec<f32> {
        (0..len)
            .map(|i| amp * (2.0 * PI * freq * i as f32 / FS).sin())
            .collect()
    }

    /// Amplitude of the `freq` component (integer number of periods in `buf` for exactness).
    fn tone_amp(buf: &[f32], freq: f32) -> f64 {
        let w = 2.0 * std::f64::consts::PI * freq as f64 / FS as f64;
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (n, &x) in buf.iter().enumerate() {
            re += x as f64 * (w * n as f64).cos();
            im -= x as f64 * (w * n as f64).sin();
        }
        2.0 * (re * re + im * im).sqrt() / buf.len() as f64
    }

    fn thd(buf: &[f32], f0: f32) -> f64 {
        let fund = tone_amp(buf, f0);
        let harm: f64 = (2..=15).map(|h| tone_amp(buf, f0 * h as f32).powi(2)).sum();
        harm.sqrt() / fund
    }

    /// Everything off except what the test turns on (the limiter is always in the chain).
    fn bare() -> VoiceDspParams {
        VoiceDspParams {
            enabled: 1,
            hpf_enabled: 0,
            nr_enabled: 0,
            gate_enabled: 0,
            veq_enabled: 0,
            deesser_enabled: 0,
            comp_enabled: 0,
            limiter_boost_db: 0.0,
            ..Default::default()
        }
    }

    fn noise(len: usize, amp: f32, mut seed: u32) -> Vec<f32> {
        (0..len)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (((seed >> 8) as f32 / (1u32 << 24) as f32) * 2.0 - 1.0) * amp
            })
            .collect()
    }

    /// Vowel-like harmonic signal with a gliding pitch (aperiodic over the test window, so a
    /// cross-correlation has a single peak).
    fn voice_like(len: usize) -> Vec<f32> {
        (0..len)
            .map(|i| {
                let t = i as f32 / FS;
                let lfo = 2.0 * PI * 0.7;
                let ph = 2.0 * PI * (120.0 * t - 60.0 / lfo * (lfo * t).cos());
                (1..30)
                    .map(|h| (ph * h as f32).sin() / h as f32)
                    .sum::<f32>()
                    * 0.08
            })
            .collect()
    }

    fn best_lag(input: &[f32], output: &[f32], from: usize, max_lag: usize) -> usize {
        (0..max_lag)
            .max_by(|&a, &b| {
                let c = |lag: usize| -> f64 {
                    (from..input.len() - lag)
                        .map(|i| input[i] as f64 * output[i + lag] as f64)
                        .sum()
                };
                c(a).total_cmp(&c(b))
            })
            .unwrap()
    }

    #[test]
    fn latency_is_two_rnnoise_frames_at_48k_and_zero_elsewhere() {
        let chain = VoiceDspChain::new(FS, 1);
        assert_eq!(chain.latency_frames(), 960);
        assert_eq!(chain.latency_hns(), 200_000); // 20 ms in 100-ns units
        assert_eq!(VoiceDspChain::new(FS, 2).latency_frames(), 960);
        assert_eq!(VoiceDspChain::new(44_100.0, 1).latency_hns(), 0);
        assert_eq!(VoiceDspChain::new(FS, 6).latency_hns(), 0); // RNNoise takes ≤ 2 ch
    }

    #[test]
    fn bypass_is_exactly_the_declared_delay() {
        let mut chain = VoiceDspChain::new(FS, 1);
        let input = sine(440.0, 0.5, 4800);
        let mut buf = input.clone();
        for block in buf.chunks_mut(441) {
            chain.process(block);
        }
        assert!(buf[..960].iter().all(|&s| s == 0.0));
        assert_eq!(&buf[960..], &input[..4800 - 960]);
    }

    #[test]
    fn non_48k_bypass_is_untouched() {
        let mut chain = VoiceDspChain::new(44_100.0, 1);
        let input = sine(440.0, 0.5, 4410);
        let mut buf = input.clone();
        chain.process(&mut buf);
        assert_eq!(buf, input);
    }

    #[test]
    fn every_path_has_the_same_delay() {
        // Processing on, all stages off, no RNNoise: identical to the bypass delay.
        let mut chain = VoiceDspChain::new(FS, 1);
        chain.update_params(bare());
        let input = sine(440.0, 0.5, 4800);
        let mut buf = input.clone();
        chain.process(&mut buf);
        for (o, i) in buf[960..].iter().zip(&input) {
            assert!((o - i).abs() < 1e-6);
        }

        // RNNoise path: output aligned on the same 960-frame delay.
        let mut chain = VoiceDspChain::new(FS, 1);
        chain.update_params(VoiceDspParams {
            nr_enabled: 1,
            nr_strength_db: 4.0,
            ..bare()
        });
        let input = voice_like(48_000);
        let mut buf = input.clone();
        for block in buf.chunks_mut(480) {
            chain.process(block);
        }
        assert!(
            rms(&buf[24_000..]) > rms(&input[24_000..]) * 0.1,
            "voice removed"
        );
        let lag = best_lag(&input, &buf, 9_600, 1_500);
        assert!((959..=961).contains(&lag), "RNNoise path lag {lag} != 960");
    }

    #[test]
    fn reenable_never_replays_audio_from_before_the_disable() {
        for toggle_nr_only in [false, true] {
            let on = VoiceDspParams {
                nr_enabled: 1,
                nr_strength_db: 12.0,
                gate_enabled: 1,
                veq_enabled: 1,
                veq_high_db: 6.0,
                deesser_enabled: 1,
                comp_enabled: 1,
                ..bare()
            };
            let off = if toggle_nr_only {
                VoiceDspParams {
                    nr_enabled: 0,
                    ..on
                }
            } else {
                VoiceDspParams { enabled: 0, ..on }
            };
            let mut chain = VoiceDspChain::new(FS, 1);
            chain.update_params(on);
            let mut speech = voice_like(24_000);
            for block in speech.chunks_mut(480) {
                chain.process(block);
            }
            assert!(
                rms(&speech[19_200..]) > 1e-3,
                "signal must reach the output"
            );

            chain.update_params(off);
            let mut silence = vec![0.0f32; 4_800];
            for block in silence.chunks_mut(480) {
                chain.process(block);
            }
            // Signal went quiet within the declared delay + crossfade.
            assert!(silence[1_920..].iter().all(|s| s.abs() < 1e-6));

            chain.update_params(on);
            let mut after = vec![0.0f32; 4_800];
            for block in after.chunks_mut(480) {
                chain.process(block);
            }
            // Replayed audio would sit near -20 dBFS. The only residue allowed is RNNoise's private
            // DC blocker finishing its decay (measured ~-122 dBFS); assert below -100 dBFS.
            let peak = after.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            assert!(
                peak < 1e-5,
                "stale audio replayed (nr_only={toggle_nr_only}): {peak}"
            );
        }
    }

    #[test]
    fn envelopes_never_go_subnormal_on_digital_silence() {
        let mut chain = VoiceDspChain::new(44_100.0, 1); // fallback NR path, no RNNoise
        chain.update_params(VoiceDspParams {
            hpf_enabled: 1,
            nr_enabled: 1,
            gate_enabled: 1,
            veq_enabled: 1,
            veq_low_db: 3.0,
            veq_mid_db: 3.0,
            veq_high_db: 3.0,
            deesser_enabled: 1,
            comp_enabled: 1,
            ..bare()
        });
        let mut buf = sine(1_000.0, 0.5, 4_410);
        chain.process(&mut buf);
        let mut zeros = vec![0.0f32; 441];
        for _ in 0..2_000 {
            // 20 s of exact zeros
            zeros.fill(0.0);
            chain.process(&mut zeros);
            assert!(!chain.has_subnormal_state());
        }
    }

    #[test]
    fn limiter_passes_a_sine_below_the_ceiling_unchanged() {
        let mut chain = VoiceDspChain::new(FS, 1);
        chain.update_params(bare());
        let input = sine(1_000.0, 0.8, 9_600);
        let mut buf = input.clone();
        chain.process(&mut buf);
        let ratio_db = 20.0 * (rms(&buf[4_800..]) / rms(&input[3_840..8_640])).log10();
        assert!(ratio_db.abs() < 0.1, "level changed by {ratio_db} dB");
    }

    #[test]
    fn limiter_holds_the_ceiling_with_far_less_distortion_than_tanh() {
        let mut chain = VoiceDspChain::new(FS, 1);
        chain.update_params(VoiceDspParams {
            gain_db: 12.0, // 0.5 → 2.0: 7 dB over the ceiling
            ..bare()
        });
        let mut buf = sine(1_000.0, 0.5, 19_200);
        for block in buf.chunks_mut(480) {
            chain.process(block);
        }
        let steady = &buf[9_600..];
        let peak = steady.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak <= LIMITER_CEILING + 1e-6, "ceiling overshoot: {peak}");
        assert!(peak > LIMITER_CEILING * 0.98, "over-limited: {peak}");

        let tanh_only: Vec<f32> = sine(1_000.0, 2.0, 9_600)
            .into_iter()
            .map(soft_clip)
            .collect();
        let (thd_lim, thd_tanh) = (thd(steady, 1_000.0), thd(&tanh_only, 1_000.0));
        assert!(
            thd_lim < 0.001 && thd_lim < thd_tanh / 100.0,
            "limiter THD {thd_lim} vs tanh {thd_tanh}"
        );
    }

    #[test]
    fn limiter_prevents_clipping_under_heavy_boost() {
        let mut chain = VoiceDspChain::new(FS, 1);
        chain.update_params(VoiceDspParams {
            gain_db: 18.0,
            limiter_boost_db: 12.0,
            ..bare()
        });
        let mut buf = sine(440.0, 0.8, 4_800);
        chain.process(&mut buf);
        let peak = buf.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak <= LIMITER_CEILING + 1e-6, "peak {peak}");
    }

    #[test]
    fn deesser_cuts_sibilance_without_touching_low_frequencies() {
        let mut chain = VoiceDspChain::new(FS, 1);
        chain.update_params(VoiceDspParams {
            deesser_enabled: 1,
            deesser_thresh_db: -30.0,
            ..bare()
        });
        let low = sine(200.0, 0.3, 19_200);
        let ess = sine(8_000.0, 0.3, 19_200);
        // Sibilant burst from 100 ms to 400 ms.
        let input: Vec<f32> = (0..19_200)
            .map(|i| {
                low[i]
                    + if (4_800..19_200).contains(&i) {
                        ess[i]
                    } else {
                        0.0
                    }
            })
            .collect();
        let mut buf = input.clone();
        for block in buf.chunks_mut(480) {
            chain.process(block);
        }
        // Steady part of the burst, output shifted by the 960-frame delay.
        let out = &buf[12_000..16_800];
        let inp = &input[11_040..15_840];
        let low_change_db = 20.0 * (tone_amp(out, 200.0) / tone_amp(inp, 200.0)).log10();
        let ess_change_db = 20.0 * (tone_amp(out, 8_000.0) / tone_amp(inp, 8_000.0)).log10();
        assert!(
            low_change_db.abs() < 0.2,
            "200 Hz moved by {low_change_db} dB"
        );
        assert!(
            ess_change_db < -3.0,
            "sibilance only cut {ess_change_db} dB"
        );
    }

    #[test]
    fn highpass_attenuates_rumble_and_preserves_voice() {
        let mut chain = VoiceDspChain::new(FS, 1);
        chain.update_params(VoiceDspParams {
            hpf_enabled: 1,
            hpf_freq_hz: 150.0,
            ..bare()
        });
        let mut low = sine(30.0, 0.5, 9_600);
        let low_in = rms(&low[4_800..]);
        chain.process(&mut low);
        assert!(rms(&low[4_800..]) < low_in * 0.15);

        chain.reset();
        let mut mid = sine(1_000.0, 0.5, 9_600);
        let mid_in = rms(&mid[4_800..]);
        chain.process(&mut mid);
        assert!(rms(&mid[4_800..]) > mid_in * 0.90);
    }

    #[test]
    fn noise_gate_attenuates_quiet_floor_and_passes_voice() {
        let mut chain = VoiceDspChain::new(FS, 1);
        chain.update_params(VoiceDspParams {
            gate_enabled: 1,
            gate_thresh_db: -30.0,
            gate_ratio: 6.0,
            ..bare()
        });
        let mut quiet = sine(500.0, 0.003, 24_000);
        chain.process(&mut quiet);
        assert!(rms(&quiet[18_000..]) < 0.0008);

        let mut loud = sine(500.0, 0.3, 9_600);
        let loud_in = rms(&loud[4_800..]);
        chain.process(&mut loud);
        assert!(rms(&loud[4_800..]) > loud_in * 0.85);
    }

    #[test]
    fn rnnoise_suppresses_broadband_static_noise_at_48khz() {
        let mut chain = VoiceDspChain::new(FS, 1);
        chain.update_params(VoiceDspParams {
            nr_enabled: 1,
            nr_strength_db: 24.0,
            ..bare()
        });
        let mut buf = noise(14_400, 0.04, 0x1234_5678);
        let in_rms = rms(&buf[9_600..]);
        chain.process(&mut buf);
        let out_rms = rms(&buf[9_600..]);
        assert!(out_rms < in_rms * 0.5, "in={in_rms} out={out_rms}");
    }

    /// Steady-state gain (dB) of `low + g·high` for a sine at `freq` (1 s, last 0.5 s measured:
    /// an even `freq` in Hz gives an integer number of periods).
    fn split_gain_db(freq: f32, g: f32) -> f64 {
        let mut split = Lr4Split::default();
        split.set(FS, DEESS_SPLIT_HZ);
        let out: Vec<f32> = sine(freq, 0.5, 48_000)
            .into_iter()
            .map(|x| {
                let (low, high) = split.split(0, x);
                low + g * high
            })
            .collect();
        20.0 * (tone_amp(&out[24_000..], freq) / 0.5).log10()
    }

    #[test]
    fn deesser_split_cut_is_bounded_by_g_and_flat_when_idle() {
        let full_cut = db_to_lin(-12.0); // the de-esser's maximum reduction
        let floor_db = 20.0 * f64::from(full_cut).log10();
        for freq in (1_000..=10_000).step_by(250) {
            let freq = freq as f32;
            let idle = split_gain_db(freq, 1.0);
            assert!(idle.abs() < 0.5, "{freq} Hz at g=1: {idle} dB");
            let engaged = split_gain_db(freq, full_cut);
            assert!(
                engaged >= floor_db - 0.5 && engaged <= 0.5,
                "{freq} Hz at g={full_cut}: {engaged} dB (floor {floor_db} dB)"
            );
        }
        let low = split_gain_db(200.0, full_cut);
        assert!(low.abs() < 0.1, "200 Hz moved by {low} dB at full cut");
    }

    #[test]
    fn non_finite_input_is_silenced_and_never_poisons_state() {
        for (fs, nr) in [(FS, 12.0), (44_100.0, 12.0)] {
            let mut chain = VoiceDspChain::new(fs, 1);
            chain.update_params(VoiceDspParams {
                hpf_enabled: 1,
                nr_enabled: 1,
                nr_strength_db: nr,
                gate_enabled: 1,
                veq_enabled: 1,
                veq_mid_db: 3.0,
                deesser_enabled: 1,
                comp_enabled: 1,
                ..bare()
            });
            let mut speech = voice_like(24_000);
            for block in speech.chunks_mut(480) {
                chain.process(block);
            }
            let mut bad = voice_like(480);
            bad[10] = f32::NAN;
            bad[200] = f32::INFINITY;
            bad[479] = f32::NEG_INFINITY;
            chain.process(&mut bad);
            assert!(bad.iter().all(|s| s.is_finite()));

            let mut after = voice_like(24_000);
            for block in after.chunks_mut(480) {
                chain.process(block);
            }
            assert!(
                after.iter().all(|s| s.is_finite()),
                "state poisoned at {fs} Hz"
            );
            assert!(rms(&after[12_000..]) > 1e-3, "chain went silent at {fs} Hz");
        }
    }
}
