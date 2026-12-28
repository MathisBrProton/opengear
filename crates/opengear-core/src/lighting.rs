//! Lighting capability of a device, shared by every vendor.
//!
//! A device with LEDs describes them as **zones** of positioned LEDs (a key, a mouse logo, an ARGB
//! strip, a RAM stick…) and may offer **hardware effects** (run by the device itself, kept when
//! OpenGear is closed). Software effects are computed by OpenGear for every LED from its position
//! on a shared *desk canvas*, so one wave really crosses keyboard → mouse → case.
//!
//! The model follows the usual zone / mode structure of RGB hardware (single LED, linear strip,
//! matrix; modes with speed, direction, brightness and colour parameters), so native drivers and
//! bridges to other tools map onto it directly.

use crate::color::{EffectKind, Rgb, RgbEffectConfig};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// One LED, positioned in the device's own space (`0.0..=1.0` on both axes, origin top-left).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Led {
    pub name: String,
    pub x: f32,
    pub y: f32,
    /// Physical key (W3C `KeyboardEvent.code`) for keyboard LEDs, so per-key colours follow the
    /// key whatever the keyboard.
    pub key_code: Option<String>,
}

impl Led {
    pub fn at(name: impl Into<String>, x: f32, y: f32) -> Self {
        Self {
            name: name.into(),
            x: x.clamp(0.0, 1.0),
            y: y.clamp(0.0, 1.0),
            key_code: None,
        }
    }

    pub fn key(mut self, code: impl Into<String>) -> Self {
        self.key_code = Some(code.into());
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ZoneKind {
    /// One colour for the whole zone (logo, single-colour backlight).
    Single,
    /// LEDs in a line (strip, fan ring, RAM stick).
    Linear,
    /// LEDs on a grid (keyboard, mouse pad).
    Matrix,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Zone {
    pub id: String,
    pub name: String,
    pub kind: ZoneKind,
    pub leds: Vec<Led>,
    /// `(min, max)` LED count for zones whose length the user sets (ARGB headers).
    pub resizable: Option<(u16, u16)>,
}

impl Zone {
    /// A linear zone of `count` LEDs spread from left to right along `y`.
    pub fn linear(id: &str, name: &str, count: usize, y: f32) -> Self {
        let leds = (0..count)
            .map(|i| {
                let x = if count <= 1 {
                    0.5
                } else {
                    i as f32 / (count - 1) as f32
                };
                Led::at(format!("{name} {}", i + 1), x, y)
            })
            .collect();
        Self {
            id: id.into(),
            name: name.into(),
            kind: ZoneKind::Linear,
            leds,
            resizable: None,
        }
    }

    /// An upright strip of `count` LEDs at `x`, from top to bottom.
    pub fn column(id: &str, name: &str, count: usize, x: f32) -> Self {
        let mut zone = Self::linear(id, name, count, 0.0);
        for led in &mut zone.leds {
            (led.x, led.y) = (x.clamp(0.0, 1.0), led.x);
        }
        zone
    }

    /// A single-colour zone centred on `(x, y)`.
    pub fn single(id: &str, name: &str, x: f32, y: f32) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            kind: ZoneKind::Single,
            leds: vec![Led::at(name, x, y)],
            resizable: None,
        }
    }
}

/// Parameters a hardware effect accepts.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct EffectParams {
    /// `(min, max)` number of user colours (`(0, 0)` = the effect picks its own colours).
    pub colors: (u8, u8),
    /// `(min, max)` speed in the device's own units (higher = faster), if adjustable.
    pub speed: Option<(u8, u8)>,
    /// `(min, max)` brightness, if adjustable.
    pub brightness: Option<(u8, u8)>,
    /// Direction can be reversed.
    pub direction: bool,
    /// Can be stored in the device memory (survives power cycles / OpenGear closed).
    pub savable: bool,
}

