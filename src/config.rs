use serde::{Deserialize, Serialize};
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{
    MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub general: GeneralConfig,
    #[serde(default)]
    pub pages: Vec<PageConfig>,
    #[serde(default)]
    pub monitor: MonitorConfig,
    /// Items pinned from auto-scanned All Apps (stored cleanly without mutating user pages).
    #[serde(default)]
    pub pinned_extras: Vec<ItemConfig>,
    /// Optional custom display order for the Pinned page (lowercased `name|target` keys).
    #[serde(default)]
    pub pinned_order: Vec<String>,
    /// Page IDs (`"__pinned__"` or `page.id`) using free-placement framed Matrix Grid mode.
    #[serde(default)]
    pub matrix_pages: Vec<String>,
    /// Saved `(row, col)` coordinates for items on Matrix Grid pages.
    #[serde(default)]
    pub grid_slots: Vec<GridSlot>,
    /// Daily token usage, quota history, and chat transcript archiver settings.
    #[serde(default)]
    pub archive: ArchiveConfig,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ArchiveConfig {
    pub enabled: bool,
    /// Root folder for TSV ledgers & archived chats (e.g. `<archive_dir>`).
    pub path: String,
    /// `"metadata"`, `"compact"` (default), or `"raw"`.
    pub chat_mode: String,
    /// Also archive Antigravity `transcript_full.jsonl` when true.
    pub include_full_transcripts: bool,
    /// Redact common secret prefixes (`sk-`, `AIza`, `ghp_`, `github_pat_`, `Bearer `) in compact mode.
    pub redact_secrets: bool,
    /// Minimum minutes between automatic incremental archive passes (5..=1440).
    pub interval_mins: u32,
    /// Compress closed monthly chat folders older than N days via built-in `tar.exe` (`0` = disabled).
    pub compress_after_days: u32,
    /// Retain archived chat files, `.tar.gz` months, and DB snapshots for N days (`0` = forever).
    pub retention_days: u32,
    /// Retain TSV analytics ledgers (`daily`, `hourly`, `quota`, `sessions`) for N days (`0` = forever).
    pub ledger_retention_days: u32,
}

impl Default for ArchiveConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            path: String::new(),
            chat_mode: "compact".to_string(),
            include_full_transcripts: false,
            redact_secrets: true,
            interval_mins: 15,
            compress_after_days: 30,
            retention_days: 0,
            ledger_retention_days: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GridSlot {
    pub page: String,
    pub key: String,
    pub row: usize,
    pub col: usize,
}

/// Stable case-insensitive identity key for matching/ordering launcher items.
pub fn item_key(item: &ItemConfig) -> String {
    format!("{}|{}", item.name.to_lowercase(), item.target.to_lowercase())
}

/// Queries Windows local UTC offset in hours (falls back to 0.0 if unavailable).
pub fn system_utc_offset_hours() -> f64 {
    #[repr(C)]
    struct SystemTimeWin {
        _fields: [u16; 8],
    }
    #[repr(C)]
    struct TimeZoneInformation {
        bias: i32,
        standard_name: [u16; 32],
        standard_date: SystemTimeWin,
        standard_bias: i32,
        daylight_name: [u16; 32],
        daylight_date: SystemTimeWin,
        daylight_bias: i32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetTimeZoneInformation(lp_tz: *mut TimeZoneInformation) -> u32;
    }
    unsafe {
        let mut tzi = std::mem::zeroed::<TimeZoneInformation>();
        let id = GetTimeZoneInformation(&mut tzi);
        let extra = match id {
            2 => tzi.daylight_bias,
            1 => tzi.standard_bias,
            _ => 0,
        };
        // Bias = UTC - local (in minutes), so local offset = -(bias + extra) / 60.
        -((tzi.bias + extra) as f64) / 60.0
    }
}

/// Shared UTF-16 NUL-terminated string helper for Win32 calls.
pub fn wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// What the built-in usage and limit monitor reads.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorConfig {
    pub utc_offset_hours: f64,
    pub warning_pct: f64,
    pub critical_pct: f64,
    pub token_basis: String,
    pub accounts: Vec<MonitorAccount>,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            utc_offset_hours: system_utc_offset_hours(),
            warning_pct: 75.0,
            critical_pct: 90.0,
            token_basis: "total".into(),
            accounts: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorAccount {
    pub label: String,
    /// claude, codex, antigravity, gemini, deepai, opencode or lmstudio
    pub kind: String,
    /// Log folder, database file, or the Antigravity profile home.
    pub path: String,
    /// Path to agy.exe, if not in the default place.
    pub cli: String,
    /// Optional short pill label for the Dynamic Island (e.g. "CL", "CX", "A1").
    pub short: String,
    /// Optional launcher item names associated with this account (Desktop app first, CLI second).
    pub match_items: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralConfig {
    pub theme: String,
    pub hotkey: String,
    pub edge_button: EdgePosition,
    pub edge_y_ratio: f32,
    pub edge_width: f32,
    pub edge_height: f32,
    pub panel_anchor: String,
    pub panel_width: f32,
    pub panel_height: f32,
    pub columns: usize,
    pub terminal: String,
    pub hide_missing: bool,
    pub scan_start_menu: bool,
    pub show_all_apps_page: bool,
    /// "pill" (floating rounded capsule) or "notch" (flush y=0 top dock with flat upper corners).
    pub island_style: String,
    /// "dots" (4.2 px status LEDs) or "rings" (circular micro progress arcs).
    pub island_indicator: String,
    /// "primary", "cursor", or "index:N" (0-based monitor index).
    pub island_monitor: String,
    /// Expand/collapse animation duration in milliseconds (0 = instant).
    pub island_anim_ms: u32,
    /// Hover-out grace delay before retracting the Island.
    pub hover_leave_ms: u32,
    /// Opt-in memory-only clipboard history (skips password-manager entries).
    pub clipboard_history: bool,
    /// Opt-in SetProcessWorkingSetSize trim when the panel hides.
    pub trim_ram_on_hide: bool,
    /// Opt-in native shell:AppsFolder UWP app indexing.
    pub scan_uwp_apps: bool,
    /// Show live clock (hour:minute) in Dynamic Island and panel header.
    pub show_clock: bool,
    /// 24-hour clock format when true, 12-hour AM/PM when false.
    pub clock_24h: bool,
    /// Show short date alongside the clock in expanded Island.
    pub show_date: bool,
    /// Show seconds on the clock (uses a 1s timer while visible).
    pub clock_show_seconds: bool,
    /// Show Spotify / browser / VLC media info & playback controls.
    pub show_media: bool,
    /// Opt-in weather via free keyless Open-Meteo (HTTPS via Windows winhttp.dll).
    pub show_weather: bool,
    /// City name to geocode via Open-Meteo (e.g. "Tashkent", "London").
    pub weather_city: String,
    /// Optional explicit latitude (overrides geocoding when non-zero).
    pub weather_lat: f64,
    /// Optional explicit longitude (overrides geocoding when non-zero).
    pub weather_lon: f64,
    /// "celsius" or "fahrenheit".
    pub weather_unit: String,
    /// Minimum minutes between Open-Meteo refreshes (5..=180).
    pub weather_refresh_mins: u32,
    /// Opt-in RSS/Atom headlines via native Windows winhttp.dll (zero API key).
    pub show_news: bool,
    /// Custom HTTPS RSS/Atom feed URL (empty = BBC World RSS).
    pub news_feed_url: String,
    /// Minimum minutes between RSS refreshes (5..=180).
    pub news_refresh_mins: u32,
    /// Show local persistent reminders in Dynamic Island & `rem` search prefix.
    pub show_reminders: bool,
    /// Show the compact Quick Tasks & Notes trigger bubble beside the Dynamic Island.
    pub show_quick_tasks: bool,
    /// Periodic gentle task reminder interval in minutes (`0` = timed reminders only).
    pub task_remind_mins: u32,
    /// Alert via Dynamic Island before hourly (5H) or weekly (7D) AI limits renew.
    pub quota_renew_alerts: bool,
    /// Show AI quota LEDs / bars inside the Dynamic Island.
    pub show_island_limits: bool,
    /// Show today's active AI agent sessions on the Limits page and `sessions` search.
    pub show_today_sessions: bool,
    /// Show a Windows notification when an AI chat/task finishes (Claude, Codex, Antigravity, DeepAI).
    pub notify_on_finish: bool,
    /// Show the built-in one-click Settings page in the sidebar.
    pub show_settings_page: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EdgePosition {
    Left,
    Right,
    Island,
    Hidden,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PageConfig {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default = "default_icon")]
    pub icon: String,
    #[serde(default)]
    pub accent: String,
    #[serde(default)]
    pub items: Vec<ItemConfig>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ItemConfig {
    pub name: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub kind: ItemKind,
    pub target: String,
    #[serde(default)]
    pub args: String,
    #[serde(default)]
    pub workdir: String,
    #[serde(default)]
    pub section: String,
    #[serde(default)]
    pub badge: String,
    #[serde(default)]
    pub accent: String,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub badge_only: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemKind {
    #[default]
    App,
    Cli,
    Uwp,
    Url,
    System,
}

fn default_icon() -> String {
    "grid".to_string()
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            theme: "dark".to_string(),
            hotkey: "Alt+Space".to_string(),
            edge_button: EdgePosition::Island,
            edge_y_ratio: 0.0,
            edge_width: 16.0,
            edge_height: 100.0,
            panel_anchor: "top-center".to_string(),
            panel_width: 920.0,
            panel_height: 640.0,
            columns: 3,
            terminal: "pwsh".to_string(),
            hide_missing: false,
            scan_start_menu: true,
            show_all_apps_page: true,
            island_style: "pill".to_string(),
            island_indicator: "dots".to_string(),
            island_monitor: "primary".to_string(),
            island_anim_ms: 180,
            hover_leave_ms: 180,
            clipboard_history: false,
            trim_ram_on_hide: true,
            scan_uwp_apps: false,
            show_clock: true,
            clock_24h: true,
            show_date: true,
            clock_show_seconds: false,
            show_media: true,
            show_weather: false,
            weather_city: String::new(),
            weather_lat: 0.0,
            weather_lon: 0.0,
            weather_unit: "celsius".to_string(),
            weather_refresh_mins: 30,
            show_news: false,
            news_feed_url: String::new(),
            news_refresh_mins: 30,
            show_reminders: true,
            show_quick_tasks: true,
            task_remind_mins: 60,
            quota_renew_alerts: true,
            show_island_limits: true,
            show_today_sessions: true,
            notify_on_finish: true,
            show_settings_page: true,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            general: GeneralConfig::default(),
            pages: Vec::new(),
            monitor: MonitorConfig::default(),
            pinned_extras: Vec::new(),
            pinned_order: Vec::new(),
            matrix_pages: Vec::new(),
            grid_slots: Vec::new(),
            archive: ArchiveConfig::default(),
        }
    }
}

pub fn built_in_default_config() -> Config {
    toml::from_str(DEFAULT_CONFIG_TOML).unwrap_or_default()
}

#[derive(Clone, Copy, Debug)]
pub struct ParsedHotkey {
    pub modifiers: HOT_KEY_MODIFIERS,
    pub vk: u32,
}

pub fn parse_hotkey(spec: &str) -> Option<ParsedHotkey> {
    let mut mods = MOD_NOREPEAT;
    let mut vk: Option<u32> = None;
    for raw in spec.split('+') {
        let tok = raw.trim().to_ascii_lowercase();
        match tok.as_str() {
            "alt" => mods |= MOD_ALT,
            "ctrl" | "control" => mods |= MOD_CONTROL,
            "shift" => mods |= MOD_SHIFT,
            "win" | "super" | "meta" => mods |= MOD_WIN,
            "space" => vk = Some(0x20),
            "tab" => vk = Some(0x09),
            "enter" | "return" => vk = Some(0x0D),
            "esc" | "escape" => vk = Some(0x1B),
            "grave" | "`" | "tilde" => vk = Some(0xC0),
            s if s.len() == 1 => {
                let b = s.as_bytes()[0];
                if b.is_ascii_lowercase() {
                    vk = Some((b - b'a' + b'A') as u32);
                } else if b.is_ascii_digit() {
                    vk = Some(b as u32);
                } else {
                    return None;
                }
            }
            s if s.starts_with('f') => {
                let num: u32 = s[1..].parse().ok()?;
                if (1..=24).contains(&num) {
                    vk = Some(0x6F + num);
                } else {
                    return None;
                }
            }
            _ => return None,
        }
    }
    Some(ParsedHotkey {
        modifiers: mods,
        vk: vk?,
    })
}

/// Expands `%VAR%` environment variables (e.g. `%LOCALAPPDATA%`, `%PROGRAMFILES%`, `%USERPROFILE%`).
pub fn expand_env(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%' {
            if let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == '%') {
                let key: String = chars[i + 1..i + 1 + rel_end].iter().collect();
                if !key.is_empty() {
                    if let Ok(val) = env::var(&key) {
                        out.push_str(&val);
                        i += rel_end + 2;
                        continue;
                    }
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Resolves where `config.toml` should be read from / saved to.
/// Prefers portable `<exe_dir>\config.toml`, then `%APPDATA%\LaunchDeck\config.toml`.
pub fn resolve_config_path() -> PathBuf {
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            let portable = dir.join("config.toml");
            if portable.exists() {
                return portable;
            }
            // Also check two levels up when running from target/release/
            if let Some(p1) = dir.parent() {
                if let Some(p2) = p1.parent() {
                    let repo_cfg = p2.join("config.toml");
                    if repo_cfg.exists() {
                        return repo_cfg;
                    }
                }
            }
        }
    }
    if let Ok(appdata) = env::var("APPDATA") {
        return PathBuf::from(appdata).join("LaunchDeck").join("config.toml");
    }
    env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("config.toml")))
        .unwrap_or_else(|| PathBuf::from("config.toml"))
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
    }
    let tmp = path.with_extension(format!(
        "{}.tmp",
        path.extension().and_then(|e| e.to_str()).unwrap_or("cfg")
    ));
    {
        let mut f = fs::File::create(&tmp).map_err(|e| format!("create tmp failed: {e}"))?;
        f.write_all(bytes).map_err(|e| format!("write tmp failed: {e}"))?;
        f.sync_all().map_err(|e| format!("sync tmp failed: {e}"))?;
    }
    let src = wide_null(&tmp.to_string_lossy());
    let dst = wide_null(&path.to_string_lossy());
    let mut moved = Err(());
    for attempt in 0..4 {
        let res = unsafe {
            MoveFileExW(
                PCWSTR(src.as_ptr()),
                PCWSTR(dst.as_ptr()),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if res.is_ok() {
            moved = Ok(());
            break;
        }
        if attempt < 3 {
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
    }
    if moved.is_err() {
        // Last-resort rename without deleting destination first so readers never see a missing file.
        fs::rename(&tmp, path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("replace failed: {e}")
        })?;
    }
    Ok(())
}

/// Loads config from `path`, returning the effective writable path (falling back to `%APPDATA%`
/// if `path` cannot be created or is located in a read-only directory).
pub fn load_or_create_config_path(path: PathBuf) -> (PathBuf, Config, Option<String>) {
    if !path.exists() {
        if atomic_write(&path, DEFAULT_CONFIG_TOML.as_bytes()).is_err() {
            if let Ok(appdata) = env::var("APPDATA") {
                let alt = PathBuf::from(appdata).join("LaunchDeck").join("config.toml");
                if !alt.exists() {
                    let _ = atomic_write(&alt, DEFAULT_CONFIG_TOML.as_bytes());
                }
                let (cfg, err) = read_existing_config(&alt);
                return (alt, cfg, err);
            }
        }
        return (path, built_in_default_config(), None);
    }
    let (cfg, err) = read_existing_config(&path);
    (path, cfg, err)
}

pub fn load_or_create_config(path: &Path) -> (Config, Option<String>) {
    let (_, cfg, err) = load_or_create_config_path(path.to_path_buf());
    (cfg, err)
}

fn read_existing_config(path: &Path) -> (Config, Option<String>) {
    match fs::read_to_string(path) {
        Ok(raw) => match toml::from_str::<Config>(&raw) {
            Ok(mut cfg) => {
                sanitize_config(&mut cfg);
                (cfg, None)
            }
            Err(e) => {
                // Preserve broken user config instead of ever overwriting it silently.
                let backup = path.with_extension("toml.corrupt");
                let backup_note = if backup.exists() {
                    "backup already exists as config.toml.corrupt".to_string()
                } else if fs::copy(path, &backup).is_ok() {
                    "backup saved as config.toml.corrupt".to_string()
                } else {
                    "backup copy failed; original left untouched".to_string()
                };
                (
                    built_in_default_config(),
                    Some(format!(
                        "config.toml could not be parsed ({backup_note}). Using defaults — press the sliders button to fix. ({e})"
                    )),
                )
            }
        },
        Err(e) => (
            built_in_default_config(),
            Some(format!("config.toml could not be read: {e}. Using defaults.")),
        ),
    }
}

pub fn save_config(path: &Path, cfg: &Config) -> Result<(), String> {
    let body = toml::to_string_pretty(cfg).map_err(|e| format!("serialize failed: {e}"))?;
    atomic_write(path, body.as_bytes())
}

fn sanitize_config(cfg: &mut Config) {
    cfg.general.edge_y_ratio = cfg.general.edge_y_ratio.clamp(0.0, 1.0);
    cfg.general.edge_width = cfg.general.edge_width.clamp(8.0, 48.0);
    cfg.general.edge_height = cfg.general.edge_height.clamp(48.0, 260.0);
    cfg.general.panel_width = cfg.general.panel_width.clamp(680.0, 1440.0);
    cfg.general.panel_height = cfg.general.panel_height.clamp(440.0, 960.0);
    cfg.general.columns = cfg.general.columns.clamp(2, 5);
    cfg.general.island_anim_ms = cfg.general.island_anim_ms.min(400);
    cfg.general.hover_leave_ms = cfg.general.hover_leave_ms.min(1000);
    cfg.general.weather_refresh_mins = cfg.general.weather_refresh_mins.clamp(5, 180);
    let cm = cfg.archive.chat_mode.trim().to_ascii_lowercase();
    cfg.archive.chat_mode = match cm.as_str() {
        "raw" => "raw".to_string(),
        "metadata" | "meta" | "off" => "metadata".to_string(),
        _ => "compact".to_string(),
    };
    cfg.archive.interval_mins = cfg.archive.interval_mins.clamp(5, 1440);
    cfg.archive.compress_after_days = cfg.archive.compress_after_days.min(3650);
    cfg.archive.retention_days = cfg.archive.retention_days.min(3650);
    cfg.archive.ledger_retention_days = cfg.archive.ledger_retention_days.min(3650);
    let unit = cfg.general.weather_unit.trim().to_ascii_lowercase();
    cfg.general.weather_unit = if unit.starts_with('f') {
        "fahrenheit".to_string()
    } else {
        "celsius".to_string()
    };
    if !cfg.general.weather_lat.is_finite() {
        cfg.general.weather_lat = 0.0;
    } else {
        cfg.general.weather_lat = cfg.general.weather_lat.clamp(-90.0, 90.0);
    }
    if !cfg.general.weather_lon.is_finite() {
        cfg.general.weather_lon = 0.0;
    } else {
        cfg.general.weather_lon = cfg.general.weather_lon.clamp(-180.0, 180.0);
    }
    let style = cfg.general.island_style.trim().to_ascii_lowercase();
    cfg.general.island_style = if style == "notch" { "notch".to_string() } else { "pill".to_string() };
    let ind = cfg.general.island_indicator.trim().to_ascii_lowercase();
    cfg.general.island_indicator = if ind == "rings" { "rings".to_string() } else { "dots".to_string() };
    let mon = cfg.general.island_monitor.trim().to_ascii_lowercase();
    cfg.general.island_monitor = if mon == "cursor" || mon.starts_with("index:") {
        mon
    } else {
        "primary".to_string()
    };
    cfg.general.theme = cfg.general.theme.trim().to_ascii_lowercase();
    cfg.monitor.warning_pct = if cfg.monitor.warning_pct.is_finite() {
        cfg.monitor.warning_pct.clamp(0.0, 100.0)
    } else {
        75.0
    };
    cfg.monitor.critical_pct = if cfg.monitor.critical_pct.is_finite() {
        cfg.monitor.critical_pct.clamp(cfg.monitor.warning_pct, 100.0)
    } else {
        90.0_f64.max(cfg.monitor.warning_pct)
    };
    let anchor = cfg.general.panel_anchor.trim().to_ascii_lowercase();
    let valid_anchor = matches!(
        anchor.as_str(),
        "top-center" | "island" | "top-left" | "top-right" | "bottom-left" | "bottom-right" | "center" | "edge"
    );
    cfg.general.panel_anchor = if valid_anchor {
        anchor
    } else if cfg.general.edge_button == EdgePosition::Island {
        "top-center".to_string()
    } else {
        "top-left".to_string()
    };
}

pub fn item_exists(item: &ItemConfig) -> bool {
    match item.kind {
        ItemKind::Url | ItemKind::System => true,
        ItemKind::Uwp => uwp_exists(&item.target),
        ItemKind::Cli => {
            let expanded = expand_env(&item.target);
            let p = Path::new(&expanded);
            if p.components().count() > 1 {
                return p.exists();
            }
            which_exists(&expanded)
        }
        ItemKind::App => {
            let expanded = expand_env(&item.target);
            if expanded.contains(":\\") || expanded.starts_with("\\\\") {
                Path::new(&expanded).exists()
            } else {
                which_exists(&expanded)
            }
        }
    }
}

/// A Store app (`Family!App`) is installed for this user if its package folder exists.
fn uwp_exists(target: &str) -> bool {
    let Some((family, _)) = target.split_once('!') else { return true };
    let family = family.rsplit('\\').next().unwrap_or(family);
    env::var_os("LOCALAPPDATA")
        .map_or(true, |d| Path::new(&d).join("Packages").join(family).is_dir())
}

pub fn resolve_in_path(cmd: &str) -> Option<String> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path_var = env::var_os("PATH")?;
    let pathext = env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD;.PS1".to_string());
    let has_ext = Path::new(trimmed).extension().is_some();
    for dir in env::split_paths(&path_var) {
        if has_ext {
            let cand = dir.join(trimmed);
            if cand.is_file() {
                return Some(cand.to_string_lossy().to_string());
            }
        } else {
            for ext in pathext.split(';') {
                let ext = ext.trim();
                if !ext.is_empty() {
                    let cand = dir.join(format!("{trimmed}{ext}"));
                    if cand.is_file() {
                        return Some(cand.to_string_lossy().to_string());
                    }
                }
            }
            let cand = dir.join(trimmed);
            if cand.is_file() {
                return Some(cand.to_string_lossy().to_string());
            }
        }
    }
    None
}

pub fn which_exists(cmd: &str) -> bool {
    resolve_in_path(cmd).is_some()
}

pub const DEFAULT_CONFIG_TOML: &str = include_str!("../config.default.toml");
