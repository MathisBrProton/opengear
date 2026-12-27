//! DeepFilterNet3 (Schröter et al., 2023), written for the audio thread: every buffer is allocated
//! on construction, every frame costs the same, and there is no general-purpose inference engine.
//!
//! One frame is 10 ms at 48 kHz. The network looks two frames ahead and the analysis window spans
//! two, so the output is three frames late. It has two halves on a common encoder: a gain per ERB
//! band, used above 4.8 kHz, and below that a 5-tap complex filter per FFT bin over the noisy
//! spectrum. The reference loop skips one or both when it finds a frame clean or empty; they always
//! run here, because skipping the filter leaves the low bins to a mask that was not trained for
//! them (clean voices came out 10 to 20 dB further from the original), and because a constant cost
//! is what a real-time thread wants.
//!
//! The weights (`models/dfn3.bin`, see `models/convert_dfn3.py`) are the authors', MIT or
//! Apache-2.0. Signals are laid out `[band][channel]`, matrices one input after the other.

use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use std::sync::{Arc, Mutex, Weak};

pub const FRAME: usize = 480;
/// Delay of the output, in frames, on top of the wait for a full input frame.
pub const DELAY_FRAMES: usize = 3;

const FFT: usize = 2 * FRAME;
const BINS: usize = FRAME + 1;
/// Look-ahead, in frames.
const AHEAD: usize = 2;
/// Bins handled by the deep filter, and its taps.
const DF_BINS: usize = 96;
const TAPS: usize = 5;
/// FFT bins in each ERB band: equal steps on the ERB scale up to 24 kHz, two bins at least.
const ERB_WIDTHS: [u8; ERB] = [
    2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 5, 5, 7, 7, 8, 10, 12, 13, 15, 18, 20, 24, 28, 31, 37,
    42, 50, 56, 67,
];
const ERB: usize = 32;
/// Smoothing of the running means that normalise the features (1 s).
const NORM: f32 = 0.99;
/// Channels of the convolutions, units of the GRUs, width of the embedding.
const CH: usize = 64;
const UNITS: usize = 256;
const EMB: usize = 512;

// --- Weights -----------------------------------------------------------------------------------

struct Gru {
    /// `[input][update, reset, candidate]`
    input: Vec<f32>,
    state: Vec<f32>,
    input_bias: Vec<f32>,
    state_bias: Vec<f32>,
}

/// Depthwise 1×3 convolution then a pointwise one.
struct Separable {
    depth: Vec<f32>,
    point: Vec<f32>,
    bias: Vec<f32>,
}

struct Scale {
    gain: Vec<f32>,
    bias: Vec<f32>,
}

struct Weights {
    erb_conv0: Vec<f32>,
    erb_conv0_bias: Vec<f32>,
    erb_convs: [Separable; 3],
    df_conv0: Separable,
    df_conv1: Separable,
    df_emb: Vec<f32>,
    enc_in: Vec<f32>,
    enc_gru: Gru,
    enc_out: Vec<f32>,
    mask_in: Vec<f32>,
    mask_grus: [Gru; 2],
    mask_out: Vec<f32>,
    /// Encoder to decoder paths, deepest first.
    paths: [Scale; 4],
    up: [Separable; 3],
    mask: Vec<f32>,
    mask_bias: Vec<f32>,
    df_in: Vec<f32>,
    df_grus: [Gru; 2],
    df_skip: Vec<f32>,
    df_out: Vec<f32>,
    /// `[output][time][channel]`
    df_path: Vec<f32>,
    df_path_point: Vec<f32>,
    df_path_bias: Vec<f32>,
}

/// Value of a 16-bit float (never infinite nor NaN in the file).
fn half_to_f32(bits: u16) -> f32 {
    let sign = if bits >> 15 == 0 { 1.0 } else { -1.0 };
    let exponent = i32::from(bits >> 10 & 31);
    let fraction = f32::from(bits & 1023) / 1024.0;
    sign * if exponent == 0 {
        fraction * 2f32.powi(-14)
    } else {
        (1.0 + fraction) * 2f32.powi(exponent - 15)
    }
}

