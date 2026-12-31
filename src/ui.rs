use crate::catalog::scan_all_apps;
use crate::clipboard::ClipboardState;
use crate::commands::{eval_math, format_math, list_processes, parse_duration_secs};
use crate::config::{item_exists, item_key, Config, EdgePosition, GridSlot, ItemConfig, ItemKind};
use crate::media::MediaInfo;
use crate::news::NewsData;
use crate::reminders::{format_reminder_line, EntryKind, RemindersState};
use crate::shelf::ShelfState;
use crate::theme::THEME_NAMES;
use crate::timer::FocusTimer;
use crate::usage::{best_headroom_hint, fleet_banner_text, fmt_age, UsageSnapshot};
use crate::weather::WeatherData;
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Instant;

pub const HEADER_H: f32 = 62.0;
pub const FOOTER_H: f32 = 44.0;
pub const SIDEBAR_W: f32 = 176.0;
pub const CONTENT_PAD_X: f32 = 18.0;
pub const CONTENT_PAD_TOP: f32 = 14.0;
pub const CARD_H: f32 = 58.0;
pub const CARD_GAP: f32 = 10.0;
pub const SECTION_H: f32 = 28.0;
pub const NAV_ITEM_H: f32 = 38.0;
pub const NAV_GAP: f32 = 4.0;
pub const NAV_TOP: f32 = 12.0;

#[derive(Clone, Copy, Debug, Default)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.right() && py >= self.y && py <= self.bottom()
    }
}

