//! Per-LED frames of a software effect on the RAM sticks.
//!
//! A frame takes tens of milliseconds on the SMBus, mostly the checks that come before every
//! write (`ene::apply_direct`), and the processor waits for every byte: only what changes is sent.

use crate::ene::{DirectFrame, EneRamMode, EneRamModule, RamEffect};
use crate::ram::RamRgb;
use anyhow::Result;
use opengear_core::Rgb;
use opengear_core::lighting::FrameSink;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Wait between the frames of sticks that only take one colour: each one is then a full effect,
/// sent through a service.
const UNIFORM_PAUSE: Duration = Duration::from_millis(500);

pub(crate) fn lock(sticks: &Mutex<Sticks>) -> MutexGuard<'_, Sticks> {
    sticks.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the sticks show, to send only what changes.
pub(crate) struct Sticks {
    ram: Arc<RamRgb>,
    modules: Vec<EneRamModule>,
    /// Colours shown by each stick, empty when unknown.
    shown: Vec<Vec<Rgb>>,
    direct: Vec<bool>,
}

impl Sticks {
    pub(crate) fn new(ram: Arc<RamRgb>, modules: Vec<EneRamModule>) -> Self {
        let count = modules.len();
        Self {
            ram,
            modules,
            shown: vec![Vec::new(); count],
            direct: vec![false; count],
        }
    }

    /// The sticks left direct mode: the next frame starts from scratch.
    pub(crate) fn forget(&mut self) {
        self.direct.fill(false);
        self.shown.iter_mut().for_each(Vec::clear);
    }

    /// Show one colour per LED, all sticks one after the other. Returns how long to leave the bus
    /// alone afterwards.
    pub(crate) fn send(&mut self, colors: &[Rgb]) -> Result<Duration> {
        let started = Instant::now();
        let mut slices: Vec<(usize, &[Rgb])> = Vec::with_capacity(self.modules.len());
        let mut offset = 0usize;
        for (idx, module) in self.modules.iter().enumerate() {
            let end = (offset + (module.led_count as usize).max(1)).min(colors.len());
            let slice = &colors[offset..end];
            offset = end;
            if !slice.is_empty() && self.shown[idx] != slice {
                slices.push((idx, slice));
            }
        }
        if slices.is_empty() {
            return Ok(Duration::ZERO);
        }

        let frames: Vec<DirectFrame> = slices
            .iter()
            .map(|&(idx, colors)| DirectFrame {
                module: &self.modules[idx],
                colors,
                shown: &self.shown[idx],
                enter: !self.direct[idx],
            })
            .collect();
        let sent = match self.ram.apply_direct(&frames) {
            // A skipped stick (fingerprint lost, port busy) did not get the frame.
            Ok(Some(n)) if n < frames.len() => Err(anyhow::anyhow!(
                "Trame RAM RGB incomplète : {n}/{} barrette(s) mise(s) à jour",
                frames.len()
            )),
            other => other,
        };
        match sent {
            Ok(Some(_)) => {
                for (idx, slice) in slices {
                    self.shown[idx] = slice.to_vec();
                    self.direct[idx] = true;
                }
                // Leave the bus to the other programs (sensors…) as long as it was used.
                Ok(started.elapsed())
            }
            Ok(None) => self.send_uniform(&slices).map(|()| UNIFORM_PAUSE),
            Err(err) => {
                // Part of the frame may be written: which colours are shown is no longer known.
                for (idx, _) in slices {
                    self.shown[idx].clear();
                }
                Err(err)
            }
        }
    }

    /// Sticks without per-LED access: the middle colour of the frame.
    fn send_uniform(&mut self, slices: &[(usize, &[Rgb])]) -> Result<()> {
        for &(idx, slice) in slices {
            let color = slice[slice.len() / 2];
            if self.shown[idx] == [color] {
                continue;
            }
            let effect = RamEffect {
                mode: EneRamMode::Static,
                color,
                speed: 2,
                reverse: false,
                save_eeprom: false,
            };
            let addr = self.modules[idx].address_7bit;
            self.ram.apply(&self.modules, Some(addr), &effect)?;
            self.shown[idx] = vec![color];
        }
        Ok(())
    }
}

/// Streams frames to the sticks. The device keeps the other end, to give them back their effect.
pub(crate) struct RamSink(pub(crate) Arc<Mutex<Sticks>>);

impl FrameSink for RamSink {
    fn show(&mut self, colors: &[Rgb]) -> Result<Duration> {
        lock(&self.0).send(colors)
    }

    fn forget(&mut self) {
        lock(&self.0).shown.iter_mut().for_each(Vec::clear);
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::ram::PawnIoRamBackend;

    /// Frames per second, share of the time spent on the bus and processor cost on the real
    /// sticks. Only writes LED colours, the usual way, then gives the sticks back their effect.
    #[test]
    #[ignore = "requires administrator rights, PawnIO and physical ENE RAM, OpenGear closed"]
    fn live_frame_cost() {
        let ram = Arc::new(RamRgb::new(vec![Box::new(PawnIoRamBackend)]));
        let modules = ram.probe().ene_modules;
        assert!(!modules.is_empty(), "no ENE stick");
        let mut sticks = Sticks::new(Arc::clone(&ram), modules.clone());
        let start = Instant::now();
        let mut took = Vec::new();
        while start.elapsed() < Duration::from_secs(4) {
            let t = start.elapsed().as_secs_f32();
            let one = |i: usize| Rgb::from_hsv((i as f32 * 45.0 + t * 120.0) % 360.0, 1.0, 1.0);
            let frame: Vec<Rgb> = (0..8 * modules.len()).map(|i| one(i % 8)).collect();
            let at = Instant::now();
            sticks.send(&frame).unwrap();
            took.push(at.elapsed().as_secs_f64() * 1000.0);
        }
        let n = took.len();
        took.sort_by(f64::total_cmp);
        let back: Vec<_> = modules.iter().map(|m| (m, m.current_mode)).collect();
        ram.set_modes(&back).unwrap();
        println!(
            "RAM: {} sticks, {:.1} frames/s flat out, p50 {:.1} p95 {:.1} max {:.1} ms",
            modules.len(),
            n as f64 / start.elapsed().as_secs_f64(),
            took[n / 2],
            took[n * 95 / 100],
            took[n - 1]
        );
    }
}