/// An effect the device runs by itself.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HardwareEffect {
    pub id: String,
    pub label: String,
    pub params: EffectParams,
    /// Zones it can be applied to individually; empty = whole device only.
    pub zones: Vec<String>,
}

/// A hardware effect request, as chosen by the user.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectRequest {
    pub effect: String,
    /// `None` = whole device.
    pub zone: Option<String>,
    #[serde(default)]
    pub colors: Vec<Rgb>,
    pub speed: Option<u8>,
    pub brightness: Option<u8>,
    #[serde(default)]
    pub reverse: bool,
    #[serde(default)]
    pub save: bool,
}

impl HardwareEffect {
    /// Check a request against this effect and clamp its values. Drivers only receive validated
    /// requests.
    pub fn validate(&self, req: &EffectRequest) -> Result<EffectRequest> {
        if req.effect != self.id {
            bail!("Effet « {} » attendu, « {} » reçu", self.id, req.effect);
        }
        if let Some(zone) = &req.zone
            && !self.zones.iter().any(|z| z == zone)
        {
            bail!(
                "L'effet « {} » ne s'applique pas à la zone « {zone} »",
                self.label
            );
        }
        let (min, max) = self.params.colors;
        let n = req.colors.len();
        if n < min as usize || n > max as usize {
            bail!(
                "L'effet « {} » attend {min} à {max} couleur(s), {n} reçue(s)",
                self.label
            );
        }
        if req.save && !self.params.savable {
            bail!(
                "L'effet « {} » ne peut pas être enregistré dans l'appareil",
                self.label
            );
        }
        let clamp = |v: Option<u8>, range: Option<(u8, u8)>| match (v, range) {
            (Some(v), Some((lo, hi))) => Some(v.clamp(lo, hi)),
            (None, Some((lo, hi))) => Some(lo + (hi - lo) / 2),
            _ => None,
        };
        Ok(EffectRequest {
            effect: self.id.clone(),
            zone: req.zone.clone(),
            colors: req.colors.clone(),
            speed: clamp(req.speed, self.params.speed),
            brightness: clamp(req.brightness, self.params.brightness),
            reverse: req.reverse && self.params.direction,
            save: req.save,
        })
    }
}

/// A device's lighting, driven either by software frames or by its own hardware effects.
pub trait Lighting {
    /// Zones in a stable order; the LEDs of all zones, in order, form a frame.
    fn zones(&self) -> Vec<Zone>;

    /// Hardware effects the device can run on its own.
    fn hardware_effects(&self) -> Vec<HardwareEffect> {
        Vec::new()
    }

    /// Show one colour per LED (all zones, in [`Lighting::zones`] order). Called up to
    /// [`Lighting::max_fps`] times per second while a software effect runs.
    fn set_frame(&mut self, colors: &[Rgb]) -> Result<()>;

    /// Run a hardware effect (request already validated).
    fn apply_hardware_effect(&mut self, req: &EffectRequest) -> Result<()> {
        bail!("Effet matériel « {} » non pris en charge", req.effect)
    }

    /// Give control back to the device's own lighting (OpenGear stops streaming frames).
    fn release(&mut self) -> Result<()> {
        Ok(())
    }

    /// Open the fast way to stream frames, used by the lighting thread while the device keeps
    /// answering the rest of the app; `None` = frames go through [`Lighting::set_frame`].
    /// Whoever holds the sink drops it before asking the device anything else about its lights.
    fn open_sink(&mut self) -> Result<Option<Box<dyn FrameSink>>> {
        Ok(None)
    }

    /// Highest useful frame rate (slow buses such as SMBus need fewer frames).
    fn max_fps(&self) -> u8 {
        30
    }

    /// Resize a zone whose `resizable` range is `Some((min, max))`.
    fn resize_zone(&mut self, zone_id: &str, led_count: u16) -> Result<()> {
        let _ = (zone_id, led_count);
        bail!("Cette zone ne peut pas être redimensionnée")
    }
}

