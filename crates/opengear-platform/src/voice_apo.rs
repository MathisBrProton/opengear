//! Vendor-neutral OpenGear Voice APO controller & `VoiceMicDriver`.
//!
//! Works with ANY Windows microphone — zero vendor driver (G HUB / iCUE / Synapse) required.
//! Publishes real-time [`VoiceDspParams`] to:
//! 1. Shared memory (`Global\OpenGearVoiceApoState`) for instant lock-free updates in `audiodg.exe`
//! 2. `%ProgramData%\OpenGear\voice_apo.bin` so settings persist across reboots before the UI starts
//!
//! And manages COM / `AudioProcessingObjects` registration + per-endpoint `FxProperties` attachment
//! (with automatic backup/restore of any previous APO CLSID).

use crate::mic_monitor::MicMonitor;
use crate::voice_dsp::{
    HEARTBEAT_WORD, NR_DEEP_FILTER, NR_MAX_DB, NR_RNNOISE, PARAMS_WORDS, SEQ_WORD, VoiceDspParams,
};
use anyhow::{Context, Result, bail};
use opengear_core::driver::{
    ChoiceOption, Connection, Device, DeviceInfo, DeviceKind, DeviceSpec, DeviceStatus, Driver,
    Section, Setting, Value,
};
use std::path::{Path, PathBuf};

/// COM CLSID of `opengear_audio_apo.dll`.
pub const OPENGEAR_APO_CLSID_STR: &str = "{A7E3C910-5B2F-4E8A-9C1D-7F3E2A1B4C5D}";
pub const OPENGEAR_APO_DLL_NAME: &str = "opengear_audio_apo.dll";
pub const SHARED_MEM_NAME: &str = "Global\\OpenGearVoiceApoState";

const S_TARGET_MIC: &str = "voice.apo.target_mic";
const S_MIC_TEST: &str = "voice.apo.mic_test";
const S_ENABLE: &str = "voice.apo.enable";
const S_PRESET: &str = "voice.apo.preset";
const S_GAIN: &str = "voice.apo.gain_db";
const S_HPF_ENABLE: &str = "voice.apo.hpf_enable";
const S_HPF_FREQ: &str = "voice.apo.hpf_freq";
const S_NR_ENABLE: &str = "voice.apo.nr_enable";
const S_NR_MODEL: &str = "voice.apo.nr_model";
const S_NR_STRENGTH: &str = "voice.apo.nr_strength";
const S_GATE_ENABLE: &str = "voice.apo.gate_enable";
const S_GATE_THRESH: &str = "voice.apo.gate_thresh";
const S_VEQ_ENABLE: &str = "voice.apo.veq_enable";
const S_VEQ_LOW: &str = "voice.apo.veq_low";
const S_VEQ_MID: &str = "voice.apo.veq_mid";
const S_VEQ_HIGH: &str = "voice.apo.veq_high";
const S_DEESSER_ENABLE: &str = "voice.apo.deesser_enable";
const S_DEESSER_THRESH: &str = "voice.apo.deesser_thresh";
const S_COMP_ENABLE: &str = "voice.apo.comp_enable";
const S_COMP_THRESH: &str = "voice.apo.comp_thresh";
const S_COMP_RATIO: &str = "voice.apo.comp_ratio";
const S_LIMITER_BOOST: &str = "voice.apo.limiter_boost";
/// Options of [`S_NR_MODEL`].
const MODEL_DEEP_FILTER: &str = "deepfilternet3";
const MODEL_RNNOISE: &str = "rnnoise";

pub fn programdata_opengear_dir() -> PathBuf {
    let base = std::env::var("ProgramData")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| r"C:\ProgramData".to_string());
    PathBuf::from(base).join("OpenGear")
}

/// Admin-only folder holding `opengear_audio_apo.dll`, which `audiodg.exe` (`LOCAL SERVICE`)
/// loads. Never `%ProgramData%` or `%LOCALAPPDATA%`: standard users can create (and then own)
/// folders there, so they could swap the DLL and run code inside `audiodg.exe`.
pub fn apo_install_dir() -> PathBuf {
    crate::program_files_dir().join("OpenGear")
}

pub fn installed_apo_dll_path() -> PathBuf {
    apo_install_dir().join(OPENGEAR_APO_DLL_NAME)
}

pub fn config_file_path() -> PathBuf {
    programdata_opengear_dir().join("voice_apo.bin")
}

pub fn load_persisted_params() -> VoiceDspParams {
    std::fs::read(config_file_path())
        .ok()
        .and_then(|bytes| VoiceDspParams::from_bytes(&bytes))
        .unwrap_or_default()
}

/// Effect slot of a capture endpoint's `FxProperties` that hosts the OpenGear APO.
///
/// Windows 8.1+ drivers declare stream / mode / endpoint effects (`PKEY_FX_StreamEffectClsid`,
/// `ModeEffectClsid`, `EndpointEffectClsid`); older drivers the legacy pre-mix "LFX"
/// (`PKEY_FX_PreMixEffectClsid`). Each slot holds one APO per endpoint, so taking a slot the
/// driver already uses would silently remove its processing (e.g. a laptop mic-array
/// beamformer).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FxSlot {
    Lfx,
    Sfx,
    Mfx,
    Efx,
}

/// Effect CLSIDs an endpoint's `FxProperties` already declares (`None`: value absent; a value
/// present but empty, null or not a string is `Some`, possibly empty).
#[derive(Clone, Debug, Default)]
pub(crate) struct ExistingFx {
    pub lfx: Option<String>,
    pub sfx: Option<String>,
    pub mfx: Option<String>,
    pub efx: Option<String>,
    pub composite_sfx: Option<String>,
    pub composite_mfx: Option<String>,
    pub composite_efx: Option<String>,
}

pub(crate) fn is_opengear_clsid(value: &str) -> bool {
    value
        .to_ascii_lowercase()
        .contains(&OPENGEAR_APO_CLSID_STR.to_ascii_lowercase())
}

/// A slot value that belongs to someone else: non-empty, not the null GUID, not OpenGear.
fn is_foreign_effect(value: &Option<String>) -> bool {
    value.as_deref().is_some_and(|v| {
        let v = v.trim();
        let null_guid = v.chars().all(|c| matches!(c, '0' | '-' | '{' | '}' | '\0'));
        !v.is_empty() && !null_guid && !is_opengear_clsid(v)
    })
}

/// Where to register the APO on an endpoint, or why it must not be attached there.
///
/// One slot only, in the style the endpoint already uses. Any new-style value present (SFX,
/// MFX, EFX or a composite list, even empty or the null GUID) makes it a new-style endpoint:
/// a free EFX (runs on every capture stream, RAW included), else a free SFX, else a free MFX,
/// where empty, the null GUID and OpenGear's own CLSID count as free. Only when no new-style
/// value exists at all is the legacy LFX used. Writing the other style too would make Windows
/// pick between two registrations, and a vendor effect is never replaced: when no matching
/// slot is free, attach is refused.
pub(crate) fn choose_fx_slot(existing: &ExistingFx) -> Result<FxSlot> {
    let new_style = [
        &existing.sfx,
        &existing.mfx,
        &existing.efx,
        &existing.composite_sfx,
        &existing.composite_mfx,
        &existing.composite_efx,
    ]
    .iter()
    .any(|v| v.is_some());
    let sfx_taken = is_foreign_effect(&existing.sfx) || is_foreign_effect(&existing.composite_sfx);
    let mfx_taken = is_foreign_effect(&existing.mfx) || is_foreign_effect(&existing.composite_mfx);
    let efx_taken = is_foreign_effect(&existing.efx) || is_foreign_effect(&existing.composite_efx);
    if new_style {
        return [
            (FxSlot::Efx, efx_taken),
            (FxSlot::Sfx, sfx_taken),
            (FxSlot::Mfx, mfx_taken),
        ]
        .into_iter()
        .find_map(|(slot, taken)| (!taken).then_some(slot))
        .context(
            "Ce micro utilise déjà des effets audio du constructeur sur tous les emplacements \
             (SFX, MFX, EFX) : OpenGear refuse de les remplacer pour ne pas couper le traitement \
             du pilote (ex. formation de faisceau des micros de portable). Désactive les \
             améliorations audio de ce micro dans Windows ou choisis un autre micro.",
        );
    }
    if is_foreign_effect(&existing.lfx) {
        bail!(
            "Ce micro utilise déjà un effet audio du constructeur (emplacement LFX) : OpenGear \
             refuse de le remplacer pour ne pas couper le traitement du pilote. Désactive les \
             améliorations audio de ce micro dans Windows ou choisis un autre micro."
        );
    }
    Ok(FxSlot::Lfx)
}

/// How long after the last heartbeat change the APO still counts as running.
pub(crate) const APO_ALIVE_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);

/// Liveness of the APO inside `audiodg.exe`, from its shared-memory heartbeat counter. The
/// counter keeps its last value once audiodg.exe stops, so only a *change* proves activity,
/// and only a change between two readings at most [`APO_ALIVE_WINDOW`] apart is recent.
#[derive(Debug, Default)]
pub(crate) struct HeartbeatWatch {
    last: Option<(u32, std::time::Instant)>,
    changed_at: Option<std::time::Instant>,
}

