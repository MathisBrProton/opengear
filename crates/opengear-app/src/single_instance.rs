//! One running window at a time, and its idle memory.

use crate::tray_icon::win_tray;
use std::sync::atomic::Ordering;

#[cfg(windows)]
static SINGLE_INSTANCE_MUTEX: std::sync::atomic::AtomicIsize =
    std::sync::atomic::AtomicIsize::new(0);

/// Ensure only ONE OpenGear GUI instance runs at a time.
/// If another instance is already running (even hidden in the System Tray), sends a wake-up signal
/// so the existing window pops open immediately and returns `false` (caller should exit cleanly).
pub fn acquire_single_instance() -> bool {
    #[cfg(windows)]
    unsafe {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Security::{
            InitializeSecurityDescriptor, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
            SECURITY_DESCRIPTOR, SetSecurityDescriptorDacl,
        };
        use windows_sys::Win32::Foundation::{
            CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError,
        };
        use windows_sys::Win32::System::Threading::CreateMutexW;

        let mut sd = SECURITY_DESCRIPTOR::default();
        let mut sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: false.into(),
        };
        let psd = PSECURITY_DESCRIPTOR(&mut sd as *mut _ as *mut _);
        let sa_ptr = if InitializeSecurityDescriptor(psd, 1).is_ok()
            && SetSecurityDescriptorDacl(psd, true, None, false).is_ok()
        {
            sa.lpSecurityDescriptor = &mut sd as *mut _ as *mut _;
            &sa as *const SECURITY_ATTRIBUTES as *const _
        } else {
            std::ptr::null()
        };

        let name: Vec<u16> = OsStr::new("Local\\OpenGearCommandCenterSingleInstance")
            .encode_wide()
            .chain(Some(0))
            .collect();
        let h = CreateMutexW(sa_ptr, 1, name.as_ptr());
        let err = GetLastError();
        if err == ERROR_ALREADY_EXISTS || err == ERROR_ACCESS_DENIED {
            if !h.is_null() {
                CloseHandle(h);
            }
            win_tray::broadcast_wakeup();
            return false;
        }
        SINGLE_INSTANCE_MUTEX.store(h as isize, Ordering::SeqCst);
        true
    }
    #[cfg(not(windows))]
    true
}

/// Explicitly release the single-instance mutex before spawning an elevated Admin replacement process.
pub fn release_single_instance() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        let raw = SINGLE_INSTANCE_MUTEX.swap(0, Ordering::SeqCst);
        if raw != 0 {
            CloseHandle(raw as HANDLE);
        }
    }
}

/// Ask Windows to reclaim unused physical RAM pages when OpenGear enters Ultra-Light Tray mode.
pub fn trim_working_set() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Memory::SetProcessWorkingSetSizeEx;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let _ = SetProcessWorkingSetSizeEx(GetCurrentProcess(), usize::MAX, usize::MAX, 0);
    }
}
