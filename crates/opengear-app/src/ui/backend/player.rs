//! Plays the software effects: one thread per device, each at the pace of its own bus.
//!
//! Every frame is computed right before it is sent, for the moment the device will show it:
//! devices of very different speeds stay in step, and none waits for another or for the rest of
//! the app. A still scene costs nothing: its thread sleeps until the next change.

use crate::audio_ext::{AudioSpectrum, read_audio_spectrum};
use crate::system_ext::{AmbilightFrame, sample_ambilight_screen};
use opengear_core::lighting::{
    DeviceLightingConfig, FrameSink, LightingOverride, Placement, Zone, frame_len, render_frame,
};
use opengear_core::{EffectKind, KeyboardProfile, Rgb, RgbEffectConfig, RgbLayer, blend_rgb};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tracing::{info, warn};

/// How long a change of effect takes to blend in.
const FADE: Duration = Duration::from_millis(160);
/// Time before the first frame of a device is sent a second time: some controllers drop what
/// comes right after they leave their own effect.
const CONFIRM_AFTER: Duration = Duration::from_millis(35);
/// Pause after two failed frames in a row, doubled each time up to 32 times as long. A single
/// failure is a hiccup of the bus: the next frame comes at its usual time.
const RETRY_AFTER: Duration = Duration::from_millis(500);
/// Rhythm of the screen captures.
const SCREEN_EVERY: Duration = Duration::from_millis(35);
/// Up to this long, a pause is timed to a fraction of a millisecond, but cannot be cut short.
const EXACT_PAUSE: Duration = Duration::from_millis(60);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What one device shows: everything needed to compute its colours at any moment.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Scene {
    effect: RgbEffectConfig,
    layers: Vec<RgbLayer>,
    config: DeviceLightingConfig,
    placement: Placement,
    pub zones: Vec<Zone>,
    /// Colour of the temperature effect, black when nothing uses it.
    thermal: Rgb,
    /// Centre of each key, for the typing effect; empty when nothing uses it.
    keys: Arc<Vec<(String, (f32, f32))>>,
}

impl Scene {
    /// `None` when no part of the device is lit by OpenGear.
    pub(crate) fn new(
        profile: &KeyboardProfile,
        config: DeviceLightingConfig,
        zones: Vec<Zone>,
        placement: Placement,
    ) -> Option<Self> {
        let by_itself = |ov: &LightingOverride| matches!(ov, LightingOverride::Hardware { .. });
        let whole = config.mode.as_ref().is_some_and(by_itself);
        if !config.enabled || (whole && config.zones.values().all(by_itself)) {
            return None;
        }
        Some(Self {
            effect: profile.rgb.clone(),
            layers: (profile.rgb_layers.iter())
                .filter(|l| l.enabled && l.opacity > 0.0)
                .cloned()
                .collect(),
            config,
            placement,
            zones,
            thermal: Rgb::BLACK,
            keys: Arc::default(),
        })
    }

    pub(crate) fn uses(&self, kind: EffectKind) -> bool {
        self.any_effect(|k| k == kind)
    }

    /// Changes by itself as time passes.
    pub(crate) fn animated(&self) -> bool {
        self.any_effect(|k| {
            !matches!(
                k,
                EffectKind::Static
                    | EffectKind::PerKey
                    | EffectKind::Gradient
                    | EffectKind::Off
                    | EffectKind::Thermal
            )
        })
    }

    fn any_effect(&self, test: impl Fn(EffectKind) -> bool) -> bool {
        self.zones.iter().any(|zone| match self.mode_of(zone) {
            LightingOverride::Global => {
                test(self.effect.kind) || self.layers.iter().any(|l| test(l.effect.kind))
            }
            LightingOverride::Software { effect } => test(effect.kind),
            LightingOverride::Hardware { .. } | LightingOverride::Off => false,
        })
    }

    fn mode_of(&self, zone: &Zone) -> &LightingOverride {
        self.config
            .zones
            .get(&zone.id)
            .or(self.config.mode.as_ref())
            .unwrap_or(&LightingOverride::Global)
    }