impl HeartbeatWatch {
    /// Record a reading; returns whether the counter changed within the last window.
    pub fn observe(&mut self, value: u32, now: std::time::Instant) -> bool {
        if let Some((prev, at)) = self.last
            && value != prev
            && now.saturating_duration_since(at) <= APO_ALIVE_WINDOW
        {
            self.changed_at = Some(now);
        }
        self.last = Some((value, now));
        self.changed_at
            .is_some_and(|t| now.saturating_duration_since(t) <= APO_ALIVE_WINDOW)
    }

    /// The previous reading is too old (or missing) to compare with a new one.
    pub fn needs_fresh_pair(&self, now: std::time::Instant) -> bool {
        self.last
            .is_none_or(|(_, at)| now.saturating_duration_since(at) > APO_ALIVE_WINDOW)
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::registry::{
        self, MMDEVICES_CAPTURE, capture_fx_key, delete_value, read_dword, read_raw, read_sz,
        set_dword, set_multi_sz, set_raw, set_sz, to_wide,
    };
    use std::ffi::c_void;
    use std::os::windows::process::CommandExt;
    use std::sync::atomic::{AtomicU32, Ordering, fence};
    use std::sync::{Mutex, OnceLock};
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::SECURITY_ATTRIBUTES;
    use windows::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_ALL_ACCESS, MapViewOfFile, PAGE_READWRITE,
    };
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CLASSES_ROOT, HKEY_LOCAL_MACHINE, REG_NONE, RegDeleteTreeW,
    };
    use windows::core::PCWSTR;

    const PKEY_FRIENDLY_NAME: &str = "{a45c254e-df1c-4efd-8020-67d146a850e0},14";
    const PKEY_DEVICE_DESC: &str = "{a45c254e-df1c-4efd-8020-67d146a850e0},2";
    const PKEY_IFACE_NAME: &str = "{b3f8fa53-0004-438e-9003-51a46e139bfc},6";
    const PKEY_FX_ASSOCIATION: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},0";
    const KSNODETYPE_MICROPHONE: &str = "{DFF21BE1-F70F-11D0-B917-00A0C9223196}";
    // Effect CLSID slots (`PKEY_FX_*` in audioenginebaseapo.h / windows-rs `Media::Audio::Apo`).
    /// `PKEY_FX_PreMixEffectClsid` (legacy LFX, pre-Windows 8.1 drivers).
    const PKEY_FX_LFX_CLSID: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},1";
    /// `PKEY_FX_StreamEffectClsid` (SFX, Windows 8.1+).
    const PKEY_FX_SFX_CLSID: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},5";
    /// `PKEY_FX_ModeEffectClsid` (MFX, Windows 8.1+).
    const PKEY_FX_MFX_CLSID: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},6";
    /// `PKEY_FX_EndpointEffectClsid` (EFX, Windows 8.1+).
    const PKEY_FX_EFX_CLSID: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},7";
    /// `PKEY_CompositeFX_{Stream,Mode,Endpoint}EffectClsid` (Windows 11 multi-APO lists).
    const PKEY_FX_COMPOSITE_SFX: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},13";
    const PKEY_FX_COMPOSITE_MFX: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},14";
    const PKEY_FX_COMPOSITE_EFX: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},15";
    /// `PKEY_{SFX,MFX,EFX}_ProcessingModes_Supported_For_Streaming`.
    const PKEY_FX_SFX_MODES: &str = "{d3993a3f-99c2-4402-b5ec-a92a0367664b},5";
    const PKEY_FX_MFX_MODES: &str = "{d3993a3f-99c2-4402-b5ec-a92a0367664b},6";
    const PKEY_FX_EFX_MODES: &str = "{d3993a3f-99c2-4402-b5ec-a92a0367664b},7";
    const PKEY_DISABLE_SYSFX: &str = "{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},5";
    const AUDIO_SIGNALPROCESSINGMODE_DEFAULT: &str = "{C18E2F7E-933D-4965-B7D1-1EEF228D2AF3}";
    const AUDIO_SIGNALPROCESSINGMODE_SPEECH: &str = "{FC1CFC9B-B9D6-4CFA-B5E0-4BB2166878B2}";
    const AUDIO_SIGNALPROCESSINGMODE_COMM: &str = "{98951333-B9CD-48B1-A0A3-FF40682D73F7}";
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// Slots OpenGear may have written its CLSID into (this version: exactly one per attach;
    /// older versions wrote both EFX and LFX), for detection and cleanup on detach.
    const OUR_CLSID_KEYS: [&str; 4] = [
        PKEY_FX_LFX_CLSID,
        PKEY_FX_SFX_CLSID,
        PKEY_FX_MFX_CLSID,
        PKEY_FX_EFX_CLSID,
    ];

    /// Endpoint FX values attach may overwrite, with the name of their backup value. A backup of
    /// type `REG_NONE` records that the value did not exist (deleted on detach). The names are
    /// those of earlier versions, so their backups are restored too.
    const FX_BACKUPS: [(&str, &str); 9] = [
        (PKEY_FX_LFX_CLSID, "OpenGearBackup_LFX"),
        (PKEY_FX_SFX_CLSID, "OpenGearBackup_SFX"),
        (PKEY_FX_MFX_CLSID, "OpenGearBackup_MFX"),
        (PKEY_FX_EFX_CLSID, "OpenGearBackup_EFX"),
        (PKEY_FX_SFX_MODES, "OpenGearBackup_SFX_Modes"),
        (PKEY_FX_MFX_MODES, "OpenGearBackup_MFX_Modes"),
        (PKEY_FX_EFX_MODES, "OpenGearBackup_EFX_Modes"),
        (PKEY_DISABLE_SYSFX, "OpenGearBackup_DisableSysFx"),
        (PKEY_FX_ASSOCIATION, "OpenGearBackup_FxAssociation"),
    ];

    /// Owner + DACL (SDDL) of `FxProperties` before OpenGear took ownership of it.
    const SECURITY_BACKUP: &str = "OpenGearBackup_Security";

    struct SharedMemSlot {
        _handle: isize,
        ptr: *mut u8,
    }
    unsafe impl Send for SharedMemSlot {}

    static SHARED_MEM: OnceLock<Mutex<Option<SharedMemSlot>>> = OnceLock::new();

    /// SYSTEM + Administrators: all access; LOCAL SERVICE: read + write; inheritance blocked.
    const SHARED_MEM_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;LS)";
    const SDDL_REVISION_1: u32 = 1;

    #[link(name = "advapi32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            string_sd: *const u16,
            revision: u32,
            sd: *mut *mut c_void,
            sd_len: *mut u32,
        ) -> i32;
    }

    #[link(name = "kernel32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn LocalFree(hmem: *mut c_void) -> *mut c_void;
    }

    /// Registry value holding the CLSID of `slot`, and its processing-modes value (none for LFX).
    fn slot_keys(slot: FxSlot) -> (&'static str, Option<&'static str>) {
        match slot {
            FxSlot::Lfx => (PKEY_FX_LFX_CLSID, None),
            FxSlot::Sfx => (PKEY_FX_SFX_CLSID, Some(PKEY_FX_SFX_MODES)),
            FxSlot::Mfx => (PKEY_FX_MFX_CLSID, Some(PKEY_FX_MFX_MODES)),
            FxSlot::Efx => (PKEY_FX_EFX_CLSID, Some(PKEY_FX_EFX_MODES)),
        }
    }

    fn read_existing_fx(root: HKEY, fx_key: &str) -> ExistingFx {
        // Present but not a string still marks the slot as declared.
        let get = |name| {
            read_sz(root, fx_key, name)
                .or_else(|| read_raw(root, fx_key, name).map(|_| String::new()))
        };
        ExistingFx {
            lfx: get(PKEY_FX_LFX_CLSID),
            sfx: get(PKEY_FX_SFX_CLSID),
            mfx: get(PKEY_FX_MFX_CLSID),
            efx: get(PKEY_FX_EFX_CLSID),
            composite_sfx: get(PKEY_FX_COMPOSITE_SFX),
            composite_mfx: get(PKEY_FX_COMPOSITE_MFX),
            composite_efx: get(PKEY_FX_COMPOSITE_EFX),
        }
    }

    fn holds_our_clsid(root: HKEY, fx_key: &str, name: &str) -> bool {
        read_sz(root, fx_key, name).is_some_and(|v| is_opengear_clsid(&v))
    }

    /// Save each of `names` (all listed in [`FX_BACKUPS`]) once: an existing backup is the
    /// original, a second attach must not replace it with OpenGear's own values.
    fn backup_fx_settings(root: HKEY, fx_key: &str, names: &[&str]) -> Result<()> {
        for (name, backup) in FX_BACKUPS {
            if !names.contains(&name) || read_raw(root, fx_key, backup).is_some() {
                continue;
            }
            let (vtype, data) = read_raw(root, fx_key, name).unwrap_or((REG_NONE, Vec::new()));
            set_raw(root, fx_key, Some(backup), vtype, &data)
                .with_context(|| format!("Sauvegarde de {name} impossible"))?;
        }
        Ok(())
    }

    /// Put back every value saved by [`backup_fx_settings`] exactly (type and bytes), then drop
    /// any OpenGear CLSID older versions wrote without a backup. Returns whether everything was
    /// restored (a failed value keeps its backup for the next detach).
    fn restore_fx_settings(root: HKEY, fx_key: &str) -> bool {
        let mut all_ok = true;
        for (name, backup) in FX_BACKUPS {
            let Some((vtype, data)) = read_raw(root, fx_key, backup) else {
                continue;
            };
            let restored = if vtype == REG_NONE {
                delete_value(root, fx_key, name);
                read_raw(root, fx_key, name).is_none()
            } else {
                set_raw(root, fx_key, Some(name), vtype, &data).is_ok()
            };
            if restored {
                delete_value(root, fx_key, backup);
            } else {
                all_ok = false;
                tracing::warn!("Restauration de {fx_key}\\{name} échouée, sauvegarde conservée");
            }
        }
        for name in OUR_CLSID_KEYS {
            if holds_our_clsid(root, fx_key, name) {
                delete_value(root, fx_key, name);
                all_ok &= !holds_our_clsid(root, fx_key, name);
            }
        }
        all_ok
    }

    /// Record the key's original owner + DACL, once (later attaches see OpenGear's own rights).
    fn backup_key_security(root: HKEY, fx_key: &str, original_sddl: &str) -> Result<()> {
        if read_raw(root, fx_key, SECURITY_BACKUP).is_some() {
            return Ok(());
        }
        set_sz(root, fx_key, Some(SECURITY_BACKUP), original_sddl)
            .context("Sauvegarde des droits du micro impossible")
    }

    /// Give the key back its original owner (`TrustedInstaller` on stock Windows) and DACL. The
    /// backup value is removed first, while the key is still writable; it is written back if
    /// the restore fails so the next detach retries.
    fn restore_key_security(root: HKEY, fx_key: &str) {
        let Some(sddl) = read_sz(root, fx_key, SECURITY_BACKUP) else {
            return;
        };
        delete_value(root, fx_key, SECURITY_BACKUP);
        if let Err(e) = registry::write_key_sddl(root, fx_key, &sddl) {
            tracing::warn!("Droits d'origine de {fx_key} non restaurés : {e:#}");
            let _ = set_sz(root, fx_key, Some(SECURITY_BACKUP), &sddl);
        }
    }

    /// Back up then write the values that register the APO in `slot` (and only that slot).
    fn write_attach_values(root: HKEY, fx_key: &str, slot: FxSlot) -> Result<()> {
        let (clsid_key, modes_key) = slot_keys(slot);
        // A vendor association is left alone; it is only filled in when missing.
        let set_association = read_raw(root, fx_key, PKEY_FX_ASSOCIATION).is_none();
        let mut names = vec![clsid_key, PKEY_DISABLE_SYSFX];
        names.extend(modes_key);
        if set_association {
            names.push(PKEY_FX_ASSOCIATION);
        }
        backup_fx_settings(root, fx_key, &names)?;
        // System effects must be enabled for audiodg.exe to load any APO.
        let _ = set_dword(root, fx_key, PKEY_DISABLE_SYSFX, 0);
        if set_association {
            let _ = set_sz(
                root,
                fx_key,
                Some(PKEY_FX_ASSOCIATION),
                KSNODETYPE_MICROPHONE,
            );
        }
        set_sz(root, fx_key, Some(clsid_key), OPENGEAR_APO_CLSID_STR)?;
        if let Some(modes_key) = modes_key {
            set_multi_sz(
                root,
                fx_key,
                modes_key,
                &[
                    AUDIO_SIGNALPROCESSINGMODE_DEFAULT,
                    AUDIO_SIGNALPROCESSINGMODE_SPEECH,
                    AUDIO_SIGNALPROCESSINGMODE_COMM,
                ],
            )?;
        }
        Ok(())
    }

    pub fn publish_shared_memory(params: &VoiceDspParams) {
        let cell = SHARED_MEM.get_or_init(|| Mutex::new(None));
        let Ok(mut guard) = cell.lock() else {
            return;
        };
        if guard.is_none() {
            let name_w = to_wide(SHARED_MEM_NAME);
            let sz = std::mem::size_of::<VoiceDspParams>() as u32;
            // Protected DACL: SYSTEM + Administrators full, LOCAL SERVICE (audiodg.exe) read +
            // write (the APO bumps the heartbeat). Nobody else may map it: the params steer the
            // mic signal of every app. Never a NULL DACL.
            let sddl = to_wide(SHARED_MEM_SDDL);
            let mut sd: *mut c_void = std::ptr::null_mut();
            if unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    std::ptr::null_mut(),
                )
            } == 0
                || sd.is_null()
            {
                tracing::warn!("Descripteur de sécurité de la mémoire partagée voix invalide");
                return;
            }
            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: false.into(),
            };
            let h = unsafe {
                CreateFileMappingW(
                    HANDLE(-1isize as *mut c_void),
                    Some(&sa),
                    PAGE_READWRITE,
                    0,
                    sz,
                    PCWSTR(name_w.as_ptr()),
                )
            };
            unsafe {
                LocalFree(sd);
            }
            if let Err(e) = &h {
                // `Global\` objects need SeCreateGlobalPrivilege (elevated OpenGear): without it,
                // live updates stop and audiodg.exe only reads voice_apo.bin at stream start.
                tracing::warn!(
                    "Mémoire partagée Voice APO indisponible ({e}) : réglages appliqués au prochain démarrage du flux micro"
                );
            }
            if let Ok(handle) = h {
                let view = unsafe { MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, sz as usize) };
                if !view.Value.is_null() {
                    *guard = Some(SharedMemSlot {
                        _handle: handle.0 as isize,
                        ptr: view.Value as *mut u8,
                    });
                } else {
                    unsafe {
                        let _ = CloseHandle(handle);
                    }
                }
            }
        }
        if let Some(slot) = guard.as_ref() {
            let bytes = params.to_bytes();
            let word = |i: usize| {
                u32::from_le_bytes([
                    bytes[i * 4],
                    bytes[i * 4 + 1],
                    bytes[i * 4 + 2],
                    bytes[i * 4 + 3],
                ])
            };
            let words = slot.ptr as *const AtomicU32;
            let final_seq = word(SEQ_WORD) & !1;
            // Seqlock writer: `seq` is odd while the block changes, so audiodg.exe never applies
            // a half-written block. The heartbeat word belongs to the APO and is left alone.
            unsafe {
                let seq = &*words.add(SEQ_WORD);
                seq.store(final_seq | 1, Ordering::Relaxed);
                fence(Ordering::Release);
                for i in (0..PARAMS_WORDS).filter(|&i| i != SEQ_WORD && i != HEARTBEAT_WORD) {
                    (*words.add(i)).store(word(i), Ordering::Relaxed);
                }
                seq.store(final_seq, Ordering::Release);
            }
        }
    }

    /// Grant `NT AUTHORITY\LOCAL SERVICE` (`*S-1-5-19`, which `audiodg.exe` runs under)
    /// and `Everyone` (`*S-1-1-0`) Read & Execute on `C:\ProgramData\OpenGear` so `audiodg.exe`
    /// can always read `voice_apo.bin` (the DLL itself lives in `%ProgramFiles%`).
    fn grant_audio_service_read_acl(path: &Path) {
        let _ = std::process::Command::new("icacls")
            .arg(path)
            .args([
                "/grant",
                "*S-1-5-19:(OI)(CI)RX",
                "/grant",
                "*S-1-1-0:(OI)(CI)RX",
                "/T",
                "/Q",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }

    /// Copy `src_dll` to `%ProgramFiles%\OpenGear\opengear_audio_apo.dll` and register the COM sAPO.
    pub fn install_and_register_apo_dll(src_dll: &Path) -> Result<PathBuf> {
        if !crate::is_elevated() {
            bail!("Droits administrateur requis pour installer le moteur audio OpenGear.");
        }
        let dir = apo_install_dir();
        std::fs::create_dir_all(&dir)?;
        // Pre-1.0 builds installed the DLL in user-creatable %ProgramData%: drop that copy
        // (best effort, audiodg.exe may still hold it until the audio service restarts).
        let _ = std::fs::remove_file(programdata_opengear_dir().join(OPENGEAR_APO_DLL_NAME));
        let dst = installed_apo_dll_path();
        let mut replaced_locked = false;
        if src_dll.exists() && src_dll != dst && std::fs::copy(src_dll, &dst).is_err() {
            // If audiodg.exe holds the old DLL open, rename it out of the way first.
            let old = dir.join("opengear_audio_apo.dll.old");
            let _ = std::fs::remove_file(&old);
            let _ = std::fs::rename(&dst, &old);
            if std::fs::copy(src_dll, &dst).is_err() && !dst.exists() {
                bail!("Impossible de copier {}", dst.display());
            }
            replaced_locked = true;
        }
        if !dst.exists() {
            bail!("DLL OpenGear Audio APO introuvable : {}", dst.display());
        }
        register_apo_com(&dst)?;
        if replaced_locked {
            restart_audio_service();
        }
        Ok(dst)
    }

    pub fn register_apo_com(dll_path: &Path) -> Result<()> {
        let dll_str = dll_path.to_string_lossy();
        let clsid_key = format!(r"CLSID\{OPENGEAR_APO_CLSID_STR}");
        let inproc_key = format!(r"{clsid_key}\InprocServer32");
        set_sz(
            HKEY_CLASSES_ROOT,
            &clsid_key,
            None,
            "OpenGear Voice DSP Audio Processing Object",
        )?;
        set_sz(HKEY_CLASSES_ROOT, &inproc_key, None, &dll_str)?;
        set_sz(
            HKEY_CLASSES_ROOT,
            &inproc_key,
            Some("ThreadingModel"),
            "Both",
        )?;

        let apo_key = format!(
            r"SOFTWARE\Classes\AudioEngine\AudioProcessingObjects\{OPENGEAR_APO_CLSID_STR}"
        );
        set_sz(
            HKEY_LOCAL_MACHINE,
            &apo_key,
            Some("FriendlyName"),
            "OpenGear Voice DSP APO",
        )?;
        set_sz(
            HKEY_LOCAL_MACHINE,
            &apo_key,
            Some("Copyright"),
            "OpenGear Contributors",
        )?;
        set_dword(HKEY_LOCAL_MACHINE, &apo_key, "MajorVersion", 1)?;
        set_dword(HKEY_LOCAL_MACHINE, &apo_key, "MinorVersion", 0)?;
        // APO_FLAG_INPLACE (1) | SAMPLESPERFRAME (2) | FRAMESPERSECOND (4) | BITSPERSAMPLE (8) = 0x0F
        set_dword(HKEY_LOCAL_MACHINE, &apo_key, "Flags", 0x0F)?;
        set_dword(HKEY_LOCAL_MACHINE, &apo_key, "MinInputConnections", 1)?;
        set_dword(HKEY_LOCAL_MACHINE, &apo_key, "MaxInputConnections", 1)?;
        set_dword(HKEY_LOCAL_MACHINE, &apo_key, "MinOutputConnections", 1)?;
        set_dword(HKEY_LOCAL_MACHINE, &apo_key, "MaxOutputConnections", 1)?;
        set_dword(HKEY_LOCAL_MACHINE, &apo_key, "MaxInstances", 0xFFFF_FFFF)?;
        set_dword(HKEY_LOCAL_MACHINE, &apo_key, "NumAPOInterfaces", 1)?;
        set_sz(
            HKEY_LOCAL_MACHINE,
            &apo_key,
            Some("APOInterface0"),
            "{FD7F2B29-24D0-4B5C-B177-592C39F9CA10}",
        )?;
        Ok(())
    }

    pub fn list_active_capture_endpoints() -> Vec<(String, String)> {
        let mut out = Vec::new();
        for guid in registry::subkeys(HKEY_LOCAL_MACHINE, MMDEVICES_CAPTURE) {
            let ep_key = format!(r"{MMDEVICES_CAPTURE}\{guid}");
            if read_dword(HKEY_LOCAL_MACHINE, &ep_key, "DeviceState") != Some(1) {
                continue;
            }
            let props_key = format!(r"{ep_key}\Properties");
            let desc = read_sz(HKEY_LOCAL_MACHINE, &props_key, PKEY_DEVICE_DESC)
                .or_else(|| read_sz(HKEY_LOCAL_MACHINE, &props_key, PKEY_FRIENDLY_NAME))
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| guid.clone());
            let iface = read_sz(HKEY_LOCAL_MACHINE, &props_key, PKEY_IFACE_NAME)
                .filter(|s| !s.trim().is_empty());
            let name = match iface {
                Some(ifn)
                    if !desc
                        .to_ascii_lowercase()
                        .contains(&ifn.to_ascii_lowercase()) =>
                {
                    format!("{desc} ({ifn})")
                }
                _ => desc,
            };
            out.push((guid, name));
        }
        out
    }

    pub fn read_apo_heartbeat() -> u32 {
        let cell = SHARED_MEM.get_or_init(|| Mutex::new(None));
        let Ok(guard) = cell.lock() else {
            return 0;
        };
        if let Some(slot) = guard.as_ref() {
            let words = slot.ptr as *const AtomicU32;
            return unsafe { (*words.add(HEARTBEAT_WORD)).load(Ordering::Relaxed) };
        }
        0
    }

    /// The capture endpoint carrying the APO, whatever its `DeviceState` (an unplugged USB mic
    /// keeps its `FxProperties`).
    pub fn attached_endpoint_guid() -> Option<String> {
        attached_endpoint_under(HKEY_LOCAL_MACHINE, MMDEVICES_CAPTURE)
    }

    fn endpoint_fx_key(capture_root: &str, guid: &str) -> String {
        format!(r"{capture_root}\{guid}\FxProperties")
    }

    fn attached_endpoint_under(root: HKEY, capture_root: &str) -> Option<String> {
        registry::subkeys(root, capture_root)
            .into_iter()
            .find(|guid| {
                let fx_key = endpoint_fx_key(capture_root, guid);
                OUR_CLSID_KEYS
                    .iter()
                    .any(|k| holds_our_clsid(root, &fx_key, k))
            })
    }

    /// `MMDevices\...\FxProperties` is owned by `TrustedInstaller`/`SYSTEM` by default on
    /// Windows 10/11: take ownership for `BUILTIN\Administrators` and grant them full access.
    /// Attach records the original owner + DACL first; detach puts them back.
    fn ensure_fx_key_writable(subkey: &str) -> Result<()> {
        if !crate::is_elevated() {
            bail!("Droits administrateur requis pour attacher l'APO audio sur ce micro.");
        }
        registry::take_ownership_for_admins(subkey)
    }

    /// Restarting Audiosrv forces audiodg.exe to reload FxProperties immediately. It takes
    /// seconds, so it runs in the background: the caller (OpenGear's backend thread, which also
    /// drives fan curves) must not wait for it.
    fn restart_audio_service() {
        let spawned = std::thread::Builder::new()
            .name("opengear-audiosrv-restart".into())
            .spawn(restart_audio_service_blocking);
        if let Err(e) = spawned {
            tracing::warn!("Redémarrage du service audio Windows impossible : {e}");
        }
    }

    fn restart_audio_service_blocking() {
        let out = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Restart-Service -Name Audiosrv -Force -ErrorAction Stop",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        match out {
            Ok(o) if o.status.success() => {}
            Ok(o) => tracing::warn!(
                "Redémarrage du service audio Windows échoué : {}",
                String::from_utf8_lossy(&o.stderr).trim()
            ),
            Err(e) => tracing::warn!("Redémarrage du service audio Windows impossible : {e}"),
        }
    }

    pub fn detach_apo_from_all_endpoints(restart_service: bool) -> Result<()> {
        if detach_all_endpoints() && restart_service {
            restart_audio_service();
        }
        Ok(())
    }

    /// Uninstall: detach from every microphone, drop the COM registration, then restart the
    /// audio service and wait, so `audiodg.exe` releases the DLL before its folder is deleted.
    pub fn uninstall_apo() -> Result<()> {
        if !crate::is_elevated() {
            bail!("Droits administrateur requis pour retirer le moteur audio OpenGear.");
        }
        let detached = detach_all_endpoints();
        for (root, key) in [
            (
                HKEY_CLASSES_ROOT,
                format!(r"CLSID\{OPENGEAR_APO_CLSID_STR}"),
            ),
            (
                HKEY_LOCAL_MACHINE,
                format!(
                    r"SOFTWARE\Classes\AudioEngine\AudioProcessingObjects\{OPENGEAR_APO_CLSID_STR}"
                ),
            ),
        ] {
            let key_w = to_wide(&key);
            unsafe {
                let _ = RegDeleteTreeW(root, PCWSTR(key_w.as_ptr()));
            }
        }
        if detached {
            restart_audio_service_blocking();
        }
        Ok(())
    }

    /// Restore every microphone the APO is attached to, plugged in or not; returns whether
    /// anything changed.
    fn detach_all_endpoints() -> bool {
        detach_endpoints_under(
            HKEY_LOCAL_MACHINE,
            MMDEVICES_CAPTURE,
            ensure_fx_key_writable,
        )
    }

    fn detach_endpoints_under(
        root: HKEY,
        capture_root: &str,
        make_writable: impl Fn(&str) -> Result<()>,
    ) -> bool {
        let mut changed = false;
        // Every endpoint, whatever its `DeviceState`: an unplugged mic must not keep our CLSID,
        // backups and rights forever.
        for guid in registry::subkeys(root, capture_root) {
            let fx_key = endpoint_fx_key(capture_root, &guid);
            let has_ours = OUR_CLSID_KEYS
                .iter()
                .any(|k| holds_our_clsid(root, &fx_key, k));
            // A security backup alone means an earlier detach could not restore the rights.
            let has_security_backup = read_raw(root, &fx_key, SECURITY_BACKUP).is_some();
            if !has_ours && !has_security_backup {
                continue;
            }
            let _ = make_writable(&fx_key);
            // Owner and DACL go back last, and only once every value is back: afterwards the
            // key is read-only again for OpenGear.
            if restore_fx_settings(root, &fx_key) {
                restore_key_security(root, &fx_key);
            }
            changed = true;
        }
        changed
    }

    /// The steps of attach that change the key, rolled back on any error: values restored from
    /// their backups, then the original owner + DACL (the saved backup if an earlier run left
    /// one, else `original_sd` read just before).
    fn attach_with_rollback(
        root: HKEY,
        fx_key: &str,
        original_sd: &str,
        take_ownership: impl FnOnce() -> Result<()>,
        write_values: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let res = take_ownership()
            .and_then(|()| backup_key_security(root, fx_key, original_sd))
            .and_then(|()| write_values());
        if let Err(e) = res {
            if restore_fx_settings(root, fx_key) {
                let sddl = read_sz(root, fx_key, SECURITY_BACKUP)
                    .unwrap_or_else(|| original_sd.to_string());
                delete_value(root, fx_key, SECURITY_BACKUP);
                if let Err(re) = registry::write_key_sddl(root, fx_key, &sddl) {
                    tracing::warn!("Droits d'origine de {fx_key} non restaurés : {re:#}");
                    let _ = set_sz(root, fx_key, Some(SECURITY_BACKUP), &sddl);
                }
            } else {
                // Keep (or record) the original rights so the next detach finishes the job.
                let _ = backup_key_security(root, fx_key, original_sd);
                tracing::warn!("Attache annulée, restauration partielle de {fx_key}");
            }
            return Err(e);
        }
        Ok(())
    }

    pub fn attach_apo_to_endpoint(endpoint_guid: &str) -> Result<()> {
        let fx_key = capture_fx_key(endpoint_guid);
        // Refuse before touching anything (not even the microphone attached today) when every
        // effect slot of this one already runs vendor processing.
        choose_fx_slot(&read_existing_fx(HKEY_LOCAL_MACHINE, &fx_key))?;

        let dll = installed_apo_dll_path();
        if !dll.exists() {
            // Try installing from next to OpenGear.exe
            if let Ok(exe) = std::env::current_exe()
                && let Some(dir) = exe.parent()
            {
                let candidate = dir.join(OPENGEAR_APO_DLL_NAME);
                if candidate.exists() {
                    install_and_register_apo_dll(&candidate)?;
                }
            }
        }
        if !dll.exists() {
            bail!(
                "opengear_audio_apo.dll introuvable dans {} — relance l'installeur OpenGear-Setup.exe en administrateur.",
                dll.display()
            );
        }
        grant_audio_service_read_acl(&programdata_opengear_dir());
        register_apo_com(&dll)?;
        detach_apo_from_all_endpoints(false)?;

        // Decided again on the restored values: detaching may have put a vendor CLSID back.
        let slot = choose_fx_slot(&read_existing_fx(HKEY_LOCAL_MACHINE, &fx_key))?;
        let original_sd = registry::read_key_sddl(HKEY_LOCAL_MACHINE, &fx_key)
            .context("Droits d'origine du micro illisibles : attache annulée")?;
        attach_with_rollback(
            HKEY_LOCAL_MACHINE,
            &fx_key,
            &original_sd,
            || ensure_fx_key_writable(&fx_key),
            || write_attach_values(HKEY_LOCAL_MACHINE, &fx_key, slot),
        )?;
        tracing::info!("OpenGear Voice APO attaché sur {endpoint_guid} ({slot:?})");
        restart_audio_service();
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::Win32::System::Registry::HKEY_CURRENT_USER;

        fn test_key(tag: &str) -> String {
            format!(r"Software\OpenGearTest\{tag}_{}", std::process::id())
        }

        fn delete_test_key(key: &str) {
            let w = to_wide(key);
            unsafe {
                let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(w.as_ptr()));
            }
        }

        #[test]
        fn shared_memory_sddl_is_a_valid_protected_dacl() {
            assert!(
                SHARED_MEM_SDDL.starts_with("D:P"),
                "DACL must block inheritance"
            );
            assert!(
                !SHARED_MEM_SDDL.contains(";;;WD)"),
                "Everyone must not get access"
            );
            let w = to_wide(SHARED_MEM_SDDL);
            let mut sd: *mut c_void = std::ptr::null_mut();
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    w.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    std::ptr::null_mut(),
                )
            };
            assert!(ok != 0 && !sd.is_null());
            unsafe {
                LocalFree(sd);
            }
        }

        #[test]
        fn apo_dll_is_installed_outside_user_creatable_folders() {
            let dll = installed_apo_dll_path();
            assert!(
                dll.starts_with(crate::program_files_dir()),
                "{}",
                dll.display()
            );
            assert!(!dll.starts_with(programdata_opengear_dir()));
        }

        #[test]
        fn detach_restores_overwritten_fx_values_exactly() {
            let key = test_key("fx");
            // Before attach: a vendor DWORD and multi-string exist, FxAssociation does not.
            set_dword(HKEY_CURRENT_USER, &key, PKEY_DISABLE_SYSFX, 1).unwrap();
            set_multi_sz(HKEY_CURRENT_USER, &key, PKEY_FX_EFX_MODES, &["{VENDOR}"]).unwrap();
            let before_modes = read_raw(HKEY_CURRENT_USER, &key, PKEY_FX_EFX_MODES).unwrap();
            let names = [PKEY_DISABLE_SYSFX, PKEY_FX_EFX_MODES, PKEY_FX_ASSOCIATION];

            backup_fx_settings(HKEY_CURRENT_USER, &key, &names).unwrap();
            // Attach overwrites all of them.
            set_dword(HKEY_CURRENT_USER, &key, PKEY_DISABLE_SYSFX, 0).unwrap();
            set_multi_sz(HKEY_CURRENT_USER, &key, PKEY_FX_EFX_MODES, &["{OURS}"]).unwrap();
            set_sz(HKEY_CURRENT_USER, &key, Some(PKEY_FX_ASSOCIATION), "{MIC}").unwrap();
            // A second attach must not replace the original backup with our own values.
            backup_fx_settings(HKEY_CURRENT_USER, &key, &names).unwrap();

            assert!(restore_fx_settings(HKEY_CURRENT_USER, &key));
            assert_eq!(
                read_dword(HKEY_CURRENT_USER, &key, PKEY_DISABLE_SYSFX),
                Some(1)
            );
            assert_eq!(
                read_raw(HKEY_CURRENT_USER, &key, PKEY_FX_EFX_MODES),
                Some(before_modes)
            );
            assert!(read_raw(HKEY_CURRENT_USER, &key, PKEY_FX_ASSOCIATION).is_none());
            for (_, backup) in FX_BACKUPS {
                assert!(read_raw(HKEY_CURRENT_USER, &key, backup).is_none());
            }
            delete_test_key(&key);
        }

        /// A laptop mic array whose beamforming runs as vendor EFX: attach goes to SFX, never
        /// touches the EFX value, and detach brings back the exact original key.
        #[test]
        fn attach_keeps_vendor_efx_and_detach_restores_everything() {
            let key = test_key("vendor_efx");
            const VENDOR: &str = "{11111111-2222-3333-4444-555555555555}";
            set_sz(HKEY_CURRENT_USER, &key, Some(PKEY_FX_EFX_CLSID), VENDOR).unwrap();
            set_multi_sz(
                HKEY_CURRENT_USER,
                &key,
                PKEY_FX_EFX_MODES,
                &[AUDIO_SIGNALPROCESSINGMODE_DEFAULT],
            )
            .unwrap();
            let snapshot = |k: &str| {
                let mut v: Vec<_> = registry::value_names(HKEY_CURRENT_USER, k)
                    .into_iter()
                    .map(|n| {
                        let raw = read_raw(HKEY_CURRENT_USER, k, &n);
                        (n.to_ascii_lowercase(), raw)
                    })
                    .collect();
                v.sort_by(|a, b| a.0.cmp(&b.0));
                v
            };
            let before = snapshot(&key);

            let slot = choose_fx_slot(&read_existing_fx(HKEY_CURRENT_USER, &key)).unwrap();
            assert_eq!(slot, FxSlot::Sfx);
            write_attach_values(HKEY_CURRENT_USER, &key, slot).unwrap();
            assert_eq!(
                read_sz(HKEY_CURRENT_USER, &key, PKEY_FX_EFX_CLSID).as_deref(),
                Some(VENDOR)
            );
            assert!(holds_our_clsid(HKEY_CURRENT_USER, &key, PKEY_FX_SFX_CLSID));
            // Exactly one slot holds the APO.
            let ours = OUR_CLSID_KEYS
                .iter()
                .filter(|k| holds_our_clsid(HKEY_CURRENT_USER, &key, k))
                .count();
            assert_eq!(ours, 1);

            assert!(restore_fx_settings(HKEY_CURRENT_USER, &key));
            assert_eq!(snapshot(&key), before);
            delete_test_key(&key);
        }

        #[test]
        fn detach_restores_the_original_dacl() {
            let key = test_key("sec");
            set_dword(HKEY_CURRENT_USER, &key, PKEY_DISABLE_SYSFX, 1).unwrap();
            let original = registry::read_key_sddl(HKEY_CURRENT_USER, &key).unwrap();
            backup_key_security(HKEY_CURRENT_USER, &key, &original).unwrap();
            // What attach does to the rights (here: a different protected DACL).
            let (owner, _) = registry::sddl_owner_and_dacl(&original).unwrap();
            let owner = owner.to_string();
            registry::write_key_sddl(
                HKEY_CURRENT_USER,
                &key,
                &format!("O:{owner}D:P(A;;KA;;;SY)(A;;KA;;;{owner})"),
            )
            .unwrap();
            // A second attach keeps the first backup.
            let ours = registry::read_key_sddl(HKEY_CURRENT_USER, &key).unwrap();
            backup_key_security(HKEY_CURRENT_USER, &key, &ours).unwrap();

            restore_key_security(HKEY_CURRENT_USER, &key);
            assert_eq!(
                registry::read_key_sddl(HKEY_CURRENT_USER, &key).unwrap(),
                original
            );
            assert!(read_raw(HKEY_CURRENT_USER, &key, SECURITY_BACKUP).is_none());
            delete_test_key(&key);
        }

        /// Write an endpoint `{guid}` under `capture_root` with `DeviceState` and the APO
        /// attached in SFX next to a vendor EFX; returns its FxProperties key.
        fn attached_endpoint_fixture(capture_root: &str, guid: &str, state: u32) -> String {
            set_dword(
                HKEY_CURRENT_USER,
                &format!(r"{capture_root}\{guid}"),
                "DeviceState",
                state,
            )
            .unwrap();
            let fx_key = endpoint_fx_key(capture_root, guid);
            set_sz(
                HKEY_CURRENT_USER,
                &fx_key,
                Some(PKEY_FX_EFX_CLSID),
                VENDOR_FX,
            )
            .unwrap();
            fx_key
        }

        const VENDOR_FX: &str = "{11111111-2222-3333-4444-555555555555}";

        #[test]
        fn unplugged_endpoint_is_found_and_detached() {
            let root = test_key("cap");
            // Plugged-in mic, never attached; unplugged mic (DeviceState 4) carrying the APO.
            let plugged = attached_endpoint_fixture(&root, "{plugged}", 1);
            let unplugged = attached_endpoint_fixture(&root, "{unplugged}", 4);
            let plugged_before = registry::value_names(HKEY_CURRENT_USER, &plugged);
            let original = registry::read_key_sddl(HKEY_CURRENT_USER, &unplugged).unwrap();
            backup_key_security(HKEY_CURRENT_USER, &unplugged, &original).unwrap();
            write_attach_values(HKEY_CURRENT_USER, &unplugged, FxSlot::Sfx).unwrap();

            assert_eq!(
                attached_endpoint_under(HKEY_CURRENT_USER, &root).as_deref(),
                Some("{unplugged}")
            );
            assert!(detach_endpoints_under(HKEY_CURRENT_USER, &root, |_| Ok(())));
            assert_eq!(attached_endpoint_under(HKEY_CURRENT_USER, &root), None);
            // Back to the vendor EFX alone, no backups, original rights.
            assert_eq!(
                registry::value_names(HKEY_CURRENT_USER, &unplugged),
                [PKEY_FX_EFX_CLSID]
            );
            assert_eq!(
                registry::read_key_sddl(HKEY_CURRENT_USER, &unplugged).unwrap(),
                original
            );
            assert_eq!(
                registry::value_names(HKEY_CURRENT_USER, &plugged),
                plugged_before
            );
            // Nothing left to do: a second detach changes nothing.
            assert!(!detach_endpoints_under(
                HKEY_CURRENT_USER,
                &root,
                |_| Ok(())
            ));
            delete_test_key(&root);
        }

        #[test]
        fn failed_attach_rolls_back_values_and_rights() {
            let key = test_key("rollback");
            set_sz(HKEY_CURRENT_USER, &key, Some(PKEY_FX_EFX_CLSID), VENDOR_FX).unwrap();
            set_dword(HKEY_CURRENT_USER, &key, PKEY_DISABLE_SYSFX, 1).unwrap();
            let names_before = {
                let mut v = registry::value_names(HKEY_CURRENT_USER, &key);
                v.sort();
                v
            };
            let original = registry::read_key_sddl(HKEY_CURRENT_USER, &key).unwrap();
            let (owner, _) = registry::sddl_owner_and_dacl(&original).unwrap();
            let changed_sd = format!("O:{owner}D:P(A;;KA;;;SY)(A;;KA;;;{owner})");
            // Stand-in for taking ownership: the rights change.
            let take = || registry::write_key_sddl(HKEY_CURRENT_USER, &key, &changed_sd);

            // 1. Failure right after the rights changed (e.g. the DACL grant failed).
            let err = attach_with_rollback(
                HKEY_CURRENT_USER,
                &key,
                &original,
                || {
                    take()?;
                    bail!("grant DACL simulé")
                },
                || unreachable!("no write after a failed ownership step"),
            );
            assert!(err.is_err());
            assert_eq!(
                registry::read_key_sddl(HKEY_CURRENT_USER, &key).unwrap(),
                original
            );

            // 2. Failure after the values were written.
            let err = attach_with_rollback(HKEY_CURRENT_USER, &key, &original, take, || {
                write_attach_values(HKEY_CURRENT_USER, &key, FxSlot::Sfx)?;
                bail!("écriture simulée en échec")
            });
            assert!(err.is_err());
            let mut names_after = registry::value_names(HKEY_CURRENT_USER, &key);
            names_after.sort();
            assert_eq!(names_after, names_before, "no backup or APO value left");
            assert_eq!(
                read_sz(HKEY_CURRENT_USER, &key, PKEY_FX_EFX_CLSID).as_deref(),
                Some(VENDOR_FX)
            );
            assert_eq!(
                read_dword(HKEY_CURRENT_USER, &key, PKEY_DISABLE_SYSFX),
                Some(1)
            );
            assert_eq!(
                registry::read_key_sddl(HKEY_CURRENT_USER, &key).unwrap(),
                original
            );
            delete_test_key(&key);
        }

        #[test]
        fn corrupt_security_backup_is_kept_not_applied() {
            let key = test_key("sec_bad");
            set_dword(HKEY_CURRENT_USER, &key, PKEY_DISABLE_SYSFX, 1).unwrap();
            let original = registry::read_key_sddl(HKEY_CURRENT_USER, &key).unwrap();
            set_sz(
                HKEY_CURRENT_USER,
                &key,
                Some(SECURITY_BACKUP),
                "O:BAD:NO_ACCESS_CONTROL",
            )
            .unwrap();
            restore_key_security(HKEY_CURRENT_USER, &key);
            assert_eq!(
                registry::read_key_sddl(HKEY_CURRENT_USER, &key).unwrap(),
                original
            );
            assert!(read_raw(HKEY_CURRENT_USER, &key, SECURITY_BACKUP).is_some());
            delete_test_key(&key);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    pub fn publish_shared_memory(_params: &VoiceDspParams) {}
    pub fn install_and_register_apo_dll(_src_dll: &Path) -> Result<PathBuf> {
        bail!("OpenGear Voice APO disponible sous Windows uniquement")
    }
    pub fn list_active_capture_endpoints() -> Vec<(String, String)> {
        Vec::new()
    }
    pub fn read_apo_heartbeat() -> u32 {
        0
    }
    pub fn attached_endpoint_guid() -> Option<String> {
        None
    }
    pub fn detach_apo_from_all_endpoints(_restart_service: bool) -> Result<()> {
        Ok(())
    }
    pub fn uninstall_apo() -> Result<()> {
        Ok(())
    }
    pub fn attach_apo_to_endpoint(_endpoint_guid: &str) -> Result<()> {
        bail!("OpenGear Voice APO disponible sous Windows uniquement")
    }
}