/// Streams frames to one device from its own thread (see [`Lighting::open_sink`]).
pub trait FrameSink: Send {
    /// Show one colour per LED, in [`Lighting::zones`] order. Returns how long to leave the
    /// device alone before the next frame.
    fn show(&mut self, colors: &[Rgb]) -> Result<Duration>;

    /// The device may not show the last frame: send the next one in full.
    fn forget(&mut self) {}
}

/// Optional per-device or per-zone lighting override stored in a profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum LightingOverride {
    /// Follow the profile's global software effect.
    Global,
    /// Run a custom software effect on this device or zone.
    Software { effect: RgbEffectConfig },
    /// Run one of the device's built-in hardware effects.
    Hardware { request: EffectRequest },
    /// Turn this device or zone off.
    Off,
}

fn default_true() -> bool {
    true
}

/// Per-device lighting configuration stored inside a profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceLightingConfig {
    /// Whether OpenGear's lighting engine manages this device (default `true`).
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Optional override for the whole device (`None` = follow profile global effect).
    #[serde(default)]
    pub mode: Option<LightingOverride>,
    /// Optional overrides per zone ID.
    #[serde(default)]
    pub zones: std::collections::BTreeMap<String, LightingOverride>,
    /// Custom LED counts for resizable zones (`zone.id` -> LED count).
    #[serde(default)]
    pub zone_led_counts: std::collections::BTreeMap<String, u16>,
    /// Last whole-device hardware effect applied or flashed, restored when releasing software sync.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_hardware: Option<EffectRequest>,
    /// Last per-zone hardware effects applied or flashed, restored when releasing software sync.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub last_zone_hardware: std::collections::BTreeMap<String, EffectRequest>,
}

impl Default for DeviceLightingConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: None,
            zones: std::collections::BTreeMap::new(),
            zone_led_counts: std::collections::BTreeMap::new(),
            last_hardware: None,
            last_zone_hardware: std::collections::BTreeMap::new(),
        }
    }
}

/// Which way the effects that run sideways cross a device.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectFlow {
    /// Along the LEDs: upwards on an upright strip (RAM stick), across the desk otherwise.
    #[default]
    Auto,
    /// Across the desk, in step with the other devices.
    Across,
    /// The whole effect from the bottom to the top of the device.
    Up,
    /// The whole effect from the top to the bottom of the device.
    Down,
}

/// Where a device sits on the shared desk canvas (`0.0..=1.0` on both axes), with optional
/// clockwise rotation in degrees around the device's centre.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub rotation_deg: f32,
    #[serde(default)]
    pub flow: EffectFlow,
}

impl Default for Placement {
    /// The whole canvas: every device sees the full effect.
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
            rotation_deg: 0.0,
            flow: EffectFlow::Auto,
        }
    }
}

impl Placement {
    /// Position of a LED inside the device once rotated.
    fn turned(&self, led: &Led) -> (f32, f32) {
        if self.rotation_deg.abs() > 0.01 {
            let rad = self.rotation_deg.to_radians();
            let (s, c) = rad.sin_cos();
            let dx = led.x - 0.5;
            let dy = led.y - 0.5;
            (0.5 + dx * c - dy * s, 0.5 + dx * s + dy * c)
        } else {
            (led.x, led.y)
        }
    }

    /// Canvas position of a LED of a device placed here (including optional rotation).
    pub fn map(&self, led: &Led) -> (f32, f32) {
        let (lx, ly) = self.turned(led);
        (
            (self.x + lx * self.width).clamp(0.0, 1.0),
            (self.y + ly * self.height).clamp(0.0, 1.0),
        )
    }

