//! Shared onboard-memory capability for mice and keyboards with hardware profile slots,
//! flash macro storage, and pre-write flash backups.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Current binding of one programmable hardware button stored in an onboard profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OnboardButtonBinding {
    pub hex: String,
    pub label: String,
}

/// Global onboard-memory summary of a device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OnboardMemoryInfo {
    /// `"onboard"` or `"host"` when the device supports switching modes.
    pub mode: Option<String>,
    pub mode_label: Option<String>,
    pub profile_count: u8,
    pub button_count: u8,
    pub active_profile: u16,
    pub active_dpi_index: u8,
    pub writable: bool,
    pub macros_supported: bool,
}

/// Summary of one hardware profile slot stored inside a device's flash/ROM memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OnboardProfileSummary {
    pub slot: u16,
    pub name: String,
    pub active: bool,
    pub dpi_stages: Vec<u16>,
    pub default_dpi_idx: Option<u8>,
    pub report_rate_hz: Option<u16>,
    pub editable: bool,
    pub sector_addr: Option<String>,
    pub from_rom: bool,
    pub crc_valid: Option<bool>,
    pub buttons: Vec<OnboardButtonBinding>,
}

/// Editable fields written to an onboard profile slot.
#[derive(Debug, Clone, Default)]
pub struct OnboardProfilePatch {
    pub report_rate_hz: Option<u16>,
    pub default_dpi_idx: Option<u8>,
    pub dpi_stages: Option<Vec<u16>>,
    pub button_hexes: Option<Vec<String>>,
}

/// Portable onboard hardware macro step (USB HID usages & 1-based mouse buttons).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OnboardMacroStep {
    KeyPress(u8),
    KeyRelease(u8),
    MousePress(u8),
    MouseRelease(u8),
    DelayMs(u16),
}

/// Metadata for a pre-write flash backup stored on disk by a driver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OnboardBackupEntry {
    pub file: String,
    pub tag: String,
    pub sector_hex: String,
    pub size: u64,
    pub created_ms: u64,
}

/// Device exposing onboard hardware profile slots and/or flash backups.
pub trait OnboardMemory {
    fn onboard_info(&self) -> Option<OnboardMemoryInfo> {
        None
    }

    fn onboard_profiles(&self) -> Vec<OnboardProfileSummary>;

    fn button_presets(&self) -> Vec<OnboardButtonBinding> {
        Vec::new()
    }

    fn set_active_onboard_profile(&mut self, slot: u16) -> Result<()>;

    fn reload_onboard_profiles(&mut self) -> Result<()> {
        Ok(())
    }

    fn write_onboard_profile(
        &mut self,
        slot_index: usize,
        patch: &OnboardProfilePatch,
    ) -> Result<()> {
        let _ = (slot_index, patch);
        anyhow::bail!("Écriture de profil embarqué non supportée sur cet appareil")
    }

    fn write_onboard_macro(
        &mut self,
        profile_index: usize,
        button_index: usize,
        steps: &[OnboardMacroStep],
    ) -> Result<()> {
        let _ = (profile_index, button_index, steps);
        anyhow::bail!("Écriture de macro embarquée non supportée sur cet appareil")
    }

    fn onboard_backups(&self) -> Vec<OnboardBackupEntry> {
        Vec::new()
    }

    fn restore_onboard_backup(&mut self, file: &str) -> Result<String> {
        let _ = file;
        anyhow::bail!("Restauration de sauvegarde flash non supportée sur cet appareil")
    }
}

/// Folder name of one device inside a [`BackupStore`]: keeps `[A-Za-z0-9_-]`, maps every other
/// character to `_`, at most 64 characters and never empty, so a serial number or HID path can
/// never point outside the store.
pub fn backup_device_key(raw: &str) -> String {
    let key: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if key.trim_matches('_').is_empty() {
        "inconnu".to_string()
    } else {
        key
    }
}

/// Shared on-disk store (`%APPDATA%\OpenGear\backups\<subdir>`) for pre-flash hardware backups.
///
/// Backup ids (flash sectors, file ids) are shared by every device of a brand, so backups are
/// kept per device in `<subdir>\<device key>` ([`BackupStore::save_for_device`]); files written
/// by older versions directly in `<subdir>` stay listable and restorable as legacy backups.
#[derive(Debug, Clone, Copy)]
pub struct BackupStore {
    pub subdir: &'static str,
    pub prefix: &'static str,
}

impl BackupStore {
    pub fn dir(self) -> PathBuf {
        #[cfg(feature = "sim")]
        if let Some(root) = crate::sim::data_root_override() {
            return root.join("backups").join(self.subdir);
        }
        std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("OpenGear")
            .join("backups")
            .join(self.subdir)
    }