pub use imp::{
    attach_apo_to_endpoint, attached_endpoint_guid, detach_apo_from_all_endpoints,
    install_and_register_apo_dll, list_active_capture_endpoints, uninstall_apo,
};

/// Last published `seq` (always even). Seeded from `voice_apo.bin`: `audiodg.exe` outlives
/// OpenGear and ignores a block whose `seq` it already applied, so every publish needs a new one.
static PUBLISHED_SEQ: std::sync::Mutex<Option<u32>> = std::sync::Mutex::new(None);

fn next_seq() -> u32 {
    let mut last = PUBLISHED_SEQ.lock().unwrap_or_else(|e| e.into_inner());
    let next = last
        .unwrap_or_else(|| load_persisted_params().seq & !1)
        .wrapping_add(2);
    *last = Some(next);
    next
}

/// `enabled` as it was before a guided calibration bypassed the DSP (`None`: none running).
static CALIBRATION_SAVED_ENABLED: std::sync::Mutex<Option<u32>> = std::sync::Mutex::new(None);

/// Bypass the DSP so the calibration measures the raw microphone. Only the live shared block
/// changes, never `voice_apo.bin`: a crash mid-calibration must not leave the mic unprocessed.
pub fn begin_calibration_bypass() {
    let mut cur = load_persisted_params();
    let mut saved = CALIBRATION_SAVED_ENABLED
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    saved.get_or_insert(cur.enabled);
    cur.enabled = 0;
    cur.seq = next_seq();
    imp::publish_shared_memory(&cur.sanitized());
}