impl Weights {
    /// The weights, shared by every stream of the process and freed with the last one.
    fn shared() -> Arc<Self> {
        static SHARED: Mutex<Weak<Weights>> = Mutex::new(Weak::new());
        let mut shared = SHARED.lock().unwrap_or_else(|e| e.into_inner());
        shared.upgrade().unwrap_or_else(|| {
            let weights = Arc::new(Self::parse(include_bytes!("../models/dfn3.bin")));
            *shared = Arc::downgrade(&weights);
            weights
        })
    }

    fn parse(file: &[u8]) -> Self {
        let mut rest = file.as_chunks::<2>().0.iter();
        let mut take = |n: usize| -> Vec<f32> {
            let v: Vec<f32> = rest
                .by_ref()
                .take(n)
                .map(|b| half_to_f32(u16::from_le_bytes(*b)))
                .collect();
            assert_eq!(v.len(), n, "dfn3.bin is too short");
            v
        };
        fn gru(take: &mut impl FnMut(usize) -> Vec<f32>) -> Gru {
            Gru {
                input: take(3 * UNITS * UNITS),
                state: take(3 * UNITS * UNITS),
                input_bias: take(3 * UNITS),
                state_bias: take(3 * UNITS),
            }
        }
        fn separable(take: &mut impl FnMut(usize) -> Vec<f32>, depth: usize) -> Separable {
            Separable {
                depth: take(depth * CH),
                point: take(CH * CH),
                bias: take(CH),
            }
        }
        // Struct fields are evaluated in the order written here: the order of the file.
        let weights = Self {
            erb_conv0: take(9 * CH),
            erb_conv0_bias: take(CH),
            erb_convs: std::array::from_fn(|_| separable(&mut take, 3)),
            df_conv0: separable(&mut take, 9),
            df_conv1: separable(&mut take, 3),
            df_emb: take(DF_BINS / 2 * CH * 16),
            enc_in: take(EMB * 16),
            enc_gru: gru(&mut take),
            enc_out: take(UNITS * 32),
            mask_in: take(EMB * 16),
            mask_grus: std::array::from_fn(|_| gru(&mut take)),
            mask_out: take(UNITS * 32),
            paths: std::array::from_fn(|_| Scale {
                gain: take(CH),
                bias: take(CH),
            }),
            up: std::array::from_fn(|_| separable(&mut take, 3)),
            mask: take(3 * CH),
            mask_bias: take(1),
            df_in: take(EMB * 32),
            df_grus: std::array::from_fn(|_| gru(&mut take)),
            df_skip: take(EMB * 16),
            df_out: take(UNITS * 60),
            df_path: take(2 * TAPS * TAPS * CH / 2),
            df_path_point: take(2 * TAPS * 2 * TAPS),
            df_path_bias: take(2 * TAPS),
        };
        assert!(rest.next().is_none(), "dfn3.bin is too long");
        weights
    }
}

// --- Arithmetic --------------------------------------------------------------------------------

/// `y += Σ x[i] · w[i]`, `w` holding one row of `y.len()` weights per input. All the heavy work of
/// the network goes through here. Memory is the limit: AVX2 and FMA only saved 15 % over this plain
/// loop.
fn accumulate(w: &[f32], x: &[f32], y: &mut [f32]) {
    let n = y.len();
    debug_assert_eq!(w.len(), x.len() * n);
    let (quads, last) = x.as_chunks::<4>();
    let (w4, w1) = w.split_at(quads.len() * 4 * n);
    for (&[x0, x1, x2, x3], w) in quads.iter().zip(w4.chunks_exact(4 * n)) {
        let (w01, w23) = w.split_at(2 * n);
        let ((w0, w1), (w2, w3)) = (w01.split_at(n), w23.split_at(n));
        for ((((y, a), b), c), d) in y.iter_mut().zip(w0).zip(w1).zip(w2).zip(w3) {
            *y += a * x0 + b * x1 + c * x2 + d * x3;
        }
    }
    for (&x, w) in last.iter().zip(w1.chunks_exact(n)) {
        for (y, a) in y.iter_mut().zip(w) {
            *y += a * x;
        }
    }
}

