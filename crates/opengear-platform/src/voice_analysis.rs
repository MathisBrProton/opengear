//! What the guided microphone calibration computes from its recordings: pure signal analysis, no
//! audio device, unit-tested on synthetic signals. Capture lives in [`crate::mic_monitor`].
//!
//! - level: gated loudness (ITU-R BS.1770: K-weighting, 400 ms blocks, -70 LUFS and -10 LU gates);
//! - tone: third-octave spectrum of the speech frames, less the room noise, compared with the
//!   long-term average speech spectrum (LTASS) of Byrne et al. (1994);
//! - verdict: clipping, microphone too far, noisy room, input gain too low.

use crate::voice_dsp::{
    NR_MAX_DB, VEQ_HIGH_HZ, VEQ_LOW_HZ, VEQ_MID_HZ, VEQ_MID_Q, VEQ_SHELF_Q, VoiceDspParams,
};
use anyhow::{Result, bail};
use opengear_core::fft::fft_in_place;
use serde::{Deserialize, Serialize};

/// Third-octave bands the voice EQ is fitted on.
pub const BANDS: usize = 20;
const BAND_HZ: [f32; BANDS] = [
    125.0, 160.0, 200.0, 250.0, 315.0, 400.0, 500.0, 630.0, 800.0, 1000.0, 1250.0, 1600.0, 2000.0,
    2500.0, 3150.0, 4000.0, 5000.0, 6300.0, 8000.0, 10000.0,
];
/// LTASS band levels (dB, common offset irrelevant) of low-pitched and high-pitched voices: the
/// male and female averages of Byrne et al., "An international comparison of long-term average
/// speech spectra", JASA 96 (1994). They differ by 17 dB at 125 Hz, below a high voice's pitch:
/// one common curve would "restore" bass such a voice does not have.
/// The first band that says something about the microphone comes with each: below the pitch of a
/// high voice, what is measured is the spectral leakage of the next band.
const LTASS_DB: [(usize, [f32; BANDS]); 2] = [
    (
        0,
        [
            57.7, 56.8, 58.2, 59.7, 60.0, 62.4, 62.6, 60.6, 55.7, 53.1, 53.7, 52.3, 48.7, 48.9,
            47.0, 46.0, 44.4, 43.3, 42.4, 41.9,
        ],
    ),
    (
        1,
        [
            40.1, 53.4, 62.2, 60.9, 58.1, 61.7, 61.7, 60.4, 58.0, 54.3, 52.3, 51.7, 48.8, 47.3,
            46.7, 45.3, 44.6, 45.2, 44.9, 45.0,
        ],
    ),
];
/// Bands of the sibilants (5 to 8 kHz).
const SIBILANT_BANDS: std::ops::RangeInclusive<usize> = 16..=18;

/// Loudness the input gain brings the voice to.
pub const TARGET_LUFS: f32 = -18.0;
/// Bounds of the automatic tone correction: a few sentences do not justify more.
const EQ_MAX_DB: f32 = 6.0;
/// Pull of the fitted tone towards "no correction" (ridge regression): a band the voice barely
/// excites, or the wording of the sentence, must not turn into a large boost.
const EQ_RIDGE: f32 = 0.25;
/// Level reported for digital silence.
const FLOOR_DB: f32 = -100.0;

fn power_to_db(p: f64) -> f32 {
    (10.0 * p.max(1e-10).log10()) as f32
}

fn db_to_power(db: f32) -> f32 {
    10.0f32.powf(db / 10.0)
}

/// A mono recording of the microphone.
#[derive(Debug, Clone)]
pub struct Recording {
    pub sample_rate: u32,
    pub samples: Vec<f32>,
}

impl Recording {
    /// The first `seconds` as 16-bit PCM in base64, for the before/after playback of the UI.
    pub fn clip(&self, seconds: f32) -> Clip {
        let n = ((seconds * self.sample_rate as f32) as usize).min(self.samples.len());
        let bytes: Vec<u8> = self.samples[..n]
            .iter()
            .flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes())
            .collect();
        Clip {
            sample_rate: self.sample_rate,
            pcm16: base64(&bytes),
        }
    }
}

/// A recording ready to be played by the UI.
#[derive(Debug, Clone, Serialize)]
pub struct Clip {
    pub sample_rate: u32,
    /// Mono 16-bit little-endian PCM, base64.
    pub pcm16: String,
}

