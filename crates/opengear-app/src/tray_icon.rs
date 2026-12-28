//! Windows notification area: icon, menu, tooltip and notifications.

use std::sync::OnceLock;
use tao::event_loop::EventLoopProxy;

#[derive(Debug, Clone)]
pub enum TrayAction {
    ShowWindow,
    ToggleSocd,
    ToggleSyncRgb,
    SwitchProfile(String),
    ApplyPreset(String),
    Quit,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrayMenuState {
    pub active_profile: String,
    pub profiles: Vec<String>,
    /// `(id, label)` of the scenes, built-in and saved.
    pub presets: Vec<(String, String)>,
    pub socd_enabled: bool,
    pub sync_rgb_enabled: bool,
    pub status_line: String,
}

static TRAY_MENU_STATE: OnceLock<std::sync::Mutex<TrayMenuState>> = OnceLock::new();

fn tray_state_store() -> &'static std::sync::Mutex<TrayMenuState> {
    TRAY_MENU_STATE.get_or_init(|| std::sync::Mutex::new(TrayMenuState::default()))
}

pub(crate) fn format_tray_tooltip(state: &TrayMenuState) -> String {
    let mut tip = String::from("OpenGear");
    if !state.active_profile.is_empty() {
        tip.push_str(" — ");
        tip.push_str(&state.active_profile);
    }
    if !state.status_line.is_empty() {
        tip.push_str(" · ");
        tip.push_str(&state.status_line);
    }
    if tip.chars().count() > 120 {
        tip = tip.chars().take(119).collect();
        tip.push('…');
    }
    tip
}

