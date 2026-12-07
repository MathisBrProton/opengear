//! Live WASAPI microphone monitor ("Listen to this device" inside OpenGear).
//!
//! Captures from the microphone the OpenGear Voice APO is attached to (else the default capture
//! endpoint), after the APO runs inside `audiodg.exe`, and streams it to the default playback
//! endpoint using
//! `AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY` so any
//! sample-rate or channel mismatch (e.g. 96 kHz mono mic -> 48 kHz stereo headset) is
//! transparently converted by Windows WASAPI with zero pitch shift or stutter.

#[cfg(windows)]
mod imp {
    use anyhow::{Result, bail};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;
    use windows::Win32::Media::Audio::{
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
        AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioCaptureClient, IAudioClient,
        IAudioRenderClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX,
        WAVEFORMATEXTENSIBLE, eCapture, eConsole, eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
        CoUninitialize,
    };
    use windows::core::{GUID, HSTRING};

    pub struct MicMonitor {
        stop: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
    }

    impl MicMonitor {
        pub fn start() -> Result<Self> {
            let stop = Arc::new(AtomicBool::new(false));
            let stop_bg = Arc::clone(&stop);
            let (tx, rx) = std::sync::mpsc::channel::<Result<()>>();
            let handle = thread::Builder::new()
                .name("opengear-mic-test".into())
                .spawn(move || {
                    let res = run_loop(stop_bg, tx);
                    if let Err(err) = res {
                        tracing::warn!(?err, "Moniteur micro WASAPI arrêté");
                    }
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

        pub fn stop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    impl Drop for MicMonitor {
        fn drop(&mut self) {
            self.stop();
        }
    }

    /// The microphone OpenGear's APO is attached to (the one calibration must measure and the
    /// live test must play back), else the Windows default microphone.
    unsafe fn capture_device(enumerator: &IMMDeviceEnumerator) -> Result<IMMDevice> {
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

    const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
    const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
    const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
        GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

    /// 32-bit IEEE float samples (plain or `WAVE_FORMAT_EXTENSIBLE`): a 32-bit integer mix
    /// format must not be read as floats.
    unsafe fn is_float32(fmt: *const WAVEFORMATEX) -> bool {
        let f = unsafe { &*fmt };
        if f.wBitsPerSample != 32 {
            return false;
        }
        match f.wFormatTag {
            WAVE_FORMAT_IEEE_FLOAT => true,
            WAVE_FORMAT_EXTENSIBLE if f.cbSize >= 22 => {
                let ext = unsafe { &*(fmt as *const WAVEFORMATEXTENSIBLE) };
                let sub = unsafe { std::ptr::addr_of!(ext.SubFormat).read_unaligned() };
                sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
            }
            _ => false,
        }
    }

    fn run_loop(stop: Arc<AtomicBool>, ready: std::sync::mpsc::Sender<Result<()>>) -> Result<()> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let res = run_wasapi(&stop, &ready);
            if let Err(ref e) = res {
                let _ = ready.send(Err(anyhow::anyhow!("{e}")));
            }
            CoUninitialize();
            res
        }
    }

    unsafe fn run_wasapi(
        stop: &AtomicBool,
        ready: &std::sync::mpsc::Sender<Result<()>>,
    ) -> Result<()> {
        let enumerator: IMMDeviceEnumerator =
            match unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) } {
                Ok(e) => e,
                Err(e) => {
                    let msg = format!("IMMDeviceEnumerator indisponible : {e}");
                    let _ = ready.send(Err(anyhow::anyhow!(msg.clone())));
                    bail!(msg);
                }
            };

        let cap_dev = match unsafe { capture_device(&enumerator) } {
            Ok(d) => d,
            Err(e) => {
                let msg = format!("Aucun microphone détecté : {e}");
                let _ = ready.send(Err(anyhow::anyhow!(msg.clone())));
                bail!(msg);
            }
        };
        let ren_dev = match unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) } {
            Ok(d) => d,
            Err(e) => {
                let msg = format!("Aucune sortie casque/haut-parleur par défaut : {e}");
                let _ = ready.send(Err(anyhow::anyhow!(msg.clone())));
                bail!(msg);
            }
        };

