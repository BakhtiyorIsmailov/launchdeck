//! Dynamic Island companion Quick Tasks & Notes bubble and native fast-capture popup.
//! Writes straight to `reminders.tsv` so the `Tasks` tab, Island reminder row, and timers stay synced.
//! Zero polling; hides automatically during fullscreen games/movies (`0.00%` idle CPU).
use crate::commands::parse_duration_secs;
use crate::config::wide_null;
use crate::reminders::{format_reminder_line, EntryKind, ReminderItem};
use crate::theme::Theme;
use crate::win_edge::{position_edge_safe, sync_reminder_timer};
use crate::win_shell::{
    apply_dwm_chrome, get_monitor_dpi_scale, is_foreground_fullscreen, resolve_monitor_work_area,
};
use crate::RT;
use std::cell::Cell;
use std::mem::size_of;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint,
    FillRect, InvalidateRect, RoundRect, SelectObject, SetBkColor, SetBkMode, SetTextColor,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DEFAULT_QUALITY, DT_CENTER, DT_END_ELLIPSIS,
    DT_LEFT, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_BOLD, FW_NORMAL, HBRUSH,
    HFONT, HDC, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, TRANSPARENT,
};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClientRect, GetWindowTextLengthW, GetWindowTextW,
    LoadCursorW, RegisterClassExW, SendMessageW, SetForegroundWindow, SetWindowPos,
    SetWindowTextW, ShowWindow, HWND_TOPMOST, IDC_HAND, MSG, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SW_HIDE, SW_SHOW, WM_ACTIVATE, WM_CREATE, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_MOUSEMOVE, WM_PAINT, WNDCLASSEXW, WS_CHILD, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
const WM_CTLCOLOREDIT: u32 = 0x0133;
const EM_SETCUEBANNER: u32 = 0x1501;
const ES_AUTOHSCROLL: u32 = 0x0080;
const ES_LEFT: u32 = 0x0000;
const VK_RETURN: usize = 0x0D;
const VK_ESCAPE: usize = 0x1B;
const MAX_PREVIEW_ROWS: usize = 4;

thread_local! {
    static QUICK_HWND: Cell<isize> = const { Cell::new(0) };
    static POP_HWND: Cell<isize> = const { Cell::new(0) };
    static EDIT_HWND: Cell<isize> = const { Cell::new(0) };
    static EDIT_BG: Cell<isize> = const { Cell::new(0) };
    static FONT_REG: Cell<isize> = const { Cell::new(0) };
    static FONT_BOLD: Cell<isize> = const { Cell::new(0) };
    static FONT_DPI: Cell<u32> = const { Cell::new(0) };
    static MODE: Cell<u8> = const { Cell::new(0) }; // 0=Todo, 1=Note, 2=Remind
    static POP_OPEN: Cell<bool> = const { Cell::new(false) };
    static PILL_HOVER: Cell<bool> = const { Cell::new(false) };
}

fn rgb_cr(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

fn get_fonts(scale: f32) -> (HFONT, HFONT) {
    let dpi_key = (scale * 96.0).round() as u32;
    let cur = FONT_DPI.with(|d| d.get());
    if cur == dpi_key && FONT_REG.with(|f| f.get()) != 0 {
        return (
            HFONT(FONT_REG.with(|f| f.get()) as *mut _),
            HFONT(FONT_BOLD.with(|f| f.get()) as *mut _),
        );
    }
    unsafe {
        let old_r = FONT_REG.with(|f| f.get());
        let old_b = FONT_BOLD.with(|f| f.get());
        if old_r != 0 {
            let _ = DeleteObject(HFONT(old_r as *mut _));
        }
        if old_b != 0 {
            let _ = DeleteObject(HFONT(old_b as *mut _));
        }
        let h_reg = -((12.5 * scale).round() as i32);
        let h_bold = -((11.5 * scale).round() as i32);
        let face = wide_null("Segoe UI");
        let fr = CreateFontW(
            h_reg, 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0, DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32, CLIP_DEFAULT_PRECIS.0 as u32, DEFAULT_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32, PCWSTR(face.as_ptr()),
        );
        let fb = CreateFontW(
            h_bold, 0, 0, 0, FW_BOLD.0 as i32, 0, 0, 0, DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32, CLIP_DEFAULT_PRECIS.0 as u32, DEFAULT_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32, PCWSTR(face.as_ptr()),
        );
        FONT_REG.with(|f| f.set(fr.0 as isize));
        FONT_BOLD.with(|f| f.set(fb.0 as isize));
        FONT_DPI.with(|d| d.set(dpi_key));
        (fr, fb)
    }
}

fn fill_solid(hdc: HDC, r: RECT, col: COLORREF) {
    unsafe {
        let br = CreateSolidBrush(col);
        FillRect(hdc, &r, br);
        let _ = DeleteObject(br);
    }
}

fn draw_pill(hdc: HDC, r: RECT, rad: i32, fill: COLORREF, border: COLORREF) {
    unsafe {
        let br = CreateSolidBrush(fill);
        let pen = CreatePen(PS_SOLID, 1, border);
        let ob = SelectObject(hdc, br);
        let op = SelectObject(hdc, pen);
        let _ = RoundRect(hdc, r.left, r.top, r.right, r.bottom, rad, rad);
        SelectObject(hdc, ob);
        SelectObject(hdc, op);
        let _ = DeleteObject(br);
        let _ = DeleteObject(pen);
    }
}

fn draw_text(hdc: HDC, s: &str, mut r: RECT, col: COLORREF, font: HFONT, align: u32) {
    let mut w: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, col);
        let old = SelectObject(hdc, font);
        let _ = DrawTextW(
            hdc,
            &mut w,
            &mut r,
            windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT(
                align | DT_VCENTER.0 | DT_SINGLELINE.0 | DT_END_ELLIPSIS.0,
            ),
        );
        SelectObject(hdc, old);
    }
}

