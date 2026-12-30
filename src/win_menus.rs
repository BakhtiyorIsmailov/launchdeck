//! Popup context menus for Tray, Edge/Island, Usage cards, Tiles, File Shelf, and Clipboard items.
use crate::collect::Check;
use crate::config::{save_config, wide_null, Config, EdgePosition, ItemConfig};
use crate::launcher::{
    command_string, copy_text_to_clipboard, launch_item_admin, open_file_location, open_in_editor,
};
use crate::shelf::{copy_file_drop_to_clipboard, open_shelf_path};
use crate::theme::{Theme, THEME_NAMES};
use crate::usage::preferred_item_names;
use crate::win_edge::{
    persist_edge_position_safe, position_edge_safe, refresh_media_safe, stop_pomo_timer_safe,
    sync_clock_timer,
};
use crate::win_panel::{hide_panel_safe, launch_item_safe, reload_config_safe, show_panel_safe, toggle_panel_safe};
use crate::win_shell::{apply_dwm_chrome, is_autostart_enabled, monitor_count, set_autostart, WM_NULL_SAFE};
use crate::{spawn_usage_fetch, spawn_weather_fetch, RT};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, PostMessageW, PostQuitMessage,
    SetForegroundWindow, TrackPopupMenu, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING,
    MF_UNCHECKED, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON,
};

// Tray / Island shared menu IDs (distinct ranges — zero collisions).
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
const CMD_STYLE_PILL: u32 = 1020;
const CMD_STYLE_NOTCH: u32 = 1021;
const CMD_IND_DOTS: u32 = 1022;
const CMD_IND_RINGS: u32 = 1023;
const CMD_MON_PRIMARY: u32 = 1024;
const CMD_MON_CURSOR: u32 = 1025;
const CMD_CLIP_TOGGLE: u32 = 1026;
const CMD_TIMER_STOP: u32 = 1027;
const CMD_SHELF_CLEAR: u32 = 1028;
const CMD_TOGGLE_CLOCK: u32 = 1029;
const CMD_TOGGLE_MEDIA: u32 = 1030;
const CMD_TOGGLE_WEATHER: u32 = 1031;
const CMD_TOGGLE_LIMITS: u32 = 1032;
const CMD_OPEN_SETTINGS: u32 = 1033;
const CMD_ARCHIVE_NOW: u32 = 1034;
const CMD_THEME_BASE: u32 = 1100;
const CMD_MON_IDX_BASE: u32 = 1200;

// Edge dock menu IDs
const CMD_EDGE_UP: u32 = 4001;
const CMD_EDGE_CENTER: u32 = 4002;
const CMD_EDGE_DOWN: u32 = 4003;

// Tile / Shelf / Clip menu IDs
const CMD_TILE_LAUNCH: u32 = 2001;
const CMD_TILE_PIN: u32 = 2002;
const CMD_TILE_ADMIN: u32 = 2003;
const CMD_TILE_LOC: u32 = 2004;
const CMD_TILE_COPY: u32 = 2005;
const CMD_TILE_REMOVE: u32 = 2006;
const CMD_TILE_CLEAR: u32 = 2007;
const CMD_TILE_MOVE_LEFT: u32 = 2008;
const CMD_TILE_MOVE_RIGHT: u32 = 2009;
const CMD_TILE_RESET_PIN_ORDER: u32 = 2010;
const CMD_TILE_TOGGLE_MATRIX: u32 = 2011;
const CMD_TILE_COMPACT_MATRIX: u32 = 2012;
const CMD_TILE_MOVE_PAGE_BASE: u32 = 2100;
const CMD_TILE_MOVE_SEC_BASE: u32 = 2200;

