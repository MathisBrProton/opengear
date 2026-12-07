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
use crate::voice_dsp::{HEARTBEAT_WORD, PARAMS_WORDS, SEQ_WORD, VoiceDspParams};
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

#[cfg(windows)]
mod imp {
    use super::*;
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
        HKEY, HKEY_CLASSES_ROOT, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE, REG_DWORD, REG_MULTI_SZ,
        REG_NONE, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW,
        RegDeleteTreeW, RegDeleteValueW, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW,
        RegSetValueExW,
    };
    use windows::core::{PCWSTR, PWSTR};

    const MMDEVICES_CAPTURE: &str =
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture";
    const PKEY_FRIENDLY_NAME: &str = "{a45c254e-df1c-4efd-8020-67d146a850e0},14";
    const PKEY_DEVICE_DESC: &str = "{a45c254e-df1c-4efd-8020-67d146a850e0},2";
    const PKEY_IFACE_NAME: &str = "{b3f8fa53-0004-438e-9003-51a46e139bfc},6";
    const PKEY_FX_ASSOCIATION: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},0";
    const KSNODETYPE_MICROPHONE: &str = "{DFF21BE1-F70F-11D0-B917-00A0C9223196}";
    const PKEY_FX_LFX_CLSID: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},1";
    const PKEY_FX_SFX_CLSID: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},5";
    const PKEY_FX_EFX_CLSID: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},7";
    const PKEY_FX_LFX_BACKUP: &str = "OpenGearBackup_LFX";
    const PKEY_FX_SFX_BACKUP: &str = "OpenGearBackup_SFX";
    const PKEY_FX_EFX_BACKUP: &str = "OpenGearBackup_EFX";
    const PKEY_FX_SFX_MODES: &str = "{d3993a3f-99c2-4402-b5ec-a92a0367664b},5";
    const PKEY_FX_EFX_MODES: &str = "{d3993a3f-99c2-4402-b5ec-a92a0367664b},7";
    const PKEY_FX_SFX_MODES_BACKUP: &str = "OpenGearBackup_SFX_Modes";
    const PKEY_DISABLE_SYSFX: &str = "{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},5";
    const AUDIO_SIGNALPROCESSINGMODE_DEFAULT: &str = "{C18E2F7E-933D-4965-B7D1-1EEF228D2AF3}";
    const AUDIO_SIGNALPROCESSINGMODE_SPEECH: &str = "{FC1CFC9B-B9D6-4CFA-B5E0-4BB2166878B2}";
    const AUDIO_SIGNALPROCESSINGMODE_COMM: &str = "{98951333-B9CD-48B1-A0A3-FF40682D73F7}";
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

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

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn set_reg_sz(root: HKEY, subkey: &str, name: Option<&str>, val: &str) -> Result<()> {
        let sub_w = to_wide(subkey);
        let mut h = HKEY::default();
        let rc = unsafe {
            RegCreateKeyExW(
                root,
                PCWSTR(sub_w.as_ptr()),
                Some(0),
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut h,
                None,
            )
        };
        if rc.is_err() {
            bail!("Impossible d'ouvrir/créer la clé registre {subkey} ({rc:?})");
        }
        let name_w = name.map(to_wide);
        let val_w = to_wide(val);
        let bytes =
            unsafe { std::slice::from_raw_parts(val_w.as_ptr() as *const u8, val_w.len() * 2) };
        let wr = unsafe {
            RegSetValueExW(
                h,
                name_w
                    .as_ref()
                    .map(|v| PCWSTR(v.as_ptr()))
                    .unwrap_or(PCWSTR::null()),
                Some(0),
                REG_SZ,
                Some(bytes),
            )
        };
        unsafe {
            let _ = RegCloseKey(h);
        }
        if wr.is_err() {
            bail!("Échec écriture valeur registre {subkey} ({wr:?})");
        }
        Ok(())
    }

    fn set_reg_multi_sz(root: HKEY, subkey: &str, name: &str, vals: &[&str]) -> Result<()> {
        let sub_w = to_wide(subkey);
        let mut h = HKEY::default();
        let rc = unsafe {
            RegCreateKeyExW(
                root,
                PCWSTR(sub_w.as_ptr()),
                Some(0),
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut h,
                None,
            )
        };
        if rc.is_err() {
            bail!("Impossible d'ouvrir {subkey} ({rc:?})");
        }
        let mut wbuf: Vec<u16> = Vec::new();
        for s in vals {
            wbuf.extend(s.encode_utf16());
            wbuf.push(0);
        }
        wbuf.push(0);
        let name_w = to_wide(name);
        let bytes =
            unsafe { std::slice::from_raw_parts(wbuf.as_ptr() as *const u8, wbuf.len() * 2) };
        let wr = unsafe {
            RegSetValueExW(
                h,
                PCWSTR(name_w.as_ptr()),
                Some(0),
                REG_MULTI_SZ,
                Some(bytes),
            )
        };
        unsafe {
            let _ = RegCloseKey(h);
        }
        if wr.is_err() {
            bail!("Échec écriture REG_MULTI_SZ {subkey}\\{name} ({wr:?})");
        }
        Ok(())
    }

    fn set_reg_dword(root: HKEY, subkey: &str, name: &str, val: u32) -> Result<()> {
        set_reg_raw(root, subkey, name, REG_DWORD, &val.to_le_bytes())
    }

    /// Write a value of any type unchanged (used to restore backed-up values exactly).
    fn set_reg_raw(
        root: HKEY,
        subkey: &str,
        name: &str,
        vtype: REG_VALUE_TYPE,
        data: &[u8],
    ) -> Result<()> {
        let sub_w = to_wide(subkey);
        let mut h = HKEY::default();
        let rc = unsafe {
            RegCreateKeyExW(
                root,
                PCWSTR(sub_w.as_ptr()),
                Some(0),
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut h,
                None,
            )
        };
        if rc.is_err() {
            bail!("Impossible d'ouvrir {subkey} ({rc:?})");
        }
        let name_w = to_wide(name);
        let wr = unsafe { RegSetValueExW(h, PCWSTR(name_w.as_ptr()), Some(0), vtype, Some(data)) };
        unsafe {
            let _ = RegCloseKey(h);
        }
        if wr.is_err() {
            bail!("Échec écriture registre {subkey}\\{name} ({wr:?})");
        }
        Ok(())
    }

    /// Read a value of any type as raw bytes (`None` when absent).
    fn read_reg_raw(root: HKEY, subkey: &str, name: &str) -> Option<(REG_VALUE_TYPE, Vec<u8>)> {
        let sub_w = to_wide(subkey);
        let mut h = HKEY::default();
        if unsafe { RegOpenKeyExW(root, PCWSTR(sub_w.as_ptr()), Some(0), KEY_READ, &mut h) }
            .is_err()
        {
            return None;
        }
        let name_w = to_wide(name);
        let mut vtype = REG_VALUE_TYPE(0);
        let mut buf = vec![0u8; 4096];
        let mut len = buf.len() as u32;
        let ok = unsafe {
            RegQueryValueExW(
                h,
                PCWSTR(name_w.as_ptr()),
                None,
                Some(&mut vtype),
                Some(buf.as_mut_ptr()),
                Some(&mut len),
            )
        };
        unsafe {
            let _ = RegCloseKey(h);
        }
        if ok.is_err() {
            return None;
        }
        buf.truncate(len as usize);
        Some((vtype, buf))
    }

    /// Endpoint FX values OpenGear overwrites on attach, with the name of their backup value.
    /// A backup of type `REG_NONE` records that the value did not exist (deleted on detach).
    const FX_SETTINGS_BACKUPS: [(&str, &str); 4] = [
        (PKEY_FX_EFX_MODES, "OpenGearBackup_EFX_Modes"),
        (PKEY_FX_SFX_MODES, PKEY_FX_SFX_MODES_BACKUP),
        (PKEY_DISABLE_SYSFX, "OpenGearBackup_DisableSysFx"),
        (PKEY_FX_ASSOCIATION, "OpenGearBackup_FxAssociation"),
    ];

    /// Save each value attach is about to overwrite, once (an existing backup is the original).
    fn backup_fx_settings(root: HKEY, fx_key: &str) -> Result<()> {
        for (name, backup) in FX_SETTINGS_BACKUPS {
            if read_reg_raw(root, fx_key, backup).is_some() {
                continue;
            }
            let (vtype, data) = read_reg_raw(root, fx_key, name).unwrap_or((REG_NONE, Vec::new()));
            set_reg_raw(root, fx_key, backup, vtype, &data)
                .with_context(|| format!("Sauvegarde de {name} impossible"))?;
        }
        Ok(())
    }

    /// Put back every value saved by [`backup_fx_settings`] exactly (type and bytes).
    fn restore_fx_settings(root: HKEY, fx_key: &str) {
        for (name, backup) in FX_SETTINGS_BACKUPS {
            let Some((vtype, data)) = read_reg_raw(root, fx_key, backup) else {
                continue;
            };
            let restored = if vtype == REG_NONE {
                delete_reg_value(root, fx_key, name);
                true
            } else {
                set_reg_raw(root, fx_key, name, vtype, &data).is_ok()
            };
            if restored {
                delete_reg_value(root, fx_key, backup);
            } else {
                tracing::warn!("Restauration de {fx_key}\\{name} échouée, sauvegarde conservée");
            }
        }
    }

    fn read_reg_sz(root: HKEY, subkey: &str, name: &str) -> Option<String> {
        let sub_w = to_wide(subkey);
        let mut h = HKEY::default();
        if unsafe { RegOpenKeyExW(root, PCWSTR(sub_w.as_ptr()), Some(0), KEY_READ, &mut h) }
            .is_err()
        {
            return None;
        }
        let name_w = to_wide(name);
        let mut vtype = REG_VALUE_TYPE(0);
        let mut buf = [0u8; 512];
        let mut len = buf.len() as u32;
        let ok = unsafe {
            RegQueryValueExW(
                h,
                PCWSTR(name_w.as_ptr()),
                None,
                Some(&mut vtype),
                Some(buf.as_mut_ptr()),
                Some(&mut len),
            )
        };
        unsafe {
            let _ = RegCloseKey(h);
        }
        if ok.is_err() || (vtype != REG_SZ && vtype != REG_MULTI_SZ) {
            return None;
        }
        let u16s: Vec<u16> = buf[..len as usize]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&c| c != 0)
            .collect();
        Some(String::from_utf16_lossy(&u16s))
    }

    fn read_reg_dword(root: HKEY, subkey: &str, name: &str) -> Option<u32> {
        let sub_w = to_wide(subkey);
        let mut h = HKEY::default();
        if unsafe { RegOpenKeyExW(root, PCWSTR(sub_w.as_ptr()), Some(0), KEY_READ, &mut h) }
            .is_err()
        {
            return None;
        }
        let name_w = to_wide(name);
        let mut vtype = REG_VALUE_TYPE(0);
        let mut buf = [0u8; 4];
        let mut len = 4u32;
        let ok = unsafe {
            RegQueryValueExW(
                h,
                PCWSTR(name_w.as_ptr()),
                None,
                Some(&mut vtype),
                Some(buf.as_mut_ptr()),
                Some(&mut len),
            )
        };
        unsafe {
            let _ = RegCloseKey(h);
        }
        if ok.is_err() || vtype != REG_DWORD || len < 4 {
            return None;
        }
        Some(u32::from_le_bytes(buf))
    }

    fn delete_reg_value(root: HKEY, subkey: &str, name: &str) {
        let sub_w = to_wide(subkey);
        let mut h = HKEY::default();
        if unsafe { RegOpenKeyExW(root, PCWSTR(sub_w.as_ptr()), Some(0), KEY_WRITE, &mut h) }
            .is_ok()
        {
            let name_w = to_wide(name);
            unsafe {
                let _ = RegDeleteValueW(h, PCWSTR(name_w.as_ptr()));
                let _ = RegCloseKey(h);
            }
        }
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
        set_reg_sz(
            HKEY_CLASSES_ROOT,
            &clsid_key,
            None,
            "OpenGear Voice DSP Audio Processing Object",
        )?;
        set_reg_sz(HKEY_CLASSES_ROOT, &inproc_key, None, &dll_str)?;
        set_reg_sz(
            HKEY_CLASSES_ROOT,
            &inproc_key,
            Some("ThreadingModel"),
            "Both",
        )?;

        let apo_key = format!(
            r"SOFTWARE\Classes\AudioEngine\AudioProcessingObjects\{OPENGEAR_APO_CLSID_STR}"
        );
        set_reg_sz(
            HKEY_LOCAL_MACHINE,
            &apo_key,
            Some("FriendlyName"),
            "OpenGear Voice DSP APO",
        )?;
        set_reg_sz(
            HKEY_LOCAL_MACHINE,
            &apo_key,
            Some("Copyright"),
            "OpenGear Contributors",
        )?;
        set_reg_dword(HKEY_LOCAL_MACHINE, &apo_key, "MajorVersion", 1)?;
        set_reg_dword(HKEY_LOCAL_MACHINE, &apo_key, "MinorVersion", 0)?;
        // APO_FLAG_INPLACE (1) | SAMPLESPERFRAME (2) | FRAMESPERSECOND (4) | BITSPERSAMPLE (8) = 0x0F
        set_reg_dword(HKEY_LOCAL_MACHINE, &apo_key, "Flags", 0x0F)?;
        set_reg_dword(HKEY_LOCAL_MACHINE, &apo_key, "MinInputConnections", 1)?;
        set_reg_dword(HKEY_LOCAL_MACHINE, &apo_key, "MaxInputConnections", 1)?;
        set_reg_dword(HKEY_LOCAL_MACHINE, &apo_key, "MinOutputConnections", 1)?;
        set_reg_dword(HKEY_LOCAL_MACHINE, &apo_key, "MaxOutputConnections", 1)?;
        set_reg_dword(HKEY_LOCAL_MACHINE, &apo_key, "MaxInstances", 0xFFFF_FFFF)?;
        set_reg_dword(HKEY_LOCAL_MACHINE, &apo_key, "NumAPOInterfaces", 1)?;
        set_reg_sz(
            HKEY_LOCAL_MACHINE,
            &apo_key,
            Some("APOInterface0"),
            "{FD7F2B29-24D0-4B5C-B177-592C39F9CA10}",
        )?;
        Ok(())
    }

    pub fn list_active_capture_endpoints() -> Vec<(String, String)> {
        let root_w = to_wide(MMDEVICES_CAPTURE);
        let mut h_root = HKEY::default();
        if unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(root_w.as_ptr()),
                Some(0),
                KEY_READ,
                &mut h_root,
            )
        }
        .is_err()
        {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut idx = 0u32;
        let mut name_buf = [0u16; 128];
        loop {
            let mut len = name_buf.len() as u32;
            let res = unsafe {
                RegEnumKeyExW(
                    h_root,
                    idx,
                    Some(PWSTR(name_buf.as_mut_ptr())),
                    &mut len,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if res.is_err() {
                break;
            }
            idx += 1;
            let guid = String::from_utf16_lossy(&name_buf[..len as usize]);
            let ep_key = format!(r"{MMDEVICES_CAPTURE}\{guid}");
            if read_reg_dword(HKEY_LOCAL_MACHINE, &ep_key, "DeviceState") != Some(1) {
                continue;
            }
            let props_key = format!(r"{ep_key}\Properties");
            let desc = read_reg_sz(HKEY_LOCAL_MACHINE, &props_key, PKEY_DEVICE_DESC)
                .or_else(|| read_reg_sz(HKEY_LOCAL_MACHINE, &props_key, PKEY_FRIENDLY_NAME))
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| guid.clone());
            let iface = read_reg_sz(HKEY_LOCAL_MACHINE, &props_key, PKEY_IFACE_NAME)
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
        unsafe {
            let _ = RegCloseKey(h_root);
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

    pub fn attached_endpoint_guid() -> Option<String> {
        let needle = OPENGEAR_APO_CLSID_STR.to_ascii_lowercase();
        for (guid, _) in list_active_capture_endpoints() {
            let fx_key = format!(r"{MMDEVICES_CAPTURE}\{guid}\FxProperties");
            for key in [PKEY_FX_EFX_CLSID, PKEY_FX_LFX_CLSID, PKEY_FX_SFX_CLSID] {
                if let Some(val) = read_reg_sz(HKEY_LOCAL_MACHINE, &fx_key, key)
                    && val.to_ascii_lowercase().contains(&needle)
                {
                    return Some(guid);
                }
            }
        }
        None
    }

    /// `MMDevices\...\FxProperties` is owned by `TrustedInstaller`/`SYSTEM` by default on Windows 10/11.
    /// Take ownership for `BUILTIN\Administrators` (`S-1-5-32-544`) and grant `KEY_ALL_ACCESS`
    /// (same documented Win32 Security API mechanism used by Equalizer APO).
    fn ensure_fx_key_writable(subkey: &str) -> Result<()> {
        if !crate::is_elevated() {
            bail!("Droits administrateur requis pour attacher l'APO audio sur ce micro.");
        }
        #[repr(C)]
        struct Luid {
            low_part: u32,
            high_part: i32,
        }
        #[repr(C)]
        struct LuidAndAttributes {
            luid: Luid,
            attributes: u32,
        }
        #[repr(C)]
        struct TokenPrivileges {
            privilege_count: u32,
            privileges: [LuidAndAttributes; 1],
        }
        #[repr(C)]
        struct TrusteeW {
            p_multiple_trustee: *mut c_void,
            multiple_trustee_operation: u32,
            trustee_form: u32,
            trustee_type: u32,
            ptstr_name: *mut c_void,
        }
        #[repr(C)]
        struct ExplicitAccessW {
            grf_access_permissions: u32,
            grf_access_mode: u32,
            grf_inheritance: u32,
            trustee: TrusteeW,
        }
        #[link(name = "kernel32", kind = "raw-dylib")]
        unsafe extern "system" {
            fn GetCurrentProcess() -> *mut c_void;
        }
        #[link(name = "advapi32", kind = "raw-dylib")]
        unsafe extern "system" {
            fn OpenProcessToken(
                process_handle: *mut c_void,
                desired_access: u32,
                token_handle: *mut *mut c_void,
            ) -> i32;
            fn LookupPrivilegeValueW(
                lp_system_name: *const u16,
                lp_name: *const u16,
                lp_luid: *mut Luid,
            ) -> i32;
            fn AdjustTokenPrivileges(
                token_handle: *mut c_void,
                disable_all: i32,
                new_state: *const TokenPrivileges,
                buffer_length: u32,
                previous_state: *mut c_void,
                return_length: *mut u32,
            ) -> i32;
            fn ConvertStringSidToSidW(string_sid: *const u16, sid: *mut *mut c_void) -> i32;
            fn GetNamedSecurityInfoW(
                object_name: *const u16,
                object_type: u32,
                security_info: u32,
                ppsid_owner: *mut *mut c_void,
                ppsid_group: *mut *mut c_void,
                pp_dacl: *mut *mut c_void,
                pp_sacl: *mut *mut c_void,
                pp_sd: *mut *mut c_void,
            ) -> u32;
            fn SetEntriesInAclW(
                count: u32,
                explicit_entries: *const ExplicitAccessW,
                old_acl: *mut c_void,
                new_acl: *mut *mut c_void,
            ) -> u32;
            fn SetNamedSecurityInfoW(
                object_name: *mut u16,
                object_type: u32,
                security_info: u32,
                psid_owner: *mut c_void,
                psid_group: *mut c_void,
                p_dacl: *mut c_void,
                p_sacl: *mut c_void,
            ) -> u32;
        }

        const TOKEN_ADJUST_PRIVILEGES: u32 = 0x0020;
        const TOKEN_QUERY: u32 = 0x0008;
        const SE_PRIVILEGE_ENABLED: u32 = 0x0002;
        const SE_REGISTRY_KEY: u32 = 4;
        const OWNER_SECURITY_INFORMATION: u32 = 0x0000_0001;
        const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
        const KEY_ALL_ACCESS: u32 = 0x000F_003F;
        const GRANT_ACCESS: u32 = 1;
        const SUB_CONTAINERS_AND_OBJECTS_INHERIT: u32 = 0x3;
        const TRUSTEE_IS_SID: u32 = 0;
        const TRUSTEE_IS_WELL_KNOWN_GROUP: u32 = 5;

        unsafe {
            let mut h_token: *mut c_void = std::ptr::null_mut();
            if OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
                &mut h_token,
            ) != 0
            {
                let priv_w = to_wide("SeTakeOwnershipPrivilege");
                let mut luid = Luid {
                    low_part: 0,
                    high_part: 0,
                };
                if LookupPrivilegeValueW(std::ptr::null(), priv_w.as_ptr(), &mut luid) != 0 {
                    let tp = TokenPrivileges {
                        privilege_count: 1,
                        privileges: [LuidAndAttributes {
                            luid,
                            attributes: SE_PRIVILEGE_ENABLED,
                        }],
                    };
                    let _ = AdjustTokenPrivileges(
                        h_token,
                        0,
                        &tp,
                        0,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    );
                }
                let _ = CloseHandle(HANDLE(h_token));
            }

            let sid_str = to_wide("S-1-5-32-544");
            let mut admin_sid: *mut c_void = std::ptr::null_mut();
            if ConvertStringSidToSidW(sid_str.as_ptr(), &mut admin_sid) == 0 || admin_sid.is_null()
            {
                bail!("Impossible de résoudre le SID Administrateurs");
            }

            let mut obj_w = to_wide(&format!(r"MACHINE\{subkey}"));
            let err_owner = SetNamedSecurityInfoW(
                obj_w.as_mut_ptr(),
                SE_REGISTRY_KEY,
                OWNER_SECURITY_INFORMATION,
                admin_sid,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            if err_owner != 0 {
                LocalFree(admin_sid);
                bail!("Prise de propriété FxProperties refusée (code {err_owner})");
            }

            let mut old_dacl: *mut c_void = std::ptr::null_mut();
            let mut sd: *mut c_void = std::ptr::null_mut();
            let err_get = GetNamedSecurityInfoW(
                obj_w.as_ptr(),
                SE_REGISTRY_KEY,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut old_dacl,
                std::ptr::null_mut(),
                &mut sd,
            );
            if err_get == 0 {
                let ea = ExplicitAccessW {
                    grf_access_permissions: KEY_ALL_ACCESS,
                    grf_access_mode: GRANT_ACCESS,
                    grf_inheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
                    trustee: TrusteeW {
                        p_multiple_trustee: std::ptr::null_mut(),
                        multiple_trustee_operation: 0,
                        trustee_form: TRUSTEE_IS_SID,
                        trustee_type: TRUSTEE_IS_WELL_KNOWN_GROUP,
                        ptstr_name: admin_sid,
                    },
                };
                let mut new_dacl: *mut c_void = std::ptr::null_mut();
                if SetEntriesInAclW(1, &ea, old_dacl, &mut new_dacl) == 0 && !new_dacl.is_null() {
                    let _ = SetNamedSecurityInfoW(
                        obj_w.as_mut_ptr(),
                        SE_REGISTRY_KEY,
                        DACL_SECURITY_INFORMATION,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        new_dacl,
                        std::ptr::null_mut(),
                    );
                    LocalFree(new_dacl);
                }
                if !sd.is_null() {
                    LocalFree(sd);
                }
            }
            LocalFree(admin_sid);
        }
        Ok(())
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

    /// Restore every microphone the APO is attached to; returns whether anything changed.
    fn detach_all_endpoints() -> bool {
        let needle = OPENGEAR_APO_CLSID_STR.to_ascii_lowercase();
        let mut changed = false;
        for (guid, _) in list_active_capture_endpoints() {
            let fx_key = format!(r"{MMDEVICES_CAPTURE}\{guid}\FxProperties");
            let has_ours = [PKEY_FX_EFX_CLSID, PKEY_FX_LFX_CLSID, PKEY_FX_SFX_CLSID]
                .iter()
                .any(|k| {
                    read_reg_sz(HKEY_LOCAL_MACHINE, &fx_key, k)
                        .unwrap_or_default()
                        .to_ascii_lowercase()
                        .contains(&needle)
                });
            if !has_ours {
                continue;
            }
            let _ = ensure_fx_key_writable(&fx_key);
            for (pkey, backup) in [
                (PKEY_FX_EFX_CLSID, PKEY_FX_EFX_BACKUP),
                (PKEY_FX_LFX_CLSID, PKEY_FX_LFX_BACKUP),
                (PKEY_FX_SFX_CLSID, PKEY_FX_SFX_BACKUP),
            ] {
                if let Some(prev) = read_reg_sz(HKEY_LOCAL_MACHINE, &fx_key, backup) {
                    let _ = set_reg_sz(HKEY_LOCAL_MACHINE, &fx_key, Some(pkey), &prev);
                    delete_reg_value(HKEY_LOCAL_MACHINE, &fx_key, backup);
                } else if read_reg_sz(HKEY_LOCAL_MACHINE, &fx_key, pkey)
                    .unwrap_or_default()
                    .to_ascii_lowercase()
                    .contains(&needle)
                {
                    delete_reg_value(HKEY_LOCAL_MACHINE, &fx_key, pkey);
                }
            }
            restore_fx_settings(HKEY_LOCAL_MACHINE, &fx_key);
            changed = true;
        }
        changed
    }

    pub fn attach_apo_to_endpoint(endpoint_guid: &str) -> Result<()> {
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

        let fx_key = format!(r"{MMDEVICES_CAPTURE}\{endpoint_guid}\FxProperties");
        ensure_fx_key_writable(&fx_key)?;
        for (pkey, backup) in [
            (PKEY_FX_EFX_CLSID, PKEY_FX_EFX_BACKUP),
            (PKEY_FX_LFX_CLSID, PKEY_FX_LFX_BACKUP),
            (PKEY_FX_SFX_CLSID, PKEY_FX_SFX_BACKUP),
        ] {
            if let Some(prev) = read_reg_sz(HKEY_LOCAL_MACHINE, &fx_key, pkey)
                && !prev.eq_ignore_ascii_case(OPENGEAR_APO_CLSID_STR)
                && read_reg_sz(HKEY_LOCAL_MACHINE, &fx_key, backup).is_none()
            {
                let _ = set_reg_sz(HKEY_LOCAL_MACHINE, &fx_key, Some(backup), &prev);
            }
        }
        // Everything below is overwritten: back it up first so detaching restores it exactly.
        backup_fx_settings(HKEY_LOCAL_MACHINE, &fx_key)?;
        // Match the exact Windows 11 Capture APO schema (KSNODETYPE_MICROPHONE + EFX/LFX + modes).
        let _ = set_reg_dword(HKEY_LOCAL_MACHINE, &fx_key, PKEY_DISABLE_SYSFX, 0);
        let _ = set_reg_sz(
            HKEY_LOCAL_MACHINE,
            &fx_key,
            Some(PKEY_FX_ASSOCIATION),
            KSNODETYPE_MICROPHONE,
        );
        set_reg_sz(
            HKEY_LOCAL_MACHINE,
            &fx_key,
            Some(PKEY_FX_EFX_CLSID),
            OPENGEAR_APO_CLSID_STR,
        )?;
        set_reg_sz(
            HKEY_LOCAL_MACHINE,
            &fx_key,
            Some(PKEY_FX_LFX_CLSID),
            OPENGEAR_APO_CLSID_STR,
        )?;
        let modes = &[
            AUDIO_SIGNALPROCESSINGMODE_DEFAULT,
            AUDIO_SIGNALPROCESSINGMODE_SPEECH,
            AUDIO_SIGNALPROCESSINGMODE_COMM,
        ];
        set_reg_multi_sz(HKEY_LOCAL_MACHINE, &fx_key, PKEY_FX_EFX_MODES, modes)?;
        let _ = set_reg_multi_sz(HKEY_LOCAL_MACHINE, &fx_key, PKEY_FX_SFX_MODES, modes);
        restart_audio_service();
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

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
            use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteTreeW};
            let key = format!(r"Software\OpenGearTest\fx_{}", std::process::id());
            // Before attach: a vendor DWORD and multi-string exist, FxAssociation does not.
            set_reg_dword(HKEY_CURRENT_USER, &key, PKEY_DISABLE_SYSFX, 1).unwrap();
            set_reg_multi_sz(HKEY_CURRENT_USER, &key, PKEY_FX_EFX_MODES, &["{VENDOR}"]).unwrap();
            let before_modes = read_reg_raw(HKEY_CURRENT_USER, &key, PKEY_FX_EFX_MODES).unwrap();

            backup_fx_settings(HKEY_CURRENT_USER, &key).unwrap();
            // Attach overwrites all of them.
            set_reg_dword(HKEY_CURRENT_USER, &key, PKEY_DISABLE_SYSFX, 0).unwrap();
            set_reg_multi_sz(HKEY_CURRENT_USER, &key, PKEY_FX_EFX_MODES, &["{OURS}"]).unwrap();
            set_reg_sz(HKEY_CURRENT_USER, &key, Some(PKEY_FX_ASSOCIATION), "{MIC}").unwrap();
            // A second attach must not replace the original backup with our own values.
            backup_fx_settings(HKEY_CURRENT_USER, &key).unwrap();

            restore_fx_settings(HKEY_CURRENT_USER, &key);
            assert_eq!(
                read_reg_dword(HKEY_CURRENT_USER, &key, PKEY_DISABLE_SYSFX),
                Some(1)
            );
            assert_eq!(
                read_reg_raw(HKEY_CURRENT_USER, &key, PKEY_FX_EFX_MODES),
                Some(before_modes)
            );
            assert!(read_reg_raw(HKEY_CURRENT_USER, &key, PKEY_FX_ASSOCIATION).is_none());
            for (_, backup) in FX_SETTINGS_BACKUPS {
                assert!(read_reg_raw(HKEY_CURRENT_USER, &key, backup).is_none());
            }

            let parent = to_wide(r"Software\OpenGearTest");
            unsafe {
                let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(parent.as_ptr()));
            }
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
    save_and_publish_params(params)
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
                firmware: Some("DSP v1 + RNNoise".to_string()),
            },
            endpoints,
            target_mic,
            preset: "custom".to_string(),
            params,
            monitor: None,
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
        let hb = imp::read_apo_heartbeat();
        vec![
            DeviceSpec::simple(
                "Moteur DSP",
                if dll_ok {
                    "OpenGear Voice APO (RNNoise IA + VAD Gate, sans G HUB)"
                } else {
                    "DLL APO non installée (lancer OpenGear-Setup.exe en admin)"
                },
            ),
            DeviceSpec::simple(
                "Statut temps réel",
                if hb > 0 {
                    format!("Actif dans audiodg.exe ({hb} trames traitées)")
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
            .help("Active le traitement vocal temps réel (RNNoise IA, HPF, gate, EQ, de-esser, compresseur, limiteur) sans aucun pilote constructeur."),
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
                "Réduction de bruit IA (RNNoise)",
                Section::Audio,
                self.params.nr_enabled != 0,
            ),
            Setting::slider(
                S_NR_STRENGTH,
                "Intensité RNNoise IA",
                Section::Audio,
                (0.0, 24.0, 0.5),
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
                if target == "none" {
                    detach_apo_from_all_endpoints(true)?;
                    self.target_mic = "none".to_string();
                } else {
                    attach_apo_to_endpoint(target)?;
                    self.target_mic = target.to_string();
                }
                return Ok(());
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