/// End a calibration without applying it (failure or cancel): the persisted settings, with the
/// user's own `enabled` state, go live again.
pub fn cancel_calibration_bypass() {
    let running = CALIBRATION_SAVED_ENABLED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .is_some();
    if running {
        let mut cur = load_persisted_params();
        cur.seq = next_seq();
        imp::publish_shared_memory(&cur.sanitized());
    }
}

/// Apply calibrated settings. Refused when the calibration was cancelled meanwhile, so a late
/// measurement never overrides the user's choice.
pub fn finish_calibration(params: &mut VoiceDspParams) -> Result<()> {
    let running = CALIBRATION_SAVED_ENABLED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .is_some();
    if !running {
        bail!("Calibration annulée");
    }
    // A matter of taste and of delay, not something the calibration measures.
    params.nr_model = load_persisted_params().nr_model;
    save_and_publish_params(params)
}

/// Run `f` and tell whether the APO processed audio meanwhile.
pub fn watching_apo<T>(f: impl FnOnce() -> T) -> (T, bool) {
    let before = imp::read_apo_heartbeat();
    let out = f();
    (out, imp::read_apo_heartbeat() != before)
}

pub fn save_and_publish_params(params: &mut VoiceDspParams) -> Result<()> {
    params.seq = next_seq();
    let clean = params.sanitized();
    *params = clean;
    let dir = programdata_opengear_dir();
    std::fs::create_dir_all(&dir).ok();
    let _ = std::fs::write(config_file_path(), clean.to_bytes());
    imp::publish_shared_memory(&clean);
    Ok(())
}