#[cfg(windows)]
pub(crate) mod win_tray {
    use super::*;
    use crate::app_icon::render_opengear_rgba;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
        DeleteObject,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
        Shell_NotifyIconW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
        DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
        HICON, HWND_BROADCAST, ICONINFO, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING,
        MF_UNCHECKED, MSG, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW,
        SetForegroundWindow, SetMenuDefaultItem, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TrackPopupMenu,
        TranslateMessage, WM_APP, WM_COMMAND, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL,
        WM_RBUTTONUP, WNDCLASSW,
    };

    const WM_TRAY_CALLBACK: u32 = WM_APP + 42;
    const WM_UPDATE_TRAY_TIP: u32 = WM_APP + 43;
    const TRAY_UID: u32 = 1001;
    const CMD_SHOW: usize = 101;
    const CMD_TOGGLE_SOCD: usize = 102;
    const CMD_TOGGLE_SYNC: usize = 103;
    const CMD_QUIT: usize = 109;
    const CMD_PRESET_BASE: usize = 200;
    /// Commands reserved for the scenes (`CMD_PROFILE_BASE` follows).
    const MAX_PRESETS: usize = 64;
    const CMD_PROFILE_BASE: usize = 300;
    type TraySender = Box<dyn Fn(TrayAction) + Send + Sync>;
    static TRAY_SENDER: OnceLock<std::sync::Mutex<Option<TraySender>>> = OnceLock::new();
    static TRAY_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
    static TRAY_HICON: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
    static TRAY_ALIVE: AtomicBool = AtomicBool::new(false);
    static WAKE_MSG_ID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    static TASKBAR_CREATED_MSG_ID: std::sync::atomic::AtomicU32 =
        std::sync::atomic::AtomicU32::new(0);
    static GRACEFUL_QUIT_MSG_ID: std::sync::atomic::AtomicU32 =
        std::sync::atomic::AtomicU32::new(0);

    pub fn taskbar_created_msg_id() -> u32 {
        let id = TASKBAR_CREATED_MSG_ID.load(Ordering::Relaxed);
        if id != 0 {
            return id;
        }
        let w = to_wide("TaskbarCreated");
        let reg = unsafe { RegisterWindowMessageW(w.as_ptr()) };
        TASKBAR_CREATED_MSG_ID.store(reg, Ordering::Relaxed);
        reg
    }

    pub fn graceful_quit_msg_id() -> u32 {
        let id = GRACEFUL_QUIT_MSG_ID.load(Ordering::Relaxed);
        if id != 0 {
            return id;
        }
        let w = to_wide("OpenGearCommandCenterGracefulQuit");
        let reg = unsafe { RegisterWindowMessageW(w.as_ptr()) };
        GRACEFUL_QUIT_MSG_ID.store(reg, Ordering::Relaxed);
        reg
    }

    unsafe fn register_tray_icon(hwnd: HWND, hicon: HICON) {
        unsafe {
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd;
            nid.uID = TRAY_UID;
            nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.uCallbackMessage = WM_TRAY_CALLBACK;
            nid.hIcon = hicon;
            let tip = to_wide("OpenGear — Command Center");
            let copy_len = tip.len().min(nid.szTip.len());
            nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);
            Shell_NotifyIconW(NIM_ADD, &nid);
        }
    }

    pub fn wake_message_id() -> u32 {
        let cur = WAKE_MSG_ID.load(Ordering::Relaxed);
        if cur != 0 {
            return cur;
        }
        let name = to_wide("OpenGearSingleInstanceWakeUp");
        let id = unsafe { RegisterWindowMessageW(name.as_ptr()) };
        WAKE_MSG_ID.store(id, Ordering::Relaxed);
        id
    }

    pub fn broadcast_wakeup() {
        let id = wake_message_id();
        if id != 0 {
            unsafe {
                PostMessageW(HWND_BROADCAST, id, 0, 0);
            }
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    unsafe fn create_hicon_from_rgba(size: u32) -> HICON {
        let rgba = render_opengear_rgba(size);
        let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = size as i32;
        bmi.bmiHeader.biHeight = -(size as i32); // top-down
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let hbm_color = unsafe {
            CreateDIBSection(
                std::ptr::null_mut(),
                &bmi,
                DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            )
        };
        if !bits.is_null() {
            let dst = unsafe {
                std::slice::from_raw_parts_mut(bits as *mut u8, (size * size * 4) as usize)
            };
            for i in (0..rgba.len()).step_by(4) {
                dst[i] = rgba[i + 2]; // B
                dst[i + 1] = rgba[i + 1]; // G
                dst[i + 2] = rgba[i]; // R
                dst[i + 3] = rgba[i + 3]; // A
            }
        }
        let hbm_mask = unsafe { CreateBitmap(size as i32, size as i32, 1, 1, std::ptr::null()) };
        let ii = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let hicon = unsafe { CreateIconIndirect(&ii) };
        unsafe {
            DeleteObject(hbm_color);
            DeleteObject(hbm_mask);
        }
        hicon
    }

    fn emit(act: TrayAction) {
        if let Some(lock) = TRAY_SENDER.get()
            && let Ok(guard) = lock.lock()
            && let Some(cb) = guard.as_ref()
        {
            cb(act);
        }
    }

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_TRAY_CALLBACK => {
                let ev = (lparam & 0xFFFF) as u32;
                if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
                    emit(TrayAction::ShowWindow);
                } else if ev == WM_RBUTTONUP {
                    let st = tray_state_store()
                        .lock()
                        .map(|g| g.clone())
                        .unwrap_or_default();
                    let hmenu = unsafe { CreatePopupMenu() };
                    if !hmenu.is_null() {
                        let s_open = to_wide("Ouvrir OpenGear");
                        let s_socd = to_wide("Snap Tap (SOCD)");
                        let s_sync = to_wide("Synchronisation RGB");
                        let s_quit = to_wide("Quitter OpenGear");
                        unsafe {
                            if !st.status_line.is_empty() {
                                let s_status = to_wide(&st.status_line);
                                AppendMenuW(hmenu, MF_STRING | MF_GRAYED, 0, s_status.as_ptr());
                                AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());
                            }
                            AppendMenuW(hmenu, MF_STRING, CMD_SHOW, s_open.as_ptr());
                            let _ = SetMenuDefaultItem(hmenu, CMD_SHOW as u32, 0);
                            AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());

                            if !st.profiles.is_empty() {
                                let prof_menu = CreatePopupMenu();
                                if !prof_menu.is_null() {
                                    for (idx, name) in st.profiles.iter().take(64).enumerate() {
                                        let label = to_wide(name);
                                        let chk = if *name == st.active_profile {
                                            MF_CHECKED
                                        } else {
                                            MF_UNCHECKED
                                        };
                                        AppendMenuW(
                                            prof_menu,
                                            MF_STRING | chk,
                                            CMD_PROFILE_BASE + idx,
                                            label.as_ptr(),
                                        );
                                    }
                                    let s_prof = to_wide("Profil actif");
                                    AppendMenuW(
                                        hmenu,
                                        MF_POPUP,
                                        prof_menu as usize,
                                        s_prof.as_ptr(),
                                    );
                                }
                            }

                            let preset_menu = CreatePopupMenu();
                            if !preset_menu.is_null() {
                                for (idx, (_, label)) in
                                    st.presets.iter().take(MAX_PRESETS).enumerate()
                                {
                                    let w = to_wide(label);
                                    AppendMenuW(
                                        preset_menu,
                                        MF_STRING,
                                        CMD_PRESET_BASE + idx,
                                        w.as_ptr(),
                                    );
                                }
                                let s_presets = to_wide("Ambiance");
                                AppendMenuW(
                                    hmenu,
                                    MF_POPUP,
                                    preset_menu as usize,
                                    s_presets.as_ptr(),
                                );
                            }

                            AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());
                            let socd_chk = if st.socd_enabled {
                                MF_CHECKED
                            } else {
                                MF_UNCHECKED
                            };
                            let sync_chk = if st.sync_rgb_enabled {
                                MF_CHECKED
                            } else {
                                MF_UNCHECKED
                            };
                            AppendMenuW(
                                hmenu,
                                MF_STRING | socd_chk,
                                CMD_TOGGLE_SOCD,
                                s_socd.as_ptr(),
                            );
                            AppendMenuW(
                                hmenu,
                                MF_STRING | sync_chk,
                                CMD_TOGGLE_SYNC,
                                s_sync.as_ptr(),
                            );
                            AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());
                            AppendMenuW(hmenu, MF_STRING, CMD_QUIT, s_quit.as_ptr());
                            let mut pt = POINT { x: 0, y: 0 };
                            GetCursorPos(&mut pt);
                            SetForegroundWindow(hwnd);
                            TrackPopupMenu(
                                hmenu,
                                TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                                pt.x,
                                pt.y,
                                0,
                                hwnd,
                                std::ptr::null(),
                            );
                            PostMessageW(hwnd, WM_NULL, 0, 0);
                            DestroyMenu(hmenu);
                        }
                    }
                }
                0
            }
            WM_UPDATE_TRAY_TIP => {
                let st = tray_state_store()
                    .lock()
                    .map(|g| g.clone())
                    .unwrap_or_default();
                let tip_str = format_tray_tooltip(&st);
                let tip = to_wide(&tip_str);
                unsafe {
                    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
                    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
                    nid.hWnd = hwnd;
                    nid.uID = TRAY_UID;
                    nid.uFlags = NIF_TIP;
                    let n = tip.len().min(nid.szTip.len() - 1);
                    nid.szTip[..n].copy_from_slice(&tip[..n]);
                    Shell_NotifyIconW(NIM_MODIFY, &nid);
                }
                0
            }
            WM_COMMAND => {
                let cmd = wparam & 0xFFFF;
                match cmd {
                    CMD_SHOW => emit(TrayAction::ShowWindow),
                    CMD_TOGGLE_SOCD => emit(TrayAction::ToggleSocd),
                    CMD_TOGGLE_SYNC => emit(TrayAction::ToggleSyncRgb),
                    CMD_QUIT => emit(TrayAction::Quit),
                    c if (CMD_PRESET_BASE..CMD_PRESET_BASE + MAX_PRESETS).contains(&c) => {
                        if let Ok(st) = tray_state_store().lock()
                            && let Some((id, _)) = st.presets.get(c - CMD_PRESET_BASE)
                        {
                            emit(TrayAction::ApplyPreset(id.clone()));
                        }
                    }
                    c if (CMD_PROFILE_BASE..CMD_PROFILE_BASE + 64).contains(&c) => {
                        let idx = c - CMD_PROFILE_BASE;
                        if let Ok(st) = tray_state_store().lock()
                            && let Some(name) = st.profiles.get(idx)
                        {
                            emit(TrayAction::SwitchProfile(name.clone()));
                        }
                    }
                    _ => {}
                }
                0
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                0
            }
            other if other != 0 && other == wake_message_id() => {
                emit(TrayAction::ShowWindow);
                0
            }
            other if other != 0 && other == graceful_quit_msg_id() => {
                emit(TrayAction::Quit);
                0
            }
            other if other != 0 && other == taskbar_created_msg_id() => {
                let hicon = TRAY_HICON.load(Ordering::SeqCst) as HICON;
                if !hicon.is_null() {
                    unsafe { register_tray_icon(hwnd, hicon) };
                }
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    pub fn start<F>(on_action: F)
    where
        F: Fn(TrayAction) + Send + Sync + 'static,
    {
        if TRAY_ALIVE.swap(true, Ordering::SeqCst) {
            return;
        }
        let cell = TRAY_SENDER.get_or_init(|| std::sync::Mutex::new(None));
        if let Ok(mut g) = cell.lock() {
            *g = Some(Box::new(on_action));
        }

        std::thread::Builder::new()
            .name("opengear-tray".into())
            .spawn(|| unsafe {
                let hinst = GetModuleHandleW(std::ptr::null());
                let class_name = to_wide("OpenGearTrayWindowClass");
                let wc = WNDCLASSW {
                    style: 0,
                    lpfnWndProc: Some(tray_wnd_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinst,
                    hIcon: std::ptr::null_mut(),
                    hCursor: std::ptr::null_mut(),
                    hbrBackground: std::ptr::null_mut(),
                    lpszMenuName: std::ptr::null(),
                    lpszClassName: class_name.as_ptr(),
                };
                RegisterClassW(&wc);

                let hwnd = CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    class_name.as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    hinst,
                    std::ptr::null(),
                );
                if hwnd.is_null() {
                    TRAY_ALIVE.store(false, Ordering::SeqCst);
                    return;
                }
                TRAY_HWND.store(hwnd as isize, Ordering::SeqCst);

                let hicon = create_hicon_from_rgba(32);
                TRAY_HICON.store(hicon as isize, Ordering::SeqCst);
                let _ = taskbar_created_msg_id();
                let _ = graceful_quit_msg_id();
                let wake_id = wake_message_id();
                if wake_id != 0 {
                    #[link(name = "user32")]
                    unsafe extern "system" {
                        fn ChangeWindowMessageFilterEx(
                            hwnd: HWND,
                            message: u32,
                            action: u32,
                            p_change_filter_struct: *mut core::ffi::c_void,
                        ) -> i32;
                    }
                    // Allow non-elevated second launches to wake an already-elevated tray window.
                    let _ = ChangeWindowMessageFilterEx(hwnd, wake_id, 1, std::ptr::null_mut());
                }
                register_tray_icon(hwnd, hicon);

                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
                nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
                nid.hWnd = hwnd;
                nid.uID = TRAY_UID;
                Shell_NotifyIconW(NIM_DELETE, &nid);
                TRAY_HICON.store(0, Ordering::SeqCst);
                if !hicon.is_null() {
                    DestroyIcon(hicon);
                }
                DestroyWindow(hwnd);
                TRAY_HWND.store(0, Ordering::SeqCst);
                TRAY_ALIVE.store(false, Ordering::SeqCst);
            })
            .ok();
    }

    /// Show a Windows notification (tray balloon, rendered as a toast on Windows 10/11).
    pub fn notify(title: &str, body: &str) -> bool {
        use windows_sys::Win32::UI::Shell::{NIF_INFO, NIIF_WARNING, NIM_MODIFY};
        let raw = TRAY_HWND.load(Ordering::SeqCst);
        if raw == 0 {
            return false;
        }
        unsafe {
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = raw as HWND;
            nid.uID = TRAY_UID;
            nid.uFlags = NIF_INFO;
            nid.dwInfoFlags = NIIF_WARNING;
            let t = to_wide(title);
            let n = t.len().min(nid.szInfoTitle.len() - 1);
            nid.szInfoTitle[..n].copy_from_slice(&t[..n]);
            let b = to_wide(body);
            let n = b.len().min(nid.szInfo.len() - 1);
            nid.szInfo[..n].copy_from_slice(&b[..n]);
            Shell_NotifyIconW(NIM_MODIFY, &nid) != 0
        }
    }

    pub fn stop() {
        let raw = TRAY_HWND.load(Ordering::SeqCst);
        if raw != 0 {
            unsafe {
                PostMessageW(raw as HWND, WM_DESTROY, 0, 0);
            }
        }
    }

    pub fn post_tip_refresh() {
        let raw = TRAY_HWND.load(Ordering::SeqCst);
        if raw != 0 {
            unsafe {
                PostMessageW(raw as HWND, WM_UPDATE_TRAY_TIP, 0, 0);
            }
        }
    }
}

