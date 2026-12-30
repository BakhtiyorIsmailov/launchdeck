//! Edge dock / Dynamic Island window proc, single-DIB ease-out morph animation, leave grace, Pomodoro timer, and File Shelf drop target.
use crate::collect::Check;
use crate::config::{save_config, EdgePosition};
use crate::media::{media_next, media_play_pause, media_prev, query_media};
use crate::shelf::extract_drop_paths;
use crate::ui::compute_island_bands;
use crate::win_menus::show_edge_context_menu;
use crate::win_panel::{show_panel_safe, toggle_panel_safe};
use crate::win_shell::{
    anim_frame_ms, get_monitor_dpi_scale, handle_display_change, handle_session_end,
    is_foreground_fullscreen, local_second, resolve_monitor_work_area, WM_DROPFILES_MSG,
    WM_MOUSELEAVE_MSG, WM_NCHITTEST_MSG, SPI_SETWORKAREA_ID,
};
use crate::{spawn_news_fetch, spawn_usage_fetch, spawn_weather_fetch, Runtime, RT};
use std::cell::Cell;
use std::mem::size_of;
use std::time::Instant;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
    DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromWindow, SetWindowRgn, MONITORINFO, MONITOR_DEFAULTTOPRIMARY, PAINTSTRUCT};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GetClientRect, GetCursorPos, GetWindowLongPtrW, KillTimer, LoadCursorW,
    SetCursor, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWL_EXSTYLE, HWND_TOPMOST,
    IDC_HAND, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE,
    WM_DISPLAYCHANGE, WM_DPICHANGED, WM_ENDSESSION, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_PAINT, WM_QUERYENDSESSION, WM_RBUTTONUP, WM_SETTINGCHANGE, WM_TIMER, WS_EX_LAYERED,
};

const TIMER_ANIM: usize = 1;
const TIMER_LEAVE: usize = 2;
const TIMER_POMO: usize = 3;
const TIMER_CLOCK: usize = 4;
const TIMER_MEDIA_REFRESH: usize = 5;
const TIMER_REMINDER: usize = 6;
const TIMER_TICKER: usize = 7;
const TIMER_TOAST: usize = 8;
const TIMER_TASK_DIGEST: usize = 9;
const TIMER_QUOTA_NUDGE: usize = 10;
const TIMER_DISPLAY_SETTLE: usize = 11;
const TOAST_MS: u32 = 4200;

thread_local! {
    static FIRED_RENEW: std::cell::RefCell<std::collections::HashSet<(String, bool, i64, i64)>> =
        std::cell::RefCell::new(std::collections::HashSet::new());
}

const IDLE_PILL_H: f32 = 28.0;

#[link(name = "user32")]
extern "system" {
    fn MessageBeep(u_type: u32) -> i32;
}

thread_local! {
    static ANIM_START: Cell<Option<Instant>> = const { Cell::new(None) };
    static ANIM_FROM: Cell<f32> = const { Cell::new(0.0) };
    static ANIM_TO: Cell<f32> = const { Cell::new(0.0) };
    static ANIM_DURATION_MS: Cell<u32> = const { Cell::new(180) };
}

#[derive(Clone, Copy)]
pub struct EdgePlacement {
    pub edge_hwnd: HWND,
    pub visible: bool,
    pub is_island: bool,
    pub x: i32,
    pub y: i32,
    /// Backing window pixel width/height (equals max DIB during morph animation, shrinks cleanly at rest).
    pub px_w: i32,
    pub px_h: i32,
    /// Drawn capsule logical width/height inside backing surface.
    pub pill_lw: f32,
    pub pill_lh: f32,
}

fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
}

pub fn sync_clock_timer() {
    let info = RT.with(|c| {
        let guard = c.borrow();
        let rt = guard.as_ref()?;
        Some((
            rt.edge_hwnd,
            rt.state.config.general.show_clock,
            rt.state.config.general.clock_show_seconds,
        ))
    });
    let Some((hwnd, enabled, show_secs)) = info else { return };
    unsafe {
        let _ = KillTimer(hwnd, TIMER_CLOCK);
        if enabled {
            let ms = if show_secs {
                1000
            } else {
                ((60 - local_second().min(59)).max(1)) * 1000
            };
            let _ = SetTimer(hwnd, TIMER_CLOCK, ms, None);
        }
    }
}

