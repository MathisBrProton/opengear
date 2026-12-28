//! Shortcuts, installation and removal.

use crate::app_icon::{ICO_SIZES, encode_multi_ico};
use crate::autostart::{
    TASK_AUTOSTART, TASK_LAUNCH, WIN_CREATE_NO_WINDOW, admin_install_dir, delete_scheduled_task,
    register_elevated_task, set_run_autostart_enabled, task_enabled_state,
};
use crate::tray_icon::win_tray;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// Per-user install folder (UAC declined, or installs made before the move to Program Files).
fn user_install_dir() -> Option<PathBuf> {
    std::env::var("LOCALAPPDATA")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(|base| PathBuf::from(base).join("Programs").join("OpenGear"))
}

/// Create crisp `.lnk` shortcuts with the custom OpenGear `.ico` on Desktop & Start Menu.
#[cfg(windows)]
fn known_folder_path(id: &windows::core::GUID) -> Result<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    unsafe {
        let pwstr =
            SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).context("SHGetKnownFolderPath")?;
        let mut len = 0usize;
        while *pwstr.0.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(pwstr.0, len);
        let os = String::from_utf16_lossy(slice);
        CoTaskMemFree(Some(pwstr.0 as *const _));
        Ok(PathBuf::from(os))
    }
}

#[cfg(windows)]
fn create_shortcut_com(
    lnk_path: &Path,
    target_exe: &Path,
    work_dir: &Path,
    ico_path: &Path,
    description: &str,
) -> Result<()> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize, IPersistFile,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::{Interface, PCWSTR};

    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
    }

    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let should_uninit = hr.is_ok();
        let res = (|| -> Result<()> {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
                .context("CoCreateInstance(ShellLink)")?;
            let w_exe = wide(target_exe.as_os_str());
            let w_dir = wide(work_dir.as_os_str());
            let w_ico = wide(ico_path.as_os_str());
            let w_desc = wide(OsStr::new(description));
            let w_lnk = wide(lnk_path.as_os_str());

            link.SetPath(PCWSTR(w_exe.as_ptr())).context("SetPath")?;
            link.SetWorkingDirectory(PCWSTR(w_dir.as_ptr()))
                .context("SetWorkingDirectory")?;
            link.SetIconLocation(PCWSTR(w_ico.as_ptr()), 0)
                .context("SetIconLocation")?;
            link.SetDescription(PCWSTR(w_desc.as_ptr()))
                .context("SetDescription")?;

            let pf: IPersistFile = link.cast().context("QueryInterface(IPersistFile)")?;
            pf.Save(PCWSTR(w_lnk.as_ptr()), true)
                .context("IPersistFile::Save")?;
            Ok(())
        })();
        if should_uninit {
            CoUninitialize();
        }
        res
    }
}

pub fn create_windows_shortcuts() -> Result<String> {
    let exe = std::env::current_exe().context("current_exe")?;
    create_shortcuts_for(&exe)
}

pub fn create_shortcuts_for(exe: &Path) -> Result<String> {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Programs};

        let dir = exe.parent().unwrap_or_else(|| Path::new("."));
        let ico = dir.join("opengear.ico");
        if !ico.exists() {
            let _ = std::fs::write(&ico, encode_multi_ico(&ICO_SIZES));
        }
        let desktop = known_folder_path(&FOLDERID_Desktop)?.join("OpenGear.lnk");
        let start_menu = known_folder_path(&FOLDERID_Programs)?.join("OpenGear.lnk");
        for dest in [&desktop, &start_menu] {
            if let Some(parent) = dest.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            create_shortcut_com(
                dest,
                exe,
                dir,
                &ico,
                "OpenGear — Command Center Matériel Unifié",
            )?;
        }
        Ok(
            "Raccourcis créés sur le Bureau et dans le Menu Démarrer (avec icône OpenGear) !"
                .into(),
        )
    }
    #[cfg(not(windows))]
    {
        let _ = exe;
        anyhow::bail!("Non supporté hors Windows")
    }
}