    /// Give the effects that need them the temperature colour and the place of the keys.
    pub(crate) fn feed(&mut self, thermal: Rgb, keys: &Arc<Vec<(String, (f32, f32))>>) {
        if self.uses(EffectKind::Thermal) {
            self.thermal = thermal;
        }
        if self.uses(EffectKind::ReactiveTyping) {
            self.keys = Arc::clone(keys);
        }
    }

    /// The colours `t` seconds after the app started.
    pub(crate) fn render(&self, t: f64, inputs: &LiveInputs) -> Vec<Rgb> {
        let live = Live {
            t,
            ripples: if self.uses(EffectKind::ReactiveTyping) {
                self.ripples()
            } else {
                Vec::new()
            },
            screen: if self.uses(EffectKind::Ambilight) {
                inputs.screen()
            } else {
                None
            },
            audio: inputs.audio(),
        };
        let mut frame = Vec::with_capacity(frame_len(&self.zones));
        for zone in &self.zones {
            match self.mode_of(zone) {
                LightingOverride::Off => {
                    frame.extend(std::iter::repeat_n(Rgb::BLACK, zone.leds.len()));
                }
                LightingOverride::Hardware { request } => {
                    // Keep the colour of the hardware effect on mixed devices, not black.
                    let off = request.effect.eq_ignore_ascii_case("Off")
                        || request.effect.ends_with(":Off");
                    let fill = match request.colors.first() {
                        _ if off => Rgb::BLACK,
                        Some(&color) => color,
                        None => Rgb::CYAN,
                    };
                    frame.extend(std::iter::repeat_n(fill, zone.leds.len()));
                }
                LightingOverride::Software { effect } => {
                    frame.extend(self.render_zone(effect, zone, &live));
                }
                LightingOverride::Global => {
                    let mut colors = self.render_zone(&self.effect, zone, &live);
                    for layer in &self.layers {
                        let over = self.render_zone(&layer.effect, zone, &live);
                        for ((color, over), led) in colors.iter_mut().zip(over).zip(&zone.leds) {
                            let covered = layer.key_filter.is_empty()
                                || (led.key_code.as_ref())
                                    .is_some_and(|code| layer.key_filter.contains(code));
                            if covered {
                                *color = blend_rgb(*color, over, layer.blend, layer.opacity);
                            }
                        }
                    }
                    frame.extend(colors);
                }
            }
        }
        frame
    }

    fn ripples(&self) -> Vec<(f32, f32, f32)> {
        opengear_input::recent_key_ripples(1.1)
            .into_iter()
            .filter_map(|(name, age)| {
                let (_, (x, y)) = self
                    .keys
                    .iter()
                    .find(|(id, _)| id.eq_ignore_ascii_case(name))?;
                Some((*x, *y, age))
            })
            .collect()
    }

    fn render_zone(&self, effect: &RgbEffectConfig, zone: &Zone, live: &Live) -> Vec<Rgb> {
        let at = || {
            self.placement
                .effect_positions(zone, effect.kind)
                .into_iter()
        };
        let br = effect.brightness;
        match effect.kind {
            EffectKind::Ambilight => at()
                .map(|(nx, ny)| {
                    let screen = live.screen.as_ref().map(|s| s.sample_uv(nx, ny));
                    screen.unwrap_or(effect.primary).scale(br)
                })
                .collect(),
            EffectKind::ReactiveTyping => {
                let bg = effect.secondary.scale(0.14);
                at().map(|(nx, ny)| {
                    let mut intensity = 0.0f32;
                    for &(cx, cy, age) in &live.ripples {
                        let dx = nx - cx;
                        let dy = (ny - cy) * 0.45;
                        let dist = (dx * dx + dy * dy).sqrt();
                        let radius = age * 0.95 * effect.speed;
                        let ring = (1.0 - (dist - radius).abs() * 9.0).clamp(0.0, 1.0);
                        let fade = (1.0 - age / 1.1).clamp(0.0, 1.0);
                        intensity = intensity.max(ring * fade);
                    }
                    bg.lerp(effect.primary, intensity).scale(br)
                })
                .collect()
            }
            EffectKind::AudioVisualizer => {
                let (c1, c2) = (effect.primary, effect.secondary);
                let bands = live.audio.bands;
                at().map(|(nx, ny)| {
                    // Interpolate the 8 logarithmic FFT bands across horizontal position [0..1].
                    let pos = nx.clamp(0.0, 1.0) * 7.0;
                    let idx0 = (pos.floor() as usize).min(7);
                    let idx1 = (idx0 + 1).min(7);
                    let frac = pos - (idx0 as f32);
                    let level = (bands[idx0] * (1.0 - frac) + bands[idx1] * frac).clamp(0.0, 1.0);
                    let height_fill = 1.0 - ny.clamp(0.0, 1.0);
                    let bar = ((level * 1.1 - height_fill) * 5.0 + level * 0.4).clamp(0.0, 1.0);
                    let peak = c1.lerp(c2, nx * 0.65 + (1.0 - ny) * 0.35);
                    c2.scale(0.07).lerp(peak, bar).scale(br)
                })
                .collect()
            }
            EffectKind::Thermal => vec![self.thermal.scale(br); zone.leds.len()],
            _ => render_frame(std::slice::from_ref(zone), &self.placement, effect, live.t),
        }
    }
}

