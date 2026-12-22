//! Main panel window proc, show/hide/toggle/reload lifecycle, command-prefix launch dispatch, clipboard & drop support.
use crate::collect::Check;
use crate::commands::terminate_process;
use crate::config::{load_or_create_config, EdgePosition, ItemConfig, ItemKind};
use crate::launcher::{
    copy_text_to_clipboard, launch_item, launch_terminal, open_in_editor, open_web_search,
};
use crate::shelf::{extract_drop_paths, open_shelf_path};
use crate::theme::Theme;
use crate::ui::{FooterButton, HeaderButton, HitTarget};
use crate::win_edge::{
    apply_edge_placement, compute_edge_placement, position_edge_safe, start_pomo_timer_safe,
    stop_pomo_timer_safe, toggle_pomo_timer_safe,
};
use crate::win_menus::{show_tile_context_menu, show_tray_menu, show_usage_context_menu};
use crate::win_shell::{
    apply_dwm_chrome, get_dpi_scale, handle_display_change, handle_session_end,
    register_configured_hotkey, register_tray_icon, remove_tray_icon, resolve_monitor_work_area,
    trim_working_set, HOTKEY_ID, SPI_SETWORKAREA_ID, WM_CAPTURECHANGED_MSG,
    WM_CLIPBOARDUPDATE_MSG, WM_DROPFILES_MSG, WM_LBUTTONDBLCLK_MSG, WM_MOUSELEAVE_MSG,
    WM_TRAYICON, WM_USAGE_UPDATED,
};
use crate::{spawn_usage_fetch, PENDING_USAGE, RT};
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
    SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, WM_ACTIVATE, WM_CHAR, WM_CLOSE, WM_DESTROY,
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
        let (_, work) = if on_edge_mon {
            resolve_monitor_work_area(&rt.state.config.general.island_monitor, None)
        } else {
            resolve_monitor_work_area("primary", Some(pt))
        };
        let scale = get_dpi_scale(if on_edge_mon { rt.edge_hwnd } else { rt.panel_hwnd });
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
    }
    spawn_usage_fetch(Check::Passive);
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
    spawn_usage_fetch(Check::Passive);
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
                    return Some((
                        rt.state.panel_visible,
                        rt.state.config.general.edge_button == EdgePosition::Island,
                        rt.edge_hwnd,
                    ));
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
        WM_MOUSELEAVE_MSG | WM_CAPTURECHANGED_MSG => {
            let changed = RT.with(|c| {
                let mut guard = c.borrow_mut();
                let rt = guard.as_mut()?;
                if rt.state.hover != HitTarget::None || rt.state.pressed != HitTarget::None {
                    if msg == WM_MOUSELEAVE_MSG {
                        rt.state.hover = HitTarget::None;
                    }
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
