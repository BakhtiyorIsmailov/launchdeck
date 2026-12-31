#![windows_subsystem = "windows"]

mod archive;
mod catalog;
mod clipboard;
mod collect;
mod commands;
mod config;
mod icons;
mod json;
mod launcher;
mod media;
mod news;
mod notify;
mod reminders;
mod renderer;
mod sessions;
mod shelf;
mod sqlite;
mod theme;
mod timer;
mod ui;
mod usage;
mod weather;
mod win_edge;
mod win_menus;
mod win_panel;
mod win_quick;
mod win_shell;

pub use crate::win_shell::log_diagnostic;

use crate::collect::{collect, load_cached_snapshot, Check};
use crate::config::{load_or_create_config_path, resolve_config_path, EdgePosition};
use crate::icons::create_app_hicon;
use crate::news::{fetch_news, load_news_cache, NewsData};
use crate::renderer::Renderer;
use crate::theme::Theme;
use crate::ui::AppState;
use crate::usage::UsageSnapshot;
use crate::weather::{fetch_weather, load_weather_cache, WeatherData};
use crate::win_edge::{
    edge_wnd_proc, position_edge_safe, refresh_media_safe, sync_clock_timer, sync_reminder_timer,
};
use crate::win_panel::{panel_wnd_proc, show_panel_safe};
use crate::win_shell::{
    apply_dwm_chrome, is_autostart_enabled, register_configured_hotkey, register_tray_icon,
    win_event_proc, SetWinEventHook, UnhookWinEvent, EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_MOVESIZEEND, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_NEWS_UPDATED,
    WM_USAGE_UPDATED, WM_WEATHER_UPDATED,
};
use std::cell::RefCell;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
use windows::core::w;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Shell::DragAcceptFiles;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyIcon, DestroyWindow, DispatchMessageW, FindWindowW, GetMessageW,
    LoadCursorW, PostMessageW, RegisterClassExW, RegisterWindowMessageW, TranslateMessage, HICON,
    IDC_ARROW, IDC_HAND, MSG, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};

pub struct Runtime {
    pub state: AppState,
    pub renderer: Renderer,
    pub panel_hwnd: HWND,
    pub edge_hwnd: HWND,
    pub app_icon: Option<HICON>,
}

pub static PENDING_USAGE: Mutex<Option<UsageSnapshot>> = Mutex::new(None);
pub static PENDING_WEATHER: Mutex<Option<WeatherData>> = Mutex::new(None);
pub static PENDING_NEWS: Mutex<Option<NewsData>> = Mutex::new(None);
pub static TOGGLE_MSG_ID: AtomicU32 = AtomicU32::new(0);

thread_local! {
    pub static RT: RefCell<Option<Runtime>> = const { RefCell::new(None) };
}

static COLLECTING: AtomicBool = AtomicBool::new(false);
static WEATHER_FETCHING: AtomicBool = AtomicBool::new(false);
static NEWS_FETCHING: AtomicBool = AtomicBool::new(false);

