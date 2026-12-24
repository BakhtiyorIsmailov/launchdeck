//! Win32 shell utilities: logging with rotation, autostart, DWM chrome, multi-monitor, fullscreen hook, tray, hotkeys.
use crate::config::{parse_hotkey, wide_null, ParsedHotkey};
use crate::theme::Theme;
use std::ffi::OsStr;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, COLORREF, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, HDC, HMONITOR,
    MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT,
};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP,
    NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, QUNS_PRESENTATION_MODE,
    QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetCursorPos, GetDesktopWindow, GetForegroundWindow, GetShellWindow,
    GetWindowRect, PostQuitMessage, HICON, WM_USER,
};

pub const WM_TRAYICON: u32 = WM_USER + 10;
pub const WM_USAGE_UPDATED: u32 = WM_USER + 11;
pub const WM_WEATHER_UPDATED: u32 = WM_USER + 12;
pub const WM_NEWS_UPDATED: u32 = WM_USER + 13;
pub const WM_AI_FINISHED: u32 = WM_USER + 14;
pub const NIN_BALLOONUSERCLICK: u32 = WM_USER + 5;
pub const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
pub const WM_LBUTTONDBLCLK_MSG: u32 = 0x0203;
pub const WM_DROPFILES_MSG: u32 = 0x0233;
pub const WM_CLIPBOARDUPDATE_MSG: u32 = 0x031D;
pub const WM_CAPTURECHANGED_MSG: u32 = 0x0215;
pub const WM_NCHITTEST_MSG: u32 = 0x0084;
pub const WM_NULL_SAFE: u32 = 0;
pub const SPI_SETWORKAREA_ID: usize = 0x002F;
pub const HOTKEY_ID: i32 = 1;
pub const TRAY_ID: u32 = 1;
const MAX_LOG_BYTES: u64 = 32 * 1024;
const RUN_REG_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE_NAME: PCWSTR = w!("LaunchDeck");

pub const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
pub const EVENT_SYSTEM_MOVESIZEEND: u32 = 0x000B;
pub const WINEVENT_OUTOFCONTEXT: u32 = 0x0000;
pub const WINEVENT_SKIPOWNPROCESS: u32 = 0x0002;

pub type WinEventProc = unsafe extern "system" fn(
    h_hook: isize,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    id_event_thread: u32,
    event_time: u32,
);

#[link(name = "user32")]
extern "system" {
    pub fn SetWinEventHook(
        event_min: u32,
        event_max: u32,
        hmod_win_event_proc: isize,
        pfn_win_event_proc: WinEventProc,
        id_process: u32,
        id_thread: u32,
        dw_flags: u32,
    ) -> isize;
    pub fn UnhookWinEvent(h_hook: isize) -> i32;
    fn EnumDisplaySettingsW(device_name: *const u16, mode_num: u32, dev_mode: *mut DevModeW) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> *mut std::ffi::c_void;
    fn SetProcessWorkingSetSize(h_proc: *mut std::ffi::c_void, min: usize, max: usize) -> i32;
}

#[repr(C)]
struct DevModeW {
    dm_device_name: [u16; 32],
    dm_spec_version: u16,
    dm_driver_version: u16,
    dm_size: u16,
    dm_driver_extra: u16,
    dm_fields: u32,
    _union: [u8; 16],
    _color: i16,
    _duplex: i16,
    _y_res: i16,
    _tt_opt: i16,
    _collate: i16,
    _form_name: [u16; 32],
    _log_pixels: u16,
    _bits_per_pel: u32,
    _pels_width: u32,
    _pels_height: u32,
    _display_flags: u32,
    dm_display_frequency: u32,
    _rest: [u32; 8],
}

/// Returns `(percent, charging)` on laptops with a battery, or `None` on desktops.
pub fn system_battery() -> Option<(u8, bool)> {
    #[repr(C)]
    struct SystemPowerStatus {
        ac_line_status: u8,
        battery_flag: u8,
        battery_life_percent: u8,
        system_status_flag: u8,
        battery_life_time: u32,
        battery_full_life_time: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemPowerStatus(lp: *mut SystemPowerStatus) -> i32;
    }
    unsafe {
        let mut s = std::mem::zeroed::<SystemPowerStatus>();
        if GetSystemPowerStatus(&mut s) != 0
            && (s.battery_flag & 128) == 0
            && s.battery_life_percent <= 100
        {
            Some((s.battery_life_percent, s.ac_line_status == 1))
        } else {
            None
        }
    }
}