pub fn sync_reminder_timer() {
    let info = RT.with(|c| {
        let guard = c.borrow();
        let rt = guard.as_ref()?;
        if !rt.state.config.general.show_reminders {
            return Some((rt.edge_hwnd, None, None, None));
        }
        let digest_ms = (rt.state.config.general.task_remind_mins > 0
            && rt.state.reminders.active_actionable_count() > 0)
            .then(|| (rt.state.config.general.task_remind_mins.min(720)) * 60_000);
        let renew_ms = next_renewal_timer_ms(rt);
        Some((rt.edge_hwnd, rt.state.reminders.next_timer_ms(), digest_ms, renew_ms))
    });
    let Some((hwnd, next_ms, digest_ms, renew_ms)) = info else { return };
    unsafe {
        let _ = KillTimer(hwnd, TIMER_REMINDER);
        if let Some(ms) = next_ms {
            let _ = SetTimer(hwnd, TIMER_REMINDER, ms, None);
        }
        let _ = KillTimer(hwnd, TIMER_TASK_DIGEST);
        if let Some(ms) = digest_ms {
            let _ = SetTimer(hwnd, TIMER_TASK_DIGEST, ms, None);
        }
        let _ = KillTimer(hwnd, TIMER_QUOTA_NUDGE);
        if let Some(ms) = renew_ms {
            let _ = SetTimer(hwnd, TIMER_QUOTA_NUDGE, ms, None);
        }
    }
}

/// Nearest upcoming unfired renewal threshold across all active 5H/7D windows.
/// Weekly (`7D`): alerts at 2d, 1d, 6h, 1h before reset when tagged or `>= 5%` left (utilize before reset).
/// Hourly (`5H`): alerts at 60m, 15m before reset when tagged or low (`< 30%` left).
fn next_renewal_timer_ms(rt: &Runtime) -> Option<u32> {
    if !rt.state.config.general.quota_renew_alerts {
        return None;
    }
    let snap = rt.state.usage.as_ref().filter(|s| s.online)?;
    let now = crate::usage::unix_now();
    let mut best_wait_secs: Option<i64> = None;
    FIRED_RENEW.with(|set_cell| {
        let fired = set_cell.borrow();
        for (short, weekly, left, reset_at) in crate::usage::quota_renew_candidates(snap) {
            if reset_at <= now {
                continue;
            }
            let has_tasks = !rt.state.reminders.tasks_for_target(&short, weekly).is_empty();
            let worth_nudge = has_tasks
                || (weekly && left >= 5.0)
                || (!weekly && left < 30.0);
            if !worth_nudge {
                continue;
            }
            let thresholds: &[i64] = if weekly { &[172_800, 86_400, 21_600, 3_600] } else { &[3_600, 900] };
            for &th in thresholds {
                if fired.contains(&(short.clone(), weekly, reset_at, th)) {
                    continue;
                }
                let trigger_at = reset_at - th;
                let wait = if trigger_at <= now {
                    // Already inside this alert window: gentle 30s grace after boot/refresh.
                    30
                } else {
                    trigger_at - now
                };
                best_wait_secs = Some(best_wait_secs.map_or(wait, |cur| cur.min(wait)));
                break;
            }
        }
    });
    best_wait_secs.map(|s| (s.clamp(1, 43_200) as u32) * 1000)
}

pub fn sync_ticker_timer() {
    let info = RT.with(|c| {
        let guard = c.borrow();
        let rt = guard.as_ref()?;
        let active = rt.state.config.general.edge_button == EdgePosition::Island
            && rt.state.config.general.show_news
            && !rt.state.panel_visible
            && rt.state.edge_hovered
            && rt.state.news.as_ref().is_some_and(|n| n.has_items());
        Some((rt.edge_hwnd, active))
    });
    let Some((hwnd, active)) = info else { return };
    unsafe {
        let _ = KillTimer(hwnd, TIMER_TICKER);
        if active {
            // 50 ms (~20 FPS) ONLY while hovering expanded Island; killed immediately on collapse (0% idle CPU).
            let _ = SetTimer(hwnd, TIMER_TICKER, 50, None);
        }
    }
}

pub fn refresh_media_safe() {
    let prev = RT.with(|c| {
        let guard = c.borrow();
        let rt = guard.as_ref()?;
        if !rt.state.config.general.show_media {
            return None;
        }
        Some(rt.state.media.clone())
    });
    let Some(prev) = prev else { return };
    // Never hold `RT` borrow across `EnumWindows` / `GetWindowTextW` (synchronous `WM_GETTEXT` re-entrancy!).
    let next = query_media(&prev);
    let changed = RT.with(|c| {
        let mut guard = c.borrow_mut();
        let Some(rt) = guard.as_mut() else { return false };
        if next != rt.state.media {
            rt.state.media = next;
            return true;
        }
        false
    });
    if changed {
        position_edge_safe();
    }
}