        let cap_client: IAudioClient = unsafe { cap_dev.Activate(CLSCTX_ALL, None)? };
        let ren_client: IAudioClient = unsafe { ren_dev.Activate(CLSCTX_ALL, None)? };

        let cap_fmt_ptr = unsafe { cap_client.GetMixFormat()? };
        let frame_bytes = unsafe { (*cap_fmt_ptr).nBlockAlign as usize }.max(1);
        let cap_rate = unsafe { (*cap_fmt_ptr).nSamplesPerSec };

        // 100 ms shared buffer so minor OS scheduling jitter never causes underruns/glitches.
        let buf_100ns = 1_000_000i64;
        let init_cap = unsafe {
            cap_client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, buf_100ns, 0, cap_fmt_ptr, None)
        };
        // Initialize render using the EXACT capture format + WASAPI high-quality auto-converter
        // so sample-rate (e.g. 96 kHz -> 48 kHz) and channel count (mono -> stereo) match 100%.
        let ren_flags =
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        let init_ren = unsafe {
            ren_client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                ren_flags,
                buf_100ns,
                0,
                cap_fmt_ptr,
                None,
            )
        };
        unsafe {
            CoTaskMemFree(Some(cap_fmt_ptr as *const _));
        }
        if let Err(e) = init_cap {
            let msg = format!("Initialisation capture micro WASAPI échouée : {e}");
            let _ = ready.send(Err(anyhow::anyhow!(msg.clone())));
            bail!(msg);
        }
        if let Err(e) = init_ren {
            let msg = format!("Initialisation sortie audio WASAPI échouée : {e}");
            let _ = ready.send(Err(anyhow::anyhow!(msg.clone())));
            bail!(msg);
        }

        let cap_svc: IAudioCaptureClient = unsafe { cap_client.GetService()? };
        let ren_svc: IAudioRenderClient = unsafe { ren_client.GetService()? };
        let ren_buf_frames = unsafe { ren_client.GetBufferSize()? };

        // Pre-fill 20 ms of silence into the render buffer so playback never underruns on start.
        let prefill_frames = ((cap_rate / 50).max(1)).min(ren_buf_frames / 2);
        if let Ok(out_ptr) = unsafe { ren_svc.GetBuffer(prefill_frames) } {
            let _ = unsafe {
                std::ptr::write_bytes(out_ptr, 0, (prefill_frames as usize) * frame_bytes);
                ren_svc.ReleaseBuffer(prefill_frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)
            };
        }

        unsafe {
            cap_client.Start()?;
            ren_client.Start()?;
        }
        let _ = ready.send(Ok(()));

        while !stop.load(Ordering::Acquire) {
            loop {
                let pkt_len = unsafe { cap_svc.GetNextPacketSize().unwrap_or(0) };
                if pkt_len == 0 {
                    break;
                }
                let mut data_ptr = std::ptr::null_mut();
                let mut num_frames = 0u32;
                let mut flags = 0u32;
                if unsafe {
                    cap_svc.GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
                }
                .is_err()
                {
                    break;
                }

                let silent =
                    (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data_ptr.is_null();
                let pad = unsafe { ren_client.GetCurrentPadding().unwrap_or(ren_buf_frames) };
                let avail = ren_buf_frames.saturating_sub(pad);
                let to_write = num_frames.min(avail);

                if to_write > 0
                    && let Ok(out_ptr) = unsafe { ren_svc.GetBuffer(to_write) }
                {
                    let byte_len = (to_write as usize) * frame_bytes;
                    if silent {
                        unsafe {
                            std::ptr::write_bytes(out_ptr, 0, byte_len);
                        }
                        let _ = unsafe {
                            ren_svc.ReleaseBuffer(to_write, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)
                        };
                    } else {
                        unsafe {
                            std::ptr::copy_nonoverlapping(data_ptr, out_ptr, byte_len);
                        }
                        let _ = unsafe { ren_svc.ReleaseBuffer(to_write, 0) };
                    }
                }
                let _ = unsafe { cap_svc.ReleaseBuffer(num_frames) };
            }
            thread::sleep(Duration::from_millis(2));
        }

        let _ = unsafe { cap_client.Stop() };
        let _ = unsafe { ren_client.Stop() };
        Ok(())
    }

    /// Result of Step 1 of the guided calibration wizard (ambient noise + keyboard/mouse clicks).
    #[derive(Debug, Clone, Copy)]
    pub struct NoiseSample {
        pub noise_peak_db: f32,
        pub noise_rms_db: f32,
    }

    /// Result of Step 2 of the guided calibration wizard (voice level + spectral balance -> optimal params).
    #[derive(Debug, Clone, Copy)]
    pub struct CalibrationSummary {
        pub noise_peak_db: f32,
        pub voice_rms_db: f32,
        pub params: crate::voice_dsp::VoiceDspParams,
    }

    /// Capture raw microphone audio for `duration_ms` and measure ambient noise floor + click peaks.
    pub fn measure_noise_step(duration_ms: u64) -> Result<NoiseSample> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let res = run_noise_step(duration_ms);
            CoUninitialize();
            res
        }
    }

    /// Capture raw microphone audio for `duration_ms` during speech and compute optimal voice DSP params.
    pub fn measure_voice_step(noise_peak_db: f32, duration_ms: u64) -> Result<CalibrationSummary> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let res = run_voice_step(noise_peak_db, duration_ms);
            CoUninitialize();
            res
        }
    }

    unsafe fn run_noise_step(duration_ms: u64) -> Result<NoiseSample> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
        let cap_dev = unsafe { capture_device(&enumerator)? };
        let cap_client: IAudioClient = unsafe { cap_dev.Activate(CLSCTX_ALL, None)? };
        let fmt_ptr = unsafe { cap_client.GetMixFormat()? };
        let ch = unsafe { (*fmt_ptr).nChannels as usize }.max(1);
        let float32 = unsafe { is_float32(fmt_ptr) };
        let init = unsafe {
            cap_client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 1_000_000, 0, fmt_ptr, None)
        };
        unsafe {
            CoTaskMemFree(Some(fmt_ptr as *const _));
        }
        init?;
        if !float32 {
            bail!("Format micro 32-bit float requis pour la calibration");
        }
        let cap_svc: IAudioCaptureClient = unsafe { cap_client.GetService()? };
        unsafe {
            cap_client.Start()?;
        }
        let start = std::time::Instant::now();
        let dur = Duration::from_millis(duration_ms.clamp(500, 10_000));
        let warmup = Duration::from_millis(350);
        let mut peaks: Vec<f32> = Vec::with_capacity(400);
        let mut rms_vals: Vec<f32> = Vec::with_capacity(400);
        while start.elapsed() < dur {
            let past_warmup = start.elapsed() >= warmup;
            loop {
                let pkt = unsafe { cap_svc.GetNextPacketSize().unwrap_or(0) };
                if pkt == 0 {
                    break;
                }
                let mut ptr = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                if unsafe { cap_svc.GetBuffer(&mut ptr, &mut frames, &mut flags, None, None) }
                    .is_err()
                {
                    break;
                }
                let silent = (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || ptr.is_null();
                if past_warmup && !silent && frames > 0 {
                    let samples = unsafe {
                        std::slice::from_raw_parts(ptr as *const f32, (frames as usize) * ch)
                    };
                    let mut sum_sq = 0.0f32;
                    let mut peak = 0.0f32;
                    for f in 0..(frames as usize) {
                        let s = samples[f * ch];
                        sum_sq += s * s;
                        peak = peak.max(s.abs());
                    }
                    peaks.push(peak);
                    rms_vals.push((sum_sq / frames as f32).sqrt());
                }
                let _ = unsafe { cap_svc.ReleaseBuffer(frames) };
            }
            thread::sleep(Duration::from_millis(5));
        }
        let _ = unsafe { cap_client.Stop() };
        let to_db = |v: f32| 20.0 * v.max(1e-6).log10();
        peaks.sort_by(|a, b| a.total_cmp(b));
        rms_vals.sort_by(|a, b| a.total_cmp(b));
        let p90 = peaks.get((peaks.len() * 9) / 10).copied().unwrap_or(0.005);
        let r50 = rms_vals.get(rms_vals.len() / 2).copied().unwrap_or(0.002);
        Ok(NoiseSample {
            noise_peak_db: to_db(p90),
            noise_rms_db: to_db(r50),
        })
    }

    unsafe fn run_voice_step(noise_peak_db: f32, duration_ms: u64) -> Result<CalibrationSummary> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
        let cap_dev = unsafe { capture_device(&enumerator)? };
        let cap_client: IAudioClient = unsafe { cap_dev.Activate(CLSCTX_ALL, None)? };
        let fmt_ptr = unsafe { cap_client.GetMixFormat()? };
        let ch = unsafe { (*fmt_ptr).nChannels as usize }.max(1);
        let sr = unsafe { (*fmt_ptr).nSamplesPerSec as f32 }.max(8_000.0);
        let float32 = unsafe { is_float32(fmt_ptr) };
        let init = unsafe {
            cap_client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 1_000_000, 0, fmt_ptr, None)
        };
        unsafe {
            CoTaskMemFree(Some(fmt_ptr as *const _));
        }
        init?;
        if !float32 {
            bail!("Format micro 32-bit float requis pour la calibration");
        }
        let cap_svc: IAudioCaptureClient = unsafe { cap_client.GetService()? };
        unsafe {
            cap_client.Start()?;
        }
        let start = std::time::Instant::now();
        let dur = Duration::from_millis(duration_ms.clamp(500, 10_000));
        let warmup = Duration::from_millis(400);
        let mut all_rms: Vec<f32> = Vec::with_capacity(512);
        let mut all_peaks: Vec<f32> = Vec::with_capacity(512);
        let mut low_e = 0.0f64;
        let mut mid_e = 0.0f64;
        let mut high_e = 0.0f64;
        let mut sib_e = 0.0f64;
        let mut lp1 = 0.0f32;
        let mut lp2 = 0.0f32;
        let mut lp3 = 0.0f32;
        let a_low = 1.0 - (-2.0 * std::f32::consts::PI * 300.0 / sr).exp();
        let a_high = 1.0 - (-2.0 * std::f32::consts::PI * 3000.0 / sr).exp();
        let a_sib = 1.0 - (-2.0 * std::f32::consts::PI * 5500.0 / sr).exp();
        let noise_lin = 10.0f32.powf(noise_peak_db / 20.0);
        let active_thresh = (noise_lin * 0.65).max(0.0025);
        let mut active_frames = 0usize;

        while start.elapsed() < dur {
            let past_warmup = start.elapsed() >= warmup;
            loop {
                let pkt = unsafe { cap_svc.GetNextPacketSize().unwrap_or(0) };
                if pkt == 0 {
                    break;
                }
                let mut ptr = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                if unsafe { cap_svc.GetBuffer(&mut ptr, &mut frames, &mut flags, None, None) }
                    .is_err()
                {
                    break;
                }
                let silent = (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || ptr.is_null();
                if past_warmup && !silent && frames > 0 {
                    let samples = unsafe {
                        std::slice::from_raw_parts(ptr as *const f32, (frames as usize) * ch)
                    };
                    let mut sum_sq = 0.0f32;
                    let mut peak = 0.0f32;
                    for f in 0..(frames as usize) {
                        let s = samples[f * ch];
                        sum_sq += s * s;
                        peak = peak.max(s.abs());
                    }
                    let rms = (sum_sq / frames as f32).sqrt();
                    if rms >= active_thresh {
                        active_frames += 1;
                        all_rms.push(rms);
                        all_peaks.push(peak);
                        for f in 0..(frames as usize) {
                            let s = samples[f * ch];
                            lp1 += a_low * (s - lp1);
                            lp2 += a_high * (s - lp2);
                            lp3 += a_sib * (s - lp3);
                            let low = lp1;
                            let mid = lp2 - lp1;
                            let high = s - lp2;
                            let sib = s - lp3;
                            low_e += f64::from(low * low);
                            mid_e += f64::from(mid * mid);
                            high_e += f64::from(high * high);
                            sib_e += f64::from(sib * sib);
                        }
                    }
                }
                let _ = unsafe { cap_svc.ReleaseBuffer(frames) };
            }
            thread::sleep(Duration::from_millis(5));
        }
        let _ = unsafe { cap_client.Stop() };

        if active_frames < 8 {
            bail!(
                "Aucune voix détectée pendant l'étape 2 — vérifie que ton micro n'est pas coupé (muet) et parle à volume normal."
            );
        }

        let to_db = |v: f32| 20.0 * v.max(1e-6).log10();
        all_rms.sort_by(|a, b| a.total_cmp(b));
        all_peaks.sort_by(|a, b| a.total_cmp(b));
        let speech_rms = all_rms
            .get((all_rms.len() * 6) / 10)
            .copied()
            .unwrap_or(0.08);
        let speech_peak = all_peaks
            .get((all_peaks.len() * 9) / 10)
            .copied()
            .unwrap_or(speech_rms * 3.0);
        let voice_rms_db = to_db(speech_rms);
        let voice_peak_db = to_db(speech_peak);
        if voice_rms_db < -56.0 {
            bail!(
                "Signal vocal trop faible ({voice_rms_db:.0} dBFS) — rapproche-toi du micro ou augmente le volume Windows du micro."
            );
        }

        let total_e = (low_e + mid_e + high_e).max(1e-9);
        let params = super::calibrated_params(&super::VoiceMeasure {
            noise_peak_db,
            voice_rms_db,
            voice_peak_db,
            low_ratio: (low_e / total_e) as f32,
            high_ratio: (high_e / total_e) as f32,
            sib_ratio: (sib_e / total_e) as f32,
        });
        Ok(CalibrationSummary {
            noise_peak_db,
            voice_rms_db,
            params,
        })
    }
}