fn base64(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let at = |i: usize| u32::from(chunk.get(i).copied().unwrap_or(0));
        let v = at(0) << 16 | at(1) << 8 | at(2);
        for i in 0..4 {
            out.push(if i <= chunk.len() {
                ALPHABET[(v >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Loudness (ITU-R BS.1770)
// ---------------------------------------------------------------------------------------------

/// Second-order section in double precision (transposed direct form II).
#[derive(Debug, Clone, Copy)]
struct Section {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Section {
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// The two K-weighting sections at any rate. BS.1770 only tabulates 48 kHz: these are the analog
/// parameters behind that table (as used by libebur128), a test checks they give it back.
fn k_weighting(rate: f64) -> [Section; 2] {
    let section = |f0: f64, q: f64, b: fn(f64, f64) -> [f64; 3]| {
        let k = (std::f64::consts::PI * f0 / rate).tan();
        let a0 = 1.0 + k / q + k * k;
        Section {
            b: b(k, q),
            a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
            z: [0.0; 2],
        }
    };
    [
        section(1_681.974_450_955_533, 0.707_175_236_955_419_6, |k, q| {
            let vh = 10.0f64.powf(3.999_843_853_973_347 / 20.0);
            let vb = vh.powf(0.499_666_774_154_541_6);
            let a0 = 1.0 + k / q + k * k;
            [
                (vh + vb * k / q + k * k) / a0,
                2.0 * (k * k - vh) / a0,
                (vh - vb * k / q + k * k) / a0,
            ]
        }),
        section(38.135_470_876_024_44, 0.500_327_037_323_877_3, |_, _| {
            [1.0, -2.0, 1.0]
        }),
    ]
}

/// Gated loudness in LUFS, `None` when nothing passes the -70 LUFS gate.
pub fn gated_loudness(rec: &Recording) -> Option<f32> {
    let loudness = |power: f64| -0.691 + 10.0 * power.max(1e-20).log10();
    let mut filters = k_weighting(f64::from(rec.sample_rate));
    // Energy per 100 ms step; a 400 ms block is four steps (75 % overlap).
    let step = (rec.sample_rate as usize / 10).max(1);
    let steps: Vec<f64> = rec
        .samples
        .chunks_exact(step)
        .map(|chunk| {
            let sum: f64 = chunk
                .iter()
                .map(|&s| {
                    let y = filters.iter_mut().fold(f64::from(s), |x, f| f.process(x));
                    y * y
                })
                .sum();
            sum / step as f64
        })
        .collect();
    let blocks: Vec<f64> = steps
        .windows(4)
        .map(|w| w.iter().sum::<f64>() / 4.0)
        .collect();
    let mean_above = |gate: f64| {
        let kept: Vec<f64> = blocks
            .iter()
            .copied()
            .filter(|&p| loudness(p) > gate)
            .collect();
        (!kept.is_empty()).then(|| kept.iter().sum::<f64>() / kept.len() as f64)
    };
    let relative_gate = loudness(mean_above(-70.0)?) - 10.0;
    Some(loudness(mean_above(relative_gate.max(-70.0))?) as f32)
}

// ---------------------------------------------------------------------------------------------
// Frames and spectrum
// ---------------------------------------------------------------------------------------------

/// Level and third-octave powers of one ~85 ms frame.
struct Frame {
    power: f64,
    bands: [f32; BANDS],
}

fn band_edges(band: usize) -> (f32, f32) {
    let half = 2.0f32.powf(1.0 / 6.0);
    (BAND_HZ[band] / half, BAND_HZ[band] * half)
}

/// Half-overlapping Hann frames, long enough (≤ 12 Hz per bin) to separate the lowest bands.
fn frames(rec: &Recording) -> Vec<Frame> {
    let rate = rec.sample_rate as f32;
    let n = ((rate * 0.08) as usize).next_power_of_two();
    let bin_hz = rate / n as f32;
    let window: Vec<f32> = (0..n)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos())
        .collect();
    // One-sided power of a Hann-windowed frame (window power gain 3/8).
    let scale = 2.0 / (n as f32 * n as f32 * 0.375);
    let (mut re, mut im) = (vec![0.0f32; n], vec![0.0f32; n]);
    rec.samples
        .windows(n)
        .step_by(n / 2)
        .map(|w| {
            for i in 0..n {
                re[i] = w[i] * window[i];
            }
            im.fill(0.0);
            fft_in_place(&mut re, &mut im);
            let bands = std::array::from_fn(|b| {
                let (lo, hi) = band_edges(b);
                let last = ((hi / bin_hz + 0.5) as usize).min(n / 2);
                ((lo / bin_hz + 0.5) as usize..=last)
                    .map(|k| {
                        // Share of the bin that lies inside the band.
                        let (a, z) = ((k as f32 - 0.5) * bin_hz, (k as f32 + 0.5) * bin_hz);
                        let share = ((z.min(hi) - a.max(lo)) / bin_hz).clamp(0.0, 1.0);
                        (re[k] * re[k] + im[k] * im[k]) * scale * share
                    })
                    .sum()
            });
            let power = w.iter().map(|&s| f64::from(s * s)).sum::<f64>() / n as f64;
            Frame { power, bands }
        })
        .collect()
}

/// Value at `share` (0..1) of the sorted list.
fn percentile(mut v: Vec<f32>, share: f32) -> Option<f32> {
    v.sort_by(f32::total_cmp);
    let last = v.len().checked_sub(1)?;
    Some(v[(last as f32 * share).round() as usize])
}

/// Peaks (dBFS) of the 10 ms windows whose RMS reaches `min_rms_db`.
fn short_peaks(rec: &Recording, min_rms_db: f32) -> Vec<f32> {
    rec.samples
        .chunks_exact((rec.sample_rate as usize / 100).max(1))
        .filter_map(|w| {
            let power = w.iter().map(|&s| f64::from(s * s)).sum::<f64>() / w.len() as f64;
            let peak = w.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            (power_to_db(power) >= min_rms_db).then(|| power_to_db(f64::from(peak * peak)))
        })
        .collect()
}

/// Level between the words: the quietest tenth of the recording.
fn background_db(frames: &[Frame]) -> f32 {
    let levels = frames.iter().map(|f| power_to_db(f.power)).collect();
    percentile(levels, 0.1).unwrap_or(FLOOR_DB)
}

// ---------------------------------------------------------------------------------------------
// Measurements
// ---------------------------------------------------------------------------------------------

/// Step 1: the room, with a few keyboard clicks. Travels through the UI to the next steps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoiseProfile {
    /// 90th percentile of the 10 ms peaks (clicks).
    pub peak_db: f32,
    /// Median level (steady background).
    pub rms_db: f32,
    /// Median power of each third-octave band.
    bands: [f32; BANDS],
}

impl NoiseProfile {
    pub fn measure(rec: &Recording) -> Result<Self> {
        let frames = frames(rec);
        let median = |v: Vec<f32>| percentile(v, 0.5).unwrap_or(0.0);
        let Some(peak_db) =
            percentile(short_peaks(rec, f32::MIN), 0.9).filter(|_| !frames.is_empty())
        else {
            bail!("Le micro n'a envoyé aucun son : vérifie qu'il est branché.");
        };
        Ok(Self {
            peak_db,
            rms_db: median(frames.iter().map(|f| power_to_db(f.power)).collect()),
            bands: std::array::from_fn(|b| median(frames.iter().map(|f| f.bands[b]).collect())),
        })
    }

    /// Level above which a frame counts as speech: 10 dB over the median background. The peaks
    /// are keyboard clicks, often louder than a voice: they must not hide it.
    fn speech_threshold_db(&self) -> f32 {
        (self.rms_db + 10.0).max(-52.0)
    }
}

/// Something about the microphone or the room that no setting can fix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MicIssue {
    /// The recording is already clipped before OpenGear.
    Clipping,
    /// Quiet voice in a background that is not: the microphone is too far from the mouth.
    TooFar,
    /// Voice at a normal level, but barely above the background.
    NoisyRoom,
    /// Clean voice, but more gain needed than OpenGear can add.
    LowGain,
}

/// Step 2: the voice, before any processing.
#[derive(Debug, Clone)]
pub struct VoiceMeasure {
    pub loudness_lufs: f32,
    /// 90th percentile of the 10 ms peaks while speaking.
    pub peak_db: f32,
    /// Median of these peaks: the level the compressor sees most of the time.
    pub usual_peak_db: f32,
    pub snr_db: f32,
    /// Level between the words.
    pub background_db: f32,
    pub clipped: bool,
    pub tone: Tone,
}

impl VoiceMeasure {
    pub fn measure(rec: &Recording, noise: &NoiseProfile) -> Result<Self> {
        let frames = frames(rec);
        let threshold = noise.speech_threshold_db();
        let speech: Vec<&Frame> = frames
            .iter()
            .filter(|f| power_to_db(f.power) >= threshold)
            .collect();
        // Half a second of speech, in frames of ~43 ms.
        let (12.., Some(loudness_lufs)) = (speech.len(), gated_loudness(rec)) else {
            if noise.rms_db > -45.0 {
                bail!(
                    "Le bruit de fond couvre ta voix. Réduis-le ou rapproche-toi du micro, puis réessaie."
                );
            }
            bail!(
                "Aucune voix entendue. Vérifie que ton micro n'est pas coupé et parle à volume normal."
            );
        };
        let count = speech.len() as f64;
        let peaks = short_peaks(rec, threshold);
        let noise_power = f64::from(db_to_power(noise.rms_db)).max(1e-10);
        let voice_power = speech.iter().map(|f| f.power).sum::<f64>() / count - noise_power;
        let bands: [f32; BANDS] =
            std::array::from_fn(|b| speech.iter().map(|f| f.bands[b]).sum::<f32>() / count as f32);
        Ok(Self {
            loudness_lufs,
            peak_db: percentile(peaks.clone(), 0.9).unwrap_or(loudness_lufs + 12.0),
            usual_peak_db: percentile(peaks, 0.5).unwrap_or(loudness_lufs + 6.0),
            snr_db: power_to_db(voice_power) - power_to_db(noise_power),
            background_db: background_db(&frames),
            clipped: is_clipped(&rec.samples),
            tone: Tone::fit(&bands, &noise.bands, rec.sample_rate as f32),
        })
    }

    /// What the user should fix, most important first. Distance is inferred from level and
    /// signal-to-noise ratio, not measured.
    pub fn issues(&self) -> Vec<MicIssue> {
        let quiet = self.loudness_lufs + MAX_GAIN_DB < TARGET_LUFS - 2.0;
        let mut out = Vec::new();
        if self.clipped {
            out.push(MicIssue::Clipping);
        }
        if quiet && self.snr_db < 20.0 {
            out.push(MicIssue::TooFar);
        } else if self.snr_db < 15.0 {
            out.push(MicIssue::NoisyRoom);
        } else if quiet {
            out.push(MicIssue::LowGain);
        }
        out
    }
}

/// Clipped capture: at least two runs of three consecutive samples at full scale. A lone sample
/// at full scale is a peak that just fits.
fn is_clipped(samples: &[f32]) -> bool {
    let mut runs = 0;
    let mut len = 0;
    for s in samples {
        len = if s.abs() >= 0.995 { len + 1 } else { 0 };
        runs += usize::from(len == 3);
    }
    runs >= 2
}

/// Step 3: the voice as other applications now hear it.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Verification {
    pub loudness_lufs: f32,
    pub background_db: f32,
}

impl Verification {
    pub fn measure(rec: &Recording) -> Result<Self> {
        match gated_loudness(rec) {
            Some(loudness_lufs) => Ok(Self {
                loudness_lufs,
                background_db: background_db(&frames(rec)),
            }),
            None => bail!("Aucune voix entendue pendant la vérification."),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Tone: three EQ gains fitted against the LTASS
// ---------------------------------------------------------------------------------------------

/// Gains of the voice EQ, and what is left of the sibilants once it is applied.
#[derive(Debug, Clone, Copy, Default)]
pub struct Tone {
    pub low_db: f32,
    pub mid_db: f32,
    pub high_db: f32,
    /// Level of the 5–8 kHz bands above an average voice, after the EQ.
    pub sibilance_db: f32,
    /// Level of the 125–250 Hz bands above an average voice, before the EQ.
    pub boom_db: f32,
}

/// Response in dB of the three filters of the DSP chain at `hz`, per dB of gain (their shape
/// barely depends on the gain within ±[`EQ_MAX_DB`]).
fn eq_shapes(hz: f32) -> [f32; 3] {
    const GAIN_DB: f32 = 6.0;
    let a = 10.0f32.powf(GAIN_DB / 40.0);
    // |c0 - c2 w² + j c1 w|² of an analog prototype polynomial.
    let mag2 = |c0: f32, c1: f32, c2: f32, w: f32| (c0 - c2 * w * w).powi(2) + (c1 * w).powi(2);
    let db = |num: f32, den: f32| 10.0 * (num / den).log10() / GAIN_DB;
    let slope = a.sqrt() / VEQ_SHELF_Q;
    let (low, mid, high) = (hz / VEQ_LOW_HZ, hz / VEQ_MID_HZ, hz / VEQ_HIGH_HZ);
    [
        db(a * a * mag2(a, slope, 1.0, low), mag2(1.0, slope, a, low)),
        db(
            mag2(1.0, a / VEQ_MID_Q, 1.0, mid),
            mag2(1.0, 1.0 / (a * VEQ_MID_Q), 1.0, mid),
        ),
        db(a * a * mag2(1.0, slope, a, high), mag2(a, slope, 1.0, high)),
    ]
}

impl Tone {
    /// Least-squares EQ gains that bring the speech spectrum closest to the LTASS of the voice
    /// type it resembles most. Bands the microphone does not capture, or where the voice does not
    /// rise above the noise, do not count.
    fn fit(speech: &[f32; BANDS], noise: &[f32; BANDS], rate: f32) -> Self {
        let usable: Vec<(usize, f32)> = (0..BANDS)
            .filter(|&b| band_edges(b).1 < rate * 0.46 && speech[b] > 2.0 * noise[b].max(1e-12))
            .map(|b| (b, power_to_db(f64::from(speech[b] - noise[b]))))
            .collect();
        if usable.len() < BANDS / 2 {
            return Self::default();
        }
        LTASS_DB
            .iter()
            .map(|(first_band, reference)| {
                let from = usable.partition_point(|(b, _)| b < first_band);
                Self::fit_against(reference, &usable[from..])
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, tone)| tone)
            .unwrap_or_default()
    }

    /// Mean squared error left by the best correction against `reference`, and that correction.
    fn fit_against(reference: &[f32; BANDS], usable: &[(usize, f32)]) -> (f32, Self) {
        let n = usable.len() as f32;
        let mean =
            |f: &dyn Fn(usize, f32) -> f32| usable.iter().map(|&(b, v)| f(b, v)).sum::<f32>() / n;
        let shapes: [[f32; 3]; BANDS] = std::array::from_fn(|b| eq_shapes(BAND_HZ[b]));
        // Centring removes the overall level, which is the input gain's business.
        let excess_mean = mean(&|b, v| v - reference[b]);
        let shape_mean: [f32; 3] = std::array::from_fn(|i| mean(&|b, _| shapes[b][i]));
        let excess = |b: usize, v: f32| v - reference[b] - excess_mean;
        let shape = |b: usize, i: usize| shapes[b][i] - shape_mean[i];

        // Normal equations of the ridge regression.
        let mut m = [[0.0f32; 4]; 3];
        for (i, row) in m.iter_mut().enumerate() {
            for &(b, v) in usable {
                for (j, cell) in row[..3].iter_mut().enumerate() {
                    *cell += shape(b, i) * shape(b, j);
                }
                row[3] -= shape(b, i) * excess(b, v);
            }
            row[i] += EQ_RIDGE;
        }
        // Half-dB steps, like the sliders.
        let gains = solve3(m).map(|g| ((g * 2.0).round() / 2.0).clamp(-EQ_MAX_DB, EQ_MAX_DB));

        let corrected =
            |b: usize, v: f32| excess(b, v) + (0..3).map(|i| gains[i] * shape(b, i)).sum::<f32>();
        let average = |bands: std::ops::RangeInclusive<usize>, f: &dyn Fn(usize, f32) -> f32| {
            let v: Vec<f32> = usable
                .iter()
                .filter(|(b, _)| bands.contains(b))
                .map(|&(b, v)| f(b, v))
                .collect();
            v.iter().sum::<f32>() / v.len().max(1) as f32
        };
        let error = mean(&|b, v| corrected(b, v).powi(2));
        (
            error,
            Self {
                low_db: gains[0],
                mid_db: gains[1],
                high_db: gains[2],
                sibilance_db: average(SIBILANT_BANDS, &corrected),
                boom_db: average(0..=3, &excess),
            },
        )
    }
}

/// Solve a symmetric positive definite 3×3 system given as `[A | b]` (no pivoting needed).
fn solve3(mut m: [[f32; 4]; 3]) -> [f32; 3] {
    for i in 0..3 {
        let pivot = m[i];
        for row in m.iter_mut().skip(i + 1) {
            let f = row[i] / pivot[i];
            for (cell, p) in row.iter_mut().zip(pivot) {
                *cell -= f * p;
            }
        }
    }
    let mut x = [0.0f32; 3];
    for i in (0..3).rev() {
        let known: f32 = (i + 1..3).map(|j| m[i][j] * x[j]).sum();
        x[i] = (m[i][3] - known) / m[i][i];
    }
    x
}

// ---------------------------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------------------------

/// Final boost into the limiter.
const LIMITER_BOOST_DB: f32 = 1.5;
/// Background level nobody hears next to a voice at [`TARGET_LUFS`].
const INAUDIBLE_DB: f32 = -70.0;
/// Most the calibration adds by itself (the slider goes a little further).
const MAX_GAIN_DB: f32 = 16.0;

/// Voice DSP settings for a measured microphone and room.
pub fn calibrated_params(noise: &NoiseProfile, voice: &VoiceMeasure) -> VoiceDspParams {
    let gain_db =
        (((TARGET_LUFS - voice.loudness_lufs) * 2.0).round() * 0.5).clamp(-12.0, MAX_GAIN_DB);
    let post_noise_db = noise.peak_db + gain_db;
    let post_voice_db = voice.loudness_lufs + gain_db;
    // Gate just above the noise/click peaks, but always at least 8 dB below speech.
    let gate_thresh_db = ((post_noise_db + 3.0)
        .min(post_voice_db - 8.0)
        .clamp(-48.0, -24.0))
    .round();
    // Attenuate just enough for the background to vanish: the less is removed, the more natural
    // the voice. Clicks are short: they matter 20 dB less than a steady noise.
    let post_background_db = noise.rms_db.max(noise.peak_db - 20.0) + gain_db;
    let nr_strength_db = (post_background_db - INAUDIBLE_DB)
        .clamp(12.0, NR_MAX_DB)
        .round();
    // Crest factor (peak - loudness) -> compressor threshold and ratio.
    let crest_db = (voice.peak_db - voice.loudness_lufs).clamp(6.0, 22.0);
    let comp_ratio = if crest_db > 15.5 {
        4.0
    } else if crest_db > 11.5 {
        3.0
    } else {
        2.5
    };

    let comp_thresh_db = (-18.0 - (crest_db - 11.0) * 0.4)
        .clamp(-24.0, -14.0)
        .round();
    // Give back what the compressor takes from the voice, or it would come out below the target.
    let over_db = (voice.usual_peak_db + gain_db - comp_thresh_db).max(0.0);
    let comp_makeup_db =
        ((over_db * (1.0 - 1.0 / comp_ratio) - LIMITER_BOOST_DB) * 2.0).round() / 2.0;

    VoiceDspParams {
        enabled: 1,
        gain_db,
        hpf_enabled: 1,
        hpf_freq_hz: if voice.tone.boom_db > 4.0 {
            120.0
        } else {
            100.0
        },
        nr_enabled: 1,
        nr_strength_db,
        gate_enabled: 1,
        gate_thresh_db,
        gate_ratio: 5.0,
        veq_enabled: 1,
        veq_low_db: voice.tone.low_db,
        veq_mid_db: voice.tone.mid_db,
        veq_high_db: voice.tone.high_db,
        deesser_enabled: 1,
        deesser_thresh_db: (-20.0 - voice.tone.sibilance_db.clamp(-4.0, 4.0)).round(),
        comp_enabled: 1,
        comp_thresh_db,
        comp_ratio,
        comp_makeup_db: comp_makeup_db.max(0.0),
        limiter_boost_db: LIMITER_BOOST_DB,
        ..Default::default()
    }
    .sanitized()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    const RATE: u32 = 48_000;

    fn rec(sample_rate: u32, samples: Vec<f32>) -> Recording {
        Recording {
            sample_rate,
            samples,
        }
    }

    fn sine(rate: u32, hz: f32, db: f32, secs: f32) -> Vec<f32> {
        let amp = 10.0f32.powf(db / 20.0);
        (0..(secs * rate as f32) as usize)
            .map(|i| {
                amp * (std::f64::consts::TAU * f64::from(hz) * i as f64 / f64::from(rate)).sin()
                    as f32
            })
            .collect()
    }

    fn white(len: usize, seed: u32) -> Vec<f32> {
        let mut s = seed;
        (0..len)
            .map(|_| {
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (s >> 8) as f32 / (1u32 << 23) as f32 - 1.0
            })
            .collect()
    }

    fn rms_db(v: &[f32]) -> f32 {
        power_to_db(v.iter().map(|&s| f64::from(s * s)).sum::<f64>() / v.len() as f64)
    }

    fn scaled(mut v: Vec<f32>, db: f32) -> Vec<f32> {
        let g = 10.0f32.powf((db - rms_db(&v)) / 20.0);
        v.iter_mut().for_each(|s| *s *= g);
        v
    }

    /// ~5.5 s of noise with the LTASS of voice type `kind`, coloured by the microphone's own EQ
    /// error `color` (low, mid, high dB), spoken in syllables of 0.35 s with 0.15 s gaps.
    fn speech(rate: u32, kind: usize, color: [f32; 3], db: f32) -> Vec<f32> {
        let n = 1usize << 18;
        let mut re = white(n, 7);
        let mut im = vec![0.0f32; n];
        fft_in_place(&mut re, &mut im);
        for k in 0..=n / 2 {
            let hz = k as f32 * rate as f32 / n as f32;
            // Flat density inside each band, so that every band has exactly its LTASS level.
            let i = (0..BANDS)
                .find(|&b| hz < band_edges(b).1)
                .unwrap_or(BANDS - 1);
            let level = LTASS_DB[kind].1[i];
            // Band level -> density, and nothing outside the speech range.
            let mut gain_db = level - 10.0 * BAND_HZ[i].log10();
            if !(80.0..=12_000.0).contains(&hz) {
                gain_db -= 60.0;
            }
            let shapes = eq_shapes(hz.max(1.0));
            gain_db += (0..3).map(|j| color[j] * shapes[j]).sum::<f32>();
            let g = 10.0f32.powf(gain_db / 20.0);
            for k in [k, (n - k) % n] {
                re[k] *= g;
                im[k] *= g;
                if k == 0 {
                    break;
                }
            }
        }
        // The inverse transform is the forward one of the conjugate; the output is real.
        im.iter_mut().for_each(|v| *v = -*v);
        fft_in_place(&mut re, &mut im);
        let period = rate as usize / 2;
        let on = rate as usize * 35 / 100;
        for (i, s) in re.iter_mut().enumerate() {
            let p = i % period;
            *s *= if p < on {
                (std::f32::consts::PI * p as f32 / on as f32).sin().sqrt()
            } else {
                0.0
            };
        }
        scaled(re, db)
    }

    fn mix(mut a: Vec<f32>, b: &[f32]) -> Vec<f32> {
        a.iter_mut().zip(b).for_each(|(x, y)| *x += y);
        a
    }

    fn quiet_room(rate: u32, db: f32) -> (Vec<f32>, NoiseProfile) {
        let v = scaled(white(1 << 18, 99), db);
        let profile = NoiseProfile::measure(&rec(rate, v.clone())).unwrap();
        (v, profile)
    }

    fn measure(rate: u32, voice: Vec<f32>, noise_db: f32) -> (NoiseProfile, VoiceMeasure) {
        let (room, noise) = quiet_room(rate, noise_db);
        let m = VoiceMeasure::measure(&rec(rate, mix(voice, &room)), &noise).unwrap();
        (noise, m)
    }

    #[test]
    fn k_weighting_gives_the_bs1770_table_at_48k() {
        let [shelf, highpass] = k_weighting(48_000.0);
        let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-8, "{a} != {b}");
        close(shelf.b[0], 1.535_124_859_586_97);
        close(shelf.b[1], -2.691_696_189_406_38);
        close(shelf.b[2], 1.198_392_810_852_85);
        close(shelf.a[0], -1.690_659_293_182_41);
        close(shelf.a[1], 0.732_480_774_215_85);
        close(highpass.a[0], -1.990_047_454_833_98);
        close(highpass.a[1], 0.990_072_250_366_21);
    }

    #[test]
    fn full_scale_997_hz_reads_minus_3_lufs_at_every_rate() {
        for rate in [16_000, 44_100, 48_000, 96_000] {
            let l = gated_loudness(&rec(rate, sine(rate, 997.0, 0.0, 3.0))).unwrap();
            assert!((l + 3.01).abs() < 0.05, "{rate} Hz: {l} LUFS");
        }
    }

    #[test]
    fn pauses_do_not_lower_the_loudness() {
        // Same pattern as EBU Tech 3341: quiet, loud, quiet. The -10 LU gate keeps the loud part.
        let loud = gated_loudness(&rec(RATE, sine(RATE, 997.0, -20.0, 6.0))).unwrap();
        let mut v = sine(RATE, 997.0, -36.0, 4.0);
        v.extend(sine(RATE, 997.0, -20.0, 6.0));
        v.extend(sine(RATE, 997.0, -36.0, 4.0));
        let gated = gated_loudness(&rec(RATE, v)).unwrap();
        assert!((gated - loud).abs() < 0.3, "{gated} vs {loud}");
        assert_eq!(gated_loudness(&rec(RATE, vec![0.0; 96_000])), None);
    }

    #[test]
    fn third_octave_level_of_a_sine_is_its_rms() {
        let f = frames(&rec(RATE, sine(RATE, 1_000.0, -20.0, 1.0)));
        assert!((power_to_db(f64::from(f[0].bands[9])) + 23.01).abs() < 0.1);
        assert!(power_to_db(f64::from(f[0].bands[12])) < -70.0);
    }

    #[test]
    fn neutral_microphone_gets_almost_no_eq_for_both_voice_types_and_all_rates() {
        for rate in [44_100, 48_000, 96_000] {
            for kind in 0..2 {
                let (_, m) = measure(rate, speech(rate, kind, [0.0; 3], -26.0), -70.0);
                let t = m.tone;
                for g in [t.low_db, t.mid_db, t.high_db, t.sibilance_db] {
                    assert!(g.abs() <= 1.0, "{rate} Hz, voice {kind}: {t:?}");
                }
            }
        }
    }

    #[test]
    fn coloured_microphone_is_corrected_the_other_way() {
        for color in [
            [5.0, 0.0, 0.0],
            [0.0, -4.0, 0.0],
            [0.0, 0.0, -5.0],
            [4.0, 0.0, -4.0],
        ] {
            let (_, m) = measure(RATE, speech(RATE, 0, color, -26.0), -75.0);
            let t = m.tone;
            for (got, error) in [t.low_db, t.mid_db, t.high_db].iter().zip(color) {
                assert!((got + error).abs() <= 1.5, "microphone {color:?}: {t:?}");
            }
        }
    }

    #[test]
    fn eq_stays_bounded_on_an_absurd_spectrum() {
        // A pure tone and white noise are nothing like speech.
        for v in [
            sine(RATE, 4_000.0, -20.0, 5.0),
            scaled(white(240_000, 3), -20.0),
        ] {
            let (_, m) = measure(RATE, v, -80.0);
            for g in [m.tone.low_db, m.tone.mid_db, m.tone.high_db] {
                assert!(g.abs() <= EQ_MAX_DB, "{:?}", m.tone);
            }
        }
    }

    #[test]
    fn noise_in_the_treble_is_not_mistaken_for_a_bright_voice() {
        let clean = measure(RATE, speech(RATE, 0, [0.0; 3], -26.0), -80.0)
            .1
            .tone;
        // 16 dB under the voice overall, but well above it in the treble.
        let noisy = measure(RATE, speech(RATE, 0, [0.0; 3], -26.0), -42.0)
            .1
            .tone;
        assert!(
            (clean.high_db - noisy.high_db).abs() <= 1.5,
            "{clean:?} {noisy:?}"
        );
    }

    #[test]
    fn voice_reaches_the_target_loudness() {
        for db in [-32.0, -26.0, -18.0] {
            let (noise, m) = measure(RATE, speech(RATE, 0, [0.0; 3], db), -75.0);
            let p = calibrated_params(&noise, &m);
            assert!(
                (m.loudness_lufs + p.gain_db - TARGET_LUFS).abs() <= 0.5,
                "{db} dB: {p:?}"
            );
            assert!(p.gate_thresh_db <= TARGET_LUFS - 8.0);
            assert_eq!(p.enabled, 1);
            assert_eq!(m.issues(), []);
        }
    }

    #[test]
    fn noise_reduction_follows_the_room() {
        let strength = |noise_db| {
            let (noise, m) = measure(RATE, speech(RATE, 0, [0.0; 3], -26.0), noise_db);
            calibrated_params(&noise, &m).nr_strength_db
        };
        assert_eq!(strength(-90.0), 12.0);
        // -60 dBFS raised by the ~8 dB gain of the voice: 18 dB above what can be heard.
        assert!(
            (16.0..=20.0).contains(&strength(-60.0)),
            "{}",
            strength(-60.0)
        );
        assert_eq!(strength(-38.0), NR_MAX_DB);
    }

    #[test]
    fn sibilant_voice_lowers_the_deesser_threshold() {
        let (noise, mut m) = measure(RATE, speech(RATE, 0, [0.0; 3], -26.0), -75.0);
        assert!((-21.0..=-19.0).contains(&calibrated_params(&noise, &m).deesser_thresh_db));
        m.tone.sibilance_db = 9.0;
        assert_eq!(calibrated_params(&noise, &m).deesser_thresh_db, -24.0);
    }

    #[test]
    fn verdicts_name_the_right_problem() {
        let voice = |db| speech(RATE, 0, [0.0; 3], db);
        let clipped: Vec<f32> = voice(-6.0).iter().map(|s| s.clamp(-1.0, 1.0)).collect();
        assert_eq!(
            measure(RATE, clipped, -75.0).1.issues(),
            [MicIssue::Clipping]
        );
        assert_eq!(
            measure(RATE, voice(-42.0), -57.0).1.issues(),
            [MicIssue::TooFar]
        );
        assert_eq!(
            measure(RATE, voice(-24.0), -35.0).1.issues(),
            [MicIssue::NoisyRoom]
        );
        assert_eq!(
            measure(RATE, voice(-42.0), -80.0).1.issues(),
            [MicIssue::LowGain]
        );
    }

    #[test]
    fn snr_is_voice_over_background() {
        let v = speech(RATE, 0, [0.0; 3], -26.0);
        let (_, m) = measure(RATE, v, -56.0);
        // Only the syllables count (70 % of the time, faded): a little above the 30 dB average.
        assert!((29.0..34.0).contains(&m.snr_db), "{}", m.snr_db);
    }

    #[test]
    fn silence_and_drowned_voices_are_refused() {
        let (_, quiet) = quiet_room(RATE, -70.0);
        let silence = rec(RATE, scaled(white(1 << 18, 5), -70.0));
        let err = VoiceMeasure::measure(&silence, &quiet)
            .unwrap_err()
            .to_string();
        assert!(err.contains("Aucune voix"), "{err}");
        let (room, loud) = quiet_room(RATE, -30.0);
        let err = VoiceMeasure::measure(&rec(RATE, room), &loud)
            .unwrap_err()
            .to_string();
        assert!(err.contains("bruit de fond"), "{err}");
        assert!(VoiceMeasure::measure(&rec(RATE, vec![]), &quiet).is_err());
        assert!(NoiseProfile::measure(&rec(RATE, vec![])).is_err());
        assert!(Verification::measure(&rec(RATE, vec![0.0; 96_000])).is_err());
    }

    #[test]
    fn keyboard_clicks_raise_the_peak_but_do_not_hide_the_voice() {
        let mut room = scaled(white(4 * RATE as usize, 11), -60.0);
        for start in (0..room.len() - 2_400).step_by(RATE as usize / 4) {
            // 40 ms clicks, four times a second.
            for (i, s) in room[start..start + 1_920].iter_mut().enumerate() {
                *s += 0.2 * (TAU * i as f32 / 16.0).sin() * (-(i as f32) / 800.0).exp();
            }
        }
        let noise = NoiseProfile::measure(&rec(RATE, room)).unwrap();
        assert!(noise.peak_db > -30.0, "{noise:?}");
        assert!(noise.rms_db < -45.0, "{noise:?}");
        let voice = rec(RATE, speech(RATE, 0, [0.0; 3], -28.0));
        assert!(VoiceMeasure::measure(&voice, &noise).is_ok());
    }

    #[test]
    fn verification_sees_the_background_between_the_words() {
        let (room, _) = quiet_room(RATE, -80.0);
        let v = rec(RATE, mix(speech(RATE, 0, [0.0; 3], -20.0), &room));
        let check = Verification::measure(&v).unwrap();
        assert!((-22.0..-18.0).contains(&check.loudness_lufs), "{check:?}");
        assert!(check.background_db < -50.0, "{check:?}");
    }

    #[test]
    fn noise_profile_survives_the_trip_through_the_ui() {
        let (_, noise) = quiet_room(RATE, -60.0);
        let json = serde_json::to_string(&noise).unwrap();
        let back: NoiseProfile = serde_json::from_str(&json).unwrap();
        assert_eq!(back.rms_db, noise.rms_db);
        assert!(serde_json::from_str::<NoiseProfile>("{\"peak_db\":-40}").is_err());
    }

    #[test]
    fn base64_matches_rfc_4648() {
        for (raw, coded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(raw.as_bytes()), coded);
        }
        let clip = rec(RATE, vec![0.0, 1.0, -1.0]).clip(10.0);
        assert_eq!((clip.sample_rate, clip.pcm16.as_str()), (RATE, "AAD/fwGA"));
    }
}