/// Generic OpenGear Voice DSP device (works with any Windows microphone, zero vendor driver).
pub struct VoiceMicDevice {
    info: DeviceInfo,
    endpoints: Vec<(String, String)>,
    target_mic: String,
    preset: String,
    params: VoiceDspParams,
    monitor: Option<MicMonitor>,
    heartbeat: std::sync::Mutex<HeartbeatWatch>,
}

impl VoiceMicDevice {
    /// Whether the APO is processing audio right now (see [`HeartbeatWatch`]).
    fn apo_alive(&self) -> bool {
        let mut watch = self.heartbeat.lock().unwrap_or_else(|e| e.into_inner());
        let now = std::time::Instant::now();
        if watch.needs_fresh_pair(now) {
            // No recent reading to compare with: take two, a few APO periods (~10 ms) apart.
            watch.observe(imp::read_apo_heartbeat(), now);
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        watch.observe(imp::read_apo_heartbeat(), std::time::Instant::now())
    }
}

impl VoiceMicDevice {
    pub fn discover() -> Option<Self> {
        let endpoints = list_active_capture_endpoints();
        if endpoints.is_empty() {
            return None;
        }
        let target_mic = attached_endpoint_guid().unwrap_or_else(|| "none".to_string());
        let mut params = load_persisted_params();
        imp::publish_shared_memory(&params);
        // Keep seq even
        params.seq &= !1;
        Some(Self {
            info: DeviceInfo {
                id: "platform:voice-apo".to_string(),
                vendor: "OpenGear".to_string(),
                model: "Traitement vocal micro (APO autonome)".to_string(),
                kind: DeviceKind::Other,
                connection: Connection::Internal,
                firmware: Some("DSP v2".to_string()),
            },
            endpoints,
            target_mic,
            preset: "custom".to_string(),
            params,
            monitor: None,
            heartbeat: std::sync::Mutex::new(HeartbeatWatch::default()),
        })
    }
}

impl Device for VoiceMicDevice {
    fn info(&self) -> DeviceInfo {
        self.info.clone()
    }