pub fn init_quick_windows(hinstance: HINSTANCE) {
    unsafe {
        let q_class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(quick_pill_proc),
            hInstance: hinstance,
            hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
            lpszClassName: w!("LaunchDeckQuickClass"),
            ..Default::default()
        };
        RegisterClassExW(&q_class);

        let p_class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(quick_pop_proc),
            hInstance: hinstance,
            hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
            lpszClassName: w!("LaunchDeckQuickPopClass"),
            ..Default::default()
        };
        RegisterClassExW(&p_class);

        if let Ok(qh) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("LaunchDeckQuickClass"),
            w!("Quick Tasks"),
            WS_POPUP,
            0, 0, 28, 28, None, None, hinstance, None,
        ) {
            QUICK_HWND.with(|h| h.set(qh.0 as isize));
        }

        if let Ok(ph) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("LaunchDeckQuickPopClass"),
            w!("Fast Task / Note"),
            WS_POPUP,
            0, 0, 320, 140, None, None, hinstance, None,
        ) {
            POP_HWND.with(|h| h.set(ph.0 as isize));
            let eh = CreateWindowExW(
                Default::default(),
                w!("EDIT"),
                w!(""),
                WS_CHILD | WS_VISIBLE | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL | ES_LEFT),
                12, 12, 232, 24, ph, None, hinstance, None,
            );
            if let Ok(edit) = eh {
                EDIT_HWND.with(|h| h.set(edit.0 as isize));
                let cue = wide_null("Task, note: ..., 15m ..., or CL 5h / CX 7d ...");
                let _ = SendMessageW(edit, EM_SETCUEBANNER, WPARAM(1), LPARAM(cue.as_ptr() as isize));
            }
        }
    }
    position_quick_safe();
}

/// Intercepts `Enter` and `Esc` inside the Quick Capture `EDIT` box directly in the message loop.
pub fn handle_quick_msg(msg: &MSG) -> bool {
    let edit_raw = EDIT_HWND.with(|h| h.get());
    if edit_raw == 0 || !POP_OPEN.with(|p| p.get()) || msg.hwnd.0 as isize != edit_raw {
        return false;
    }
    if msg.message == WM_KEYDOWN {
        match msg.wParam.0 {
            VK_RETURN => {
                submit_input();
                return true;
            }
            VK_ESCAPE => {
                hide_popup();
                return true;
            }
            _ => {}
        }
    }
    false
}

fn preview_items() -> Vec<ReminderItem> {
    RT.with(|c| {
        let guard = c.borrow();
        let Some(rt) = guard.as_ref() else { return Vec::new() };
        rt.state
            .reminders
            .items
            .iter()
            .filter(|r| !r.done)
            .take(MAX_PREVIEW_ROWS)
            .cloned()
            .collect()
    })
}

fn popup_logical_height(rows: usize) -> f32 {
    if rows == 0 {
        98.0
    } else {
        76.0 + (rows as f32) * 24.0 + 24.0
    }
}

