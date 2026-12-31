//! Main panel window proc, show/hide/toggle/reload lifecycle, command-prefix launch dispatch, clipboard & drop support.
use crate::collect::Check;
use crate::commands::terminate_process;
use crate::config::{load_or_create_config, save_config, EdgePosition, ItemConfig, ItemKind};
use crate::launcher::{
    copy_text_to_clipboard, launch_item, launch_terminal, open_in_editor, open_web_search,
};
use crate::media::{media_next, media_play_pause, media_prev};
use crate::shelf::{extract_drop_paths, open_shelf_path};
use crate::theme::{Theme, THEME_NAMES};
use crate::ui::{DragTile, FooterButton, HeaderButton, HitTarget};
use crate::win_edge::{
    apply_edge_placement, compute_edge_placement, position_edge_safe, refresh_media_safe,
    start_pomo_timer_safe, stop_pomo_timer_safe, sync_clock_timer, sync_reminder_timer,
    toggle_pomo_timer_safe,
};
use crate::win_menus::{
    show_page_bg_context_menu, show_tile_context_menu, show_tray_menu, show_usage_context_menu,
};
use crate::win_shell::{
    apply_dwm_chrome, get_monitor_dpi_scale, handle_display_change, handle_session_end,
    monitor_count, register_configured_hotkey, register_tray_icon, remove_tray_icon,
    resolve_monitor_work_area, show_tray_notification, trim_working_set, HOTKEY_ID,
    NIN_BALLOONUSERCLICK, SPI_SETWORKAREA_ID, WM_AI_FINISHED, WM_ARCHIVE_UPDATED,
    WM_CAPTURECHANGED_MSG,
    WM_CLIPBOARDUPDATE_MSG, WM_DROPFILES_MSG, WM_LBUTTONDBLCLK_MSG, WM_MOUSELEAVE_MSG,
    WM_NEWS_UPDATED, WM_TRAYICON, WM_USAGE_UPDATED, WM_WEATHER_UPDATED,
};
use crate::{
    spawn_news_fetch, spawn_usage_fetch, spawn_weather_fetch, PENDING_NEWS, PENDING_USAGE,
    PENDING_WEATHER, RT,
};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, UnregisterHotKey, TME_LEAVE,
    TRACKMOUSEEVENT, VK_BACK, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_NEXT, VK_PRIOR,
    VK_RETURN, VK_RIGHT, VK_SHIFT, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GetClientRect, GetCursorPos, LoadCursorW, PostQuitMessage, SetCursor,
    SetForegroundWindow, SetWindowPos, ShowWindow, HWND_TOPMOST, IDC_ARROW, IDC_HAND,
    IDC_SIZEALL, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, WM_ACTIVATE, WM_CHAR, WM_CLOSE, WM_DESTROY,
    WM_DISPLAYCHANGE, WM_DPICHANGED, WM_ENDSESSION, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_QUERYENDSESSION, WM_RBUTTONUP,
    WM_SETTINGCHANGE,
};

#[derive(Clone, Copy)]
struct PanelPlacement {
    panel_hwnd: HWND,
    x: i32,
    y: i32,
    px_w: i32,
    px_h: i32,
    theme: Theme,
}

fn loword_i16(lp: isize) -> i16 {
    (lp & 0xFFFF) as u16 as i16
}