    fn status(&self) -> DeviceStatus {
        DeviceStatus::default()
    }

    fn specs(&self) -> Vec<DeviceSpec> {
        let dll_ok = installed_apo_dll_path().exists();
        let alive = self.apo_alive();
        vec![
            DeviceSpec::simple(
                "Moteur DSP",
                if dll_ok {
                    "OpenGear Voice APO (sans G HUB)"
                } else {
                    "DLL APO non installée (lancer OpenGear-Setup.exe en admin)"
                },
            ),
            DeviceSpec::simple(
                "Statut temps réel",
                if alive {
                    "Actif dans audiodg.exe (traitement en cours)".to_string()
                } else {
                    "En attente d'un flux micro (attacher un micro puis parler)".to_string()
                },
            ),
            DeviceSpec::simple(
                "Micros détectés",
                format!("{} périphérique(s) de capture", self.endpoints.len()),
            ),
        ]
    }

    fn settings(&self) -> Vec<Setting> {
        let mut mic_choices = vec![ChoiceOption::new("none", "Désactivé (aucun micro attaché)")];
        for (guid, name) in &self.endpoints {
            mic_choices.push(ChoiceOption::new(guid, name));
        }
        if self.target_mic != "none" && !self.endpoints.iter().any(|(g, _)| *g == self.target_mic) {
            mic_choices.push(ChoiceOption::new(
                &self.target_mic,
                "Micro débranché (APO toujours attaché)",
            ));
        }

        vec![
            Setting::choice(
                S_TARGET_MIC,
                "Microphone cible (OpenGear APO)",
                Section::Audio,
                mic_choices,
                &self.target_mic,
            )
            .help("Attache le pilote audio autonome OpenGear sur ce micro (nécessite les droits administrateur, redémarre le service audio Windows)."),
            Setting::toggle(
                S_MIC_TEST,
                "Tester mon micro (écoute en direct)",
                Section::Audio,
                self.monitor.is_some(),
            )
            .help("Renvoie le son traité de ton micro dans ton casque en temps réel pour régler tes filtres."),
            Setting::toggle(
                S_ENABLE,
                "Activer les filtres vocaux OpenGear",
                Section::Audio,
                self.params.enabled != 0,
            )
            .help("Active le traitement vocal temps réel (débruitage IA, HPF, gate, EQ, de-esser, compresseur, limiteur) sans aucun pilote constructeur."),
            Setting::choice(
                S_PRESET,
                "Préréglage vocal",
                Section::Audio,
                vec![
                    ChoiceOption::new("broadcaster1", "Broadcaster 1 (Chaud & équilibré)"),
                    ChoiceOption::new("broadcaster2", "Broadcaster 2 (Présence & clarté)"),
                    ChoiceOption::new("discord", "Voix claire / Discord"),
                    ChoiceOption::new("fm_radio", "Station FM"),
                    ChoiceOption::new("default", "Plat (Neutre)"),
                    ChoiceOption::new("custom", "Personnalisé"),
                ],
                &self.preset,
            ),
            Setting::slider(
                S_GAIN,
                "Gain micro",
                Section::Audio,
                (-12.0, 20.0, 0.5),
                "dB",
                f64::from(self.params.gain_db),
            ),
            Setting::toggle(
                S_HPF_ENABLE,
                "Filtre passe-haut / De-Popper",
                Section::Audio,
                self.params.hpf_enabled != 0,
            ),
            Setting::slider(
                S_HPF_FREQ,
                "Fréquence passe-haut",
                Section::Audio,
                (50.0, 250.0, 5.0),
                "Hz",
                f64::from(self.params.hpf_freq_hz),
            )
            .expert(),
            Setting::toggle(
                S_NR_ENABLE,
                "Réduction de bruit IA",
                Section::Audio,
                self.params.nr_enabled != 0,
            ),
            Setting::choice(
                S_NR_MODEL,
                "Modèle de réduction de bruit",
                Section::Audio,
                vec![
                    ChoiceOption::new(MODEL_DEEP_FILTER, "Qualité"),
                    ChoiceOption::new(MODEL_RNNOISE, "Rapide"),
                ],
                if self.params.nr_model == NR_RNNOISE {
                    MODEL_RNNOISE
                } else {
                    MODEL_DEEP_FILTER
                },
            )
            .help("Qualité (DeepFilterNet3) enlève mieux le bruit. Rapide (RNNoise) retarde ta voix de 20 ms de moins."),
            Setting::slider(
                S_NR_STRENGTH,
                "Réduction maximale du bruit",
                Section::Audio,
                (0.0, f64::from(NR_MAX_DB), 1.0),
                "dB",
                f64::from(self.params.nr_strength_db),
            )
            .expert(),
            Setting::toggle(
                S_GATE_ENABLE,
                "Noise Gate / Expander",
                Section::Audio,
                self.params.gate_enabled != 0,
            ),
            Setting::slider(
                S_GATE_THRESH,
                "Seuil Noise Gate",
                Section::Audio,
                (-60.0, 0.0, 1.0),
                "dB",
                f64::from(self.params.gate_thresh_db),
            )
            .expert(),
            Setting::toggle(
                S_VEQ_ENABLE,
                "Égaliseur voix (3 bandes)",
                Section::Audio,
                self.params.veq_enabled != 0,
            ),
            Setting::slider(
                S_VEQ_LOW,
                "EQ Voix : Graves",
                Section::Audio,
                (-12.0, 12.0, 0.5),
                "dB",
                f64::from(self.params.veq_low_db),
            ),
            Setting::slider(
                S_VEQ_MID,
                "EQ Voix : Médiums",
                Section::Audio,
                (-12.0, 12.0, 0.5),
                "dB",
                f64::from(self.params.veq_mid_db),
            ),
            Setting::slider(
                S_VEQ_HIGH,
                "EQ Voix : Aigus",
                Section::Audio,
                (-12.0, 12.0, 0.5),
                "dB",
                f64::from(self.params.veq_high_db),
            ),
            Setting::toggle(
                S_DEESSER_ENABLE,
                "De-Esser",
                Section::Audio,
                self.params.deesser_enabled != 0,
            )
            .expert(),
            Setting::slider(
                S_DEESSER_THRESH,
                "Seuil De-Esser",
                Section::Audio,
                (-40.0, 0.0, 1.0),
                "dB",
                f64::from(self.params.deesser_thresh_db),
            )
            .expert(),
            Setting::toggle(
                S_COMP_ENABLE,
                "Compresseur",
                Section::Audio,
                self.params.comp_enabled != 0,
            )
            .expert(),
            Setting::slider(
                S_COMP_THRESH,
                "Seuil Compresseur",
                Section::Audio,
                (-40.0, 0.0, 1.0),
                "dB",
                f64::from(self.params.comp_thresh_db),
            )
            .expert(),
            Setting::slider(
                S_COMP_RATIO,
                "Ratio Compresseur",
                Section::Audio,
                (1.0, 10.0, 0.5),
                ":1",
                f64::from(self.params.comp_ratio),
            )
            .expert(),
            Setting::slider(
                S_LIMITER_BOOST,
                "Boost Limiteur",
                Section::Audio,
                (0.0, 12.0, 0.5),
                "dB",
                f64::from(self.params.limiter_boost_db),
            )
            .expert(),
        ]
    }