pub fn position_quick_safe() {
    let q_raw = QUICK_HWND.with(|h| h.get());
    if q_raw == 0 {
        return;
    }
    let qh = HWND(q_raw as *mut _);
    let info = RT.with(|c| {
        let guard = c.borrow();
        let rt = guard.as_ref()?;
        let g = &rt.state.config.general;
        if !g.show_quick_tasks || rt.state.panel_visible {
            return Some((false, 0, 0, 0, 0, 0usize, false, Theme::from_name(&g.theme)));
        }
        let (target_mon, work) = resolve_monitor_work_area(&g.island_monitor, None);
        if is_foreground_fullscreen(rt.panel_hwnd, rt.edge_hwnd, target_mon) {
            return Some((false, 0, 0, 0, 0, 0usize, false, Theme::from_name(&g.theme)));
        }
        // Always derive scale directly from the target monitor so stale HWND DPI after display/scale switches never shrinks the bubble.
        let scale = get_monitor_dpi_scale(target_mon).max(0.5);
        let count = rt.state.reminders.active_actionable_count();
        let has_due = !rt.state.reminders.due_now_items().is_empty();
        let lw = if count > 0 { 44.0 } else { 22.0 };
        let lh = 22.0;
        let px_w = (lw * scale).round() as i32;
        let px_h = (lh * scale).round() as i32;
        let (x, y) = if g.edge_button == crate::config::EdgePosition::Island {
            // Hide while the Island is expanding/expanded or showing a toast so nothing collides.
            if rt.state.island_morph > 0.05 || rt.state.island_target_expanded || rt.state.island_toast.is_some() {
                return Some((false, 0, 0, 0, 0, 0usize, false, Theme::from_name(&g.theme)));
            }
            // Anchor straight to `edge_hwnd`'s live rect when available (stays exact across weather/media/DPI changes).
            let mut er = RECT::default();
            let got_edge = unsafe {
                windows::Win32::UI::WindowsAndMessaging::GetWindowRect(rt.edge_hwnd, &mut er).is_ok()
            } && er.right > er.left && er.bottom > er.top;
            let (island_left, island_top, island_h) = if got_edge {
                (er.left, er.top, (er.bottom - er.top) as f32 / scale)
            } else {
                let max_lw = ((work.right - work.left) as f32 / scale - 24.0).max(74.0);
                let (idle_w, idle_h) = crate::win_edge::idle_dims(rt, max_lw);
                let center_x = (work.left + work.right) / 2;
                let left = center_x - (idle_w * scale * 0.5).round() as i32;
                let top = if g.island_style == "notch" {
                    work.top
                } else {
                    work.top + (4.0 * scale).round() as i32
                };
                (left, top, idle_h)
            };
            // Island renderer leaves `3.0` logical px transparent `pad_x`, so `1.0` here yields a crisp ~4px visual gap.
            let gap = (1.0 * scale).round() as i32;
            let edge_pad = (8.0 * scale).round() as i32;
            let bx = (island_left - gap - px_w).max(work.left + edge_pad);
            let pill_inner_top = if g.island_style == "notch" { 0.0 } else { 2.0 };
            let pill_inner_h = (island_h - if g.island_style == "notch" { 5.0 } else { 7.0 }).max(18.0);
            let by = island_top + ((pill_inner_top + (pill_inner_h - lh) * 0.5) * scale).round() as i32;
            (bx, by)
        } else {
            (work.left + (8.0 * scale).round() as i32, work.top + (4.0 * scale).round() as i32)
        };
        Some((true, x, y, px_w, px_h, count, has_due, Theme::from_name(&g.theme)))
    });
    let Some((vis, x, y, w, h, _count, has_due, theme)) = info else { return };
    if !vis {
        hide_popup();
        unsafe {
            let _ = ShowWindow(qh, SW_HIDE);
        }
        return;
    }
    unsafe {
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            qh, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as *const _, size_of::<u32>() as u32,
        );
        let rim = if has_due {
            COLORREF(0x0B9EF5) // RGB(245, 158, 11) amber
        } else if PILL_HOVER.with(|hv| hv.get()) {
            COLORREF(0xFF8B5C)
        } else if theme.is_light {
            COLORREF(0xCBD5E1)
        } else {
            COLORREF(0x41352A)
        };
        let _ = DwmSetWindowAttribute(
            qh, DWMWA_BORDER_COLOR, &rim as *const _ as *const _, size_of::<COLORREF>() as u32,
        );
        let _ = SetWindowPos(qh, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        let _ = InvalidateRect(qh, None, false);
    }
}

