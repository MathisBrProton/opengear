//! The neural denoiser as the DSP chain sees it: one sample in, one denoised sample out, at the
//! stream's own rate and with a constant delay. Both models take 10 ms frames at 48 kHz.
//!
//! The buffers are allocated on construction only (`LockForProcess`), never on the audio thread.

use crate::dfn::{self, DeepFilter};
use crate::resample::Resampler;
use crate::voice_dsp::NR_DEEP_FILTER;
use nnnoiseless::DenoiseState;
use std::time::{Duration, Instant};

const FRAME: usize = DenoiseState::FRAME_SIZE; // 480 samples (10 ms @ 48 kHz)
const MODEL_HZ: usize = 48_000;
pub const MAX_CH: usize = 2;
/// Silent frames fed to RNNoise on restart (~30 µs each, only on a restart): they flush its
/// analysis/synthesis memories, its 1728-sample pitch history and let its private DC-blocking
/// biquad (~500-sample time constant) decay to ~-120 dBFS, without reallocating the state.
const FLUSH_FRAMES: usize = 8;
/// RNNoise works on 16-bit PCM magnitudes.
const PCM_SCALE: f32 = 32768.0;

/// Stops the model when it cannot keep up. `audiodg.exe` has 10 ms for everything: a model that
/// takes a third of that several times in a row would make every application's sound crackle.
#[derive(Debug, Default)]
struct Watchdog {
    late: u32,
    /// Frames left before the model may run again.
    pause: u32,
    pauses: u32,
}

impl Watchdog {
    const BUDGET: Duration = Duration::from_millis(3);
    /// Late frames tolerated: a lone one is the thread being preempted. Each one is forgotten
    /// after as many frames in time.
    const MAX_LATE: u32 = 3;
    /// First pause: 10 s, doubled each time up to about 5 min.
    const FIRST_PAUSE: u32 = 1_000;

    fn frame_took(&mut self, elapsed: Duration) {
        if elapsed <= Self::BUDGET {
            self.late = self.late.saturating_sub(1);
            return;
        }
        // Two up, one down: every other frame late is already too much.
        self.late += 2;
        if self.late >= 2 * Self::MAX_LATE {
            self.late = 0;
            self.pause = Self::FIRST_PAUSE << self.pauses.min(5);
            self.pauses += 1;
        }
    }
}

enum Model {
    RnNoise(Box<DenoiseState<'static>>),
    DeepFilter(Box<DeepFilter>),
}

impl Model {
    /// Denoises `frame` into `out` and returns the probability of a voice.
    fn process(&mut self, out: &mut [f32; FRAME], frame: &[f32; FRAME]) -> f32 {
        match self {
            Self::RnNoise(model) => {
                let vad = model.process_frame(out, &frame.map(|x| x * PCM_SCALE));
                for x in out {
                    *x /= PCM_SCALE;
                }
                vad
            }
            // What it leaves in the pauses is already under -55 dBFS: nothing left to gate.
            Self::DeepFilter(model) => {
                model.process(frame, out);
                1.0
            }
        }
    }