    pub fn file_name(self, id: u16, tag: &str, ms: u64) -> String {
        format!("{}{id:04X}_{tag}_{ms}.bin", self.prefix)
    }

    pub fn parse_id(self, name: &str) -> Option<u16> {
        let hex = name.strip_prefix(self.prefix)?.get(..4)?;
        u16::from_str_radix(hex, 16).ok()
    }

    pub fn parse_name(self, name: &str) -> Option<(u16, String, u64)> {
        let id = self.parse_id(name)?;
        let sep_idx = self.prefix.len() + 4;
        if name.as_bytes().get(sep_idx) != Some(&b'_') {
            return None;
        }
        let rest = name.get(sep_idx + 1..)?.strip_suffix(".bin")?;
        let (tag, ms) = rest.rsplit_once('_')?;
        let ms: u64 = ms.parse().ok()?;
        if tag.is_empty() || !tag.chars().all(|c| c.is_ascii_alphanumeric()) {
            return None;
        }
        Some((id, tag.to_string(), ms))
    }

    /// Folder holding the backups of one device (see [`backup_device_key`]).
    pub fn device_dir(self, device_key: &str) -> PathBuf {
        self.dir().join(backup_device_key(device_key))
    }

    /// Legacy backups written directly in the store folder (before per-device folders).
    pub fn list(self) -> Vec<OnboardBackupEntry> {
        let mut out = self.list_in(&self.dir());
        out.sort_by_key(|a| std::cmp::Reverse(a.created_ms));
        out
    }

    /// Backups of one device plus the legacy ones (device unknown), newest first.
    pub fn list_for_device(self, device_key: &str) -> Vec<OnboardBackupEntry> {
        let mut out = self.list_in(&self.device_dir(device_key));
        out.extend(self.list_in(&self.dir()));
        out.sort_by_key(|a| std::cmp::Reverse(a.created_ms));
        out
    }