pub fn idle_dims(rt: &Runtime, max_lw: f32) -> (f32, f32) {
    let g = &rt.state.config.general;
    if rt.state.timer.is_active() {
        return (88.0f32.min(max_lw), IDLE_PILL_H);
    }
    let has_pills = g.show_island_limits
        && rt
            .state
            .usage
            .as_ref()
            .is_some_and(|s| s.online && !s.accounts.is_empty());
    let has_weather = g.show_weather && rt.state.weather.as_ref().is_some_and(|w| w.has_temp());
    let playing = g.show_media && rt.state.media.playing;

    let mut w: f32 = 24.0; // left pad + 2x2 glyph + right pad
    if playing {
        w += 11.0;
    }
    if g.show_clock {
        w += if g.clock_show_seconds {
            50.0
        } else if !g.clock_24h {
            46.0
        } else {
            34.0
        };
    }
    if has_weather {
        w += if g.show_clock { 36.0 } else { 30.0 };
    }
    if has_pills {
        if g.show_clock || has_weather {
            w += 9.0; // separator
        }
        w += if g.island_indicator == "rings" { 56.0 } else { 44.0 };
    }
    if !has_pills && !g.show_clock && !has_weather && !playing {
        w = 88.0;
    }
    (w.clamp(68.0, max_lw), IDLE_PILL_H)
}

pub fn compute_edge_placement(rt: &mut Runtime) -> EdgePlacement {
    let edge = rt.state.config.general.edge_button;
    let (target_mon, work) = resolve_monitor_work_area(&rt.state.config.general.island_monitor, None);
    let hide_for_fs =
        !rt.state.panel_visible && is_foreground_fullscreen(rt.panel_hwnd, rt.edge_hwnd, target_mon);
    if edge == EdgePosition::Hidden || hide_for_fs {
        return EdgePlacement {
            edge_hwnd: rt.edge_hwnd,
            visible: false,
            is_island: false,
            x: 0,
            y: 0,
            px_w: 0,
            px_h: 0,
            pill_lw: 0.0,
            pill_lh: 0.0,
        };
    }
    let scale = get_monitor_dpi_scale(target_mon).max(0.5);
    rt.state.edge_dpi_scale = scale;

    if edge == EdgePosition::Island {
        let max_lw = ((work.right - work.left) as f32 / scale - 24.0).max(74.0);
        let (idle_w, idle_h) = idle_dims(rt, max_lw);
        let bands = compute_island_bands(&rt.state, max_lw);
        let exp_w = bands.expanded_w;
        let exp_h = bands.expanded_h;
        let is_notch = rt.state.config.general.island_style == "notch";

        let morph = if rt.state.panel_visible {
            0.0
        } else {
            rt.state.island_morph.clamp(0.0, 1.0)
        };
        let pill_lw = idle_w + (exp_w - idle_w) * morph;
        let pill_lh = idle_h + (exp_h - idle_h) * morph;

        // While animating or expanded, size HWND to max width so the single backing DIB never reallocates.
        // While showing an AI-done toast at rest, expand cleanly to a compact pill straight from the Island.
        // At pure rest (`morph == 0.0`), shrink HWND to the tight capsule so zero transparent pixels block clicks.
        let showing_toast = !rt.state.panel_visible
            && !rt.state.edge_hovered
            && morph < 0.05
            && rt.state.island_toast.is_some();
        let (pill_lw, pill_lh, win_lw, win_lh) = if showing_toast {
            let tw = 304.0f32.min(max_lw);
            let th = 40.0f32;
            (tw, th, tw, th)
        } else if morph > 0.001 {
            (pill_lw, pill_lh, exp_w, exp_h)
        } else {
            (pill_lw, pill_lh, idle_w, idle_h)
        };
        let px_w = (win_lw * scale).round() as i32;
        let px_h = (win_lh * scale).round() as i32;
        let x = (work.left + work.right - px_w) / 2;
        let y = if is_notch {
            work.top
        } else {
            work.top + (4.0 * scale).round() as i32
        };
        return EdgePlacement {
            edge_hwnd: rt.edge_hwnd,
            visible: true,
            is_island: true,
            x,
            y,
            px_w,
            px_h,
            pill_lw,
            pill_lh,
        };
    }

    let base_w = rt.state.config.general.edge_width;
    let logical_w = if rt.state.edge_hovered { base_w + 8.0 } else { base_w };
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
        pill_lw: logical_w,
        pill_lh: logical_h,
    }
}

