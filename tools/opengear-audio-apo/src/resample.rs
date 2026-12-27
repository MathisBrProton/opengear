//! Streaming sample-rate converter by a rational factor (polyphase Kaiser-windowed sinc), so that
//! the 48 kHz denoiser serves every microphone rate. No allocation after construction.

use std::f64::consts::PI;

/// Zero crossings kept on each side of the sinc.
const HALF_WIDTH: usize = 24;
/// Half-amplitude point, relative to the lower Nyquist frequency: with this width the response is
/// flat to 0.8 × Nyquist and images/aliases are more than 70 dB down.
const CUTOFF: f64 = 0.9;
const KAISER_BETA: f64 = 8.0;

/// Output sample `k` is the input at position `k × down / up`: no delay in the numbering, only a
/// wait of `half` input samples before it can be computed.
pub struct Resampler {
    up: usize,
    down: usize,
    /// Input samples needed after an output's position (0: same rate, samples pass through).
    half: usize,
    /// `up` phases of `2 × half` taps.
    taps: Vec<f32>,
    /// Last `2 × half` inputs, written twice so that they are always contiguous.
    history: Vec<f32>,
    pos: usize,
    phase: usize,
    /// Inputs still missing for the next output.
    missing: usize,
}

impl Resampler {
    pub fn new(from_hz: usize, to_hz: usize) -> Self {
        let gcd = gcd(from_hz, to_hz);
        let (up, down) = (to_hz / gcd, from_hz / gcd);
        let half = if up == down {
            0
        } else {
            (HALF_WIDTH * down.max(up)).div_ceil(up)
        };
        let cutoff = CUTOFF * (up as f64 / down as f64).min(1.0);
        let mut taps = Vec::with_capacity(up * 2 * half);
        for phase in 0..up {
            let row: Vec<f64> = (0..2 * half)
                .map(|i| {
                    let d = phase as f64 / up as f64 + half as f64 - 1.0 - i as f64;
                    let x = PI * cutoff * d;
                    let sinc = if x.abs() < 1e-9 { 1.0 } else { x.sin() / x };
                    let edge = (1.0 - (d / half as f64).powi(2)).max(0.0).sqrt();
                    sinc * bessel_i0(KAISER_BETA * edge)
                })
                .collect();
            let sum: f64 = row.iter().sum();
            taps.extend(row.iter().map(|t| (t / sum) as f32));
        }
        Self {
            up,
            down,
            half,
            taps,
            history: vec![0.0; 4 * half],
            pos: 0,
            phase: 0,
            missing: half + 1,
        }
    }

    pub fn reset(&mut self) {
        self.history.fill(0.0);
        self.pos = 0;
        self.phase = 0;
        self.missing = self.half + 1;
    }

    /// How many inputs it takes to get `outputs` outputs after a reset.
    pub fn inputs_for(&self, outputs: usize) -> usize {
        (outputs - 1) * self.down / self.up + self.half + 1
    }

    /// Push one input sample and hand every output it completes to `emit`.
    #[inline]
    pub fn push(&mut self, x: f32, mut emit: impl FnMut(f32)) {
        if self.half == 0 {
            return emit(x);
        }
        let len = 2 * self.half;
        self.history[self.pos] = x;
        self.history[self.pos + len] = x;
        self.pos = (self.pos + 1) % len;
        self.missing -= 1;
        while self.missing == 0 {
            let inputs = &self.history[self.pos..self.pos + len];
            let taps = &self.taps[self.phase * len..(self.phase + 1) * len];
            emit(inputs.iter().zip(taps).map(|(a, b)| a * b).sum());
            self.phase += self.down;
            self.missing = self.phase / self.up;
            self.phase %= self.up;
        }
    }
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// Modified Bessel function of the first kind, order 0 (Kaiser window).
fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
    while term > sum * 1e-12 {
        term *= (x / (2.0 * k)).powi(2);
        sum += term;
        k += 1.0;
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f64, rate: usize, len: usize) -> Vec<f32> {
        (0..len)
            .map(|i| (2.0 * PI * hz * i as f64 / rate as f64).sin() as f32)
            .collect()
    }

    #[test]
    fn a_sine_keeps_its_phase_and_level_through_every_conversion() {
        for (from, to) in [
            (44_100, 48_000),
            (48_000, 44_100),
            (96_000, 48_000),
            (48_000, 96_000),
            (16_000, 48_000),
            (192_000, 48_000),
        ] {
            let mut r = Resampler::new(from, to);
            let mut out = Vec::new();
            for x in sine(3_000.0, from, from / 10) {
                r.push(x, |y| out.push(y));
            }
            // Past the silent start, output k is exactly the input at time k / to.
            let expected = sine(3_000.0, to, out.len());
            let skip = 200 * to / from.min(to);
            let worst = out[skip..]
                .iter()
                .zip(&expected[skip..])
                .fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
            assert!(worst < 2e-3, "{from} -> {to}: {worst}");
        }
    }

    #[test]
    fn what_48k_cannot_carry_does_not_fold_back() {
        let mut r = Resampler::new(96_000, 48_000);
        let mut peak = 0.0f32;
        for (i, x) in sine(30_000.0, 96_000, 9_600).into_iter().enumerate() {
            r.push(x, |y| {
                if i > 200 {
                    peak = peak.max(y.abs());
                }
            });
        }
        assert!(peak < 1e-3, "alias at {peak}");
    }

    #[test]
    fn announced_input_count_is_exact() {
        for (from, to) in [
            (44_100, 48_000),
            (48_000, 44_100),
            (96_000, 48_000),
            (48_000, 48_000),
            (32_000, 48_000),
        ] {
            for wanted in [1, 2, 441, 480] {
                let mut r = Resampler::new(from, to);
                let (mut got, mut pushed) = (0, 0);
                while got < wanted {
                    r.push(0.0, |_| got += 1);
                    pushed += 1;
                }
                assert_eq!(pushed, r.inputs_for(wanted), "{from} -> {to}, {wanted}");
            }
        }
    }
}