/// Linear layer in independent groups: `w` holds one `[input][output]` block per group.
fn grouped(w: &[f32], x: &[f32], y: &mut [f32], groups: usize) {
    y.fill(0.0);
    let (inputs, outputs) = (x.len() / groups, y.len() / groups);
    for ((w, x), y) in w
        .chunks_exact(inputs * outputs)
        .zip(x.chunks_exact(inputs))
        .zip(y.chunks_exact_mut(outputs))
    {
        accumulate(w, x, y);
    }
}

/// Pointwise convolution, bias and ReLU, band by band.
fn pointwise(w: &[f32], bias: &[f32], x: &[f32], y: &mut [f32]) {
    let n = bias.len();
    for (x, y) in x.chunks_exact(n).zip(y.chunks_exact_mut(n)) {
        y.copy_from_slice(bias);
        accumulate(w, x, y);
        relu(y);
    }
}

/// `y` has `x`'s number of bands divided by `stride`.
fn conv(l: &Separable, x: &[f32], y: &mut [f32], stride: usize, tmp: &mut [f32]) {
    let bands = (x.len() / CH) as isize;
    let tmp = &mut tmp[..y.len()];
    tmp.fill(0.0);
    for (f, out) in tmp.as_chunks_mut::<CH>().0.iter_mut().enumerate() {
        for (k, w) in l.depth.as_chunks::<CH>().0.iter().enumerate() {
            let from = (f * stride + k) as isize - 1;
            if (0..bands).contains(&from) {
                add_product(w, &x[from as usize * CH..][..CH], out);
            }
        }
    }
    pointwise(&l.point, &l.bias, tmp, y);
}

/// Transposed convolution: twice as many bands out as in.
fn conv_up(l: &Separable, x: &[f32], y: &mut [f32], tmp: &mut [f32]) {
    let bands = (y.len() / CH) as isize;
    let tmp = &mut tmp[..y.len()];
    tmp.fill(0.0);
    for (f, x) in x.as_chunks::<CH>().0.iter().enumerate() {
        for (k, w) in l.depth.as_chunks::<CH>().0.iter().enumerate() {
            let to = (2 * f + k) as isize - 1;
            if (0..bands).contains(&to) {
                add_product(w, x, &mut tmp[to as usize * CH..][..CH]);
            }
        }
    }
    pointwise(&l.point, &l.bias, tmp, y);
}

fn gru(l: &Gru, x: &[f32], h: &mut [f32; UNITS]) {
    let mut from_input = [0.0f32; 3 * UNITS];
    let mut from_state = [0.0f32; 3 * UNITS];
    from_input.copy_from_slice(&l.input_bias);
    from_state.copy_from_slice(&l.state_bias);
    accumulate(&l.input, x, &mut from_input);
    accumulate(&l.state, h, &mut from_state);
    for (i, h) in h.iter_mut().enumerate() {
        let gate = |g: usize| from_input[g * UNITS + i] + from_state[g * UNITS + i];
        let (update, reset) = (sigmoid(gate(0)), sigmoid(gate(1)));
        let c = 2 * UNITS + i;
        let candidate = (from_input[c] + reset * from_state[c]).tanh();
        *h = candidate + update * (*h - candidate);
    }
}