pub fn start_system_tray<E, F>(proxy: EventLoopProxy<E>, mapper: F)
where
    E: 'static + Send,
    F: Fn(TrayAction) -> E + Send + Sync + 'static,
{
    #[cfg(windows)]
    win_tray::start(move |act| {
        let _ = proxy.send_event(mapper(act));
    });
    #[cfg(not(windows))]
    let _ = (proxy, mapper);
}

pub fn stop_system_tray() {
    #[cfg(windows)]
    win_tray::stop();
}

/// Update the tray tooltip and context-menu state without touching WebView2.
pub fn update_tray_state(next: TrayMenuState) {
    let changed = if let Ok(mut guard) = tray_state_store().lock() {
        if *guard == next {
            false
        } else {
            *guard = next;
            true
        }
    } else {
        false
    };
    #[cfg(windows)]
    if changed {
        win_tray::post_tip_refresh();
    }
    #[cfg(not(windows))]
    let _ = changed;
}

pub fn wake_message_id() -> u32 {
    #[cfg(windows)]
    {
        win_tray::wake_message_id()
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// Windows notification from the tray icon. Returns `false` if the tray is not running.
pub fn tray_notify(title: &str, body: &str) -> bool {
    #[cfg(windows)]
    {
        win_tray::notify(title, body)
    }
    #[cfg(not(windows))]
    {
        let _ = (title, body);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_tooltip_formats_and_truncates_cleanly() {
        let st = TrayMenuState {
            active_profile: "Jeu".into(),
            profiles: vec!["Default".into(), "Jeu".into()],
            presets: vec![],
            socd_enabled: true,
            sync_rgb_enabled: false,
            status_line: "CPU 55°C · GPU 62°C · Batterie 88%".into(),
        };
        let tip = format_tray_tooltip(&st);
        assert!(tip.contains("Jeu"));
        assert!(tip.contains("CPU 55°C"));

        let long = TrayMenuState {
            active_profile: "A".repeat(80),
            status_line: "B".repeat(80),
            ..Default::default()
        };
        let trunc = format_tray_tooltip(&long);
        assert!(trunc.chars().count() <= 120);
        assert!(trunc.ends_with('…'));
    }
}
