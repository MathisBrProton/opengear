//! Native Windows System Tray, procedural OpenGear brand icon "Spectre" (window + tray + .ico),
//! Windows autostart registry toggle, and 1-click Desktop / Start Menu shortcut creator.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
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

// Brand mark "Spectre" (docs/brand/BRAND.md): an open ring whose colour runs through the UI
// palette, with a hub in the centre, on a dark rounded tile. Geometry is in 64-unit glyph space,
// the same grid as docs/brand/*.svg.
const RING_RADIUS: f32 = 20.0;
const RING_HALF_WIDTH: f32 = 5.0;
const HUB_RADIUS: f32 = 6.0;
/// The arc starts at 80° (clockwise from 3 o'clock, y down) and sweeps 300°, leaving the opening
/// at the lower right.
const ARC_START_DEG: f32 = 80.0;
const ARC_SWEEP_DEG: f32 = 300.0;
/// Emerald, cyan, blue, violet, amber: start to end of the arc.
const SPECTRUM: [[f32; 3]; 5] = [
    rgb(0x2E, 0xE5, 0x9D),
    rgb(0x00, 0xD4, 0xFF),
    rgb(0x3B, 0x82, 0xF6),
    rgb(0xAD, 0x80, 0xFF),
    rgb(0xFF, 0xA5, 0x3D),
];
const HUB: [f32; 3] = rgb(0xEE, 0xF2, 0xFA);
const TILE_TOP: [f32; 3] = rgb(0x1C, 0x24, 0x36);
const TILE_BOTTOM: [f32; 3] = rgb(0x0B, 0x0E, 0x15);
/// Sizes written into `opengear.ico` (16/24 for lists and the tray, 256 for large desktop icons).
const ICO_SIZES: [u32; 6] = [16, 24, 32, 48, 64, 256];

const fn rgb(r: u8, g: u8, b: u8) -> [f32; 3] {
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0]
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

/// Colour of the ring at `t` in 0..=1 along the arc.
fn spectrum_at(t: f32) -> [f32; 3] {
    let x = t.clamp(0.0, 1.0) * (SPECTRUM.len() - 1) as f32;
    let i = (x.floor() as usize).min(SPECTRUM.len() - 2);
    lerp3(SPECTRUM[i], SPECTRUM[i + 1], x - i as f32)
}

/// Glyph colour at (x, y), relative to the centre in glyph units; `None` where the tile shows.
fn sample_glyph(x: f32, y: f32) -> Option<[f32; 3]> {
    let r = x.hypot(y);
    if r <= HUB_RADIUS {
        return Some(HUB);
    }
    let theta = (y.atan2(x).to_degrees() - ARC_START_DEG).rem_euclid(360.0);
    if theta <= ARC_SWEEP_DEG {
        return ((r - RING_RADIUS).abs() <= RING_HALF_WIDTH)
            .then(|| spectrum_at(theta / ARC_SWEEP_DEG));
    }
    // Round caps at both ends of the arc.
    [(ARC_START_DEG, 0.0), (ARC_START_DEG + ARC_SWEEP_DEG, 1.0)]
        .into_iter()
        .find(|(deg, _)| {
            let (s, c) = deg.to_radians().sin_cos();
            (x - RING_RADIUS * c).hypot(y - RING_RADIUS * s) <= RING_HALF_WIDTH
        })
        .map(|(_, t)| spectrum_at(t))
}

/// Pixel colour at (u, v) in 0..1 tile space, or `None` outside the rounded tile.
fn sample_icon(u: f32, v: f32, glyph_scale: f32) -> Option<[f32; 3]> {
    // Rounded-square SDF: half-size 0.5, corner radius 15/64 (the app-icon tile).
    let radius = 15.0 / 64.0;
    let dx = (u - 0.5).abs() - (0.5 - radius);
    let dy = (v - 0.5).abs() - (0.5 - radius);
    let sdf = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius;
    if sdf > 0.0 {
        return None;
    }
    let units = 64.0 / glyph_scale;
    if let Some(c) = sample_glyph((u - 0.5) * units, (v - 0.5) * units) {
        return Some(c);
    }
    let tile = lerp3(TILE_TOP, TILE_BOTTOM, v);
    // Faint 1-unit rim so the tile stays visible on a dark taskbar.
    Some(if sdf > -1.0 / 64.0 {
        lerp3(tile, [1.0; 3], 0.08)
    } else {
        tile
    })
}