#[inline]
fn add_product(a: &[f32], b: &[f32], y: &mut [f32]) {
    for ((y, a), b) in y.iter_mut().zip(a).zip(b) {
        *y += a * b;
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut lanes = [0.0f32; 8];
    for (a, b) in a.as_chunks::<8>().0.iter().zip(b.as_chunks::<8>().0) {
        for ((l, a), b) in lanes.iter_mut().zip(a).zip(b) {
            *l += a * b;
        }
    }
    lanes.iter().sum()
}

fn relu(y: &mut [f32]) {
    for y in y {
        *y = y.max(0.0);
    }
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

// --- Network -----------------------------------------------------------------------------------

/// What the network remembers and its scratch buffers.
struct Net {
    weights: Arc<Weights>,
    /// Features of the last three frames, newest last.
    erb: [[f32; ERB]; 3],
    /// Same for the spectrum, real parts then imaginary parts.
    spec: [[[f32; DF_BINS]; 2]; 3],
    /// Output of `df_conv0` over the last five frames, a ring: `c0_at` is the oldest.
    c0: Vec<f32>,
    c0_at: usize,
    states: [[f32; UNITS]; 5],
    e0: [f32; ERB * CH],
    e1: [f32; ERB / 2 * CH],
    e2: [f32; ERB / 4 * CH],
    e3: [f32; ERB / 4 * CH],
    c1: Vec<f32>,
    tmp: Vec<f32>,
    /// Decoder signal, one level's input and output.
    d: [f32; ERB * CH],
    d_next: [f32; ERB * CH],
    /// Results: gain per ERB band, and `[bin][tap][re, im]`.
    gains: [f32; ERB],
    coefs: [[[f32; 2]; TAPS]; DF_BINS],
}

const C0: usize = DF_BINS * CH;

impl Net {
    fn new() -> Self {
        Self {
            weights: Weights::shared(),
            erb: [[0.0; ERB]; 3],
            spec: [[[0.0; DF_BINS]; 2]; 3],
            c0: vec![0.0; TAPS * C0],
            c0_at: 0,
            states: [[0.0; UNITS]; 5],
            e0: [0.0; ERB * CH],
            e1: [0.0; ERB / 2 * CH],
            e2: [0.0; ERB / 4 * CH],
            e3: [0.0; ERB / 4 * CH],
            c1: vec![0.0; C0 / 2],
            tmp: vec![0.0; C0],
            d: [0.0; ERB * CH],
            d_next: [0.0; ERB * CH],
            gains: [0.0; ERB],
            coefs: [[[0.0; 2]; TAPS]; DF_BINS],
        }
    }

    fn reset(&mut self) {
        self.erb = [[0.0; ERB]; 3];
        self.spec = [[[0.0; DF_BINS]; 2]; 3];
        self.c0.fill(0.0);
        self.c0_at = 0;
        self.states = [[0.0; UNITS]; 5];
    }

    /// `self.erb[2]` and `self.spec[2]` hold the features of the new frame.
    fn run(&mut self) {
        let emb = self.encode();
        self.decode_mask(&emb);
        self.decode_filter(&emb);
    }

    fn encode(&mut self) -> [f32; EMB] {
        let w = &*self.weights;
        // Full 3×3 convolution over time and bands.
        for (f, out) in self.e0.as_chunks_mut::<CH>().0.iter_mut().enumerate() {
            let x: [f32; 9] = std::array::from_fn(|i| {
                let band = f + i % 3;
                if (1..=ERB).contains(&band) {
                    self.erb[i / 3][band - 1]
                } else {
                    0.0
                }
            });
            out.copy_from_slice(&w.erb_conv0_bias);
            accumulate(&w.erb_conv0, &x, out);
            relu(out);
        }
        let [conv1, conv2, conv3] = &w.erb_convs;
        conv(conv1, &self.e0, &mut self.e1, 2, &mut self.tmp);
        conv(conv2, &self.e1, &mut self.e2, 2, &mut self.tmp);
        conv(conv3, &self.e2, &mut self.e3, 1, &mut self.tmp);

        // Same over time and bins, the real part feeding the first 32 channels.
        self.tmp.fill(0.0);
        for (f, out) in self.tmp.as_chunks_mut::<CH>().0.iter_mut().enumerate() {
            for (i, w) in w.df_conv0.depth.as_chunks::<CH>().0.iter().enumerate() {
                let bin = f + i % 3;
                if !(1..=DF_BINS).contains(&bin) {
                    continue;
                }
                for part in 0..2 {
                    let x = self.spec[i / 3][part][bin - 1];
                    let half = part * CH / 2..(part + 1) * CH / 2;
                    for (y, w) in out[half.clone()].iter_mut().zip(&w[half]) {
                        *y += w * x;
                    }
                }
            }
        }
        let c0 = &mut self.c0[self.c0_at * C0..][..C0];
        self.c0_at = (self.c0_at + 1) % TAPS;
        pointwise(&w.df_conv0.point, &w.df_conv0.bias, &self.tmp, c0);
        conv(&w.df_conv1, c0, &mut self.c1, 2, &mut self.tmp);

        let mut emb = [0.0f32; EMB];
        grouped(&w.df_emb, &self.c1, &mut emb, 32);
        for (y, e3) in emb.iter_mut().zip(&self.e3) {
            *y = y.max(0.0) + e3;
        }
        let mut x = [0.0f32; UNITS];
        grouped(&w.enc_in, &emb, &mut x, 16);
        relu(&mut x);
        gru(&w.enc_gru, &x, &mut self.states[0]);
        grouped(&w.enc_out, &self.states[0], &mut emb, 16);
        relu(&mut emb);
        emb
    }

    fn decode_mask(&mut self, emb: &[f32; EMB]) {
        let w = &*self.weights;
        let mut x = [0.0f32; UNITS];
        grouped(&w.mask_in, emb, &mut x, 16);
        relu(&mut x);
        let (first, second) = self.states[1..3].split_at_mut(1);
        gru(&w.mask_grus[0], &x, &mut first[0]);
        gru(&w.mask_grus[1], &first[0], &mut second[0]);
        grouped(&w.mask_out, &second[0], &mut self.d[..EMB], 16);
        relu(&mut self.d[..EMB]);

        let add_path = |path: &Scale, e: &[f32], d: &mut [f32]| {
            for (e, d) in e
                .as_chunks::<CH>()
                .0
                .iter()
                .zip(d.as_chunks_mut::<CH>().0.iter_mut())
            {
                for (((d, e), g), b) in d.iter_mut().zip(e).zip(&path.gain).zip(&path.bias) {
                    *d += (e * g + b).max(0.0);
                }
            }
        };
        let (d, next, tmp) = (&mut self.d, &mut self.d_next, &mut self.tmp);
        add_path(&w.paths[0], &self.e3, &mut d[..EMB]);
        conv(&w.up[0], &d[..EMB], &mut next[..EMB], 1, tmp);
        add_path(&w.paths[1], &self.e2, &mut next[..EMB]);
        conv_up(&w.up[1], &next[..EMB], &mut d[..2 * EMB], tmp);
        add_path(&w.paths[2], &self.e1, &mut d[..2 * EMB]);
        conv_up(&w.up[2], &d[..2 * EMB], next, tmp);
        add_path(&w.paths[3], &self.e0, next);
        for (f, gain) in self.gains.iter_mut().enumerate() {
            let mut y = w.mask_bias[0];
            for (k, w) in w.mask.as_chunks::<CH>().0.iter().enumerate() {
                if (1..=ERB).contains(&(f + k)) {
                    y += dot(w, &next[(f + k - 1) * CH..][..CH]);
                }
            }
            *gain = sigmoid(y);
        }
    }

    fn decode_filter(&mut self, emb: &[f32; EMB]) {
        let w = &*self.weights;
        let mut x = [0.0f32; UNITS];
        grouped(&w.df_in, emb, &mut x, 8);
        relu(&mut x);
        let (first, second) = self.states[3..5].split_at_mut(1);
        gru(&w.df_grus[0], &x, &mut first[0]);
        gru(&w.df_grus[1], &first[0], &mut second[0]);
        let mut skip = [0.0f32; UNITS];
        grouped(&w.df_skip, emb, &mut skip, 16);
        for (x, state) in skip.iter_mut().zip(&second[0]) {
            *x += state;
        }
        let coefs = self.coefs.as_flattened_mut().as_flattened_mut();
        grouped(&w.df_out, &skip, coefs, 16);
        for (f, coefs) in coefs
            .as_chunks_mut::<{ 2 * TAPS }>()
            .0
            .iter_mut()
            .enumerate()
        {
            // Shortcut from the first convolution: 5 frames, half of the channels per output half.
            let path: [f32; 2 * TAPS] = std::array::from_fn(|o| {
                let from = f * CH + if o < TAPS { 0 } else { CH / 2 };
                let w = &w.df_path[o * TAPS * CH / 2..];
                (0..TAPS)
                    .map(|t| {
                        let frame = (self.c0_at + t) % TAPS;
                        dot(
                            &w[t * CH / 2..][..CH / 2],
                            &self.c0[frame * C0 + from..][..CH / 2],
                        )
                    })
                    .sum()
            });
            let mut y = [0.0f32; 2 * TAPS];
            y.copy_from_slice(&w.df_path_bias);
            accumulate(&w.df_path_point, &path, &mut y);
            for (c, y) in coefs.iter_mut().zip(y) {
                *c = c.tanh() + y.max(0.0);
            }
        }
    }
}

// --- Signal ------------------------------------------------------------------------------------

/// One channel of audio.
pub struct DeepFilter {
    net: Net,
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    scratch: Vec<Complex32>,
    window: [f32; FFT],
    /// Previous input frame, then the new one.
    input: [f32; FFT],
    time: [f32; FFT],
    overlap: [f32; FRAME],
    /// Last five spectra, a ring: `newest` is the last one written.
    spectra: [[Complex32; BINS]; TAPS],
    newest: usize,
    out: [Complex32; BINS],
    erb_mean: [f32; ERB],
    bin_mean: [f32; DF_BINS],
}

fn ramp<const N: usize>(from: f32, to: f32) -> [f32; N] {
    std::array::from_fn(|i| from + i as f32 * (to - from) / (N - 1) as f32)
}

impl DeepFilter {
    pub fn new() -> Box<Self> {
        let mut planner = RealFftPlanner::<f32>::new();
        let forward = planner.plan_fft_forward(FFT);
        let inverse = planner.plan_fft_inverse(FFT);
        let scratch = forward.get_scratch_len().max(inverse.get_scratch_len());
        let mut this = Box::new(Self {
            net: Net::new(),
            forward,
            inverse,
            scratch: vec![Complex32::ZERO; scratch],
            window: std::array::from_fn(|i| {
                use std::f64::consts::FRAC_PI_2;
                let sin = (FRAC_PI_2 * (i as f64 + 0.5) / FRAME as f64).sin();
                (FRAC_PI_2 * sin * sin).sin() as f32
            }),
            input: [0.0; FFT],
            time: [0.0; FFT],
            overlap: [0.0; FRAME],
            spectra: [[Complex32::ZERO; BINS]; TAPS],
            newest: 0,
            out: [Complex32::ZERO; BINS],
            erb_mean: [0.0; ERB],
            bin_mean: [0.0; DF_BINS],
        });
        this.reset();
        this
    }

    /// Back to silence.
    pub fn reset(&mut self) {
        self.net.reset();
        self.input = [0.0; FFT];
        self.overlap = [0.0; FRAME];
        self.spectra = [[Complex32::ZERO; BINS]; TAPS];
        // Levels the network was trained to start from.
        self.erb_mean = ramp(-60.0, -90.0);
        self.bin_mean = ramp(1e-3, 1e-4);
    }

    /// Denoise one frame (full scale is ±1); the output is [`DELAY_FRAMES`] frames late.
    pub fn process(&mut self, input: &[f32; FRAME], output: &mut [f32; FRAME]) {
        self.input.copy_within(FRAME.., 0);
        self.input[FRAME..].copy_from_slice(input);
        for ((t, x), w) in self.time.iter_mut().zip(&self.input).zip(&self.window) {
            *t = x * w;
        }
        self.newest = (self.newest + 1) % TAPS;
        let spectrum = &mut self.spectra[self.newest];
        // The lengths are the planned ones, the only thing these calls can refuse.
        let _ = self
            .forward
            .process_with_scratch(&mut self.time, spectrum, &mut self.scratch);
        for x in spectrum.iter_mut() {
            *x /= FFT as f32;
        }
        self.extract_features();
        self.net.run();
        self.apply();

        let _ = self
            .inverse
            .process_with_scratch(&mut self.out, &mut self.time, &mut self.scratch);
        for (t, w) in self.time.iter_mut().zip(&self.window) {
            *t *= w;
        }
        let (now, later) = self.time.split_at(FRAME);
        for ((o, t), overlap) in output.iter_mut().zip(now).zip(&self.overlap) {
            *o = t + overlap;
        }
        self.overlap.copy_from_slice(later);
    }

    fn extract_features(&mut self) {
        let spectrum = &self.spectra[self.newest];
        let (erb, spec) = (&mut self.net.erb, &mut self.net.spec);
        erb.rotate_left(1);
        spec.rotate_left(1);
        let mut bins = spectrum.iter();
        for ((x, mean), width) in erb[2].iter_mut().zip(&mut self.erb_mean).zip(ERB_WIDTHS) {
            let power: f32 = bins
                .by_ref()
                .take(width.into())
                .map(Complex32::norm_sqr)
                .sum();
            let db = 10.0 * (power / f32::from(width) + 1e-10).log10();
            *mean = db * (1.0 - NORM) + *mean * NORM;
            *x = (db - *mean) / 40.0;
        }
        let [re, im] = &mut spec[2];
        for (((bin, mean), re), im) in spectrum.iter().zip(&mut self.bin_mean).zip(re).zip(im) {
            // The floor only matters after minutes of digital silence.
            *mean = (bin.norm() * (1.0 - NORM) + *mean * NORM).max(1e-12);
            let scale = mean.sqrt().recip();
            (*re, *im) = (bin.re * scale, bin.im * scale);
        }
    }

    fn apply(&mut self) {
        let frame = |ago: usize| &self.spectra[(self.newest + TAPS - ago) % TAPS];
        let gains = (self.net.gains.iter().zip(ERB_WIDTHS))
            .flat_map(|(g, width)| std::iter::repeat_n(*g, width.into()));
        for ((o, x), g) in self.out.iter_mut().zip(frame(AHEAD)).zip(gains) {
            *o = x * g;
        }
        self.out[..DF_BINS].fill(Complex32::ZERO);
        for tap in 0..TAPS {
            let bins = frame(TAPS - 1 - tap);
            for ((o, x), c) in self.out.iter_mut().zip(bins).zip(&self.net.coefs) {
                *o += x * Complex32::new(c[tap][0], c[tap][1]);
            }
        }
        // A real signal has no imaginary part there.
        self.out[0].im = 0.0;
        self.out[BINS - 1].im = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_floats_decode() {
        for (bits, value) in [
            (0x0000, 0.0),
            (0x3C00, 1.0),
            (0xC000, -2.0),
            (0x3555, 0.333_251_95),
            (0x0001, 5.960_464_5e-8),
        ] {
            assert_eq!(half_to_f32(bits), value);
        }
    }

    /// A gliding harmonic voice (0.1) under white noise (0.05) after 0.2 s, from sums and
    /// products that give the same samples in Python.
    fn noisy_voice(frames: usize) -> Vec<f32> {
        let mut seed = 1u32;
        (0..frames * FRAME)
            .map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = f64::from(seed >> 8) / f64::from(1u32 << 23) - 1.0;
                let t = i as f64 / 48_000.0;
                let phase = std::f64::consts::TAU * (120.0 * t + 15.0 * t * t);
                let voice: f64 = if t < 0.2 {
                    0.0
                } else {
                    (1..20)
                        .map(|h| (phase * f64::from(h)).sin() / f64::from(h))
                        .sum()
                };
                (0.1 * voice + 0.05 * noise) as f32
            })
            .collect()
    }

    /// Same network, same weights, run by ONNX Runtime 1.32 on the authors' export: level in dB
    /// of ten blocks of ten frames.
    #[test]
    fn output_matches_the_reference_implementation() {
        const REFERENCE_DB: [f32; 10] = [
            -63.61, -70.26, -23.62, -21.89, -22.87, -29.12, -50.29, -61.52, -63.99, -63.98,
        ];
        let mut model = DeepFilter::new();
        let mut out = [0.0f32; FRAME];
        let input = noisy_voice(100);
        // The second pass proves that a reset forgets everything.
        for _ in 0..2 {
            model.reset();
            for (block, expected) in input
                .as_chunks::<{ 10 * FRAME }>()
                .0
                .iter()
                .zip(REFERENCE_DB)
            {
                let mut power = 0.0f32;
                for frame in block.as_chunks::<FRAME>().0 {
                    model.process(frame, &mut out);
                    power += out.iter().map(|x| x * x).sum::<f32>();
                }
                let db = 10.0 * (power / (10 * FRAME) as f32 + 1e-12).log10();
                assert!((db - expected).abs() < 0.3, "{db} dB, not {expected}");
            }
        }
    }

    #[test]
    fn long_digital_silence_is_harmless() {
        let mut model = DeepFilter::new();
        let mut out = [0.0f32; FRAME];
        for _ in 0..500 {
            model.process(&[0.0; FRAME], &mut out);
            assert!(out.iter().all(|x| x.abs() < 1e-5));
        }
        for frame in noisy_voice(50).as_chunks::<FRAME>().0 {
            model.process(frame, &mut out);
            assert!(out.iter().all(|x| x.is_finite() && x.abs() < 1.0));
        }
    }
}
