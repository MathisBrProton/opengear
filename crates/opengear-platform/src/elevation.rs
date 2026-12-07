//! Process elevation (UAC): detection and relaunch as Administrator.

use anyhow::Result;

/// Check whether current process runs with Administrator privileges (native Win32 TokenElevation — 0 subprocesses).
#[cfg(windows)]
pub fn is_elevated() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 || token.is_null() {
            return false;
        }
        let mut elev = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut ret_len: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut elev as *mut TOKEN_ELEVATION as *mut core::ffi::c_void,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        );
        CloseHandle(token);
        ok != 0 && elev.TokenIsElevated != 0
    }
}

#[cfg(not(windows))]
pub fn is_elevated() -> bool {
    false
}

/// Relaunch OpenGear elevated via Windows UAC (`ShellExecuteW("runas")`).
#[cfg(windows)]
pub fn relaunch_as_admin() -> Result<()> {
    use anyhow::Context;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let exe = std::env::current_exe().context("Chemin exécutable introuvable")?;
    let verb: Vec<u16> = OsStr::new("runas").encode_wide().chain(Some(0)).collect();
    let file: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
        let res = ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
        if (res as isize) <= 32 {
            anyhow::bail!("Élévation UAC refusée ou échouée (code {})", res as isize);
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn relaunch_as_admin() -> Result<()> {
    anyhow::bail!("Non supporté hors Windows")
}

/// Run an executable elevated via Windows UAC (`ShellExecuteExW("runas")`) and wait for completion.
#[cfg(windows)]
pub fn run_elevated_command(exe: &std::path::Path, args: &str) -> Result<()> {
    use anyhow::Context;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let verb: Vec<u16> = OsStr::new("runas").encode_wide().chain(Some(0)).collect();
    let file: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
    let params: Vec<u16> = OsStr::new(args).encode_wide().chain(Some(0)).collect();
    let mut sei: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    sei.fMask = SEE_MASK_NOCLOSEPROCESS;
    sei.lpVerb = verb.as_ptr();
    sei.lpFile = file.as_ptr();
    sei.lpParameters = params.as_ptr();
    sei.nShow = SW_HIDE;

    let ok = unsafe { ShellExecuteExW(&mut sei) };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        return Err(err).context("Élévation UAC refusée ou échouée");
    }
    if sei.hProcess.is_null() {
        anyhow::bail!("Processus élevé introuvable après ShellExecuteExW");
    }
    let wait_rc = unsafe { WaitForSingleObject(sei.hProcess, 15_000) };
    let mut exit_code: u32 = 1;
    let got_code = unsafe { GetExitCodeProcess(sei.hProcess, &mut exit_code) };
    unsafe { CloseHandle(sei.hProcess) };

    if wait_rc != WAIT_OBJECT_0 {
        anyhow::bail!("Délai dépassé en attendant la commande élevée (code {wait_rc})");
    }
    if got_code == 0 || exit_code != 0 {
        anyhow::bail!("La commande élevée a échoué (code {exit_code})");
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn run_elevated_command(_exe: &std::path::Path, _args: &str) -> Result<()> {
    anyhow::bail!("Non supporté hors Windows")
}

/// `%ProgramFiles%` from the shell (not the environment, which a user can override). Only
/// administrators can write there, so it is the one place code run elevated may be loaded from.
#[cfg(windows)]
pub fn program_files_dir() -> std::path::PathBuf {
    use std::path::PathBuf;
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    unsafe {
        match SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None) {
            Ok(p) => {
                let path = p.to_string().ok().map(PathBuf::from);
                CoTaskMemFree(Some(p.0 as *const _));
                path.unwrap_or_else(|| PathBuf::from(r"C:\Program Files"))
            }
            Err(_) => PathBuf::from(r"C:\Program Files"),
        }
    }
}

#[cfg(not(windows))]
pub fn program_files_dir() -> std::path::PathBuf {
    std::path::PathBuf::from("/opt")
}

/// Whether `path` lies strictly inside `dir`. Case-insensitive (Windows file system) and any
/// `..` component is refused, so `C:\Program Files\..\Users\x.exe` does not pass.
pub fn is_within_dir(path: &std::path::Path, dir: &std::path::Path) -> bool {
    use std::path::Component;
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return false;
    }
    let parts = |p: &std::path::Path| -> Vec<String> {
        p.components()
            .filter(|c| !matches!(c, Component::CurDir))
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect()
    };
    let (p, d) = (parts(path), parts(dir));
    !d.is_empty() && p.len() > d.len() && p.starts_with(&d)
}

#[cfg(all(test, windows))]
mod tests {
    use super::is_within_dir;
    use std::path::Path;

    #[test]
    fn is_within_dir_is_case_insensitive_and_refuses_escapes() {
        let pf = Path::new(r"C:\Program Files");
        assert!(is_within_dir(
            Path::new(r"c:\program files\OpenGear\OpenGear.exe"),
            pf
        ));
        assert!(!is_within_dir(Path::new(r"C:\Program Files"), pf));
        assert!(!is_within_dir(
            Path::new(r"C:\Program Files (x86)\OpenGear\OpenGear.exe"),
            pf
        ));
        assert!(!is_within_dir(
            Path::new(r"C:\Program Files\..\Users\a\OpenGear.exe"),
            pf
        ));
        assert!(!is_within_dir(
            Path::new(r"C:\Users\a\AppData\Local\Programs\OpenGear\OpenGear.exe"),
            pf
        ));
    }
}
