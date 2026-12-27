//! Live WASAPI microphone monitor ("Listen to this device" inside OpenGear).
//!
//! Captures from the microphone the OpenGear Voice APO is attached to (else the default capture
//! endpoint), after the APO runs inside `audiodg.exe`, and streams it to the default playback
//! endpoint using
//! `AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY` so any
//! sample-rate or channel mismatch (e.g. 96 kHz mono mic -> 48 kHz stereo headset) is
//! transparently converted by Windows WASAPI.
//!
//! Both streams are event-driven with 20 ms buffers. The microphone and the headset run on
//! different clocks, so a [`DriftController`] keeps the playback queue at a fixed target by
//! dropping or repeating single frames spread through each packet: latency never builds up.

#[cfg(windows)]
mod imp {
    use super::{DriftController, push_adjusted};
    use crate::voice_analysis::Recording;
    use crate::wasapi::{self, CaptureStream, Event};
    use anyhow::{Context, Result, bail};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;
    use windows::Win32::Media::Audio::{
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
        AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioClient,
        IAudioRenderClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eConsole,
        eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    };
    use windows::core::HSTRING;

    /// Live monitor buffers: 20 ms (100 ns units). Small so the loopback stays near-live; the
    /// drift controller, not buffer slack, absorbs clock drift.
    const MONITOR_BUFFER_HNS: i64 = 200_000;
    /// Calibration only measures, latency is irrelevant: 100 ms of slack, polled.
    const CALIBRATION_BUFFER_HNS: i64 = 1_000_000;

    /// Audio stream running on its own thread until dropped.
    struct StreamThread {
        stop: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
    }

    impl StreamThread {
        /// Start `body(stop, ready)` and wait until it reports the stream open (or failed).
        fn start(
            name: &str,
            body: impl FnOnce(&AtomicBool, &std::sync::mpsc::Sender<Result<()>>) -> Result<()>
            + Send
            + 'static,
        ) -> Result<Self> {
            let stop = Arc::new(AtomicBool::new(false));
            let stop_bg = Arc::clone(&stop);
            let (tx, rx) = std::sync::mpsc::channel::<Result<()>>();
            let handle = thread::Builder::new().name(name.into()).spawn(move || {
                let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                if let Err(err) = body(&stop_bg, &tx) {
                    tracing::warn!(?err, "Flux micro WASAPI arrêté");
                    // Lost when `ready` already got `Ok` (the receiver is gone by then).
                    let _ = tx.send(Err(anyhow::anyhow!("{err:#}")));
                }
                unsafe { CoUninitialize() };
            })?;
            match rx.recv_timeout(Duration::from_secs(3)) {
                Ok(Ok(())) => Ok(Self {
                    stop,
                    handle: Some(handle),
                }),
                Ok(Err(e)) => {
                    stop.store(true, Ordering::Release);
                    let _ = handle.join();
                    Err(e)
                }
                Err(_) => {
                    stop.store(true, Ordering::Release);
                    let _ = handle.join();
                    bail!("Délai dépassé lors de l'ouverture du flux audio WASAPI");
                }
            }
        }
    }

    impl Drop for StreamThread {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    /// "Listen to this device": the microphone played back live, until dropped.
    pub struct MicMonitor(#[allow(dead_code, reason = "held for its Drop")] StreamThread);

    impl MicMonitor {
        pub fn start() -> Result<Self> {
            StreamThread::start("opengear-mic-test", run_wasapi).map(Self)
        }
    }

    /// Live level of the microphone (after OpenGear's processing), until dropped.
    pub struct MicMeter(#[allow(dead_code, reason = "held for its Drop")] StreamThread);

    impl MicMeter {
        /// Call `on_level` about 20 times a second; it returns `false` to end the measurement.
        pub fn start(on_level: impl Fn(super::MicLevel) -> bool + Send + 'static) -> Result<Self> {
            StreamThread::start("opengear-mic-meter", move |stop, ready| {
                run_meter(stop, ready, on_level)
            })
            .map(Self)
        }
    }

    fn run_meter(
        stop: &AtomicBool,
        ready: &std::sync::mpsc::Sender<Result<()>>,
        on_level: impl Fn(super::MicLevel) -> bool,
    ) -> Result<()> {
        const PERIOD: Duration = Duration::from_millis(50);
        let cap = open_mic(MONITOR_BUFFER_HNS, true)?;
        unsafe { cap.client.Start()? };
        let _ = ready.send(Ok(()));
        let events: Vec<&Event> = cap.event.iter().collect();
        let mut acc = super::LevelAccumulator::default();
        let mut last = std::time::Instant::now();
        while !stop.load(Ordering::Acquire) {
            wasapi::wait_any(&events, 50);
            cap.drain(|data, frames| cap.for_each_mono(data, frames, |s| acc.push(s)));
            if last.elapsed() >= PERIOD {
                last = std::time::Instant::now();
                if !on_level(acc.take()) {
                    break;
                }
            }
        }
        let _ = unsafe { cap.client.Stop() };
        Ok(())
    }

    /// The microphone OpenGear's APO is attached to (the one calibration must measure and the
    /// live test must play back), else the Windows default microphone.
    fn capture_device(enumerator: &IMMDeviceEnumerator) -> Result<IMMDevice> {
        if let Some(guid) = crate::voice_apo::attached_endpoint_guid() {
            // Capture endpoint ids are `{0.0.1.00000000}.{endpoint-guid}`.
            let id = HSTRING::from(format!("{{0.0.1.00000000}}.{guid}"));
            match unsafe { enumerator.GetDevice(&id) } {
                Ok(dev) => return Ok(dev),
                Err(e) => {
                    tracing::warn!("Micro cible {guid} introuvable ({e}), micro par défaut utilisé")
                }
            }
        }
        Ok(unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole)? })
    }