fn toggle_autostart_safe() {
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

fn apply_config_mutation(f: impl FnOnce(&mut Config)) {
    let info = RT.with(|cell| {
        let mut guard = cell.borrow_mut();
        let rt = guard.as_mut()?;
        f(&mut rt.state.config);
        let _ = save_config(&rt.state.config_path, &rt.state.config);
        rt.state.clipboard.sync_listener(rt.panel_hwnd, rt.state.config.general.clipboard_history);
        rt.state.rebuild_pages();
        rt.state.rebuild_displayed();
        let theme = Theme::from_name(&rt.state.config.general.theme);
        Some((rt.panel_hwnd, theme, rt.state.panel_visible))
    });
    if let Some((panel_hwnd, theme, panel_visible)) = info {
        apply_dwm_chrome(panel_hwnd, &theme);
        position_edge_safe();
        if panel_visible {
            unsafe {
                let _ = InvalidateRect(panel_hwnd, None, false);
            }
        }
    }
    sync_clock_timer();
    refresh_media_safe();
}

fn append_appearance_submenu(hmenu: windows::Win32::UI::WindowsAndMessaging::HMENU, cfg: &Config) {
    unsafe {
        let Ok(sub) = CreatePopupMenu() else { return };
        let cur_theme = cfg.general.theme.to_ascii_lowercase();
        for (i, (id, label)) in THEME_NAMES.iter().enumerate() {
            let txt = wide_null(label);
            let checked = if cur_theme == *id || (cur_theme.is_empty() && *id == "dark") {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
            let _ = AppendMenuW(sub, checked | MF_STRING, (CMD_THEME_BASE + i as u32) as usize, PCWSTR(txt.as_ptr()));
        }
        let _ = AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null());
        let is_notch = cfg.general.island_style == "notch";
        let _ = AppendMenuW(
            sub,
            if !is_notch { MF_CHECKED } else { MF_UNCHECKED } | MF_STRING,
            CMD_STYLE_PILL as usize,
            w!("Island Style: Floating Pill"),
        );
        let _ = AppendMenuW(
            sub,
            if is_notch { MF_CHECKED } else { MF_UNCHECKED } | MF_STRING,
            CMD_STYLE_NOTCH as usize,
            w!("Island Style: Flush Notch"),
        );
        let _ = AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null());
        let use_rings = cfg.general.island_indicator == "rings";
        let _ = AppendMenuW(
            sub,
            if !use_rings { MF_CHECKED } else { MF_UNCHECKED } | MF_STRING,
            CMD_IND_DOTS as usize,
            w!("Indicators: Dots"),
        );
        let _ = AppendMenuW(
            sub,
            if use_rings { MF_CHECKED } else { MF_UNCHECKED } | MF_STRING,
            CMD_IND_RINGS as usize,
            w!("Indicators: Progress Rings"),
        );
        let mon_cnt = monitor_count();
        if mon_cnt > 1 {
            let _ = AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null());
            let cur_mon = cfg.general.island_monitor.as_str();
            let _ = AppendMenuW(
                sub,
                if cur_mon == "primary" { MF_CHECKED } else { MF_UNCHECKED } | MF_STRING,
                CMD_MON_PRIMARY as usize,
                w!("Monitor: Primary"),
            );
            let _ = AppendMenuW(
                sub,
                if cur_mon == "cursor" { MF_CHECKED } else { MF_UNCHECKED } | MF_STRING,
                CMD_MON_CURSOR as usize,
                w!("Monitor: Follow Cursor"),
            );
            for i in 0..mon_cnt.min(6) {
                let tag = format!("index:{i}");
                let lbl = wide_null(&format!("Monitor: Display {}", i + 1));
                let _ = AppendMenuW(
                    sub,
                    if cur_mon == tag { MF_CHECKED } else { MF_UNCHECKED } | MF_STRING,
                    (CMD_MON_IDX_BASE + i as u32) as usize,
                    PCWSTR(lbl.as_ptr()),
                );
            }
        }
        let _ = AppendMenuW(
            hmenu,
            if cfg.general.show_clock { MF_CHECKED } else { MF_UNCHECKED } | MF_STRING,
            CMD_TOGGLE_CLOCK as usize,
            w!("Widget: Clock (Hour)"),
        );
        let _ = AppendMenuW(
            hmenu,
            if cfg.general.show_media { MF_CHECKED } else { MF_UNCHECKED } | MF_STRING,
            CMD_TOGGLE_MEDIA as usize,
            w!("Widget: Spotify & Media"),
        );
        let _ = AppendMenuW(
            hmenu,
            if cfg.general.show_weather { MF_CHECKED } else { MF_UNCHECKED } | MF_STRING,
            CMD_TOGGLE_WEATHER as usize,
            w!("Widget: Weather (Open-Meteo)"),
        );
        let _ = AppendMenuW(
            hmenu,
            if cfg.general.show_island_limits { MF_CHECKED } else { MF_UNCHECKED } | MF_STRING,
            CMD_TOGGLE_LIMITS as usize,
            w!("Widget: AI Limit LEDs"),
        );
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_OPEN_SETTINGS as usize, w!("Open Settings Page"));
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(hmenu, MF_POPUP, sub.0 as usize, w!("Appearance & Display"));
    }
}

