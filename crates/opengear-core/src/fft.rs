//! Minimal in-place radix-2 FFT shared by the audio-reactive lighting and the microphone
//! calibration.

use std::f64::consts::TAU;

/// In-place iterative Cooley-Tukey FFT of `re + i·im`.
///
/// # Panics
/// If the two slices differ in length or that length is not a power of two.
pub fn fft_in_place(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    assert!(n.is_power_of_two() && im.len() == n, "bad FFT length {n}");
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while (j & bit) != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    let mut len = 2usize;
    while len <= n {
        let half = len / 2;
        // The twiddle recurrence runs in f64: its error grows with the length.
        let (w_sin_step, w_cos_step) = (-TAU / len as f64).sin_cos();
        for start in (0..n).step_by(len) {
            let (mut wr, mut wi) = (1.0f64, 0.0f64);
            for even in start..start + half {
                let odd = even + half;
                let (c, s) = (wr as f32, wi as f32);
                let tr = c * re[odd] - s * im[odd];
                let ti = c * im[odd] + s * re[odd];
                re[odd] = re[even] - tr;
                im[odd] = im[even] - ti;
                re[even] += tr;
                im[even] += ti;
                (wr, wi) = (
                    wr * w_cos_step - wi * w_sin_step,
                    wr * w_sin_step + wi * w_cos_step,
                );
            }
        }
        len <<= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cosine_lands_in_its_bin_and_energy_is_preserved() {
        const N: usize = 4096;
        let mut re: Vec<f32> = (0..N)
            .map(|i| (TAU * 37.0 * i as f64 / N as f64).cos() as f32)
            .collect();
        let mut im = vec![0.0f32; N];
        fft_in_place(&mut re, &mut im);
        let power = |k: usize| re[k] * re[k] + im[k] * im[k];
        let half = (N / 2) as f32;
        assert!((power(37).sqrt() - half).abs() < half * 1e-4);
        assert!((power(N - 37).sqrt() - half).abs() < half * 1e-4);
        let rest: f32 = (0..N)
            .filter(|k| ![37, N - 37].contains(k))
            .map(power)
            .sum();
        assert!(rest < power(37) * 1e-8, "leakage {rest}");
    }
}