    fn reset(&mut self) {
        match self {
            Self::RnNoise(model) => {
                let mut out = [0.0; FRAME];
                for _ in 0..FLUSH_FRAMES {
                    model.process_frame(&mut out, &[0.0; FRAME]);
                }
            }
            Self::DeepFilter(model) => model.reset(),
        }
    }
}

struct Channel {
    model: Model,
    to_model: Resampler,
    from_model: Resampler,
    frame: [f32; FRAME],
    filled: usize,
    /// Denoised samples at the stream rate, waiting to be read.
    fifo: Vec<f32>,
    read: usize,
    write: usize,
}

pub struct Denoiser {
    channels: Vec<Channel>,
    /// Zeros put in the FIFO at start so that it never runs dry between two frames.
    prime: usize,
    latency: usize,
    watchdog: Watchdog,
    /// Frames of the stream per model frame.
    period: usize,
    since_frame: usize,
    /// Voice probability of the newest frame (it leads the audio by the delay).
    pub vad: f32,
    /// Stands for the time a frame takes: the tests must not depend on the load of the machine.
    #[cfg(test)]
    pub simulated_load: Duration,
}

impl Denoiser {
    /// `model` is a [`crate::voice_dsp::VoiceDspParams::nr_model`]. `None` for formats it cannot
    /// serve (more than two channels, or a rate that has no whole number of samples in 10 ms).
    pub fn new(model: u32, sample_rate: f32, channels: usize) -> Option<Self> {
        let rate = sample_rate.round() as usize;
        if channels > MAX_CH || !(16_000..=192_000).contains(&rate) || !rate.is_multiple_of(100) {
            return None;
        }
        let period = rate / 100;
        let to_model = Resampler::new(rate, MODEL_HZ);
        let from_model = Resampler::new(MODEL_HZ, rate);
        // Frame f is complete after `first_in + f × period` inputs, and then `first_out + f ×
        // period` outputs exist. The longest wait is just before a frame completes.
        let first_in = to_model.inputs_for(FRAME);
        let mut first_out = 0;
        while from_model.inputs_for(first_out + 1) <= FRAME {
            first_out += 1;
        }
        let prime = first_in + period - first_out;
        let deep = model == NR_DEEP_FILTER;
        // Delay of the models' own look-ahead and overlap-add, in frames.
        let own_delay = if deep { dfn::DELAY_FRAMES } else { 1 };
        let channel = || Channel {
            model: if deep {
                Model::DeepFilter(DeepFilter::new())
            } else {
                Model::RnNoise(DenoiseState::new())
            },
            to_model: Resampler::new(rate, MODEL_HZ),
            from_model: Resampler::new(MODEL_HZ, rate),
            frame: [0.0; FRAME],
            filled: 0,
            // Room for the extra delay of `restart`: up to that of the slowest model.
            fifo: vec![0.0; prime + (dfn::DELAY_FRAMES + 1) * period],
            read: 0,
            write: 0,
        };
        Some(Self {
            channels: (0..channels).map(|_| channel()).collect(),
            prime,
            latency: prime + own_delay * period,
            watchdog: Watchdog::default(),
            period,
            since_frame: 0,
            vad: 0.0,
            #[cfg(test)]
            simulated_load: Duration::ZERO,
        })
    }

    /// Shortest delay of the denoised signal, in frames of the stream.
    pub fn latency(&self) -> usize {
        self.latency
    }

    /// The model keeps up with real time (or has not been tried yet).
    pub fn ready(&self) -> bool {
        self.watchdog.pause == 0
    }

    /// Count the time a paused model stays off.
    pub fn idle(&mut self, frames: usize) {
        if self.watchdog.pause > 0 {
            self.since_frame += frames;
            let elapsed = (self.since_frame / self.period) as u32;
            self.since_frame %= self.period;
            self.watchdog.pause = self.watchdog.pause.saturating_sub(elapsed);
        }
    }

    /// Back to silence, model included: nothing heard before the last stop can come back. The
    /// output will be `latency` late, at least [`Self::latency`].
    pub fn restart(&mut self, latency: usize) {
        let extra = latency - self.latency;
        let silence = [0.0f32; FRAME];
        for ch in &mut self.channels {
            ch.model.reset();
            ch.frame = silence;
            ch.filled = 0;
            ch.to_model.reset();
            ch.from_model.reset();
            ch.fifo.fill(0.0);
            ch.read = 0;
            ch.write = self.prime + extra;
        }
        self.since_frame = 0;
        self.vad = 0.0;
    }