    /// Open (not start) the microphone calibration and the live test use.
    fn open_mic(buffer_hns: i64, event_driven: bool) -> Result<CaptureStream> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
                .context("IMMDeviceEnumerator indisponible")?;
        let dev = capture_device(&enumerator).context("Aucun microphone détecté")?;
        wasapi::open_capture(&dev, buffer_hns, event_driven)
            .context("Initialisation capture micro WASAPI échouée")
    }

    /// Render client in the capture format (WASAPI converts rate and channels), event-driven
    /// when the endpoint accepts it.
    fn open_render(cap: &CaptureStream) -> Result<(IAudioClient, Option<Event>)> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
        let dev = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
            .context("Aucune sortie casque/haut-parleur par défaut")?;
        let convert = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        let client: IAudioClient = unsafe { dev.Activate(CLSCTX_ALL, None)? };
        let evented = unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                convert | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                MONITOR_BUFFER_HNS,
                0,
                cap.format_ptr(),
                None,
            )
        };
        if evented.is_ok() {
            let ev = Event::new()?;
            unsafe { client.SetEventHandle(ev.handle())? };
            return Ok((client, Some(ev)));
        }
        // An endpoint that refuses event mode with format conversion: the capture event then
        // paces the render writes too (a fresh client, the failed one cannot be reused).
        let client: IAudioClient = unsafe { dev.Activate(CLSCTX_ALL, None)? };
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                convert,
                MONITOR_BUFFER_HNS,
                0,
                cap.format_ptr(),
                None,
            )
        }
        .context("Initialisation sortie audio WASAPI échouée")?;
        Ok((client, None))
    }

    fn run_wasapi(stop: &AtomicBool, ready: &std::sync::mpsc::Sender<Result<()>>) -> Result<()> {
        let cap = open_mic(MONITOR_BUFFER_HNS, true)?;
        let (ren_client, ren_event) = open_render(&cap)?;
        let ren_svc: IAudioRenderClient = unsafe { ren_client.GetService()? };
        let ren_buf_frames = unsafe { ren_client.GetBufferSize()? };
        let frame_bytes = cap.block_align;

        // Target queue (FIFO + render buffer): 30 ms, a 10 ms engine period of jitter on each
        // side of a 10 ms packet, capped by what the render buffer holds.
        let target = (cap.sample_rate * 3 / 100).clamp(1, ren_buf_frames.max(1));
        let mut drift = DriftController::new(target);

        // Pre-fill silence up to the target so playback starts without an underrun.
        if let Ok(out_ptr) = unsafe { ren_svc.GetBuffer(target) } {
            unsafe {
                std::ptr::write_bytes(out_ptr, 0, target as usize * frame_bytes);
                let _ = ren_svc.ReleaseBuffer(target, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32);
            }
        }

        unsafe {
            cap.client.Start()?;
            ren_client.Start()?;
        }
        let _ = ready.send(Ok(()));

        let events: Vec<&Event> = cap.event.iter().chain(ren_event.iter()).collect();
        let mut fifo: Vec<u8> = Vec::new();
        let mut block: Vec<u8> = Vec::new();
        while !stop.load(Ordering::Acquire) {
            // Wakes once per engine period; the timeout only lets `stop` through.
            wasapi::wait_any(&events, 200);

            let pad = unsafe { ren_client.GetCurrentPadding().unwrap_or(ren_buf_frames) };
            cap.drain(|data, frames| {
                let queued = (fifo.len() / frame_bytes) as u32 + pad;
                let adjust = drift.adjust(queued, frames);
                block.clear();
                match data {
                    Some(d) => block.extend_from_slice(d),
                    None => block.resize(frames as usize * frame_bytes, 0),
                }
                // A resync can ask for more than this packet: the rest leaves the FIFO head.
                let excess = (-adjust - i64::from(frames)).max(0) as usize;
                let drop_bytes = (excess * frame_bytes).min(fifo.len());
                fifo.drain(..drop_bytes);
                push_adjusted(&block, frame_bytes, adjust, &mut fifo);
            });

            let pad = unsafe { ren_client.GetCurrentPadding().unwrap_or(ren_buf_frames) };
            let n = ren_buf_frames
                .saturating_sub(pad)
                .min((fifo.len() / frame_bytes) as u32);
            if n > 0
                && let Ok(out_ptr) = unsafe { ren_svc.GetBuffer(n) }
            {
                let bytes = n as usize * frame_bytes;
                unsafe {
                    std::ptr::copy_nonoverlapping(fifo.as_ptr(), out_ptr, bytes);
                    let _ = ren_svc.ReleaseBuffer(n, 0);
                }
                fifo.drain(..bytes);
            }
        }

        let _ = unsafe { cap.client.Stop() };
        let _ = unsafe { ren_client.Stop() };
        Ok(())
    }

    /// Record `duration_ms` of the microphone for the guided calibration.
    pub fn record(duration_ms: u64) -> Result<Recording> {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let res = run_record(duration_ms);
        unsafe { CoUninitialize() };
        res
    }

    fn run_record(duration_ms: u64) -> Result<Recording> {
        /// Left out: the stream opening, and the switch of the DSP to bypass or back.
        const WARM_UP: Duration = Duration::from_millis(400);
        let cap = open_mic(CALIBRATION_BUFFER_HNS, false)?;
        if !cap.float32 {
            bail!("Format micro 32-bit float requis pour la calibration");
        }
        unsafe { cap.client.Start()? };
        let start = std::time::Instant::now();
        let end = Duration::from_millis(duration_ms.clamp(1_000, 12_000));
        let mut samples = Vec::with_capacity(cap.sample_rate as usize * 12);
        while start.elapsed() < end {
            let keep = start.elapsed() >= WARM_UP;
            cap.drain(|data, frames| match data {
                _ if !keep => {}
                Some(d) => samples.extend(wasapi::f32_samples(d).step_by(cap.channels)),
                None => samples.resize(samples.len() + frames as usize, 0.0),
            });
            thread::sleep(Duration::from_millis(5));
        }
        let _ = unsafe { cap.client.Stop() };
        // An unplugged microphone stops sending packets without an error.
        if samples.len() as f64 / f64::from(cap.sample_rate) < (end - WARM_UP).as_secs_f64() * 0.8 {
            bail!("Le micro a cessé d'envoyer du son : vérifie qu'il est branché.");
        }
        Ok(Recording {
            sample_rate: cap.sample_rate,
            samples,
        })
    }
}

