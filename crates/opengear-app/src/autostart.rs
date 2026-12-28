//! Start with Windows: elevated scheduled task, or the user's `Run` key.

use crate::single_instance::{acquire_single_instance, release_single_instance};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

pub(crate) const TASK_AUTOSTART: &str = r"\OpenGear\AutoStart";

pub(crate) const TASK_LAUNCH: &str = r"\OpenGear\LaunchAdmin";

#[cfg(windows)]
pub(crate) const WIN_CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Folder of an elevated install. Only administrators can write there: the elevated scheduled
/// tasks start this exe with admin rights and no UAC prompt, so a user-writable copy would let
/// any program running as the user swap it and gain admin rights at the next logon.
pub(crate) fn admin_install_dir() -> PathBuf {
    opengear_platform::program_files_dir().join("OpenGear")
}

/// Whether the task XML runs an exe inside `admin_root` (anything else must never run elevated).
fn task_runs_admin_only_exe(xml: &str, admin_root: &Path) -> bool {
    let Some(start) = xml.find("<Command>").map(|i| i + "<Command>".len()) else {
        return false;
    };
    let Some(len) = xml[start..].find("</Command>") else {
        return false;
    };
    let command = xml_unescape(&xml[start..start + len]);
    opengear_platform::is_within_dir(Path::new(command.trim().trim_matches('"')), admin_root)
}

fn build_task_xml(
    exe: &Path,
    args: &str,
    user_account: Option<&str>,
    logon_trigger: bool,
    enabled: bool,
) -> String {
    let user_xml = user_account
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .map(|u| format!("\n      <UserId>{}</UserId>", xml_escape(u)))
        .unwrap_or_default();
    let trigger_xml = if logon_trigger {
        format!(
            "\n  <Triggers>\n    <LogonTrigger>\n      <Enabled>{}</Enabled>{user_xml}\n    </LogonTrigger>\n  </Triggers>",
            if enabled { "true" } else { "false" }
        )
    } else {
        "\n  <Triggers />".to_string()
    };
    let args_xml = if args.trim().is_empty() {
        String::new()
    } else {
        format!("\n      <Arguments>{}</Arguments>", xml_escape(args))
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n\
<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n\
  <Principals>\r\n\
    <Principal id=\"Author\">{user_xml}\r\n\
      <LogonType>InteractiveToken</LogonType>\r\n\
      <RunLevel>HighestAvailable</RunLevel>\r\n\
    </Principal>\r\n\
  </Principals>{trigger_xml}\r\n\
  <Settings>\r\n\
    <MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>\r\n\
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\r\n\
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\r\n\
    <AllowHardTerminate>true</AllowHardTerminate>\r\n\
    <StartWhenAvailable>false</StartWhenAvailable>\r\n\
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>\r\n\
    <AllowStartOnDemand>true</AllowStartOnDemand>\r\n\
    <Enabled>{enabled}</Enabled>\r\n\
    <Hidden>false</Hidden>\r\n\
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\r\n\
    <Priority>5</Priority>\r\n\
  </Settings>\r\n\
  <Actions Context=\"Author\">\r\n\
    <Exec>\r\n\
      <Command>{}</Command>{args_xml}\r\n\
    </Exec>\r\n\
  </Actions>\r\n\
</Task>\r\n",
        xml_escape(&exe.display().to_string())
    )
}