fn layout_popup() {
    let p_raw = POP_HWND.with(|h| h.get());
    let e_raw = EDIT_HWND.with(|h| h.get());
    if p_raw == 0 || e_raw == 0 {
        return;
    }
    let ph = HWND(p_raw as *mut _);
    let eh = HWND(e_raw as *mut _);
    let rows = preview_items().len();
    let cfg = RT.with(|c| {
        let guard = c.borrow();
        let rt = guard.as_ref()?;
        let g = &rt.state.config.general;
        let (target_mon, work) = resolve_monitor_work_area(&g.island_monitor, None);
        let scale = get_monitor_dpi_scale(target_mon).max(0.5);
        let mut er = RECT::default();
        let got_edge = unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetWindowRect(rt.edge_hwnd, &mut er).is_ok()
        } && er.right > er.left && rt.state.island_morph < 0.05 && rt.state.island_toast.is_none();
        let island_left = if got_edge {
            er.left
        } else {
            let max_lw = ((work.right - work.left) as f32 / scale - 24.0).max(74.0);
            let idle_w = crate::win_edge::idle_dims(rt, max_lw).0;
            (work.left + work.right) / 2 - (idle_w * scale * 0.5).round() as i32
        };
        Some((work, g.edge_button == crate::config::EdgePosition::Island, island_left, scale, Theme::from_name(&g.theme)))
    });
    let Some((work, is_island, island_left, scale, theme)) = cfg else { return };
    let px_w = (324.0 * scale).round() as i32;
    let px_h = (popup_logical_height(rows) * scale).round() as i32;
    let pad = (8.0 * scale).round() as i32;
    let x = if is_island {
        let gap = (1.0 * scale).round() as i32;
        (island_left - gap - px_w).clamp(work.left + pad, (work.right - px_w - pad).max(work.left + pad))
    } else {
        work.left + pad
    };
    let y = work.top + (34.0 * scale).round() as i32;
    let (fr, _) = get_fonts(scale);

    apply_dwm_chrome(ph, &theme);
    unsafe {
        let _ = SetWindowPos(ph, HWND_TOPMOST, x, y, px_w, px_h, SWP_SHOWWINDOW);
        let ex = (14.0 * scale).round() as i32;
        let ey = (15.0 * scale).round() as i32;
        let ew = ((324.0 - 14.0 - 66.0) * scale).round() as i32;
        let eh_px = (22.0 * scale).round() as i32;
        let _ = SetWindowPos(eh, HWND_TOPMOST, ex, ey, ew, eh_px, SWP_SHOWWINDOW);
        let _ = SendMessageW(eh, 0x0030 /* WM_SETFONT */, WPARAM(fr.0 as usize), LPARAM(1));
        let _ = InvalidateRect(ph, None, false);
    }
}

fn show_popup() {
    let p_raw = POP_HWND.with(|h| h.get());
    let e_raw = EDIT_HWND.with(|h| h.get());
    if p_raw == 0 || e_raw == 0 {
        return;
    }
    POP_OPEN.with(|o| o.set(true));
    layout_popup();
    unsafe {
        let ph = HWND(p_raw as *mut _);
        let eh = HWND(e_raw as *mut _);
        let _ = ShowWindow(ph, SW_SHOW);
        let _ = SetForegroundWindow(ph);
        let _ = SetFocus(eh);
    }
}

pub fn hide_popup() {
    if !POP_OPEN.with(|o| o.get()) {
        return;
    }
    POP_OPEN.with(|o| o.set(false));
    let p_raw = POP_HWND.with(|h| h.get());
    if p_raw != 0 {
        unsafe {
            let _ = ShowWindow(HWND(p_raw as *mut _), SW_HIDE);
        }
    }
}

fn toggle_popup() {
    if POP_OPEN.with(|o| o.get()) {
        hide_popup();
    } else {
        show_popup();
    }
}

