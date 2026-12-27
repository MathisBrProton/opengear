//! Real-time voice DSP chain run by `opengear_audio_apo.dll` inside `audiodg.exe`.
//!
//! Processing order:
//! 1. Input gain, then the neural denoiser ([`Denoiser`], 1–2 channels, 16 to 192 kHz) and its
//!    voice-activity gate, mixed with the raw signal so that the noise never drops by more than
//!    the attenuation limit; RNNoise stands in for a DeepFilterNet3 that cannot keep up, and an
//!    adaptive noise-floor suppressor for RNNoise and on other formats
//! 2. High-pass filter (de-popper, 50–250 Hz)
//! 3. Noise gate / expander
//! 4. 3-band voice EQ (low shelf 180 Hz, mid peak 1.2 kHz, high shelf 5.5 kHz)
//! 5. Split-band de-esser: 6.5 kHz sidechain, gain reduction applied to the band above 5 kHz only
//! 6. Soft-knee compressor
//! 7. Boost + look-ahead peak limiter ([`Limiter`]) with a -1 dBFS ceiling
//! 8. Soft clipper, as a safety stage only (it starts above the limiter ceiling)
//!
//! Latency is constant for a given stream format and denoiser ([`VoiceDspChain::latency_frames`]):
//! every path, bypass included, goes through the same delay, so toggling a stage never shifts the
//! timeline and `GetLatency` stays true. Changing the denoiser fades to silence, then in again with
//! the new delay (Windows only asks for it when a stream starts). Enable/disable transitions crossfade over 10 ms and restart the
//! affected state from silence: nothing buffered before a disable can come back. Buffers are
//! allocated by [`VoiceDspChain::set_format`] (`LockForProcess`), never on the audio thread.
//!
//! The parameter block layout is shared with `opengear-platform` (`voice_dsp.rs`); this chain only
//! reads it.

use crate::denoise::{Denoiser, MAX_CH as DENOISER_MAX_CH};
use crate::limiter::Limiter;
use crate::voice_dsp::{
    MAX_CHANNELS, NR_DEEP_FILTER, NR_RNNOISE, VEQ_HIGH_HZ, VEQ_LOW_HZ, VEQ_MID_HZ, VEQ_MID_Q,
    VEQ_SHELF_Q, VoiceDspParams,
};
use std::f32::consts::{FRAC_1_SQRT_2, PI};

/// Limiter ceiling: -1 dBFS.
pub const LIMITER_CEILING: f32 = 0.891_250_9;
/// Safety soft clipper: identity up to the knee (above the limiter ceiling), then tanh up to max.
const CLIP_KNEE: f32 = 0.9;
const CLIP_MAX: f32 = 0.95;
const DEESS_SPLIT_HZ: f32 = 5_000.0;
/// Width of the compressor knee: the ratio sets in over ±5 dB around the threshold.
const COMP_KNEE_DB: f32 = 10.0;
/// Voice probability above which the voice-activity gate is open.
const VAD_THRESHOLD: f32 = 0.5;
/// Most the adaptive suppressor cuts: it works on the whole band, deeper it would pump.
const FALLBACK_NR_MAX_DB: f32 = 24.0;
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
        let alpha = w0.sin() / (2.0 * VEQ_SHELF_Q);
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
        let alpha = w0.sin() / (2.0 * VEQ_SHELF_Q);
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

/// One-pole follower (envelope or gain) with separate rise/fall coefficients.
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