/// Render the OpenGear icon (dark tile + spectrum ring) as straight-alpha RGBA, 4×4 supersampled.
pub fn render_opengear_rgba(size: u32) -> Vec<u8> {
    const SS: u32 = 4;
    // Small icons get a larger glyph so the ring stays at least ~2 px thick.
    let glyph_scale = if size <= 24 { 0.84 } else { 0.70 };
    let s = size as f32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    for py in 0..size {
        for px in 0..size {
            let mut acc = [0.0f32; 3];
            let mut hits = 0u32;
            for sy in 0..SS {
                for sx in 0..SS {
                    let u = (px as f32 + (sx as f32 + 0.5) / SS as f32) / s;
                    let v = (py as f32 + (sy as f32 + 0.5) / SS as f32) / s;
                    if let Some(c) = sample_icon(u, v, glyph_scale) {
                        acc.iter_mut().zip(c).for_each(|(a, c)| *a += c);
                        hits += 1;
                    }
                }
            }
            if hits == 0 {
                continue;
            }
            let idx = ((py * size + px) * 4) as usize;
            for (k, a) in acc.iter().enumerate() {
                rgba[idx + k] = (a / hits as f32 * 255.0).round().clamp(0.0, 255.0) as u8;
            }
            rgba[idx + 3] = (hits * 255 / (SS * SS)) as u8;
        }
    }
    rgba
}

/// Build a `tao::window::Icon` for the main OpenGear window & Windows taskbar.
pub fn build_window_icon() -> Option<tao::window::Icon> {
    let rgba = render_opengear_rgba(64);
    tao::window::Icon::from_rgba(rgba, 64, 64).ok()
}

/// Write a standard Windows `.ico` file (16 to 256 px, 32-bit BGRA BMP-in-ICO) next to `opengear.exe`
/// so Desktop & Start Menu shortcuts render the custom OpenGear icon natively.
pub fn ensure_ico_beside_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let ico_path = dir.join("opengear.ico");
    let bytes = encode_multi_ico(&ICO_SIZES);
    let _ = std::fs::write(&ico_path, bytes);
    Some(ico_path)
}