#[cfg(not(windows))]
mod imp {
    use anyhow::{Result, bail};
    pub struct MicMonitor;
    #[derive(Debug, Clone, Copy)]
    pub struct NoiseSample {
        pub noise_peak_db: f32,
        pub noise_rms_db: f32,
    }
    #[derive(Debug, Clone, Copy)]
    pub struct CalibrationSummary {
        pub noise_peak_db: f32,
        pub voice_rms_db: f32,
        pub params: crate::voice_dsp::VoiceDspParams,
    }
    impl MicMonitor {
        pub fn start() -> Result<Self> {
            bail!("Test micro WASAPI disponible sous Windows uniquement")
        }
        pub fn stop(&mut self) {}
    }
    pub fn measure_noise_step(_duration_ms: u64) -> Result<NoiseSample> {
        bail!("Calibration micro WASAPI disponible sous Windows uniquement")
    }
    pub fn measure_voice_step(
        _noise_peak_db: f32,
        _duration_ms: u64,
    ) -> Result<CalibrationSummary> {
        bail!("Calibration micro WASAPI disponible sous Windows uniquement")
    }
}

pub use imp::{
    CalibrationSummary, MicMonitor, NoiseSample, measure_noise_step, measure_voice_step,
};

/// What the guided calibration measured on the raw (DSP-bypassed) microphone signal.
#[derive(Debug, Clone, Copy)]
pub(crate) struct VoiceMeasure {
    pub noise_peak_db: f32,
    pub voice_rms_db: f32,
    pub voice_peak_db: f32,
    /// Share of speech energy below 300 Hz.
    pub low_ratio: f32,
    /// Share of speech energy above 3 kHz.
    pub high_ratio: f32,
    /// Share of speech energy above 5.5 kHz (sibilance).
    pub sib_ratio: f32,
}

