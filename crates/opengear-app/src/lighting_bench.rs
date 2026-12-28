//! What the real devices take: `cargo test -p opengear-app lighting_bench -- --ignored --nocapture`,
//! as administrator (RAM) and with OpenGear closed. Plays a rainbow, then hands the lights back.

use crate::ui::backend::player::{Player, Scene};
use opengear_core::lighting::{FrameSink, Placement, frame_len, render_frame};
use opengear_core::{EffectKind, KeyboardProfile, Rgb, RgbEffectConfig};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const RUN: Duration = Duration::from_secs(3);

/// Processor time used by this thread.
fn thread_cpu() -> Duration {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: four valid out-pointers, pseudo-handle of the current thread.
    unsafe {
        GetThreadTimes(
            GetCurrentThread(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    Duration::from_nanos((ticks(kernel) + ticks(user)) * 100)
}

#[test]
#[ignore = "drives the lights of the devices plugged in, OpenGear closed"]
fn live_frame_cost_per_device() {
    let effect = RgbEffectConfig {
        kind: EffectKind::RainbowWave,
        ..Default::default()
    };
    for driver in crate::drivers::device_drivers() {
        if driver.experimental() {
            continue;
        }
        for mut dev in driver.discover() {
            let model = dev.info().model;
            let Some(lighting) = dev.lighting() else {
                continue;
            };
            let zones = lighting.zones();
            let leds = frame_len(&zones);
            if leds == 0 {
                continue;
            }
            let (start, cpu) = (Instant::now(), thread_cpu());
            let mut took = Vec::new();
            let (mut render, mut errors) = (Duration::ZERO, 0);
            while start.elapsed() < RUN {
                let t = start.elapsed().as_secs_f64();
                let at = Instant::now();
                let frame = render_frame(&zones, &Placement::default(), &effect, t);
                render += at.elapsed();
                let at = Instant::now();
                errors += usize::from(lighting.set_frame(&frame).is_err());
                took.push(at.elapsed().as_secs_f64() * 1000.0);
                // `set_frame` only queues the frame on some devices.
                if took.last().is_some_and(|ms| *ms < 0.1) {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            let n = took.len();
            let cpu = (thread_cpu() - cpu).as_secs_f64() / start.elapsed().as_secs_f64() * 100.0;
            took.sort_by(f64::total_cmp);
            println!(
                "{model}: {leds} LEDs, max_fps {}, {:.0} frames/s flat out, write p50 {:.2} p95 {:.2} max {:.2} ms, render {:.3} ms, thread CPU {cpu:.1} %, errors {errors}/{n}",
                lighting.max_fps(),
                n as f64 / start.elapsed().as_secs_f64(),
                took[n / 2],
                took[n * 95 / 100],
                took[n - 1],
                render.as_secs_f64() * 1000.0 / n as f64,
            );
            let _ = lighting.release();
        }
    }
}

/// Notes when each frame leaves.
struct Timed(Box<dyn FrameSink>, Arc<Mutex<Vec<Instant>>>);

impl FrameSink for Timed {
    fn show(&mut self, colors: &[Rgb]) -> anyhow::Result<Duration> {
        let rest = self.0.show(colors)?;
        self.1.lock().unwrap().push(Instant::now());
        Ok(rest)
    }

    fn forget(&mut self) {
        self.0.forget();
    }
}

/// All devices playing together through the real lighting threads, as in the app.
#[test]
#[ignore = "drives the lights of the devices plugged in, OpenGear closed"]
fn live_players_together() {
    let mut profile = KeyboardProfile::default();
    profile.rgb.kind = EffectKind::RainbowWave;
    let started = Instant::now();
    let mut devices: Vec<_> = crate::drivers::device_drivers()
        .into_iter()
        .filter(|d| !d.experimental())
        .flat_map(|d| d.discover())
        .collect();
    let mut playing = Vec::new();
    for dev in &mut devices {
        let model = dev.info().model;
        let Some(lighting) = dev.lighting() else {
            continue;
        };
        let zones = lighting.zones();
        let scene = Scene::new(&profile, Default::default(), zones, Default::default());
        let (Some(scene), Some(sink)) = (scene, lighting.open_sink().unwrap()) else {
            continue;
        };
        let times = Arc::new(Mutex::new(Vec::new()));
        let sink = Box::new(Timed(sink, Arc::clone(&times)));
        let fps = lighting.max_fps();
        let player =
            Player::start(model.clone(), sink, scene, fps, started, Arc::default()).unwrap();
        playing.push((model, player, times));
    }
    std::thread::sleep(Duration::from_secs(12));
    for (model, player, times) in playing {
        drop(player);
        let times = times.lock().unwrap();
        let mut gaps: Vec<f64> = (times.windows(2).skip(5))
            .map(|w| (w[1] - w[0]).as_secs_f64() * 1000.0)
            .collect();
        let mean = gaps.iter().sum::<f64>() / gaps.len() as f64;
        let var = gaps.iter().map(|g| (g - mean).powi(2)).sum::<f64>() / gaps.len() as f64;
        gaps.sort_by(f64::total_cmp);
        println!(
            "{model}: {:.1} frames/s, gap {mean:.1} ms, deviation {:.2}, p95 {:.1}, max {:.1}",
            1000.0 / mean,
            var.sqrt(),
            gaps[gaps.len() * 95 / 100],
            gaps[gaps.len() - 1]
        );
    }
    for dev in &mut devices {
        if let Some(lighting) = dev.lighting() {
            let _ = lighting.release();
        }
    }
}