    /// Where each LED of `zone` reads an effect of this kind. The UI preview follows the same rule
    /// (`effectPositions` in `rgb-preview.js`).
    pub fn effect_positions(&self, zone: &Zone, kind: EffectKind) -> Vec<(f32, f32)> {
        let upright = self.is_upright(zone);
        let flow = match self.flow {
            _ if !kind.params().sideways => EffectFlow::Across,
            EffectFlow::Auto if upright => EffectFlow::Up,
            flow => flow,
        };
        zone.leds
            .iter()
            .map(|led| {
                let (x, y) = self.turned(led);
                let y = y.clamp(0.0, 1.0);
                // Strips side by side show the same thing: neither is "higher" in the effect.
                let x = if upright { 0.5 } else { x.clamp(0.0, 1.0) };
                match flow {
                    EffectFlow::Up => (1.0 - y, x),
                    EffectFlow::Down => (y, x),
                    EffectFlow::Auto | EffectFlow::Across => self.map(led),
                }
            })
            .collect()
    }

    /// A single column of LEDs: an effect that runs sideways would give them all one colour.
    fn is_upright(&self, zone: &Zone) -> bool {
        let Some((x0, y0)) = zone.leds.first().map(|l| self.turned(l)) else {
            return false;
        };
        let all = |f: fn((f32, f32)) -> f32, first: f32| {
            zone.leds
                .iter()
                .all(|l| (f(self.turned(l)) - first).abs() < 1e-3)
        };
        all(|p| p.0, x0) && !all(|p| p.1, y0)
    }
}

/// Compute one software frame for a device: each LED takes the effect colour at its canvas
/// position. `led_index` counts LEDs across zones (used by per-LED effects).
pub fn render_frame(
    zones: &[Zone],
    placement: &Placement,
    effect: &RgbEffectConfig,
    t_sec: f64,
) -> Vec<Rgb> {
    zones
        .iter()
        .flat_map(|z| {
            z.leds
                .iter()
                .zip(placement.effect_positions(z, effect.kind))
        })
        .enumerate()
        .map(|(i, (led, (x, y)))| effect.sample_led(i, led.key_code.as_deref(), x, y, t_sec))
        .collect()
}