#[derive(Clone, Debug)]
pub struct VirtualPage {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub icon: String,
    pub accent: String,
    pub items: Vec<ItemConfig>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderButton {
    Config,
    Reload,
    Close,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FooterButton {
    #[default]
    Files,
    Terminal,
    Settings,
    Lock,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitTarget {
    None,
    Nav(usize),
    Card(usize),
    UsageCard(usize),
    SessionCard(usize),
    HeaderBtn(HeaderButton),
    FooterBtn(FooterButton),
    SearchBox,
    ClearSearch,
    ClockPill,
    WeatherPill,
    MatrixToggle,
    EmptySlot(usize, usize),
    HistoryPeriod(usize),
    HistoryDay(usize),
    HistoryHour(usize),
}

#[derive(Clone, Debug)]
pub struct MatrixSlotLayout {
    pub row: usize,
    pub col: usize,
    pub rect: RectF,
    pub occupied: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct DragTile {
    pub item_idx: usize,
    pub start_x: f32,
    pub start_y: f32,
    pub cur_x: f32,
    pub cur_y: f32,
    pub active: bool,
    pub target_card: Option<usize>,
    pub target_after: bool,
    pub target_nav: Option<usize>,
    pub target_slot: Option<(usize, usize)>,
}

#[derive(Clone, Debug)]
pub struct SectionLayout {
    pub title: String,
    pub y: f32,
}

#[derive(Clone, Debug)]
pub struct CardLayout {
    pub item_idx: usize,
    pub rect: RectF,
}

#[derive(Clone, Debug)]
pub struct NavLayout {
    pub page_idx: usize,
    pub rect: RectF,
}

#[derive(Clone, Debug, Default)]
pub struct PanelLayout {
    pub width: f32,
    pub height: f32,
    pub search_rect: RectF,
    pub clear_search_rect: Option<RectF>,
    pub clock_pill_rect: Option<RectF>,
    pub weather_pill_rect: Option<RectF>,
    pub config_btn: RectF,
    pub reload_btn: RectF,
    pub close_btn: RectF,
    pub sidebar_rect: RectF,
    pub content_rect: RectF,
    pub nav_items: Vec<NavLayout>,
    pub page_banner: Option<(String, RectF)>,
    pub matrix_toggle_rect: Option<RectF>,
    pub matrix_active: bool,
    pub matrix_slots: Vec<MatrixSlotLayout>,
    pub usage_fleet_strip: Option<RectF>,
    pub usage_cards: Vec<(usize, RectF)>,
    pub session_cards: Vec<(usize, RectF)>,
    pub history_active: bool,
    pub history_period_rects: [(usize, RectF); 5],
    pub history_kpi_rects: [RectF; 4],
    pub history_daily_rect: Option<RectF>,
    pub history_daily_bars: Vec<(usize, RectF)>,
    pub history_hours_rect: Option<RectF>,
    pub history_hour_bars: Vec<(usize, RectF)>,
    pub history_accounts_rect: Option<RectF>,
    pub history_workspaces_rect: Option<RectF>,
    pub history_resets_rect: Option<RectF>,
    pub sections: Vec<SectionLayout>,
    pub cards: Vec<CardLayout>,
    pub footer_btns: [(FooterButton, RectF); 4],
    pub total_content_h: f32,
    pub max_scroll: f32,
    pub sidebar_total_h: f32,
    pub sidebar_max_scroll: f32,
}

pub struct AppState {
    pub config_path: PathBuf,
    pub config: Config,
    pub status_error: Option<String>,
    pub active_hotkey_label: String,
    pub usage: Option<UsageSnapshot>,
    pub usage_loading: bool,
    pub all_apps: Vec<ItemConfig>,
    pub pages: Vec<VirtualPage>,
    pub active_page: usize,
    pub search_query: String,
    pub displayed_items: Vec<ItemConfig>,
    pub displayed_missing: Vec<bool>,
    pub scroll_y: f32,
    pub sidebar_scroll_y: f32,
    pub hover: HitTarget,
    pub selected_card: Option<usize>,
    pub pressed: HitTarget,
    pub drag_tile: Option<DragTile>,
    pub layout: PanelLayout,
    pub panel_visible: bool,
    pub last_panel_hide: Option<Instant>,
    pub menu_open: bool,
    pub edge_hovered: bool,
    pub edge_dragging: bool,
    pub edge_drag_moved: bool,
    pub edge_drag_start_y: i32,
    pub edge_drag_orig_ratio: f32,
    pub dpi_scale: f32,
    pub edge_dpi_scale: f32,
    pub autostart_enabled: bool,
    pub shelf: ShelfState,
    pub clipboard: ClipboardState,
    pub timer: FocusTimer,
    pub media: MediaInfo,
    pub weather: Option<WeatherData>,
    pub weather_loading: bool,
    pub news: Option<NewsData>,
    pub news_loading: bool,
    pub news_scroll_px: f32,
    pub reminders: RemindersState,
    /// `0.0` = compact idle pill, `1.0` = expanded hover card (animated via transient timer).
    pub island_morph: f32,
    pub island_target_expanded: bool,
    pub island_leave_pending: bool,
    /// Temporary iPhone-style Dynamic Island completion toast: `(short_badge, title)`.
    pub island_toast: Option<(String, String)>,
    /// `0` = AI done (emerald -> Sessions), `1` = reminder/task (amber -> Tasks), `2` = quota nudge (amber -> Limits).
    pub island_toast_kind: u8,
    pub last_panel_dims: (f32, f32),
    pub history_period_days: usize,
    pub analytics: Option<crate::archive::ArchiveAnalytics>,
    last_displayed_key: (String, String),
}

/// Shared Dynamic Island geometry so renderer and click hit-testing always match to the pixel.
#[derive(Clone, Copy, Debug, Default)]
pub struct IslandBands {
    pub show_top_bar: bool,
    pub top_y: f32,
    pub show_media: bool,
    pub media_y: f32,
    pub media_prev: RectF,
    pub media_play: RectF,
    pub media_next: RectF,
    pub show_reminder: bool,
    pub reminder_rect: RectF,
    pub show_news: bool,
    pub news_rect: RectF,
    pub show_limits: bool,
    pub limits_y: f32,
    pub expanded_w: f32,
    pub expanded_h: f32,
}

/// Height of one row of limit bars in the open Island.
pub const ISLAND_LIMIT_ROW_H: f32 = 30.0;

pub fn compute_island_bands(state: &AppState, max_lw: f32) -> IslandBands {
    let g = &state.config.general;
    let has_pills = g.show_island_limits
        && state
            .usage
            .as_ref()
            .is_some_and(|s| s.online && !s.accounts.is_empty());
    let show_top = g.show_clock || g.show_weather;
    let show_media = g.show_media && (state.media.active || state.media.has_track());
    let show_reminder = g.show_reminders && state.reminders.top_active().is_some();
    let show_news = g.show_news
        && (state.news_loading
            || state
                .news
                .as_ref()
                .is_some_and(|n| n.has_items() || !n.error.is_empty()));
    let expanded_w = (if show_top || show_media || show_news || show_reminder {
        444.0f32
    } else if has_pills {
        420.0f32
    } else {
        360.0f32
    })
    .min(max_lw);

    let pad_y = if g.island_style == "notch" { 0.0 } else { 2.0 };
    let mut y = pad_y + 6.0;
    let mut b = IslandBands {
        expanded_w,
        ..Default::default()
    };
    if show_top {
        b.show_top_bar = true;
        b.top_y = y;
        y += 24.0;
    }
    if show_media {
        b.show_media = true;
        b.media_y = y;
        let rx = (expanded_w - 3.0) - 12.0; // pill.right() - 12
        let by = y + 2.0;
        b.media_next = RectF::new(rx - 22.0, by, 22.0, 20.0);
        b.media_play = RectF::new(rx - 48.0, by, 24.0, 20.0);
        b.media_prev = RectF::new(rx - 74.0, by, 22.0, 20.0);
        y += 28.0;
    }
    if show_reminder {
        b.show_reminder = true;
        b.reminder_rect = RectF::new(14.0, y, (expanded_w - 28.0).max(120.0), 19.0);
        y += 22.0;
    }
    if has_pills {
        b.show_limits = true;
        b.limits_y = y;
        // CL and CX stand in the first row, the Antigravity accounts in the second.
        let dual = state.usage.as_ref().map(crate::usage::island_dual_pills).unwrap_or_default();
        let top = dual.iter().filter(|p| p.short == "CL" || p.short == "CX").count();
        let rows = if top > 0 && top < dual.len() { 2.0 } else { 1.0 };
        y += ISLAND_LIMIT_ROW_H * rows;
    }
    if show_news {
        if has_pills || show_top || show_media || show_reminder {
            y += 4.0;
        }
        b.show_news = true;
        b.news_rect = RectF::new(14.0, y, (expanded_w - 28.0).max(120.0), 19.0);
        y += 24.0;
    }
    if !show_top && !show_media && !show_reminder && !show_news && !has_pills {
        y += 26.0;
    }
    b.expanded_h = y + 22.0 + if g.island_style == "notch" { 5.0 } else { 7.0 };
    b
}

fn action_item(name: String, subtitle: String, target: String, badge: &str, accent: &str, pinned: bool) -> ItemConfig {
    ItemConfig {
        name,
        subtitle,
        kind: ItemKind::System,
        target,
        args: String::new(),
        workdir: String::new(),
        section: String::new(),
        badge: badge.to_string(),
        accent: accent.to_string(),
        pinned,
        badge_only: true,
    }
}

fn task_card(
    name: String,
    subtitle: String,
    target: String,
    badge: &str,
    accent: &str,
    pinned: bool,
    section: &str,
) -> ItemConfig {
    let mut it = action_item(name, subtitle, target, badge, accent, pinned);
    it.section = section.to_string();
    it
}

impl AppState {
    pub fn new(config_path: PathBuf, config: Config, status_error: Option<String>) -> Self {
        let all_apps = if config.general.scan_start_menu {
            scan_all_apps(config.general.scan_uwp_apps)
        } else {
            Vec::new()
        };
        let shelf = config_path
            .parent()
            .map(ShelfState::load)
            .unwrap_or_default();
        let reminders = config_path
            .parent()
            .map(RemindersState::load)
            .unwrap_or_default();
        let dims = (config.general.panel_width, config.general.panel_height);
        let mut s = Self {
            config_path,
            config,
            status_error,
            active_hotkey_label: String::new(),
            usage: None,
            usage_loading: false,
            all_apps,
            pages: Vec::new(),
            active_page: 1,
            search_query: String::new(),
            displayed_items: Vec::new(),
            displayed_missing: Vec::new(),
            scroll_y: 0.0,
            sidebar_scroll_y: 0.0,
            hover: HitTarget::None,
            selected_card: None,
            pressed: HitTarget::None,
            drag_tile: None,
            layout: PanelLayout::default(),
            panel_visible: false,
            last_panel_hide: None,
            menu_open: false,
            edge_hovered: false,
            edge_dragging: false,
            edge_drag_moved: false,
            edge_drag_start_y: 0,
            edge_drag_orig_ratio: 0.45,
            dpi_scale: 1.0,
            edge_dpi_scale: 1.0,
            autostart_enabled: false,
            shelf,
            clipboard: ClipboardState::default(),
            timer: FocusTimer::default(),
            media: MediaInfo::default(),
            weather: None,
            weather_loading: false,
            news: None,
            news_loading: false,
            news_scroll_px: 0.0,
            reminders,
            island_morph: 0.0,
            island_target_expanded: false,
            island_leave_pending: false,
            island_toast: None,
            island_toast_kind: 0,
            last_panel_dims: dims,
            history_period_days: 30,
            analytics: None,
            last_displayed_key: (String::new(), String::new()),
        };
        s.rebuild_pages();
        if s.active_page >= s.pages.len() {
            s.active_page = 0;
        }
        s.rebuild_displayed();
        s
    }

    pub fn reload_from(&mut self, cfg: Config, err: Option<String>, rescan: bool) {
        let prev_id = self.pages.get(self.active_page).map(|p| p.id.clone());
        self.config = cfg;
        self.status_error = err;
        if rescan {
            self.all_apps = if self.config.general.scan_start_menu {
                scan_all_apps(self.config.general.scan_uwp_apps)
            } else {
                Vec::new()
            };
        }
        self.rebuild_pages();
        if let Some(id) = prev_id {
            if let Some(idx) = self.pages.iter().position(|p| p.id == id) {
                self.active_page = idx;
            } else {
                self.active_page = 0;
            }
        } else {
            self.active_page = 0;
        }
        self.scroll_y = 0.0;
        self.hover = HitTarget::None;
        self.pressed = HitTarget::None;
        self.drag_tile = None;
        self.rebuild_displayed();
    }

    pub fn rebuild_pages(&mut self) {
        let mut pages = Vec::new();
        let mut pinned_items = Vec::new();
        for p in &self.config.pages {
            for item in &p.items {
                if item.pinned && (!self.config.general.hide_missing || item_exists(item)) {
                    pinned_items.push(item.clone());
                }
            }
        }
        for item in &self.config.pinned_extras {
            if !self.config.general.hide_missing || item_exists(item) {
                pinned_items.push(item.clone());
            }
        }

        if !self.config.pinned_order.is_empty() {
            pinned_items.sort_by_key(|it| {
                let k = item_key(it);
                self.config
                    .pinned_order
                    .iter()
                    .position(|ok| ok.eq_ignore_ascii_case(&k))
                    .unwrap_or(usize::MAX)
            });
            // Unified grid when manually ordered so moving any tile never splits section headers.
            for it in &mut pinned_items {
                it.section.clear();
            }
        }

        let has_projects = self.config.pages.iter().any(|p| p.id == "projects");
        pages.push(VirtualPage {
            id: "__pinned__".to_string(),
            title: "Pinned".to_string(),
            subtitle: "Drag tiles to reorder or drop onto a page · Right-click to move or unpin".to_string(),
            icon: "star".to_string(),
            accent: "#F59E0B".to_string(),
            items: pinned_items,
        });
        if self.config.general.show_reminders && !has_projects {
            pages.push(self.build_tasks_page());
        }

        for p in &self.config.pages {
            let items: Vec<ItemConfig> = p
                .items
                .iter()
                .filter(|it| !self.config.general.hide_missing || item_exists(it))
                .cloned()
                .collect();
            if items.is_empty() && !p.items.is_empty() && self.config.general.hide_missing {
                continue;
            }
            pages.push(VirtualPage {
                id: p.id.clone(),
                title: p.title.clone(),
                subtitle: p.subtitle.clone(),
                icon: p.icon.clone(),
                accent: p.accent.clone(),
                items,
            });
            if p.id == "projects" && self.config.general.show_reminders {
                pages.push(self.build_tasks_page());
            }
            if p.id == "tokengauge" && self.config.general.show_today_sessions {
                pages.push(VirtualPage {
                    id: "__sessions__".to_string(),
                    title: "Sessions".to_string(),
                    subtitle: "AI agent sessions used today · Click any session to open its agent".to_string(),
                    icon: "chat".to_string(),
                    accent: "#38BDF8".to_string(),
                    items: Vec::new(),
                });
            }
            if p.id == "tokengauge" {
                pages.push(VirtualPage {
                    id: "__history__".to_string(),
                    title: "History".to_string(),
                    subtitle: "AI token analytics, quota reset history & archive controls".to_string(),
                    icon: "chart".to_string(),
                    accent: "#10B981".to_string(),
                    items: self.build_archive_items(),
                });
            }
        }
        if self.config.general.show_today_sessions
            && !pages.iter().any(|p| p.id == "__sessions__")
        {
            pages.push(VirtualPage {
                id: "__sessions__".to_string(),
                title: "Sessions".to_string(),
                subtitle: "AI agent sessions used today · Click any session to open its agent".to_string(),
                icon: "chat".to_string(),
                accent: "#38BDF8".to_string(),
                items: Vec::new(),
            });
        }

        if !self.shelf.items.is_empty() {
            let items = self
                .shelf
                .items
                .iter()
                .map(|s| {
                    action_item(
                        s.name.clone(),
                        s.path.clone(),
                        format!("action:shelf:{}", s.path),
                        "FL",
                        "#38BDF8",
                        s.pinned,
                    )
                })
                .collect();
            pages.push(VirtualPage {
                id: "__shelf__".to_string(),
                title: "File Shelf".to_string(),
                subtitle: "Reference-only dropped files · Click to open, right-click to copy/pin/remove".to_string(),
                icon: "doc".to_string(),
                accent: "#38BDF8".to_string(),
                items,
            });
        }

        if self.config.general.clipboard_history {
            let items = self
                .clipboard
                .items
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    action_item(
                        c.preview.clone(),
                        format!("{} chars · Click to copy", c.text.chars().count()),
                        format!("action:clip:{i}"),
                        "CP",
                        "#A78BFA",
                        c.pinned,
                    )
                })
                .collect();
            pages.push(VirtualPage {
                id: "__clip__".to_string(),
                title: "Clipboard".to_string(),
                subtitle: "Memory-only history (password-manager copies skipped) · Right-click to pin/clear".to_string(),
                icon: "doc".to_string(),
                accent: "#A78BFA".to_string(),
                items,
            });
        }

        if self.config.general.show_settings_page {
            pages.push(VirtualPage {
                id: "__settings__".to_string(),
                title: "Settings".to_string(),
                subtitle: "Click any card to toggle or cycle · Changes save instantly to config.toml".to_string(),
                icon: "gear".to_string(),
                accent: "#94A3B8".to_string(),
                items: self.build_settings_items(),
            });
        }

        if self.config.general.scan_start_menu && self.config.general.show_all_apps_page {
            pages.push(VirtualPage {
                id: "__all__".to_string(),
                title: "All Apps".to_string(),
                subtitle: "Auto-indexed Start Menu shortcuts".to_string(),
                icon: "grid".to_string(),
                accent: "#94A3B8".to_string(),
                items: self.all_apps.clone(),
            });
        }

        self.pages = pages;
    }

    fn build_tasks_page(&self) -> VirtualPage {
        let offset_secs = (self.config.monitor.utc_offset_hours * 3600.0) as i64;
        let use_24h = self.config.general.clock_24h;
        let now = crate::usage::unix_now();
        let mut items = Vec::new();

        // Weekly renewal pacing overview (soonest-to-reset first) + any low hourly (< 30%) window.
        if let Some(snap) = self.usage.as_ref().filter(|s| s.online) {
            let mut cands: Vec<_> = crate::usage::quota_renew_candidates(snap)
                .into_iter()
                .filter(|&(_, weekly, left, reset_at)| {
                    reset_at > now && ((weekly && left >= 1.0) || (!weekly && left < 30.0))
                })
                .collect();
            cands.sort_by_key(|c| (c.1, c.3)); // low 5H (<30%) first, then soonest 7D resets
            for (short, weekly, left, reset_at) in cands {
                let secs_left = (reset_at - now).max(60);
                let wait = crate::usage::time_until_short_at(reset_at, now).unwrap_or_else(|| "now".into());
                let pct = crate::usage::fmt_pct(left);
                let win = if weekly { "7D" } else { "5H" };
                let task_cnt = self.reminders.tasks_for_target(&short, weekly).len();
                let (accent, urgent, sub) = if weekly {
                    let days_left = secs_left as f64 / 86_400.0;
                    let pace = if days_left >= 0.5 {
                        format!("~{} / day to use", crate::usage::fmt_pct((left / days_left).min(100.0)))
                    } else {
                        "Use before reset today".to_string()
                    };
                    let tnote = if task_cnt > 0 { format!(" · {task_cnt} task") } else { " · Click to add task".into() };
                    let urgent = secs_left <= 172_800 && left >= 10.0;
                    let col = if secs_left <= 86_400 && left >= 15.0 {
                        "#F59E0B"
                    } else if secs_left <= 172_800 && left >= 10.0 {
                        "#38BDF8"
                    } else {
                        "#22C55E"
                    };
                    (col, urgent, format!("{pace}{tnote}"))
                } else {
                    (
                        if left < 15.0 { "#EF4444" } else { "#F59E0B" },
                        true,
                        format!("Low hourly limit · Renews in {wait} · Click to add task"),
                    )
                };
                items.push(task_card(
                    format!("{short} {win} · {wait} · {pct} left"),
                    sub,
                    format!("action:rem:prompt:todo {short} {} ", if weekly { "7d" } else { "5h" }),
                    &short,
                    accent,
                    urgent,
                    "Renewal Plan (7D & Low 5H)",
                ));
            }
        }

        for r in self.reminders.items.iter().filter(|r| !r.target.is_empty()) {
            let live = self
                .usage
                .as_ref()
                .filter(|s| s.online)
                .and_then(|s| crate::usage::quota_window_for(s, &r.target));
            let tag = crate::reminders::format_target_tag(&r.target);
            let badge = r
                .target
                .split_once(':')
                .map(|(a, _)| a)
                .unwrap_or("AI");
            let (title, sub, accent, urgent) = if r.done {
                (format!("Done · {tag} · {}", r.text), "Click to restore".to_string(), "#22C55E", false)
            } else if let Some((_, weekly, left, reset_at)) = live {
                let wait = crate::usage::time_until_short_at(reset_at, now).unwrap_or_else(|| "now".to_string());
                let pct = crate::usage::fmt_pct(left);
                let urgent = (weekly && reset_at > now && reset_at - now <= 86_400)
                    || (!weekly && reset_at > now && reset_at - now <= 3_600);
                (
                    format!("{tag} · {wait} · {}", r.text),
                    format!("{pct} left before reset · Click to complete"),
                    if urgent { "#F59E0B" } else { "#38BDF8" },
                    urgent,
                )
            } else {
                (
                    format!("{tag} · {}", r.text),
                    "Waiting for live quota data · Click to complete".to_string(),
                    "#F59E0B",
                    false,
                )
            };
            items.push(task_card(
                title,
                sub,
                format!("action:rem:toggle:{}", r.id),
                if r.done { "OK" } else { badge },
                accent,
                urgent,
                "Before Renewal",
            ));
        }

        for r in self.reminders.items.iter().filter(|r| r.kind == EntryKind::Reminder && r.target.is_empty()) {
            let (line, due) = format_reminder_line(r, use_24h, offset_secs);
            let sub = if r.done {
                "Click to restore".to_string()
            } else if due {
                "Due now · Click to complete".to_string()
            } else if r.due_at > 0 {
                "Scheduled · Click to complete".to_string()
            } else {
                "Click to complete".to_string()
            };
            items.push(task_card(
                line,
                sub,
                format!("action:rem:toggle:{}", r.id),
                if r.done { "OK" } else { "RM" },
                if r.done { "#22C55E" } else { "#F59E0B" },
                !r.done && due,
                "Reminders",
            ));
        }

        for r in self.reminders.items.iter().filter(|r| r.kind == EntryKind::Todo && r.target.is_empty()) {
            items.push(task_card(
                if r.done { format!("Done · {}", r.text) } else { r.text.clone() },
                if r.done { "Click to restore".into() } else { "To-do · Click to complete".into() },
                format!("action:rem:toggle:{}", r.id),
                if r.done { "OK" } else { "TD" },
                if r.done { "#22C55E" } else { "#38BDF8" },
                false,
                "To-Do",
            ));
        }

        for r in self.reminders.items.iter().filter(|r| r.kind == EntryKind::Note) {
            items.push(task_card(
                r.text.clone(),
                format!("Note #{} · Click to copy · del {}", r.id, r.id),
                format!("action:rem:copy:{}", r.id),
                "NT",
                "#A78BFA",
                false,
                "Notes",
            ));
        }

        items.push(task_card(
            "Add To-Do".to_string(),
            "Type: todo <task>".to_string(),
            "action:rem:prompt:todo ".to_string(),
            "+T",
            "#38BDF8",
            false,
            "Quick Add & Manage",
        ));
        items.push(task_card(
            "Add Note".to_string(),
            "Type: note <text>".to_string(),
            "action:rem:prompt:note ".to_string(),
            "+N",
            "#A78BFA",
            false,
            "Quick Add & Manage",
        ));
        items.push(task_card(
            "Add Reminder".to_string(),
            "Type: rem 15m <text> or CL 5h <task>".to_string(),
            "action:rem:prompt:rem ".to_string(),
            "+R",
            "#F59E0B",
            false,
            "Quick Add & Manage",
        ));
        if self.reminders.has_done() {
            items.push(task_card(
                "Clear completed".to_string(),
                "Remove all checked reminders & to-dos".to_string(),
                "action:rem:clear".to_string(),
                "CL",
                "#94A3B8",
                false,
                "Quick Add & Manage",
            ));
        }

        VirtualPage {
            id: "__tasks__".to_string(),
            title: "Tasks".to_string(),
            subtitle: "To-do tasks, notes & reminders · Search: todo / note / rem".to_string(),
            icon: "check".to_string(),
            accent: "#22C55E".to_string(),
            items,
        }
    }

    fn build_settings_items(&self) -> Vec<ItemConfig> {
        let g = &self.config.general;
        let onoff = |b: bool| if b { "ON" } else { "OFF" };
        let acc = |b: bool| if b { "#22C55E" } else { "#64748B" };
        let mut v = Vec::new();
        let mut push = |name: &str, sub: String, key: &str, badge: &str, color: &str, sec: &str| {
            let mut it = action_item(
                name.to_string(),
                sub,
                format!("action:cfg:{key}"),
                badge,
                color,
                false,
            );
            it.section = sec.to_string();
            v.push(it);
        };

        // Dynamic Island & Widgets
        push("Clock (Hour)", format!("Status: {} · Shows live time", onoff(g.show_clock)), "show_clock", onoff(g.show_clock), acc(g.show_clock), "Island & Widgets");
        push("Clock Format", if g.clock_24h { "24-hour (13:45)".into() } else { "12-hour (1:45 PM)".into() }, "clock_24h", if g.clock_24h { "24" } else { "12" }, "#60A5FA", "Island & Widgets");
        push("Show Date", format!("Status: {} · Date in hover card", onoff(g.show_date)), "show_date", onoff(g.show_date), acc(g.show_date), "Island & Widgets");
        push("Show Seconds", format!("Status: {} · 1s clock tick", onoff(g.clock_show_seconds)), "clock_show_seconds", onoff(g.clock_show_seconds), acc(g.clock_show_seconds), "Island & Widgets");
        push("Spotify & Media", format!("Status: {} · Prev / Play / Next", onoff(g.show_media)), "show_media", onoff(g.show_media), acc(g.show_media), "Island & Widgets");
        push("Weather", format!("Status: {} · Open-Meteo HTTPS", onoff(g.show_weather)), "show_weather", onoff(g.show_weather), acc(g.show_weather), "Island & Widgets");
        push("Weather Units", if g.weather_unit == "fahrenheit" { "Fahrenheit (°F)".into() } else { "Celsius (°C)".into() }, "weather_unit", if g.weather_unit == "fahrenheit" { "°F" } else { "°C" }, "#38BDF8", "Island & Widgets");
        let city_sub = if g.weather_city.trim().is_empty() {
            "Not set · Type: city London".to_string()
        } else {
            format!("{} · Type: city <name> to change", g.weather_city)
        };
        push("Weather City", city_sub, "weather_refresh", "CT", "#38BDF8", "Island & Widgets");
        push("News Headlines", format!("Status: {} · RSS in Island", onoff(g.show_news)), "show_news", onoff(g.show_news), acc(g.show_news), "Island & Widgets");
        push("Reminders", format!("Status: {} · Local notes & alerts", onoff(g.show_reminders)), "show_reminders", onoff(g.show_reminders), acc(g.show_reminders), "Island & Widgets");
        push("Quick Tasks Corner", format!("Status: {} · Next to Island + input", onoff(g.show_quick_tasks)), "show_quick_tasks", onoff(g.show_quick_tasks), acc(g.show_quick_tasks), "Island & Widgets");
        let cyc_lbl = match g.task_remind_mins {
            0 => "Off".to_string(),
            m if m < 60 => format!("{m}m"),
            m => format!("{}h", m / 60),
        };
        push("Task Remind Cycle", format!("Every {cyc_lbl} · Click to cycle"), "task_remind_mins", &cyc_lbl, acc(g.task_remind_mins > 0), "Island & Widgets");
        push("Renewal Alerts", format!("Status: {} · 7D 2d/1d/6h/1h · 5H <30%", onoff(g.quota_renew_alerts)), "quota_renew_alerts", onoff(g.quota_renew_alerts), acc(g.quota_renew_alerts), "Island & Widgets");
        push("AI Limit LEDs", format!("Status: {} · Quotas in Island", onoff(g.show_island_limits)), "show_island_limits", onoff(g.show_island_limits), acc(g.show_island_limits), "Island & Widgets");
        push("Today's Sessions", format!("Status: {} · Sessions tab & search", onoff(g.show_today_sessions)), "show_today_sessions", onoff(g.show_today_sessions), acc(g.show_today_sessions), "Island & Widgets");
        push("AI Done Alerts", format!("Status: {} · Notify when chats finish", onoff(g.notify_on_finish)), "notify_on_finish", onoff(g.notify_on_finish), acc(g.notify_on_finish), "Island & Widgets");

        // Appearance & Display
        let theme_label = THEME_NAMES
            .iter()
            .find(|(id, _)| *id == g.theme.as_str())
            .map(|(_, lbl)| *lbl)
            .unwrap_or("Obsidian (Default)");
        push("Theme", format!("{theme_label} · Click to cycle"), "theme", "TH", "#A78BFA", "Appearance & Behavior");
        push("Island Style", if g.island_style == "notch" { "Flush Notch (y=0)".into() } else { "Floating Pill".into() }, "island_style", if g.island_style == "notch" { "NC" } else { "PL" }, "#60A5FA", "Appearance & Behavior");
        push("Indicators", if g.island_indicator == "rings" { "Progress Rings".into() } else { "Status Dots".into() }, "island_indicator", if g.island_indicator == "rings" { "RG" } else { "DT" }, "#60A5FA", "Appearance & Behavior");
        push("Island Monitor", format!("Current: {} · Click to cycle", g.island_monitor), "island_monitor", "MN", "#94A3B8", "Appearance & Behavior");
        push("Hover Animation", if g.island_anim_ms > 0 { format!("{} ms ease-out", g.island_anim_ms) } else { "Instant (Off)".into() }, "island_anim_ms", if g.island_anim_ms > 0 { "ON" } else { "OFF" }, acc(g.island_anim_ms > 0), "Appearance & Behavior");
        push("Clipboard History", format!("Status: {} · Memory-only", onoff(g.clipboard_history)), "clipboard_history", onoff(g.clipboard_history), acc(g.clipboard_history), "Appearance & Behavior");
        push("Trim RAM on Hide", format!("Status: {} · Shrinks idle WS", onoff(g.trim_ram_on_hide)), "trim_ram_on_hide", onoff(g.trim_ram_on_hide), acc(g.trim_ram_on_hide), "Appearance & Behavior");
        push("Index Store (UWP)", format!("Status: {} · Rescans apps", onoff(g.scan_uwp_apps)), "scan_uwp_apps", onoff(g.scan_uwp_apps), acc(g.scan_uwp_apps), "Appearance & Behavior");
        push("Edit config.toml", "Open full config in editor".into(), "edit_config", "CF", "#F59E0B", "Appearance & Behavior");
        push(
            "History & Archive",
            "Analytics, token charts & retention controls".into(),
            "nav:__history__",
            "HI",
            "#10B981",
            "Appearance & Behavior",
        );
        v
    }

    fn build_archive_items(&self) -> Vec<ItemConfig> {
        let ac = &self.config.archive;
        let onoff = |b: bool| if b { "ON" } else { "OFF" };
        let acc = |b: bool| if b { "#22C55E" } else { "#64748B" };
        let mut v = Vec::new();
        let mut push = |name: &str, sub: String, key: &str, badge: &str, color: &str, sec: &str| {
            let mut it = action_item(
                name.to_string(),
                sub,
                format!("action:cfg:{key}"),
                badge,
                color,
                false,
            );
            it.section = sec.to_string();
            v.push(it);
        };
        let arch_dir = crate::archive::resolve_archive_dir(
            ac,
            self.config_path.parent().unwrap_or_else(|| std::path::Path::new(".")),
        );
        push(
            "Daily Archive",
            format!("Status: {} · Saves tokens, quotas & chats", onoff(ac.enabled)),
            "archive_enabled",
            onoff(ac.enabled),
            acc(ac.enabled),
            "Archive & Retention Controls",
        );
        let mode_lbl = match ac.chat_mode.as_str() {
            "raw" => "Raw (lossless)",
            "metadata" => "Metadata only",
            _ => "Compact (no blobs)",
        };
        push(
            "Chat Archive Mode",
            format!("{mode_lbl} · Click to cycle"),
            "archive_chat_mode",
            match ac.chat_mode.as_str() { "raw" => "RW", "metadata" => "MD", _ => "CP" },
            "#38BDF8",
            "Archive & Retention Controls",
        );
        push(
            "Keep Chats For",
            format!("{} · Click to cycle (30d–5y / Forever)", crate::archive::fmt_retention_label(ac.retention_days)),
            "archive_retention_days",
            &crate::archive::fmt_retention_short(ac.retention_days),
            if ac.retention_days == 0 { "#22C55E" } else { "#F59E0B" },
            "Archive & Retention Controls",
        );
        push(
            "Keep Ledgers For",
            format!("{} · Token/quota TSV history", crate::archive::fmt_retention_label(ac.ledger_retention_days)),
            "archive_ledger_days",
            &crate::archive::fmt_retention_short(ac.ledger_retention_days),
            if ac.ledger_retention_days == 0 { "#22C55E" } else { "#38BDF8" },
            "Archive & Retention Controls",
        );
        let int_lbl = if ac.interval_mins >= 60 {
            format!("{}h", ac.interval_mins / 60)
        } else {
            format!("{}m", ac.interval_mins)
        };
        push(
            "Archive Interval",
            format!("Every {int_lbl} · Click to cycle"),
            "archive_interval_mins",
            &int_lbl,
            "#60A5FA",
            "Archive & Retention Controls",
        );
        let cmp_lbl = if ac.compress_after_days == 0 {
            "Off".to_string()
        } else {
            crate::archive::fmt_retention_label(ac.compress_after_days)
        };
        push(
            "Compress After",
            format!("{cmp_lbl} · tar.gz closed months"),
            "archive_compress_days",
            &crate::archive::fmt_retention_short(ac.compress_after_days),
            if ac.compress_after_days > 0 { "#A78BFA" } else { "#64748B" },
            "Archive & Retention Controls",
        );
        push(
            "Full AG Transcripts",
            format!("Status: {} · Includes transcript_full.jsonl", onoff(ac.include_full_transcripts)),
            "archive_full_ag",
            onoff(ac.include_full_transcripts),
            acc(ac.include_full_transcripts),
            "Archive & Retention Controls",
        );
        let running = crate::archive::is_running();
        let (last_ep, last_cnt, last_pruned) = crate::archive::last_run_info();
        let now_sub = if running {
            "Running now… Click to stop after current file".to_string()
        } else if last_ep > 0 {
            let age = fmt_age(last_ep).unwrap_or_else(|| "just now".to_string());
            format!("Last: {age} ({last_cnt} saved, {last_pruned} pruned) · Run")
        } else {
            "Run incremental backup & ledger update now".to_string()
        };
        push(
            if running { "Stop Archive" } else { "Archive Now" },
            now_sub,
            "archive_now",
            if running { "ST" } else { "SV" },
            if running { "#EF4444" } else { "#10B981" },
            "Archive & Retention Controls",
        );
        push(
            "Prune Expired Now",
            "Delete only expired archive copies (never live chats)".to_string(),
            "archive_prune",
            "PR",
            "#F97316",
            "Archive & Retention Controls",
        );
        push(
            "Open Archive Folder",
            arch_dir.to_string_lossy().to_string(),
            "archive_open",
            "FD",
            "#F59E0B",
            "Archive & Retention Controls",
        );
        v
    }

    pub fn rebuild_displayed(&mut self) {
        let raw_q = self.search_query.trim();
        let q = raw_q.to_lowercase();
        let mut items = Vec::new();

        if q.is_empty() {
            if let Some(page) = self.pages.get(self.active_page) {
                items = page.items.clone();
            }
        } else if let Some(expr) = raw_q.strip_prefix('=') {
            if let Some(val) = eval_math(expr) {
                let s = format_math(val);
                items.push(action_item(
                    format!("= {s}"),
                    format!("{expr} · Enter to copy"),
                    format!("action:copy:{s}"),
                    "=",
                    "#10B981",
                    false,
                ));
            }
        } else if let Some(cmd) = raw_q.strip_prefix('>') {
            let cmd = cmd.trim();
            if !cmd.is_empty() {
                items.push(action_item(
                    format!("Run: {cmd}"),
                    "Run in terminal · Enter to run".to_string(),
                    format!("action:term:{cmd}"),
                    ">_",
                    "#60A5FA",
                    false,
                ));
            }
        } else if let Some(wq) = raw_q.strip_prefix('?') {
            let wq = wq.trim();
            if !wq.is_empty() {
                items.push(action_item(
                    format!("Search web: {wq}"),
                    "Search DuckDuckGo in browser".to_string(),
                    format!("action:web:{wq}"),
                    "?",
                    "#34D399",
                    false,
                ));
            }
        } else if let Some(dur) = raw_q
            .strip_prefix("timer ")
            .or_else(|| raw_q.strip_prefix("t "))
        {
            let dur = dur.trim();
            if self.timer.is_active() {
                let lbl = if self.timer.is_running() { "Pause timer" } else { "Resume timer" };
                items.push(action_item(
                    format!("{lbl} ({})", self.timer.format_mmss()),
                    "Current focus timer".to_string(),
                    "action:timer:toggle".to_string(),
                    "TM",
                    "#F59E0B",
                    false,
                ));
                items.push(action_item(
                    "Stop focus timer".to_string(),
                    "Cancel countdown and stop timer".to_string(),
                    "action:timer:stop".to_string(),
                    "TM",
                    "#EF4444",
                    false,
                ));
            }
            if let Some(secs) = parse_duration_secs(dur) {
                let pretty = if secs >= 3600 {
                    format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
                } else if secs >= 60 {
                    format!("{}m {}s", secs / 60, secs % 60)
                } else {
                    format!("{secs}s")
                };
                items.push(action_item(
                    format!("Start {pretty} timer"),
                    "Countdown in Island · Enter".to_string(),
                    format!("action:timer:{secs}"),
                    "TM",
                    "#F59E0B",
                    false,
                ));
            }
        } else if let Some(city) = raw_q.strip_prefix("city ") {
            let city = city.trim();
            if !city.is_empty() {
                items.push(action_item(
                    format!("Weather: {city}"),
                    "Enable Weather & fetch now".to_string(),
                    format!("action:city:{city}"),
                    "WX",
                    "#38BDF8",
                    false,
                ));
            }
        } else if q == "news" {
            if !self.config.general.show_news {
                items.push(action_item(
                    "Enable News Headlines".to_string(),
                    "Fetch BBC World RSS via winhttp".to_string(),
                    "action:cfg:show_news".to_string(),
                    "NW",
                    "#06B6D4",
                    false,
                ));
            } else if let Some(n) = &self.news {
                if !n.items.is_empty() {
                    for it in &n.items {
                        items.push(action_item(
                            it.title.clone(),
                            "Click to open article in browser".to_string(),
                            format!("action:url:{}", it.url),
                            "NW",
                            "#06B6D4",
                            false,
                        ));
                    }
                } else {
                    items.push(action_item(
                        if self.news_loading { "Loading headlines…".into() } else { "Refresh headlines".into() },
                        if n.error.is_empty() { "BBC World RSS".into() } else { n.error.clone() },
                        "action:cfg:news_refresh".to_string(),
                        "NW",
                        "#06B6D4",
                        false,
                    ));
                }
            } else {
                items.push(action_item(
                    if self.news_loading { "Loading headlines…".into() } else { "Fetch headlines".into() },
                    "BBC World RSS".to_string(),
                    "action:cfg:news_refresh".to_string(),
                    "NW",
                    "#06B6D4",
                    false,
                ));
            }
        } else if q == "todo" || q == "task" || q == "tasks" || q.starts_with("todo ") || q.starts_with("task ") {
            let arg = raw_q.split_once(' ').map(|(_, r)| r.trim()).unwrap_or("");
            if arg.eq_ignore_ascii_case("clear") {
                items.push(action_item(
                    "Clear completed to-dos".to_string(),
                    "Removes checked to-do tasks".to_string(),
                    "action:rem:clear:todo".to_string(),
                    "TD",
                    "#38BDF8",
                    false,
                ));
            } else if !arg.is_empty() {
                items.push(action_item(
                    format!("Add To-Do: {arg}"),
                    "Saved locally in reminders.tsv · Enter".to_string(),
                    format!("action:rem:add-todo:{arg}"),
                    "TD",
                    "#38BDF8",
                    false,
                ));
            } else {
                let mut has_done = false;
                for r in self.reminders.items.iter().filter(|r| r.kind == EntryKind::Todo || q == "tasks") {
                    if r.done {
                        has_done = true;
                    }
                    let (title, target, badge, accent, sub) = match r.kind {
                        EntryKind::Note => (
                            r.text.clone(),
                            format!("action:rem:copy:{}", r.id),
                            "NT",
                            "#A78BFA",
                            format!("Note #{} · Click to copy · del {}", r.id, r.id),
                        ),
                        EntryKind::Reminder => {
                            let offset_secs = (self.config.monitor.utc_offset_hours * 3600.0) as i64;
                            let (line, due) = format_reminder_line(r, self.config.general.clock_24h, offset_secs);
                            (
                                line,
                                format!("action:rem:toggle:{}", r.id),
                                if r.done { "OK" } else { "RM" },
                                if r.done { "#22C55E" } else { "#F59E0B" },
                                if r.done { "Click to restore".into() } else if due { "Due now · Click to complete".into() } else { "Click to complete".into() },
                            )
                        }
                        EntryKind::Todo => (
                            if r.done { format!("Done · {}", r.text) } else { r.text.clone() },
                            format!("action:rem:toggle:{}", r.id),
                            if r.done { "OK" } else { "TD" },
                            if r.done { "#22C55E" } else { "#38BDF8" },
                            if r.done { "Click to restore".into() } else { "Click to complete".into() },
                        ),
                    };
                    items.push(action_item(title, sub, target, badge, accent, false));
                }
                if has_done {
                    items.push(action_item(
                        "Clear completed".to_string(),
                        "Removes checked items".to_string(),
                        if q == "tasks" { "action:rem:clear".to_string() } else { "action:rem:clear:todo".to_string() },
                        "CL",
                        "#94A3B8",
                        false,
                    ));
                }
            }
        } else if q == "note" || q == "notes" || q.starts_with("note ") {
            let arg = raw_q.split_once(' ').map(|(_, r)| r.trim()).unwrap_or("");
            if !arg.is_empty() && !arg.eq_ignore_ascii_case("list") {
                items.push(action_item(
                    format!("Add Note: {arg}"),
                    "Saved locally · Click later to copy · Enter".to_string(),
                    format!("action:rem:add-note:{arg}"),
                    "NT",
                    "#A78BFA",
                    false,
                ));
            } else {
                for r in self.reminders.items.iter().filter(|r| r.kind == EntryKind::Note) {
                    items.push(action_item(
                        r.text.clone(),
                        format!("Note #{} · Click to copy · del {}", r.id, r.id),
                        format!("action:rem:copy:{}", r.id),
                        "NT",
                        "#A78BFA",
                        false,
                    ));
                }
            }
        } else if let Some(id_s) = q.strip_prefix("del ").map(str::trim) {
            if let Ok(id) = id_s.parse::<u64>() {
                if let Some(txt) = self.reminders.get_text(id) {
                    items.push(action_item(
                        format!("Delete #{id}: {txt}"),
                        "Removes this task, note, or reminder".to_string(),
                        format!("action:rem:del:{id}"),
                        "DL",
                        "#EF4444",
                        false,
                    ));
                }
            }
        } else if q == "rem" || q == "reminders" || q.starts_with("rem ") || q.starts_with("remind ") {
            let arg = raw_q
                .split_once(' ')
                .map(|(_, r)| r.trim())
                .unwrap_or("");
            if arg.eq_ignore_ascii_case("clear") {
                items.push(action_item(
                    "Clear completed reminders".to_string(),
                    "Removes checked reminders".to_string(),
                    "action:rem:clear:rem".to_string(),
                    "RM",
                    "#F59E0B",
                    false,
                ));
            } else if !arg.is_empty() {
                items.push(action_item(
                    format!("Remind: {arg}"),
                    "Supports 15m / 14:30 prefix · Enter".to_string(),
                    format!("action:rem:add:{arg}"),
                    "RM",
                    "#F59E0B",
                    false,
                ));
            } else {
                let offset_secs = (self.config.monitor.utc_offset_hours * 3600.0) as i64;
                let mut has_done = false;
                for r in self.reminders.items.iter().filter(|r| r.kind == EntryKind::Reminder) {
                    if r.done {
                        has_done = true;
                    }
                    let (line, due) = format_reminder_line(r, self.config.general.clock_24h, offset_secs);
                    items.push(action_item(
                        line,
                        if r.done {
                            "Click to mark active".to_string()
                        } else if due {
                            "Due now · Click to mark done".to_string()
                        } else {
                            "Click to mark done".to_string()
                        },
                        format!("action:rem:toggle:{}", r.id),
                        if r.done { "OK" } else { "RM" },
                        if r.done { "#22C55E" } else { "#F59E0B" },
                        !r.done && due,
                    ));
                }
                if has_done {
                    items.push(action_item(
                        "Clear completed reminders".to_string(),
                        "Removes checked reminders".to_string(),
                        "action:rem:clear:rem".to_string(),
                        "RM",
                        "#94A3B8",
                        false,
                    ));
                }
            }
        } else if q == "media" || q == "spotify" {
            items.push(action_item(
                "Play / Pause Media".to_string(),
                self.media.display_line(),
                "action:media:toggle".to_string(),
                "||",
                "#22C55E",
                false,
            ));
            items.push(action_item(
                "Next Track".to_string(),
                "Skip forward".to_string(),
                "action:media:next".to_string(),
                ">>",
                "#60A5FA",
                false,
            ));
            items.push(action_item(
                "Previous Track".to_string(),
                "Skip back".to_string(),
                "action:media:prev".to_string(),
                "<<",
                "#60A5FA",
                false,
            ));
        } else if let Some(filt) = raw_q.strip_prefix("kill ") {
            for (pid, name) in list_processes(filt, 24) {
                items.push(action_item(
                    name,
                    format!("PID {pid} · Enter to terminate"),
                    format!("action:kill:{pid}"),
                    "PID",
                    "#EF4444",
                    false,
                ));
            }
        } else if self.config.general.show_today_sessions
            && (q == "sessions" || q == "today" || q.starts_with("sessions ") || q.starts_with("today "))
        {
            let filt = raw_q
                .split_once(' ')
                .map(|(_, r)| r.trim().to_lowercase())
                .unwrap_or_default();
            if let Some(snap) = &self.usage {
                for (i, s) in snap.today_sessions.iter().enumerate() {
                    let hay = format!("{} {} {}", s.title, s.agent_label, s.workspace).to_lowercase();
                    if filt.is_empty() || hay.contains(&filt) {
                        let age = fmt_age(s.updated_at).map(|a| format!(" · {a}")).unwrap_or_default();
                        let ws = if s.workspace.is_empty() {
                            String::new()
                        } else {
                            format!(" · {}", s.workspace)
                        };
                        let acc_col = match s.provider.as_str() {
                            "claude" => "#D97757",
                            "codex" => "#10A37F",
                            "antigravity" => "#7C5CFF",
                            "deepai" => "#06B6D4",
                            "opencode" => "#60A5FA",
                            _ => "#94A3B8",
                        };
                        items.push(action_item(
                            s.title.clone(),
                            format!("{}{ws}{age}", s.agent_label),
                            format!("action:session:{i}"),
                            &crate::sessions::session_badge(&s.provider, &s.agent_label),
                            acc_col,
                            false,
                        ));
                    }
                }
            }
        } else if self.config.general.clipboard_history && (q == "clip" || q.starts_with("clip ")) {
            let filt = raw_q.get(5..).unwrap_or("").trim().to_lowercase();
            for (i, c) in self.clipboard.items.iter().enumerate() {
                if filt.is_empty() || c.text.to_lowercase().contains(&filt) {
                    items.push(action_item(
                        c.preview.clone(),
                        format!("{} chars · Click to copy", c.text.chars().count()),
                        format!("action:clip:{i}"),
                        "CP",
                        "#A78BFA",
                        c.pinned,
                    ));
                }
            }
        } else {
            let mut seen = HashSet::new();
            let mut prefix_matches = Vec::new();
            let mut sub_matches = Vec::new();

            let mut consider = |it: &ItemConfig| {
                let key = format!("{}|{}", it.name.to_lowercase(), it.target.to_lowercase());
                if !seen.insert(key) {
                    return;
                }
                let name_l = it.name.to_lowercase();
                let sub_l = it.subtitle.to_lowercase();
                let sec_l = it.section.to_lowercase();
                let tgt_l = it.target.to_lowercase();
                if name_l.starts_with(&q) {
                    prefix_matches.push(it.clone());
                } else if name_l.contains(&q)
                    || sub_l.contains(&q)
                    || sec_l.contains(&q)
                    || tgt_l.contains(&q)
                {
                    sub_matches.push(it.clone());
                }
            };

            for p in &self.config.pages {
                for it in &p.items {
                    if !self.config.general.hide_missing || item_exists(it) {
                        consider(it);
                    }
                }
            }
            for it in &self.config.pinned_extras {
                if !self.config.general.hide_missing || item_exists(it) {
                    consider(it);
                }
            }
            for it in &self.all_apps {
                consider(it);
            }
            for s in &self.shelf.items {
                let it = action_item(
                    s.name.clone(),
                    s.path.clone(),
                    format!("action:shelf:{}", s.path),
                    "FL",
                    "#38BDF8",
                    s.pinned,
                );
                consider(&it);
            }
            prefix_matches.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            sub_matches.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            items.extend(prefix_matches);
            items.extend(sub_matches);
        }

        let missing: Vec<bool> = items
            .iter()
            .map(|it| {
                if it.kind == ItemKind::App || it.kind == ItemKind::Cli {
                    !item_exists(it)
                } else {
                    false
                }
            })
            .collect();

        self.displayed_items = items;
        self.displayed_missing = missing;
        self.selected_card = if !q.is_empty() && !self.displayed_items.is_empty() {
            Some(0)
        } else {
            None
        };
        let view_key = (self.active_page_id().to_string(), q.clone());
        let same_view = view_key == self.last_displayed_key;
        self.last_displayed_key = view_key;
        if !same_view {
            self.scroll_y = 0.0;
        }
        self.recompute_layout();
    }

    pub fn recompute_layout(&mut self) {
        let w = self.config.general.panel_width;
        let h = self.config.general.panel_height;
        let cols = self.config.general.columns.clamp(2, 5);

        let close_btn = RectF::new(w - 42.0, 15.0, 30.0, 30.0);
        let reload_btn = RectF::new(close_btn.x - 36.0, 15.0, 30.0, 30.0);
        let config_btn = RectF::new(reload_btn.x - 36.0, 15.0, 30.0, 30.0);

        let mut right_edge = config_btn.x - 10.0;
        let weather_pill_rect = if self.config.general.show_weather {
            let ww = 84.0;
            let wr = RectF::new(right_edge - ww, 14.0, ww, 34.0);
            right_edge = wr.x - 6.0;
            Some(wr)
        } else {
            None
        };
        let clock_pill_rect = if self.config.general.show_clock {
            let cw = if self.config.general.clock_show_seconds {
                86.0
            } else if !self.config.general.clock_24h {
                78.0
            } else {
                60.0
            };
            let cr = RectF::new(right_edge - cw, 14.0, cw, 34.0);
            right_edge = cr.x - 8.0;
            Some(cr)
        } else {
            None
        };

        let search_x = SIDEBAR_W + 18.0;
        let search_w = (right_edge - 4.0 - search_x).max(160.0);
        let search_rect = RectF::new(search_x, 14.0, search_w, 34.0);
        let clear_search_rect = if !self.search_query.is_empty() {
            Some(RectF::new(search_rect.right() - 28.0, search_rect.y + 5.0, 24.0, 24.0))
        } else {
            None
        };

        let sidebar_rect = RectF::new(0.0, HEADER_H, SIDEBAR_W, (h - HEADER_H - FOOTER_H).max(60.0));
        let count = self.pages.len().max(1);
        let avail_nav_h = (sidebar_rect.h - NAV_TOP * 2.0).max(40.0);
        // Auto-compact nav row height so 12–16 pages fit cleanly without clipping behind the footer.
        let ideal_step = (avail_nav_h + NAV_GAP) / count as f32;
        let nav_h = (ideal_step - NAV_GAP).clamp(28.0, NAV_ITEM_H);
        let nav_gap = if nav_h < 34.0 { 2.0 } else { NAV_GAP };

        let mut nav_items = Vec::with_capacity(self.pages.len());
        let mut ny = HEADER_H + NAV_TOP;
        for i in 0..self.pages.len() {
            nav_items.push(NavLayout {
                page_idx: i,
                rect: RectF::new(10.0, ny, SIDEBAR_W - 20.0, nav_h),
            });
            ny += nav_h + nav_gap;
        }
        let sidebar_total_h = (ny - HEADER_H + NAV_TOP - nav_gap).max(0.0);
        let sidebar_max_scroll = (sidebar_total_h - sidebar_rect.h).max(0.0);
        self.sidebar_scroll_y = self.sidebar_scroll_y.clamp(0.0, sidebar_max_scroll);

        let content_rect = RectF::new(
            SIDEBAR_W,
            HEADER_H,
            w - SIDEBAR_W,
            h - HEADER_H - FOOTER_H,
        );

        let avail_w = content_rect.w - CONTENT_PAD_X * 2.0 - 8.0;
        let card_w = ((avail_w - CARD_GAP * (cols.saturating_sub(1) as f32)) / cols as f32).max(120.0);

        let mut sections = Vec::new();
        let mut cards = Vec::new();
        let mut usage_cards = Vec::new();
        let mut session_cards = Vec::new();
        let mut usage_fleet_strip: Option<RectF> = None;
        let mut history_active = false;
        let mut history_period_rects = [(0usize, RectF::default()); 5];
        let mut history_kpi_rects = [RectF::default(); 4];
        let mut history_daily_rect: Option<RectF> = None;
        let mut history_daily_bars: Vec<(usize, RectF)> = Vec::new();
        let mut history_hours_rect: Option<RectF> = None;
        let mut history_hour_bars: Vec<(usize, RectF)> = Vec::new();
        let mut history_accounts_rect: Option<RectF> = None;
        let mut history_workspaces_rect: Option<RectF> = None;
        let mut history_resets_rect: Option<RectF> = None;
        let mut cur_y = CONTENT_PAD_TOP;
        let searching = !self.search_query.trim().is_empty();
        let mut page_banner: Option<(String, RectF)> = None;
        let mut matrix_toggle_rect: Option<RectF> = None;
        let matrix_active = !searching && self.is_page_matrix();
        let mut matrix_slots: Vec<MatrixSlotLayout> = Vec::new();

        if !searching {
            let active_id = self
                .pages
                .get(self.active_page)
                .map(|p| p.id.as_str())
                .unwrap_or("");
            let banner_override = match active_id {
                "tools" => self.usage.as_ref().map(|snap| {
                    let base = fleet_banner_text(snap);
                    if snap.from_cache_only && snap.note.is_empty() {
                        format!("{base} · cached")
                    } else {
                        base
                    }
                }),
                "tokengauge" => self.usage.as_ref().map(|snap| {
                    if !snap.note.is_empty() {
                        return snap.note.clone();
                    }
                    let mut parts = Vec::new();
                    if let Some(hint) = best_headroom_hint(snap) {
                        parts.push(hint);
                    }
                    if let Some(age) = fmt_age(snap.captured_at) {
                        parts.push(if snap.from_cache_only {
                            format!("Cached ({age})")
                        } else {
                            format!("Updated {age}")
                        });
                    }
                    parts.push("Click to refresh · Right-click to open".to_string());
                    parts.join("  ·  ")
                }),
                "__sessions__" => self.usage.as_ref().map(|snap| {
                    let n = snap.today_sessions.len();
                    if n == 0 {
                        "No AI agent sessions recorded today yet · Refresh to rescan".to_string()
                    } else {
                        format!("{n} active today (since midnight) · Click any session to open its agent")
                    }
                }),
                _ => None,
            };
            let banner_text = banner_override.or_else(|| {
                self.pages
                    .get(self.active_page)
                    .map(|p| p.subtitle.trim().to_string())
                    .filter(|s| !s.is_empty())
            });
            if let Some(sub) = banner_text {
                let br = RectF::new(
                    content_rect.x + CONTENT_PAD_X,
                    cur_y,
                    avail_w,
                    28.0,
                );
                if self.is_page_reorderable() {
                    let tw = 96.0;
                    matrix_toggle_rect = Some(RectF::new(br.right() - tw - 5.0, br.y + 4.0, tw, 20.0));
                }
                page_banner = Some((sub, br));
                cur_y += 38.0;
            } else if self.is_page_reorderable() {
                let br = RectF::new(
                    content_rect.x + CONTENT_PAD_X,
                    cur_y,
                    avail_w,
                    28.0,
                );
                let tw = 96.0;
                matrix_toggle_rect = Some(RectF::new(br.right() - tw - 5.0, br.y + 4.0, tw, 20.0));
                page_banner = Some((
                    if matrix_active {
                        "Matrix grid · Drag to any frame or swap tiles".to_string()
                    } else {
                        "Drag tiles to reorder · Switch to Matrix for free grid slots".to_string()
                    },
                    br,
                ));
                cur_y += 38.0;
            }

            if active_id == "tokengauge" {
                if let Some(snap) = &self.usage {
                    if snap.online && !snap.accounts.is_empty() {
                        sections.push(SectionLayout {
                            title: "Live limits and usage (5-hour and weekly)".to_string(),
                            y: cur_y,
                        });
                        cur_y += SECTION_H;
                        let sr = RectF::new(
                            content_rect.x + CONTENT_PAD_X,
                            cur_y,
                            avail_w,
                            30.0,
                        );
                        usage_fleet_strip = Some(sr);
                        cur_y += 38.0;

                        let ucols = if avail_w >= 1020.0 { 3usize } else { 2usize };
                        let ugap = 10.0;
                        let ucard_h = 54.0;
                        let ucard_w = ((avail_w - ugap * (ucols.saturating_sub(1) as f32)) / ucols as f32).max(160.0);
                        for idx in 0..snap.accounts.len() {
                            let col = idx % ucols;
                            let row = idx / ucols;
                            let x = content_rect.x + CONTENT_PAD_X + (col as f32) * (ucard_w + ugap);
                            let y = cur_y + (row as f32) * (ucard_h + 6.0);
                            usage_cards.push((idx, RectF::new(x, y, ucard_w, ucard_h)));
                        }
                        let urows = (snap.accounts.len() + ucols - 1) / ucols;
                        cur_y += (urows as f32) * (ucard_h + 6.0) + 8.0;
                    }
                }
            } else if active_id == "__history__" {
                history_active = true;
                let left = content_rect.x + CONTENT_PAD_X;
                let periods = [7usize, 30, 90, 365, 0];
                let pw = 56.0;
                let pgap = 6.0;
                for (i, &d) in periods.iter().enumerate() {
                    history_period_rects[i] = (d, RectF::new(left + (i as f32) * (pw + pgap), cur_y, pw, 26.0));
                }
                cur_y += 36.0;

                // 4 KPI cards
                let kgap = 10.0;
                let kw = ((avail_w - kgap * 3.0) / 4.0).max(110.0);
                for i in 0..4 {
                    history_kpi_rects[i] = RectF::new(left + (i as f32) * (kw + kgap), cur_y, kw, 58.0);
                }
                cur_y += 68.0;

                // Daily token burn bar chart
                let dr = RectF::new(left, cur_y, avail_w, 134.0);
                history_daily_rect = Some(dr);
                if let Some(a) = &self.analytics {
                    if !a.days.is_empty() {
                        let plot_x = dr.x + 14.0;
                        let plot_w = (dr.w - 28.0).max(40.0);
                        let plot_y = dr.y + 30.0;
                        let plot_h = dr.h - 50.0;
                        let n = a.days.len();
                        let step = plot_w / n as f32;
                        let bw = (step - 3.0).clamp(4.0, 26.0);
                        for i in 0..n {
                            let bx = plot_x + (i as f32) * step + (step - bw) * 0.5;
                            history_daily_bars.push((i, RectF::new(bx, plot_y, bw, plot_h)));
                        }
                    }
                }
                cur_y += 144.0;

                // Two-column row: Peak Local Hours | Usage by Account
                let cgap = 10.0;
                let half_w = ((avail_w - cgap) * 0.5).max(180.0);
                let hr_r = RectF::new(left, cur_y, half_w, 158.0);
                history_hours_rect = Some(hr_r);
                let h_px = hr_r.x + 12.0;
                let h_pw = (hr_r.w - 24.0).max(48.0);
                let h_step = h_pw / 24.0;
                for h in 0..24 {
                    history_hour_bars.push((
                        h,
                        RectF::new(h_px + (h as f32) * h_step, hr_r.y + 30.0, h_step, hr_r.h - 50.0),
                    ));
                }
                history_accounts_rect = Some(RectF::new(left + half_w + cgap, cur_y, half_w, 158.0));
                cur_y += 168.0;

                // Two-column row: Top Workspaces | Quota Reset History
                history_workspaces_rect = Some(RectF::new(left, cur_y, half_w, 148.0));
                history_resets_rect = Some(RectF::new(left + half_w + cgap, cur_y, half_w, 148.0));
                cur_y += 158.0;
            } else if active_id == "__sessions__" {
                if let Some(snap) = &self.usage {
                    if self.config.general.show_today_sessions && !snap.today_sessions.is_empty() {
                        sections.push(SectionLayout {
                            title: format!("Used today ({})", snap.today_sessions.len()),
                            y: cur_y,
                        });
                        cur_y += SECTION_H;
                        let scols = if avail_w >= 1020.0 { 3usize } else { 2usize };
                        let sgap = 10.0;
                        let scard_h = 46.0;
                        let scard_w = ((avail_w - sgap * (scols.saturating_sub(1) as f32)) / scols as f32).max(160.0);
                        for sidx in 0..snap.today_sessions.len() {
                            let col = sidx % scols;
                            let row = sidx / scols;
                            let x = content_rect.x + CONTENT_PAD_X + (col as f32) * (scard_w + sgap);
                            let y = cur_y + (row as f32) * (scard_h + 8.0);
                            session_cards.push((sidx, RectF::new(x, y, scard_w, scard_h)));
                        }
                        let srows = (snap.today_sessions.len() + scols - 1) / scols;
                        cur_y += (srows as f32) * (scard_h + 8.0) + 8.0;
                    }
                }
            }
        }

        if searching {
            sections.push(SectionLayout {
                title: format!(
                    "Results ({}) · = math · > cmd · ? web · t 25m · city · kill",
                    self.displayed_items.len()
                ),
                y: cur_y,
            });
            cur_y += SECTION_H;
            for (idx, _) in self.displayed_items.iter().enumerate() {
                let col = idx % cols;
                let row = idx / cols;
                let x = content_rect.x + CONTENT_PAD_X + (col as f32) * (card_w + CARD_GAP);
                let y = cur_y + (row as f32) * (CARD_H + CARD_GAP);
                cards.push(CardLayout {
                    item_idx: idx,
                    rect: RectF::new(x, y, card_w, CARD_H),
                });
            }
            let rows = (self.displayed_items.len() + cols - 1) / cols;
            if rows > 0 {
                cur_y += (rows as f32) * (CARD_H + CARD_GAP);
            }
        } else if matrix_active {
            let pid = self.active_page_id();
            let mut used: HashSet<(usize, usize)> = HashSet::new();
            let mut assigned: Vec<Option<(usize, usize)>> = vec![None; self.displayed_items.len()];
            // First pass: keep saved slots that are still in-bounds and unique.
            for (idx, it) in self.displayed_items.iter().enumerate() {
                let key = item_key(it);
                if let Some(slot) = self
                    .config
                    .grid_slots
                    .iter()
                    .find(|s| s.page == pid && s.key.eq_ignore_ascii_case(&key))
                {
                    if slot.col < cols && used.insert((slot.row, slot.col)) {
                        assigned[idx] = Some((slot.row, slot.col));
                    }
                }
            }
            // Second pass: pack any unassigned/colliding items into the first free cells.
            let mut scan_r = 0usize;
            let mut scan_c = 0usize;
            for slot in &mut assigned {
                if slot.is_some() {
                    continue;
                }
                while !used.insert((scan_r, scan_c)) {
                    scan_c += 1;
                    if scan_c >= cols {
                        scan_c = 0;
                        scan_r += 1;
                    }
                }
                *slot = Some((scan_r, scan_c));
            }
            let max_occ_row = assigned
                .iter()
                .filter_map(|s| s.map(|(r, _)| r))
                .max()
                .unwrap_or(0);
            let vis_rows = (((content_rect.h - cur_y - 12.0).max(0.0)) / (CARD_H + CARD_GAP))
                .floor() as usize;
            let total_rows = (max_occ_row + 2).max(vis_rows.max(4)).min(60);

            matrix_slots.reserve(total_rows * cols);
            for r in 0..total_rows {
                for c in 0..cols {
                    let x = content_rect.x + CONTENT_PAD_X + (c as f32) * (card_w + CARD_GAP);
                    let y = cur_y + (r as f32) * (CARD_H + CARD_GAP);
                    matrix_slots.push(MatrixSlotLayout {
                        row: r,
                        col: c,
                        rect: RectF::new(x, y, card_w, CARD_H),
                        occupied: None,
                    });
                }
            }
            for (idx, pos) in assigned.into_iter().enumerate() {
                if let Some((r, c)) = pos {
                    if r < total_rows && c < cols {
                        let slot_idx = r * cols + c;
                        let rect = matrix_slots[slot_idx].rect;
                        matrix_slots[slot_idx].occupied = Some(idx);
                        cards.push(CardLayout { item_idx: idx, rect });
                    }
                }
            }
            cur_y += (total_rows as f32) * (CARD_H + CARD_GAP);
        } else {
            let mut i = 0;
            let mut last_section: Option<String> = None;
            while i < self.displayed_items.len() {
                let sec_name = self.displayed_items[i].section.trim().to_string();
                if last_section.as_deref() != Some(sec_name.as_str()) {
                    if !sec_name.is_empty() {
                        if last_section.is_some() {
                            cur_y += 10.0;
                        }
                        sections.push(SectionLayout {
                            title: sec_name.clone(),
                            y: cur_y,
                        });
                        cur_y += SECTION_H;
                    }
                    last_section = Some(sec_name.clone());
                }

                let start = i;
                while i < self.displayed_items.len()
                    && self.displayed_items[i].section.trim() == sec_name
                {
                    i += 1;
                }
                let count = i - start;
                for local_idx in 0..count {
                    let col = local_idx % cols;
                    let row = local_idx / cols;
                    let x = content_rect.x + CONTENT_PAD_X + (col as f32) * (card_w + CARD_GAP);
                    let y = cur_y + (row as f32) * (CARD_H + CARD_GAP);
                    cards.push(CardLayout {
                        item_idx: start + local_idx,
                        rect: RectF::new(x, y, card_w, CARD_H),
                    });
                }
                let rows = (count + cols - 1) / cols;
                cur_y += (rows as f32) * (CARD_H + CARD_GAP);
            }
        }

        let total_content_h = cur_y + 12.0;
        let max_scroll = (total_content_h - content_rect.h).max(0.0);
        self.scroll_y = self.scroll_y.clamp(0.0, max_scroll);

        let fy = h - FOOTER_H + 8.0;
        let fh = FOOTER_H - 16.0;
        let mut bx = w - 16.0;
        let defs = [
            (FooterButton::Lock, 62.0),
            (FooterButton::Settings, 76.0),
            (FooterButton::Terminal, 76.0),
            (FooterButton::Files, 62.0),
        ];
        let mut footer_arr = [(FooterButton::Files, RectF::default()); 4];
        for (i, (btn, bw)) in defs.iter().enumerate() {
            bx -= bw;
            footer_arr[3 - i] = (*btn, RectF::new(bx, fy, *bw, fh));
            bx -= 6.0;
        }

        self.layout = PanelLayout {
            width: w,
            height: h,
            search_rect,
            clear_search_rect,
            clock_pill_rect,
            weather_pill_rect,
            config_btn,
            reload_btn,
            close_btn,
            sidebar_rect,
            content_rect,
            nav_items,
            page_banner,
            matrix_toggle_rect,
            matrix_active,
            matrix_slots,
            usage_fleet_strip,
            usage_cards,
            session_cards,
            history_active,
            history_period_rects,
            history_kpi_rects,
            history_daily_rect,
            history_daily_bars,
            history_hours_rect,
            history_hour_bars,
            history_accounts_rect,
            history_workspaces_rect,
            history_resets_rect,
            sections,
            cards,
            footer_btns: footer_arr,
            total_content_h,
            max_scroll,
            sidebar_total_h,
            sidebar_max_scroll,
        };
    }

    pub fn hit_test(&self, lx: f32, ly: f32) -> HitTarget {
        if let Some(clr) = self.layout.clear_search_rect {
            if clr.contains(lx, ly) {
                return HitTarget::ClearSearch;
            }
        }
        if let Some(wr) = self.layout.weather_pill_rect {
            if wr.contains(lx, ly) {
                return HitTarget::WeatherPill;
            }
        }
        if let Some(cr) = self.layout.clock_pill_rect {
            if cr.contains(lx, ly) {
                return HitTarget::ClockPill;
            }
        }
        if self.layout.close_btn.contains(lx, ly) {
            return HitTarget::HeaderBtn(HeaderButton::Close);
        }
        if self.layout.reload_btn.contains(lx, ly) {
            return HitTarget::HeaderBtn(HeaderButton::Reload);
        }
        if self.layout.config_btn.contains(lx, ly) {
            return HitTarget::HeaderBtn(HeaderButton::Config);
        }
        if self.layout.search_rect.contains(lx, ly) {
            return HitTarget::SearchBox;
        }
        if self.layout.sidebar_rect.contains(lx, ly) {
            let sy = ly + self.sidebar_scroll_y;
            for nav in &self.layout.nav_items {
                if lx >= nav.rect.x && lx <= nav.rect.right() && sy >= nav.rect.y && sy <= nav.rect.bottom() {
                    return HitTarget::Nav(nav.page_idx);
                }
            }
        }
        for (btn, r) in &self.layout.footer_btns {
            if r.contains(lx, ly) {
                return HitTarget::FooterBtn(*btn);
            }
        }
        if self.layout.content_rect.contains(lx, ly) {
            let cy = ly - self.layout.content_rect.y + self.scroll_y;
            if let Some(tr) = self.layout.matrix_toggle_rect {
                if lx >= tr.x && lx <= tr.right() && cy >= tr.y && cy <= tr.bottom() {
                    return HitTarget::MatrixToggle;
                }
            }
            if self.layout.history_active {
                for &(days, pr) in &self.layout.history_period_rects {
                    if lx >= pr.x && lx <= pr.right() && cy >= pr.y && cy <= pr.bottom() {
                        return HitTarget::HistoryPeriod(days);
                    }
                }
                for &(i, br) in &self.layout.history_daily_bars {
                    if lx >= br.x && lx <= br.right() && cy >= br.y && cy <= br.bottom() {
                        return HitTarget::HistoryDay(i);
                    }
                }
                for &(h, br) in &self.layout.history_hour_bars {
                    if lx >= br.x && lx <= br.right() && cy >= br.y && cy <= br.bottom() {
                        return HitTarget::HistoryHour(h);
                    }
                }
            }
            for (uidx, urect) in &self.layout.usage_cards {
                if lx >= urect.x && lx <= urect.right() && cy >= urect.y && cy <= urect.bottom() {
                    return HitTarget::UsageCard(*uidx);
                }
            }
            for (sidx, srect) in &self.layout.session_cards {
                if lx >= srect.x && lx <= srect.right() && cy >= srect.y && cy <= srect.bottom() {
                    return HitTarget::SessionCard(*sidx);
                }
            }
            for card in &self.layout.cards {
                if lx >= card.rect.x
                    && lx <= card.rect.right()
                    && cy >= card.rect.y
                    && cy <= card.rect.bottom()
                {
                    return HitTarget::Card(card.item_idx);
                }
            }
            if self.layout.matrix_active {
                for slot in &self.layout.matrix_slots {
                    if slot.occupied.is_none()
                        && lx >= slot.rect.x
                        && lx <= slot.rect.right()
                        && cy >= slot.rect.y
                        && cy <= slot.rect.bottom()
                    {
                        return HitTarget::EmptySlot(slot.row, slot.col);
                    }
                }
            }
        }
        HitTarget::None
    }

    pub fn set_page(&mut self, idx: usize) {
        if idx < self.pages.len() {
            self.active_page = idx;
            self.search_query.clear();
            self.hover = HitTarget::None;
            self.drag_tile = None;
            self.rebuild_displayed();
        }
    }

    pub fn active_page_id(&self) -> &str {
        self.pages
            .get(self.active_page)
            .map(|p| p.id.as_str())
            .unwrap_or("")
    }

    pub fn active_config_page_index(&self) -> Option<usize> {
        if !self.search_query.trim().is_empty() {
            return None;
        }
        let id = self.active_page_id();
        if id.starts_with("__") {
            return None;
        }
        self.config.pages.iter().position(|p| p.id == id)
    }

    pub fn is_page_reorderable(&self) -> bool {
        if !self.search_query.trim().is_empty() {
            return false;
        }
        let id = self.active_page_id();
        id == "__pinned__" || (!id.is_empty() && !id.starts_with("__"))
    }

    pub fn is_page_matrix(&self) -> bool {
        if !self.is_page_reorderable() {
            return false;
        }
        let id = self.active_page_id();
        self.config.matrix_pages.iter().any(|p| p == id)
    }

    fn materialize_matrix_slots(&mut self) {
        let pid = self.active_page_id().to_string();
        if pid.is_empty() || !self.layout.matrix_active {
            return;
        }
        let mut new_slots: Vec<GridSlot> = Vec::with_capacity(self.displayed_items.len());
        for s in &self.layout.matrix_slots {
            if let Some(idx) = s.occupied {
                if let Some(it) = self.displayed_items.get(idx) {
                    new_slots.push(GridSlot {
                        page: pid.clone(),
                        key: item_key(it),
                        row: s.row,
                        col: s.col,
                    });
                }
            }
        }
        self.config.grid_slots.retain(|s| s.page != pid);
        self.config.grid_slots.extend(new_slots);
    }

    pub fn toggle_page_matrix(&mut self) -> bool {
        if !self.is_page_reorderable() {
            return false;
        }
        let pid = self.active_page_id().to_string();
        if let Some(pos) = self.config.matrix_pages.iter().position(|p| p == &pid) {
            self.config.matrix_pages.remove(pos);
        } else {
            self.config.matrix_pages.push(pid.clone());
            // Seed initial cell positions from current order when enabling for the first time.
            let has_any = self.config.grid_slots.iter().any(|s| s.page == pid);
            if !has_any {
                let cols = self.config.general.columns.clamp(2, 5);
                for (idx, it) in self.displayed_items.iter().enumerate() {
                    self.config.grid_slots.push(GridSlot {
                        page: pid.clone(),
                        key: item_key(it),
                        row: idx / cols,
                        col: idx % cols,
                    });
                }
            }
        }
        self.drag_tile = None;
        self.recompute_layout();
        true
    }

    pub fn place_item_in_slot(&mut self, item_idx: usize, dst_row: usize, dst_col: usize) -> bool {
        let cols = self.config.general.columns.clamp(2, 5);
        if !self.is_page_matrix() || dst_col >= cols || item_idx >= self.displayed_items.len() {
            return false;
        }
        self.materialize_matrix_slots();
        let pid = self.active_page_id().to_string();
        let src_key = item_key(&self.displayed_items[item_idx]);
        let Some(src_pos) = self
            .config
            .grid_slots
            .iter()
            .position(|s| s.page == pid && s.key.eq_ignore_ascii_case(&src_key))
        else {
            return false;
        };
        let (src_row, src_col) = (
            self.config.grid_slots[src_pos].row,
            self.config.grid_slots[src_pos].col,
        );
        if (src_row, src_col) == (dst_row, dst_col) {
            return false;
        }
        if let Some(occ_pos) = self
            .config
            .grid_slots
            .iter()
            .position(|s| s.page == pid && s.row == dst_row && s.col == dst_col)
        {
            self.config.grid_slots[occ_pos].row = src_row;
            self.config.grid_slots[occ_pos].col = src_col;
        }
        self.config.grid_slots[src_pos].row = dst_row;
        self.config.grid_slots[src_pos].col = dst_col;
        self.recompute_layout();
        true
    }

    pub fn compact_matrix_page(&mut self) -> bool {
        if !self.is_page_matrix() {
            return false;
        }
        let pid = self.active_page_id().to_string();
        let cols = self.config.general.columns.clamp(2, 5);
        let mut ordered: Vec<String> = self
            .layout
            .matrix_slots
            .iter()
            .filter_map(|s| s.occupied.and_then(|i| self.displayed_items.get(i)).map(item_key))
            .collect();
        if ordered.is_empty() {
            ordered = self.displayed_items.iter().map(item_key).collect();
        }
        self.config.grid_slots.retain(|s| s.page != pid);
        for (i, key) in ordered.into_iter().enumerate() {
            self.config.grid_slots.push(GridSlot {
                page: pid.clone(),
                key,
                row: i / cols,
                col: i % cols,
            });
        }
        self.recompute_layout();
        true
    }

    pub fn can_drag_item(&self, item_idx: usize) -> bool {
        self.is_page_reorderable()
            && self
                .displayed_items
                .get(item_idx)
                .is_some_and(|it| !it.target.starts_with("action:"))
    }

    pub fn item_home_page_id(&self, item: &ItemConfig) -> Option<String> {
        let key = item_key(item);
        self.config
            .pages
            .iter()
            .find(|p| p.items.iter().any(|it| item_key(it) == key))
            .map(|p| p.id.clone())
    }

    pub fn active_page_sections(&self) -> Vec<String> {
        let Some(pi) = self.active_config_page_index() else {
            return Vec::new();
        };
        let mut secs: Vec<String> = Vec::new();
        for it in &self.config.pages[pi].items {
            let s = it.section.trim();
            if !s.is_empty() && !secs.iter().any(|x| x == s) {
                secs.push(s.to_string());
            }
        }
        if secs.len() >= 2 { secs } else { Vec::new() }
    }

    fn is_valid_nav_drop(&self, src_item: &ItemConfig, target_page_idx: usize) -> bool {
        let Some(target_page) = self.pages.get(target_page_idx) else {
            return false;
        };
        let tid = target_page.id.as_str();
        let active_id = self.active_page_id();
        if tid == active_id {
            return false;
        }
        if tid == "__pinned__" {
            return !src_item.pinned;
        }
        if tid.starts_with("__") {
            return false;
        }
        self.item_home_page_id(src_item).as_deref() != Some(tid)
    }

    pub fn update_drag(&mut self, lx: f32, ly: f32) -> bool {
        let Some(mut d) = self.drag_tile.take() else {
            return false;
        };
        d.cur_x = lx;
        d.cur_y = ly;
        if !d.active {
            let dx = lx - d.start_x;
            let dy = ly - d.start_y;
            if dx * dx + dy * dy < 36.0 {
                self.drag_tile = Some(d);
                return false;
            }
            d.active = true;
        }
        let Some(src_item) = self.displayed_items.get(d.item_idx).cloned() else {
            return true;
        };

        d.target_nav = None;
        d.target_card = None;
        d.target_slot = None;

        // Sidebar drop: move onto a user page or pin onto Pinned.
        if self.layout.sidebar_rect.contains(lx, ly) {
            let sbr = self.layout.sidebar_rect;
            if self.layout.sidebar_max_scroll > 0.0 {
                if ly < sbr.y + 24.0 {
                    self.sidebar_scroll_y = (self.sidebar_scroll_y - 10.0).max(0.0);
                } else if ly > sbr.bottom() - 24.0 {
                    self.sidebar_scroll_y =
                        (self.sidebar_scroll_y + 10.0).min(self.layout.sidebar_max_scroll);
                }
            }
            let sy = ly + self.sidebar_scroll_y;
            for nav in &self.layout.nav_items {
                if lx >= nav.rect.x
                    && lx <= nav.rect.right()
                    && sy >= nav.rect.y
                    && sy <= nav.rect.bottom()
                {
                    if self.is_valid_nav_drop(&src_item, nav.page_idx) {
                        d.target_nav = Some(nav.page_idx);
                    }
                    break;
                }
            }
            self.drag_tile = Some(d);
            return true;
        }

        // Content drop: Matrix cell placement/swap OR Flow before/after reorder.
        let cr = self.layout.content_rect;
        if cr.contains(lx, ly) {
            if self.layout.max_scroll > 0.0 {
                if ly < cr.y + 28.0 {
                    self.scroll_y = (self.scroll_y - 14.0).max(0.0);
                } else if ly > cr.bottom() - 28.0 {
                    self.scroll_y = (self.scroll_y + 14.0).min(self.layout.max_scroll);
                }
            }
            let cy = ly - cr.y + self.scroll_y;
            if self.layout.matrix_active && !self.layout.matrix_slots.is_empty() {
                let mut best: Option<(usize, usize, Option<usize>, f32)> = None;
                for slot in &self.layout.matrix_slots {
                    if lx >= slot.rect.x
                        && lx <= slot.rect.right()
                        && cy >= slot.rect.y
                        && cy <= slot.rect.bottom()
                    {
                        best = Some((slot.row, slot.col, slot.occupied, 0.0));
                        break;
                    }
                    let cx = slot.rect.x + slot.rect.w * 0.5;
                    let rcy = slot.rect.y + slot.rect.h * 0.5;
                    let dx = lx - cx;
                    let dy = cy - rcy;
                    let dist = dx * dx + dy * dy * 4.0;
                    if best.is_none_or(|(_, _, _, bd)| dist < bd) {
                        best = Some((slot.row, slot.col, slot.occupied, dist));
                    }
                }
                if let Some((r, c, occ, _)) = best {
                    if occ != Some(d.item_idx) {
                        d.target_slot = Some((r, c));
                        d.target_card = occ;
                    }
                }
            } else if !self.layout.cards.is_empty() {
                let mut best: Option<(usize, bool, f32)> = None;
                for cl in &self.layout.cards {
                    if lx >= cl.rect.x
                        && lx <= cl.rect.right()
                        && cy >= cl.rect.y
                        && cy <= cl.rect.bottom()
                    {
                        best = Some((cl.item_idx, lx > cl.rect.x + cl.rect.w * 0.5, 0.0));
                        break;
                    }
                    let cx = cl.rect.x + cl.rect.w * 0.5;
                    let rcy = cl.rect.y + cl.rect.h * 0.5;
                    let dx = lx - cx;
                    let dy = cy - rcy;
                    // Weight vertical distance stronger so snapping prefers the cursor's row.
                    let dist = dx * dx + dy * dy * 4.0;
                    if best.is_none_or(|(_, _, bd)| dist < bd) {
                        best = Some((cl.item_idx, lx > cx, dist));
                    }
                }
                if let Some((idx, after, _)) = best {
                    if idx != d.item_idx {
                        d.target_card = Some(idx);
                        d.target_after = after;
                    }
                }
            }
        }
        self.drag_tile = Some(d);
        true
    }

    fn find_config_item_pos(
        page_items: &[ItemConfig],
        displayed_items: &[ItemConfig],
        displayed_idx: usize,
        hide_missing: bool,
    ) -> Option<usize> {
        let target = displayed_items.get(displayed_idx)?;
        if !hide_missing && page_items.len() == displayed_items.len() {
            return Some(displayed_idx);
        }
        let key = item_key(target);
        page_items.iter().position(|it| item_key(it) == key)
    }

    pub fn reorder_displayed(&mut self, src_idx: usize, dst_idx: usize, after: bool) -> bool {
        if !self.is_page_reorderable()
            || src_idx == dst_idx
            || src_idx >= self.displayed_items.len()
            || dst_idx >= self.displayed_items.len()
        {
            return false;
        }
        if self.active_page_id() == "__pinned__" {
            let mut order: Vec<String> = self.displayed_items.iter().map(item_key).collect();
            let moved = order.remove(src_idx);
            let mut ins = dst_idx + usize::from(after);
            if src_idx < ins {
                ins = ins.saturating_sub(1);
            }
            ins = ins.min(order.len());
            order.insert(ins, moved);
            self.config.pinned_order = order;
            self.rebuild_pages();
            self.rebuild_displayed();
            return true;
        }
        let Some(pi) = self.active_config_page_index() else {
            return false;
        };
        let hide_missing = self.config.general.hide_missing;
        let Some(src_pos) = Self::find_config_item_pos(
            &self.config.pages[pi].items,
            &self.displayed_items,
            src_idx,
            hide_missing,
        ) else {
            return false;
        };
        let Some(dst_pos) = Self::find_config_item_pos(
            &self.config.pages[pi].items,
            &self.displayed_items,
            dst_idx,
            hide_missing,
        ) else {
            return false;
        };
        if src_pos == dst_pos {
            return false;
        }
        let dst_section = self.config.pages[pi].items[dst_pos].section.clone();
        let mut moved = self.config.pages[pi].items.remove(src_pos);
        moved.section = dst_section;
        let mut ins = dst_pos + usize::from(after);
        if src_pos < ins {
            ins = ins.saturating_sub(1);
        }
        ins = ins.min(self.config.pages[pi].items.len());
        self.config.pages[pi].items.insert(ins, moved);
        self.rebuild_pages();
        self.rebuild_displayed();
        true
    }

    pub fn move_item_step(&mut self, item_idx: usize, delta: isize) -> bool {
        if self.is_page_matrix() {
            let cols = self.config.general.columns.clamp(2, 5);
            let Some(slot) = self
                .layout
                .matrix_slots
                .iter()
                .find(|s| s.occupied == Some(item_idx))
            else {
                return false;
            };
            let cur_lin = (slot.row * cols + slot.col) as isize;
            let next_lin = cur_lin + delta;
            if next_lin < 0 {
                return false;
            }
            let next = next_lin as usize;
            return self.place_item_in_slot(item_idx, next / cols, next % cols);
        }
        let len = self.displayed_items.len() as isize;
        let dst = item_idx as isize + delta;
        if dst < 0 || dst >= len {
            return false;
        }
        self.reorder_displayed(item_idx, dst as usize, delta > 0)
    }

    pub fn move_item_to_section(&mut self, item_idx: usize, section: &str) -> bool {
        let Some(pi) = self.active_config_page_index() else {
            return false;
        };
        let hide_missing = self.config.general.hide_missing;
        let Some(src_pos) = Self::find_config_item_pos(
            &self.config.pages[pi].items,
            &self.displayed_items,
            item_idx,
            hide_missing,
        ) else {
            return false;
        };
        if self.config.pages[pi].items[src_pos].section.trim() == section.trim() {
            return false;
        }
        let mut moved = self.config.pages[pi].items.remove(src_pos);
        moved.section = section.to_string();
        let ins = self.config.pages[pi]
            .items
            .iter()
            .rposition(|it| it.section.trim() == section.trim())
            .map(|p| p + 1)
            .unwrap_or(self.config.pages[pi].items.len());
        self.config.pages[pi].items.insert(ins, moved);
        self.rebuild_pages();
        self.rebuild_displayed();
        true
    }

    pub fn move_item_to_page(&mut self, item: &ItemConfig, target_page_id: &str) -> bool {
        if item.target.starts_with("action:") {
            return false;
        }
        if target_page_id == "__pinned__" {
            if !item.pinned {
                self.toggle_pin(item);
                return true;
            }
            return false;
        }
        let Some(dst_pi) = self.config.pages.iter().position(|p| p.id == target_page_id) else {
            return false;
        };
        let key = item_key(item);
        let mut removed: Option<ItemConfig> = None;
        let mut removed_from: Option<String> = None;
        for (pi, page) in self.config.pages.iter_mut().enumerate() {
            if let Some(pos) = page.items.iter().position(|it| item_key(it) == key) {
                if pi == dst_pi {
                    return false;
                }
                removed_from = Some(page.id.clone());
                removed = Some(page.items.remove(pos));
                break;
            }
        }
        if let Some(src_pid) = removed_from {
            self.config
                .grid_slots
                .retain(|s| !(s.page == src_pid && s.key.eq_ignore_ascii_case(&key)));
        }
        if removed.is_none() {
            if let Some(pos) = self
                .config
                .pinned_extras
                .iter()
                .position(|it| item_key(it) == key)
            {
                let mut ex = self.config.pinned_extras.remove(pos);
                ex.pinned = true;
                removed = Some(ex);
            }
        }
        let mut moved = removed.unwrap_or_else(|| {
            let mut copy = item.clone();
            copy.pinned = false;
            copy
        });
        let dst_section = self.config.pages[dst_pi]
            .items
            .iter()
            .rev()
            .map(|it| it.section.trim())
            .find(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| self.config.pages[dst_pi].title.clone());
        moved.section = dst_section;
        self.config.pages[dst_pi].items.push(moved);
        self.rebuild_pages();
        self.rebuild_displayed();
        true
    }

    pub fn reset_pinned_order(&mut self) -> bool {
        if self.config.pinned_order.is_empty() {
            return false;
        }
        self.config.pinned_order.clear();
        self.rebuild_pages();
        self.rebuild_displayed();
        true
    }

    pub fn toggle_pin(&mut self, item: &ItemConfig) -> bool {
        if item.target.starts_with("action:") {
            return false;
        }
        let mut found = false;
        let mut now_pinned = false;
        for page in &mut self.config.pages {
            for it in &mut page.items {
                if it.name.eq_ignore_ascii_case(&item.name)
                    && it.target.eq_ignore_ascii_case(&item.target)
                {
                    it.pinned = !it.pinned;
                    now_pinned = it.pinned;
                    found = true;
                }
            }
        }
        if !found {
            if let Some(pos) = self.config.pinned_extras.iter().position(|it| {
                it.name.eq_ignore_ascii_case(&item.name)
                    && it.target.eq_ignore_ascii_case(&item.target)
            }) {
                self.config.pinned_extras.remove(pos);
                now_pinned = false;
            } else {
                let mut copy = item.clone();
                copy.pinned = true;
                copy.section = "Pinned Extras".to_string();
                self.config.pinned_extras.push(copy);
                now_pinned = true;
            }
        }
        if !now_pinned {
            let key = item_key(item);
            self.config
                .pinned_order
                .retain(|k| !k.eq_ignore_ascii_case(&key));
            self.config
                .grid_slots
                .retain(|s| !(s.page == "__pinned__" && s.key.eq_ignore_ascii_case(&key)));
        }
        self.rebuild_pages();
        self.rebuild_displayed();
        now_pinned
    }

    pub fn total_apps_count(&self) -> usize {
        let mut seen = HashSet::new();
        for p in &self.config.pages {
            for it in &p.items {
                seen.insert(format!("{}|{}", it.name.to_lowercase(), it.target.to_lowercase()));
            }
        }
        for it in &self.config.pinned_extras {
            seen.insert(format!("{}|{}", it.name.to_lowercase(), it.target.to_lowercase()));
        }
        for it in &self.all_apps {
            seen.insert(format!("{}|{}", it.name.to_lowercase(), it.target.to_lowercase()));
        }
        seen.len()
    }

    pub fn move_selection(&mut self, dx: isize, dy: isize) {
        let len = self.displayed_items.len();
        if len == 0 {
            self.selected_card = None;
            return;
        }
        let cols = self.config.general.columns.clamp(2, 5) as isize;
        let cur = self.selected_card.unwrap_or(0) as isize;
        let next = (cur + dx + dy * cols).clamp(0, (len - 1) as isize) as usize;
        self.selected_card = Some(next);
        self.ensure_card_visible(next);
    }

    pub fn ensure_card_visible(&mut self, item_idx: usize) {
        if let Some(card) = self.layout.cards.iter().find(|c| c.item_idx == item_idx) {
            let top = card.rect.y - 8.0;
            let bot = card.rect.y + card.rect.h + 8.0;
            if top < self.scroll_y {
                self.scroll_y = top.max(0.0);
            } else if bot > self.scroll_y + self.layout.content_rect.h {
                self.scroll_y = (bot - self.layout.content_rect.h).min(self.layout.max_scroll);
            }
        }
    }

    pub fn edge_label(&self) -> &'static str {
        match self.config.general.edge_button {
            EdgePosition::Left => "Left",
            EdgePosition::Right => "Right",
            EdgePosition::Island => "Island",
            EdgePosition::Hidden => "Hidden",
        }
    }
}