/// What moves during one frame.
struct Live {
    t: f64,
    ripples: Vec<(f32, f32, f32)>,
    screen: Option<AmbilightFrame>,
    audio: AudioSpectrum,
}

/// Screen and sound, followed on their own thread while an effect needs them.
#[derive(Default)]
pub(crate) struct LiveInputs(Mutex<Captured>);

#[derive(Default)]
struct Captured {
    /// The last two captures and the time of the last one: frames come more often than captures.
    screen: Option<(AmbilightFrame, AmbilightFrame, Instant)>,
    audio: AudioSpectrum,
    /// `(screen, sound)` wanted.
    wanted: (bool, bool),
    running: bool,
}

impl LiveInputs {
    /// Say what the effects need from now on.
    pub(crate) fn want(self: &Arc<Self>, screen: bool, sound: bool) {
        let mut st = lock(&self.0);
        st.wanted = (screen, sound);
        if !screen {
            st.screen = None;
        }
        if (screen || sound) && !st.running {
            let inputs = Arc::clone(self);
            st.running = std::thread::Builder::new()
                .name("light-inputs".into())
                .spawn(move || inputs.follow())
                .is_ok();
        }
    }

    fn follow(&self) {
        let mut due = Instant::now();
        let mut last_screen: Option<Instant> = None;
        loop {
            let previous = {
                let mut st = lock(&self.0);
                if st.wanted == (false, false) {
                    st.running = false;
                    return;
                }
                let late = last_screen.is_none_or(|at| at.elapsed() >= SCREEN_EVERY);
                (st.wanted.0 && late).then(|| st.screen.as_ref().map(|(_, last, _)| last.clone()))
            };
            if let Some(previous) = previous {
                last_screen = Some(Instant::now());
                if let Some(now) = sample_ambilight_screen(previous.as_ref()) {
                    let from = previous.unwrap_or_else(|| now.clone());
                    lock(&self.0).screen = Some((from, now, Instant::now()));
                }
            }
            if lock(&self.0).wanted.1 {
                let audio = read_audio_spectrum();
                lock(&self.0).audio = audio;
            }
            due = pause_until(due + Duration::from_millis(16));
        }
    }

    fn screen(&self) -> Option<AmbilightFrame> {
        let st = lock(&self.0);
        let (from, to, at) = st.screen.as_ref()?;
        let along = (at.elapsed().as_secs_f32() / SCREEN_EVERY.as_secs_f32()).min(1.0);
        let pixels = from.pixels.iter().zip(&to.pixels);
        Some(AmbilightFrame {
            pixels: pixels.map(|(a, b)| a.lerp(*b, along)).collect(),
            ..*to
        })
    }

    fn audio(&self) -> AudioSpectrum {
        lock(&self.0).audio
    }
}

/// Sleep until `due`, or not at all when it is already past. Returns the time the next step
/// counts from: a late frame does not make the following ones hurry.
fn pause_until(due: Instant) -> Instant {
    let now = Instant::now();
    if due > now {
        std::thread::sleep(due - now);
        due
    } else {
        now
    }
}

struct Program {
    scene: Arc<Scene>,
    /// Goes up with every scene.
    version: u64,
    closed: bool,
}

struct Shared {
    program: Mutex<Program>,
    changed: Condvar,
}