/// Number of LEDs in a frame for these zones.
pub fn frame_len(zones: &[Zone]) -> usize {
    zones.iter().map(|z| z.leds.len()).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wave() -> HardwareEffect {
        HardwareEffect {
            id: "wave".into(),
            label: "Vague".into(),
            params: EffectParams {
                colors: (0, 2),
                speed: Some((1, 5)),
                brightness: None,
                direction: true,
                savable: true,
            },
            zones: vec!["logo".into()],
        }
    }

    fn req() -> EffectRequest {
        EffectRequest {
            effect: "wave".into(),
            zone: None,
            colors: vec![Rgb::new(255, 0, 0)],
            speed: Some(9),
            brightness: Some(50),
            reverse: true,
            save: true,
        }
    }

    #[test]
    fn hardware_requests_are_validated_and_clamped() {
        let ok = wave().validate(&req()).unwrap();
        assert_eq!(ok.speed, Some(5));
        assert_eq!(
            ok.brightness, None,
            "brightness not adjustable on this effect"
        );
        assert!(ok.reverse && ok.save);

        let mut r = req();
        r.colors = vec![Rgb::BLACK; 3];
        assert!(wave().validate(&r).is_err(), "too many colours");
        r = req();
        r.zone = Some("keys".into());
        assert!(wave().validate(&r).is_err(), "zone not supported");
        r = req();
        r.effect = "static".into();
        assert!(wave().validate(&r).is_err());

        let mut fixed = wave();
        fixed.params.savable = false;
        fixed.params.direction = false;
        assert!(fixed.validate(&req()).is_err(), "cannot save");
        let mut r = req();
        r.save = false;
        r.speed = None;
        let ok = fixed.validate(&r).unwrap();
        assert!(!ok.reverse);
        assert_eq!(ok.speed, Some(3), "default speed = middle of the range");
    }

    #[test]
    fn frames_follow_led_positions_on_the_canvas() {
        let zones = vec![
            Zone::linear("strip", "Bande", 5, 0.5),
            Zone::single("logo", "Logo", 0.5, 0.5),
        ];
        assert_eq!(frame_len(&zones), 6);
        assert_eq!(zones[0].leds[0].x, 0.0);
        assert_eq!(zones[0].leds[4].x, 1.0);

        let mut effect = RgbEffectConfig {
            kind: EffectKind::Static,
            primary: Rgb::new(10, 20, 30),
            ..Default::default()
        };
        let frame = render_frame(&zones, &Placement::default(), &effect, 0.0);
        assert_eq!(frame.len(), 6);
        assert!(frame.iter().all(|c| *c == frame[0]));

        // A device on the right half of the desk sees the right half of a horizontal effect.
        effect.kind = EffectKind::RainbowWave;
        let right = Placement {
            x: 0.5,
            width: 0.5,
            ..Default::default()
        };
        let led = Led::at("a", 0.0, 0.0);
        assert_eq!(right.map(&led), (0.5, 0.0));
        assert_eq!(right.map(&Led::at("b", 1.0, 1.0)), (1.0, 1.0));

        let rotated = Placement {
            rotation_deg: 90.0,
            ..Default::default()
        };
        let (rx, ry) = rotated.map(&Led::at("r", 1.0, 0.5));
        assert!((rx - 0.5).abs() < 1e-4 && (ry - 1.0).abs() < 1e-4);
    }

    #[test]
    fn an_upright_strip_shows_the_whole_effect_along_its_length() {
        let stick = Zone::column("s", "Stick", 5, 0.25);
        let small = Placement {
            x: 0.87,
            y: 0.07,
            width: 0.08,
            height: 0.2,
            ..Default::default()
        };
        let along = |p: &Placement, zone: &Zone, kind| -> Vec<f32> {
            let at = p.effect_positions(zone, kind);
            at.into_iter().map(|(x, _)| x).collect()
        };
        let wave = EffectKind::RainbowWave;
        assert_eq!(along(&small, &stick, wave), [1.0, 0.75, 0.5, 0.25, 0.0]);
        let down = Placement {
            flow: EffectFlow::Down,
            ..small
        };
        assert_eq!(along(&down, &stick, wave), [0.0, 0.25, 0.5, 0.75, 1.0]);

        // Across the desk, a stick is one point; rain already falls: it keeps the real place.
        let across = Placement {
            flow: EffectFlow::Across,
            ..small
        };
        let one = along(&across, &stick, wave);
        assert!(one.iter().all(|x| (x - 0.89).abs() < 1e-4), "{one:?}");
        assert_eq!(along(&down, &stick, EffectKind::Rain), one);

        // A flat strip still follows the desk, until it is turned upright.
        let flat = Zone::linear("f", "Flat", 3, 0.5);
        assert_eq!(along(&Placement::default(), &flat, wave), [0.0, 0.5, 1.0]);
        let turned = Placement {
            rotation_deg: 90.0,
            ..Default::default()
        };
        let x = along(&turned, &flat, wave);
        assert!((x[0] - 1.0).abs() < 1e-4 && x[2].abs() < 1e-4, "{x:?}");
    }

    #[test]
    fn per_key_frames_match_by_key_code() {
        let zones = vec![Zone {
            id: "keys".into(),
            name: "Keys".into(),
            kind: ZoneKind::Matrix,
            leds: vec![
                Led::at("Esc", 0.0, 0.0).key("Escape"),
                Led::at("Q", 0.2, 0.3).key("KeyQ"),
                Led::at("Logo", 0.5, 0.0),
            ],
            resizable: None,
        }];
        let mut effect = RgbEffectConfig {
            kind: EffectKind::PerKey,
            primary: Rgb::new(10, 10, 10),
            brightness: 1.0,
            ..Default::default()
        };
        effect.per_key.insert("Escape".into(), Rgb::RED);
        effect.per_key.insert("KeyQ".into(), Rgb::CYAN);
        let frame = render_frame(&zones, &Placement::default(), &effect, 0.0);
        assert_eq!(frame, vec![Rgb::RED, Rgb::CYAN, Rgb::new(10, 10, 10)]);
    }
}