fn decode_task_xml_stdout(raw: &[u8]) -> String {
    if raw.len() >= 2 && raw[0] == 0xFF && raw[1] == 0xFE {
        let units: Vec<u16> = raw[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    String::from_utf8_lossy(raw).into_owned()
}

#[cfg(windows)]
pub(crate) fn register_elevated_task(
    task_name: &str,
    exe: &Path,
    args: &str,
    user_account: Option<&str>,
    logon_trigger: bool,
    enabled: bool,
) -> Result<()> {
    use std::os::windows::process::CommandExt;

    anyhow::ensure!(
        opengear_platform::is_within_dir(exe, &opengear_platform::program_files_dir()),
        "Démarrage administrateur refusé : {} n'est pas dans Program Files. Réinstalle OpenGear \
         avec son installeur (droits administrateur).",
        exe.display()
    );
    let xml = build_task_xml(exe, args, user_account, logon_trigger, enabled);
    let mut bytes = Vec::with_capacity(2 + xml.len() * 2);
    bytes.extend_from_slice(&[0xFF, 0xFE]);
    for u in xml.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    let tmp_path = std::env::temp_dir().join(format!("opengear_task_{}.xml", std::process::id()));
    std::fs::write(&tmp_path, bytes).context("écriture XML tâche planifiée")?;

    let out = std::process::Command::new("schtasks")
        .args(["/Create", "/TN", task_name, "/XML"])
        .arg(&tmp_path)
        .arg("/F")
        .creation_flags(WIN_CREATE_NO_WINDOW)
        .output();
    let _ = std::fs::remove_file(&tmp_path);

    let out = out.context("exécution schtasks /Create")?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr);
        anyhow::bail!("Échec création tâche {task_name}: {}", msg.trim());
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn delete_scheduled_task(task_name: &str) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("schtasks")
        .args(["/Delete", "/TN", task_name, "/F"])
        .creation_flags(WIN_CREATE_NO_WINDOW)
        .output();
}

fn parse_task_xml_enabled(xml: &str) -> bool {
    !xml.contains("<Enabled>false</Enabled>")
}

#[cfg(windows)]
fn query_task_xml(task_name: &str) -> Option<String> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("schtasks")
        .args(["/Query", "/TN", task_name, "/XML"])
        .creation_flags(WIN_CREATE_NO_WINDOW)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| decode_task_xml_stdout(&out.stdout))
}

#[cfg(windows)]
pub(crate) fn task_enabled_state(task_name: &str) -> Option<bool> {
    query_task_xml(task_name).map(|xml| parse_task_xml_enabled(&xml))
}

/// Delete elevated tasks left by installs made before the move to Program Files: they start a
/// user-writable exe with admin rights. Autostart is kept, without admin rights, through the
/// `Run` key until OpenGear is reinstalled. Needs admin rights (elevated GUI startup).
pub fn retire_user_writable_elevated_tasks() {
    #[cfg(windows)]
    {
        let admin_root = opengear_platform::program_files_dir();
        for tn in [TASK_AUTOSTART, TASK_LAUNCH] {
            let Some(xml) = query_task_xml(tn) else {
                continue;
            };
            if task_runs_admin_only_exe(&xml, &admin_root) {
                continue;
            }
            if tn == TASK_AUTOSTART && parse_task_xml_enabled(&xml) {
                let _ = set_run_autostart_enabled(true, xml.contains("--minimized"));
            }
            delete_scheduled_task(tn);
            tracing::warn!(
                "Tâche {tn} supprimée : elle lançait en administrateur un exécutable modifiable \
                 sans droits admin. Réinstalle OpenGear pour retrouver le démarrage administrateur."
            );
        }
    }
}

/// Attempt to hand off launch to the pre-authorized elevated Task Scheduler task (`0 UAC`).
pub fn try_launch_via_elevated_task(minimized: bool) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // If an OpenGear instance is already running, wake it up directly instead of starting another.
        if !acquire_single_instance() {
            return true;
        }
        release_single_instance();

        let primary = if minimized {
            TASK_AUTOSTART
        } else {
            TASK_LAUNCH
        };
        let admin_root = opengear_platform::program_files_dir();
        for tn in [primary, TASK_LAUNCH] {
            // Never start a legacy task whose exe sits in a user-writable folder.
            if !query_task_xml(tn).is_some_and(|xml| task_runs_admin_only_exe(&xml, &admin_root)) {
                continue;
            }
            if let Ok(out) = std::process::Command::new("schtasks")
                .args(["/Run", "/TN", tn])
                .creation_flags(WIN_CREATE_NO_WINDOW)
                .output()
                && out.status.success()
            {
                return true;
            }
        }
        false
    }
    #[cfg(not(windows))]
    {
        let _ = minimized;
        false
    }
}