fn encode_multi_ico(sizes: &[u32]) -> Vec<u8> {
    let mut images: Vec<(u32, Vec<u8>)> = sizes
        .iter()
        .map(|&sz| (sz, encode_ico_bmp_entry(sz)))
        .collect();

    let count = images.len() as u16;
    let mut out = Vec::new();
    // ICONDIR header
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type = 1 (ICO)
    out.extend_from_slice(&count.to_le_bytes());

    let mut offset = 6u32 + (images.len() as u32) * 16;
    for (sz, data) in &images {
        out.push(if *sz >= 256 { 0 } else { *sz as u8 });
        out.push(if *sz >= 256 { 0 } else { *sz as u8 });
        out.push(0); // palette
        out.push(0); // reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bpp
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for (_, data) in images.drain(..) {
        out.extend_from_slice(&data);
    }
    out
}

fn encode_ico_bmp_entry(size: u32) -> Vec<u8> {
    let rgba = render_opengear_rgba(size);
    let and_row_bytes = size.div_ceil(32) * 4;
    let and_size = and_row_bytes * size;
    let xor_size = size * size * 4;

    let mut buf = Vec::with_capacity(40 + (xor_size + and_size) as usize);
    // BITMAPINFOHEADER (height is 2*size per ICO spec)
    buf.extend_from_slice(&40u32.to_le_bytes());
    buf.extend_from_slice(&(size as i32).to_le_bytes());
    buf.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // planes
    buf.extend_from_slice(&32u16.to_le_bytes()); // bpp
    buf.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    buf.extend_from_slice(&xor_size.to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());

    // Bottom-up BGRA pixels
    for y in (0..size).rev() {
        for x in 0..size {
            let idx = ((y * size + x) * 4) as usize;
            buf.push(rgba[idx + 2]); // B
            buf.push(rgba[idx + 1]); // G
            buf.push(rgba[idx]); // R
            buf.push(rgba[idx + 3]); // A
        }
    }
    // AND mask (all 0s — alpha channel handles transparency)
    buf.resize(buf.len() + and_size as usize, 0);
    buf
}

// ================= NATIVE WIN32 SYSTEM TRAY (Shell_NotifyIconW) =================

#[cfg(windows)]
mod win_tray {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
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

// ================= WINDOWS AUTOSTART (ELEVATED TASK / HKCU RUN) & SHORTCUTS =================

const TASK_AUTOSTART: &str = r"\OpenGear\AutoStart";
const TASK_LAUNCH: &str = r"\OpenGear\LaunchAdmin";

#[cfg(windows)]
const WIN_CREATE_NO_WINDOW: u32 = 0x0800_0000;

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
fn admin_install_dir() -> PathBuf {
    opengear_platform::program_files_dir().join("OpenGear")
}

/// Per-user install folder (UAC declined, or installs made before the move to Program Files).
fn user_install_dir() -> Option<PathBuf> {
    std::env::var("LOCALAPPDATA")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(|base| PathBuf::from(base).join("Programs").join("OpenGear"))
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
fn register_elevated_task(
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
fn delete_scheduled_task(task_name: &str) {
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
fn task_enabled_state(task_name: &str) -> Option<bool> {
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

pub fn is_autostart_enabled() -> bool {
    #[cfg(windows)]
    {
        task_enabled_state(TASK_AUTOSTART) == Some(true) || is_run_autostart_enabled()
    }
    #[cfg(not(windows))]
    false
}

#[cfg(windows)]
fn set_run_autostart_enabled(enabled: bool, start_minimized: bool) -> Result<()> {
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

    fn pixel(rgba: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * size + x) * 4) as usize;
        [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
    }

    /// Pixel of a 64 px icon at `deg` on the ring centre line (glyph scale 0.70).
    fn ring_pixel(rgba: &[u8], deg: f32) -> [u8; 4] {
        let (s, c) = deg.to_radians().sin_cos();
        let at = |k: f32| (32.0 + RING_RADIUS * 0.70 * k).floor() as u32;
        pixel(rgba, 64, at(c), at(s))
    }

    #[test]
    fn brand_icon_draws_open_spectrum_ring_on_tile() {
        let rgba = render_opengear_rgba(64);
        assert_eq!(rgba.len(), 64 * 64 * 4);
        assert_eq!(
            pixel(&rgba, 64, 0, 0)[3],
            0,
            "corners outside the rounded tile"
        );
        let hub = pixel(&rgba, 64, 32, 32);
        assert!(
            hub.iter().all(|&c| c > 220),
            "light hub in the centre: {hub:?}"
        );
        let start = ring_pixel(&rgba, 100.0);
        assert!(
            start[1] > start[0] && start[1] > start[2],
            "emerald start: {start:?}"
        );
        let end = ring_pixel(&rgba, 365.0);
        assert!(end[0] > end[1] && end[0] > end[2], "amber end: {end:?}");
        let gap = ring_pixel(&rgba, 50.0);
        assert_eq!(gap[3], 255, "the opening shows the opaque tile");
        assert!(
            gap[..3].iter().all(|&c| c < 60),
            "dark tile in the opening: {gap:?}"
        );
    }

    #[test]
    fn ico_lists_every_size_including_256() {
        let ico = encode_multi_ico(&ICO_SIZES);
        assert_eq!(u16::from_le_bytes([ico[4], ico[5]]), ICO_SIZES.len() as u16);
        let widths: Vec<u8> = (0..ICO_SIZES.len()).map(|i| ico[6 + i * 16]).collect();
        assert_eq!(widths, [16, 24, 32, 48, 64, 0], "256 px is stored as 0");
    }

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