/// The lighting thread of one device. Dropping it stops the thread: no frame is sent afterwards.
pub(crate) struct Player {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Player {
    /// `started` is the time origin of the effects, `max_fps` the best rate worth asking for.
    pub(crate) fn start(
        name: String,
        sink: Box<dyn FrameSink>,
        scene: Scene,
        max_fps: u8,
        started: Instant,
        inputs: Arc<LiveInputs>,
    ) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            program: Mutex::new(Program {
                scene: Arc::new(scene),
                version: 1,
                closed: false,
            }),
            changed: Condvar::new(),
        });
        let period = Duration::from_secs(1) / u32::from(max_fps.max(1));
        let show = Show {
            shared: Arc::clone(&shared),
            sink,
            period,
            started,
            inputs,
        };
        let thread = std::thread::Builder::new()
            .name("lighting".into())
            .spawn(move || show.run(&name))?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    /// Ask the thread to stop, without waiting for it.
    pub(crate) fn close(&self) {
        lock(&self.shared.program).closed = true;
        self.shared.changed.notify_one();
    }

    /// Show `scene` from now on.
    pub(crate) fn play(&self, scene: Scene) {
        let mut program = lock(&self.shared.program);
        if *program.scene != scene {
            program.scene = Arc::new(scene);
            program.version += 1;
            self.shared.changed.notify_one();
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.close();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Show {
    shared: Arc<Shared>,
    sink: Box<dyn FrameSink>,
    period: Duration,
    started: Instant,
    inputs: Arc<LiveInputs>,
}

impl Show {
    fn run(mut self, name: &str) {
        let mut shown: Vec<Rgb> = Vec::new();
        let mut version = 0;
        // Colours to blend from after a change of scene.
        let mut fade: Option<(Vec<Rgb>, Instant)> = None;
        // Time a frame takes to reach the LEDs.
        let mut lag = Duration::ZERO;
        // Time it then stays there, until the next one.
        let mut hold = self.period;
        let mut confirm: Option<Instant> = None;
        let mut first = true;
        let mut failures = 0u32;
        let mut due = Instant::now();
        let mut pace = Pace::default();

        loop {
            let scene = {
                let mut program = lock(&self.shared.program);
                let idle = shown.len() == frame_len(&program.scene.zones)
                    && !program.scene.animated()
                    && fade.is_none()
                    && confirm.is_none();
                if idle {
                    let still = |p: &mut Program| p.version == version && !p.closed;
                    program = (self.shared.changed.wait_while(program, still))
                        .unwrap_or_else(|e| e.into_inner());
                    due = Instant::now();
                }
                if program.closed {
                    return;
                }
                if program.version != version {
                    version = program.version;
                    if shown.len() == frame_len(&program.scene.zones) {
                        fade = Some((shown.clone(), Instant::now()));
                    }
                    pace = Pace::default();
                }
                Arc::clone(&program.scene)
            };
            if confirm.is_some_and(|at| Instant::now() >= at) {
                confirm = None;
                self.sink.forget();
                shown.clear();
            }

            // Right in the middle of its stay: a slow device is neither ahead nor behind a fast one.
            let at = self.started.elapsed() + lag + hold / 2;
            let mut frame = scene.render(at.as_secs_f64(), &self.inputs);
            if let Some((from, since)) = &fade {
                let along = since.elapsed().as_secs_f32() / FADE.as_secs_f32();
                if along < 1.0 {
                    for (color, from) in frame.iter_mut().zip(from) {
                        *color = from.lerp(*color, along);
                    }
                } else {
                    fade = None;
                }
            }

            let mut rest = Duration::ZERO;
            let sent = Instant::now();
            if frame != shown {
                match self.sink.show(&frame) {
                    Ok(wait) => {
                        failures = 0;
                        rest = wait;
                        let took = sent.elapsed();
                        lag = (lag * 7 + took) / 8;
                        hold = (hold * 7 + self.period.max(took + rest)) / 8;
                        shown = frame;
                        if std::mem::take(&mut first) {
                            confirm = Some(Instant::now() + CONFIRM_AFTER);
                        }
                    }
                    Err(err) => {
                        warn!(?err, "Éclairage de {name} : trame non envoyée");
                        self.sink.forget();
                        shown.clear();
                        rest = match failures {
                            0 => self.period,
                            n => RETRY_AFTER * 2u32.pow((n - 1).min(5)),
                        };
                        failures += 1;
                    }
                }
            }
            // Frames that change nothing count too: only a real delay must show in the log.
            if scene.animated() {
                pace.frame(name, sent.elapsed());
            }

            let next = (due + self.period).max(Instant::now() + rest);
            if next.saturating_duration_since(Instant::now()) <= EXACT_PAUSE {
                due = pause_until(next);
            } else {
                let program = lock(&self.shared.program);
                let wait = next.saturating_duration_since(Instant::now());
                let _ = (self.shared.changed).wait_timeout_while(program, wait, |p| !p.closed);
                due = Instant::now();
            }
        }
    }
}

/// Real rhythm of an effect, written once to the log after a few seconds.
#[derive(Default)]
struct Pace {
    frames: u32,
    first: Option<Instant>,
    last: Option<Instant>,
    longest: Duration,
    sending: Duration,
    told: bool,
}

impl Pace {
    fn frame(&mut self, name: &str, took: Duration) {
        if self.told {
            return;
        }
        let now = Instant::now();
        let first = *self.first.get_or_insert(now);
        if let Some(last) = self.last.replace(now) {
            self.frames += 1;
            self.longest = self.longest.max(now - last);
            self.sending += took;
        }
        let since = now - first;
        if since >= Duration::from_secs(10) {
            self.told = true;
            info!(
                "Éclairage de {name} : {:.1} images/s, {:.0} ms au plus entre deux, {:.1} ms par envoi",
                f64::from(self.frames) / since.as_secs_f64(),
                self.longest.as_secs_f64() * 1000.0,
                self.sending.as_secs_f64() * 1000.0 / f64::from(self.frames.max(1)),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;

    /// Records what reaches the device.
    #[derive(Clone, Default)]
    struct Device(Arc<Mutex<Seen>>);

    #[derive(Default)]
    struct Seen {
        frames: Vec<(Instant, Vec<Rgb>)>,
        takes: Duration,
        rest: Duration,
        failing: u32,
    }

    impl FrameSink for Device {
        fn show(&mut self, colors: &[Rgb]) -> Result<Duration> {
            let takes = lock(&self.0).takes;
            std::thread::sleep(takes);
            let mut seen = lock(&self.0);
            if seen.failing > 0 {
                seen.failing -= 1;
                anyhow::bail!("bus busy");
            }
            seen.frames.push((Instant::now(), colors.to_vec()));
            Ok(seen.rest)
        }
    }

    impl Device {
        fn slow(takes_ms: u64, rest_ms: u64) -> Self {
            let device = Self::default();
            lock(&device.0).takes = Duration::from_millis(takes_ms);
            lock(&device.0).rest = Duration::from_millis(rest_ms);
            device
        }

        fn count(&self) -> usize {
            lock(&self.0).frames.len()
        }

        fn last(&self) -> Vec<Rgb> {
            lock(&self.0).frames.last().unwrap().1.clone()
        }

        fn play(&self, scene: Scene) -> Player {
            Player::start(
                "test".into(),
                Box::new(self.clone()),
                scene,
                60,
                Instant::now(),
                Arc::default(),
            )
            .unwrap()
        }
    }

    fn scene(kind: EffectKind, primary: Rgb) -> Scene {
        let mut profile = KeyboardProfile::default();
        profile.rgb.kind = kind;
        profile.rgb.primary = primary;
        profile.rgb.brightness = 1.0;
        let zones = vec![Zone::linear("z", "Zone", 4, 0.5)];
        let config = DeviceLightingConfig::default();
        Scene::new(&profile, config, zones, Placement::default()).unwrap()
    }

    fn wait_ms(ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }

    #[test]
    fn a_slow_device_does_not_hold_back_the_others() {
        let (fast, slow) = (Device::slow(5, 0), Device::slow(40, 40));
        let _players = [
            fast.play(scene(EffectKind::RainbowWave, Rgb::RED)),
            slow.play(scene(EffectKind::RainbowWave, Rgb::RED)),
        ];
        wait_ms(1000);
        // 60 and 12 frames expected: wide margins, the test machine may be busy.
        assert!((40..=62).contains(&fast.count()), "{}", fast.count());
        assert!((7..=13).contains(&slow.count()), "{}", slow.count());
    }

    #[test]
    fn each_frame_shows_the_middle_of_its_stay() {
        let device = Device::slow(40, 40);
        let mut scene = scene(EffectKind::SpectrumCycle, Rgb::RED);
        scene.effect.speed = 5.0;
        let started = Instant::now();
        let player = Player::start(
            "test".into(),
            Box::new(device.clone()),
            scene.clone(),
            60,
            started,
            Arc::default(),
        );
        wait_ms(3000);
        drop(player);
        let frames = std::mem::take(&mut lock(&device.0).frames);
        // Largest gap between a colour and the one due `ms` after it was shown.
        let off = |frame: &(Instant, Vec<Rgb>), ms: u64| {
            let at = frame.0 - started + Duration::from_millis(ms);
            let due = scene.render(at.as_secs_f64(), &LiveInputs::default())[0];
            let c = frame.1[0];
            [(c.r, due.r), (c.g, due.g), (c.b, due.b)].map(|(a, b)| a.abs_diff(b))
        };
        // The averages settle first.
        let settled = &frames[frames.len() / 2..];
        let error = |ms| -> u32 {
            let errors = settled.iter().flat_map(|f| off(f, ms));
            errors.map(u32::from).sum()
        };
        let middle = error(40);
        assert!(middle < error(0) / 2, "{middle} against {}", error(0));
        assert!(middle < error(80) / 2, "{middle} against {}", error(80));
    }

    #[test]
    fn a_still_scene_is_sent_twice_then_left_alone_until_it_changes() {
        let device = Device::default();
        let player = device.play(scene(EffectKind::Static, Rgb::RED));
        wait_ms(150);
        assert_eq!(device.count(), 2, "first frame and its confirmation");
        player.play(scene(EffectKind::Static, Rgb::RED));
        wait_ms(50);
        assert_eq!(device.count(), 2, "same scene");

        player.play(scene(EffectKind::Static, Rgb::BLUE));
        wait_ms(400);
        let faded = device.count();
        assert!(faded > 4, "blends in: {faded}");
        assert_eq!(device.last(), [Rgb::BLUE; 4]);
        wait_ms(100);
        assert_eq!(device.count(), faded, "still again");
    }

    #[test]
    fn nothing_is_sent_once_the_player_is_dropped() {
        for i in 0..20 {
            let device = Device::slow(2, 0);
            let player = device.play(scene(EffectKind::RainbowWave, Rgb::RED));
            wait_ms(i);
            drop(player);
            let sent = device.count();
            wait_ms(20);
            assert_eq!(device.count(), sent, "round {i}");
        }
    }

    #[test]
    fn a_failed_still_frame_is_tried_again() {
        let device = Device::default();
        lock(&device.0).failing = 1;
        let player = device.play(scene(EffectKind::Static, Rgb::RED));
        wait_ms(200);
        assert!(
            device.count() >= 1,
            "a single failure is made up for at once"
        );
        assert_eq!(device.last(), [Rgb::RED; 4]);
        drop(player);

        let device = Device::default();
        lock(&device.0).failing = 2;
        let _player = device.play(scene(EffectKind::Static, Rgb::RED));
        wait_ms(300);
        assert_eq!(device.count(), 0, "waits before trying again");
        wait_ms(500);
        assert!(device.count() >= 1);
        assert_eq!(device.last(), [Rgb::RED; 4]);
    }

    #[test]
    fn devices_running_their_own_effect_are_not_lit() {
        let hardware = LightingOverride::Hardware {
            request: opengear_core::lighting::EffectRequest {
                effect: "Rainbow".into(),
                zone: None,
                colors: Vec::new(),
                speed: None,
                brightness: None,
                reverse: false,
                save: false,
            },
        };
        let lit = |config: DeviceLightingConfig| {
            let zones = vec![Zone::linear("z", "Zone", 4, 0.5)];
            Scene::new(
                &KeyboardProfile::default(),
                config,
                zones,
                Placement::default(),
            )
            .is_some()
        };
        let mut config = DeviceLightingConfig {
            mode: Some(hardware),
            ..Default::default()
        };
        assert!(!lit(config.clone()));
        config.zones.insert("z".into(), LightingOverride::Global);
        assert!(lit(config.clone()));
        config.enabled = false;
        assert!(!lit(config));
    }
}
