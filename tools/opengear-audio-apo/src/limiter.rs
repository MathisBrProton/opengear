//! Look-ahead peak limiter: the gain comes down before a peak instead of on it.

/// Look-ahead, also the time the gain takes to come down.
const LOOKAHEAD_S: f32 = 0.0015;
/// A reduction is held at least this long: longer than half a period of the lowest voice, so that
/// a steady tone gets a steady gain instead of being waveshaped.
const HOLD_S: f32 = 0.010;
const RELEASE_S: f32 = 0.100;

/// The gain wanted at each sample is the lowest one any peak of the last [`HOLD_S`] asks for, with
/// a smooth release. Averaged over the look-ahead, it has fully come down when the peak, delayed
/// by that much, comes out: every value in the average is then at or below what it needs.
pub struct Limiter {
    ceiling: f32,
    channels: usize,
    lookahead: usize,
    hold: usize,
    release: f32,
    /// Interleaved delay line of `lookahead` frames.
    delay: Vec<f32>,
    delay_pos: usize,
    /// Sliding minimum over `hold` samples: (sample number, gain) with increasing gains.
    minima: Vec<(u32, f32)>,
    head: usize,
    count: usize,
    now: u32,
    gain: f32,
    /// Last `lookahead + 1` gains and their sum.
    recent: Vec<f32>,
    recent_pos: usize,
    sum: f64,
}

impl Limiter {
    pub fn new(sample_rate: f32, channels: usize, ceiling: f32) -> Self {
        let lookahead = Self::latency(sample_rate);
        let hold = ((HOLD_S * sample_rate) as usize).max(lookahead + 1);
        Self {
            ceiling,
            channels,
            lookahead,
            hold,
            release: (-1.0 / (RELEASE_S * sample_rate)).exp(),
            delay: vec![0.0; lookahead * channels],
            delay_pos: 0,
            minima: vec![(0, 1.0); hold],
            head: 0,
            count: 0,
            now: 0,
            gain: 1.0,
            recent: vec![1.0; lookahead + 1],
            recent_pos: 0,
            sum: (lookahead + 1) as f64,
        }
    }

    /// Delay of the output, in frames.
    pub fn latency(sample_rate: f32) -> usize {
        ((LOOKAHEAD_S * sample_rate) as usize).max(1)
    }

    pub fn reset(&mut self) {
        self.delay.fill(0.0);
        self.delay_pos = 0;
        self.head = 0;
        self.count = 0;
        self.now = 0;
        self.gain = 1.0;
        self.recent.fill(1.0);
        self.recent_pos = 0;
        self.sum = self.recent.len() as f64;
    }

    fn sliding_min(&mut self, value: f32) -> f32 {
        let len = self.minima.len();
        if self.count > 0 && self.now.wrapping_sub(self.minima[self.head].0) as usize >= self.hold {
            self.head = (self.head + 1) % len;
            self.count -= 1;
        }
        while self.count > 0 && self.minima[(self.head + self.count - 1) % len].1 >= value {
            self.count -= 1;
        }
        self.minima[(self.head + self.count) % len] = (self.now, value);
        self.count += 1;
        self.now = self.now.wrapping_add(1);
        self.minima[self.head].1
    }

    /// Replace `frame` (one sample per channel) by the limited frame [`Self::latency`] earlier.
    #[inline]
    pub fn process(&mut self, frame: &mut [f32]) {
        let peak = frame.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        let wanted = if peak > self.ceiling {
            self.ceiling / peak
        } else {
            1.0
        };
        let floor = self.sliding_min(wanted);
        let released = 1.0 - self.release * (1.0 - self.gain);
        self.gain = floor.min(if released > 0.999_99 { 1.0 } else { released });

        self.sum += f64::from(self.gain) - f64::from(self.recent[self.recent_pos]);
        self.recent[self.recent_pos] = self.gain;
        self.recent_pos += 1;
        if self.recent_pos == self.recent.len() {
            self.recent_pos = 0;
            // Rounding errors never build up.
            self.sum = self.recent.iter().map(|&g| f64::from(g)).sum();
        }
        let gain = (self.sum / self.recent.len() as f64) as f32;

        let at = self.delay_pos * self.channels;
        for (s, d) in frame.iter_mut().zip(&mut self.delay[at..]) {
            *s = std::mem::replace(d, *s) * gain;
        }
        self.delay_pos = (self.delay_pos + 1) % self.lookahead;
    }

    #[cfg(test)]
    pub fn gain(&self) -> f32 {
        self.gain
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CEILING: f32 = 0.891;

    fn run(limiter: &mut Limiter, input: &[f32]) -> Vec<f32> {
        input
            .iter()
            .map(|&x| {
                let mut frame = [x];
                limiter.process(&mut frame);
                frame[0]
            })
            .collect()
    }

    #[test]
    fn no_peak_ever_passes_the_ceiling() {
        for rate in [16_000.0, 44_100.0, 48_000.0, 96_000.0] {
            let mut limiter = Limiter::new(rate, 1, CEILING);
            let mut seed = 5u32;
            // Random level steps: isolated spikes, bursts, quiet passages.
            let input: Vec<f32> = (0..100_000)
                .map(|i| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let noise = (seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0;
                    noise
                        * [0.1, 3.0, 0.5, 8.0][(i / 777) % 4]
                        * if seed.is_multiple_of(97) { 3.0 } else { 1.0 }
                })
                .collect();
            let peak = run(&mut limiter, &input)
                .iter()
                .fold(0.0f32, |m, s| m.max(s.abs()));
            assert!(peak <= CEILING * 1.000_01, "{rate} Hz: {peak}");
            assert!(peak > CEILING * 0.95, "{rate} Hz: over-limited to {peak}");
        }
    }

    #[test]
    fn quiet_audio_is_only_delayed() {
        let mut limiter = Limiter::new(48_000.0, 1, CEILING);
        let input: Vec<f32> = (0..5_000).map(|i| 0.8 * (i as f32 * 0.05).sin()).collect();
        let out = run(&mut limiter, &input);
        assert_eq!(&out[72..], &input[..5_000 - 72]);
    }

    #[test]
    fn gain_comes_down_smoothly_before_the_peak() {
        let mut limiter = Limiter::new(48_000.0, 1, CEILING);
        let mut input = vec![0.5f32; 4_000];
        input[2_000] = 4.0;
        let out = run(&mut limiter, &input);
        assert!(
            (out[2_072] - CEILING).abs() < 1e-3,
            "peak at {}",
            out[2_072]
        );
        // Constant input: every step in the output is a step of the gain.
        let steepest = (2_000..2_072)
            .map(|i| (out[i] - out[i - 1]).abs())
            .fold(0.0f32, f32::max);
        assert!(steepest < 0.01, "gain step of {steepest}");
    }
}