fn hiword_i16(lp: isize) -> i16 {
    ((lp >> 16) & 0xFFFF) as u16 as i16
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

pub fn show_panel_safe() {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    let placement: Option<PanelPlacement> = RT.with(|c| {
        let mut guard = c.borrow_mut();
        let rt = guard.as_mut()?;
        let anchor = rt.state.config.general.panel_anchor.trim().to_ascii_lowercase();
        let on_edge_mon = rt.state.config.general.edge_button != EdgePosition::Hidden;
        let (target_mon, work) = if on_edge_mon {
            resolve_monitor_work_area(&rt.state.config.general.island_monitor, None)
        } else {
            resolve_monitor_work_area("primary", Some(pt))
        };
        let scale = get_monitor_dpi_scale(target_mon).max(0.5);
        rt.state.dpi_scale = scale;
        rt.state.recompute_layout();
        rt.state.last_panel_dims = (rt.state.layout.width, rt.state.layout.height);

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
        rt.state.island_morph = 0.0;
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
        crate::win_quick::position_quick_safe();
    }
    refresh_media_safe();
    spawn_usage_fetch(Check::Passive);
    spawn_weather_fetch(false);
    spawn_news_fetch(false);
}

pub fn hide_panel_safe() {
    let info = RT.with(|c| {
        let mut guard = c.borrow_mut();
        let rt = guard.as_mut()?;
        rt.state.panel_visible = false;
        rt.state.last_panel_hide = Some(Instant::now());
        rt.state.hover = HitTarget::None;
        rt.state.pressed = HitTarget::None;
        rt.state.search_query.clear();
        rt.state.rebuild_displayed();
        rt.renderer.release_surface();
        Some((rt.panel_hwnd, rt.state.config.general.trim_ram_on_hide))
    });

    if let Some((panel_hwnd, trim)) = info {
        unsafe {
            let _ = ShowWindow(panel_hwnd, SW_HIDE);
        }
        position_edge_safe();
        crate::win_quick::position_quick_safe();
        if trim {
            trim_working_set();
        }
    }
}

pub fn toggle_panel_safe() {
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

pub fn reload_config_safe(rescan: bool) {
    let info = RT.with(|c| {
        let mut guard = c.borrow_mut();
        let rt = guard.as_mut()?;
        let (cfg, err) = load_or_create_config(&rt.state.config_path);
        let prev_dims = rt.state.last_panel_dims;
        rt.renderer.icons.clear();
        rt.state.reload_from(cfg, err, rescan);
        crate::notify::set_notify_enabled(rt.state.config.general.notify_on_finish);
        rt.state
            .clipboard
            .sync_listener(rt.panel_hwnd, rt.state.config.general.clipboard_history);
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
        let resized = (rt.state.config.general.panel_width, rt.state.config.general.panel_height) != prev_dims;
        Some((rt.panel_hwnd, rt.edge_hwnd, theme, edge_p, rt.state.panel_visible, resized))
    });

    if let Some((panel_hwnd, edge_hwnd, theme, edge_p, panel_visible, resized)) = info {
        apply_dwm_chrome(panel_hwnd, &theme);
        if !edge_p.is_island {
            apply_dwm_chrome(edge_hwnd, &theme);
        }
        apply_edge_placement(edge_p);
        if panel_visible {
            if resized {
                show_panel_safe();
            } else {
                unsafe {
                    let _ = InvalidateRect(panel_hwnd, None, false);
                }
            }
        }
    }
    sync_clock_timer();
    sync_reminder_timer();
    refresh_media_safe();
    spawn_usage_fetch(Check::Passive);
    spawn_weather_fetch(false);
    spawn_news_fetch(false);
}

pub fn launch_item_safe(item: &ItemConfig) {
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

    if let Some(rest) = item.target.strip_prefix("action:") {
        if let Some(val) = rest.strip_prefix("copy:") {
            match copy_text_to_clipboard(hwnd, val) {
                Ok(()) => hide_panel_safe(),
                Err(e) => set_err(hwnd, e),
            }
            return;
        }
        if let Some(cmd) = rest.strip_prefix("term:") {
            match launch_terminal(hwnd, &pref, cmd, "") {
                Ok(()) => hide_panel_safe(),
                Err(e) => set_err(hwnd, e),
            }
            return;
        }
        if let Some(wq) = rest.strip_prefix("web:") {
            match open_web_search(hwnd, wq) {
                Ok(()) => hide_panel_safe(),
                Err(e) => set_err(hwnd, e),
            }
            return;
        }
        if let Some(arg) = rest.strip_prefix("timer:") {
            match arg {
                "toggle" => toggle_pomo_timer_safe(),
                "stop" => stop_pomo_timer_safe(),
                s => {
                    if let Ok(secs) = s.parse::<u64>() {
                        start_pomo_timer_safe(secs, "Focus".to_string());
                    }
                }
            }
            hide_panel_safe();
            return;
        }
        if let Some(pid_s) = rest.strip_prefix("kill:") {
            if let Ok(pid) = pid_s.parse::<u32>() {
                match terminate_process(pid) {
                    Ok(()) => {
                        RT.with(|c| {
                            if let Some(rt) = c.borrow_mut().as_mut() {
                                rt.state.status_error = None;
                                rt.state.rebuild_displayed();
                            }
                        });
                        unsafe {
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                    Err(e) => set_err(hwnd, e),
                }
            }
            return;
        }
        if let Some(url) = rest.strip_prefix("url:") {
            if url.starts_with("https://") || url.starts_with("http://") {
                match crate::launcher::open_url_safe(hwnd, url) {
                    Ok(()) => hide_panel_safe(),
                    Err(e) => set_err(hwnd, e),
                }
            }
            return;
        }
        if let Some(op) = rest.strip_prefix("rem:") {
            if let Some(prefix) = op.strip_prefix("prompt:") {
                RT.with(|c| {
                    if let Some(rt) = c.borrow_mut().as_mut() {
                        rt.state.search_query = prefix.to_string();
                        rt.state.rebuild_displayed();
                    }
                });
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return;
            }
            if let Some(id_s) = op.strip_prefix("copy:") {
                let text_opt = RT.with(|c| {
                    let id = id_s.parse::<u64>().ok()?;
                    c.borrow().as_ref()?.state.reminders.get_text(id)
                });
                if let Some(txt) = text_opt {
                    match copy_text_to_clipboard(hwnd, &txt) {
                        Ok(()) => hide_panel_safe(),
                        Err(e) => set_err(hwnd, e),
                    }
                }
                return;
            }
            RT.with(|c| {
                if let Some(rt) = c.borrow_mut().as_mut() {
                    let offset_secs = (rt.state.config.monitor.utc_offset_hours * 3600.0) as i64;
                    let changed = if let Some(text) = op.strip_prefix("add:") {
                        let added = rt.state.reminders.add_from_input(text, offset_secs).is_some();
                        if added {
                            rt.state.search_query = "rem".to_string();
                        }
                        added
                    } else if let Some(text) = op.strip_prefix("add-todo:") {
                        let added = rt
                            .state
                            .reminders
                            .add_typed(crate::reminders::EntryKind::Todo, text, offset_secs)
                            .is_some();
                        if added {
                            rt.state.search_query = "todo".to_string();
                        }
                        added
                    } else if let Some(text) = op.strip_prefix("add-note:") {
                        let added = rt
                            .state
                            .reminders
                            .add_typed(crate::reminders::EntryKind::Note, text, offset_secs)
                            .is_some();
                        if added {
                            rt.state.search_query = "notes".to_string();
                        }
                        added
                    } else if let Some(id_s) = op.strip_prefix("toggle:") {
                        id_s.parse::<u64>()
                            .ok()
                            .is_some_and(|id| rt.state.reminders.toggle_done(id))
                    } else if let Some(id_s) = op.strip_prefix("del:") {
                        let removed = id_s
                            .parse::<u64>()
                            .ok()
                            .is_some_and(|id| rt.state.reminders.delete(id));
                        if removed {
                            rt.state.search_query.clear();
                        }
                        removed
                    } else if op == "clear" {
                        rt.state.reminders.clear_done()
                    } else if op == "clear:todo" {
                        rt.state.reminders.clear_done_kind(Some(crate::reminders::EntryKind::Todo))
                    } else if op == "clear:rem" {
                        rt.state.reminders.clear_done_kind(Some(crate::reminders::EntryKind::Reminder))
                    } else {
                        false
                    };
                    if changed {
                        if let Some(dir) = rt.state.config_path.parent() {
                            rt.state.reminders.save(dir);
                        }
                        rt.state.rebuild_pages();
                        rt.state.rebuild_displayed();
                    }
                }
            });
            sync_reminder_timer();
            position_edge_safe();
            crate::win_quick::position_quick_safe();
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
            return;
        }
        if let Some(idx_s) = rest.strip_prefix("session:") {
            if let Ok(idx) = idx_s.parse::<usize>() {
                open_session_agent(hwnd, idx, &pref);
            }
            return;
        }
        if let Some(idx_s) = rest.strip_prefix("clip:") {
            if let Ok(idx) = idx_s.parse::<usize>() {
                let text = RT.with(|c| {
                    c.borrow()
                        .as_ref()
                        .and_then(|r| r.state.clipboard.items.get(idx).map(|e| e.text.clone()))
                });
                if let Some(t) = text {
                    match copy_text_to_clipboard(hwnd, &t) {
                        Ok(()) => hide_panel_safe(),
                        Err(e) => set_err(hwnd, e),
                    }
                }
            }
            return;
        }
        if let Some(path) = rest.strip_prefix("shelf:") {
            match open_shelf_path(hwnd, path) {
                Ok(()) => hide_panel_safe(),
                Err(e) => set_err(hwnd, e),
            }
            return;
        }
        if let Some(op) = rest.strip_prefix("media:") {
            match op {
                "prev" => media_prev(),
                "next" => media_next(),
                _ => media_play_pause(),
            }
            std::thread::sleep(Duration::from_millis(250));
            refresh_media_safe();
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
            return;
        }
        if let Some(city) = rest.strip_prefix("city:") {
            RT.with(|c| {
                if let Some(rt) = c.borrow_mut().as_mut() {
                    rt.state.config.general.weather_city = city.trim().to_string();
                    rt.state.config.general.weather_lat = 0.0;
                    rt.state.config.general.weather_lon = 0.0;
                    rt.state.config.general.show_weather = true;
                    let _ = save_config(&rt.state.config_path, &rt.state.config);
                    rt.state.search_query.clear();
                    rt.state.rebuild_pages();
                    if let Some(idx) = rt.state.pages.iter().position(|p| p.id == "__settings__") {
                        rt.state.active_page = idx;
                    }
                    rt.state.rebuild_displayed();
                }
            });
            spawn_weather_fetch(true);
            position_edge_safe();
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
            return;
        }
        if let Some(page_id) = rest.strip_prefix("nav:") {
            RT.with(|c| {
                if let Some(rt) = c.borrow_mut().as_mut() {
                    if let Some(idx) = rt.state.pages.iter().position(|p| p.id == page_id) {
                        rt.state.set_page(idx);
                        if page_id == "__history__" {
                            if let Some(dir) = rt.state.config_path.parent() {
                                let ad = crate::archive::resolve_archive_dir(&rt.state.config.archive, dir);
                                let off = (rt.state.config.monitor.utc_offset_hours * 3600.0) as i64;
                                rt.state.analytics = Some(crate::archive::load_analytics(&ad, rt.state.history_period_days, off));
                                rt.state.recompute_layout();
                            }
                        }
                    }
                }
            });
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
            return;
        }
        if let Some(key) = rest.strip_prefix("cfg:") {
            if let Some(page_id) = key.strip_prefix("nav:") {
                RT.with(|c| {
                    if let Some(rt) = c.borrow_mut().as_mut() {
                        if let Some(idx) = rt.state.pages.iter().position(|p| p.id == page_id) {
                            rt.state.set_page(idx);
                            if page_id == "__history__" {
                                if let Some(dir) = rt.state.config_path.parent() {
                                    let ad = crate::archive::resolve_archive_dir(&rt.state.config.archive, dir);
                                    let off = (rt.state.config.monitor.utc_offset_hours * 3600.0) as i64;
                                    rt.state.analytics = Some(crate::archive::load_analytics(&ad, rt.state.history_period_days, off));
                                    rt.state.recompute_layout();
                                }
                            }
                        }
                    }
                });
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return;
            }
            if key == "edit_config" {
                let p = RT.with(|c| c.borrow().as_ref().map(|r| r.state.config_path.clone()));
                if let Some(path) = p {
                    let _ = open_in_editor(hwnd, &path);
                }
                return;
            }
            if key == "weather_refresh" {
                spawn_weather_fetch(true);
                return;
            }
            if key == "news_refresh" {
                spawn_news_fetch(true);
                return;
            }
            if key == "archive_now" {
                if crate::archive::is_running() {
                    crate::archive::request_cancel();
                } else {
                    let job = RT.with(|c| {
                        let guard = c.borrow();
                        let rt = guard.as_ref()?;
                        let dir = rt.state.config_path.parent()?.to_path_buf();
                        Some((rt.state.config.monitor.clone(), rt.state.config.archive.clone(), dir))
                    });
                    if let Some((mon, ac, dir)) = job {
                        crate::archive::spawn_archive(mon, ac, dir, true);
                    }
                }
                RT.with(|c| {
                    if let Some(rt) = c.borrow_mut().as_mut() {
                        rt.state.rebuild_pages();
                        rt.state.rebuild_displayed();
                    }
                });
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return;
            }
            if key == "archive_prune" {
                let job = RT.with(|c| {
                    let guard = c.borrow();
                    let rt = guard.as_ref()?;
                    let dir = rt.state.config_path.parent()?.to_path_buf();
                    Some((rt.state.config.monitor.clone(), rt.state.config.archive.clone(), dir))
                });
                if let Some((mon, ac, dir)) = job {
                    let _ = std::thread::spawn(move || {
                        let _ = crate::archive::run_prune_only(&mon, &ac, &dir);
                    });
                }
                return;
            }
            if key == "archive_open" {
                let path = RT.with(|c| {
                    let guard = c.borrow();
                    let rt = guard.as_ref()?;
                    let dir = rt.state.config_path.parent()?;
                    Some(crate::archive::resolve_archive_dir(&rt.state.config.archive, dir))
                });
                if let Some(p) = path {
                    let _ = std::fs::create_dir_all(&p);
                    let _ = open_shelf_path(hwnd, &p.to_string_lossy());
                }
                return;
            }
            let mut need_rescan = false;
            let mut need_weather = false;
            let mut need_news = false;
            let theme_opt = RT.with(|c| {
                let mut guard = c.borrow_mut();
                let rt = guard.as_mut()?;
                let arch_cfg = &mut rt.state.config.archive;
                if key == "archive_enabled" {
                    arch_cfg.enabled = !arch_cfg.enabled;
                    match save_config(&rt.state.config_path, &rt.state.config) {
                        Ok(()) => rt.state.status_error = None,
                        Err(e) => rt.state.status_error = Some(e),
                    }
                    rt.state.rebuild_pages();
                    rt.state.rebuild_displayed();
                    return Some(Theme::from_name(&rt.state.config.general.theme));
                }
                if key == "archive_chat_mode" {
                    arch_cfg.chat_mode = match arch_cfg.chat_mode.as_str() {
                        "compact" => "raw".to_string(),
                        "raw" => "metadata".to_string(),
                        _ => "compact".to_string(),
                    };
                    match save_config(&rt.state.config_path, &rt.state.config) {
                        Ok(()) => rt.state.status_error = None,
                        Err(e) => rt.state.status_error = Some(e),
                    }
                    rt.state.rebuild_pages();
                    rt.state.rebuild_displayed();
                    return Some(Theme::from_name(&rt.state.config.general.theme));
                }
                if matches!(
                    key,
                    "archive_retention_days"
                        | "archive_ledger_days"
                        | "archive_interval_mins"
                        | "archive_compress_days"
                        | "archive_full_ag"
                ) {
                    match key {
                        "archive_retention_days" => {
                            arch_cfg.retention_days = match arch_cfg.retention_days {
                                0 => 30,
                                30 => 90,
                                90 => 180,
                                180 => 365,
                                365 => 730,
                                730 => 1825,
                                _ => 0,
                            };
                        }
                        "archive_ledger_days" => {
                            arch_cfg.ledger_retention_days = match arch_cfg.ledger_retention_days {
                                0 => 90,
                                90 => 180,
                                180 => 365,
                                365 => 730,
                                730 => 1825,
                                _ => 0,
                            };
                        }
                        "archive_interval_mins" => {
                            arch_cfg.interval_mins = match arch_cfg.interval_mins {
                                5 => 15,
                                15 => 30,
                                30 => 60,
                                60 => 360,
                                360 => 1440,
                                _ => 5,
                            };
                        }
                        "archive_compress_days" => {
                            arch_cfg.compress_after_days = match arch_cfg.compress_after_days {
                                0 => 7,
                                7 => 30,
                                30 => 90,
                                90 => 180,
                                180 => 365,
                                _ => 0,
                            };
                        }
                        "archive_full_ag" => {
                            arch_cfg.include_full_transcripts = !arch_cfg.include_full_transcripts;
                        }
                        _ => {}
                    }
                    match save_config(&rt.state.config_path, &rt.state.config) {
                        Ok(()) => rt.state.status_error = None,
                        Err(e) => rt.state.status_error = Some(e),
                    }
                    rt.state.rebuild_pages();
                    rt.state.rebuild_displayed();
                    return Some(Theme::from_name(&rt.state.config.general.theme));
                }
                let g = &mut rt.state.config.general;
                match key {
                    "show_clock" => g.show_clock = !g.show_clock,
                    "clock_24h" => g.clock_24h = !g.clock_24h,
                    "show_date" => g.show_date = !g.show_date,
                    "clock_show_seconds" => g.clock_show_seconds = !g.clock_show_seconds,
                    "show_media" => g.show_media = !g.show_media,
                    "show_weather" => {
                        g.show_weather = !g.show_weather;
                        need_weather = g.show_weather;
                    }
                    "weather_unit" => {
                        g.weather_unit = if g.weather_unit == "fahrenheit" {
                            "celsius".to_string()
                        } else {
                            "fahrenheit".to_string()
                        };
                        need_weather = g.show_weather;
                    }
                    "show_island_limits" => g.show_island_limits = !g.show_island_limits,
                    "show_news" => {
                        g.show_news = !g.show_news;
                        need_news = g.show_news;
                    }
                    "show_reminders" => g.show_reminders = !g.show_reminders,
                    "show_quick_tasks" => g.show_quick_tasks = !g.show_quick_tasks,
                    "task_remind_mins" => {
                        g.task_remind_mins = match g.task_remind_mins {
                            0 => 30,
                            30 => 60,
                            60 => 120,
                            _ => 0,
                        };
                    }
                    "quota_renew_alerts" => g.quota_renew_alerts = !g.quota_renew_alerts,
                    "show_today_sessions" => g.show_today_sessions = !g.show_today_sessions,
                    "notify_on_finish" => {
                        g.notify_on_finish = !g.notify_on_finish;
                        crate::notify::set_notify_enabled(g.notify_on_finish);
                    }
                    "island_style" => {
                        g.island_style = if g.island_style == "notch" {
                            "pill".to_string()
                        } else {
                            "notch".to_string()
                        };
                    }
                    "island_indicator" => {
                        g.island_indicator = if g.island_indicator == "rings" {
                            "dots".to_string()
                        } else {
                            "rings".to_string()
                        };
                    }
                    "theme" => {
                        let cur = THEME_NAMES
                            .iter()
                            .position(|(id, _)| *id == g.theme.as_str())
                            .unwrap_or(0);
                        g.theme = THEME_NAMES[(cur + 1) % THEME_NAMES.len()].0.to_string();
                    }
                    "island_monitor" => {
                        let cnt = monitor_count();
                        let mut choices = vec!["primary".to_string(), "cursor".to_string()];
                        for i in 0..cnt.min(6) {
                            choices.push(format!("index:{i}"));
                        }
                        let cur = choices.iter().position(|x| x == &g.island_monitor).unwrap_or(0);
                        g.island_monitor = choices[(cur + 1) % choices.len()].clone();
                    }
                    "island_anim_ms" => {
                        g.island_anim_ms = if g.island_anim_ms > 0 { 0 } else { 180 };
                    }
                    "clipboard_history" => g.clipboard_history = !g.clipboard_history,
                    "trim_ram_on_hide" => g.trim_ram_on_hide = !g.trim_ram_on_hide,
                    "scan_uwp_apps" => {
                        g.scan_uwp_apps = !g.scan_uwp_apps;
                        need_rescan = true;
                    }
                    _ => {}
                }
                match save_config(&rt.state.config_path, &rt.state.config) {
                    Ok(()) => rt.state.status_error = None,
                    Err(e) => rt.state.status_error = Some(e),
                }
                rt.state.clipboard.sync_listener(rt.panel_hwnd, rt.state.config.general.clipboard_history);
                if need_rescan {
                    rt.state.all_apps = if rt.state.config.general.scan_start_menu {
                        crate::catalog::scan_all_apps(rt.state.config.general.scan_uwp_apps)
                    } else {
                        Vec::new()
                    };
                }
                rt.state.rebuild_pages();
                rt.state.rebuild_displayed();
                Some(Theme::from_name(&rt.state.config.general.theme))
            });
            if let Some(theme) = theme_opt {
                apply_dwm_chrome(hwnd, &theme);
                sync_clock_timer();
                sync_reminder_timer();
                refresh_media_safe();
                if need_weather {
                    spawn_weather_fetch(true);
                }
                if need_news {
                    spawn_news_fetch(true);
                }
                position_edge_safe();
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            return;
        }
    }

    match launch_item(hwnd, item, &pref) {
        Ok(()) => {
            RT.with(|c| {
                if let Some(rt) = c.borrow_mut().as_mut() {
                    rt.state.status_error = None;
                }
            });
            hide_panel_safe();
        }
        Err(e) => set_err(hwnd, e),
    }
}

fn open_session_agent(hwnd: HWND, idx: usize, pref: &str) {
    let found = RT.with(|c| {
        let guard = c.borrow();
        let rt = guard.as_ref()?;
        let snap = rt.state.usage.as_ref()?;
        let sess = snap.today_sessions.get(idx)?;
        let mut names: Vec<String> = snap
            .accounts
            .iter()
            .find(|a| a.label.eq_ignore_ascii_case(&sess.agent_label))
            .map(|a| a.match_items.clone())
            .unwrap_or_default();
        if names.is_empty() {
            names = crate::usage::preferred_item_names(&sess.agent_label)
                .iter()
                .map(|s| s.to_string())
                .collect();
        }
        let mut match_item: Option<ItemConfig> = None;
        'outer: for name in &names {
            for p in &rt.state.config.pages {
                for it in &p.items {
                    if it.name.eq_ignore_ascii_case(name)
                        && (!rt.state.config.general.hide_missing || crate::config::item_exists(it))
                    {
                        match_item = Some(it.clone());
                        break 'outer;
                    }
                }
            }
            for it in &rt.state.config.pinned_extras {
                if it.name.eq_ignore_ascii_case(name)
                    && (!rt.state.config.general.hide_missing || crate::config::item_exists(it))
                {
                    match_item = Some(it.clone());
                    break 'outer;
                }
            }
        }
        Some((match_item, sess.title.clone()))
    });
    if let Some((item_opt, title)) = found {
        if let Some(it) = item_opt {
            match launch_item(hwnd, &it, pref) {
                Ok(()) => hide_panel_safe(),
                Err(e) => set_err(hwnd, e),
            }
        } else if copy_text_to_clipboard(hwnd, &title).is_ok() {
            hide_panel_safe();
        }
    }
}

fn set_err(hwnd: HWND, e: String) {
    RT.with(|c| {
        if let Some(rt) = c.borrow_mut().as_mut() {
            rt.state.status_error = Some(e);
        }
    });
    unsafe {
        let _ = InvalidateRect(hwnd, None, false);
    }
}

pub unsafe extern "system" fn panel_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let toggle_msg = crate::TOGGLE_MSG_ID.load(std::sync::atomic::Ordering::Relaxed);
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
                    rt.state.rebuild_pages();
                    rt.state.rebuild_displayed();
                    return Some((
                        rt.state.panel_visible,
                        rt.state.config.general.edge_button == EdgePosition::Island,
                        rt.edge_hwnd,
                    ));
                }
                None
            });
            if let Some((panel_vis, is_island, edge_hwnd)) = redraw {
                sync_reminder_timer();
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
        WM_NEWS_UPDATED => {
            let ndata = PENDING_NEWS.lock().ok().and_then(|mut s| s.take());
            let redraw = RT.with(|c| {
                let mut guard = c.borrow_mut();
                let rt = guard.as_mut()?;
                rt.state.news_loading = false;
                if let Some(n) = ndata {
                    rt.state.news = Some(n);
                    rt.state.news_scroll_px = 0.0;
                    rt.state.rebuild_displayed();
                    return Some((rt.state.panel_visible, rt.state.config.general.edge_button == EdgePosition::Island));
                }
                None
            });
            if let Some((panel_vis, is_island)) = redraw {
                if panel_vis {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                if is_island {
                    position_edge_safe();
                }
            }
            LRESULT(0)
        }
        WM_ARCHIVE_UPDATED => {
            let redraw = RT.with(|c| {
                let mut guard = c.borrow_mut();
                let rt = guard.as_mut()?;
                if rt.state.active_page_id() == "__history__" {
                    if let Some(dir) = rt.state.config_path.parent() {
                        let ad = crate::archive::resolve_archive_dir(&rt.state.config.archive, dir);
                        let off = (rt.state.config.monitor.utc_offset_hours * 3600.0) as i64;
                        rt.state.analytics = Some(crate::archive::load_analytics(&ad, rt.state.history_period_days, off));
                    }
                }
                rt.state.rebuild_pages();
                rt.state.rebuild_displayed();
                Some(rt.state.panel_visible)
            });
            if redraw == Some(true) {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_AI_FINISHED => {
            let events = crate::notify::PENDING_AI_NOTIFY
                .lock()
                .ok()
                .map(|mut q| std::mem::take(&mut *q))
                .unwrap_or_default();
            let info = RT.with(|c| {
                let guard = c.borrow();
                let rt = guard.as_ref()?;
                if !rt.state.config.general.notify_on_finish {
                    return None;
                }
                Some(rt.app_icon)
            });
            if let Some(app_icon) = info {
                for ev in events {
                    if !crate::win_edge::show_island_toast_safe(ev.agent.clone(), ev.title.clone()) {
                        show_tray_notification(hwnd, app_icon, &format!("{} · Done", ev.agent), &ev.title);
                    }
                }
                spawn_usage_fetch(Check::Passive);
            }
            LRESULT(0)
        }
        WM_WEATHER_UPDATED => {
            let wdata = PENDING_WEATHER.lock().ok().and_then(|mut s| s.take());
            let redraw = RT.with(|c| {
                let mut guard = c.borrow_mut();
                let rt = guard.as_mut()?;
                rt.state.weather_loading = false;
                if let Some(w) = wdata {
                    rt.state.weather = Some(w);
                    return Some((rt.state.panel_visible, rt.state.config.general.edge_button == EdgePosition::Island));
                }
                None
            });
            if let Some((panel_vis, is_island)) = redraw {
                if panel_vis {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                if is_island {
                    position_edge_safe();
                }
            }
            LRESULT(0)
        }
        WM_CLIPBOARDUPDATE_MSG => {
            let redraw = RT.with(|c| {
                let mut guard = c.borrow_mut();
                let rt = guard.as_mut()?;
                if rt.state.clipboard.capture(hwnd) {
                    rt.state.rebuild_pages();
                    if rt.state.panel_visible {
                        rt.state.rebuild_displayed();
                        return Some(true);
                    }
                }
                Some(false)
            });
            if redraw == Some(true) {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_DROPFILES_MSG => {
            let paths = extract_drop_paths(wparam.0);
            if !paths.is_empty() {
                let changed = RT.with(|c| {
                    let mut guard = c.borrow_mut();
                    let Some(rt) = guard.as_mut() else { return false };
                    let added = rt.state.shelf.add_paths(paths);
                    if added {
                        if let Some(dir) = rt.state.config_path.parent() {
                            rt.state.shelf.save(dir);
                        }
                        rt.state.rebuild_pages();
                        rt.state.rebuild_displayed();
                    }
                    added
                });
                if changed {
                    position_edge_safe();
                    let _ = InvalidateRect(hwnd, None, false);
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
                NIN_BALLOONUSERCLICK => {
                    RT.with(|c| {
                        if let Some(rt) = c.borrow_mut().as_mut() {
                            if let Some(idx) = rt.state.pages.iter().position(|p| p.id == "__sessions__") {
                                rt.state.active_page = idx;
                                rt.state.search_query.clear();
                                rt.state.rebuild_displayed();
                            }
                        }
                    });
                    show_panel_safe();
                }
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
            handle_display_change();
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            if wparam.0 == SPI_SETWORKAREA_ID {
                handle_display_change();
            }
            LRESULT(0)
        }
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                handle_session_end(hwnd);
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let visible = RT.with(|c| {
                if let Some(rt) = c.borrow_mut().as_mut() {
                    let (mon, _) = resolve_monitor_work_area(&rt.state.config.general.island_monitor, None);
                    rt.state.dpi_scale = get_monitor_dpi_scale(mon).max(0.5);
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
            enum MoveUpdate {
                None,
                Hover(HitTarget),
                Dragging(bool),
            }
            let upd = RT.with(|c| {
                let mut guard = c.borrow_mut();
                let rt = guard.as_mut()?;
                let scale = rt.state.dpi_scale.max(0.5);
                let lx = px / scale;
                let ly = py / scale;
                if rt.state.drag_tile.is_some() {
                    let dirty = rt.state.update_drag(lx, ly);
                    let active = rt.state.drag_tile.as_ref().is_some_and(|d| d.active);
                    return if dirty {
                        Some(MoveUpdate::Dragging(active))
                    } else {
                        Some(MoveUpdate::None)
                    };
                }
                let hit = rt.state.hit_test(lx, ly);
                if hit != rt.state.hover {
                    rt.state.hover = hit;
                    Some(MoveUpdate::Hover(hit))
                } else {
                    None
                }
            });
            match upd {
                Some(MoveUpdate::Dragging(active)) => {
                    let cursor_id = if active { IDC_SIZEALL } else { IDC_HAND };
                    if let Ok(cur) = LoadCursorW(None, cursor_id) {
                        SetCursor(cur);
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                Some(MoveUpdate::Hover(hit)) => {
                    let cursor_id = match hit {
                        HitTarget::None | HitTarget::SearchBox | HitTarget::EmptySlot(_, _) => IDC_ARROW,
                        _ => IDC_HAND,
                    };
                    if let Ok(cur) = LoadCursorW(None, cursor_id) {
                        SetCursor(cur);
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG | WM_CAPTURECHANGED_MSG => {
            let changed = RT.with(|c| {
                let mut guard = c.borrow_mut();
                let rt = guard.as_mut()?;
                if rt.state.hover != HitTarget::None
                    || rt.state.pressed != HitTarget::None
                    || rt.state.drag_tile.is_some()
                {
                    if msg == WM_MOUSELEAVE_MSG {
                        rt.state.hover = HitTarget::None;
                    }
                    rt.state.pressed = HitTarget::None;
                    rt.state.drag_tile = None;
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
                    let lx = px / scale;
                    let ly = py / scale;
                    let hit = rt.state.hit_test(lx, ly);
                    rt.state.pressed = hit;
                    rt.state.drag_tile = match hit {
                        HitTarget::Card(idx) if rt.state.can_drag_item(idx) => Some(DragTile {
                            item_idx: idx,
                            start_x: lx,
                            start_y: ly,
                            cur_x: lx,
                            cur_y: ly,
                            active: false,
                            target_card: None,
                            target_after: false,
                            target_nav: None,
                            target_slot: None,
                        }),
                        _ => None,
                    };
                }
            });
            let _ = SetCapture(hwnd);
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
                Session(usize),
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
                let lx = px / scale;
                let ly = py / scale;
                let drag = rt.state.drag_tile.take();
                let was_pressed = rt.state.pressed;
                rt.state.pressed = HitTarget::None;
                if let Some(d) = drag {
                    if d.active {
                        let mut changed = false;
                        if let Some(nav_idx) = d.target_nav {
                            if let (Some(item), Some(page_id)) = (
                                rt.state.displayed_items.get(d.item_idx).cloned(),
                                rt.state.pages.get(nav_idx).map(|p| p.id.clone()),
                            ) {
                                changed = rt.state.move_item_to_page(&item, &page_id);
                            }
                        } else if let Some((r, c)) = d.target_slot {
                            changed = rt.state.place_item_in_slot(d.item_idx, r, c);
                        } else if let Some(dst_idx) = d.target_card {
                            changed = rt.state.reorder_displayed(d.item_idx, dst_idx, d.target_after);
                        }
                        if changed {
                            match save_config(&rt.state.config_path, &rt.state.config) {
                                Ok(()) => rt.state.status_error = None,
                                Err(e) => rt.state.status_error = Some(e),
                            }
                        }
                        return Action::Repaint;
                    }
                }
                let hit = rt.state.hit_test(lx, ly);
                if hit != was_pressed {
                    return Action::Repaint;
                }
                match hit {
                    HitTarget::Nav(idx) => {
                        rt.state.set_page(idx);
                        if rt.state.active_page_id() == "__history__" {
                            if let Some(dir) = rt.state.config_path.parent() {
                                let ad = crate::archive::resolve_archive_dir(&rt.state.config.archive, dir);
                                let off = (rt.state.config.monitor.utc_offset_hours * 3600.0) as i64;
                                rt.state.analytics = Some(crate::archive::load_analytics(&ad, rt.state.history_period_days, off));
                                rt.state.recompute_layout();
                            }
                        }
                        Action::Repaint
                    }
                    HitTarget::HistoryPeriod(days) => {
                        rt.state.history_period_days = days;
                        if let Some(dir) = rt.state.config_path.parent() {
                            let ad = crate::archive::resolve_archive_dir(&rt.state.config.archive, dir);
                            let off = (rt.state.config.monitor.utc_offset_hours * 3600.0) as i64;
                            rt.state.analytics = Some(crate::archive::load_analytics(&ad, days, off));
                            rt.state.recompute_layout();
                        }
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
                    HitTarget::SessionCard(idx) => Action::Session(idx),
                    HitTarget::ClearSearch => {
                        rt.state.search_query.clear();
                        rt.state.rebuild_displayed();
                        Action::Repaint
                    }
                    HitTarget::ClockPill => {
                        if let Some(idx) = rt.state.pages.iter().position(|p| p.id == "__settings__") {
                            rt.state.set_page(idx);
                        }
                        Action::Repaint
                    }
                    HitTarget::WeatherPill => {
                        spawn_weather_fetch(true);
                        Action::Repaint
                    }
                    HitTarget::MatrixToggle => {
                        if rt.state.toggle_page_matrix() {
                            match save_config(&rt.state.config_path, &rt.state.config) {
                                Ok(()) => rt.state.status_error = None,
                                Err(e) => rt.state.status_error = Some(e),
                            }
                        }
                        Action::Repaint
                    }
                    HitTarget::HeaderBtn(HeaderButton::Close) => Action::Hide,
                    HitTarget::HeaderBtn(HeaderButton::Reload) => Action::Reload,
                    HitTarget::HeaderBtn(HeaderButton::Config) => {
                        if let Some(idx) = rt.state.pages.iter().position(|p| p.id == "__settings__") {
                            rt.state.set_page(idx);
                            Action::Repaint
                        } else {
                            Action::EditConfig(rt.state.config_path.clone())
                        }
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
            // ReleaseCapture fires WM_CAPTURECHANGED synchronously, so call it AFTER reading `pressed`.
            let _ = ReleaseCapture();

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
                Action::Session(idx) => {
                    let pref = RT.with(|c| {
                        c.borrow()
                            .as_ref()
                            .map(|r| r.state.config.general.terminal.clone())
                            .unwrap_or_else(|| "pwsh".to_string())
                    });
                    open_session_agent(hwnd, idx, &pref);
                }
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
                PageBg,
            }
            let hit = RT.with(|c| {
                let guard = c.borrow();
                let rt = guard.as_ref()?;
                let scale = rt.state.dpi_scale.max(0.5);
                match rt.state.hit_test(px / scale, py / scale) {
                    HitTarget::Card(idx) => Some(RightHit::Tile(idx)),
                    HitTarget::UsageCard(idx) => Some(RightHit::Usage(idx)),
                    HitTarget::EmptySlot(_, _) => Some(RightHit::PageBg),
                    HitTarget::None if rt.state.is_page_reorderable() && rt.state.layout.content_rect.contains(px / scale, py / scale) => Some(RightHit::PageBg),
                    _ => None,
                }
            });
            match hit {
                Some(RightHit::Tile(idx)) => show_tile_context_menu(hwnd, idx),
                Some(RightHit::Usage(idx)) => show_usage_context_menu(hwnd, idx),
                Some(RightHit::PageBg) => show_page_bg_context_menu(hwnd),
                None => {}
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = hiword_i16(wparam.0 as isize) as f32;
            let mut pt = POINT {
                x: loword_i16(lparam.0) as i32,
                y: hiword_i16(lparam.0) as i32,
            };
            let mut wr = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut wr);
            pt.x -= wr.left;
            pt.y -= wr.top;
            let changed = RT.with(|c| {
                let mut guard = c.borrow_mut();
                let rt = guard.as_mut()?;
                let scale = rt.state.dpi_scale.max(0.5);
                let lx = pt.x as f32 / scale;
                let ly = pt.y as f32 / scale;
                if rt.state.layout.sidebar_rect.contains(lx, ly)
                    && rt.state.layout.sidebar_max_scroll > 0.0
                {
                    rt.state.sidebar_scroll_y = (rt.state.sidebar_scroll_y - delta * 0.35)
                        .clamp(0.0, rt.state.layout.sidebar_max_scroll);
                    return Some(());
                }
                if rt.state.layout.max_scroll > 0.0 {
                    rt.state.scroll_y = (rt.state.scroll_y - delta * 0.45)
                        .clamp(0.0, rt.state.layout.max_scroll);
                    return Some(());
                }
                None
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
                if ctrl_down && vk == b'0' as u16 {
                    rt.state.set_page(9);
                    return KeyAction::Repaint;
                }
                if ctrl_down && vk == VK_BACK.0 {
                    rt.state.search_query.clear();
                    rt.state.rebuild_displayed();
                    return KeyAction::Repaint;
                }
                match vk {
                    x if x == VK_ESCAPE.0 => {
                        if rt.state.drag_tile.is_some() {
                            rt.state.drag_tile = None;
                            rt.state.pressed = HitTarget::None;
                            KeyAction::Repaint
                        } else if !rt.state.search_query.is_empty() {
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
            RT.with(|c| {
                if let Some(rt) = c.borrow_mut().as_mut() {
                    rt.state.clipboard.sync_listener(hwnd, false);
                }
            });
            let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
            remove_tray_icon(hwnd);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