#[cfg(not(windows))]
mod imp {
    use anyhow::{Result, bail};
    pub struct MicMonitor;
    pub struct MicMeter;
    impl MicMeter {
        pub fn start(_on_level: impl Fn(super::MicLevel) -> bool + Send + 'static) -> Result<Self> {
            bail!("Niveau micro WASAPI disponible sous Windows uniquement")
        }
    }
    impl MicMonitor {
        pub fn start() -> Result<Self> {
            bail!("Test micro WASAPI disponible sous Windows uniquement")
        }
    }
    pub fn record(_duration_ms: u64) -> Result<crate::voice_analysis::Recording> {
        bail!("Calibration micro WASAPI disponible sous Windows uniquement")
    }
}

pub use imp::{MicMeter, MicMonitor, record};

/// Level of the microphone over a short window, in dBFS.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MicLevel {
    pub peak_db: f32,
    pub rms_db: f32,
}

/// Peak and energy of the samples received since the last [`LevelAccumulator::take`].
#[derive(Debug, Default)]
pub(crate) struct LevelAccumulator {
    peak: f32,
    energy: f64,
    samples: u32,
}

impl LevelAccumulator {
    /// Level reported for digital silence.
    const FLOOR: f32 = 1e-5; // -100 dBFS

    pub fn push(&mut self, s: f32) {
        self.peak = self.peak.max(s.abs());
        self.energy += f64::from(s) * f64::from(s);
        self.samples += 1;
    }