fn parse_smart_input(raw: &str, default_mode: u8) -> (EntryKind, String) {
    let t = raw.trim();
    let low = t.to_ascii_lowercase();
    if let Some(rest) = low.strip_prefix("note ") {
        let orig = t[t.len() - rest.len()..].trim();
        return (EntryKind::Note, orig.to_string());
    }
    if let Some(rest) = low.strip_prefix("n: ") {
        let orig = t[t.len() - rest.len()..].trim();
        return (EntryKind::Note, orig.to_string());
    }
    if let Some(rest) = low.strip_prefix("rem ").or_else(|| low.strip_prefix("remind ")) {
        let orig = t[t.len() - rest.len()..].trim();
        return (EntryKind::Reminder, orig.to_string());
    }
    if let Some(rest) = low.strip_prefix("todo ").or_else(|| low.strip_prefix("task ")) {
        let orig = t[t.len() - rest.len()..].trim();
        return (EntryKind::Todo, orig.to_string());
    }
    if let Some((tok, _)) = t.split_once(' ') {
        let is_clock = tok.split_once(':').is_some_and(|(h, m)| {
            !h.is_empty() && m.len() == 2 && h.parse::<u8>().is_ok() && m.parse::<u8>().is_ok()
        });
        if parse_duration_secs(tok).is_some() || is_clock {
            return (EntryKind::Reminder, t.to_string());
        }
    }
    let kind = match default_mode {
        1 => EntryKind::Note,
        2 => EntryKind::Reminder,
        _ => EntryKind::Todo,
    };
    (kind, t.to_string())
}

fn submit_input() {
    let e_raw = EDIT_HWND.with(|h| h.get());
    if e_raw == 0 {
        return;
    }
    let eh = HWND(e_raw as *mut _);
    let len = unsafe { GetWindowTextLengthW(eh) };
    if len <= 0 {
        return;
    }
    let mut buf = vec![0u16; (len + 1) as usize];
    let got = unsafe { GetWindowTextW(eh, &mut buf) };
    let text = String::from_utf16_lossy(&buf[..got as usize]).trim().to_string();
    if text.is_empty() {
        return;
    }
    let (kind, payload) = parse_smart_input(&text, MODE.with(|m| m.get()));
    let changed = RT.with(|c| {
        let mut guard = c.borrow_mut();
        let Some(rt) = guard.as_mut() else { return false };
        let off = (rt.state.config.monitor.utc_offset_hours * 3600.0) as i64;
        if rt.state.reminders.add_typed(kind, &payload, off).is_some() {
            if let Some(dir) = rt.state.config_path.parent() {
                rt.state.reminders.save(dir);
            }
            rt.state.rebuild_pages();
            rt.state.rebuild_displayed();
            return true;
        }
        false
    });
    if changed {
        unsafe {
            let empty = wide_null("");
            let _ = SetWindowTextW(eh, PCWSTR(empty.as_ptr()));
        }
        sync_reminder_timer();
        position_edge_safe();
        position_quick_safe();
        layout_popup();
    }
}