/// Optional working-set trim after hiding the panel.
pub fn trim_working_set() {
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

/// Returns adaptive animation tick interval (`8 ms` on >=100 Hz, `16 ms` on 60 Hz).
pub fn anim_frame_ms() -> u32 {
    unsafe {
        let mut dm = std::mem::zeroed::<DevModeW>();
        dm.dm_size = size_of::<DevModeW>() as u16;
        if EnumDisplaySettingsW(std::ptr::null(), u32::MAX, &mut dm) != 0
            && dm.dm_display_frequency >= 100
        {
            8
        } else {
            16
        }
    }
}

/// Rotates `launchdeck.log` -> `launchdeck.log.1` instead of wiping diagnostics at 32 KB.
pub fn log_diagnostic(msg: &str) {
    use std::io::Write;
    let Some(local) = std::env::var_os("LOCALAPPDATA") else { return };
    let dir = std::path::PathBuf::from(local).join("LaunchDeck");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("launchdeck.log");
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > MAX_LOG_BYTES {
            let bak = dir.join("launchdeck.log.1");
            let _ = std::fs::rename(&path, &bak);
        }
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "[{secs}] {msg}");
    }
}

pub fn get_dpi_scale(hwnd: HWND) -> f32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        1.0
    } else {
        (dpi as f32) / 96.0
    }
}

pub fn is_autostart_enabled() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_REG_KEY, 0, KEY_READ, &mut hkey).is_err() {
            return false;
        }
        let ok = RegQueryValueExW(hkey, RUN_VALUE_NAME, None, None, None, None).is_ok();
        let _ = RegCloseKey(hkey);
        ok
    }
}

pub fn set_autostart(enable: bool) -> Result<(), String> {
    unsafe {
        let mut hkey = HKEY::default();
        RegOpenKeyExW(HKEY_CURRENT_USER, RUN_REG_KEY, 0, KEY_SET_VALUE, &mut hkey)
            .ok()
            .map_err(|e| format!("RegOpenKeyExW failed: {e}"))?;
        let res = if enable {
            let exe = std::env::current_exe()
                .map_err(|e| format!("current_exe failed: {e}"))?
                .to_string_lossy()
                .to_string();
            let val = wide_null(&format!("\"{exe}\" --hidden"));
            let bytes = std::slice::from_raw_parts(val.as_ptr() as *const u8, val.len() * 2);
            RegSetValueExW(hkey, RUN_VALUE_NAME, 0, REG_SZ, Some(bytes))
                .ok()
                .map_err(|e| format!("RegSetValueExW failed: {e}"))
        } else {
            let _ = RegDeleteValueW(hkey, RUN_VALUE_NAME);
            Ok(())
        };
        let _ = RegCloseKey(hkey);
        res
    }
}

pub fn apply_dwm_chrome(hwnd: HWND, theme: &Theme) {
    unsafe {
        let dark: i32 = if theme.is_light { 0 } else { 1 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as *const _,
            size_of::<i32>() as u32,
        );
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const _,
            size_of::<i32>() as u32,
        );
        let border = COLORREF(theme.dwm_border_colorref);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border as *const _ as *const _,
            size_of::<COLORREF>() as u32,
        );
    }
}

unsafe extern "system" fn enum_mon_cb(hmon: HMONITOR, _hdc: HDC, _rect: *mut RECT, data: LPARAM) -> BOOL {
    let vec = &mut *(data.0 as *mut Vec<HMONITOR>);
    vec.push(hmon);
    BOOL(1)
}

/// Resolves target monitor (`"primary"`, `"cursor"`, or `"index:N"`) and returns `(hmon, rcWork)`.
pub fn resolve_monitor_work_area(pref: &str, pt_hint: Option<POINT>) -> (HMONITOR, RECT) {
    unsafe {
        let mon = if let Some(pt) = pt_hint {
            MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY)
        } else {
            let p = pref.trim().to_ascii_lowercase();
            if p == "cursor" {
                let mut cur = POINT::default();
                let _ = GetCursorPos(&mut cur);
                MonitorFromPoint(cur, MONITOR_DEFAULTTOPRIMARY)
            } else if let Some(idx_s) = p.strip_prefix("index:") {
                let mut list: Vec<HMONITOR> = Vec::new();
                let _ = EnumDisplayMonitors(
                    None,
                    None,
                    Some(enum_mon_cb),
                    LPARAM(&mut list as *mut _ as isize),
                );
                idx_s
                    .parse::<usize>()
                    .ok()
                    .and_then(|i| list.get(i).copied())
                    .unwrap_or_else(|| MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY))
            } else {
                MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
            }
        };
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            (mon, mi.rcWork)
        } else {
            (
                mon,
                RECT {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1040,
                },
            )
        }
    }
}

pub fn monitor_count() -> usize {
    let mut list: Vec<HMONITOR> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(enum_mon_cb),
            LPARAM(&mut list as *mut _ as isize),
        );
    }
    list.len().max(1)
}