/// Must be called WITHOUT holding `RT` borrow!
pub fn apply_edge_placement(p: EdgePlacement) {
    unsafe {
        if !p.visible {
            let _ = ShowWindow(p.edge_hwnd, SW_HIDE);
            return;
        }
        let ex = GetWindowLongPtrW(p.edge_hwnd, GWL_EXSTYLE);
        let layered_bit = WS_EX_LAYERED.0 as isize;
        if p.is_island {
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
            let switched = (ex & layered_bit) == 0;
            if switched {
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
            // Render layered bitmap BEFORE showing (`UpdateLayeredWindow` updates position, size & alpha atomically).
            RT.with(|c| {
                if let Some(rt) = c.borrow_mut().as_mut() {
                    rt.renderer.render_island_layered(
                        p.edge_hwnd,
                        p.x,
                        p.y,
                        p.px_w,
                        p.px_h,
                        &rt.state,
                        p.pill_lw,
                        p.pill_lh,
                    );
                }
            });
            if switched {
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
                let _ = ShowWindow(p.edge_hwnd, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE);
            }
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
            let default_border = COLORREF(0xFFFFFFFF);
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

pub fn schedule_display_settle_safe() {
    if let Some(edge_hwnd) = RT.with(|c| c.borrow().as_ref().map(|r| r.edge_hwnd)) {
        unsafe {
            let _ = SetTimer(edge_hwnd, TIMER_DISPLAY_SETTLE, 250, None);
        }
    }
}

pub fn position_edge_safe() {
    let placement = RT.with(|c| c.borrow_mut().as_mut().map(compute_edge_placement));
    if let Some(p) = placement {
        apply_edge_placement(p);
        if !p.is_island || ANIM_START.with(|s| s.get().is_none()) {
            crate::win_quick::position_quick_safe();
        }
    }
}

pub fn persist_edge_position_safe(pos: EdgePosition) {
    let info = RT.with(|c| {
        let mut guard = c.borrow_mut();
        let rt = guard.as_mut()?;
        rt.state.config.general.edge_button = pos;
        rt.state.island_morph = 0.0;
        rt.state.edge_hovered = false;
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

fn begin_morph(edge_hwnd: HWND, expand: bool) {
    let (dur_ms, cur_m, is_island) = RT.with(|c| {
        let guard = c.borrow();
        let Some(rt) = guard.as_ref() else {
            return (0, 0.0, false);
        };
        (
            rt.state.config.general.island_anim_ms,
            rt.state.island_morph,
            rt.state.config.general.edge_button == EdgePosition::Island,
        )
    });
    if !is_island {
        sync_ticker_timer();
        position_edge_safe();
        crate::win_quick::position_quick_safe();
        return;
    }
    let target = if expand { 1.0 } else { 0.0 };
    if dur_ms == 0 || (cur_m - target).abs() < 0.01 {
        unsafe {
            let _ = KillTimer(edge_hwnd, TIMER_ANIM);
        }
        RT.with(|c| {
            if let Some(rt) = c.borrow_mut().as_mut() {
                rt.state.island_morph = target;
                rt.state.island_target_expanded = expand;
            }
        });
        sync_ticker_timer();
        position_edge_safe();
        crate::win_quick::position_quick_safe();
        return;
    }
    ANIM_START.with(|s| s.set(Some(Instant::now())));
    ANIM_FROM.with(|f| f.set(cur_m));
    ANIM_TO.with(|t| t.set(target));
    ANIM_DURATION_MS.with(|d| d.set(dur_ms));
    RT.with(|c| {
        if let Some(rt) = c.borrow_mut().as_mut() {
            rt.state.island_target_expanded = expand;
        }
    });
    sync_ticker_timer();
    crate::win_quick::position_quick_safe();
    unsafe {
        let _ = SetTimer(edge_hwnd, TIMER_ANIM, anim_frame_ms(), None);
    }
}

pub fn start_pomo_timer_safe(secs: u64, label: String) {
    let edge_hwnd = RT.with(|c| {
        let mut guard = c.borrow_mut();
        let rt = guard.as_mut()?;
        rt.state.timer.start(secs, label);
        Some(rt.edge_hwnd)
    });
    if let Some(hwnd) = edge_hwnd {
        unsafe {
            let _ = SetTimer(hwnd, TIMER_POMO, 1000, None);
        }
        position_edge_safe();
    }
}

pub fn toggle_pomo_timer_safe() {
    let res = RT.with(|c| {
        let mut guard = c.borrow_mut();
        let rt = guard.as_mut()?;
        let running = rt.state.timer.toggle_pause();
        Some((rt.edge_hwnd, running))
    });
    if let Some((hwnd, running)) = res {
        unsafe {
            if running {
                let _ = SetTimer(hwnd, TIMER_POMO, 1000, None);
            } else {
                let _ = KillTimer(hwnd, TIMER_POMO);
            }
        }
        position_edge_safe();
    }
}

/// Shows a sleek iPhone-style alert straight out of the Dynamic Island.
/// `kind`: `0` = AI done (emerald -> Sessions), `1` = reminder/task (amber -> Tasks), `2` = quota nudge (amber -> Limits).
/// Returns `true` if handled by Island mode (including silent skip in fullscreen); `false` to fall back to tray toast.
pub fn show_island_toast_safe(agent: String, title: String) -> bool {
    let kind = if agent == "REM" { 1 } else { 0 };
    show_island_toast_kind_safe(agent, title, kind)
}

pub fn show_island_toast_kind_safe(agent: String, title: String, kind: u8) -> bool {
    let info = RT.with(|c| {
        let mut guard = c.borrow_mut();
        let rt = guard.as_mut()?;
        if rt.state.config.general.edge_button != EdgePosition::Island {
            return None;
        }
        let (target_mon, _) = resolve_monitor_work_area(&rt.state.config.general.island_monitor, None);
        if !rt.state.panel_visible && is_foreground_fullscreen(rt.panel_hwnd, rt.edge_hwnd, target_mon) {
            return Some((HWND::default(), true));
        }
        rt.state.island_toast = Some((agent, title));
        rt.state.island_toast_kind = kind;
        Some((rt.edge_hwnd, false))
    });
    match info {
        None => false,
        Some((_, true)) => true,
        Some((hwnd, false)) => {
            unsafe {
                let _ = KillTimer(hwnd, TIMER_TOAST);
                let _ = SetTimer(hwnd, TIMER_TOAST, TOAST_MS, None);
            }
            position_edge_safe();
            crate::win_quick::position_quick_safe();
            true
        }
    }
}

pub fn stop_pomo_timer_safe() {
    let edge_hwnd = RT.with(|c| {
        let mut guard = c.borrow_mut();
        let rt = guard.as_mut()?;
        rt.state.timer.stop();
        Some(rt.edge_hwnd)
    });
    if let Some(hwnd) = edge_hwnd {
        unsafe {
            let _ = KillTimer(hwnd, TIMER_POMO);
        }
        position_edge_safe();
    }
}

pub unsafe extern "system" fn edge_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TIMER => {
            match wparam.0 {
                TIMER_ANIM => {
                    let done = {
                        let start = ANIM_START.with(|s| s.get());
                        let from = ANIM_FROM.with(|f| f.get());
                        let to = ANIM_TO.with(|t| t.get());
                        let dur = ANIM_DURATION_MS.with(|d| d.get()).max(1) as f32;
                        let elapsed = start
                            .map(|s| s.elapsed().as_secs_f32() * 1000.0)
                            .unwrap_or(dur);
                        let raw_t = (elapsed / dur).clamp(0.0, 1.0);
                        let eased = ease_out_cubic(raw_t);
                        let val = from + (to - from) * eased;
                        RT.with(|c| {
                            if let Some(rt) = c.borrow_mut().as_mut() {
                                rt.state.island_morph = if raw_t >= 1.0 { to } else { val };
                            }
                        });
                        raw_t >= 1.0
                    };
                    if done {
                        let _ = KillTimer(hwnd, TIMER_ANIM);
                        ANIM_START.with(|s| s.set(None));
                    }
                    position_edge_safe();
                    if done {
                        crate::win_quick::position_quick_safe();
                    }
                }
                TIMER_DISPLAY_SETTLE => {
                    let _ = KillTimer(hwnd, TIMER_DISPLAY_SETTLE);
                    position_edge_safe();
                    crate::win_quick::position_quick_safe();
                    let visible = RT.with(|c| c.borrow().as_ref().map(|r| r.state.panel_visible).unwrap_or(false));
                    if visible {
                        crate::win_panel::show_panel_safe();
                    }
                }
                TIMER_LEAVE => {
                    let _ = KillTimer(hwnd, TIMER_LEAVE);
                    let retract = RT.with(|c| {
                        let mut guard = c.borrow_mut();
                        let Some(rt) = guard.as_mut() else { return false };
                        if rt.state.island_leave_pending && !rt.state.menu_open {
                            rt.state.island_leave_pending = false;
                            rt.state.edge_hovered = false;
                            true
                        } else {
                            false
                        }
                    });
                    if retract {
                        begin_morph(hwnd, false);
                    }
                }
                TIMER_POMO => {
                    let (finished, panel_vis, panel_hwnd) = RT.with(|c| {
                        let mut guard = c.borrow_mut();
                        let Some(rt) = guard.as_mut() else {
                            return (true, false, HWND::default());
                        };
                        let done = rt.state.timer.check_done();
                        (done, rt.state.panel_visible, rt.panel_hwnd)
                    });
                    if finished {
                        let _ = KillTimer(hwnd, TIMER_POMO);
                        let _ = MessageBeep(0x40);
                    }
                    position_edge_safe();
                    if panel_vis {
                        let _ = InvalidateRect(panel_hwnd, None, false);
                    }
                }
                TIMER_CLOCK => {
                    // Re-align minute timer to the top of the next minute (1 wake/min = 0.00% CPU).
                    sync_clock_timer();
                    position_edge_safe();
                    let p = RT.with(|c| c.borrow().as_ref().map(|r| (r.panel_hwnd, r.state.panel_visible)));
                    if let Some((ph, true)) = p {
                        let _ = InvalidateRect(ph, None, false);
                    }
                }
                TIMER_MEDIA_REFRESH => {
                    let _ = KillTimer(hwnd, TIMER_MEDIA_REFRESH);
                    refresh_media_safe();
                }
                TIMER_REMINDER => {
                    let _ = KillTimer(hwnd, TIMER_REMINDER);
                    let _ = MessageBeep(0x40);
                    let due_opt = RT.with(|c| {
                        c.borrow()
                            .as_ref()
                            .and_then(|rt| rt.state.reminders.due_now_items().into_iter().last())
                    });
                    if let Some(rem) = due_opt {
                        let _ = show_island_toast_safe("REM".to_string(), rem.text);
                    }
                    sync_reminder_timer();
                    position_edge_safe();
                }
                TIMER_TOAST => {
                    let _ = KillTimer(hwnd, TIMER_TOAST);
                    RT.with(|c| {
                        if let Some(rt) = c.borrow_mut().as_mut() {
                            rt.state.island_toast = None;
                        }
                    });
                    position_edge_safe();
                    crate::win_quick::position_quick_safe();
                }
                TIMER_TASK_DIGEST => {
                    let _ = KillTimer(hwnd, TIMER_TASK_DIGEST);
                    let nudge = RT.with(|c| {
                        let guard = c.borrow();
                        let rt = guard.as_ref()?;
                        if !rt.state.config.general.show_reminders
                            || rt.state.config.general.task_remind_mins == 0
                        {
                            return None;
                        }
                        let count = rt.state.reminders.active_actionable_count();
                        let top = rt.state.reminders.top_active()?;
                        let msg = if count > 1 {
                            format!("{} (+{} more)", top.text, count - 1)
                        } else {
                            top.text.clone()
                        };
                        Some(msg)
                    });
                    if let Some(msg) = nudge {
                        let _ = show_island_toast_safe("REM".to_string(), msg);
                    }
                    sync_reminder_timer();
                }
                TIMER_QUOTA_NUDGE => {
                    let _ = KillTimer(hwnd, TIMER_QUOTA_NUDGE);
                    let alert = RT.with(|c| {
                        let guard = c.borrow();
                        let rt = guard.as_ref()?;
                        if !rt.state.config.general.show_reminders
                            || !rt.state.config.general.quota_renew_alerts
                        {
                            return None;
                        }
                        let snap = rt.state.usage.as_ref().filter(|s| s.online)?;
                        let now = crate::usage::unix_now();
                        FIRED_RENEW.with(|set_cell| {
                            let mut fired = set_cell.borrow_mut();
                            let mut pick: Option<(i64, String, String, u8, (String, bool, i64, i64))> = None;
                            for (short, weekly, left, reset_at) in crate::usage::quota_renew_candidates(snap) {
                                if reset_at <= now {
                                    continue;
                                }
                                let tasks = rt.state.reminders.tasks_for_target(&short, weekly);
                                let worth = !tasks.is_empty()
                                    || (weekly && left >= 5.0)
                                    || (!weekly && left < 30.0);
                                if !worth {
                                    continue;
                                }
                                let thresholds: &[i64] = if weekly { &[172_800, 86_400, 21_600, 3_600] } else { &[3_600, 900] };
                                for &th in thresholds {
                                    let key = (short.clone(), weekly, reset_at, th);
                                    if fired.contains(&key) {
                                        continue;
                                    }
                                    if reset_at - now <= th {
                                        let wait = crate::usage::time_until_short_at(reset_at, now)
                                            .unwrap_or_else(|| "now".to_string());
                                        let pct = crate::usage::fmt_pct(left);
                                        let win = if weekly { "7D" } else { "5H" };
                                        let (msg, kind) = if let Some(first) = tasks.first() {
                                            let extra = if tasks.len() > 1 {
                                                format!(" (+{})", tasks.len() - 1)
                                            } else {
                                                String::new()
                                            };
                                            (format!("{win} {wait} · {pct} · {}{extra}", first.text), 1)
                                        } else {
                                            (format!("{win} resets {wait} · {pct} left"), 2)
                                        };
                                        if pick.as_ref().is_none_or(|p| reset_at - now < p.0) {
                                            pick = Some((reset_at - now, short.clone(), msg, kind, key));
                                        }
                                        break;
                                    }
                                }
                            }
                            if let Some((_, short, msg, kind, key)) = pick {
                                fired.insert(key);
                                // Keep fired history bounded across weeks.
                                if fired.len() > 128 {
                                    fired.retain(|k| k.2 > now);
                                }
                                Some((short, msg, kind))
                            } else {
                                None
                            }
                        })
                    });
                    if let Some((short, msg, kind)) = alert {
                        let _ = show_island_toast_kind_safe(short, msg, kind);
                    }
                    sync_reminder_timer();
                }
                TIMER_TICKER => {
                    let mut pt = POINT::default();
                    let mut wr = RECT::default();
                    let cursor_inside = unsafe {
                        GetCursorPos(&mut pt).is_ok()
                            && windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut wr).is_ok()
                            && pt.x >= wr.left
                            && pt.x <= wr.right
                            && pt.y >= wr.top
                            && pt.y <= wr.bottom
                    };
                    enum TickerAct {
                        Tick,
                        Stop,
                        Collapse,
                    }
                    let act = RT.with(|c| {
                        let mut guard = c.borrow_mut();
                        let Some(rt) = guard.as_mut() else {
                            return TickerAct::Stop;
                        };
                        if rt.state.panel_visible
                            || !rt.state.edge_hovered
                            || !rt.state.config.general.show_news
                            || !rt.state.news.as_ref().is_some_and(|n| n.has_items())
                        {
                            return TickerAct::Stop;
                        }
                        if !cursor_inside && !rt.state.menu_open && rt.state.island_morph >= 0.99 {
                            rt.state.edge_hovered = false;
                            rt.state.island_leave_pending = false;
                            return TickerAct::Collapse;
                        }
                        if rt.state.island_morph >= 0.68 {
                            rt.state.news_scroll_px += 2.1; // ~42 px/s smooth marquee
                            return TickerAct::Tick;
                        }
                        TickerAct::Tick
                    });
                    match act {
                        TickerAct::Tick => position_edge_safe(),
                        TickerAct::Stop => {
                            let _ = KillTimer(hwnd, TIMER_TICKER);
                        }
                        TickerAct::Collapse => {
                            let _ = KillTimer(hwnd, TIMER_TICKER);
                            begin_morph(hwnd, false);
                        }
                    }
                }
                _ => {}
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
                    let p_hwnd = RT.with(|c| c.borrow().as_ref().map(|r| (r.panel_hwnd, r.state.panel_visible)));
                    if let Some((ph, true)) = p_hwnd {
                        let _ = InvalidateRect(ph, None, false);
                    }
                }
            }
            LRESULT(0)
        }
        WM_NCHITTEST_MSG => {
            let hit = DefWindowProcW(hwnd, msg, wparam, lparam);
            hit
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

            let (drag_p, start_expand) = RT.with(|c| {
                let mut guard = c.borrow_mut();
                let Some(rt) = guard.as_mut() else {
                    return (None, false);
                };
                if rt.state.edge_dragging && rt.state.config.general.edge_button != EdgePosition::Island {
                    let dy = pt.y - rt.state.edge_drag_start_y;
                    if dy.abs() > 5 {
                        rt.state.edge_drag_moved = true;
                    }
                    if rt.state.edge_drag_moved && usable_h > 100.0 {
                        rt.state.config.general.edge_y_ratio =
                            (rt.state.edge_drag_orig_ratio + (dy as f32) / usable_h)
                                .clamp(0.0, 1.0);
                        return (Some(compute_edge_placement(rt)), false);
                    }
                } else {
                    if rt.state.island_leave_pending {
                        rt.state.island_leave_pending = false;
                        let _ = KillTimer(hwnd, TIMER_LEAVE);
                    }
                    if !rt.state.edge_hovered && !rt.state.panel_visible {
                        rt.state.edge_hovered = true;
                        if rt.state.config.general.edge_button == EdgePosition::Island {
                            return (None, true);
                        }
                        return (Some(compute_edge_placement(rt)), false);
                    }
                }
                (None, false)
            });

            if let Some(p) = drag_p {
                apply_edge_placement(p);
            } else if start_expand {
                refresh_media_safe();
                spawn_usage_fetch(Check::Passive);
                spawn_weather_fetch(false);
                spawn_news_fetch(false);
                begin_morph(hwnd, true);
            }
            if let Ok(cur) = LoadCursorW(None, IDC_HAND) {
                SetCursor(cur);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            let (leave_ms, is_island, should_hide_edge) = RT.with(|c| {
                let mut guard = c.borrow_mut();
                let Some(rt) = guard.as_mut() else {
                    return (0, false, false);
                };
                if rt.state.edge_dragging || rt.state.menu_open || !rt.state.edge_hovered {
                    return (0, false, false);
                }
                if rt.state.config.general.edge_button == EdgePosition::Island {
                    let delay = rt.state.config.general.hover_leave_ms;
                    if delay > 0 {
                        rt.state.island_leave_pending = true;
                        return (delay, true, false);
                    }
                    rt.state.edge_hovered = false;
                    return (0, true, false);
                }
                rt.state.edge_hovered = false;
                (0, false, true)
            });
            if is_island {
                if leave_ms > 0 {
                    let _ = SetTimer(hwnd, TIMER_LEAVE, leave_ms, None);
                } else {
                    begin_morph(hwnd, false);
                }
            } else if should_hide_edge {
                position_edge_safe();
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            RT.with(|c| {
                if let Some(rt) = c.borrow_mut().as_mut() {
                    if rt.state.config.general.edge_button != EdgePosition::Island {
                        rt.state.edge_dragging = true;
                        rt.state.edge_drag_moved = false;
                        rt.state.edge_drag_start_y = pt.y;
                        rt.state.edge_drag_orig_ratio = rt.state.config.general.edge_y_ratio;
                    } else {
                        rt.state.edge_dragging = false;
                        rt.state.edge_drag_moved = false;
                    }
                }
            });
            let _ = SetCapture(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            let lx_ly = {
                let px = (lparam.0 & 0xFFFF) as u16 as i16 as f32;
                let py = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as f32;
                RT.with(|c| {
                    let guard = c.borrow();
                    let rt = guard.as_ref()?;
                    let scale = rt.state.edge_dpi_scale.max(0.5);
                    Some((px / scale, py / scale))
                })
            };
            // Check clickable media, reminder, and news rows inside the expanded Dynamic Island.
            enum IslandHit {
                Media(u8),
                Reminder(u64),
                NewsAt(f32),
            }
            let island_hit = lx_ly.and_then(|(lx, ly)| {
                RT.with(|c| {
                    let guard = c.borrow();
                    let rt = guard.as_ref()?;
                    if rt.state.config.general.edge_button != EdgePosition::Island
                        || rt.state.island_morph < 0.68
                        || rt.state.panel_visible
                    {
                        return None;
                    }
                    let (_, work) = resolve_monitor_work_area(&rt.state.config.general.island_monitor, None);
                    let scale = rt.state.edge_dpi_scale.max(0.5);
                    let max_lw = ((work.right - work.left) as f32 / scale - 24.0).max(74.0);
                    let b = compute_island_bands(&rt.state, max_lw);
                    if b.show_media {
                        if b.media_prev.contains(lx, ly) {
                            return Some(IslandHit::Media(0));
                        } else if b.media_play.contains(lx, ly) {
                            return Some(IslandHit::Media(1));
                        } else if b.media_next.contains(lx, ly) {
                            return Some(IslandHit::Media(2));
                        }
                    }
                    if b.show_reminder && b.reminder_rect.contains(lx, ly) {
                        if let Some(r) = rt.state.reminders.top_active() {
                            return Some(IslandHit::Reminder(r.id));
                        }
                    }
                    if b.show_news && b.news_rect.contains(lx, ly) {
                        return Some(IslandHit::NewsAt(lx - (b.news_rect.x + 28.0)));
                    }
                    None
                })
            });
            if let Some(hit) = island_hit {
                match hit {
                    IslandHit::Media(op) => {
                        match op {
                            0 => media_prev(),
                            1 => media_play_pause(),
                            _ => media_next(),
                        }
                        let _ = SetTimer(hwnd, TIMER_MEDIA_REFRESH, 450, None);
                    }
                    IslandHit::Reminder(id) => {
                        RT.with(|c| {
                            if let Some(rt) = c.borrow_mut().as_mut() {
                                if rt.state.reminders.toggle_done(id) {
                                    if let Some(dir) = rt.state.config_path.parent() {
                                        rt.state.reminders.save(dir);
                                    }
                                    rt.state.rebuild_displayed();
                                }
                            }
                        });
                        sync_reminder_timer();
                        position_edge_safe();
                    }
                    IslandHit::NewsAt(local_x) => {
                        let url_opt = RT.with(|c| {
                            let mut guard = c.borrow_mut();
                            let rt = guard.as_mut()?;
                            let n = rt.state.news.as_ref()?;
                            let items = n.items.clone();
                            let fetched = n.fetched_at;
                            let scroll = rt.state.news_scroll_px;
                            rt.renderer.news_url_at(fetched, &items, scroll, local_x)
                        });
                        if let Some(url) = url_opt {
                            let _ = crate::launcher::open_url_safe(hwnd, &url);
                        } else {
                            spawn_news_fetch(true);
                        }
                    }
                }
                return LRESULT(0);
            }
            let should_toggle = RT.with(|c| {
                let mut guard = c.borrow_mut();
                let rt = guard.as_mut()?;
                if rt.state.config.general.edge_button == EdgePosition::Island {
                    if let Some((_badge, _)) = rt.state.island_toast.take() {
                        let _ = KillTimer(hwnd, TIMER_TOAST);
                        let target_page = match rt.state.island_toast_kind {
                            1 => "__tasks__",
                            2 => "tokengauge",
                            _ => "__sessions__",
                        };
                        if let Some(idx) = rt.state.pages.iter().position(|p| p.id == target_page) {
                            rt.state.active_page = idx;
                            rt.state.search_query.clear();
                            rt.state.rebuild_displayed();
                        }
                    }
                    rt.state.island_morph = 0.0;
                    rt.state.island_leave_pending = false;
                    rt.state.edge_hovered = false;
                    let _ = KillTimer(hwnd, TIMER_ANIM);
                    let _ = KillTimer(hwnd, TIMER_LEAVE);
                    let _ = KillTimer(hwnd, TIMER_TICKER);
                    return Some(true);
                }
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
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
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
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