#[cfg(windows)]
fn is_run_autostart_enabled() -> bool {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };
    let subkey: Vec<u16> = OsStr::new("Software\\Microsoft\\Windows\\CurrentVersion\\Run")
        .encode_wide()
        .chain(Some(0))
        .collect();
    let val_name: Vec<u16> = OsStr::new("OpenGear")
        .encode_wide()
        .chain(Some(0))
        .collect();
    let mut hkey: HKEY = std::ptr::null_mut();
    let open_rc =
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) };
    if open_rc != 0 {
        return false;
    }
    let mut sz: u32 = 0;
    let query_rc = unsafe {
        RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut sz,
        )
    };
    unsafe { RegCloseKey(hkey) };
    query_rc == 0 && sz > 0
}

/// Last answer of [`is_autostart_enabled`]: asking the Task Scheduler starts a process (~40 ms),
/// and the whole UI state is rebuilt after every command.
static AUTOSTART: std::sync::Mutex<Option<(std::time::Instant, bool)>> =
    std::sync::Mutex::new(None);

fn autostart_cache() -> std::sync::MutexGuard<'static, Option<(std::time::Instant, bool)>> {
    AUTOSTART.lock().unwrap_or_else(|e| e.into_inner())
}

/// Read again after a minute: Windows settings can change it behind our back.
pub fn is_autostart_enabled() -> bool {
    const MAX_AGE: std::time::Duration = std::time::Duration::from_secs(60);
    let mut cache = autostart_cache();
    if let Some((at, enabled)) = *cache
        && at.elapsed() < MAX_AGE
    {
        return enabled;
    }
    #[cfg(windows)]
    let enabled = task_enabled_state(TASK_AUTOSTART) == Some(true) || is_run_autostart_enabled();
    #[cfg(not(windows))]
    let enabled = false;
    *cache = Some((std::time::Instant::now(), enabled));
    enabled
}

#[cfg(windows)]
pub(crate) fn set_run_autostart_enabled(enabled: bool, start_minimized: bool) -> Result<()> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_SZ, RegCloseKey, RegDeleteValueW, RegOpenKeyExW,
        RegSetValueExW,
    };
    let subkey: Vec<u16> = OsStr::new("Software\\Microsoft\\Windows\\CurrentVersion\\Run")
        .encode_wide()
        .chain(Some(0))
        .collect();
    let val_name: Vec<u16> = OsStr::new("OpenGear")
        .encode_wide()
        .chain(Some(0))
        .collect();
    let mut hkey: HKEY = std::ptr::null_mut();
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_WRITE, &mut hkey) };
    if rc != 0 {
        anyhow::bail!("Impossible d'ouvrir HKCU\\...\\Run (code {rc})");
    }
    if enabled {
        let exe = std::env::current_exe().context("current_exe")?;
        let cmd = if start_minimized {
            format!("\"{}\" --minimized", exe.display())
        } else {
            format!("\"{}\"", exe.display())
        };
        let wide: Vec<u16> = OsStr::new(&cmd).encode_wide().chain(Some(0)).collect();
        let set_rc = unsafe {
            RegSetValueExW(
                hkey,
                val_name.as_ptr(),
                0,
                REG_SZ,
                wide.as_ptr() as *const u8,
                (wide.len() * 2) as u32,
            )
        };
        unsafe { RegCloseKey(hkey) };
        if set_rc != 0 {
            anyhow::bail!("Échec écriture registre démarrage Windows (code {set_rc})");
        }
    } else {
        unsafe {
            RegDeleteValueW(hkey, val_name.as_ptr());
            RegCloseKey(hkey);
        }
    }
    Ok(())
}

pub fn set_autostart_enabled(enabled: bool, start_minimized: bool) -> Result<()> {
    let res = write_autostart(enabled, start_minimized);
    // Even after a failure: part of the change may have gone through.
    *autostart_cache() = None;
    res
}