    pub fn take(&mut self) -> MicLevel {
        let a = std::mem::take(self);
        let rms = (a.energy / f64::from(a.samples.max(1))).sqrt() as f32;
        let db = |v: f32| 20.0 * v.max(Self::FLOOR).log10();
        MicLevel {
            peak_db: db(a.peak),
            rms_db: db(rms),
        }
    }
}

/// Keeps the live monitor's playback queue (frames waiting in the FIFO + render buffer) at a
/// target level while the microphone and headset clocks drift apart (typically ±0.01–0.5 %).
///
/// The queue is smoothed, and its relative error to the target sets a correction ratio
/// (proportional, capped at [`DriftController::MAX_RATIO`]), turned into whole frames to drop
/// (queue too long) or repeat (too short). At a constant drift `d` the queue settles at
/// `target × (1 ± d / GAIN)`. A queue beyond [`DriftController::max_queue`] (start-up burst,
/// device stall) is cut back to the target at once: latency never accumulates.
#[derive(Debug, Clone)]
pub(crate) struct DriftController {
    target: f64,
    avg: f64,
    carry: f64,
}

impl DriftController {
    /// Smoothing factor of the queue measurement, per packet (~10 packets time constant).
    const SMOOTHING: f64 = 0.1;
    /// Correction ratio per unit of relative queue error.
    const GAIN: f64 = 0.1;
    /// Never correct by more than one frame in 100 (twice the worst expected drift).
    const MAX_RATIO: f64 = 0.01;

    pub fn new(target_frames: u32) -> Self {
        let target = f64::from(target_frames.max(1));
        Self {
            target,
            avg: target,
            carry: 0.0,
        }
    }

    /// Hard limit on the queue: three times the target.
    pub fn max_queue(&self) -> u32 {
        (self.target * 3.0) as u32
    }

    /// `queued`: frames waiting for playback when a packet of `packet_frames` arrives. Returns
    /// how many frames to add to that packet (> 0: repeat) or remove (< 0: drop; beyond the
    /// packet size only on a resync).
    pub fn adjust(&mut self, queued: u32, packet_frames: u32) -> i64 {
        let q = f64::from(queued);
        if queued > self.max_queue() {
            self.avg = self.target;
            self.carry = 0.0;
            return -((q - self.target).round() as i64);
        }
        self.avg += Self::SMOOTHING * (q - self.avg);
        let err = (self.avg - self.target) / self.target;
        let ratio = (Self::GAIN * err).clamp(-Self::MAX_RATIO, Self::MAX_RATIO);
        self.carry += ratio * f64::from(packet_frames);
        let whole = self.carry.trunc();
        self.carry -= whole;
        -(whole as i64)
    }
}