    fn list_in(self, dir: &Path) -> Vec<OnboardBackupEntry> {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        rd.flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                let (id, tag, ms) = self.parse_name(&name)?;
                let size = e.metadata().ok()?.len();
                Some(OnboardBackupEntry {
                    file: name,
                    tag,
                    sector_hex: format!("0x{id:04X}"),
                    size,
                    created_ms: ms,
                })
            })
            .collect()
    }

    fn valid_file_name(self, file_name: &str) -> bool {
        !file_name.contains(['/', '\\', ':'])
            && !file_name.contains("..")
            && self.parse_name(file_name).is_some()
    }

    /// Resolve a legacy `file_name` inside this store's directory, rejecting any path traversal.
    pub fn path_for(self, file_name: &str) -> Option<PathBuf> {
        if !self.valid_file_name(file_name) {
            return None;
        }
        let path = self.dir().join(file_name);
        path.is_file().then_some(path)
    }

    /// Resolve a backup listed by [`BackupStore::list_for_device`]: the device folder first, then
    /// the legacy store folder. Path traversal is rejected.
    pub fn path_for_device(self, device_key: &str, file_name: &str) -> Option<PathBuf> {
        if !self.valid_file_name(file_name) {
            return None;
        }
        let own = self.device_dir(device_key).join(file_name);
        if own.is_file() {
            return Some(own);
        }
        self.path_for(file_name)
    }

    /// Save a backup in the device's own folder; pruning only looks at that folder.
    pub fn save_for_device(
        self,
        device_key: &str,
        id: u16,
        tag: &str,
        bytes: &[u8],
        keep_per_id: Option<usize>,
    ) -> std::io::Result<PathBuf> {
        self.save_to(&self.device_dir(device_key), id, tag, bytes, keep_per_id)
    }

    pub fn save_to(
        self,
        dir: &Path,
        id: u16,
        tag: &str,
        bytes: &[u8],
        keep_per_id: Option<usize>,
    ) -> std::io::Result<PathBuf> {
        std::fs::create_dir_all(dir)?;
        let mut ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let path = loop {
            let candidate = dir.join(self.file_name(id, tag, ms));
            if !candidate.exists() {
                break candidate;
            }
            ms = ms.saturating_add(1);
        };
        std::fs::write(&path, bytes)?;
        if let Some(keep) = keep_per_id {
            self.prune(dir, id, keep);
        }
        Ok(path)
    }

    pub fn save(
        self,
        id: u16,
        tag: &str,
        bytes: &[u8],
        keep_per_id: Option<usize>,
    ) -> std::io::Result<PathBuf> {
        self.save_to(&self.dir(), id, tag, bytes, keep_per_id)
    }

    /// Keep at most `keep` backups of `id` in `dir`: the oldest one (the original content, taken
    /// before OpenGear first wrote this slot) and the newest one (just written) are never deleted,
    /// even with `keep < 2`; only the oldest intermediate ones are.
    fn prune(self, dir: &Path, id: u16, keep: usize) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        let mut matching: Vec<(u64, PathBuf)> = rd
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                let (entry_id, _, ms) = self.parse_name(&name)?;
                (entry_id == id).then_some((ms, e.path()))
            })
            .collect();
        let keep = keep.max(2);
        if matching.len() <= keep {
            return;
        }
        matching.sort();
        // [original, intermediates…, newest keep-1]: drop the oldest intermediates.
        let excess = matching.len() - keep;
        for (_, old_path) in matching.into_iter().skip(1).take(excess) {
            let _ = std::fs::remove_file(old_path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_STORE: BackupStore = BackupStore {
        subdir: "test_vendor",
        prefix: "sec",
    };

    #[test]
    fn backup_store_parses_rejects_traversal_and_prunes() {
        let name = TEST_STORE.file_name(0x0007, "profil", 1_700_000_000_000);
        assert_eq!(
            TEST_STORE.parse_name(&name),
            Some((0x0007, "profil".into(), 1_700_000_000_000))
        );
        assert!(TEST_STORE.path_for(&format!("../{name}")).is_none());
        assert!(TEST_STORE.parse_name("bad_name.bin").is_none());

        let dir =
            std::env::temp_dir().join(format!("opengear_backup_store_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p1 = TEST_STORE
            .save_to(&dir, 0x0001, "tag", b"a", Some(2))
            .unwrap();
        let p2 = TEST_STORE
            .save_to(&dir, 0x0001, "tag", b"b", Some(2))
            .unwrap();
        let p3 = TEST_STORE
            .save_to(&dir, 0x0001, "tag", b"c", Some(2))
            .unwrap();
        assert!(p1.exists(), "the original backup is never pruned");
        assert!(
            !p2.exists(),
            "oldest intermediate backup pruned past keep=2"
        );
        assert!(p3.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keep_one_never_deletes_the_backup_just_written() {
        let dir =
            std::env::temp_dir().join(format!("opengear_backup_keep1_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = TEST_STORE
            .save_to(&dir, 0x0002, "tag", b"a", Some(1))
            .unwrap();
        for b in [b"b", b"c", b"d"] {
            let last = TEST_STORE.save_to(&dir, 0x0002, "tag", b, Some(1)).unwrap();
            assert!(
                last.exists(),
                "la sauvegarde qui vient d'être écrite est conservée"
            );
        }
        assert!(first.exists(), "l'originale est conservée");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn device_key_is_sanitized_against_traversal() {
        assert_eq!(
            backup_device_key("corsair:corsair_1B1C_1B73_sub0_ABC"),
            "corsair_corsair_1B1C_1B73_sub0_ABC"
        );
        assert_eq!(backup_device_key("..\\..\\Windows"), "______Windows");
        assert_eq!(backup_device_key("../"), "inconnu");
        assert_eq!(backup_device_key(""), "inconnu");
        assert_eq!(backup_device_key(&"x".repeat(200)).len(), 64);
        let dir = TEST_STORE.device_dir("../../etc");
        assert_eq!(dir.parent(), Some(TEST_STORE.dir().as_path()));
        assert!(
            TEST_STORE
                .path_for_device("A", "../sec0003_profil_1.bin")
                .is_none()
        );
    }

    #[test]
    fn backups_are_kept_and_pruned_per_device() {
        let base = std::env::temp_dir().join(format!("opengear_backup_dev_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (dir_a, dir_b) = (base.join("mouse_A"), base.join("mouse_B"));
        let a_original = TEST_STORE
            .save_to(&dir_a, 0x0003, "profil", b"A0", Some(3))
            .unwrap();
        let b_original = TEST_STORE
            .save_to(&dir_b, 0x0003, "profil", b"B0", Some(3))
            .unwrap();
        // Mouse B rewrites the same sector many times: only B's intermediates are pruned.
        for i in 0..10u8 {
            TEST_STORE
                .save_to(&dir_b, 0x0003, "profil", &[i], Some(3))
                .unwrap();
        }
        assert!(
            a_original.exists(),
            "l'originale de la souris A est intacte"
        );
        assert!(
            b_original.exists(),
            "l'originale de la souris B est conservée"
        );
        assert_eq!(std::fs::read_dir(&dir_b).unwrap().count(), 3);
        assert_eq!(std::fs::read_dir(&dir_a).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }
}
