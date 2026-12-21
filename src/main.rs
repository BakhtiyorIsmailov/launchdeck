#![windows_subsystem = "windows"]

mod catalog;
mod config;
mod icons;
mod launcher;
mod renderer;
mod theme;
mod ui;
mod collect;
mod json;
mod sqlite;
mod usage;

use crate::config::{
    load_or_create_config, load_or_create_config_path, parse_hotkey, resolve_config_path,
    save_config, EdgePosition, ItemConfig, ItemKind,
};
use crate::icons::create_app_hicon;
use crate::launcher::{
    command_string, copy_text_to_clipboard, launch_item, launch_item_admin, launch_terminal,
    open_file_location, open_in_editor,
};
use crate::renderer::Renderer;
use crate::theme::Theme;
use crate::ui::{AppState, FooterButton, HeaderButton, HitTarget};
use crate::collect::{collect, load_cached_snapshot, Check};
use crate::usage::UsageSnapshot;
use std::sync::atomic::{AtomicBool, Ordering};
use std::cell::RefCell;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use std::ffi::OsStr;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromPoint, MonitorFromWindow,
    SetWindowRgn, MONITORINFO, MONITOR_DEFAULTTOPRIMARY, PAINTSTRUCT,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, RegisterHotKey, ReleaseCapture, SetCapture, TrackMouseEvent, UnregisterHotKey,
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK,
    VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT,
    VK_TAB, VK_UP,
};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, QUNS_PRESENTATION_MODE,
    QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, FindWindowW, GetClassNameW, GetClientRect, GetCursorPos,
    GetDesktopWindow, GetForegroundWindow, GetMessageW, GetShellWindow, GetWindowLongPtrW,
    GetWindowRect, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassExW,
    RegisterWindowMessageW, SetCursor, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, TrackPopupMenu, TranslateMessage, GWL_EXSTYLE, HICON, HWND_TOPMOST, IDC_ARROW,
    IDC_HAND, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_ACTIVATE, WM_CHAR, WM_CLOSE, WM_DESTROY,
    WM_DISPLAYCHANGE, WM_DPICHANGED, WM_ENDSESSION, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_QUERYENDSESSION, WM_RBUTTONUP,
    WM_SETTINGCHANGE, WM_USER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
const WINEVENT_OUTOFCONTEXT: u32 = 0x0000;
const WINEVENT_SKIPOWNPROCESS: u32 = 0x0002;

type WinEventProc = unsafe extern "system" fn(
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
    fn SetWinEventHook(
        event_min: u32,
        event_max: u32,
        hmod_win_event_proc: isize,
        pfn_win_event_proc: WinEventProc,
        id_process: u32,
        id_thread: u32,
        dw_flags: u32,
    ) -> isize;
    fn UnhookWinEvent(h_hook: isize) -> i32;
}

unsafe extern "system" fn win_event_proc(
    _h_hook: isize,
    _event: u32,
    _hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _id_event_thread: u32,
    _event_time: u32,
) {
    position_edge_safe();
}

/// Returns true when the active foreground window is a fullscreen app, game, video, or presentation.
fn is_foreground_fullscreen(panel_hwnd: HWND, edge_hwnd: HWND) -> bool {
    unsafe {
        if let Ok(state) = SHQueryUserNotificationState() {
            // Avoid QUNS_BUSY because Windows reports it aggressively for non-fullscreen apps.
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
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return false;
        }
        // Only hide the primary-monitor Island when the fullscreen window is on the same monitor.
        let primary_mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        if hmon != primary_mon {
            return false;
        }
        let mr = mi.rcMonitor;
        rect.left <= mr.left && rect.top <= mr.top && rect.right >= mr.right && rect.bottom >= mr.bottom
    }
}

const WM_TRAYICON: u32 = WM_USER + 10;
const WM_USAGE_UPDATED: u32 = WM_USER + 11;
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
const WM_LBUTTONDBLCLK_MSG: u32 = 0x0203;
const WM_NULL_SAFE: u32 = 0;
const SPI_SETWORKAREA_ID: usize = 0x002F;
const HOTKEY_ID: i32 = 1;
const TRAY_ID: u32 = 1;
const MAX_LOG_BYTES: u64 = 32 * 1024;
const RUN_REG_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE_NAME: PCWSTR = w!("LaunchDeck");