fn handle_common_cmd(cmd: u32) -> bool {
    if cmd >= CMD_THEME_BASE && ((cmd - CMD_THEME_BASE) as usize) < THEME_NAMES.len() {
        let name = THEME_NAMES[(cmd - CMD_THEME_BASE) as usize].0;
        apply_config_mutation(|cfg| cfg.general.theme = name.to_string());
        return true;
    }
    if cmd >= CMD_MON_IDX_BASE && cmd < CMD_MON_IDX_BASE + 16 {
        let idx = cmd - CMD_MON_IDX_BASE;
        apply_config_mutation(|cfg| cfg.general.island_monitor = format!("index:{idx}"));
        return true;
    }
    match cmd {
        CMD_STYLE_PILL => apply_config_mutation(|cfg| cfg.general.island_style = "pill".to_string()),
        CMD_STYLE_NOTCH => apply_config_mutation(|cfg| cfg.general.island_style = "notch".to_string()),
        CMD_IND_DOTS => apply_config_mutation(|cfg| cfg.general.island_indicator = "dots".to_string()),
        CMD_IND_RINGS => apply_config_mutation(|cfg| cfg.general.island_indicator = "rings".to_string()),
        CMD_MON_PRIMARY => apply_config_mutation(|cfg| cfg.general.island_monitor = "primary".to_string()),
        CMD_MON_CURSOR => apply_config_mutation(|cfg| cfg.general.island_monitor = "cursor".to_string()),
        CMD_CLIP_TOGGLE => apply_config_mutation(|cfg| {
            cfg.general.clipboard_history = !cfg.general.clipboard_history;
        }),
        CMD_TOGGLE_CLOCK => apply_config_mutation(|cfg| {
            cfg.general.show_clock = !cfg.general.show_clock;
        }),
        CMD_TOGGLE_MEDIA => apply_config_mutation(|cfg| {
            cfg.general.show_media = !cfg.general.show_media;
        }),
        CMD_TOGGLE_WEATHER => {
            apply_config_mutation(|cfg| {
                cfg.general.show_weather = !cfg.general.show_weather;
            });
            spawn_weather_fetch(true);
        }
        CMD_TOGGLE_LIMITS => apply_config_mutation(|cfg| {
            cfg.general.show_island_limits = !cfg.general.show_island_limits;
        }),
        CMD_OPEN_SETTINGS => {
            RT.with(|cell| {
                if let Some(rt) = cell.borrow_mut().as_mut() {
                    if let Some(idx) = rt.state.pages.iter().position(|p| p.id == "__settings__") {
                        rt.state.set_page(idx);
                    }
                }
            });
            show_panel_safe();
        }
        CMD_TIMER_STOP => stop_pomo_timer_safe(),
        CMD_SHELF_CLEAR => {
            let changed = RT.with(|cell| {
                let mut guard = cell.borrow_mut();
                let Some(rt) = guard.as_mut() else { return false };
                let c = rt.state.shelf.clear_unpinned();
                if c {
                    if let Some(dir) = rt.state.config_path.parent() {
                        rt.state.shelf.save(dir);
                    }
                    rt.state.rebuild_pages();
                    rt.state.rebuild_displayed();
                }
                c
            });
            if changed {
                position_edge_safe();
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
        CMD_AUTOSTART => toggle_autostart_safe(),
        CMD_EXIT => unsafe {
            PostQuitMessage(0);
        },
        _ => return false,
    }
    true
}

pub fn show_tray_menu(hwnd: HWND) {
    let snap = RT.with(|cell| {
        let mut guard = cell.borrow_mut();
        let rt = guard.as_mut()?;
        rt.state.menu_open = true;
        rt.state.autostart_enabled = is_autostart_enabled();
        Some((
            rt.state.config.clone(),
            rt.state.autostart_enabled,
            rt.state.timer.is_active(),
            !rt.state.shelf.items.is_empty(),
        ))
    });
    let Some((cfg, autostart, timer_active, has_shelf)) = snap else { return };
    let edge = cfg.general.edge_button;

    let cmd = unsafe {
        let Ok(hmenu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_OPEN as usize, w!("Open LaunchDeck"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_REFRESH_LIMITS as usize, w!("Refresh Limits"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_ARCHIVE_NOW as usize, w!("Archive Tokens & Chats Now"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_RELOAD as usize, w!("Reload Config"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_EDIT_CONFIG as usize, w!("Edit config.toml"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_RESCAN as usize, w!("Rescan Installed Apps"));
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        append_appearance_submenu(hmenu, &cfg);
        let _ = AppendMenuW(
            hmenu,
            if cfg.general.clipboard_history { MF_CHECKED } else { MF_UNCHECKED } | MF_STRING,
            CMD_CLIP_TOGGLE as usize,
            w!("Clipboard History (Memory Only)"),
        );
        if timer_active {
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_TIMER_STOP as usize, w!("Stop Focus Timer"));
        }
        if has_shelf {
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_SHELF_CLEAR as usize, w!("Clear Unpinned Shelf"));
        }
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

    if handle_common_cmd(cmd) {
        return;
    }
    match cmd {
        CMD_OPEN => show_panel_safe(),
        CMD_REFRESH_LIMITS => spawn_usage_fetch(Check::All),
        CMD_ARCHIVE_NOW => {
            let job = RT.with(|cell| {
                let guard = cell.borrow();
                let rt = guard.as_ref()?;
                let dir = rt.state.config_path.parent()?.to_path_buf();
                Some((rt.state.config.monitor.clone(), rt.state.config.archive.clone(), dir))
            });
            if let Some((mon, ac, dir)) = job {
                crate::archive::spawn_archive(mon, ac, dir, true);
            }
        }
        CMD_RELOAD => reload_config_safe(false),
        CMD_RESCAN => reload_config_safe(true),
        CMD_EDIT_CONFIG => {
            if let Some(p) = cfg_path {
                let _ = open_in_editor(hwnd, &p);
            }
        }
        _ => {}
    }
}

pub fn show_edge_context_menu(hwnd: HWND) {
    let snap = RT.with(|cell| {
        let mut guard = cell.borrow_mut();
        let rt = guard.as_mut()?;
        rt.state.menu_open = true;
        Some((
            rt.state.config.clone(),
            is_autostart_enabled(),
            rt.state.timer.is_active(),
            !rt.state.shelf.items.is_empty(),
        ))
    });
    let Some((cfg, autostart, timer_active, has_shelf)) = snap else { return };
    let edge = cfg.general.edge_button;

    let cmd = unsafe {
        let Ok(hmenu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_OPEN as usize, w!("Toggle LaunchDeck"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_REFRESH_LIMITS as usize, w!("Refresh Limits"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_ARCHIVE_NOW as usize, w!("Archive Tokens & Chats Now"));
        if timer_active {
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_TIMER_STOP as usize, w!("Stop Focus Timer"));
        }
        if has_shelf {
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_SHELF_CLEAR as usize, w!("Clear Unpinned Shelf"));
        }
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        append_appearance_submenu(hmenu, &cfg);
        let _ = AppendMenuW(
            hmenu,
            if edge == EdgePosition::Island { MF_CHECKED } else { MF_UNCHECKED } | MF_STRING,
            CMD_EDGE_ISLAND as usize,
            w!("Dynamic Island (Top)"),
        );
        // Hide Dock Top/Center/Lower while in Island mode where edge_y_ratio is unused.
        if edge != EdgePosition::Island && edge != EdgePosition::Hidden {
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_EDGE_UP as usize, w!("Dock Top"));
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_EDGE_CENTER as usize, w!("Dock Center"));
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_EDGE_DOWN as usize, w!("Dock Lower"));
        }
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

    if handle_common_cmd(cmd) {
        return;
    }
    match cmd {
        CMD_OPEN => toggle_panel_safe(),
        CMD_REFRESH_LIMITS => spawn_usage_fetch(Check::All),
        CMD_ARCHIVE_NOW => {
            let job = RT.with(|cell| {
                let guard = cell.borrow();
                let rt = guard.as_ref()?;
                let dir = rt.state.config_path.parent()?.to_path_buf();
                Some((rt.state.config.monitor.clone(), rt.state.config.archive.clone(), dir))
            });
            if let Some((mon, ac, dir)) = job {
                crate::archive::spawn_archive(mon, ac, dir, true);
            }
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
        _ => {}
    }
}

fn find_items_for_account(cfg: &Config, account_label: &str, explicit: &[String]) -> Vec<ItemConfig> {
    let mut found = Vec::new();
    let owned_names: Vec<&str> = if !explicit.is_empty() {
        explicit.iter().map(|s| s.as_str()).collect()
    } else {
        preferred_item_names(account_label).to_vec()
    };
    for target in owned_names {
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

pub fn show_usage_context_menu(hwnd: HWND, usage_idx: usize) {
    let info = RT.with(|cell| {
        let mut guard = cell.borrow_mut();
        let rt = guard.as_mut()?;
        let acc = rt.state.usage.as_ref()?.accounts.get(usage_idx)?.clone();
        let items = find_items_for_account(&rt.state.config, &acc.label, &acc.match_items);
        rt.state.menu_open = true;
        Some((acc.label, items))
    });
    let Some((label, items)) = info else { return };

    const CMD_LAUNCH_BASE: u32 = 3000;
    const CMD_CHECK_ONE: u32 = 3100;

    let cmd = unsafe {
        let Ok(hmenu) = CreatePopupMenu() else { return };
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

pub fn show_page_bg_context_menu(hwnd: HWND) {
    let Some((is_matrix, on_pinned, has_pin_order)) = RT.with(|cell| {
        let mut guard = cell.borrow_mut();
        let rt = guard.as_mut()?;
        if !rt.state.is_page_reorderable() {
            return None;
        }
        rt.state.menu_open = true;
        Some((
            rt.state.is_page_matrix(),
            rt.state.active_page_id() == "__pinned__",
            !rt.state.config.pinned_order.is_empty(),
        ))
    }) else {
        return;
    };

    let cmd = unsafe {
        let Ok(hmenu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(
            hmenu,
            MF_STRING,
            CMD_TILE_TOGGLE_MATRIX as usize,
            if is_matrix {
                w!("Use Flow Layout (Compact)")
            } else {
                w!("Use Matrix Grid (Framed Slots)")
            },
        );
        if is_matrix {
            let _ = AppendMenuW(
                hmenu,
                MF_STRING,
                CMD_TILE_COMPACT_MATRIX as usize,
                w!("Compact Empty Gaps"),
            );
        }
        if on_pinned && has_pin_order && !is_matrix {
            let _ = AppendMenuW(
                hmenu,
                MF_STRING,
                CMD_TILE_RESET_PIN_ORDER as usize,
                w!("Reset Pinned Order"),
            );
        }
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
            let changed = match cmd {
                CMD_TILE_TOGGLE_MATRIX => rt.state.toggle_page_matrix(),
                CMD_TILE_COMPACT_MATRIX => rt.state.compact_matrix_page(),
                CMD_TILE_RESET_PIN_ORDER => rt.state.reset_pinned_order(),
                _ => false,
            };
            if changed {
                match save_config(&rt.state.config_path, &rt.state.config) {
                    Ok(()) => rt.state.status_error = None,
                    Err(e) => rt.state.status_error = Some(e),
                }
            }
        }
    });
    unsafe {
        let _ = InvalidateRect(hwnd, None, false);
    }
}

pub fn show_tile_context_menu(hwnd: HWND, item_idx: usize) {
    let Some((item, reorderable, is_matrix, displayed_len, on_pinned, has_pin_order, page_targets, home_page_id, sections)) =
        RT.with(|cell| {
            let mut guard = cell.borrow_mut();
            let rt = guard.as_mut()?;
            rt.state.menu_open = true;
            let item = rt.state.displayed_items.get(item_idx)?.clone();
            let reorderable = rt.state.is_page_reorderable();
            let is_matrix = rt.state.is_page_matrix();
            let displayed_len = rt.state.displayed_items.len();
            let on_pinned = rt.state.active_page_id() == "__pinned__" && rt.state.search_query.trim().is_empty();
            let has_pin_order = !rt.state.config.pinned_order.is_empty();
            let page_targets: Vec<(String, String)> = rt
                .state
                .config
                .pages
                .iter()
                .take(64)
                .map(|p| (p.id.clone(), p.title.clone()))
                .collect();
            let home_page_id = rt.state.item_home_page_id(&item);
            let sections: Vec<String> = if is_matrix {
                Vec::new()
            } else {
                rt.state
                    .active_page_sections()
                    .into_iter()
                    .take(64)
                    .collect()
            };
            Some((
                item,
                reorderable,
                is_matrix,
                displayed_len,
                on_pinned,
                has_pin_order,
                page_targets,
                home_page_id,
                sections,
            ))
        })
    else {
        return;
    };

    let is_shelf = item.target.starts_with("action:shelf:");
    let is_clip = item.target.starts_with("action:clip:");
    let is_other_action = item.target.starts_with("action:") && !is_shelf && !is_clip;
    if is_other_action {
        RT.with(|cell| {
            if let Some(rt) = cell.borrow_mut().as_mut() {
                rt.state.menu_open = false;
            }
        });
        return;
    }

    let cmd = unsafe {
        let Ok(hmenu) = CreatePopupMenu() else { return };
        if is_shelf {
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_TILE_LAUNCH as usize, w!("Open File"));
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_TILE_COPY as usize, w!("Copy File (Ctrl+V to Paste)"));
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_TILE_LOC as usize, w!("Show in Explorer"));
            let _ = AppendMenuW(
                hmenu,
                MF_STRING,
                CMD_TILE_PIN as usize,
                if item.pinned { w!("Unpin from Shelf") } else { w!("Pin to Shelf") },
            );
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_TILE_REMOVE as usize, w!("Remove from Shelf"));
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_TILE_CLEAR as usize, w!("Clear Unpinned Files"));
        } else if is_clip {
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_TILE_COPY as usize, w!("Copy to Clipboard"));
            let _ = AppendMenuW(
                hmenu,
                MF_STRING,
                CMD_TILE_PIN as usize,
                if item.pinned { w!("Unpin Snippet") } else { w!("Pin Snippet") },
            );
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_TILE_CLEAR as usize, w!("Clear Unpinned History"));
        } else {
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_TILE_LAUNCH as usize, w!("Launch"));
            let _ = AppendMenuW(
                hmenu,
                MF_STRING,
                CMD_TILE_PIN as usize,
                if item.pinned { w!("Unpin from Pinned") } else { w!("Pin to Pinned") },
            );
            if reorderable || !page_targets.is_empty() || !sections.is_empty() || (on_pinned && has_pin_order) {
                let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
            }
            if reorderable {
                let _ = AppendMenuW(
                    hmenu,
                    if is_matrix || item_idx > 0 { MF_STRING } else { MF_STRING | MF_GRAYED },
                    CMD_TILE_MOVE_LEFT as usize,
                    w!("Move Earlier (←)"),
                );
                let _ = AppendMenuW(
                    hmenu,
                    if is_matrix || item_idx + 1 < displayed_len { MF_STRING } else { MF_STRING | MF_GRAYED },
                    CMD_TILE_MOVE_RIGHT as usize,
                    w!("Move Later (→)"),
                );
                let _ = AppendMenuW(
                    hmenu,
                    MF_STRING,
                    CMD_TILE_TOGGLE_MATRIX as usize,
                    if is_matrix {
                        w!("Use Flow Layout (Compact)")
                    } else {
                        w!("Use Matrix Grid (Framed Slots)")
                    },
                );
                if is_matrix {
                    let _ = AppendMenuW(
                        hmenu,
                        MF_STRING,
                        CMD_TILE_COMPACT_MATRIX as usize,
                        w!("Compact Empty Gaps"),
                    );
                }
            }
            if !page_targets.is_empty() {
                if let Ok(sub) = CreatePopupMenu() {
                    for (pi, (pid, ptitle)) in page_targets.iter().enumerate() {
                        let lbl = wide_null(ptitle);
                        let is_home = home_page_id.as_deref() == Some(pid.as_str());
                        let flags = if is_home {
                            MF_STRING | MF_CHECKED | MF_GRAYED
                        } else {
                            MF_STRING
                        };
                        let _ = AppendMenuW(
                            sub,
                            flags,
                            (CMD_TILE_MOVE_PAGE_BASE + pi as u32) as usize,
                            PCWSTR(lbl.as_ptr()),
                        );
                    }
                    let _ = AppendMenuW(hmenu, MF_POPUP, sub.0 as usize, w!("Move to Page"));
                }
            }
            if sections.len() >= 2 {
                if let Ok(sub) = CreatePopupMenu() {
                    for (si, sec) in sections.iter().enumerate() {
                        let lbl = wide_null(sec);
                        let is_cur = item.section.trim() == sec.trim();
                        let flags = if is_cur {
                            MF_STRING | MF_CHECKED | MF_GRAYED
                        } else {
                            MF_STRING
                        };
                        let _ = AppendMenuW(
                            sub,
                            flags,
                            (CMD_TILE_MOVE_SEC_BASE + si as u32) as usize,
                            PCWSTR(lbl.as_ptr()),
                        );
                    }
                    let _ = AppendMenuW(hmenu, MF_POPUP, sub.0 as usize, w!("Move to Section"));
                }
            }
            if on_pinned && has_pin_order {
                let _ = AppendMenuW(
                    hmenu,
                    MF_STRING,
                    CMD_TILE_RESET_PIN_ORDER as usize,
                    w!("Reset Pinned Order"),
                );
            }
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_TILE_ADMIN as usize, w!("Run as Administrator"));
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_TILE_LOC as usize, w!("Open File Location"));
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_TILE_COPY as usize, w!("Copy Launch Command"));
        }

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
    let Some(pref) = pref else { return };

    if is_shelf {
        let path = item.target.strip_prefix("action:shelf:").unwrap_or("");
        match cmd {
            CMD_TILE_LAUNCH => {
                if let Err(e) = open_shelf_path(hwnd, path) {
                    set_panel_error(hwnd, Some(e));
                } else {
                    hide_panel_safe();
                }
            }
            CMD_TILE_COPY => {
                let res = copy_file_drop_to_clipboard(hwnd, path);
                set_panel_error(hwnd, res.err());
            }
            CMD_TILE_LOC => {
                let fake = ItemConfig {
                    target: path.to_string(),
                    kind: crate::config::ItemKind::App,
                    ..item.clone()
                };
                if let Err(e) = open_file_location(hwnd, &fake) {
                    set_panel_error(hwnd, Some(e));
                }
            }
            CMD_TILE_PIN | CMD_TILE_REMOVE | CMD_TILE_CLEAR => {
                RT.with(|cell| {
                    if let Some(rt) = cell.borrow_mut().as_mut() {
                        match cmd {
                            CMD_TILE_PIN => {
                                rt.state.shelf.toggle_pin(path);
                            }
                            CMD_TILE_REMOVE => {
                                rt.state.shelf.remove_path(path);
                            }
                            _ => {
                                rt.state.shelf.clear_unpinned();
                            }
                        }
                        if let Some(dir) = rt.state.config_path.parent() {
                            rt.state.shelf.save(dir);
                        }
                        rt.state.rebuild_pages();
                        rt.state.rebuild_displayed();
                    }
                });
                position_edge_safe();
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            _ => {}
        }
        return;
    }

    if is_clip {
        let idx = item
            .target
            .strip_prefix("action:clip:")
            .and_then(|s| s.parse::<usize>().ok());
        match cmd {
            CMD_TILE_COPY => {
                if let Some(i) = idx {
                    let text = RT.with(|c| {
                        c.borrow()
                            .as_ref()
                            .and_then(|r| r.state.clipboard.items.get(i).map(|e| e.text.clone()))
                    });
                    if let Some(t) = text {
                        set_panel_error(hwnd, copy_text_to_clipboard(hwnd, &t).err());
                    }
                }
            }
            CMD_TILE_PIN => {
                if let Some(i) = idx {
                    RT.with(|c| {
                        if let Some(rt) = c.borrow_mut().as_mut() {
                            rt.state.clipboard.toggle_pin(i);
                            rt.state.rebuild_pages();
                            rt.state.rebuild_displayed();
                        }
                    });
                    unsafe {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            }
            CMD_TILE_CLEAR => {
                RT.with(|c| {
                    if let Some(rt) = c.borrow_mut().as_mut() {
                        rt.state.clipboard.clear_unpinned();
                        rt.state.rebuild_pages();
                        rt.state.rebuild_displayed();
                    }
                });
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            _ => {}
        }
        return;
    }

    if cmd >= CMD_TILE_MOVE_PAGE_BASE && cmd < CMD_TILE_MOVE_PAGE_BASE + 64 {
        if let Some((pid, _)) = page_targets.get((cmd - CMD_TILE_MOVE_PAGE_BASE) as usize) {
            RT.with(|cell| {
                if let Some(rt) = cell.borrow_mut().as_mut() {
                    if rt.state.move_item_to_page(&item, pid) {
                        match save_config(&rt.state.config_path, &rt.state.config) {
                            Ok(()) => rt.state.status_error = None,
                            Err(e) => rt.state.status_error = Some(e),
                        }
                    }
                }
            });
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        return;
    }

    if cmd >= CMD_TILE_MOVE_SEC_BASE && cmd < CMD_TILE_MOVE_SEC_BASE + 64 {
        if let Some(sec) = sections.get((cmd - CMD_TILE_MOVE_SEC_BASE) as usize) {
            RT.with(|cell| {
                if let Some(rt) = cell.borrow_mut().as_mut() {
                    if rt.state.move_item_to_section(item_idx, sec) {
                        match save_config(&rt.state.config_path, &rt.state.config) {
                            Ok(()) => rt.state.status_error = None,
                            Err(e) => rt.state.status_error = Some(e),
                        }
                    }
                }
            });
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        return;
    }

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
        CMD_TILE_MOVE_LEFT | CMD_TILE_MOVE_RIGHT => {
            let delta = if cmd == CMD_TILE_MOVE_LEFT { -1 } else { 1 };
            RT.with(|cell| {
                if let Some(rt) = cell.borrow_mut().as_mut() {
                    if rt.state.move_item_step(item_idx, delta) {
                        match save_config(&rt.state.config_path, &rt.state.config) {
                            Ok(()) => rt.state.status_error = None,
                            Err(e) => rt.state.status_error = Some(e),
                        }
                    }
                }
            });
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        CMD_TILE_RESET_PIN_ORDER => {
            RT.with(|cell| {
                if let Some(rt) = cell.borrow_mut().as_mut() {
                    if rt.state.reset_pinned_order() {
                        match save_config(&rt.state.config_path, &rt.state.config) {
                            Ok(()) => rt.state.status_error = None,
                            Err(e) => rt.state.status_error = Some(e),
                        }
                    }
                }
            });
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        CMD_TILE_TOGGLE_MATRIX => {
            RT.with(|cell| {
                if let Some(rt) = cell.borrow_mut().as_mut() {
                    if rt.state.toggle_page_matrix() {
                        match save_config(&rt.state.config_path, &rt.state.config) {
                            Ok(()) => rt.state.status_error = None,
                            Err(e) => rt.state.status_error = Some(e),
                        }
                    }
                }
            });
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        CMD_TILE_COMPACT_MATRIX => {
            RT.with(|cell| {
                if let Some(rt) = cell.borrow_mut().as_mut() {
                    if rt.state.compact_matrix_page() {
                        match save_config(&rt.state.config_path, &rt.state.config) {
                            Ok(()) => rt.state.status_error = None,
                            Err(e) => rt.state.status_error = Some(e),
                        }
                    }
                }
            });
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        CMD_TILE_ADMIN => match launch_item_admin(hwnd, &item, &pref) {
            Ok(()) => hide_panel_safe(),
            Err(e) => set_panel_error(hwnd, Some(e)),
        },
        CMD_TILE_LOC => {
            if let Err(e) = open_file_location(hwnd, &item) {
                set_panel_error(hwnd, Some(e));
            }
        }
        CMD_TILE_COPY => {
            let text = command_string(&item);
            set_panel_error(hwnd, copy_text_to_clipboard(hwnd, &text).err());
        }
        _ => {}
    }
}

fn set_panel_error(hwnd: HWND, err: Option<String>) {
    RT.with(|cell| {
        if let Some(rt) = cell.borrow_mut().as_mut() {
            rt.state.status_error = err;
        }
    });
    unsafe {
        let _ = InvalidateRect(hwnd, None, false);
    }
}