    fn apply_setting(&mut self, setting_id: &str, value: &Value) -> Result<()> {
        match setting_id {
            S_TARGET_MIC => {
                let target = value.as_str().context("micro cible attendu")?;
                // Stop live mic monitor cleanly before restarting Audiosrv
                self.monitor = None;
                let res = if target == "none" {
                    detach_apo_from_all_endpoints(true)
                } else {
                    attach_apo_to_endpoint(target)
                };
                // What the registry says now, success or not (a refused attach may still have
                // detached the previous microphone).
                self.target_mic = attached_endpoint_guid().unwrap_or_else(|| "none".to_string());
                return res;
            }
            S_MIC_TEST => {
                let on = value.as_bool().context("booléen attendu")?;
                if on {
                    if self.monitor.is_none() {
                        self.monitor = Some(MicMonitor::start()?);
                    }
                } else {
                    self.monitor = None;
                }
                return Ok(());
            }
            "voice.apo.reload_persisted" => {
                self.params = load_persisted_params();
                self.preset = "custom".to_string();
                return Ok(());
            }
            S_ENABLE => {
                self.params.enabled = u32::from(value.as_bool().context("booléen attendu")?);
            }
            S_PRESET => {
                let p = value.as_str().context("préréglage attendu")?;
                if self.params.apply_preset(p) {
                    self.preset = p.to_string();
                } else {
                    self.preset = "custom".to_string();
                }
            }
            S_GAIN => {
                self.params.gain_db = value.as_f64().context("nombre attendu")? as f32;
            }
            S_HPF_ENABLE => {
                self.params.hpf_enabled = u32::from(value.as_bool().context("booléen attendu")?);
            }
            S_HPF_FREQ => {
                self.params.hpf_freq_hz = value.as_f64().context("nombre attendu")? as f32;
            }
            S_NR_ENABLE => {
                self.params.nr_enabled = u32::from(value.as_bool().context("booléen attendu")?);
            }
            S_NR_MODEL => {
                self.params.nr_model = match value.as_str().context("modèle attendu")? {
                    MODEL_RNNOISE => NR_RNNOISE,
                    MODEL_DEEP_FILTER => NR_DEEP_FILTER,
                    other => bail!("Modèle inconnu : {other}"),
                };
            }
            S_NR_STRENGTH => {
                self.params.nr_strength_db = value.as_f64().context("nombre attendu")? as f32;
            }
            S_GATE_ENABLE => {
                self.params.gate_enabled = u32::from(value.as_bool().context("booléen attendu")?);
            }
            S_GATE_THRESH => {
                self.params.gate_thresh_db = value.as_f64().context("nombre attendu")? as f32;
            }
            S_VEQ_ENABLE => {
                self.params.veq_enabled = u32::from(value.as_bool().context("booléen attendu")?);
            }
            S_VEQ_LOW => {
                self.params.veq_low_db = value.as_f64().context("nombre attendu")? as f32;
                self.preset = "custom".to_string();
            }
            S_VEQ_MID => {
                self.params.veq_mid_db = value.as_f64().context("nombre attendu")? as f32;
                self.preset = "custom".to_string();
            }
            S_VEQ_HIGH => {
                self.params.veq_high_db = value.as_f64().context("nombre attendu")? as f32;
                self.preset = "custom".to_string();
            }
            S_DEESSER_ENABLE => {
                self.params.deesser_enabled =
                    u32::from(value.as_bool().context("booléen attendu")?);
            }
            S_DEESSER_THRESH => {
                self.params.deesser_thresh_db = value.as_f64().context("nombre attendu")? as f32;
            }
            S_COMP_ENABLE => {
                self.params.comp_enabled = u32::from(value.as_bool().context("booléen attendu")?);
            }
            S_COMP_THRESH => {
                self.params.comp_thresh_db = value.as_f64().context("nombre attendu")? as f32;
            }
            S_COMP_RATIO => {
                self.params.comp_ratio = value.as_f64().context("nombre attendu")? as f32;
            }
            S_LIMITER_BOOST => {
                self.params.limiter_boost_db = value.as_f64().context("nombre attendu")? as f32;
            }
            other => bail!("Réglage Voice APO inconnu : {other}"),
        }
        save_and_publish_params(&mut self.params)
    }
}

pub struct VoiceMicDriver;

impl Driver for VoiceMicDriver {
    fn name(&self) -> &'static str {
        "OpenGear Voice APO"
    }