/// Gain in dB of a soft-knee compressor for a level `over` dB above its threshold: the slope goes
/// from 1:1 to `ratio`:1 progressively over `knee` dB centred on the threshold.
#[inline]
fn soft_knee_db(over: f32, ratio: f32, knee: f32) -> f32 {
    let slope = 1.0 / ratio - 1.0;
    let into = over + knee * 0.5;
    if into <= 0.0 {
        0.0
    } else if into < knee {
        slope * into * into / (2.0 * knee)
    } else {
        slope * over
    }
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

/// Real-time vocal DSP processor (no heap allocation outside [`Self::set_format`]).
pub struct VoiceDspChain {
    sample_rate: f32,
    channels: usize,
    /// Frames of delay added on every path for this format and [`Self::model`].
    latency: usize,
    params: VoiceDspParams,
    hpf: Biquad,
    eq_low: Biquad,
    eq_mid: Biquad,
    eq_high: Biquad,
    deess_sc: Biquad,
    /// De-esser band split (matched Linkwitz-Riley pair at [`DEESS_SPLIT_HZ`]).
    deess_split: Lr4Split,
    /// Raw input of the last [`Self::latency`] frames, interleaved: the denoiser's delay for the
    /// processing, the whole latency for the bypass.
    dry: Vec<f32>,
    dry_pos: usize,
    /// Chosen denoiser, applied: the delay follows it.
    model: u32,
    /// Fade around a change of [`Self::model`]: 1 in normal use, silence at 0 and below.
    fade: f32,
    /// By `nr_model` value. `None` for formats they cannot serve.
    denoisers: Option<[Denoiser; 2]>,
    /// Index of the denoiser being run.
    rn_running: Option<usize>,
    /// Samples since the last denoiser start, saturating at its latency (output valid).
    rn_warm: usize,
    /// Crossfade 0 (raw input) → 1 (denoised).
    rn_mix: f32,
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
    limiter: Limiter,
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
            dry: Vec::new(),
            dry_pos: 0,
            model: NR_DEEP_FILTER,
            fade: 1.0,
            denoisers: None,
            rn_running: None,
            rn_warm: 0,
            rn_mix: 0.0,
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
            limiter: Limiter::new(48_000.0, 1, LIMITER_CEILING),
        };
        chain.set_format(sample_rate, channels);
        chain
    }

    /// New stream format (`LockForProcess`): recomputes latency and filters, resets all state.
    pub fn set_format(&mut self, sample_rate: f32, channels: usize) {
        self.sample_rate = sample_rate.clamp(8_000.0, 192_000.0);
        self.channels = channels.clamp(1, MAX_CHANNELS);
        let denoiser = |model| Denoiser::new(model, self.sample_rate, self.channels);
        self.denoisers = denoiser(NR_RNNOISE)
            .zip(denoiser(NR_DEEP_FILTER))
            .map(Into::into);
        self.limiter = Limiter::new(self.sample_rate, self.channels, LIMITER_CEILING);
        let slowest = (self.denoisers.iter().flatten())
            .map(Denoiser::latency)
            .max()
            .unwrap_or(0);
        self.dry = vec![0.0; (slowest + Limiter::latency(self.sample_rate)) * self.channels];
        self.set_model(self.params.nr_model);
        self.recompute_filters();
    }

    /// Switch to a denoiser and to its delay, from silence.
    fn set_model(&mut self, model: u32) {
        self.model = model;
        self.latency = self.denoiser_delay() + Limiter::latency(self.sample_rate);
        self.reset();
    }

    fn denoiser_delay(&self) -> usize {
        self.denoisers
            .as_ref()
            .map_or(0, |d| d[self.model as usize].latency())
    }

    /// The chosen denoiser, or RNNoise while it cannot keep up.
    fn usable_denoiser(&self) -> Option<usize> {
        let denoisers = self.denoisers.as_ref()?;
        [self.model, NR_RNNOISE]
            .map(|m| m as usize)
            .into_iter()
            .find(|&m| denoisers[m].ready())
    }

    /// Delay in frames added by the chain for the current format, on every path (bypass too).
    pub fn latency_frames(&self) -> usize {
        self.latency
    }

    /// [`Self::latency_frames`] in the 100-ns units `IAudioProcessingObject::GetLatency` expects.
    pub fn latency_hns(&self) -> i64 {
        (self.latency_frames() as f64 * 10_000_000.0 / self.sample_rate as f64).round() as i64
    }

    /// Back to silence: delay line, denoiser and every stage (cheap: the model is flushed lazily on
    /// its next start).
    pub fn reset(&mut self) {
        self.dry.fill(0.0);
        self.dry_pos = 0;
        self.chain_live = false;
        self.wet = 0.0;
        self.rn_running = None;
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
        self.limiter.reset();
    }

    fn reset_nr_fallback(&mut self) {
        self.nr_env = 0.0;
        self.nr_floor = 0.002;
        self.nr_gain = 1.0;
    }

    /// Starts a denoiser from silence, so no audio from before the last stop can be replayed.
    fn restart_denoiser(&mut self, index: usize) {
        let delay = self.denoiser_delay();
        let Some(denoisers) = &mut self.denoisers else {
            return;
        };
        denoisers[index].restart(delay);
        self.rn_warm = 0;
        self.rn_mix = 0.0;
        // Start with the VAD gate open so the first syllable is never chopped.
        self.vad_gain = 1.0;
        self.vad_hold = (0.180 * self.sample_rate) as u32;
        self.rn_running = Some(index);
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
        // (the master switch and the denoiser are handled in `process` with a crossfade).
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
        self.eq_low
            .set_low_shelf(fs, VEQ_LOW_HZ, self.params.veq_low_db);
        self.eq_mid
            .set_peaking(fs, VEQ_MID_HZ, VEQ_MID_Q, self.params.veq_mid_db);
        self.eq_high
            .set_high_shelf(fs, VEQ_HIGH_HZ, self.params.veq_high_db);
        self.deess_sc.set_bandpass(fs, 6500.0, 2.0);
        self.deess_split.set(fs, DEESS_SPLIT_HZ);
    }

    /// Bypass: only the constant delay, so the timeline matches the processed path.
    fn delay_only(&mut self, samples: &mut [f32]) {
        for frame in samples.chunks_exact_mut(self.channels) {
            let at = self.dry_pos * self.channels;
            for (s, d) in frame.iter_mut().zip(&mut self.dry[at..]) {
                std::mem::swap(s, d);
            }
            self.dry_pos = (self.dry_pos + 1) % self.latency;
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
        let switching = self.denoisers.is_some() && self.model != self.params.nr_model;
        if switching && self.fade <= 0.0 {
            self.set_model(self.params.nr_model);
            // Stay silent until the emptied delay line gives sound again.
            self.fade = -(self.latency as f32) * self.fade_step();
            return self.process_faded(samples, false);
        }
        self.process_faded(samples, switching);
    }

    /// Per-frame step of the 10 ms crossfades.
    fn fade_step(&self) -> f32 {
        1.0 / (0.010 * self.sample_rate)
    }

    fn process_faded(&mut self, samples: &mut [f32], fade_out: bool) {
        self.process_chain(samples);
        if self.fade >= 1.0 && !fade_out {
            return;
        }
        let step = self.fade_step();
        for frame in samples.chunks_exact_mut(self.channels) {
            self.fade = ramp(self.fade, if fade_out { 0.0 } else { 1.0 }, step);
            for s in frame {
                *s *= self.fade.max(0.0);
            }
        }
    }

    fn process_chain(&mut self, samples: &mut [f32]) {
        let channels = self.channels;
        let frames = samples.len() / channels;
        // A NaN/inf from the driver would poison every filter, envelope and denoiser state until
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
        let nr = nr_on(&self.params);
        let rn_choice = self.usable_denoiser().filter(|_| enabled && nr);
        if let Some(index) = rn_choice
            && self.rn_running.is_none()
        {
            self.restart_denoiser(index);
        }
        let rn_run = self.rn_running.is_some();
        // Otherwise the one running fades out first.
        let rn_want = rn_run && self.rn_running == rn_choice;
        for (index, denoiser) in self.denoisers.iter_mut().flatten().enumerate() {
            if self.rn_running != Some(index) {
                denoiser.idle(frames);
            }
        }

        let fs = self.sample_rate;
        let in_gain = db_to_lin(self.params.gain_db);
        let lim_boost = db_to_lin(self.params.limiter_boost_db);
        let comp_makeup = db_to_lin(self.params.comp_makeup_db);
        let hpf_on = self.params.hpf_enabled != 0;
        let veq_on = self.params.veq_enabled != 0;
        let deess_on = self.params.deesser_enabled != 0;
        let comp_on = self.params.comp_enabled != 0 && self.params.comp_ratio > 1.01;
        let fallback_nr = nr && !rn_run;
        // Share of the raw signal kept: the noise cannot drop below it.
        let nr_floor_gain = db_to_lin(-self.params.nr_strength_db);
        let fallback_nr_db = self.params.nr_strength_db.min(FALLBACK_NR_MAX_DB);
        let rn_delay = self.denoiser_delay();
        // From the oldest frame of the delay line (just replaced) to the denoiser's delay.
        let rn_tap = self.latency - rn_delay;

        // Time constants, once per buffer.
        let a_fast = (-1.0 / (0.005 * fs)).exp();
        let a_med_rel = (-1.0 / (0.080 * fs)).exp();
        let a_gate_rel = (-1.0 / (0.120 * fs)).exp();
        let a_nr_floor_up = (-1.0 / (2.500 * fs)).exp();
        let a_nr_floor_dn = (-1.0 / (0.050 * fs)).exp();
        let hold_len = (0.040 * fs) as u32;
        let xfade_step = self.fade_step();
        let vad_hold_len = (0.180 * fs) as u32; // speech hold so words never clip
        let a_vad_atk = (-1.0 / (0.003 * fs)).exp();
        let a_vad_rel = (-1.0 / (0.090 * fs)).exp();
        let wet_target = if enabled { 1.0 } else { 0.0 };

        let mut dry = [0.0f32; MAX_CHANNELS];
        let mut denoised = [0.0f32; DENOISER_MAX_CH];
        let mut low = [0.0f32; MAX_CHANNELS];
        let mut high = [0.0f32; MAX_CHANNELS];
        for frame in samples.chunks_exact_mut(channels) {
            self.wet = ramp(self.wet, wet_target, xfade_step);
            if rn_run {
                let warm = rn_want && self.rn_warm >= rn_delay;
                self.rn_mix = ramp(self.rn_mix, if warm { 1.0 } else { 0.0 }, xfade_step);
            }

            // 1: gain, then denoiser and voice-activity gate, or an equal delay.
            let oldest = self.dry_pos * channels;
            let current = (self.dry_pos + rn_tap) % self.latency * channels;
            dry[..channels].copy_from_slice(&self.dry[oldest..oldest + channels]);
            self.dry[oldest..oldest + channels].copy_from_slice(frame);
            self.dry_pos = (self.dry_pos + 1) % self.latency;
            if let Some(index) = self.rn_running
                && let Some(denoisers) = &mut self.denoisers
            {
                let denoiser = &mut denoisers[index];
                for (d, s) in denoised.iter_mut().zip(frame.iter()) {
                    *d = s * in_gain;
                }
                denoiser.process(&mut denoised[..channels]);
                self.rn_warm = (self.rn_warm + 1).min(rn_delay);
                let target = if denoiser.vad >= VAD_THRESHOLD {
                    self.vad_hold = vad_hold_len;
                    1.0
                } else if self.vad_hold > 0 {
                    self.vad_hold -= 1;
                    1.0
                } else {
                    0.0 // transients and clicks the model lets through
                };
                self.vad_gain = follow(self.vad_gain, target, a_vad_atk, a_vad_rel);
            }
            let mut frame_peak = 0.0f32;
            for ch in 0..channels {
                let raw = self.dry[current + ch] * in_gain;
                let mut s = raw;
                if rn_run {
                    let clean = denoised[ch] * self.vad_gain;
                    let limited = clean + nr_floor_gain * (raw - clean);
                    s += self.rn_mix * (limited - s);
                }
                // 2: high-pass.
                if hpf_on {
                    s = self.hpf.process(ch, s);
                }
                frame[ch] = s;
                frame_peak = frame_peak.max(s.abs());
            }

            let mut dyn_gain = 1.0f32;
            if fallback_nr {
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
                let frac = ((10.0 - snr_db) / 10.0).clamp(0.0, 1.0);
                let target = db_to_lin(-fallback_nr_db * frac * frac);
                self.nr_gain = a_fast * self.nr_gain + (1.0 - a_fast) * target;
                dyn_gain *= self.nr_gain;
            }

            // 3: noise gate / expander.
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
                self.gate_gain = follow(self.gate_gain, target, a_fast, a_gate_rel);
                dyn_gain *= self.gate_gain;
            }

            // 4: voice EQ, then de-esser sidechain and high band split.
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

            // 5: split-band de-esser: out = low + g·high on a matched Linkwitz-Riley pair.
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

            // 6: compressor.
            let mut post_gain = 1.0f32;
            if comp_on {
                self.comp_env = follow(self.comp_env, level, a_fast, a_med_rel);
                let env_db = lin_to_db(self.comp_env);
                let over = env_db - self.params.comp_thresh_db;
                let target = db_to_lin(soft_knee_db(over, self.params.comp_ratio, COMP_KNEE_DB));
                self.comp_gain = a_fast * self.comp_gain + (1.0 - a_fast) * target;
                post_gain = self.comp_gain * comp_makeup;
            }

            // 7: boost + limiter, which delays the audio by its look-ahead.
            let drive = post_gain * lim_boost;
            for s in frame.iter_mut() {
                *s *= drive;
            }
            self.limiter.process(frame);

            // 8: safety soft clipper, then enable/disable crossfade with the delayed input.
            for ch in 0..channels {
                let s = soft_clip(frame[ch]);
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
            self.rn_running = None;
            self.rn_mix = 0.0;
        } else if rn_run && !rn_want && self.rn_mix <= 0.0 {
            self.rn_running = None;
        }
    }

    /// `nr_model` value of the denoiser being run (tests: proves its path was exercised).
    #[cfg(test)]
    pub(crate) fn denoiser_running(&self) -> Option<u32> {
        self.rn_running.map(|m| m as u32)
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
            self.limiter.gain(),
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
            nr_model: NR_RNNOISE,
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

    /// Vowel-like harmonic signal in four syllables a second (DeepFilterNet3 takes a steady one
    /// for noise), with a gliding pitch (aperiodic over the test window, so a
    /// cross-correlation has a single peak).
    fn voice_like(len: usize) -> Vec<f32> {
        voice_like_at(FS, len)
    }

    fn voice_like_at(rate: f32, len: usize) -> Vec<f32> {
        (0..len)
            .map(|i| {
                let t = i as f32 / rate;
                let lfo = 2.0 * PI * 0.7;
                let ph = 2.0 * PI * (120.0 * t - 60.0 / lfo * (lfo * t).cos());
                (1..30)
                    .map(|h| (ph * h as f32).sin() / h as f32)
                    .sum::<f32>()
                    * 0.08
                    * (0.5 - 0.5 * (2.0 * PI * 4.0 * t).cos())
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

    /// Denoiser (two model frames, four for DeepFilterNet3) + limiter look-ahead (1.5 ms).
    const LATENCY: usize = 960 + 72;
    const DEEP_LATENCY: usize = 1_920 + 72;
    const MODELS: [u32; 2] = [NR_RNNOISE, NR_DEEP_FILTER];

    fn chain_with(rate: f32, channels: usize, params: VoiceDspParams) -> VoiceDspChain {
        let mut chain = VoiceDspChain::new(rate, channels);
        // As in the APO: settings first, then the format.
        chain.update_params(params);
        chain.set_format(rate, channels);
        chain
    }

    #[test]
    fn latency_is_constant_and_declared_for_every_format() {
        let chain = chain_with(FS, 1, bare());
        assert_eq!(chain.latency_frames(), LATENCY);
        assert_eq!(chain.latency_hns(), 215_000); // 21.5 ms in 100-ns units
        assert_eq!(chain_with(FS, 2, bare()).latency_frames(), LATENCY);
        let deep = VoiceDspParams {
            nr_model: NR_DEEP_FILTER,
            ..bare()
        };
        assert_eq!(chain_with(FS, 2, deep).latency_frames(), DEEP_LATENCY);
        // No denoiser for more than two channels: only the limiter.
        assert_eq!(chain_with(FS, 6, deep).latency_frames(), 72);
        for rate in [44_100.0, 96_000.0] {
            let hns = chain_with(rate, 1, bare()).latency_hns();
            assert!((215_000..250_000).contains(&hns), "{rate} Hz: {hns}");
            let hns = chain_with(rate, 1, deep).latency_hns();
            assert!((415_000..450_000).contains(&hns), "{rate} Hz: {hns}");
        }
    }

    #[test]
    fn bypass_is_exactly_the_declared_delay() {
        for (rate, channels) in [(FS, 1), (44_100.0, 1), (96_000.0, 2), (FS, 6)] {
            let mut chain = VoiceDspChain::new(rate, channels);
            let delay = chain.latency_frames() * channels;
            let input = sine(440.0, 0.5, 9_600 * channels);
            let mut buf = input.clone();
            for block in buf.chunks_mut(441 * channels) {
                chain.process(block);
            }
            assert!(buf[..delay].iter().all(|&s| s == 0.0));
            assert_eq!(&buf[delay..], &input[..input.len() - delay], "{rate} Hz");
        }
    }

    #[test]
    fn every_path_has_the_same_delay() {
        for (rate, nr_model) in [FS, 44_100.0, 96_000.0]
            .into_iter()
            .flat_map(|r| MODELS.map(|m| (r, m)))
        {
            let bare = || VoiceDspParams { nr_model, ..bare() };
            // Processing on, all stages off, no denoiser: identical to the bypass delay.
            let mut chain = chain_with(rate, 1, bare());
            let delay = chain.latency_frames();
            let input = sine(440.0, 0.5, 9_600);
            let mut buf = input.clone();
            chain.process(&mut buf);
            for (o, i) in buf[delay..].iter().zip(&input) {
                assert!((o - i).abs() < 1e-6);
            }

            // Denoised path (almost no raw signal mixed in): output aligned on the same delay.
            let nr = VoiceDspParams {
                nr_enabled: 1,
                nr_strength_db: 40.0,
                ..bare()
            };
            let mut chain = chain_with(rate, 1, nr);
            let input = voice_like_at(rate, rate as usize);
            let mut buf = input.clone();
            for block in buf.chunks_mut(rate as usize / 100) {
                chain.process(block);
            }
            let half = rate as usize / 2;
            assert!(
                rms(&buf[half..]) > rms(&input[half..]) * 0.1,
                "voice removed at {rate} Hz"
            );
            let lag = best_lag(&input[half..], &buf[half..], 0, 2 * delay);
            assert!(lag.abs_diff(delay) <= 2, "{rate} Hz: lag {lag} != {delay}");
        }
    }

    #[test]
    fn noise_drops_by_the_attenuation_limit_and_no_more() {
        for (rate, nr_model) in [FS, 44_100.0, 96_000.0]
            .into_iter()
            .flat_map(|r| MODELS.map(|m| (r, m)))
        {
            for limit_db in [6.0f32, 12.0, 24.0] {
                let nr = VoiceDspParams {
                    nr_enabled: 1,
                    nr_strength_db: limit_db,
                    nr_model,
                    ..bare()
                };
                let mut chain = chain_with(rate, 1, nr);
                // RNNoise takes about a third of steady hisses for a voice, whatever the rate:
                // this seed is one it recognises as noise.
                let input = noise(3 * rate as usize, 0.02, 77);
                let mut buf = input.clone();
                for block in buf.chunks_mut(rate as usize / 100) {
                    chain.process(block);
                }
                let from = 2 * rate as usize;
                let cut_db = 20.0 * (rms(&input[from..]) / rms(&buf[from..])).log10();
                assert!(
                    (cut_db - limit_db).abs() < 1.0,
                    "{rate} Hz, limit {limit_db} dB: noise cut by {cut_db} dB"
                );
            }
        }
    }

    #[test]
    fn slow_model_is_replaced_without_a_click_then_tried_again() {
        let mut chain = chain_with(
            FS,
            1,
            VoiceDspParams {
                nr_enabled: 1,
                nr_strength_db: 24.0,
                ..bare()
            },
        );
        let input = sine(300.0, 0.3, 48_000);
        let mut out = Vec::new();
        for (i, block) in input.chunks(480).enumerate() {
            if i == 50 {
                for denoiser in chain.denoisers.as_mut().unwrap() {
                    denoiser.simulated_load = std::time::Duration::from_millis(8);
                }
            }
            let mut block = block.to_vec();
            chain.process(&mut block);
            out.extend(block);
        }
        assert_eq!(chain.denoiser_running(), None, "the model must be stopped");
        // A 300 Hz sine at 0.3 moves by at most 0.012 per sample.
        let step = largest_step(&out[LATENCY + 960..]);
        assert!(step < 0.025, "click of {step}");
        let end = &out[43_200..];
        assert!(rms(end) > 0.15, "voice kept by the raw path: {}", rms(end));

        for denoiser in chain.denoisers.as_mut().unwrap() {
            denoiser.simulated_load = std::time::Duration::ZERO;
        }
        let mut block = vec![0.0f32; 480];
        for _ in 0..1_001 {
            chain.process(&mut block);
        }
        assert!(
            chain.denoiser_running().is_some(),
            "tried again after the pause"
        );
    }

    /// Largest step between two samples.
    fn largest_step(buf: &[f32]) -> f32 {
        buf.windows(2).fold(0.0, |m, w| m.max((w[1] - w[0]).abs()))
    }

    #[test]
    fn rnnoise_stands_in_for_a_slow_deep_filter_with_the_same_delay() {
        let mut chain = chain_with(
            FS,
            1,
            VoiceDspParams {
                nr_enabled: 1,
                nr_strength_db: 40.0,
                nr_model: NR_DEEP_FILTER,
                ..bare()
            },
        );
        let input = voice_like(96_000);
        let mut out = input.clone();
        for (i, block) in out.chunks_mut(480).enumerate() {
            if i == 50 {
                chain.denoisers.as_mut().unwrap()[NR_DEEP_FILTER as usize].simulated_load =
                    std::time::Duration::from_millis(8);
            }
            chain.process(block);
            if i == 40 {
                assert_eq!(chain.denoiser_running(), Some(NR_DEEP_FILTER));
            }
        }
        assert_eq!(chain.denoiser_running(), Some(NR_RNNOISE));
        let lag = best_lag(&input[60_000..], &out[60_000..], 0, 2 * DEEP_LATENCY);
        assert!(lag.abs_diff(DEEP_LATENCY) <= 2, "lag {lag}");
    }

    #[test]
    fn changing_the_model_changes_the_delay_without_a_click() {
        // Stages off, then the whole chain off: the delay follows the choice either way.
        for enabled in [1, 0] {
            let with = |nr_model| VoiceDspParams {
                nr_model,
                enabled,
                ..bare()
            };
            let mut chain = chain_with(FS, 1, with(NR_RNNOISE));
            let input = sine(300.0, 0.3, 48_000);
            let mut out = input.clone();
            for (i, block) in out.chunks_mut(441).enumerate() {
                match i {
                    30 => chain.update_params(with(NR_DEEP_FILTER)),
                    70 => chain.update_params(with(NR_RNNOISE)),
                    _ => {}
                }
                chain.process(block);
                if i == 60 {
                    let at = 441 * i;
                    for (o, x) in block.iter().zip(&input[at - DEEP_LATENCY..]) {
                        assert!((o - x).abs() < 1e-5);
                    }
                }
            }
            assert_eq!(chain.latency_frames(), LATENCY);
            for (o, x) in out[44_100..].iter().zip(&input[44_100 - LATENCY..]) {
                assert!((o - x).abs() < 1e-5);
            }
            // The sine itself moves by at most 0.012 per sample.
            let step = largest_step(&out[LATENCY + 960..]);
            assert!(step < 0.014, "click of {step}");
        }
    }

    #[test]
    fn compressor_knee_is_continuous_and_reaches_the_ratio() {
        let gain = |over| soft_knee_db(over, 4.0, 10.0);
        assert_eq!(gain(-5.0), 0.0);
        assert!((gain(5.0) - 5.0 * (0.25 - 1.0)).abs() < 1e-6);
        assert!((gain(20.0) + 15.0).abs() < 1e-6);
        // Output level always rises with the input, by 1 dB per dB at most and 1/ratio at least.
        for i in -100..200 {
            let (a, b) = (i as f32 * 0.1, (i + 1) as f32 * 0.1);
            let slope = (b + gain(b) - a - gain(a)) / 0.1;
            assert!((0.249..=1.001).contains(&slope), "slope {slope} at {a} dB");
        }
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
            let mut chain = chain_with(FS, 1, on);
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
        let mut chain = chain_with(
            44_100.0,
            1,
            VoiceDspParams {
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
            },
        ); // fallback NR path, no RNNoise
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
        let mut chain = chain_with(FS, 1, bare());
        let input = sine(1_000.0, 0.8, 9_600);
        let mut buf = input.clone();
        chain.process(&mut buf);
        let ratio_db = 20.0 * (rms(&buf[4_800..]) / rms(&input[3_840..8_640])).log10();
        assert!(ratio_db.abs() < 0.1, "level changed by {ratio_db} dB");
    }

    #[test]
    fn limiter_holds_the_ceiling_with_far_less_distortion_than_tanh() {
        let mut chain = chain_with(
            FS,
            1,
            VoiceDspParams {
                gain_db: 12.0, // 0.5 → 2.0: 7 dB over the ceiling
                ..bare()
            },
        );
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
        let mut chain = chain_with(
            FS,
            1,
            VoiceDspParams {
                gain_db: 18.0,
                limiter_boost_db: 12.0,
                ..bare()
            },
        );
        let mut buf = sine(440.0, 0.8, 4_800);
        chain.process(&mut buf);
        let peak = buf.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak <= LIMITER_CEILING + 1e-6, "peak {peak}");
    }

    #[test]
    fn deesser_cuts_sibilance_without_touching_low_frequencies() {
        let mut chain = chain_with(
            FS,
            1,
            VoiceDspParams {
                deesser_enabled: 1,
                deesser_thresh_db: -30.0,
                ..bare()
            },
        );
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
        let mut chain = chain_with(
            FS,
            1,
            VoiceDspParams {
                hpf_enabled: 1,
                hpf_freq_hz: 150.0,
                ..bare()
            },
        );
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
        let mut chain = chain_with(
            FS,
            1,
            VoiceDspParams {
                gate_enabled: 1,
                gate_thresh_db: -30.0,
                gate_ratio: 6.0,
                ..bare()
            },
        );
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
        let mut chain = chain_with(
            FS,
            1,
            VoiceDspParams {
                nr_enabled: 1,
                nr_strength_db: 24.0,
                ..bare()
            },
        );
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
            let mut chain = chain_with(
                fs,
                1,
                VoiceDspParams {
                    hpf_enabled: 1,
                    nr_enabled: 1,
                    nr_strength_db: nr,
                    gate_enabled: 1,
                    veq_enabled: 1,
                    veq_mid_db: 3.0,
                    deesser_enabled: 1,
                    comp_enabled: 1,
                    ..bare()
                },
            );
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