/// Remove a temporary installer extraction folder only if it resolves cleanly inside `temp_dir`
/// and begins with `opengear_setup_`.
pub fn cleanup_installer_temp_dir(dir: &Path) {
    let Ok(base) = std::env::temp_dir().canonicalize() else {
        return;
    };
    let Ok(target) = dir.canonicalize() else {
        return;
    };
    let Some(name) = target.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    if !target.starts_with(&base) || !name.starts_with("opengear_setup_") {
        return;
    }
    for _ in 0..10 {
        if std::fs::remove_dir_all(&target).is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

#[cfg(windows)]
fn request_running_instances_exit_gracefully() {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, HWND_BROADCAST, PostMessageW};
    let msg_id = win_tray::graceful_quit_msg_id();
    unsafe {
        PostMessageW(HWND_BROADCAST, msg_id, 0, 0);
    }
    let class_name: Vec<u16> = OsStr::new("OpenGearTrayWindowClass")
        .encode_wide()
        .chain(Some(0))
        .collect();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        let hwnd = unsafe { FindWindowW(class_name.as_ptr(), std::ptr::null()) };
        if hwnd.is_null() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[cfg(windows)]
fn copy_dir_files(src: &Path, dst: &Path) {
    if !src.is_dir() {
        return;
    }
    if std::fs::create_dir_all(dst).is_err() {
        return;
    }
    if let Ok(entries) = std::fs::read_dir(src) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file()
                && let Some(name) = p.file_name()
            {
                let _ = std::fs::copy(&p, dst.join(name));
            }
        }
    }
}