    fn discover(&self) -> Vec<Box<dyn Device>> {
        VoiceMicDevice::discover()
            .map(|d| vec![Box::new(d) as Box<dyn Device>])
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const VENDOR: &str = "{11111111-2222-3333-4444-555555555555}";
    const NULL_GUID: &str = "{00000000-0000-0000-0000-000000000000}";

    fn some(s: &str) -> Option<String> {
        Some(s.to_string())
    }

    #[test]
    fn endpoint_without_effects_uses_the_legacy_slot_only() {
        assert_eq!(choose_fx_slot(&ExistingFx::default()).unwrap(), FxSlot::Lfx);
        // Our own CLSID in LFX (stale attach) is a free slot, not a vendor effect.
        let fx = ExistingFx {
            lfx: some(OPENGEAR_APO_CLSID_STR),
            ..Default::default()
        };
        assert_eq!(choose_fx_slot(&fx).unwrap(), FxSlot::Lfx);
    }

    #[test]
    fn new_style_placeholders_make_a_new_style_endpoint() {
        // Placeholder new-style values (null GUID, empty): Windows reads the new-style keys
        // there, so LFX would never load. They are free slots.
        for placeholder in [NULL_GUID, "", "  "] {
            let fx = ExistingFx {
                efx: some(placeholder),
                ..Default::default()
            };
            assert_eq!(choose_fx_slot(&fx).unwrap(), FxSlot::Efx, "{placeholder:?}");
            let fx = ExistingFx {
                mfx: some(placeholder),
                lfx: some(VENDOR),
                ..Default::default()
            };
            assert_eq!(choose_fx_slot(&fx).unwrap(), FxSlot::Efx, "{placeholder:?}");
        }
        // Our own CLSID in a new-style slot also marks the endpoint new-style.
        let fx = ExistingFx {
            sfx: some(OPENGEAR_APO_CLSID_STR),
            efx: some(VENDOR),
            ..Default::default()
        };
        assert_eq!(choose_fx_slot(&fx).unwrap(), FxSlot::Sfx);
    }

    #[test]
    fn legacy_vendor_effect_is_never_replaced() {
        let fx = ExistingFx {
            lfx: some(VENDOR),
            ..Default::default()
        };
        let err = choose_fx_slot(&fx).unwrap_err().to_string();
        assert!(err.contains("LFX"), "{err}");
    }

    #[test]
    fn new_style_endpoint_gets_one_free_new_style_slot() {
        // Vendor SFX + MFX: EFX is free.
        let fx = ExistingFx {
            sfx: some(VENDOR),
            mfx: some(VENDOR),
            ..Default::default()
        };
        assert_eq!(choose_fx_slot(&fx).unwrap(), FxSlot::Efx);
        // Vendor EFX (e.g. mic-array beamforming): SFX, never EFX nor legacy LFX.
        let fx = ExistingFx {
            efx: some(VENDOR),
            ..Default::default()
        };
        assert_eq!(choose_fx_slot(&fx).unwrap(), FxSlot::Sfx);
        let fx = ExistingFx {
            efx: some(VENDOR),
            sfx: some(VENDOR),
            ..Default::default()
        };
        assert_eq!(choose_fx_slot(&fx).unwrap(), FxSlot::Mfx);
        // Windows 11 composite lists occupy their slot too.
        let fx = ExistingFx {
            composite_efx: some(VENDOR),
            ..Default::default()
        };
        assert_eq!(choose_fx_slot(&fx).unwrap(), FxSlot::Sfx);
    }

    #[test]
    fn every_slot_taken_refuses_to_attach() {
        let fx = ExistingFx {
            sfx: some(VENDOR),
            mfx: some(VENDOR),
            composite_efx: some(VENDOR),
            lfx: None,
            ..Default::default()
        };
        let err = choose_fx_slot(&fx).unwrap_err().to_string();
        assert!(err.contains("constructeur"), "{err}");
    }

    #[test]
    fn heartbeat_is_alive_only_while_the_counter_moves() {
        let t0 = Instant::now();
        let mut w = HeartbeatWatch::default();
        assert!(w.needs_fresh_pair(t0));
        // One reading proves nothing, even a large counter left by a dead audiodg.exe.
        assert!(!w.observe(5_000, t0));
        assert!(w.observe(5_003, t0 + Duration::from_millis(30)));
        // Still alive shortly after the last change, dead once the window has passed.
        assert!(w.observe(5_003, t0 + Duration::from_millis(1_500)));
        assert!(!w.observe(5_003, t0 + Duration::from_millis(2_100)));
        // Frozen counter: never alive.
        let mut frozen = HeartbeatWatch::default();
        for i in 0..5 {
            assert!(!frozen.observe(42, t0 + Duration::from_millis(30 * i)));
        }
    }

    #[test]
    fn heartbeat_change_across_a_long_gap_is_not_recent() {
        let t0 = Instant::now();
        let mut w = HeartbeatWatch::default();
        w.observe(1, t0);
        let later = t0 + Duration::from_secs(10);
        assert!(w.needs_fresh_pair(later));
        // It changed at some point in the last 10 s: not proof that it runs now.
        assert!(!w.observe(900, later));
        assert!(!w.needs_fresh_pair(later));
        assert!(w.observe(901, later + Duration::from_millis(30)));
        // Wrapping counter still counts as a change.
        let mut wrap = HeartbeatWatch::default();
        wrap.observe(u32::MAX, t0);
        assert!(wrap.observe(0, t0 + Duration::from_millis(10)));
    }
}
