//! Live WASAPI microphone monitor ("Listen to this device" inside OpenGear).
//!
//! Captures from the default Windows capture endpoint (after the OpenGear Voice APO runs
//! inside `audiodg.exe`) and streams it cleanly to the default playback endpoint using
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
        IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eConsole, eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
        CoUninitialize,
    };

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

        let cap_dev = match unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) } {
            Ok(d) => d,
            Err(e) => {
                let msg = format!("Aucun microphone par défaut détecté : {e}");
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
        let cap_dev = unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole)? };
        let cap_client: IAudioClient = unsafe { cap_dev.Activate(CLSCTX_ALL, None)? };
        let fmt_ptr = unsafe { cap_client.GetMixFormat()? };
        let ch = unsafe { (*fmt_ptr).nChannels as usize }.max(1);
        let bits = unsafe { (*fmt_ptr).wBitsPerSample };
        let init = unsafe {
            cap_client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 1_000_000, 0, fmt_ptr, None)
        };
        unsafe {
            CoTaskMemFree(Some(fmt_ptr as *const _));
        }
        init?;
        if bits != 32 {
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
        let cap_dev = unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole)? };
        let cap_client: IAudioClient = unsafe { cap_dev.Activate(CLSCTX_ALL, None)? };
        let fmt_ptr = unsafe { cap_client.GetMixFormat()? };
        let ch = unsafe { (*fmt_ptr).nChannels as usize }.max(1);
        let sr = unsafe { (*fmt_ptr).nSamplesPerSec as f32 }.max(8_000.0);
        let bits = unsafe { (*fmt_ptr).wBitsPerSample };
        let init = unsafe {
            cap_client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 1_000_000, 0, fmt_ptr, None)
        };
        unsafe {
            CoTaskMemFree(Some(fmt_ptr as *const _));
        }
        init?;
        if bits != 32 {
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

        let gain_db = (((-18.0 - voice_rms_db) * 2.0).round() * 0.5).clamp(-4.0, 16.0);
        let post_noise_db = noise_peak_db + gain_db;
        let post_voice_db = voice_rms_db + gain_db;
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

        // Spectral balance -> subtle 3-band Voice EQ + De-Esser threshold
        let total_e = (low_e + mid_e + high_e).max(1e-9);
        let low_ratio = (low_e / total_e) as f32;
        let high_ratio = (high_e / total_e) as f32;
        let sib_ratio = (sib_e / total_e) as f32;
        let veq_low_db = if low_ratio < 0.20 {
            2.5
        } else if low_ratio > 0.55 {
            -2.0
        } else {
            1.0
        };
        let veq_high_db = if high_ratio < 0.10 {
            3.0
        } else if high_ratio > 0.35 {
            -1.0
        } else {
            1.5
        };
        let deesser_thresh_db = if sib_ratio > 0.12 {
            -24.0
        } else if sib_ratio > 0.05 {
            -20.0
        } else {
            -16.0
        };

        // Crest factor (peak - RMS) -> adaptive Compressor threshold & ratio
        let crest_db = (voice_peak_db - voice_rms_db).clamp(6.0, 22.0);
        let comp_thresh_db = ((-18.0 - (crest_db - 11.0) * 0.4).clamp(-24.0, -14.0)).round();
        let comp_ratio = if crest_db > 15.5 {
            4.0
        } else if crest_db > 11.5 {
            3.0
        } else {
            2.5
        };

        let params = crate::voice_dsp::VoiceDspParams {
            enabled: 1,
            gain_db,
            hpf_enabled: 1,
            hpf_freq_hz: if low_ratio > 0.50 { 120.0 } else { 100.0 },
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
        .sanitized();
        Ok(CalibrationSummary {
            noise_peak_db,
            voice_rms_db,
            params,
        })
    }

    /// 4-second universal microphone calibration:
    /// - Seconds 0..2: measures ambient noise floor + keyboard/mouse click peaks
    /// - Seconds 2..4: measures normal speech RMS + rough low/mid/high balance
    ///
    /// Returns optimal [`crate::voice_dsp::VoiceDspParams`] ready for any mic & room.
    pub fn auto_calibrate_4s() -> Result<crate::voice_dsp::VoiceDspParams> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let res = run_calibrate_wasapi();
            CoUninitialize();
            res
        }
    }

    unsafe fn run_calibrate_wasapi() -> Result<crate::voice_dsp::VoiceDspParams> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
        let cap_dev = unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole)? };
        let cap_client: IAudioClient = unsafe { cap_dev.Activate(CLSCTX_ALL, None)? };
        let fmt_ptr = unsafe { cap_client.GetMixFormat()? };
        let ch = unsafe { (*fmt_ptr).nChannels as usize }.max(1);
        let sr = unsafe { (*fmt_ptr).nSamplesPerSec as f32 }.max(8_000.0);
        let bits = unsafe { (*fmt_ptr).wBitsPerSample };
        let init = unsafe {
            cap_client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 1_000_000, 0, fmt_ptr, None)
        };
        unsafe {
            CoTaskMemFree(Some(fmt_ptr as *const _));
        }
        init?;
        if bits != 32 {
            bail!("Format micro 32-bit float requis pour la calibration automatique");
        }
        let cap_svc: IAudioCaptureClient = unsafe { cap_client.GetService()? };
        unsafe {
            cap_client.Start()?;
        }

        let start = std::time::Instant::now();
        let mut noise_peaks: Vec<f32> = Vec::with_capacity(256);
        let mut voice_rms_frames: Vec<f32> = Vec::with_capacity(256);
        let mut low_e = 0.0f64;
        let mut mid_e = 0.0f64;
        let mut high_e = 0.0f64;
        let mut lp1 = 0.0f32;
        let mut lp2 = 0.0f32;
        let a_low = 1.0 - (-2.0 * std::f32::consts::PI * 300.0 / sr).exp();
        let a_high = 1.0 - (-2.0 * std::f32::consts::PI * 3000.0 / sr).exp();

        while start.elapsed() < Duration::from_secs(4) {
            let phase_voice = start.elapsed() >= Duration::from_secs(2);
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
                if !silent && frames > 0 {
                    let samples = unsafe {
                        std::slice::from_raw_parts(ptr as *const f32, (frames as usize) * ch)
                    };
                    let mut sum_sq = 0.0f32;
                    let mut peak = 0.0f32;
                    for f in 0..(frames as usize) {
                        let s = samples[f * ch];
                        sum_sq += s * s;
                        peak = peak.max(s.abs());
                        if phase_voice {
                            lp1 += a_low * (s - lp1);
                            lp2 += a_high * (s - lp2);
                            let low = lp1;
                            let mid = lp2 - lp1;
                            let high = s - lp2;
                            low_e += f64::from(low * low);
                            mid_e += f64::from(mid * mid);
                            high_e += f64::from(high * high);
                        }
                    }
                    let rms = (sum_sq / (frames as f32)).sqrt();
                    if phase_voice {
                        voice_rms_frames.push(rms);
                    } else {
                        noise_peaks.push(peak);
                    }
                }
                let _ = unsafe { cap_svc.ReleaseBuffer(frames) };
            }
            thread::sleep(Duration::from_millis(5));
        }
        let _ = unsafe { cap_client.Stop() };

        let to_db = |v: f32| 20.0 * v.max(1e-6).log10();
        noise_peaks.sort_by(|a, b| a.total_cmp(b));
        let noise_p90 = noise_peaks
            .get((noise_peaks.len() * 9) / 10)
            .copied()
            .unwrap_or(0.005);
        let noise_peak_db = to_db(noise_p90);

        voice_rms_frames.sort_by(|a, b| a.total_cmp(b));
        // Top 30% frames during speech phase represent active spoken syllables
        let speech_rms = voice_rms_frames
            .get((voice_rms_frames.len() * 7) / 10)
            .copied()
            .unwrap_or(0.08);
        let voice_rms_db = to_db(speech_rms);

        // Target broadcast -18 dBFS RMS speech level
        let gain_db = (-18.0 - voice_rms_db).clamp(-4.0, 16.0);
        let post_noise_db = noise_peak_db + gain_db;
        let post_voice_db = voice_rms_db + gain_db;
        // Gate sits safely above noise/clicks and at least 8 dB below speech
        let gate_thresh_db = (post_noise_db + 3.0)
            .min(post_voice_db - 8.0)
            .clamp(-48.0, -24.0);
        // Stronger AI VAD + RNNoise in noisy rooms / loud keyboards
        let nr_strength_db = if post_noise_db > -36.0 {
            24.0
        } else if post_noise_db > -46.0 {
            20.0
        } else {
            16.0
        };

        // Subtle 3-band EQ polish based on spectral balance
        let total_e = (low_e + mid_e + high_e).max(1e-9);
        let low_ratio = (low_e / total_e) as f32;
        let high_ratio = (high_e / total_e) as f32;
        let veq_low_db = if low_ratio < 0.20 {
            2.5
        } else if low_ratio > 0.55 {
            -2.0
        } else {
            1.0
        };
        let veq_high_db = if high_ratio < 0.10 {
            3.0
        } else if high_ratio > 0.35 {
            -1.0
        } else {
            1.5
        };

        Ok(crate::voice_dsp::VoiceDspParams {
            enabled: 1,
            gain_db,
            hpf_enabled: 1,
            hpf_freq_hz: if low_ratio > 0.50 { 120.0 } else { 100.0 },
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
            deesser_thresh_db: -20.0,
            comp_enabled: 1,
            comp_thresh_db: -18.0,
            comp_ratio: 3.0,
            comp_makeup_db: 1.5,
            limiter_boost_db: 1.5,
            ..Default::default()
        }
        .sanitized())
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
    pub fn auto_calibrate_4s() -> Result<crate::voice_dsp::VoiceDspParams> {
        bail!("Calibration micro WASAPI disponible sous Windows uniquement")
    }
}

pub use imp::{
    CalibrationSummary, MicMonitor, NoiseSample, auto_calibrate_4s, measure_noise_step,
    measure_voice_step,
};
