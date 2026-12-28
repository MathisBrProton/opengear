use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const BLACK: Self = Self { r: 0, g: 0, b: 0 };
    pub const WHITE: Self = Self {
        r: 255,
        g: 255,
        b: 255,
    };
    pub const RED: Self = Self { r: 255, g: 0, b: 0 };
    pub const GREEN: Self = Self { r: 0, g: 255, b: 0 };
    pub const BLUE: Self = Self { r: 0, g: 0, b: 255 };
    pub const CYAN: Self = Self {
        r: 0,
        g: 210,
        b: 255,
    };

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub fn from_hex(s: &str) -> Option<Self> {
        let s = s.trim().trim_start_matches('#');
        // Byte-indexed slicing below: reject non-ASCII input instead of panicking on a char boundary.
        if s.len() != 6 || !s.is_ascii() {
            return None;
        }
        let r = u8::from_str_radix(&s[0..2], 16).ok()?;
        let g = u8::from_str_radix(&s[2..4], 16).ok()?;
        let b = u8::from_str_radix(&s[4..6], 16).ok()?;
        Some(Self { r, g, b })
    }

    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    pub fn scale(self, factor: f32) -> Self {
        let f = factor.clamp(0.0, 1.0);
        Self {
            r: (self.r as f32 * f).round() as u8,
            g: (self.g as f32 * f).round() as u8,
            b: (self.b as f32 * f).round() as u8,
        }
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            r: (self.r as f32 + (other.r as f32 - self.r as f32) * t).round() as u8,
            g: (self.g as f32 + (other.g as f32 - self.g as f32) * t).round() as u8,
            b: (self.b as f32 + (other.b as f32 - self.b as f32) * t).round() as u8,
        }
    }

    /// Hue in [0.0, 360.0), sat in [0.0, 1.0], val in [0.0, 1.0]
    pub fn from_hsv(hue: f32, sat: f32, val: f32) -> Self {
        let h = ((hue % 360.0) + 360.0) % 360.0;
        let s = sat.clamp(0.0, 1.0);
        let v = val.clamp(0.0, 1.0);
        let c = v * s;
        let x = c * (1.0 - (((h / 60.0) % 2.0) - 1.0).abs());
        let m = v - c;
        let (r1, g1, b1) = match h as u32 {
            0..=59 => (c, x, 0.0),
            60..=119 => (x, c, 0.0),
            120..=179 => (0.0, c, x),
            180..=239 => (0.0, x, c),
            240..=299 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        Self {
            r: ((r1 + m) * 255.0).round() as u8,
            g: ((g1 + m) * 255.0).round() as u8,
            b: ((b1 + m) * 255.0).round() as u8,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EffectKind {
    Static,
    PerKey,
    RainbowWave,
    SpiralRainbow,
    SpectrumCycle,
    Breathing,
    ColorWave,
    Visor,
    Rain,
    Gradient,
    Ambilight,
    ReactiveTyping,
    AudioVisualizer,
    Thermal,
    Off,
}

impl EffectKind {
    pub const ALL: &'static [Self] = &[
        Self::Static,
        Self::PerKey,
        Self::RainbowWave,
        Self::SpiralRainbow,
        Self::SpectrumCycle,
        Self::Breathing,
        Self::ColorWave,
        Self::Visor,
        Self::Rain,
        Self::Gradient,
        Self::Ambilight,
        Self::ReactiveTyping,
        Self::AudioVisualizer,
        Self::Thermal,
        Self::Off,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Static => "Statique",
            Self::PerKey => "Couleur par touche",
            Self::RainbowWave => "Vague arc-en-ciel",
            Self::SpiralRainbow => "Spirale arc-en-ciel",
            Self::SpectrumCycle => "Cycle de couleurs",
            Self::Breathing => "Respiration",
            Self::ColorWave => "Vague bicolore",
            Self::Visor => "Balayage",
            Self::Rain => "Pluie",
            Self::Gradient => "Dégradé",
            Self::Ambilight => "Couleurs de l'écran",
            Self::ReactiveTyping => "Onde à la frappe",
            Self::AudioVisualizer => "Rythme du son",
            Self::Thermal => "Température",
            Self::Off => "Éteint",
        }
    }

    /// Settings of [`RgbEffectConfig`] that change what this effect shows, so that an interface
    /// only offers those.
    pub fn params(self) -> EffectParams {
        let (primary, secondary, speed, reverse) = match self {
            Self::Static | Self::PerKey => (true, false, false, false),
            Self::RainbowWave | Self::SpiralRainbow => (false, false, true, true),
            Self::SpectrumCycle => (false, false, true, false),
            Self::Breathing | Self::Visor | Self::Rain | Self::ReactiveTyping => {
                (true, true, true, false)
            }
            Self::ColorWave => (true, true, true, true),
            Self::Gradient => (true, true, false, true),
            Self::AudioVisualizer => (true, true, false, false),
            Self::Ambilight | Self::Thermal | Self::Off => (false, false, false, false),
        };
        EffectParams {
            primary,
            secondary,
            speed,
            reverse,
            brightness: self != Self::Off,
            sideways: matches!(
                self,
                Self::RainbowWave
                    | Self::SpiralRainbow
                    | Self::ColorWave
                    | Self::Visor
                    | Self::Gradient
                    | Self::AudioVisualizer
            ),
        }
    }
}

/// Which settings an effect reacts to (see [`EffectKind::params`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct EffectParams {
    pub primary: bool,
    pub secondary: bool,
    pub speed: bool,
    pub reverse: bool,
    pub brightness: bool,
    /// Changes from left to right: a device can ask for it upright (see `EffectFlow`). Rain falls
    /// by itself; the screen and typing effects keep the real place of the device.
    pub sideways: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RgbEffectConfig {
    pub kind: EffectKind,
    pub primary: Rgb,
    pub secondary: Rgb,
    /// Speed multiplier (0.1 .. 5.0)
    pub speed: f32,
    /// Software brightness multiplier (0.0 .. 1.0)
    pub brightness: f32,
    /// Reverse wave direction
    pub reverse: bool,
    /// Per-key overrides keyed by W3C physical `key_code` (e.g. `"Escape"`, `"KeyQ"`).
    /// Legacy profiles stored integer LED indices as stringified integers; those are migrated on load.
    #[serde(default)]
    pub per_key: BTreeMap<String, Rgb>,
}

impl Default for RgbEffectConfig {
    fn default() -> Self {
        Self {
            kind: EffectKind::RainbowWave,
            primary: Rgb::CYAN,
            secondary: Rgb::new(255, 0, 140),
            speed: 1.0,
            brightness: 1.0,
            reverse: false,
            per_key: BTreeMap::new(),
        }
    }
}

impl RgbEffectConfig {
    /// Compute the RGB color for a key at normalized position (x in 0..1, y in 0..1)
    /// and LED index `led_idx` at elapsed time `t_sec`.
    pub fn sample(&self, led_idx: usize, norm_x: f32, norm_y: f32, t_sec: f64) -> Rgb {
        self.sample_led(led_idx, None, norm_x, norm_y, t_sec)
    }

    /// Compute the RGB color for a LED with optional W3C `key_code` (used by `PerKey`).
    pub fn sample_led(
        &self,
        _led_idx: usize,
        key_code: Option<&str>,
        norm_x: f32,
        norm_y: f32,
        t_sec: f64,
    ) -> Rgb {
        // Wrapped before it loses digits: an `f32` clock visibly stutters after a few days.
        let phase = |rate: f32, period: f64| {
            (t_sec * f64::from(rate) * f64::from(self.speed)).rem_euclid(period) as f32
        };
        const TURN: f64 = std::f64::consts::TAU;
        let base = match self.kind {
            EffectKind::Off => Rgb::BLACK,
            EffectKind::Static => self.primary,
            EffectKind::PerKey => key_code
                .and_then(|c| self.per_key.get(c))
                .copied()
                .unwrap_or(self.primary),
            EffectKind::RainbowWave => {
                let dir = if self.reverse { -1.0 } else { 1.0 };
                let hue = (norm_x * 360.0 - dir * phase(120.0, 360.0)).rem_euclid(360.0);
                Rgb::from_hsv(hue, 1.0, 1.0)
            }
            EffectKind::SpiralRainbow => {
                let dir = if self.reverse { -1.0 } else { 1.0 };
                let dx = norm_x - 0.5;
                let dy = (norm_y - 0.5) * 0.45;
                let angle = dy.atan2(dx).to_degrees();
                let dist = (dx * dx + dy * dy).sqrt();
                let hue = (angle + dist * 240.0 - dir * phase(140.0, 360.0)).rem_euclid(360.0);
                Rgb::from_hsv(hue, 1.0, 1.0)
            }
            EffectKind::SpectrumCycle => Rgb::from_hsv(phase(45.0, 360.0), 1.0, 1.0),
            EffectKind::Breathing => {
                let phase = phase(2.0, TURN).sin() * 0.5 + 0.5;
                self.primary
                    .lerp(self.secondary, phase)
                    .scale(0.15 + 0.85 * phase)
            }
            EffectKind::ColorWave => {
                let dir = if self.reverse { -1.0 } else { 1.0 };
                let wave =
                    ((norm_x * std::f32::consts::TAU) - dir * phase(3.0, TURN)).sin() * 0.5 + 0.5;
                self.primary.lerp(self.secondary, wave)
            }
            EffectKind::Visor => {
                let scan = phase(1.8, TURN).sin() * 0.5 + 0.5;
                let dist = (norm_x - scan).abs();
                let glow = (1.0 - dist * 5.0).clamp(0.0, 1.0);
                self.secondary.scale(0.15).lerp(self.primary, glow * glow)
            }
            EffectKind::Rain => {
                // Deterministic pseudo-random vertical drops per column
                let col_seed = ((norm_x * 23.0).floor() * 37.7 + 11.3).sin().abs();
                let drop_y = (phase(0.85, 1.0) + col_seed * 7.0).fract();
                let dy = (drop_y - norm_y).rem_euclid(1.0);
                let tail = (1.0 - dy * 3.2).clamp(0.0, 1.0);
                self.secondary.scale(0.10).lerp(self.primary, tail * tail)
            }
            EffectKind::Gradient => {
                let dir = if self.reverse { 1.0 - norm_x } else { norm_x };
                self.primary.lerp(self.secondary, dir)
            }
            EffectKind::Ambilight
            | EffectKind::ReactiveTyping
            | EffectKind::AudioVisualizer
            | EffectKind::Thermal => self.primary.scale(0.25),
        };

        base.scale(self.brightness)
    }

    /// Convert legacy numeric LED-index keys in `per_key` to W3C `key_code` keys.
    /// Returns `true` if any key was converted.
    pub fn migrate_per_key_codes<'a>(
        &mut self,
        mut mapper: impl FnMut(usize) -> Option<&'a str>,
    ) -> bool {
        let numeric_keys: Vec<(String, usize)> = self
            .per_key
            .keys()
            .filter_map(|k| {
                (!k.is_empty() && k.bytes().all(|b| b.is_ascii_digit()))
                    .then(|| k.parse::<usize>().ok().map(|idx| (k.clone(), idx)))
                    .flatten()
            })
            .collect();
        if numeric_keys.is_empty() {
            return false;
        }
        let mut changed = false;
        for (raw, idx) in numeric_keys {
            if let Some(code) = mapper(idx)
                && let Some(color) = self.per_key.remove(&raw)
            {
                self.per_key.entry(code.to_string()).or_insert(color);
                changed = true;
            }
        }
        changed
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlendMode {
    #[default]
    Normal,
    Add,
    Screen,
    Max,
}

/// Overlay RGB layer composited on top of the base software effect.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RgbLayer {
    #[serde(default = "default_layer_enabled")]
    pub enabled: bool,
    #[serde(default = "default_layer_opacity")]
    pub opacity: f32,
    #[serde(default)]
    pub blend: BlendMode,
    pub effect: RgbEffectConfig,
    /// Empty = all LEDs; non-empty = only LEDs whose `key_code` or zone id matches.
    #[serde(default)]
    pub key_filter: Vec<String>,
}

fn default_layer_enabled() -> bool {
    true
}

fn default_layer_opacity() -> f32 {
    1.0
}

impl Default for RgbLayer {
    fn default() -> Self {
        Self {
            enabled: true,
            opacity: 1.0,
            blend: BlendMode::Add,
            effect: RgbEffectConfig {
                kind: EffectKind::ReactiveTyping,
                ..RgbEffectConfig::default()
            },
            key_filter: Vec::new(),
        }
    }
}

/// Composite `top` over `base` using `mode` and `opacity` in `0.0..=1.0`.
pub fn blend_rgb(base: Rgb, top: Rgb, mode: BlendMode, opacity: f32) -> Rgb {
    let a = opacity.clamp(0.0, 1.0);
    if a <= 0.001 {
        return base;
    }
    let mixed = match mode {
        BlendMode::Normal => top,
        BlendMode::Add => Rgb::new(
            base.r.saturating_add(top.r),
            base.g.saturating_add(top.g),
            base.b.saturating_add(top.b),
        ),
        BlendMode::Screen => {
            let scr = |x: u8, y: u8| -> u8 {
                let xf = x as f32 / 255.0;
                let yf = y as f32 / 255.0;
                ((1.0 - (1.0 - xf) * (1.0 - yf)) * 255.0).round() as u8
            };
            Rgb::new(scr(base.r, top.r), scr(base.g, top.g), scr(base.b, top.b))
        }
        BlendMode::Max => Rgb::new(base.r.max(top.r), base.g.max(top.g), base.b.max(top.b)),
    };
    base.lerp(mixed, a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effects_stay_smooth_after_weeks_of_uptime() {
        let rainbow = RgbEffectConfig::default();
        let month = 30.0 * 86_400.0;
        let step = |from: f64| {
            let (a, b) = (
                rainbow.sample(0, 0.1, 0.5, from),
                rainbow.sample(0, 0.1, 0.5, from + 1.0 / 60.0),
            );
            a.r.abs_diff(b.r)
                .max(a.g.abs_diff(b.g))
                .max(a.b.abs_diff(b.b))
        };
        for i in 0..60 {
            let at = f64::from(i) / 60.0;
            // 2 degrees of hue per frame: 8 or 9 levels, at any age.
            assert!((7..=10).contains(&step(at)), "{}", step(at));
            assert!((7..=10).contains(&step(month + at)), "{}", step(month + at));
        }
    }

    #[test]
    fn effect_params_match_what_the_effect_shows() {
        // Live effects are drawn by the backend from the screen, the sound or the sensors.
        let live = [
            EffectKind::Ambilight,
            EffectKind::ReactiveTyping,
            EffectKind::AudioVisualizer,
            EffectKind::Thermal,
        ];
        let base = RgbEffectConfig {
            primary: Rgb::new(200, 40, 10),
            secondary: Rgb::new(10, 90, 220),
            ..Default::default()
        };
        let shows = |c: &RgbEffectConfig| -> Vec<Rgb> {
            (0..40)
                .flat_map(|i| {
                    let t = f64::from(i) * 0.37;
                    (0..12).map(move |x| (x as f32 / 11.0, t))
                })
                .map(|(x, t)| c.sample(0, x, 0.4, t))
                .collect()
        };
        for &kind in EffectKind::ALL.iter().filter(|k| !live.contains(k)) {
            let reference = RgbEffectConfig {
                kind,
                ..base.clone()
            };
            let changed = |edit: fn(&mut RgbEffectConfig)| {
                let mut c = reference.clone();
                edit(&mut c);
                shows(&c) != shows(&reference)
            };
            let p = kind.params();
            assert_eq!(p.primary, changed(|c| c.primary = Rgb::WHITE), "{kind:?}");
            assert_eq!(
                p.secondary,
                changed(|c| c.secondary = Rgb::WHITE),
                "{kind:?}"
            );
            assert_eq!(p.speed, changed(|c| c.speed = 2.3), "{kind:?}");
            assert_eq!(p.reverse, changed(|c| c.reverse = true), "{kind:?}");
            assert_eq!(p.brightness, changed(|c| c.brightness = 0.3), "{kind:?}");
        }
    }

    #[test]
    fn from_hex_parses_valid_colors() {
        assert_eq!(Rgb::from_hex("#00D2FF"), Some(Rgb::new(0, 0xD2, 0xFF)));
        assert_eq!(Rgb::from_hex(" ff1848 "), Some(Rgb::new(0xFF, 0x18, 0x48)));
    }

    #[test]
    fn from_hex_rejects_invalid_and_non_ascii_without_panicking() {
        assert_eq!(Rgb::from_hex("#12345"), None);
        assert_eq!(Rgb::from_hex("zzzzzz"), None);
        // 6 bytes but 5 chars: used to panic on a char boundary
        assert_eq!(Rgb::from_hex("aé123"), None);
        assert_eq!(Rgb::from_hex("éééé"), None);
    }

    #[test]
    fn hex_round_trip() {
        let c = Rgb::new(12, 200, 7);
        assert_eq!(Rgb::from_hex(&c.to_hex()), Some(c));
    }

    #[test]
    fn blend_modes_composite_correctly() {
        let base = Rgb::new(100, 50, 20);
        let top = Rgb::new(200, 220, 10);
        assert_eq!(
            blend_rgb(base, top, BlendMode::Add, 1.0),
            Rgb::new(255, 255, 30)
        );
        assert_eq!(
            blend_rgb(base, top, BlendMode::Max, 1.0),
            Rgb::new(200, 220, 20)
        );
        assert_eq!(blend_rgb(base, top, BlendMode::Normal, 0.0), base);
        assert_eq!(blend_rgb(base, top, BlendMode::Normal, 1.0), top);
        let scr = blend_rgb(Rgb::BLACK, top, BlendMode::Screen, 1.0);
        assert_eq!(scr, top);
    }
}