/// Self-install OpenGear cleanly into `%ProgramFiles%\OpenGear\` when elevated, otherwise into
/// `install_dir_override` or `%LOCALAPPDATA%\Programs\OpenGear\` (no elevated tasks then):
/// - Signals any running instance to quit gracefully (waiting up to 2 s before fallback)
/// - Copies `OpenGear.exe`, `WebView2Loader.dll`, `pawnio_modules/`, and `opengear.ico`
/// - Registers elevated Windows Task Scheduler tasks (`\OpenGear\AutoStart` & `\OpenGear\LaunchAdmin`) when elevated
/// - Registers OpenGear in Windows Installed Apps (HKCU Uninstall key)
/// - Creates Desktop & Start Menu shortcuts via native COM `IShellLinkW`
/// - Launches the installed `OpenGear.exe` (passing `--cleanup-dir` when invoked from setup)
pub fn install_to_windows(
    install_dir_override: Option<&Path>,
    install_user: Option<&str>,
    cleanup_dir: Option<&Path>,
) -> Result<()> {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_SZ, RegCloseKey, RegCreateKeyExW,
            RegSetValueExW,
        };

        let is_admin = opengear_platform::is_elevated();
        // The setup passes the user's per-user folder (it is resolved before UAC, which may switch
        // account). Elevated installs ignore it and only use it to remove the legacy copy.
        let user_dir = match install_dir_override {
            Some(p) if p.is_absolute() && !p.as_os_str().is_empty() => Some(p.to_path_buf()),
            _ => user_install_dir(),
        };
        let install_dir = if is_admin {
            admin_install_dir()
        } else {
            user_dir
                .clone()
                .context("Variable LOCALAPPDATA introuvable")?
        };
        std::fs::create_dir_all(&install_dir)
            .with_context(|| format!("Impossible de créer {}", install_dir.display()))?;

        let src_exe = std::env::current_exe().context("current_exe")?;
        let src_dir = src_exe.parent().unwrap_or_else(|| Path::new("."));
        let dst_exe = install_dir.join("OpenGear.exe");
        let dst_dll = install_dir.join("WebView2Loader.dll");
        let dst_ico = install_dir.join("opengear.ico");

        // Ask any existing OpenGear instance to quit gracefully first so fans/RGB restore cleanly.
        request_running_instances_exit_gracefully();

        // Fallback termination only if the previous process did not exit or still locks dst_exe.
        let my_pid = std::process::id();
        let pid_filter = format!("PID ne {my_pid}");
        if src_exe != dst_exe && std::fs::copy(&src_exe, &dst_exe).is_err() {
            let _ = std::process::Command::new("taskkill")
                .args(["/F", "/IM", "OpenGear.exe", "/FI", &pid_filter])
                .creation_flags(WIN_CREATE_NO_WINDOW)
                .output();
            std::thread::sleep(std::time::Duration::from_millis(300));
            std::fs::copy(&src_exe, &dst_exe)
                .with_context(|| format!("Échec copie vers {}", dst_exe.display()))?;
        }
        let src_dll = src_dir.join("WebView2Loader.dll");
        if src_dll.exists() && src_dll != dst_dll {
            let _ = std::fs::copy(&src_dll, &dst_dll);
        }
        let src_apo = src_dir.join(opengear_platform::voice_apo::OPENGEAR_APO_DLL_NAME);
        let dst_apo = install_dir.join(opengear_platform::voice_apo::OPENGEAR_APO_DLL_NAME);
        if src_apo.exists() && src_apo != dst_apo {
            let _ = std::fs::copy(&src_apo, &dst_apo);
        }
        copy_dir_files(
            &src_dir.join("pawnio_modules"),
            &install_dir.join("pawnio_modules"),
        );
        std::fs::write(&dst_ico, encode_multi_ico(&ICO_SIZES))?;

        // Configure zero-UAC elevated autostart + direct-launch Task Scheduler tasks when installed as Admin.
        if is_admin {
            // Pre-Program Files installs: drop the user-writable copy (tasks are rewritten below).
            if let Some(legacy) = user_dir.filter(|d| is_user_install_dir(d) && *d != install_dir) {
                let _ = std::fs::remove_dir_all(&legacy);
            }
            if dst_apo.exists() {
                let _ = opengear_platform::voice_apo::install_and_register_apo_dll(&dst_apo);
            }
            let _ = set_run_autostart_enabled(false, false);
            let autostart_enabled = task_enabled_state(TASK_AUTOSTART).unwrap_or(true);
            let _ = register_elevated_task(
                TASK_AUTOSTART,
                &dst_exe,
                "--minimized --elevated-entry",
                install_user,
                true,
                autostart_enabled,
            );
            let _ = register_elevated_task(
                TASK_LAUNCH,
                &dst_exe,
                "--elevated-entry",
                install_user,
                false,
                true,
            );
        }

        // Create Desktop & Start Menu shortcuts pointing to installed OpenGear.exe
        let _ = create_shortcuts_for(&dst_exe);

        // Register in Windows "Applications installées" (HKCU Uninstall)
        let subkey: Vec<u16> =
            OsStr::new("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\OpenGear")
                .encode_wide()
                .chain(Some(0))
                .collect();
        let mut hkey: HKEY = std::ptr::null_mut();
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                std::ptr::null(),
                0,
                KEY_WRITE,
                std::ptr::null(),
                &mut hkey,
                std::ptr::null_mut(),
            )
        };
        if rc == 0 && !hkey.is_null() {
            let entries = [
                ("DisplayName", "OpenGear — Command Center".to_string()),
                ("DisplayVersion", env!("CARGO_PKG_VERSION").to_string()),
                ("Publisher", "OpenGear".to_string()),
                ("InstallLocation", install_dir.display().to_string()),
                ("DisplayIcon", dst_ico.display().to_string()),
                (
                    "UninstallString",
                    format!("\"{}\" --uninstall", dst_exe.display()),
                ),
            ];
            for (k, v) in entries {
                let wk: Vec<u16> = OsStr::new(k).encode_wide().chain(Some(0)).collect();
                let wv: Vec<u16> = OsStr::new(&v).encode_wide().chain(Some(0)).collect();
                unsafe {
                    let _ = RegSetValueExW(
                        hkey,
                        wk.as_ptr(),
                        0,
                        REG_SZ,
                        wv.as_ptr() as *const u8,
                        (wv.len() * 2) as u32,
                    );
                }
            }
            unsafe { RegCloseKey(hkey) };
        }

        // Launch installed OpenGear GUI cleanly (inherits elevated Admin token when installed elevated)
        let mut launch = std::process::Command::new(&dst_exe);
        launch.current_dir(&install_dir);
        if is_admin {
            launch.arg("--elevated-entry");
        }
        if let Some(dir) = cleanup_dir {
            launch.arg("--cleanup-dir").arg(dir);
        }
        let _ = launch.spawn();
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (install_dir_override, install_user, cleanup_dir);
        anyhow::bail!("Non supporté hors Windows")
    }
}