fn log_diagnostic(msg: &str) {
    use std::io::Write;
    let Some(local) = std::env::var_os("LOCALAPPDATA") else { return };
    let dir = std::path::PathBuf::from(local).join("LaunchDeck");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("launchdeck.log");
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > MAX_LOG_BYTES {
            let _ = std::fs::write(&path, "");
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

// Tray menu command IDs
const CMD_OPEN: u32 = 1001;
const CMD_RELOAD: u32 = 1002;
const CMD_EDIT_CONFIG: u32 = 1003;
const CMD_RESCAN: u32 = 1004;
const CMD_EDGE_LEFT: u32 = 1005;
const CMD_EDGE_RIGHT: u32 = 1006;
const CMD_EDGE_HIDDEN: u32 = 1007;
const CMD_AUTOSTART: u32 = 1008;
const CMD_EXIT: u32 = 1009;
const CMD_EDGE_ISLAND: u32 = 1010;
const CMD_REFRESH_LIMITS: u32 = 1011;

// Tile context menu IDs
const CMD_TILE_LAUNCH: u32 = 2001;
const CMD_TILE_PIN: u32 = 2002;
const CMD_TILE_ADMIN: u32 = 2003;
const CMD_TILE_LOC: u32 = 2004;
const CMD_TILE_COPY: u32 = 2005;

// Edge menu IDs
const CMD_EDGE_UP: u32 = 3001;
const CMD_EDGE_CENTER: u32 = 3002;
const CMD_EDGE_DOWN: u32 = 3003;

struct Runtime {
    state: AppState,
    renderer: Renderer,
    panel_hwnd: HWND,
    edge_hwnd: HWND,
    app_icon: Option<HICON>,
    toggle_msg: u32,
}

#[derive(Clone, Copy)]
struct EdgePlacement {
    edge_hwnd: HWND,
    visible: bool,
    is_island: bool,
    x: i32,
    y: i32,
    px_w: i32,
    px_h: i32,
}

#[derive(Clone, Copy)]
struct PanelPlacement {
    panel_hwnd: HWND,
    x: i32,
    y: i32,
    px_w: i32,
    px_h: i32,
    theme: Theme,
}

static PENDING_USAGE: Mutex<Option<UsageSnapshot>> = Mutex::new(None);

thread_local! {
    static RT: RefCell<Option<Runtime>> = const { RefCell::new(None) };
}

static COLLECTING: AtomicBool = AtomicBool::new(false);

/// Refreshes usage on a worker thread; does nothing while one is already running.
fn spawn_usage_fetch(check: Check) {
    let job = RT.with(|c| {
        let mut guard = c.borrow_mut();
        let rt = guard.as_mut()?;
        if COLLECTING.swap(true, Ordering::SeqCst) {
            return None;
        }
        rt.state.usage_loading = true;
        let dir = rt.state.config_path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        Some((rt.panel_hwnd.0 as isize, rt.state.config.monitor.clone(), dir))
    });
    let Some((hwnd_raw, monitor, dir)) = job else {
        return;
    };
    let _ = std::thread::spawn(move || {
        collect(&monitor, &dir, &check, &|snap| {
            if let Ok(mut slot) = PENDING_USAGE.lock() {
                *slot = Some(snap);
            }
            unsafe {
                let _ = PostMessageW(
                    HWND(hwnd_raw as *mut _),
                    WM_USAGE_UPDATED,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        });
        COLLECTING.store(false, Ordering::SeqCst);
    });
}

fn wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn get_dpi_scale(hwnd: HWND) -> f32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        1.0
    } else {
        (dpi as f32) / 96.0
    }
}

fn is_autostart_enabled() -> bool {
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

fn set_autostart(enable: bool) -> Result<(), String> {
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

fn apply_dwm_chrome(hwnd: HWND, theme: &Theme) {
    unsafe {
        let dark: i32 = 1;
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

fn primary_work_area(pt_hint: Option<POINT>) -> RECT {
    unsafe {
        let mon = if let Some(pt) = pt_hint {
            MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY)
        } else {
            MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
        };
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            mi.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            }
        }
    }
}

fn register_tray_icon(hwnd: HWND, icon: Option<HICON>, tooltip: &str, modify: bool) {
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

fn remove_tray_icon(hwnd: HWND) {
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

fn register_configured_hotkey(hwnd: HWND, spec: &str) -> String {
    unsafe {
        let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
    }
    let candidates: [(&str, Option<config::ParsedHotkey>); 3] = [
        (spec, parse_hotkey(spec)),
        (
            "Ctrl+Shift+Space",
            Some(config::ParsedHotkey {
                modifiers: MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
                vk: 0x20,
            }),
        ),
        (
            "Ctrl+Alt+Space",
            Some(config::ParsedHotkey {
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

fn compute_edge_placement(rt: &mut Runtime) -> EdgePlacement {
    let edge = rt.state.config.general.edge_button;
    let hide_for_fs = !rt.state.panel_visible && is_foreground_fullscreen(rt.panel_hwnd, rt.edge_hwnd);
    if edge == EdgePosition::Hidden || hide_for_fs {
        return EdgePlacement {
            edge_hwnd: rt.edge_hwnd,
            visible: false,
            is_island: false,
            x: 0,
            y: 0,
            px_w: 0,
            px_h: 0,
        };
    }
    let work = primary_work_area(None);
    let scale = get_dpi_scale(rt.edge_hwnd);
    rt.state.edge_dpi_scale = scale;

    if edge == EdgePosition::Island {
        let max_lw = ((work.right - work.left) as f32 / scale - 24.0).max(74.0);
        let (logical_w, logical_h) = if rt.state.edge_hovered && !rt.state.panel_visible {
            (360.0f32.min(max_lw), 94.0f32)
        } else if rt.state.panel_visible {
            (74.0f32.min(max_lw), 28.0f32)
        } else {
            (74.0f32.min(max_lw), 28.0f32)
        };
        let px_w = (logical_w * scale).round() as i32;
        let px_h = (logical_h * scale).round() as i32;
        let x = (work.left + work.right - px_w) / 2;
        let y = work.top + (4.0 * scale).round() as i32;
        return EdgePlacement {
            edge_hwnd: rt.edge_hwnd,
            visible: true,
            is_island: true,
            x,
            y,
            px_w,
            px_h,
        };
    }

    let base_w = rt.state.config.general.edge_width;
    let logical_w = if rt.state.edge_hovered {
        base_w + 8.0
    } else {
        base_w
    };
    let logical_h = rt.state.config.general.edge_height;

    let px_w = (logical_w * scale).round() as i32;
    let px_h = (logical_h * scale).round() as i32;

    let x = match edge {
        EdgePosition::Left => work.left,
        _ => work.right - px_w,
    };
    let usable_h = (work.bottom - work.top - px_h).max(1);
    let y = work.top
        + (rt.state.config.general.edge_y_ratio.clamp(0.0, 1.0) * usable_h as f32).round() as i32;

    EdgePlacement {
        edge_hwnd: rt.edge_hwnd,
        visible: true,
        is_island: false,
        x,
        y,
        px_w,
        px_h,
    }
}

/// Must be called WITHOUT holding `RT` borrow!
fn apply_edge_placement(p: EdgePlacement) {
    unsafe {
        if !p.visible {
            let _ = ShowWindow(p.edge_hwnd, SW_HIDE);
            return;
        }
        let ex = GetWindowLongPtrW(p.edge_hwnd, GWL_EXSTYLE);
        let layered_bit = WS_EX_LAYERED.0 as isize;
        if p.is_island {
            // Suppress DWM outer rounded border on layered Island so only the pure AA pill floats.
            let corner = DWMWCP_DONOTROUND;
            let _ = DwmSetWindowAttribute(
                p.edge_hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner as *const _ as *const _,
                size_of::<i32>() as u32,
            );
            let border = COLORREF(0xFFFFFFFE); // DWMWA_COLOR_NONE
            let _ = DwmSetWindowAttribute(
                p.edge_hwnd,
                DWMWA_BORDER_COLOR,
                &border as *const _ as *const _,
                size_of::<COLORREF>() as u32,
            );
            if (ex & layered_bit) == 0 {
                let _ = SetWindowRgn(p.edge_hwnd, None, false);
                SetWindowLongPtrW(p.edge_hwnd, GWL_EXSTYLE, ex | layered_bit);
                let _ = SetWindowPos(
                    p.edge_hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
            // Render the layered bitmap BEFORE showing the window so there is no blank first frame.
            RT.with(|c| {
                if let Some(rt) = c.borrow_mut().as_mut() {
                    rt.renderer.render_island_layered(p.edge_hwnd, p.x, p.y, p.px_w, p.px_h, &rt.state);
                }
            });
            let _ = SetWindowPos(
                p.edge_hwnd,
                HWND_TOPMOST,
                p.x,
                p.y,
                p.px_w,
                p.px_h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        } else {
            if (ex & layered_bit) != 0 {
                SetWindowLongPtrW(p.edge_hwnd, GWL_EXSTYLE, ex & !layered_bit);
                let _ = SetWindowPos(
                    p.edge_hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
            let _ = SetWindowRgn(p.edge_hwnd, None, true);
            let corner = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                p.edge_hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner as *const _ as *const _,
                size_of::<i32>() as u32,
            );
            let default_border = COLORREF(0xFFFFFFFF); // DWMWA_COLOR_DEFAULT
            let _ = DwmSetWindowAttribute(
                p.edge_hwnd,
                DWMWA_BORDER_COLOR,
                &default_border as *const _ as *const _,
                size_of::<COLORREF>() as u32,
            );
            let _ = SetWindowPos(
                p.edge_hwnd,
                HWND_TOPMOST,
                p.x,
                p.y,
                p.px_w,
                p.px_h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = InvalidateRect(p.edge_hwnd, None, false);
        }
    }
}

fn position_edge_safe() {
    let placement = RT.with(|c| c.borrow_mut().as_mut().map(compute_edge_placement));
    if let Some(p) = placement {
        apply_edge_placement(p);
    }
}

/// Must be called WITHOUT holding `RT` borrow!
fn show_panel_safe() {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    let placement: Option<PanelPlacement> = RT.with(|c| {
        let mut guard = c.borrow_mut();
        let rt = guard.as_mut()?;
        // Anchor Island + panel on the SAME monitor so they never split across DISPLAY1/DISPLAY2.
        let anchor = rt.state.config.general.panel_anchor.trim().to_ascii_lowercase();
        let on_edge_mon = rt.state.config.general.edge_button != EdgePosition::Hidden;
        let work = if on_edge_mon {
            primary_work_area(None)
        } else {
            primary_work_area(Some(pt))
        };
        let scale = get_dpi_scale(if on_edge_mon { rt.edge_hwnd } else { rt.panel_hwnd });
        rt.state.dpi_scale = scale;
        rt.state.recompute_layout();

        let max_w = ((work.right - work.left) - (16.0 * scale).round() as i32).max(400);
        let max_h = ((work.bottom - work.top) - (54.0 * scale).round() as i32).max(320);
        let px_w = ((rt.state.layout.width * scale).round() as i32).min(max_w);
        let px_h = ((rt.state.layout.height * scale).round() as i32).min(max_h);
        let margin = (6.0 * scale).round() as i32;
        let left_edge_w = if rt.state.config.general.edge_button == EdgePosition::Left {
            (rt.state.config.general.edge_width * scale).round() as i32
        } else {
            0
        };
        let right_edge_w = if rt.state.config.general.edge_button == EdgePosition::Right {
            (rt.state.config.general.edge_width * scale).round() as i32
        } else {
            0
        };

        let (raw_x, raw_y) = match anchor.as_str() {
            "top-center" | "island" => {
                let top_offset = if rt.state.config.general.edge_button == EdgePosition::Island {
                    (46.0 * scale).round() as i32
                } else {
                    margin
                };
                ((work.left + work.right - px_w) / 2, work.top + top_offset)
            }
            "top-left" => (work.left + left_edge_w + margin, work.top + margin),
            "top-right" => (work.right - px_w - right_edge_w - margin, work.top + margin),
            "bottom-left" => (work.left + left_edge_w + margin, work.bottom - px_h - margin),
            "bottom-right" => (work.right - px_w - right_edge_w - margin, work.bottom - px_h - margin),
            "center" => (
                (work.left + work.right - px_w) / 2,
                (work.top + work.bottom - px_h) / 2,
            ),
            _ => match rt.state.config.general.edge_button {
                EdgePosition::Island => (
                    (work.left + work.right - px_w) / 2,
                    work.top + (46.0 * scale).round() as i32,
                ),
                EdgePosition::Left => (
                    work.left + left_edge_w + margin,
                    (work.top + work.bottom - px_h) / 2,
                ),
                EdgePosition::Right => (
                    work.right - px_w - right_edge_w - margin,
                    (work.top + work.bottom - px_h) / 2,
                ),
                EdgePosition::Hidden => (
                    (work.left + work.right - px_w) / 2,
                    (work.top + work.bottom - px_h) / 2,
                ),
            },
        };
        let x = raw_x.clamp(work.left + margin, (work.right - px_w - margin).max(work.left + margin));
        let y = raw_y.clamp(work.top + margin, (work.bottom - px_h - margin).max(work.top + margin));

        let theme = Theme::from_name(&rt.state.config.general.theme);
        rt.state.panel_visible = true;
        rt.state.edge_hovered = false;
        rt.state.hover = HitTarget::None;
        rt.state.pressed = HitTarget::None;

        Some(PanelPlacement {
            panel_hwnd: rt.panel_hwnd,
            x,
            y,
            px_w,
            px_h,
            theme,
        })
    });

    if let Some(p) = placement {
        apply_dwm_chrome(p.panel_hwnd, &p.theme);
        unsafe {
            let _ = SetWindowPos(p.panel_hwnd, HWND_TOPMOST, p.x, p.y, p.px_w, p.px_h, SWP_SHOWWINDOW);
            let _ = ShowWindow(p.panel_hwnd, SW_SHOW);
            let _ = SetForegroundWindow(p.panel_hwnd);
            let _ = InvalidateRect(p.panel_hwnd, None, false);
        }
        position_edge_safe();
    }
    // One refresh of limits and usage when opening (no background polling, no agy calls).
    spawn_usage_fetch(Check::Passive);
}

/// Must be called WITHOUT holding `RT` borrow!
fn hide_panel_safe() {
    let hwnds = RT.with(|c| {
        let mut guard = c.borrow_mut();
        let rt = guard.as_mut()?;
        rt.state.panel_visible = false;
        rt.state.last_panel_hide = Some(Instant::now());
        rt.state.hover = HitTarget::None;
        rt.state.pressed = HitTarget::None;
        rt.state.search_query.clear();
        rt.state.rebuild_displayed();
        // Drop panel DIB surface and cached shell icons to minimize idle RAM.
        rt.renderer.release_surface();
        Some((rt.panel_hwnd, rt.edge_hwnd))
    });

    if let Some((panel_hwnd, _edge_hwnd)) = hwnds {
        unsafe {
            let _ = ShowWindow(panel_hwnd, SW_HIDE);
        }
        position_edge_safe();
    }
}

/// Must be called WITHOUT holding `RT` borrow!
fn toggle_panel_safe() {
    let (visible, recently_hidden) = RT.with(|c| {
        c.borrow()
            .as_ref()
            .map(|r| {
                let recent = r
                    .state
                    .last_panel_hide
                    .is_some_and(|t| t.elapsed() < Duration::from_millis(250));
                (r.state.panel_visible, recent)
            })
            .unwrap_or((false, false))
    });
    if visible {
        hide_panel_safe();
    } else if !recently_hidden {
        show_panel_safe();
    }
}

/// Must be called WITHOUT holding `RT` borrow!
fn reload_config_safe(rescan: bool) {
    let info = RT.with(|c| {
        let mut guard = c.borrow_mut();
        let rt = guard.as_mut()?;
        let (cfg, err) = load_or_create_config(&rt.state.config_path);
        rt.renderer.icons.clear();
        rt.state.reload_from(cfg, err, rescan);
        let hk = register_configured_hotkey(rt.panel_hwnd, &rt.state.config.general.hotkey.clone());
        rt.state.active_hotkey_label = hk.clone();
        let tip = if hk.is_empty() {
            "LaunchDeck".to_string()
        } else {
            format!("LaunchDeck ({hk})")
        };
        register_tray_icon(rt.panel_hwnd, rt.app_icon, &tip, true);
        let theme = Theme::from_name(&rt.state.config.general.theme);
        let edge_p = compute_edge_placement(rt);
        Some((rt.panel_hwnd, rt.edge_hwnd, theme, edge_p, rt.state.panel_visible))
    });

    if let Some((panel_hwnd, edge_hwnd, theme, edge_p, panel_visible)) = info {
        apply_dwm_chrome(panel_hwnd, &theme);
        if !edge_p.is_island {
            apply_dwm_chrome(edge_hwnd, &theme);
        }
        apply_edge_placement(edge_p);
        if panel_visible {
            unsafe {
                let _ = InvalidateRect(panel_hwnd, None, false);
            }
        }
    }
    spawn_usage_fetch(Check::Passive);
}

/// Must be called WITHOUT holding `RT` borrow!
fn persist_edge_position_safe(pos: EdgePosition) {
    let info = RT.with(|c| {
        let mut guard = c.borrow_mut();
        let rt = guard.as_mut()?;
        rt.state.config.general.edge_button = pos;
        let _ = save_config(&rt.state.config_path, &rt.state.config);
        let ep = compute_edge_placement(rt);
        Some((ep, rt.state.panel_visible))
    });
    if let Some((ep, panel_visible)) = info {
        apply_edge_placement(ep);
        if panel_visible {
            show_panel_safe();
        }
    }
}

/// Must be called WITHOUT holding `RT` borrow!
fn launch_item_safe(item: &ItemConfig) {
    if item.target == "builtin:check-limits" {
        spawn_usage_fetch(Check::All);
        return;
    }
    let Some((hwnd, pref)) = RT.with(|c| {
        c.borrow()
            .as_ref()
            .map(|r| (r.panel_hwnd, r.state.config.general.terminal.clone()))
    }) else {
        return;
    };
    match launch_item(hwnd, item, &pref) {
        Ok(()) => {
            RT.with(|c| {
                if let Some(rt) = c.borrow_mut().as_mut() {
                    rt.state.status_error = None;
                }
            });
            hide_panel_safe();
        }
        Err(e) => {
            RT.with(|c| {
                if let Some(rt) = c.borrow_mut().as_mut() {
                    rt.state.status_error = Some(e);
                }
            });
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
    }
}

fn make_system_item(target: &str) -> ItemConfig {
    ItemConfig {
        name: target.to_string(),
        subtitle: String::new(),
        kind: ItemKind::System,
        target: target.to_string(),
        args: String::new(),
        workdir: String::new(),
        section: String::new(),
        badge: String::new(),
        accent: String::new(),
        pinned: false,
        badge_only: false,
    }
}

fn show_tray_menu(hwnd: HWND) {
    let (edge, autostart) = RT.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(rt) = guard.as_mut() else {
            return (EdgePosition::Right, false);
        };
        rt.state.menu_open = true;
        rt.state.autostart_enabled = is_autostart_enabled();
        (rt.state.config.general.edge_button, rt.state.autostart_enabled)
    });

    let cmd = unsafe {
        let Ok(hmenu) = CreatePopupMenu() else {
            return;
        };
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_OPEN as usize, w!("Open LaunchDeck"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_RELOAD as usize, w!("Reload Config"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_EDIT_CONFIG as usize, w!("Edit config.toml"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_RESCAN as usize, w!("Rescan Installed Apps"));
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            hmenu,
            if edge == EdgePosition::Island { MF_CHECKED } else { MF_UNCHECKED } | MF_STRING,
            CMD_EDGE_ISLAND as usize,
            w!("Dynamic Island (Top)"),
        );
        let _ = AppendMenuW(
            hmenu,
            if edge == EdgePosition::Left { MF_CHECKED } else { MF_UNCHECKED } | MF_STRING,
            CMD_EDGE_LEFT as usize,
            w!("Edge Button: Left"),
        );
        let _ = AppendMenuW(
            hmenu,
            if edge == EdgePosition::Right { MF_CHECKED } else { MF_UNCHECKED } | MF_STRING,
            CMD_EDGE_RIGHT as usize,
            w!("Edge Button: Right"),
        );
        let _ = AppendMenuW(
            hmenu,
            if edge == EdgePosition::Hidden { MF_CHECKED } else { MF_UNCHECKED } | MF_STRING,
            CMD_EDGE_HIDDEN as usize,
            w!("Edge Button: Hidden"),
        );
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            hmenu,
            if autostart { MF_CHECKED } else { MF_UNCHECKED } | MF_STRING,
            CMD_AUTOSTART as usize,
            w!("Start with Windows"),
        );
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_EXIT as usize, w!("Exit LaunchDeck"));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let selected = TrackPopupMenu(
            hmenu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL_SAFE, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(hmenu);
        selected.0 as u32
    };

    let cfg_path = RT.with(|cell| {
        let mut guard = cell.borrow_mut();
        let rt = guard.as_mut()?;
        rt.state.menu_open = false;
        Some(rt.state.config_path.clone())
    });

    match cmd {
        CMD_OPEN => show_panel_safe(),
        CMD_RELOAD => reload_config_safe(false),
        CMD_RESCAN => reload_config_safe(true),
        CMD_EDIT_CONFIG => {
            if let Some(p) = cfg_path {
                let _ = open_in_editor(hwnd, &p);
            }
        }
        CMD_EDGE_ISLAND => {
            RT.with(|cell| {
                if let Some(rt) = cell.borrow_mut().as_mut() {
                    rt.state.config.general.panel_anchor = "top-center".to_string();
                }
            });
            persist_edge_position_safe(EdgePosition::Island);
        }
        CMD_EDGE_LEFT => persist_edge_position_safe(EdgePosition::Left),
        CMD_EDGE_RIGHT => persist_edge_position_safe(EdgePosition::Right),
        CMD_EDGE_HIDDEN => persist_edge_position_safe(EdgePosition::Hidden),
        CMD_AUTOSTART => {
            let target = !is_autostart_enabled();
            let res = set_autostart(target);
            RT.with(|cell| {
                if let Some(rt) = cell.borrow_mut().as_mut() {
                    match res {
                        Ok(()) => rt.state.autostart_enabled = target,
                        Err(e) => rt.state.status_error = Some(e),
                    }
                }
            });
        }
        CMD_EXIT => unsafe {
            PostQuitMessage(0);
        },
        _ => {}
    }
}

fn find_items_for_account(cfg: &config::Config, account_label: &str) -> Vec<ItemConfig> {
    let mut found = Vec::new();
    for target in crate::usage::preferred_item_names(account_label) {
        if let Some(item) = cfg
            .pages
            .iter()
            .flat_map(|p| p.items.iter())
            .find(|i| i.name.eq_ignore_ascii_case(target))
        {
            found.push(item.clone());
        }
    }
    found
}

fn show_usage_context_menu(hwnd: HWND, usage_idx: usize) {
    let info = RT.with(|cell| {
        let mut guard = cell.borrow_mut();
        let rt = guard.as_mut()?;
        let acc = rt.state.usage.as_ref()?.accounts.get(usage_idx)?.clone();
        let items = find_items_for_account(&rt.state.config, &acc.label);
        rt.state.menu_open = true;
        Some((acc.label, items))
    });
    let Some((label, items)) = info else {
        return;
    };

    const CMD_LAUNCH_BASE: u32 = 3000;
    const CMD_CHECK_ONE: u32 = 3100;

    let cmd = unsafe {
        let Ok(hmenu) = CreatePopupMenu() else {
            return;
        };
        for (i, item) in items.iter().enumerate() {
            let txt = wide_null(&format!("Open {}", item.name));
            let _ = AppendMenuW(
                hmenu,
                MF_STRING,
                (CMD_LAUNCH_BASE + i as u32) as usize,
                PCWSTR(txt.as_ptr()),
            );
        }
        if !items.is_empty() {
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        }
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_CHECK_ONE as usize, w!("Check limits now"));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let selected = TrackPopupMenu(
            hmenu,
            TPM_LEFTALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL_SAFE, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(hmenu);
        selected.0 as u32
    };

    RT.with(|cell| {
        if let Some(rt) = cell.borrow_mut().as_mut() {
            rt.state.menu_open = false;
        }
    });

    if cmd == CMD_CHECK_ONE {
        spawn_usage_fetch(Check::One(label));
    } else if cmd >= CMD_LAUNCH_BASE && ((cmd - CMD_LAUNCH_BASE) as usize) < items.len() {
        launch_item_safe(&items[(cmd - CMD_LAUNCH_BASE) as usize]);
    }
}

fn show_tile_context_menu(hwnd: HWND, item_idx: usize) {
    let Some(item) = RT.with(|cell| {
        let mut guard = cell.borrow_mut();
        let rt = guard.as_mut()?;
        rt.state.menu_open = true;
        rt.state.displayed_items.get(item_idx).cloned()
    }) else {
        return;
    };

    let pin_label = if item.pinned {
        w!("Unpin from Pinned")
    } else {
        w!("Pin to Pinned")
    };

    let cmd = unsafe {
        let Ok(hmenu) = CreatePopupMenu() else {
            return;
        };
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_TILE_LAUNCH as usize, w!("Launch"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_TILE_PIN as usize, pin_label);
        let _ = AppendMenuW(
            hmenu,
            MF_STRING,
            CMD_TILE_ADMIN as usize,
            w!("Run as Administrator"),
        );
        let _ = AppendMenuW(
            hmenu,
            MF_STRING,
            CMD_TILE_LOC as usize,
            w!("Open File Location"),
        );
        let _ = AppendMenuW(
            hmenu,
            MF_STRING,
            CMD_TILE_COPY as usize,
            w!("Copy Launch Command"),
        );
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let selected = TrackPopupMenu(
            hmenu,
            TPM_LEFTALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL_SAFE, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(hmenu);
        selected.0 as u32
    };

    let pref = RT.with(|cell| {
        let mut guard = cell.borrow_mut();
        let rt = guard.as_mut()?;
        rt.state.menu_open = false;
        Some(rt.state.config.general.terminal.clone())
    });
    let Some(pref) = pref else {
        return;
    };

    match cmd {
        CMD_TILE_LAUNCH => launch_item_safe(&item),
        CMD_TILE_PIN => {
            RT.with(|cell| {
                if let Some(rt) = cell.borrow_mut().as_mut() {
                    rt.state.toggle_pin(&item);
                    if let Err(e) = save_config(&rt.state.config_path, &rt.state.config) {
                        rt.state.status_error = Some(e);
                    }
                }
            });
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        CMD_TILE_ADMIN => match launch_item_admin(hwnd, &item, &pref) {
            Ok(()) => hide_panel_safe(),
            Err(e) => {
                RT.with(|cell| {
                    if let Some(rt) = cell.borrow_mut().as_mut() {
                        rt.state.status_error = Some(e);
                    }
                });
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
        },
        CMD_TILE_LOC => {
            if let Err(e) = open_file_location(hwnd, &item) {
                RT.with(|cell| {
                    if let Some(rt) = cell.borrow_mut().as_mut() {
                        rt.state.status_error = Some(e);
                    }
                });
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
        }
        CMD_TILE_COPY => {
            let text = command_string(&item);
            let res = copy_text_to_clipboard(hwnd, &text);
            RT.with(|cell| {
                if let Some(rt) = cell.borrow_mut().as_mut() {
                    rt.state.status_error = res.err();
                }
            });
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        _ => {}
    }
}

fn show_edge_context_menu(hwnd: HWND) {
    let (edge, autostart) = RT.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(rt) = guard.as_mut() else {
            return (EdgePosition::Right, false);
        };
        rt.state.menu_open = true;
        (rt.state.config.general.edge_button, is_autostart_enabled())
    });

    let cmd = unsafe {
        let Ok(hmenu) = CreatePopupMenu() else {
            return;
        };
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_OPEN as usize, w!("Toggle LaunchDeck"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_REFRESH_LIMITS as usize, w!("Refresh Limits"));
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            hmenu,
            if edge == EdgePosition::Island { MF_CHECKED } else { MF_UNCHECKED } | MF_STRING,
            CMD_EDGE_ISLAND as usize,
            w!("Dynamic Island (Top)"),
        );
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_EDGE_UP as usize, w!("Dock Top"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_EDGE_CENTER as usize, w!("Dock Center"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_EDGE_DOWN as usize, w!("Dock Lower"));
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_EDGE_LEFT as usize, w!("Move to Left Edge"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_EDGE_RIGHT as usize, w!("Move to Right Edge"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_EDGE_HIDDEN as usize, w!("Hide Edge Button"));
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            hmenu,
            if autostart { MF_CHECKED } else { MF_UNCHECKED } | MF_STRING,
            CMD_AUTOSTART as usize,
            w!("Start with Windows"),
        );
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_EXIT as usize, w!("Exit LaunchDeck"));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let selected = TrackPopupMenu(
            hmenu,
            TPM_LEFTALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL_SAFE, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(hmenu);
        selected.0 as u32
    };

    RT.with(|cell| {
        if let Some(rt) = cell.borrow_mut().as_mut() {
            rt.state.menu_open = false;
        }
    });

    match cmd {
        CMD_OPEN => toggle_panel_safe(),
        CMD_REFRESH_LIMITS => spawn_usage_fetch(Check::All),
        CMD_EDGE_ISLAND => {
            RT.with(|cell| {
                if let Some(rt) = cell.borrow_mut().as_mut() {
                    rt.state.config.general.panel_anchor = "top-center".to_string();
                }
            });
            persist_edge_position_safe(EdgePosition::Island);
        }
        CMD_EDGE_UP | CMD_EDGE_CENTER | CMD_EDGE_DOWN => {
            let ratio = match cmd {
                CMD_EDGE_UP => 0.0,
                CMD_EDGE_CENTER => 0.5,
                _ => 0.9,
            };
            RT.with(|cell| {
                if let Some(rt) = cell.borrow_mut().as_mut() {
                    rt.state.config.general.edge_y_ratio = ratio;
                    let _ = save_config(&rt.state.config_path, &rt.state.config);
                }
            });
            position_edge_safe();
        }
        CMD_EDGE_LEFT => persist_edge_position_safe(EdgePosition::Left),
        CMD_EDGE_RIGHT => persist_edge_position_safe(EdgePosition::Right),
        CMD_EDGE_HIDDEN => persist_edge_position_safe(EdgePosition::Hidden),
        CMD_AUTOSTART => {
            let target = !is_autostart_enabled();
            let res = set_autostart(target);
            RT.with(|cell| {
                if let Some(rt) = cell.borrow_mut().as_mut() {
                    match res {
                        Ok(()) => rt.state.autostart_enabled = target,
                        Err(e) => rt.state.status_error = Some(e),
                    }
                }
            });
        }
        CMD_EXIT => unsafe {
            PostQuitMessage(0);
        },
        _ => {}
    }
}

fn loword_i16(lp: isize) -> i16 {
    (lp & 0xFFFF) as u16 as i16
}

fn hiword_i16(lp: isize) -> i16 {
    ((lp >> 16) & 0xFFFF) as u16 as i16
}

unsafe extern "system" fn panel_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let toggle_msg = RT.with(|c| c.borrow().as_ref().map(|r| r.toggle_msg).unwrap_or(0));
    if toggle_msg != 0 && msg == toggle_msg {
        toggle_panel_safe();
        return LRESULT(0);
    }

    match msg {
        WM_USAGE_UPDATED => {
            let snap = PENDING_USAGE.lock().ok().and_then(|mut s| s.take());
            let redraw = RT.with(|c| {
                let mut guard = c.borrow_mut();
                let rt = guard.as_mut()?;
                rt.state.usage_loading = false;
                if let Some(s) = snap {
                    rt.state.usage = Some(s);
                    rt.state.recompute_layout();
                    return Some((rt.state.panel_visible, rt.state.config.general.edge_button == EdgePosition::Island, rt.edge_hwnd));
                }
                None
            });
            if let Some((panel_vis, is_island, edge_hwnd)) = redraw {
                if panel_vis {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                if is_island {
                    position_edge_safe();
                } else {
                    let _ = InvalidateRect(edge_hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            if wparam.0 as i32 == HOTKEY_ID {
                toggle_panel_safe();
            }
            LRESULT(0)
        }
        WM_TRAYICON => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            match ev {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK_MSG => toggle_panel_safe(),
                WM_RBUTTONUP => show_tray_menu(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            let active = (wparam.0 & 0xFFFF) != 0;
            if !active {
                let should_hide = RT.with(|c| {
                    c.borrow()
                        .as_ref()
                        .map(|rt| rt.state.panel_visible && !rt.state.menu_open)
                        .unwrap_or(false)
                });
                if should_hide {
                    hide_panel_safe();
                }
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            position_edge_safe();
            let visible = RT.with(|c| c.borrow().as_ref().map(|r| r.state.panel_visible).unwrap_or(false));
            if visible {
                show_panel_safe();
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            if wparam.0 == SPI_SETWORKAREA_ID {
                position_edge_safe();
                let visible = RT.with(|c| c.borrow().as_ref().map(|r| r.state.panel_visible).unwrap_or(false));
                if visible {
                    show_panel_safe();
                }
            }
            LRESULT(0)
        }
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                let panel = RT.with(|c| c.borrow().as_ref().map(|r| r.panel_hwnd)).unwrap_or(hwnd);
                let _ = UnregisterHotKey(panel, HOTKEY_ID);
                remove_tray_icon(panel);
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let visible = RT.with(|c| {
                if let Some(rt) = c.borrow_mut().as_mut() {
                    rt.state.dpi_scale = get_dpi_scale(hwnd);
                    rt.state.panel_visible
                } else {
                    false
                }
            });
            if visible {
                show_panel_safe();
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rect = RECT::default();
            let _ = GetClientRect(hwnd, &mut rect);
            let w = rect.right - rect.left;
            let h = rect.bottom - rect.top;
            RT.with(|c| {
                if let Some(rt) = c.borrow_mut().as_mut() {
                    rt.renderer.render_panel(hdc, w, h, &rt.state);
                }
            });
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut tme);
            let px = loword_i16(lparam.0) as f32;
            let py = hiword_i16(lparam.0) as f32;
            let changed = RT.with(|c| {
                let mut guard = c.borrow_mut();
                let rt = guard.as_mut()?;
                let scale = rt.state.dpi_scale.max(0.5);
                let hit = rt.state.hit_test(px / scale, py / scale);
                if hit != rt.state.hover {
                    rt.state.hover = hit;
                    Some(hit)
                } else {
                    None
                }
            });
            if let Some(hit) = changed {
                let cursor_id = match hit {
                    HitTarget::None | HitTarget::SearchBox => IDC_ARROW,
                    _ => IDC_HAND,
                };
                if let Ok(cur) = LoadCursorW(None, cursor_id) {
                    SetCursor(cur);
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            let changed = RT.with(|c| {
                let mut guard = c.borrow_mut();
                let rt = guard.as_mut()?;
                if rt.state.hover != HitTarget::None {
                    rt.state.hover = HitTarget::None;
                    rt.state.pressed = HitTarget::None;
                    Some(())
                } else {
                    None
                }
            });
            if changed.is_some() {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let px = loword_i16(lparam.0) as f32;
            let py = hiword_i16(lparam.0) as f32;
            RT.with(|c| {
                if let Some(rt) = c.borrow_mut().as_mut() {
                    let scale = rt.state.dpi_scale.max(0.5);
                    rt.state.pressed = rt.state.hit_test(px / scale, py / scale);
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let px = loword_i16(lparam.0) as f32;
            let py = hiword_i16(lparam.0) as f32;

            enum Action {
                None,
                Repaint,
                Hide,
                Reload,
                EditConfig(std::path::PathBuf),
                Launch(ItemConfig),
                Terminal(String),
                Lock,
                Check(Check),
            }

            let action = RT.with(|c| {
                let mut guard = c.borrow_mut();
                let Some(rt) = guard.as_mut() else {
                    return Action::None;
                };
                let scale = rt.state.dpi_scale.max(0.5);
                let hit = rt.state.hit_test(px / scale, py / scale);
                let was_pressed = rt.state.pressed;
                rt.state.pressed = HitTarget::None;
                if hit != was_pressed {
                    return Action::Repaint;
                }
                match hit {
                    HitTarget::Nav(idx) => {
                        rt.state.set_page(idx);
                        Action::Repaint
                    }
                    HitTarget::Card(idx) => rt
                        .state
                        .displayed_items
                        .get(idx)
                        .cloned()
                        .map(Action::Launch)
                        .unwrap_or(Action::Repaint),
                    HitTarget::UsageCard(idx) => rt
                        .state
                        .usage
                        .as_ref()
                        .and_then(|u| u.accounts.get(idx))
                        .map(|a| Action::Check(Check::One(a.label.clone())))
                        .unwrap_or(Action::Repaint),
                    HitTarget::ClearSearch => {
                        rt.state.search_query.clear();
                        rt.state.rebuild_displayed();
                        Action::Repaint
                    }
                    HitTarget::HeaderBtn(HeaderButton::Close) => Action::Hide,
                    HitTarget::HeaderBtn(HeaderButton::Reload) => Action::Reload,
                    HitTarget::HeaderBtn(HeaderButton::Config) => {
                        Action::EditConfig(rt.state.config_path.clone())
                    }
                    HitTarget::FooterBtn(FooterButton::Files) => {
                        Action::Launch(make_system_item("builtin:explorer"))
                    }
                    HitTarget::FooterBtn(FooterButton::Terminal) => {
                        Action::Terminal(rt.state.config.general.terminal.clone())
                    }
                    HitTarget::FooterBtn(FooterButton::Settings) => {
                        Action::Launch(make_system_item("builtin:settings"))
                    }
                    HitTarget::FooterBtn(FooterButton::Lock) => Action::Lock,
                    _ => Action::Repaint,
                }
            });

            match action {
                Action::None => {}
                Action::Repaint => {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                Action::Hide => hide_panel_safe(),
                Action::Reload => reload_config_safe(true),
                Action::EditConfig(p) => {
                    let _ = open_in_editor(hwnd, &p);
                }
                Action::Launch(item) => launch_item_safe(&item),
                Action::Check(check) => spawn_usage_fetch(check),
                Action::Terminal(pref) => {
                    let _ = launch_terminal(hwnd, &pref, "", "");
                    hide_panel_safe();
                }
                Action::Lock => {
                    hide_panel_safe();
                    let _ = launch_item(hwnd, &make_system_item("builtin:lock"), "pwsh");
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let px = loword_i16(lparam.0) as f32;
            let py = hiword_i16(lparam.0) as f32;
            enum RightHit {
                Tile(usize),
                Usage(usize),
            }
            let hit = RT.with(|c| {
                let guard = c.borrow();
                let rt = guard.as_ref()?;
                let scale = rt.state.dpi_scale.max(0.5);
                match rt.state.hit_test(px / scale, py / scale) {
                    HitTarget::Card(idx) => Some(RightHit::Tile(idx)),
                    HitTarget::UsageCard(idx) => Some(RightHit::Usage(idx)),
                    _ => None,
                }
            });
            match hit {
                Some(RightHit::Tile(idx)) => show_tile_context_menu(hwnd, idx),
                Some(RightHit::Usage(idx)) => show_usage_context_menu(hwnd, idx),
                None => {}
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = hiword_i16(wparam.0 as isize) as f32;
            let changed = RT.with(|c| {
                let mut guard = c.borrow_mut();
                let rt = guard.as_mut()?;
                if rt.state.layout.max_scroll > 0.0 {
                    rt.state.scroll_y = (rt.state.scroll_y - delta * 0.45)
                        .clamp(0.0, rt.state.layout.max_scroll);
                    Some(())
                } else {
                    None
                }
            });
            if changed.is_some() {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let ctrl_down = GetKeyState(VK_CONTROL.0 as i32) < 0;
            let shift_down = GetKeyState(VK_SHIFT.0 as i32) < 0;

            enum KeyAction {
                None,
                Repaint,
                Hide,
                Launch(ItemConfig),
            }

            let action = RT.with(|c| {
                let mut guard = c.borrow_mut();
                let Some(rt) = guard.as_mut() else {
                    return KeyAction::None;
                };
                if ctrl_down && (b'1' as u16..=b'9' as u16).contains(&vk) {
                    rt.state.set_page((vk - b'1' as u16) as usize);
                    return KeyAction::Repaint;
                }
                if ctrl_down && vk == VK_BACK.0 {
                    rt.state.search_query.clear();
                    rt.state.rebuild_displayed();
                    return KeyAction::Repaint;
                }
                match vk {
                    x if x == VK_ESCAPE.0 => {
                        if !rt.state.search_query.is_empty() {
                            rt.state.search_query.clear();
                            rt.state.rebuild_displayed();
                            KeyAction::Repaint
                        } else {
                            KeyAction::Hide
                        }
                    }
                    x if x == VK_RETURN.0 => rt
                        .state
                        .selected_card
                        .and_then(|idx| rt.state.displayed_items.get(idx).cloned())
                        .map(KeyAction::Launch)
                        .unwrap_or(KeyAction::None),
                    x if x == VK_TAB.0 => {
                        let len = rt.state.pages.len();
                        if len > 0 {
                            let next = if shift_down {
                                (rt.state.active_page + len - 1) % len
                            } else {
                                (rt.state.active_page + 1) % len
                            };
                            rt.state.set_page(next);
                            KeyAction::Repaint
                        } else {
                            KeyAction::None
                        }
                    }
                    x if x == VK_LEFT.0 => {
                        rt.state.move_selection(-1, 0);
                        KeyAction::Repaint
                    }
                    x if x == VK_RIGHT.0 => {
                        rt.state.move_selection(1, 0);
                        KeyAction::Repaint
                    }
                    x if x == VK_UP.0 => {
                        rt.state.move_selection(0, -1);
                        KeyAction::Repaint
                    }
                    x if x == VK_DOWN.0 => {
                        rt.state.move_selection(0, 1);
                        KeyAction::Repaint
                    }
                    x if x == VK_PRIOR.0 => {
                        rt.state.scroll_y = (rt.state.scroll_y - 260.0).max(0.0);
                        KeyAction::Repaint
                    }
                    x if x == VK_NEXT.0 => {
                        rt.state.scroll_y =
                            (rt.state.scroll_y + 260.0).min(rt.state.layout.max_scroll);
                        KeyAction::Repaint
                    }
                    _ => KeyAction::None,
                }
            });

            match action {
                KeyAction::None => {}
                KeyAction::Repaint => {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                KeyAction::Hide => hide_panel_safe(),
                KeyAction::Launch(item) => launch_item_safe(&item),
            }
            LRESULT(0)
        }
        WM_CHAR => {
            if GetKeyState(VK_CONTROL.0 as i32) < 0 {
                return LRESULT(0);
            }
            let code = wparam.0 as u32;
            let changed = RT.with(|c| {
                let mut guard = c.borrow_mut();
                let rt = guard.as_mut()?;
                if code == 8 {
                    if !rt.state.search_query.is_empty() {
                        rt.state.search_query.pop();
                        rt.state.rebuild_displayed();
                        return Some(());
                    }
                } else if code >= 32 && code != 127 {
                    if let Some(ch) = char::from_u32(code) {
                        rt.state.search_query.push(ch);
                        rt.state.rebuild_displayed();
                        return Some(());
                    }
                }
                None
            });
            if changed.is_some() {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            hide_panel_safe();
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
            remove_tray_icon(hwnd);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn edge_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rect = RECT::default();
            let _ = GetClientRect(hwnd, &mut rect);
            let w = rect.right - rect.left;
            let h = rect.bottom - rect.top;
            RT.with(|c| {
                if let Some(rt) = c.borrow_mut().as_mut() {
                    if rt.state.config.general.edge_button != EdgePosition::Island {
                        rt.renderer.render_edge_button(hdc, w, h, &rt.state);
                    }
                }
            });
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut tme);

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY);
            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let usable_h = if GetMonitorInfoW(mon, &mut mi).as_bool() {
                (mi.rcWork.bottom - mi.rcWork.top) as f32
            } else {
                0.0
            };

            let placement = RT.with(|c| {
                let mut guard = c.borrow_mut();
                let rt = guard.as_mut()?;
                if rt.state.edge_dragging && rt.state.config.general.edge_button != EdgePosition::Island {
                    let dy = pt.y - rt.state.edge_drag_start_y;
                    if dy.abs() > 5 {
                        rt.state.edge_drag_moved = true;
                    }
                    if rt.state.edge_drag_moved && usable_h > 100.0 {
                        rt.state.config.general.edge_y_ratio =
                            (rt.state.edge_drag_orig_ratio + (dy as f32) / usable_h)
                                .clamp(0.0, 1.0);
                        return Some(compute_edge_placement(rt));
                    }
                } else if !rt.state.edge_hovered {
                    rt.state.edge_hovered = true;
                    return Some(compute_edge_placement(rt));
                }
                None
            });

            if let Some(p) = placement {
                apply_edge_placement(p);
            }
            if let Ok(cur) = LoadCursorW(None, IDC_HAND) {
                SetCursor(cur);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            let placement = RT.with(|c| {
                let mut guard = c.borrow_mut();
                let rt = guard.as_mut()?;
                if !rt.state.edge_dragging && rt.state.edge_hovered {
                    rt.state.edge_hovered = false;
                    return Some(compute_edge_placement(rt));
                }
                None
            });
            if let Some(p) = placement {
                apply_edge_placement(p);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            RT.with(|c| {
                if let Some(rt) = c.borrow_mut().as_mut() {
                    rt.state.edge_dragging = true;
                    rt.state.edge_drag_moved = false;
                    rt.state.edge_drag_start_y = pt.y;
                    rt.state.edge_drag_orig_ratio = rt.state.config.general.edge_y_ratio;
                }
            });
            let _ = SetCapture(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            let should_toggle = RT.with(|c| {
                let mut guard = c.borrow_mut();
                let rt = guard.as_mut()?;
                let was_dragging = rt.state.edge_dragging;
                let moved = rt.state.edge_drag_moved;
                rt.state.edge_dragging = false;
                rt.state.edge_drag_moved = false;
                if was_dragging && moved {
                    let _ = save_config(&rt.state.config_path, &rt.state.config);
                    return Some(false);
                }
                Some(was_dragging)
            });
            if should_toggle == Some(true) {
                toggle_panel_safe();
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            show_edge_context_menu(hwnd);
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            position_edge_safe();
            let visible = RT.with(|c| c.borrow().as_ref().map(|r| r.state.panel_visible).unwrap_or(false));
            if visible {
                show_panel_safe();
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            if wparam.0 == SPI_SETWORKAREA_ID {
                position_edge_safe();
                let visible = RT.with(|c| c.borrow().as_ref().map(|r| r.state.panel_visible).unwrap_or(false));
                if visible {
                    show_panel_safe();
                }
            }
            LRESULT(0)
        }
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                let panel = RT.with(|c| c.borrow().as_ref().map(|r| r.panel_hwnd)).unwrap_or(hwnd);
                let _ = UnregisterHotKey(panel, HOTKEY_ID);
                remove_tray_icon(panel);
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            position_edge_safe();
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        log_diagnostic(&format!("PANIC: {info}"));
    }));
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let toggle_msg = RegisterWindowMessageW(w!("LaunchDeck_Toggle_Msg"));

        let _mutex = CreateMutexW(None, false, w!("Local\\LaunchDeck_SingleInstance_Mutex"));
        if windows::Win32::Foundation::GetLastError().0 == 183 {
            if let Ok(existing) = FindWindowW(w!("LaunchDeckPanelClass"), None) {
                if !existing.is_invalid() {
                    let _ = PostMessageW(existing, toggle_msg, WPARAM(0), LPARAM(0));
                }
            }
            return;
        }

        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let hinstance: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let app_icon = create_app_hicon();

        let panel_class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(panel_wnd_proc),
            hInstance: hinstance,
            hIcon: app_icon.unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("LaunchDeckPanelClass"),
            ..Default::default()
        };
        RegisterClassExW(&panel_class);

        let edge_class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(edge_wnd_proc),
            hInstance: hinstance,
            hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
            lpszClassName: w!("LaunchDeckEdgeClass"),
            ..Default::default()
        };
        RegisterClassExW(&edge_class);

        let (config_path, cfg, err) = load_or_create_config_path(resolve_config_path());
        if let Some(ref e) = err {
            log_diagnostic(e);
        }
        let theme = Theme::from_name(&cfg.general.theme);

        let Ok(renderer) = Renderer::new() else {
            log_diagnostic("Renderer::new() failed");
            CoUninitialize();
            return;
        };

        let Ok(panel_hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("LaunchDeckPanelClass"),
            w!("LaunchDeck"),
            WS_POPUP,
            0,
            0,
            920,
            640,
            None,
            None,
            hinstance,
            None,
        ) else {
            CoUninitialize();
            return;
        };

        let Ok(edge_hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("LaunchDeckEdgeClass"),
            w!("LaunchDeck Dock"),
            WS_POPUP,
            0,
            0,
            16,
            104,
            None,
            None,
            hinstance,
            None,
        ) else {
            let _ = DestroyWindow(panel_hwnd);
            CoUninitialize();
            return;
        };

        apply_dwm_chrome(panel_hwnd, &theme);
        if cfg.general.edge_button != EdgePosition::Island {
            apply_dwm_chrome(edge_hwnd, &theme);
        }

        let mut state = AppState::new(config_path, cfg, err);
        if let Some(dir) = state.config_path.parent() {
            state.usage = load_cached_snapshot(&state.config.monitor, dir);
            state.recompute_layout();
        }
        state.autostart_enabled = is_autostart_enabled();
        let hk = register_configured_hotkey(panel_hwnd, &state.config.general.hotkey.clone());
        if hk.is_empty() {
            log_diagnostic("RegisterHotKey failed on all candidates; continuing with Island/tray");
        }
        state.active_hotkey_label = hk.clone();

        let tip = if hk.is_empty() {
            "LaunchDeck".to_string()
        } else {
            format!("LaunchDeck ({hk})")
        };
        register_tray_icon(panel_hwnd, app_icon, &tip, false);

        RT.with(|c| {
            *c.borrow_mut() = Some(Runtime {
                state,
                renderer,
                panel_hwnd,
                edge_hwnd,
                app_icon,
                toggle_msg,
            });
        });

        // Show edge dock / Dynamic Island and (unless --hidden) the panel strictly outside RT borrow!
        position_edge_safe();
        let start_hidden = std::env::args().any(|a| a == "--hidden" || a == "--minimized");
        if !start_hidden {
            show_panel_safe();
        } else {
            spawn_usage_fetch(Check::Passive);
        }

        // Event-driven foreground hook (0% idle CPU, no polling): auto-hides Island during fullscreen.
        let fg_hook = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            0,
            win_event_proc,
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );

        // Pure blocking event-driven Win32 loop: 0.00% idle CPU, zero timers, zero polling threads.
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if fg_hook != 0 {
            let _ = UnhookWinEvent(fg_hook);
        }

        let cleanup = RT.with(|c| c.borrow_mut().take());
        if let Some(rt) = cleanup {
            if let Some(ic) = rt.app_icon {
                let _ = DestroyIcon(ic);
            }
            let _ = DestroyWindow(rt.edge_hwnd);
            let _ = DestroyWindow(rt.panel_hwnd);
        }

        CoUninitialize();
    }
}
