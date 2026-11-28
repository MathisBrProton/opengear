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

/// Shared on-disk store (`%APPDATA%\OpenGear\backups\<subdir>`) for pre-flash hardware backups.
#[derive(Debug, Clone, Copy)]
pub struct BackupStore {
    pub subdir: &'static str,
    pub prefix: &'static str,
}

impl BackupStore {
    pub fn dir(self) -> PathBuf {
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

    pub fn list(self) -> Vec<OnboardBackupEntry> {
        let Ok(rd) = std::fs::read_dir(self.dir()) else {
            return Vec::new();
        };
        let mut out: Vec<OnboardBackupEntry> = rd
            .flatten()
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
            .collect();
        out.sort_by_key(|a| std::cmp::Reverse(a.created_ms));
        out
    }

    /// Resolve `file_name` inside this store's directory, rejecting any path traversal.
    pub fn path_for(self, file_name: &str) -> Option<PathBuf> {
        if file_name.contains(['/', '\\', ':']) || file_name.contains("..") {
            return None;
        }
        self.parse_name(file_name)?;
        let path = self.dir().join(file_name);
        path.is_file().then_some(path)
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
        if matching.len() <= keep {
            return;
        }
        matching.sort_by_key(|a| std::cmp::Reverse(a.0));
        for (_, old_path) in matching.into_iter().skip(keep) {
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
        assert!(!p1.exists(), "oldest backup pruned past keep=2");
        assert!(p2.exists() && p3.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