/// Append the whole frames of `packet` to `out`, dropping (`adjust` < 0) or repeating
/// (`adjust` > 0) `|adjust|` single frames (at most the packet size) spread evenly through it,
/// so each correction is one inaudible sample step rather than a gap.
pub(crate) fn push_adjusted(packet: &[u8], frame_bytes: usize, adjust: i64, out: &mut Vec<u8>) {
    let frame_bytes = frame_bytes.max(1);
    let frames = packet.len() / frame_bytes;
    let n = (adjust.unsigned_abs() as usize).min(frames);
    let mut next = 0usize;
    for (f, frame) in packet.chunks_exact(frame_bytes).enumerate() {
        // Frame indices (2i + 1) * frames / (2n) are distinct because frames / n >= 1.
        if next < n && f == (2 * next + 1) * frames / (2 * n) {
            next += 1;
            if adjust < 0 {
                continue;
            }
            out.extend_from_slice(frame);
        }
        out.extend_from_slice(frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Simulate `secs` of a 48 kHz monitor whose microphone clock runs `offset` faster
    /// (positive) or slower than the headset: 10 ms capture packets, 10 ms render reads.
    /// Returns (min, max) queue seen at packet arrival after a 20 s settling time, and
    /// the number of render underruns and resyncs over the whole run.
    fn simulate(offset: f64, secs: u64) -> (u32, u32, u32, u32) {
        const RATE: f64 = 48_000.0;
        const PACKET: u32 = 480;
        let target = 1_440u32; // 30 ms
        let mut ctl = DriftController::new(target);
        let mut queued = i64::from(target);
        let mut cap_acc = 0.0f64;
        let (mut lo, mut hi, mut underruns, mut resyncs) = (u32::MAX, 0u32, 0u32, 0u32);
        // 0.1 ms steps; render reads 480 frames every 10 ms, offset by 5 ms.
        for step in 0..secs * 10_000 {
            cap_acc += RATE * (1.0 + offset) / 10_000.0;
            if cap_acc >= f64::from(PACKET) {
                cap_acc -= f64::from(PACKET);
                let q = queued as u32;
                if step > 200_000 {
                    lo = lo.min(q);
                    hi = hi.max(q);
                }
                let adj = ctl.adjust(q, PACKET);
                if adj < -i64::from(PACKET) {
                    resyncs += 1;
                }
                queued = (queued + i64::from(PACKET) + adj).max(0);
            }
            if step % 100 == 50 {
                if queued < i64::from(PACKET) {
                    underruns += 1;
                }
                queued = (queued - i64::from(PACKET)).max(0);
            }
        }
        (lo, hi, underruns, resyncs)
    }

    #[test]
    fn drift_of_half_a_percent_keeps_the_queue_bounded() {
        for offset in [0.005, -0.005, 0.0005, 0.0] {
            let (lo, hi, underruns, resyncs) = simulate(offset, 600);
            assert_eq!(underruns, 0, "offset {offset}: underruns");
            assert_eq!(resyncs, 0, "offset {offset}: resyncs");
            // Within ±25 % of the 30 ms target, minus/plus one 10 ms packet of sawtooth.
            assert!(lo >= 1_440 * 3 / 4 - 480, "offset {offset}: min {lo}");
            assert!(hi <= 1_440 * 5 / 4 + 480, "offset {offset}: max {hi}");
        }
    }

    #[test]
    fn drift_correction_never_exceeds_one_percent() {
        let mut ctl = DriftController::new(1_440);
        let mut total = 0i64;
        for _ in 0..100 {
            // Queue stuck 60 % above target (below the resync limit).
            total += ctl.adjust(2_300, 480);
        }
        assert!(total < 0, "must drop frames");
        assert!(total.abs() <= 480, "{total} frames over 48 000");
    }

    #[test]
    fn runaway_queue_is_cut_back_to_target_at_once() {
        let mut ctl = DriftController::new(1_440);
        assert_eq!(ctl.adjust(10_000, 480), -(10_000 - 1_440));
        // Back to normal right after.
        assert_eq!(ctl.adjust(1_440, 480), 0);
    }

    #[test]
    fn frames_are_dropped_or_repeated_whole_and_spread() {
        // 10 frames of 2 bytes: frame i = [i, i].
        let packet: Vec<u8> = (0..10u8).flat_map(|i| [i, i]).collect();
        let mut out = Vec::new();
        push_adjusted(&packet, 2, 0, &mut out);
        assert_eq!(out, packet);

        out.clear();
        push_adjusted(&packet, 2, -2, &mut out);
        let frames: Vec<u8> = out.as_chunks::<2>().0.iter().map(|f| f[0]).collect();
        assert_eq!(frames, [0, 1, 3, 4, 5, 6, 8, 9]);

        out.clear();
        push_adjusted(&packet, 2, 2, &mut out);
        let frames: Vec<u8> = out.as_chunks::<2>().0.iter().map(|f| f[0]).collect();
        assert_eq!(frames, [0, 1, 2, 2, 3, 4, 5, 6, 7, 7, 8, 9]);

        // Asking for more than the packet drops it entirely (resync), never panics.
        out.clear();
        push_adjusted(&packet, 2, -50, &mut out);
        assert!(out.is_empty());
        out.clear();
        push_adjusted(&packet, 2, 50, &mut out);
        assert_eq!(out.len(), packet.len() * 2);
    }

    #[test]
    fn level_of_a_half_scale_sine_then_silence() {
        let mut acc = LevelAccumulator::default();
        (0..4_800).for_each(|i| acc.push(0.5 * (i as f32 * std::f32::consts::TAU / 48.0).sin()));
        let l = acc.take();
        assert!((l.peak_db + 6.02).abs() < 0.05, "{l:?}");
        assert!((l.rms_db + 9.03).abs() < 0.05, "{l:?}");
        assert_eq!(acc.take().peak_db, -100.0);
    }
}
