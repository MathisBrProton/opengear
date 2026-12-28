//! Volume, microphone level and voice calibration.

use super::CmdResult;
use crate::audio_ext::{set_endpoint_mute, set_endpoint_volume};
use crate::ui::backend::BackendEngine;
use crate::ui::{BackendMsg, UI_VISIBLE, UserEvent};
use opengear_platform::mic_monitor::{self, MicMeter};
use opengear_platform::voice_analysis::{
    NoiseProfile, TARGET_LUFS, Verification, VoiceMeasure, calibrated_params,
};
use opengear_platform::voice_apo;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use tao::event_loop::EventLoopProxy;

/// Seconds of each recording handed back to the UI for the before/after playback.
const CALIBRATION_CLIP_S: f32 = 6.0;

/// One guided-calibration phase, run on a worker thread. Returns the reply and whether new
/// settings were applied (the backend then reloads the voice device).
fn run_voice_calibration_phase(phase: &str, noise: &Value) -> anyhow::Result<(Value, bool)> {
    match phase {
        // Room noise and keyboard, on the raw microphone: bypass the DSP (live only, never
        // persisted).
        "noise" => {
            voice_apo::begin_calibration_bypass();
            let noise = NoiseProfile::measure(&mic_monitor::record(4_000)?)?;
            Ok((json!({ "noise": noise }), false))
        }
        "voice" => {
            let noise = NoiseProfile::deserialize(noise).map_err(|_| {
                anyhow::anyhow!("Mesure du bruit manquante : relance la calibration.")
            })?;
            let rec = mic_monitor::record(10_000)?;
            let voice = VoiceMeasure::measure(&rec, &noise)?;
            let mut params = calibrated_params(&noise, &voice);
            voice_apo::finish_calibration(&mut params)?;
            let reply = json!({
                "clip": rec.clip(CALIBRATION_CLIP_S),
                "summary": {
                    "issues": voice.issues(),
                    "noise_peak_db": noise.peak_db,
                    "loudness_lufs": voice.loudness_lufs,
                    "snr_db": voice.snr_db,
                    "background_db": voice.background_db,
                    "gain_db": params.gain_db,
                    "gate_thresh_db": params.gate_thresh_db,
                    "nr_strength_db": params.nr_strength_db,
                    "deesser_thresh_db": params.deesser_thresh_db,
                    "comp_thresh_db": params.comp_thresh_db,
                    "comp_ratio": params.comp_ratio,
                    "veq_low_db": params.veq_low_db,
                    "veq_mid_db": params.veq_mid_db,
                    "veq_high_db": params.veq_high_db,
                },
            });
            Ok((reply, true))
        }
        // The same sentences again, as other applications now hear them.
        "verify" => {
            let (rec, processed) = voice_apo::watching_apo(|| mic_monitor::record(6_400));
            let rec = rec?;
            let check = Verification::measure(&rec)?;
            let reply = json!({
                "clip": rec.clip(CALIBRATION_CLIP_S),
                "processed": processed,
                "loudness_lufs": check.loudness_lufs,
                "background_db": check.background_db,
                "target_lufs": TARGET_LUFS,
            });
            Ok((reply, false))
        }
        other => anyhow::bail!("Phase de calibration inconnue : {other}"),
    }
}

impl BackendEngine {
    pub(super) fn audio_cmd(
        &mut self,
        cmd: &str,
        p: &Value,
        proxy: Option<&EventLoopProxy<UserEvent>>,
    ) -> std::result::Result<Option<Value>, String> {
        let answer: CmdResult = match cmd {
            "audio_set_volume" => {
                let is_mic = p["is_mic"].as_bool().unwrap_or(false);
                let pct = p["percent"].as_u64().unwrap_or(50).min(100) as u8;
                set_endpoint_volume(is_mic, pct).map_err(|e| e.to_string())?;
                Ok(self.full_state_json())
            }
            "audio_set_mute" => {
                let is_mic = p["is_mic"].as_bool().unwrap_or(false);
                let muted = p["muted"].as_bool().unwrap_or(false);
                set_endpoint_mute(is_mic, muted).map_err(|e| e.to_string())?;
                Ok(self.full_state_json())
            }
            // Live microphone level, only while its screen is shown: Windows displays "microphone
            // in use" meanwhile. The UI asks again when the levels stop coming.
            "mic_meter" => {
                self.mic_meter = None;
                if p["on"].as_bool().unwrap_or(false) {
                    let proxy = proxy.ok_or("Interface requise")?.clone();
                    let meter = MicMeter::start(move |l| {
                        UI_VISIBLE.load(Ordering::Relaxed)
                            && proxy
                                .send_event(UserEvent::EvalJs(format!(
                                    "window.__ogMicLevel && window.__ogMicLevel({:.1},{:.1});",
                                    l.peak_db, l.rms_db
                                )))
                                .is_ok()
                    });
                    self.mic_meter = Some(meter.map_err(|e| e.to_string())?);
                }
                Ok(json!({}))
            }
            // The recording phases last for seconds: they run on a worker thread
            // (`spawn_voice_calibration`), never here on the backend thread.
            "voice_calibrate_step" => match p["phase"].as_str().unwrap_or("") {
                "cancel" => {
                    voice_apo::cancel_calibration_bypass();
                    Ok(self.full_state_json())
                }
                other => Err(format!("Phase de calibration inconnue : {other}")),
            },
            _ => return Ok(None),
        };
        answer.map(Some)
    }

    /// Run a recording phase of the calibration (4 to 10 s) off the backend thread, which
    /// also drives fan curves and live lighting.
    pub(crate) fn spawn_voice_calibration(&self, id: u64, p: &Value, tx: mpsc::Sender<BackendMsg>) {
        let phase = p["phase"].as_str().unwrap_or("").to_string();
        let noise = p["noise"].clone();
        let worker_tx = tx.clone();
        let spawned = std::thread::Builder::new()
            .name("opengear-voice-calibration".into())
            .spawn(move || {
                let (result, applied) = match run_voice_calibration_phase(&phase, &noise) {
                    Ok((reply, applied)) => (Ok(reply), applied),
                    Err(e) => {
                        // The user's previous settings (and on/off state) go live again.
                        voice_apo::cancel_calibration_bypass();
                        (Err(e.to_string()), false)
                    }
                };
                let _ = worker_tx.send(BackendMsg::VoiceCalibrationDone {
                    id,
                    result,
                    applied,
                });
            });
        if let Err(e) = spawned {
            let _ = tx.send(BackendMsg::VoiceCalibrationDone {
                id,
                result: Err(format!("Calibration impossible : {e}")),
                applied: false,
            });
        }
    }
}