/// Voice DSP settings for a measured microphone and room (pure, unit-tested).
pub(crate) fn calibrated_params(m: &VoiceMeasure) -> crate::voice_dsp::VoiceDspParams {
    // Speech RMS to -18 dBFS, in 0.5 dB steps.
    let gain_db = (((-18.0 - m.voice_rms_db) * 2.0).round() * 0.5).clamp(-4.0, 16.0);
    let post_noise_db = m.noise_peak_db + gain_db;
    let post_voice_db = m.voice_rms_db + gain_db;
    // Gate just above the noise/click peaks, but always at least 8 dB below speech.
    let gate_thresh_db = ((post_noise_db + 3.0)
        .min(post_voice_db - 8.0)
        .clamp(-48.0, -24.0))
    .round();
    let nr_strength_db = if post_noise_db > -36.0 {
        24.0
    } else if post_noise_db > -46.0 {
        20.0
    } else {
        16.0
    };
    let veq_low_db = if m.low_ratio < 0.20 {
        2.5
    } else if m.low_ratio > 0.55 {
        -2.0
    } else {
        1.0
    };
    let veq_high_db = if m.high_ratio < 0.10 {
        3.0
    } else if m.high_ratio > 0.35 {
        -1.0
    } else {
        1.5
    };
    let deesser_thresh_db = if m.sib_ratio > 0.12 {
        -24.0
    } else if m.sib_ratio > 0.05 {
        -20.0
    } else {
        -16.0
    };
    // Crest factor (peak - RMS) -> compressor threshold and ratio.
    let crest_db = (m.voice_peak_db - m.voice_rms_db).clamp(6.0, 22.0);
    let comp_thresh_db = ((-18.0 - (crest_db - 11.0) * 0.4).clamp(-24.0, -14.0)).round();
    let comp_ratio = if crest_db > 15.5 {
        4.0
    } else if crest_db > 11.5 {
        3.0
    } else {
        2.5
    };

    crate::voice_dsp::VoiceDspParams {
        enabled: 1,
        gain_db,
        hpf_enabled: 1,
        hpf_freq_hz: if m.low_ratio > 0.50 { 120.0 } else { 100.0 },
        nr_enabled: 1,
        nr_strength_db,
        gate_enabled: 1,
        gate_thresh_db,
        gate_ratio: 5.0,
        veq_enabled: 1,
        veq_low_db,
        veq_mid_db: 1.0,
        veq_high_db,
        deesser_enabled: 1,
        deesser_thresh_db,
        comp_enabled: 1,
        comp_thresh_db,
        comp_ratio,
        comp_makeup_db: 1.5,
        limiter_boost_db: 1.5,
        ..Default::default()
    }
    .sanitized()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measure(noise_peak_db: f32, voice_rms_db: f32) -> VoiceMeasure {
        VoiceMeasure {
            noise_peak_db,
            voice_rms_db,
            voice_peak_db: voice_rms_db + 12.0,
            low_ratio: 0.3,
            high_ratio: 0.2,
            sib_ratio: 0.08,
        }
    }

    #[test]
    fn quiet_mic_is_boosted_and_gate_stays_below_speech() {
        let p = calibrated_params(&measure(-60.0, -34.0));
        assert_eq!(p.gain_db, 16.0);
        // Speech after gain is -18 dBFS: the gate must sit at least 8 dB under it.
        assert!(p.gate_thresh_db <= -26.0, "gate {}", p.gate_thresh_db);
        assert_eq!(p.enabled, 1);
    }

    #[test]
    fn noisy_room_gets_strongest_noise_reduction_and_bounded_gate() {
        let p = calibrated_params(&measure(-30.0, -20.0));
        assert_eq!(p.nr_strength_db, 24.0);
        assert!((-48.0..=-24.0).contains(&p.gate_thresh_db));
        assert!((-4.0..=16.0).contains(&p.gain_db));
    }

    #[test]
    fn sibilant_voice_lowers_the_deesser_threshold() {
        let mut m = measure(-55.0, -22.0);
        m.sib_ratio = 0.2;
        assert_eq!(calibrated_params(&m).deesser_thresh_db, -24.0);
        m.sib_ratio = 0.01;
        assert_eq!(calibrated_params(&m).deesser_thresh_db, -16.0);
    }
}