unsafe extern "system" fn quick_pill_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => {
            if !PILL_HOVER.with(|h| h.get()) {
                PILL_HOVER.with(|h| h.set(true));
                let mut tme = windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT {
                    cbSize: size_of::<windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT>() as u32,
                    dwFlags: windows::Win32::UI::Input::KeyboardAndMouse::TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::TrackMouseEvent(&mut tme);
                position_quick_safe();
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            PILL_HOVER.with(|h| h.set(false));
            position_quick_safe();
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            toggle_popup();
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let (count, has_due, is_light) = RT.with(|c| {
                c.borrow()
                    .as_ref()
                    .map(|rt| {
                        (
                            rt.state.reminders.active_actionable_count(),
                            !rt.state.reminders.due_now_items().is_empty(),
                            Theme::from_name(&rt.state.config.general.theme).is_light,
                        )
                    })
                    .unwrap_or((0, false, false))
            });
            let bg = if is_light { rgb_cr(248, 250, 252) } else { rgb_cr(11, 13, 18) };
            let fg = if has_due {
                rgb_cr(245, 158, 11)
            } else if is_light {
                rgb_cr(30, 41, 59)
            } else {
                rgb_cr(226, 232, 240)
            };
            fill_solid(hdc, rc, bg);
            let scale = RT.with(|c| {
                c.borrow()
                    .as_ref()
                    .map(|rt| {
                        let (mon, _) = resolve_monitor_work_area(&rt.state.config.general.island_monitor, None);
                        get_monitor_dpi_scale(mon)
                    })
                    .unwrap_or(1.0)
            }).max(0.5);
            let (_, fb) = get_fonts(scale);
            let txt = if count > 0 { format!("+ {count}") } else { "+".to_string() };
            draw_text(hdc, &txt, rc, fg, fb, DT_CENTER.0);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            position_quick_safe();
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn quick_pop_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => {
            let br = CreateSolidBrush(rgb_cr(21, 25, 34));
            EDIT_BG.with(|b| b.set(br.0 as isize));
            LRESULT(0)
        }
        WM_DESTROY => {
            let b = EDIT_BG.with(|x| x.get());
            if b != 0 {
                let _ = DeleteObject(HBRUSH(b as *mut _));
                EDIT_BG.with(|x| x.set(0));
            }
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut _);
            SetTextColor(hdc, rgb_cr(241, 245, 249));
            SetBkColor(hdc, rgb_cr(21, 25, 34));
            let b = EDIT_BG.with(|x| x.get());
            LRESULT(b)
        }
        WM_ACTIVATE => {
            let active = (wparam.0 & 0xFFFF) != 0;
            if !active {
                let other = HWND(lparam.0 as *mut _);
                let eh = HWND(EDIT_HWND.with(|h| h.get()) as *mut _);
                let qh = HWND(QUICK_HWND.with(|h| h.get()) as *mut _);
                if other != eh && other != qh {
                    hide_popup();
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let px = (lparam.0 & 0xFFFF) as u16 as i16 as f32;
            let py = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as f32;
            let scale = RT.with(|c| {
                c.borrow()
                    .as_ref()
                    .map(|rt| {
                        let (mon, _) = resolve_monitor_work_area(&rt.state.config.general.island_monitor, None);
                        get_monitor_dpi_scale(mon)
                    })
                    .unwrap_or(1.0)
            }).max(0.5);
            let lx = px / scale;
            let ly = py / scale;

            // Add button
            if (264.0..=312.0).contains(&lx) && (10.0..=40.0).contains(&ly) {
                submit_input();
                return LRESULT(0);
            }
            // Mode pills: To-Do | Note | Remind
            if (48.0..=69.0).contains(&ly) {
                let new_m = if (12.0..=78.0).contains(&lx) {
                    Some(0u8)
                } else if (84.0..=146.0).contains(&lx) {
                    Some(1u8)
                } else if (152.0..=222.0).contains(&lx) {
                    Some(2u8)
                } else {
                    None
                };
                if let Some(m) = new_m {
                    MODE.with(|c| c.set(m));
                    let _ = InvalidateRect(hwnd, None, false);
                    let eh = HWND(EDIT_HWND.with(|h| h.get()) as *mut _);
                    let _ = SetFocus(eh);
                }
                return LRESULT(0);
            }
            // Preview rows: click to toggle done (or copy note)
            let rows = preview_items();
            if ly >= 76.0 {
                let idx = ((ly - 76.0) / 24.0) as usize;
                if let Some(item) = rows.get(idx) {
                    if item.kind == EntryKind::Note {
                        let _ = crate::launcher::copy_text_to_clipboard(hwnd, &item.text);
                        hide_popup();
                    } else {
                        let changed = RT.with(|c| {
                            let mut guard = c.borrow_mut();
                            let Some(rt) = guard.as_mut() else { return false };
                            if rt.state.reminders.toggle_done(item.id) {
                                if let Some(dir) = rt.state.config_path.parent() {
                                    rt.state.reminders.save(dir);
                                }
                                rt.state.rebuild_pages();
                                rt.state.rebuild_displayed();
                                return true;
                            }
                            false
                        });
                        if changed {
                            sync_reminder_timer();
                            position_edge_safe();
                            position_quick_safe();
                            layout_popup();
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let scale = RT.with(|c| {
                c.borrow()
                    .as_ref()
                    .map(|rt| {
                        let (mon, _) = resolve_monitor_work_area(&rt.state.config.general.island_monitor, None);
                        get_monitor_dpi_scale(mon)
                    })
                    .unwrap_or(1.0)
            }).max(0.5);
            let (fr, fb) = get_fonts(scale);
            let r_px = |x: f32, y: f32, w: f32, h: f32| RECT {
                left: (x * scale).round() as i32,
                top: (y * scale).round() as i32,
                right: ((x + w) * scale).round() as i32,
                bottom: ((y + h) * scale).round() as i32,
            };
            let rad = (10.0 * scale).round() as i32;

            fill_solid(hdc, rc, rgb_cr(11, 13, 18));
            // Input box frame
            draw_pill(hdc, r_px(10.0, 10.0, 248.0, 31.0), rad, rgb_cr(21, 25, 34), rgb_cr(51, 65, 85));
            // Add button
            draw_pill(hdc, r_px(264.0, 10.0, 48.0, 31.0), rad, rgb_cr(34, 197, 94), rgb_cr(34, 197, 94));
            draw_text(hdc, "Add", r_px(264.0, 10.0, 48.0, 31.0), rgb_cr(10, 18, 12), fb, DT_CENTER.0);

            // Mode chips
            let cur_mode = MODE.with(|m| m.get());
            for (idx, lbl, x, w, col) in [
                (0u8, "To-Do", 12.0, 66.0, rgb_cr(56, 189, 248)),
                (1u8, "Note", 84.0, 62.0, rgb_cr(167, 139, 250)),
                (2u8, "Remind", 152.0, 70.0, rgb_cr(245, 158, 11)),
            ] {
                let active = cur_mode == idx;
                let fill = if active { rgb_cr(30, 41, 59) } else { rgb_cr(17, 21, 30) };
                let rim = if active { col } else { rgb_cr(45, 55, 72) };
                draw_pill(hdc, r_px(x, 48.0, w, 21.0), (10.0 * scale).round() as i32, fill, rim);
                draw_text(hdc, lbl, r_px(x, 48.0, w, 21.0), if active { col } else { rgb_cr(148, 163, 184) }, fb, DT_CENTER.0);
            }

            let (rows, use_24h, off, snap_opt) = RT.with(|c| {
                let guard = c.borrow();
                let Some(rt) = guard.as_ref() else { return (Vec::new(), true, 0, None) };
                let list: Vec<ReminderItem> = rt
                    .state
                    .reminders
                    .items
                    .iter()
                    .filter(|r| !r.done)
                    .take(MAX_PREVIEW_ROWS)
                    .cloned()
                    .collect();
                (
                    list,
                    rt.state.config.general.clock_24h,
                    (rt.state.config.monitor.utc_offset_hours * 3600.0) as i64,
                    rt.state.usage.clone(),
                )
            });
            let now = crate::usage::unix_now();

            for (i, item) in rows.iter().enumerate() {
                let ry = 76.0 + (i as f32) * 24.0;
                let (tag, col, text) = if !item.target.is_empty() {
                    let short = item.target.split_once(':').map(|(a, _)| a).unwrap_or("AI");
                    let live = snap_opt
                        .as_ref()
                        .filter(|s| s.online)
                        .and_then(|s| crate::usage::quota_window_for(s, &item.target));
                    let lbl = if let Some((_, _, left, reset_at)) = live {
                        let wait = crate::usage::time_until_short_at(reset_at, now).unwrap_or_else(|| "now".into());
                        format!("{wait} · {} · {}", crate::usage::fmt_pct(left), item.text)
                    } else {
                        format!("{} · {}", crate::reminders::format_target_tag(&item.target), item.text)
                    };
                    (short, rgb_cr(245, 158, 11), lbl)
                } else {
                    match item.kind {
                        EntryKind::Reminder => {
                            let (l, due) = format_reminder_line(item, use_24h, off);
                            ("RM", if due { rgb_cr(245, 158, 11) } else { rgb_cr(251, 191, 36) }, l)
                        }
                        EntryKind::Todo => ("TD", rgb_cr(56, 189, 248), item.text.clone()),
                        EntryKind::Note => ("NT", rgb_cr(167, 139, 250), item.text.clone()),
                    }
                };
                draw_pill(hdc, r_px(12.0, ry + 3.0, 26.0, 16.0), (6.0 * scale).round() as i32, rgb_cr(24, 30, 42), col);
                draw_text(hdc, tag, r_px(12.0, ry + 3.0, 26.0, 16.0), col, fb, DT_CENTER.0);
                draw_text(hdc, &text, r_px(44.0, ry, 266.0, 22.0), rgb_cr(226, 232, 240), fr, DT_LEFT.0);
            }

            let fy = if rows.is_empty() { 76.0 } else { 76.0 + (rows.len() as f32) * 24.0 + 3.0 };
            draw_text(
                hdc,
                "Enter saves · Esc · CL 5h / CX 7d / A1 7d tags reset",
                r_px(12.0, fy, 300.0, 16.0),
                rgb_cr(100, 116, 139),
                fr,
                DT_LEFT.0,
            );

            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            if POP_OPEN.with(|o| o.get()) {
                layout_popup();
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