pub fn is_foreground_fullscreen(panel_hwnd: HWND, edge_hwnd: HWND, target_mon: HMONITOR) -> bool {
    unsafe {
        if let Ok(state) = SHQueryUserNotificationState() {
            if state == QUNS_RUNNING_D3D_FULL_SCREEN || state == QUNS_PRESENTATION_MODE {
                return true;
            }
        }
        let fg = GetForegroundWindow();
        if fg.is_invalid()
            || fg == panel_hwnd
            || fg == edge_hwnd
            || fg == GetDesktopWindow()
            || fg == GetShellWindow()
        {
            return false;
        }
        let mut cls = [0u16; 64];
        let n = GetClassNameW(fg, &mut cls);
        if n > 0 {
            let name = String::from_utf16_lossy(&cls[..n as usize]);
            if matches!(
                name.as_str(),
                "WorkerW" | "Progman" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            ) {
                return false;
            }
        }
        let mut rect = RECT::default();
        if GetWindowRect(fg, &mut rect).is_err() {
            return false;
        }
        let hmon = MonitorFromWindow(fg, MONITOR_DEFAULTTOPRIMARY);
        if hmon != target_mon {
            return false;
        }
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return false;
        }
        let mr = mi.rcMonitor;
        rect.left <= mr.left && rect.top <= mr.top && rect.right >= mr.right && rect.bottom >= mr.bottom
    }
}

pub fn local_second() -> u32 {
    crate::weather::local_second()
}

/// Event-driven WinEvent callback: catches app switches & completed window move/resize.
pub unsafe extern "system" fn win_event_proc(
    _h_hook: isize,
    event: u32,
    _hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _id_event_thread: u32,
    _event_time: u32,
) {
    if event == EVENT_SYSTEM_FOREGROUND {
        crate::win_edge::refresh_media_safe();
    }
    crate::win_edge::position_edge_safe();
}

pub fn register_tray_icon(hwnd: HWND, icon: Option<HICON>, tooltip: &str, modify: bool) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAYICON,
        hIcon: icon.unwrap_or_default(),
        ..Default::default()
    };
    let tip: Vec<u16> = OsStr::new(tooltip).encode_wide().collect();
    let max_len = nid.szTip.len().saturating_sub(1);
    let copy_len = tip.len().min(max_len);
    nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);
    unsafe {
        let _ = Shell_NotifyIconW(if modify { NIM_MODIFY } else { NIM_ADD }, &nid);
    }
}

pub fn remove_tray_icon(hwnd: HWND) {
    let nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ID,
        ..Default::default()
    };
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

pub fn show_tray_notification(hwnd: HWND, icon: Option<HICON>, title: &str, body: &str) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ID,
        uFlags: NIF_INFO | NIF_ICON,
        hIcon: icon.unwrap_or_default(),
        dwInfoFlags: NIIF_INFO,
        ..Default::default()
    };
    let t16: Vec<u16> = OsStr::new(title).encode_wide().collect();
    let tlen = t16.len().min(nid.szInfoTitle.len().saturating_sub(1));
    nid.szInfoTitle[..tlen].copy_from_slice(&t16[..tlen]);
    let b16: Vec<u16> = OsStr::new(body).encode_wide().collect();
    let blen = b16.len().min(nid.szInfo.len().saturating_sub(1));
    nid.szInfo[..blen].copy_from_slice(&b16[..blen]);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

pub fn register_configured_hotkey(hwnd: HWND, spec: &str) -> String {
    unsafe {
        let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
    }
    let candidates: [(&str, Option<ParsedHotkey>); 3] = [
        (spec, parse_hotkey(spec)),
        (
            "Ctrl+Shift+Space",
            Some(ParsedHotkey {
                modifiers: MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
                vk: 0x20,
            }),
        ),
        (
            "Ctrl+Alt+Space",
            Some(ParsedHotkey {
                modifiers: MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                vk: 0x20,
            }),
        ),
    ];
    for (label, parsed) in candidates {
        if let Some(hk) = parsed {
            if unsafe { RegisterHotKey(hwnd, HOTKEY_ID, hk.modifiers, hk.vk) }.is_ok() {
                return label.to_string();
            }
        }
    }
    String::new()
}

pub fn handle_display_change() {
    crate::win_edge::position_edge_safe();
    let visible = crate::RT.with(|c| c.borrow().as_ref().map(|r| r.state.panel_visible).unwrap_or(false));
    if visible {
        crate::win_panel::show_panel_safe();
    }
}

pub fn handle_session_end(fallback_hwnd: HWND) {
    let panel = crate::RT
        .with(|c| c.borrow().as_ref().map(|r| r.panel_hwnd))
        .unwrap_or(fallback_hwnd);
    unsafe {
        let _ = UnregisterHotKey(panel, HOTKEY_ID);
        remove_tray_icon(panel);
        PostQuitMessage(0);
    }
}