/// Fetches RSS/Atom headlines on a short-lived worker thread (only when `show_news == true`).
pub fn spawn_news_fetch(force: bool) {
    let job = RT.with(|c| {
        let mut guard = c.borrow_mut();
        let rt = guard.as_mut()?;
        if !rt.state.config.general.show_news {
            return None;
        }
        let g = &rt.state.config.general;
        let max_age = g.news_refresh_mins.clamp(5, 180);
        if !force
            && rt
                .state
                .news
                .as_ref()
                .is_some_and(|n| n.is_fresh_for(&g.news_feed_url, max_age))
        {
            return None;
        }
        if NEWS_FETCHING.swap(true, Ordering::SeqCst) {
            return None;
        }
        rt.state.news_loading = true;
        let dir = rt.state.config_path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        Some((rt.panel_hwnd.0 as isize, dir, g.news_feed_url.clone(), max_age))
    });
    let Some((hwnd_raw, dir, feed, max_age)) = job else {
        return;
    };
    let _ = std::thread::spawn(move || {
        if let Some(n) = fetch_news(&dir, &feed, force, max_age) {
            if let Ok(mut slot) = PENDING_NEWS.lock() {
                *slot = Some(n);
            }
            unsafe {
                let _ = PostMessageW(
                    HWND(hwnd_raw as *mut _),
                    WM_NEWS_UPDATED,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
        NEWS_FETCHING.store(false, Ordering::SeqCst);
    });
}

/// Fetches Open-Meteo weather on a short-lived worker thread (only when `show_weather == true`).
pub fn spawn_weather_fetch(force: bool) {
    let job = RT.with(|c| {
        let mut guard = c.borrow_mut();
        let rt = guard.as_mut()?;
        if !rt.state.config.general.show_weather {
            return None;
        }
        let g = &rt.state.config.general;
        let fahr = g.weather_unit == "fahrenheit";
        if !force
            && rt.state.weather.as_ref().is_some_and(|w| {
                w.is_fresh_for(&g.weather_city, g.weather_lat, g.weather_lon, fahr, g.weather_refresh_mins)
            })
        {
            return None;
        }
        if WEATHER_FETCHING.swap(true, Ordering::SeqCst) {
            return None;
        }
        rt.state.weather_loading = true;
        let dir = rt.state.config_path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        Some((
            rt.panel_hwnd.0 as isize,
            dir,
            g.weather_city.clone(),
            g.weather_lat,
            g.weather_lon,
            fahr,
            g.weather_refresh_mins,
        ))
    });
    let Some((hwnd_raw, dir, city, lat, lon, fahr, max_age)) = job else {
        return;
    };
    let _ = std::thread::spawn(move || {
        let res = fetch_weather(&dir, &city, lat, lon, fahr, force, max_age);
        if let Some(w) = res {
            if let Ok(mut slot) = PENDING_WEATHER.lock() {
                *slot = Some(w);
            }
            unsafe {
                let _ = PostMessageW(
                    HWND(hwnd_raw as *mut _),
                    WM_WEATHER_UPDATED,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
        WEATHER_FETCHING.store(false, Ordering::SeqCst);
    });
}

/// Refreshes usage on a worker thread; does nothing while one is already running.
pub fn spawn_usage_fetch(check: Check) {
    let job = RT.with(|c| {
        let mut guard = c.borrow_mut();
        let rt = guard.as_mut()?;
        if COLLECTING.swap(true, Ordering::SeqCst) {
            return None;
        }
        rt.state.usage_loading = true;
        let dir = rt.state.config_path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        Some((
            rt.panel_hwnd.0 as isize,
            rt.state.config.monitor.clone(),
            rt.state.config.archive.clone(),
            dir,
        ))
    });
    let Some((hwnd_raw, monitor, archive_cfg, dir)) = job else {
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
        if crate::archive::is_due(&archive_cfg, false) {
            let _ = crate::archive::run_archive_now(&monitor, &archive_cfg, &dir);
        }
    });
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        log_diagnostic(&format!("PANIC: {info}"));
    }));
    if std::env::args().any(|a| a == "--archive-now") {
        let config_path = resolve_config_path();
        let (config_path, cfg, _err) = load_or_create_config_path(config_path);
        let dir = config_path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        let stats = crate::archive::run_archive_now(&cfg.monitor, &cfg.archive, &dir);
        log_diagnostic(&format!(
            "archive-now: files={} skipped={} quota+={} daily={} hourly={} sessions={} compressed={} pruned={} cancelled={}",
            stats.files_archived,
            stats.files_skipped,
            stats.quota_appended,
            stats.daily_rows,
            stats.hourly_rows,
            stats.session_rows,
            stats.months_compressed,
            stats.pruned_items,
            stats.cancelled
        ));
        return;
    }
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let toggle_msg = RegisterWindowMessageW(w!("LaunchDeck_Toggle_Msg"));
        TOGGLE_MSG_ID.store(toggle_msg, Ordering::Relaxed);

        let _instance_mutex = CreateMutexW(None, false, w!("Local\\LaunchDeck_SingleInstance_Mutex"));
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

        // Enable drag-and-drop File Shelf on both Island and Panel.
        DragAcceptFiles(edge_hwnd, true);
        DragAcceptFiles(panel_hwnd, true);

        apply_dwm_chrome(panel_hwnd, &theme);
        if cfg.general.edge_button != EdgePosition::Island {
            apply_dwm_chrome(edge_hwnd, &theme);
        }

        let mut state = AppState::new(config_path, cfg, err);
        if let Some(dir) = state.config_path.parent() {
            state.usage = load_cached_snapshot(&state.config.monitor, dir);
            state.weather = load_weather_cache(dir);
            state.news = load_news_cache(dir);
            state.recompute_layout();
        }
        state
            .clipboard
            .sync_listener(panel_hwnd, state.config.general.clipboard_history);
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
            });
        });

        sync_clock_timer();
        sync_reminder_timer();
        refresh_media_safe();
        position_edge_safe();
        crate::win_quick::init_quick_windows(hinstance);
        {
            let (hwnd_raw, accounts, enabled) = RT.with(|c| {
                let guard = c.borrow();
                let rt = guard.as_ref().unwrap();
                (
                    rt.panel_hwnd.0 as isize,
                    rt.state.config.monitor.accounts.clone(),
                    rt.state.config.general.notify_on_finish,
                )
            });
            crate::notify::set_notify_enabled(enabled);
            crate::notify::start_ai_watcher(hwnd_raw, accounts);
            crate::archive::set_notify_hwnd(hwnd_raw);
            let arch_warm = RT.with(|c| {
                let guard = c.borrow();
                let rt = guard.as_ref()?;
                let dir = rt.state.config_path.parent()?;
                Some(crate::archive::resolve_archive_dir(&rt.state.config.archive, dir))
            });
            if let Some(ad) = arch_warm {
                crate::archive::warm_archive_size_async(ad);
            }
        }
        let start_hidden = std::env::args().any(|a| a == "--hidden" || a == "--minimized");
        if !start_hidden {
            show_panel_safe();
        } else {
            spawn_usage_fetch(Check::Passive);
            spawn_weather_fetch(false);
            spawn_news_fetch(false);
        }

        // Event-driven fullscreen hooks (0.00% idle CPU): foreground switches + window move/size end.
        // Avoids EVENT_OBJECT_LOCATIONCHANGE which fires on every cursor/animation across the OS.
        let fg_hook = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            0,
            win_event_proc,
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        let mv_hook = SetWinEventHook(
            EVENT_SYSTEM_MOVESIZEEND,
            EVENT_SYSTEM_MOVESIZEEND,
            0,
            win_event_proc,
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if !crate::win_quick::handle_quick_msg(&msg) {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        if fg_hook != 0 {
            let _ = UnhookWinEvent(fg_hook);
        }
        if mv_hook != 0 {
            let _ = UnhookWinEvent(mv_hook);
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