/// `…\Programs\OpenGear`, the per-user install folder layout.
fn is_user_install_dir(dir: &Path) -> bool {
    dir.is_absolute()
        && dir.file_name() == Some(std::ffi::OsStr::new("OpenGear"))
        && dir.parent().and_then(|p| p.file_name()) == Some(std::ffi::OsStr::new("Programs"))
}

/// Validate an `OpenGear` uninstall target before interpolating it into `cmd.exe /C rmdir`.
fn is_safe_install_dir_for_cmd(dir: &Path, admin_dir: &Path) -> bool {
    let Some(s) = dir.to_str() else {
        return false;
    };
    !s.chars()
        .any(|c| matches!(c, '"' | '&' | '|' | '<' | '>' | '^' | '%' | '\n' | '\r'))
        && (is_user_install_dir(dir) || dir == admin_dir)
}

/// Cleanly uninstall OpenGear shortcuts, elevated/legacy autostart entries, uninstall key, and install folder.
pub fn uninstall_from_windows() -> Result<()> {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::process::CommandExt;
        use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Programs};
        use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteTreeW};

        // Elevated tasks, the audio APO and Program Files need admin rights: rerun elevated.
        if !opengear_platform::is_elevated() {
            let exe = std::env::current_exe().context("current_exe")?;
            match opengear_platform::run_elevated_command(&exe, "--uninstall") {
                Ok(()) => return Ok(()),
                Err(e) if admin_install_dir().exists() => {
                    return Err(
                        e.context("Droits administrateur requis pour désinstaller OpenGear")
                    );
                }
                // Per-user install only: carry on with what a standard user can remove.
                Err(_) => {}
            }
        }
        if opengear_platform::is_elevated()
            && let Err(e) = opengear_platform::voice_apo::uninstall_apo()
        {
            tracing::warn!("Retrait du moteur audio OpenGear : {e:#}");
        }

        let _ = set_run_autostart_enabled(false, false);
        delete_scheduled_task(TASK_AUTOSTART);
        delete_scheduled_task(TASK_LAUNCH);

        let subkey: Vec<u16> =
            OsStr::new("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\OpenGear")
                .encode_wide()
                .chain(Some(0))
                .collect();
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, subkey.as_ptr());
        }

        if let Ok(desktop) = known_folder_path(&FOLDERID_Desktop) {
            let _ = std::fs::remove_file(desktop.join("OpenGear.lnk"));
        }
        if let Ok(programs) = known_folder_path(&FOLDERID_Programs) {
            let _ = std::fs::remove_file(programs.join("OpenGear.lnk"));
        }

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let admin_dir = admin_install_dir();
        let mut dirs: Vec<PathBuf> = user_install_dir().into_iter().collect();
        if opengear_platform::is_elevated() {
            dirs.push(admin_dir.clone());
        }
        let mut rm_cmd = String::from("timeout /T 1 /NOBREAK > nul");
        for dir in dirs.iter().filter(|d| d.exists()) {
            anyhow::ensure!(
                is_safe_install_dir_for_cmd(dir, &admin_dir),
                "Chemin d'installation inattendu refusé : {}",
                dir.display()
            );
            rm_cmd.push_str(&format!(" & rmdir /S /Q \"{}\"", dir.display()));
        }

        let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        let cmd_exe = PathBuf::from(sys_root).join("System32").join("cmd.exe");
        let _ = std::process::Command::new(cmd_exe)
            .args(["/C", &rm_cmd])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
        Ok(())
    }
    #[cfg(not(windows))]
    anyhow::bail!("Non supporté hors Windows")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_dir_guard_rejects_cmd_metacharacters() {
        let admin = Path::new(r"C:\Program Files\OpenGear");
        assert!(is_safe_install_dir_for_cmd(
            Path::new(r"C:\Users\Alice\AppData\Local\Programs\OpenGear"),
            admin
        ));
        assert!(is_safe_install_dir_for_cmd(admin, admin));
        assert!(!is_safe_install_dir_for_cmd(
            Path::new(r#"C:\Users\A" & calc\Programs\OpenGear"#),
            admin
        ));
        assert!(!is_safe_install_dir_for_cmd(
            Path::new(r"C:\Users\Alice\Desktop\OpenGear"),
            admin
        ));
        assert!(!is_safe_install_dir_for_cmd(
            Path::new(r"C:\Program Files"),
            admin
        ));
    }
}