fn write_autostart(enabled: bool, start_minimized: bool) -> Result<()> {
    #[cfg(windows)]
    {
        if opengear_platform::is_elevated() {
            let _ = set_run_autostart_enabled(false, false);
            let exe = std::env::current_exe().context("current_exe")?;
            let args = if start_minimized {
                "--minimized --elevated-entry"
            } else {
                "--elevated-entry"
            };
            register_elevated_task(TASK_AUTOSTART, &exe, args, None, true, enabled)?;
            let _ =
                register_elevated_task(TASK_LAUNCH, &exe, "--elevated-entry", None, false, true);
            return Ok(());
        }
        if let Some(current) = task_enabled_state(TASK_AUTOSTART) {
            if !enabled {
                let _ = set_run_autostart_enabled(false, false);
            }
            if current == enabled {
                return Ok(());
            }
            use std::os::windows::process::CommandExt;
            let flag = if enabled { "/ENABLE" } else { "/DISABLE" };
            let ok = std::process::Command::new("schtasks")
                .args(["/Change", "/TN", TASK_AUTOSTART, flag])
                .creation_flags(WIN_CREATE_NO_WINDOW)
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            if ok {
                return Ok(());
            }
            let schtasks = opengear_platform::wmi::system32_path("schtasks.exe");
            let args = format!(r#"/Change /TN "{TASK_AUTOSTART}" {flag}"#);
            return opengear_platform::run_elevated_command(&schtasks, &args);
        }
        set_run_autostart_enabled(enabled, start_minimized)
    }
    #[cfg(not(windows))]
    {
        let _ = (enabled, start_minimized);
        anyhow::bail!("Non supporté hors Windows")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_xml_sets_highest_interactive_and_battery_tolerant() {
        let xml = build_task_xml(
            Path::new(r"C:\Users\A&B\Programs\OpenGear\OpenGear.exe"),
            "--minimized --elevated-entry",
            Some(r"PC\A&B"),
            true,
            true,
        );
        assert!(xml.contains("<LogonType>InteractiveToken</LogonType>"));
        assert!(xml.contains("<RunLevel>HighestAvailable</RunLevel>"));
        assert!(xml.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"));
        assert!(xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
        assert!(xml.contains(r"<UserId>PC\A&amp;B</UserId>"));
        assert!(xml.contains("<Arguments>--minimized --elevated-entry</Arguments>"));
        assert!(xml.contains("<LogonTrigger>"));
        assert!(parse_task_xml_enabled(&xml));

        let disabled = build_task_xml(
            Path::new(r"C:\OpenGear\OpenGear.exe"),
            "--elevated-entry",
            None,
            true,
            false,
        );
        assert!(!parse_task_xml_enabled(&disabled));
        assert!(parse_task_xml_enabled("<Task><Settings></Settings></Task>"));
    }

    #[test]
    fn decode_utf16le_bom_reads_schtasks_output() {
        let src = "<Task><Enabled>true</Enabled></Task>";
        let mut raw = vec![0xFF, 0xFE];
        for u in src.encode_utf16() {
            raw.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_task_xml_stdout(&raw), src);
    }

    #[cfg(windows)]
    #[test]
    fn only_tasks_targeting_program_files_may_run_elevated() {
        let pf = Path::new(r"C:\Program Files");
        let ok = build_task_xml(
            Path::new(r"C:\Program Files\OpenGear\OpenGear.exe"),
            "--elevated-entry",
            None,
            false,
            true,
        );
        assert!(task_runs_admin_only_exe(&ok, pf));
        let legacy = build_task_xml(
            Path::new(r"C:\Users\A&B\AppData\Local\Programs\OpenGear\OpenGear.exe"),
            "--elevated-entry",
            None,
            false,
            true,
        );
        assert!(!task_runs_admin_only_exe(&legacy, pf));
        assert!(!task_runs_admin_only_exe("<Task />", pf));
        assert!(!task_runs_admin_only_exe(
            "<Command>\"C:\\Program Files\\..\\Users\\x.exe\"</Command>",
            pf
        ));
    }
}