    /// Push one frame of the stream and return, in place, the denoised one from the
    /// delay given to [`Self::restart`] earlier.
    #[inline]
    pub fn process(&mut self, samples: &mut [f32]) {
        let paused = !self.ready();
        let mut elapsed = None;
        let mut vad = 0.0f32;
        for (s, ch) in samples.iter_mut().zip(&mut self.channels) {
            let len = ch.fifo.len();
            let out = ch.fifo[ch.read];
            ch.read = (ch.read + 1) % len;
            let Channel {
                model,
                to_model,
                from_model,
                frame,
                filled,
                fifo,
                write,
                ..
            } = ch;
            to_model.push(*s, |x| {
                frame[*filled] = x;
                *filled += 1;
                if *filled < FRAME {
                    return;
                }
                *filled = 0;
                let mut denoised = [0.0f32; FRAME];
                if !paused {
                    let start = Instant::now();
                    vad = vad.max(model.process(&mut denoised, frame));
                    *elapsed.get_or_insert(Duration::ZERO) += start.elapsed();
                }
                for x in denoised {
                    from_model.push(x, |y| {
                        fifo[*write] = y;
                        *write = (*write + 1) % len;
                    });
                }
            });
            *s = out;
        }
        if let Some(elapsed) = elapsed {
            self.vad = vad;
            #[cfg(not(test))]
            self.watchdog.frame_took(elapsed);
            #[cfg(test)]
            {
                let _ = elapsed;
                self.watchdog.frame_took(self.simulated_load);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice_dsp::NR_RNNOISE;

    #[test]
    fn delay_is_two_or_four_frames_at_48k_and_little_more_elsewhere() {
        let latency = |model, rate| Denoiser::new(model, rate, 1).unwrap().latency();
        assert_eq!(latency(NR_RNNOISE, 48_000.0), 960);
        assert_eq!(latency(NR_DEEP_FILTER, 48_000.0), 1_920);
        for rate in [
            16_000.0f32,
            32_000.0,
            44_100.0,
            88_200.0,
            96_000.0,
            192_000.0,
        ] {
            let ms = latency(NR_RNNOISE, rate) as f32 * 1e3 / rate;
            assert!((20.0..24.5).contains(&ms), "{rate} Hz: {ms} ms");
            let ms = latency(NR_DEEP_FILTER, rate) as f32 * 1e3 / rate;
            assert!((40.0..44.5).contains(&ms), "{rate} Hz: {ms} ms");
        }
        for (rate, channels) in [(48_000.0, 6), (22_050.0, 1), (8_000.0, 1)] {
            assert!(Denoiser::new(NR_RNNOISE, rate, channels).is_none());
        }
    }

    #[test]
    fn fifo_never_runs_dry_nor_overflows() {
        for rate in [
            16_000.0f32,
            32_000.0,
            44_100.0,
            48_000.0,
            88_200.0,
            96_000.0,
            192_000.0,
        ] {
            let mut d = Denoiser::new(NR_RNNOISE, rate, 1).unwrap();
            // RNNoise standing in for the slower model: the fullest its FIFO gets.
            let extra = 2 * d.period;
            d.restart(d.latency() + extra);
            let (mut low, mut high) = (usize::MAX, 0);
            for _ in 0..rate as usize / 5 {
                let ch = &d.channels[0];
                let len = ch.fifo.len();
                let queued = (ch.write + len - ch.read) % len;
                low = low.min(queued - extra);
                high = high.max(queued);
                d.process(&mut [0.0]);
            }
            assert!(low >= 1, "{rate} Hz ran dry");
            assert!(low <= 2, "{rate} Hz: {low} samples of useless delay");
            assert!(high < d.channels[0].fifo.len(), "{rate} Hz overflowed");
        }
    }

    #[test]
    fn watchdog_forgives_a_spike_but_not_a_slow_model() {
        let (fast, slow) = (Duration::from_micros(50), Duration::from_millis(5));
        let mut w = Watchdog::default();
        for i in 0..1_000 {
            w.frame_took(if i % 50 == 0 { slow } else { fast });
        }
        assert_eq!(w.pause, 0, "isolated spikes");
        for _ in 0..3 {
            w.frame_took(slow);
        }
        assert_eq!(w.pause, 1_000);
        for _ in 0..30 {
            w.frame_took(slow);
        }
        assert_eq!(w.pause, 32_000, "pauses get longer, up to a limit");
    }
}
