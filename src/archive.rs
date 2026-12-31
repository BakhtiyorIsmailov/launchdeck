//! Permanent daily archiver for AI token usage, hourly burn, 5H/7D quota history,
//! session metadata, and compact/raw chat transcripts across all monitored providers.
//! Zero new Cargo crates, zero credential reads, streaming compaction for low RAM.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::collect::parse_iso;
use crate::config::{atomic_write, expand_env, ArchiveConfig, MonitorAccount, MonitorConfig};
use crate::json::{parse_json, Json};
use crate::sqlite;
use crate::usage::civil_from_days;

const HOUR: i64 = 3_600;
const DAY: i64 = 86_400;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_COMPACT_STR_BYTES: usize = 32 * 1024;
const MAX_ARCHIVE_FILE_BYTES: u64 = 256 * 1024 * 1024;

const MANIFEST_FILE: &str = "archive_manifest.tsv";
const DAILY_FILE: &str = "daily_tokens.tsv";
const HOURLY_FILE: &str = "hourly_tokens.tsv";
const QUOTA_FILE: &str = "quota_history.tsv";
const SESSIONS_FILE: &str = "sessions.tsv";
const USAGE_CACHE_FILE: &str = "usage-cache.tsv";

static ARCHIVING: AtomicBool = AtomicBool::new(false);
static CANCEL_REQUESTED: AtomicBool = AtomicBool::new(false);
static LAST_RUN_EPOCH: AtomicI64 = AtomicI64::new(0);
static LAST_FILES_WRITTEN: AtomicI64 = AtomicI64::new(0);
static LAST_PRUNED_COUNT: AtomicI64 = AtomicI64::new(0);
static LAST_ARCHIVE_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static NOTIFY_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

#[derive(Clone, Debug, Default)]
pub struct AccountAgg {
    pub account: String,
    pub provider: String,
    pub total_tokens: f64,
    pub active_tokens: f64,
    pub cached_tokens: f64,
    pub chats: usize,
}

#[derive(Clone, Debug, Default)]
pub struct DayPoint {
    pub date: String,
    pub total_tokens: f64,
    pub active_tokens: f64,
    pub chats: usize,
}

#[derive(Clone, Debug, Default)]
pub struct WorkspaceAgg {
    pub name: String,
    pub total_tokens: f64,
    pub chats: usize,
}

#[derive(Clone, Debug, Default)]
pub struct QuotaResetEvent {
    pub account: String,
    pub window: String,
    pub pool: String,
    pub local_iso: String,
    pub unused_pct: f64,
}

#[derive(Clone, Debug, Default)]
pub struct ArchiveAnalytics {
    pub period_days: usize,
    pub total_tokens: f64,
    pub active_tokens: f64,
    pub cached_tokens: f64,
    pub total_chats: usize,
    pub active_days: usize,
    pub quota_snapshots: usize,
    pub avg_unused_pct: Option<f64>,
    pub archive_mb: f64,
    pub days: Vec<DayPoint>,
    pub hours: [f64; 24],
    pub accounts: Vec<AccountAgg>,
    pub workspaces: Vec<WorkspaceAgg>,
    pub resets: Vec<QuotaResetEvent>,
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn url_decode_ws(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn dir_size_bytes(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else { return 0 };
    let mut sum = 0u64;
    for e in entries.flatten() {
        let Ok(t) = e.file_type() else { continue };
        if t.is_symlink() {
            continue;
        }
        if t.is_dir() {
            sum += dir_size_bytes(&e.path());
        } else if let Ok(m) = e.metadata() {
            sum += m.len();
        }
    }
    sum
}

pub fn warm_archive_size_async(archive_dir: PathBuf) {
    let _ = std::thread::spawn(move || {
        let sz = dir_size_bytes(&archive_dir);
        LAST_ARCHIVE_BYTES.store(sz, Ordering::Relaxed);
        post_archive_updated();
    });
}

pub fn load_analytics(archive_dir: &Path, period_days: usize, offset_secs: i64) -> ArchiveAnalytics {
    let now = now_secs();
    let cutoff = if period_days > 0 {
        Some(date_ymd(now - ((period_days as i64 - 1).max(0)) * DAY, offset_secs))
    } else {
        None
    };
    let in_period = |d: &str| cutoff.as_deref().is_none_or(|c| d >= c);

    let mut out = ArchiveAnalytics {
        period_days,
        archive_mb: LAST_ARCHIVE_BYTES.load(Ordering::Relaxed) as f64 / 1_048_576.0,
        ..Default::default()
    };

    // 1. Daily tokens + accounts
    let mut day_map: BTreeMap<String, DayPoint> = BTreeMap::new();
    let mut acc_map: HashMap<String, AccountAgg> = HashMap::new();
    if let Ok(body) = fs::read_to_string(archive_dir.join(DAILY_FILE)) {
        for line in body.lines().skip(1) {
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() < 9 || !in_period(f[0]) {
                continue;
            }
            let inp = f[3].parse::<f64>().unwrap_or(0.0);
            let outp = f[4].parse::<f64>().unwrap_or(0.0);
            let cac = f[5].parse::<f64>().unwrap_or(0.0);
            let tot = f[6].parse::<f64>().unwrap_or(0.0);
            let act = f[7].parse::<f64>().unwrap_or(inp + outp);
            let chats = f[8].parse::<usize>().unwrap_or(0);
            out.total_tokens += tot;
            out.active_tokens += act;
            out.cached_tokens += cac;
            out.total_chats += chats;

            let dp = day_map.entry(f[0].to_string()).or_insert_with(|| DayPoint {
                date: f[0].to_string(),
                ..Default::default()
            });
            dp.total_tokens += tot;
            dp.active_tokens += act;
            dp.chats += chats;

            let aa = acc_map.entry(f[1].to_string()).or_insert_with(|| AccountAgg {
                account: f[1].to_string(),
                provider: f[2].to_string(),
                ..Default::default()
            });
            aa.total_tokens += tot;
            aa.active_tokens += act;
            aa.cached_tokens += cac;
            aa.chats += chats;
        }
    }
    out.active_days = day_map.len();
    let all_days: Vec<DayPoint> = day_map.into_values().collect();
    let take_n = match period_days {
        7 => 7,
        30 => 30,
        _ => 30,
    };
    let start_i = all_days.len().saturating_sub(take_n);
    out.days = all_days[start_i..].to_vec();
    let mut accs: Vec<AccountAgg> = acc_map.into_values().collect();
    accs.sort_by(|a, b| b.total_tokens.total_cmp(&a.total_tokens));
    out.accounts = accs;

    // 2. Local hourly distribution
    if let Ok(body) = fs::read_to_string(archive_dir.join(HOURLY_FILE)) {
        for line in body.lines().skip(1) {
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() < 6 || !in_period(f[1]) {
                continue;
            }
            if let Ok(hr) = f[2].parse::<usize>() {
                if hr < 24 {
                    out.hours[hr] += f[5].parse::<f64>().unwrap_or(0.0);
                }
            }
        }
    }

    // 3. Workspaces (URL-decoded so `HOUSEHOLD%20CONSUMPTION` merges with `HOUSEHOLD CONSUMPTION`)
    let mut ws_map: HashMap<String, WorkspaceAgg> = HashMap::new();
    if let Ok(body) = fs::read_to_string(archive_dir.join(SESSIONS_FILE)) {
        for line in body.lines().skip(1) {
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() < 10 || !in_period(f[1]) {
                continue;
            }
            let raw_ws = f[5].trim();
            let decoded = if raw_ws.is_empty() {
                "(unknown)".to_string()
            } else {
                url_decode_ws(raw_ws)
            };
            let tot = f[8].parse::<f64>().unwrap_or(0.0);
            let ws = ws_map.entry(decoded.to_ascii_lowercase()).or_insert_with(|| WorkspaceAgg {
                name: decoded,
                ..Default::default()
            });
            ws.total_tokens += tot;
            ws.chats += 1;
        }
    }
    let mut workspaces: Vec<WorkspaceAgg> = ws_map.into_values().collect();
    workspaces.sort_by(|a, b| b.total_tokens.total_cmp(&a.total_tokens));
    workspaces.truncate(6);
    out.workspaces = workspaces;

    // 4. Quota snapshots & reset waste events
    let mut q_groups: BTreeMap<(String, String, String), Vec<(i64, String, f64, i64)>> = BTreeMap::new();
    if let Ok(body) = fs::read_to_string(archive_dir.join(QUOTA_FILE)) {
        for line in body.lines().skip(1) {
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() < 9 {
                continue;
            }
            if f[1].len() >= 10 && !in_period(&f[1][..10]) {
                continue;
            }
            let cap = f[0].parse::<i64>().unwrap_or(0);
            let left = f[7].parse::<f64>().unwrap_or(0.0);
            let rst = f[8].parse::<i64>().unwrap_or(0);
            out.quota_snapshots += 1;
            q_groups
                .entry((f[2].to_string(), f[5].to_string(), f[4].to_string()))
                .or_default()
                .push((cap, f[1].to_string(), left, rst));
        }
    }
    let mut resets = Vec::new();
    for ((acc, win, pool), mut rows) in q_groups {
        rows.sort_by_key(|r| r.0);
        for w in rows.windows(2) {
            let pr = w[0].3;
            let cr = w[1].3;
            if pr > 0 && cr > pr {
                resets.push(QuotaResetEvent {
                    account: acc.clone(),
                    window: win.clone(),
                    pool: pool.clone(),
                    local_iso: w[0].1.clone(),
                    unused_pct: w[0].2,
                });
            }
        }
    }
    resets.sort_by(|a, b| b.local_iso.cmp(&a.local_iso));
    if !resets.is_empty() {
        let sum: f64 = resets.iter().map(|r| r.unused_pct).sum();
        out.avg_unused_pct = Some(sum / resets.len() as f64);
    }
    resets.truncate(6);
    out.resets = resets;
    out
}

pub fn set_notify_hwnd(hwnd_raw: isize) {
    NOTIFY_HWND.store(hwnd_raw, Ordering::Relaxed);
}

fn post_archive_updated() {
    let raw = NOTIFY_HWND.load(Ordering::Relaxed);
    if raw != 0 {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                windows::Win32::Foundation::HWND(raw as *mut _),
                crate::win_shell::WM_ARCHIVE_UPDATED,
                windows::Win32::Foundation::WPARAM(0),
                windows::Win32::Foundation::LPARAM(0),
            );
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ArchiveStats {
    pub files_archived: usize,
    pub files_skipped: usize,
    pub quota_appended: usize,
    pub daily_rows: usize,
    pub hourly_rows: usize,
    pub session_rows: usize,
    pub months_compressed: usize,
    pub pruned_items: usize,
    pub cancelled: bool,
}

pub fn is_running() -> bool {
    ARCHIVING.load(Ordering::SeqCst)
}

pub fn request_cancel() {
    if ARCHIVING.load(Ordering::SeqCst) {
        CANCEL_REQUESTED.store(true, Ordering::SeqCst);
    }
}

pub fn last_run_info() -> (i64, usize, usize) {
    (
        LAST_RUN_EPOCH.load(Ordering::Relaxed),
        LAST_FILES_WRITTEN.load(Ordering::Relaxed).max(0) as usize,
        LAST_PRUNED_COUNT.load(Ordering::Relaxed).max(0) as usize,
    )
}

pub fn fmt_retention_label(days: u32) -> String {
    match days {
        0 => "Forever".to_string(),
        30 => "30d (1mo)".to_string(),
        90 => "90d (3mo)".to_string(),
        180 => "180d (6mo)".to_string(),
        d if d % 365 == 0 => {
            let y = d / 365;
            if y == 1 { "1 year".to_string() } else { format!("{y} years") }
        }
        d if d % 30 == 0 => format!("{} mo ({d}d)", d / 30),
        d => format!("{d} days"),
    }
}

pub fn fmt_retention_short(days: u32) -> String {
    match days {
        0 => "INF".to_string(),
        d if d % 365 == 0 => format!("{}Y", d / 365),
        d if d % 30 == 0 => format!("{}M", d / 30),
        d => format!("{d}D"),
    }
}

pub fn resolve_archive_dir(cfg: &ArchiveConfig, fallback_dir: &Path) -> PathBuf {
    let raw = cfg.path.trim();
    if raw.is_empty() {
        fallback_dir.join("archive")
    } else {
        PathBuf::from(expand_env(raw))
    }
}

pub fn is_due(cfg: &ArchiveConfig, force: bool) -> bool {
    if !cfg.enabled && !force {
        return false;
    }
    if force {
        return true;
    }
    let last = LAST_RUN_EPOCH.load(Ordering::Relaxed);
    let now = now_secs();
    now - last >= (cfg.interval_mins.max(5) as i64) * 60
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn file_sig(path: &Path) -> Option<(i64, u64)> {
    let m = fs::metadata(path).ok()?;
    let mt = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
    Some((mt, m.len()))
}

fn clean_tsv(s: &str) -> String {
    s.replace(['\t', '\r', '\n'], " ").trim().to_string()
}

fn sanitize_segment(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = out.trim_matches(['.', '_']);
    if trimmed.is_empty() {
        "item".to_string()
    } else {
        trimmed.chars().take(96).collect()
    }
}

fn is_forbidden_filename(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l == "auth.json"
        || l.starts_with("auth.")
        || l.contains("credential")
        || l.contains("cookie")
        || l.contains("secret")
        || l.ends_with(".lock")
        || l.ends_with(".tmp")
}

fn date_ymd(epoch: i64, offset_secs: i64) -> String {
    let local = epoch + offset_secs;
    let (y, m, d) = civil_from_days(local.div_euclid(DAY));
    format!("{y:04}-{m:02}-{d:02}")
}

fn local_iso(epoch: i64, offset_secs: i64) -> String {
    let local = epoch + offset_secs;
    let (y, m, d) = civil_from_days(local.div_euclid(DAY));
    let rem = local.rem_euclid(DAY);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}")
}

fn local_date_hour(epoch: i64, offset_secs: i64) -> (String, u32) {
    let local = epoch + offset_secs;
    let (y, m, d) = civil_from_days(local.div_euclid(DAY));
    let hh = (local.rem_euclid(DAY) / 3600) as u32;
    (format!("{y:04}-{m:02}-{d:02}"), hh)
}

fn basename_clean(path: &str) -> String {
    path.trim()
        .trim_start_matches("\\\\?\\")
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

fn num(v: Option<&Json>) -> f64 {
    v.and_then(Json::as_f64).filter(|n| n.is_finite() && *n > 0.0).unwrap_or(0.0)
}

fn first(obj: &Json, keys: &[&str]) -> f64 {
    keys.iter()
        .find_map(|k| obj.get(k).and_then(Json::as_f64))
        .filter(|n| n.is_finite() && *n > 0.0)
        .unwrap_or(0.0)
}

fn path_of<'a>(mut v: &'a Json, keys: &[&str]) -> Option<&'a Json> {
    for k in keys {
        v = v.get(k)?;
    }
    Some(v)
}

fn text<'a>(v: &'a Json, key: &str) -> &'a str {
    v.get(key).and_then(Json::as_str).unwrap_or("")
}

fn stamp(v: Option<&Json>) -> Option<i64> {
    let v = v?;
    match (v.as_f64(), v.as_str()) {
        (Some(n), _) => Some(if n > 1e12 { (n / 1000.0) as i64 } else { n as i64 }),
        (_, Some(s)) => parse_iso(s),
        _ => None,
    }
}

fn installed(acc: &MonitorAccount) -> bool {
    let root = PathBuf::from(expand_env(&acc.path));
    if acc.kind != "antigravity" {
        return root.exists();
    }
    let own = !root
        .to_string_lossy()
        .eq_ignore_ascii_case(&std::env::var("USERPROFILE").unwrap_or_default());
    (own && root.is_dir())
        || ["antigravity", "antigravity-cli", "antigravity-ide"]
            .iter()
            .any(|app| root.join(".gemini").join(app).is_dir())
}

// --- Secret redaction & streaming JSON compaction ---

const SECRET_PREFIXES: &[&str] = &["sk-", "AIza", "ghp_", "github_pat_", "Bearer "];
const _: () = assert!(MAX_COMPACT_STR_BYTES >= 4096);

fn is_secret_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

/// Replaces likely API key / bearer token values inside kept text without touching surrounding JSON.
fn redact_secret_bytes(input: &[u8]) -> Vec<u8> {
    if !SECRET_PREFIXES.iter().any(|p| contains_bytes(input, p.as_bytes())) {
        return input.to_vec();
    }
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        let mut matched: Option<&[u8]> = None;
        for &pref in SECRET_PREFIXES {
            let pb = pref.as_bytes();
            if input[i..].starts_with(pb) {
                matched = Some(pb);
                break;
            }
        }
        if let Some(pb) = matched {
            let tok_start = i + pb.len();
            let mut j = tok_start;
            while j < input.len() && is_secret_char(input[j]) {
                j += 1;
            }
            let tok_len = j - tok_start;
            let min_len = if pb == b"Bearer " { 20 } else { 18 };
            // Avoid redacting prose words before `sk-` etc.
            let boundary_ok = i == 0 || !input[i - 1].is_ascii_alphanumeric();
            if boundary_ok && tok_len >= min_len {
                out.extend_from_slice(pb);
                out.extend_from_slice(b"[REDACTED]");
                i = j;
                continue;
            }
        }
        out.push(input[i]);
        i += 1;
    }
    out
}

fn contains_bytes(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > hay.len() {
        return false;
    }
    hay.windows(needle.len()).any(|w| w == needle)
}

/// Compacts one JSON line while preserving exact JSON validity:
/// any string literal longer than `MAX_COMPACT_STR_BYTES` (e.g., base64 images/binary dumps)
/// is replaced by `[omitted N bytes]`. Optionally redacts common secret prefixes.
fn compact_json_line(line: &[u8], redact: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(line.len().min(64 * 1024));
    let mut i = 0;
    let n = line.len();
    while i < n {
        if line[i] != b'"' {
            out.push(line[i]);
            i += 1;
            continue;
        }
        out.push(b'"');
        i += 1;
        let start = i;
        while i < n {
            let b = line[i];
            if b == b'\\' && i + 1 < n {
                i += 2;
                continue;
            }
            if b == b'"' {
                break;
            }
            i += 1;
        }
        let body = &line[start..i];
        if body.len() > MAX_COMPACT_STR_BYTES {
            let msg = format!("[omitted {} bytes]", body.len());
            out.extend_from_slice(msg.as_bytes());
        } else if redact {
            out.extend_from_slice(&redact_secret_bytes(body));
        } else {
            out.extend_from_slice(body);
        }
        if i < n && line[i] == b'"' {
            out.push(b'"');
            i += 1;
        }
    }
    out
}

// --- Manifest & Ledger structs ---

#[derive(Clone, Debug, Default)]
struct ManifestEntry {
    mtime: i64,
    size: u64,
    last_archived_at: i64,
    archive_rel: String,
    out_bytes: u64,
    /// Per-file `(utc_hour, input, output, cached, total, active)` so incremental runs sum hours exactly without re-reading unchanged files.
    hours: Vec<(i64, f64, f64, f64, f64, f64)>,
}

#[derive(Clone, Debug, Default)]
struct HourRow {
    utc_hour: i64,
    local_date: String,
    local_hour: u32,
    account: String,
    provider: String,
    total_tokens: f64,
    active_tokens: f64,
    input_tokens: f64,
    output_tokens: f64,
    cached_tokens: f64,
}

#[derive(Clone, Debug, Default)]
struct SessionRow {
    session_id: String,
    local_date: String,
    account: String,
    provider: String,
    title: String,
    workspace: String,
    first_seen: i64,
    last_updated: i64,
    total_tokens: f64,
    active_tokens: f64,
    source_rel: String,
    archive_rel: String,
}

#[derive(Clone, Debug)]
struct QuotaRow {
    captured_at: i64,
    local_iso: String,
    account: String,
    provider: String,
    pool: String,
    window: String,
    used_pct: f64,
    left_pct: f64,
    reset_at: i64,
}

fn load_manifest(dir: &Path) -> HashMap<String, ManifestEntry> {
    let mut map = HashMap::new();
    let Ok(body) = fs::read_to_string(dir.join(MANIFEST_FILE)) else { return map };
    for line in body.lines().skip(1) {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 6 {
            continue;
        }
        let Ok(mtime) = f[1].parse::<i64>() else { continue };
        let Ok(size) = f[2].parse::<u64>() else { continue };
        let Ok(last_archived_at) = f[3].parse::<i64>() else { continue };
        let Ok(out_bytes) = f[5].parse::<u64>() else { continue };
        let mut hours = Vec::new();
        if let Some(hcol) = f.get(6).filter(|s| !s.is_empty()) {
            for part in hcol.split(',') {
                let p: Vec<&str> = part.split(':').collect();
                if p.len() == 6 {
                    if let (Ok(h), Ok(inp), Ok(outp), Ok(cac), Ok(tot), Ok(act)) = (
                        p[0].parse::<i64>(),
                        p[1].parse::<f64>(),
                        p[2].parse::<f64>(),
                        p[3].parse::<f64>(),
                        p[4].parse::<f64>(),
                        p[5].parse::<f64>(),
                    ) {
                        hours.push((h, inp, outp, cac, tot, act));
                    }
                }
            }
        }
        map.insert(
            f[0].to_string(),
            ManifestEntry {
                mtime,
                size,
                last_archived_at,
                archive_rel: f[4].to_string(),
                out_bytes,
                hours,
            },
        );
    }
    map
}

fn save_manifest(dir: &Path, map: &HashMap<String, ManifestEntry>) {
    let mut out = String::from("source_key\tmtime\tsize\tlast_archived_at\tarchive_rel\tout_bytes\thours\n");
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort();
    for k in keys {
        let e = &map[k];
        let mut hbuf = String::new();
        for (i, &(h, inp, outp, cac, tot, act)) in e.hours.iter().enumerate() {
            if i > 0 {
                hbuf.push(',');
            }
            hbuf.push_str(&format!("{h}:{inp:.0}:{outp:.0}:{cac:.0}:{tot:.0}:{act:.0}"));
        }
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            clean_tsv(k),
            e.mtime,
            e.size,
            e.last_archived_at,
            clean_tsv(&e.archive_rel),
            e.out_bytes,
            hbuf
        ));
    }
    let _ = atomic_write(&dir.join(MANIFEST_FILE), out.as_bytes());
}

fn load_hourly(dir: &Path) -> BTreeMap<(i64, String), HourRow> {
    let mut map = BTreeMap::new();
    let Ok(body) = fs::read_to_string(dir.join(HOURLY_FILE)) else { return map };
    for line in body.lines().skip(1) {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 7 {
            continue;
        }
        let Ok(utc_hour) = f[0].parse::<i64>() else { continue };
        let Ok(local_hour) = f[2].parse::<u32>() else { continue };
        let total = f[5].parse::<f64>().unwrap_or(0.0);
        let active = f[6].parse::<f64>().unwrap_or(0.0);
        let inp = f.get(7).and_then(|x| x.parse::<f64>().ok()).unwrap_or(0.0);
        let outp = f.get(8).and_then(|x| x.parse::<f64>().ok()).unwrap_or(0.0);
        let cac = f.get(9).and_then(|x| x.parse::<f64>().ok()).unwrap_or(0.0);
        map.insert(
            (utc_hour, f[3].to_string()),
            HourRow {
                utc_hour,
                local_date: f[1].to_string(),
                local_hour,
                account: f[3].to_string(),
                provider: f[4].to_string(),
                total_tokens: total,
                active_tokens: active,
                input_tokens: inp,
                output_tokens: outp,
                cached_tokens: cac,
            },
        );
    }
    map
}

fn save_hourly_and_daily(
    dir: &Path,
    hourly: &BTreeMap<(i64, String), HourRow>,
    sessions: &BTreeMap<(String, String), SessionRow>,
    now: i64,
) -> (usize, usize) {
    let mut hb = String::from(
        "utc_hour\tlocal_date\tlocal_hour\taccount\tprovider\ttotal_tokens\tactive_tokens\tinput_tokens\toutput_tokens\tcached_tokens\n",
    );
    #[derive(Default)]
    struct DayAgg {
        provider: String,
        inp: f64,
        outp: f64,
        cac: f64,
        tot: f64,
        act: f64,
        sessions: usize,
    }
    let mut daily: BTreeMap<(String, String), DayAgg> = BTreeMap::new();
    for row in hourly.values() {
        hb.push_str(&format!(
            "{}\t{}\t{:02}\t{}\t{}\t{:.0}\t{:.0}\t{:.0}\t{:.0}\t{:.0}\n",
            row.utc_hour,
            row.local_date,
            row.local_hour,
            clean_tsv(&row.account),
            clean_tsv(&row.provider),
            row.total_tokens,
            row.active_tokens,
            row.input_tokens,
            row.output_tokens,
            row.cached_tokens
        ));
        let d = daily
            .entry((row.local_date.clone(), row.account.clone()))
            .or_default();
        if d.provider.is_empty() {
            d.provider = row.provider.clone();
        }
        d.inp += row.input_tokens;
        d.outp += row.output_tokens;
        d.cac += row.cached_tokens;
        d.tot += row.total_tokens;
        d.act += row.active_tokens;
    }
    for s in sessions.values() {
        if !s.local_date.is_empty() {
            let d = daily
                .entry((s.local_date.clone(), s.account.clone()))
                .or_default();
            if d.provider.is_empty() {
                d.provider = s.provider.clone();
            }
            d.sessions += 1;
        }
    }
    let _ = atomic_write(&dir.join(HOURLY_FILE), hb.as_bytes());

    let mut db = String::from(
        "date\taccount\tprovider\tinput_tokens\toutput_tokens\tcached_tokens\ttotal_tokens\tactive_tokens\tsessions_count\tupdated_at\n",
    );
    for ((date, acc), d) in &daily {
        db.push_str(&format!(
            "{}\t{}\t{}\t{:.0}\t{:.0}\t{:.0}\t{:.0}\t{:.0}\t{}\t{}\n",
            date,
            clean_tsv(acc),
            clean_tsv(&d.provider),
            d.inp,
            d.outp,
            d.cac,
            d.tot,
            d.act,
            d.sessions,
            now
        ));
    }
    let _ = atomic_write(&dir.join(DAILY_FILE), db.as_bytes());
    (daily.len(), hourly.len())
}

fn load_sessions(dir: &Path) -> BTreeMap<(String, String), SessionRow> {
    let mut map = BTreeMap::new();
    let Ok(body) = fs::read_to_string(dir.join(SESSIONS_FILE)) else { return map };
    for line in body.lines().skip(1) {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 12 {
            continue;
        }
        map.insert(
            (f[2].to_string(), f[0].to_string()),
            SessionRow {
                session_id: f[0].to_string(),
                local_date: f[1].to_string(),
                account: f[2].to_string(),
                provider: f[3].to_string(),
                title: f[4].to_string(),
                workspace: f[5].to_string(),
                first_seen: f[6].parse().unwrap_or(0),
                last_updated: f[7].parse().unwrap_or(0),
                total_tokens: f[8].parse().unwrap_or(0.0),
                active_tokens: f[9].parse().unwrap_or(0.0),
                source_rel: f[10].to_string(),
                archive_rel: f[11].to_string(),
            },
        );
    }
    map
}

fn save_sessions(dir: &Path, map: &BTreeMap<(String, String), SessionRow>) {
    let mut out = String::from(
        "session_id\tlocal_date\taccount\tprovider\ttitle\tworkspace\tfirst_seen\tlast_updated\ttotal_tokens\tactive_tokens\tsource_rel\tarchive_rel\n",
    );
    for s in map.values() {
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{:.0}\t{:.0}\t{}\t{}\n",
            clean_tsv(&s.session_id),
            s.local_date,
            clean_tsv(&s.account),
            clean_tsv(&s.provider),
            clean_tsv(&s.title),
            clean_tsv(&s.workspace),
            s.first_seen,
            s.last_updated,
            s.total_tokens,
            s.active_tokens,
            clean_tsv(&s.source_rel),
            clean_tsv(&s.archive_rel),
        ));
    }
    let _ = atomic_write(&dir.join(SESSIONS_FILE), out.as_bytes());
}

fn append_quota_history(
    archive_dir: &Path,
    data_dir: &Path,
    accounts: &[&MonitorAccount],
    offset_secs: i64,
) -> usize {
    let cache_path = data_dir.join(USAGE_CACHE_FILE);
    let Ok(body) = fs::read_to_string(&cache_path) else { return 0 };
    let qpath = archive_dir.join(QUOTA_FILE);
    let mut seen: HashSet<String> = HashSet::new();
    let has_header = if let Ok(existing) = fs::read_to_string(&qpath) {
        let mut hdr = false;
        for (i, line) in existing.lines().enumerate() {
            if i == 0 && line.starts_with("captured_at\t") {
                hdr = true;
                continue;
            }
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() >= 6 {
                seen.insert(format!("{}|{}|{}|{}", f[2], f[5], f[4], f[0]));
            }
        }
        hdr
    } else {
        false
    };

    let mut provider_by_label: HashMap<String, String> = HashMap::new();
    for a in accounts {
        provider_by_label.insert(a.label.to_ascii_lowercase(), a.kind.clone());
    }

    let mut new_rows: Vec<QuotaRow> = Vec::new();
    for line in body.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 6 {
            continue;
        }
        let account = f[0];
        let window = f[1];
        let pool = f[2];
        let Ok(used_pct) = f[3].parse::<f64>() else { continue };
        let reset_at = f[4].parse::<i64>().unwrap_or(0);
        let Ok(captured_at) = f[5].parse::<i64>() else { continue };
        let dedup = format!("{account}|{window}|{pool}|{captured_at}");
        if !seen.insert(dedup) {
            continue;
        }
        let provider = provider_by_label
            .get(&account.to_ascii_lowercase())
            .cloned()
            .unwrap_or_default();
        new_rows.push(QuotaRow {
            captured_at,
            local_iso: local_iso(captured_at, offset_secs),
            account: account.to_string(),
            provider,
            pool: pool.to_string(),
            window: window.to_string(),
            used_pct,
            left_pct: (100.0 - used_pct).clamp(0.0, 100.0),
            reset_at,
        });
    }
    if new_rows.is_empty() {
        return 0;
    }
    new_rows.sort_by_key(|r| r.captured_at);
    let mut existing = if has_header {
        fs::OpenOptions::new().create(true).append(true).open(&qpath).ok()
    } else {
        let mut f = fs::File::create(&qpath).ok();
        if let Some(ref mut file) = f {
            let _ = file.write_all(
                b"captured_at\tlocal_iso\taccount\tprovider\tpool\twindow\tused_pct\tleft_pct\treset_at\n",
            );
        }
        f
    };
    if let Some(ref mut file) = existing {
        for r in &new_rows {
            let _ = writeln!(
                file,
                "{}\t{}\t{}\t{}\t{}\t{}\t{:.2}\t{:.2}\t{}",
                r.captured_at,
                r.local_iso,
                clean_tsv(&r.account),
                clean_tsv(&r.provider),
                clean_tsv(&r.pool),
                clean_tsv(&r.window),
                r.used_pct,
                r.left_pct,
                r.reset_at
            );
        }
    }
    new_rows.len()
}

// --- Full-history per-file token & metadata parsing ---

#[derive(Default)]
struct FileSummary {
    /// utc_hour -> (input, output, cached, total, active)
    hours: HashMap<i64, [f64; 5]>,
    first_ts: i64,
    last_ts: i64,
    title: String,
    workspace: String,
}

impl FileSummary {
    fn add_tok(&mut self, at: i64, inp: f64, outp: f64, cac: f64, tot: f64) {
        let total = tot.max(inp + outp + cac);
        if total <= 0.0 || at <= 0 {
            return;
        }
        let h = at - at.rem_euclid(HOUR);
        let slot = self.hours.entry(h).or_default();
        slot[0] += inp;
        slot[1] += outp;
        slot[2] += cac;
        slot[3] += total;
        slot[4] += inp + outp;
        self.touch_ts(at);
    }

    fn touch_ts(&mut self, at: i64) {
        if at <= 0 {
            return;
        }
        if self.first_seen_unset() || at < self.first_ts {
            self.first_ts = at;
        }
        self.last_ts = self.last_ts.max(at);
    }

    fn first_seen_unset(&self) -> bool {
        self.first_ts == 0
    }

    fn totals(&self) -> (f64, f64) {
        let mut tot = 0.0;
        let mut act = 0.0;
        for v in self.hours.values() {
            tot += v[3];
            act += v[4];
        }
        (tot, act)
    }
}

fn walk_all(dir: &Path, depth: u32, want: &dyn Fn(&str) -> bool, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_symlink() {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        if is_forbidden_filename(&name) {
            continue;
        }
        if kind.is_dir() {
            if depth > 0 {
                walk_all(&e.path(), depth - 1, want, out);
            }
        } else if want(&name) {
            if e.metadata().is_ok_and(|m| m.len() <= MAX_ARCHIVE_FILE_BYTES) {
                out.push(e.path());
            }
        }
    }
}

fn stream_archive_file(
    src: &Path,
    dst: &Path,
    mode: &str,
    redact: bool,
    raw_copy_only: bool,
) -> Option<u64> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).ok()?;
    }
    let tmp = dst.with_extension("ldtmp");
    let out_bytes = if raw_copy_only || mode == "raw" {
        fs::copy(src, &tmp).ok()?
    } else {
        let inp = File::open(src).ok()?;
        let out = File::create(&tmp).ok()?;
        let mut reader = BufReader::with_capacity(64 * 1024, inp);
        let mut writer = BufWriter::with_capacity(64 * 1024, out);
        let mut buf = Vec::new();
        let mut written: u64 = 0;
        loop {
            buf.clear();
            let n = reader.read_until(b'\n', &mut buf).ok()?;
            if n == 0 {
                break;
            }
            let has_nl = buf.last() == Some(&b'\n');
            let slice = if has_nl { &buf[..buf.len() - 1] } else { &buf[..] };
            let trimmed = slice.strip_suffix(b"\r").unwrap_or(slice);
            let compacted = compact_json_line(trimmed, redact);
            writer.write_all(&compacted).ok()?;
            written += compacted.len() as u64;
            if has_nl {
                writer.write_all(b"\n").ok()?;
                written += 1;
            }
        }
        writer.flush().ok()?;
        written
    };
    if fs::rename(&tmp, dst).is_err() {
        let _ = fs::remove_file(dst);
        if fs::rename(&tmp, dst).is_err() {
            let _ = fs::remove_file(&tmp);
            return None;
        }
    }
    Some(out_bytes)
}

fn parse_jsonl_tokens(file: &Path, kind: &str, chat_id: &str) -> FileSummary {
    let mut sum = FileSummary::default();
    let Ok(f) = File::open(file) else { return sum };
    let mut reader = BufReader::with_capacity(64 * 1024, f);
    let mut buf = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut prev_codex_cum = 0.0;
    loop {
        buf.clear();
        let Ok(n) = reader.read_until(b'\n', &mut buf) else { break };
        if n == 0 {
            break;
        }
        if buf.len() > 2 << 20 {
            continue;
        }
        let line = String::from_utf8_lossy(&buf);
        let interesting = match kind {
            "antigravity" => line.contains("input_tokens") || line.contains("output_tokens") || line.contains("created_at"),
            "codex" => line.contains("\"token_count\"") || line.contains("\"session_meta\"") || line.contains("\"cwd\""),
            "claude" => {
                line.contains("\"usage\"")
                    || line.contains("\"customTitle\"")
                    || line.contains("\"aiTitle\"")
                    || line.contains("\"summary\"")
                    || line.contains("\"cwd\"")
            }
            "deepai" => {
                line.contains("\"usage\"") || line.contains("\"session_info\"") || line.contains("\"cwd\"")
            }
            _ => false,
        };
        if !interesting {
            continue;
        }
        let Some(o) = parse_json(&line) else { continue };
        match kind {
            "antigravity" => {
                let at = stamp(o.get("created_at")).unwrap_or(0);
                if at > 0 {
                    sum.touch_ts(at);
                }
                if let Some(step) = o.get("step_index").and_then(Json::as_f64) {
                    if !seen.insert(format!("{chat_id}:{step}")) {
                        continue;
                    }
                }
                let inp = num(o.get("input_tokens"));
                let outp = num(o.get("output_tokens"));
                let cac = num(o.get("cache_read_tokens"));
                sum.add_tok(at, inp, outp, cac, 0.0);
            }
            "codex" => {
                if let Some(p) = o.get("payload") {
                    if sum.workspace.is_empty() {
                        if let Some(cwd) = p.get("cwd").and_then(Json::as_str).filter(|s| !s.is_empty()) {
                            sum.workspace = basename_clean(cwd);
                        }
                    }
                    if text(&o, "type") == "event_msg" && text(p, "type") == "token_count" {
                        if let Some(at) = stamp(o.get("timestamp")) {
                            let cum = num(path_of(p, &["info", "total_token_usage", "total_tokens"]));
                            if let Some(u) = path_of(p, &["info", "last_token_usage"]) {
                                if cum <= 0.0 || cum != prev_codex_cum {
                                    let inp = num(u.get("input_tokens"));
                                    let cac = num(u.get("cached_input_tokens")).min(inp);
                                    let outp = num(u.get("output_tokens"));
                                    let tot = (inp + outp).max(num(u.get("total_tokens")));
                                    sum.add_tok(at, (inp - cac).max(0.0), (tot - inp).max(0.0), cac, tot);
                                }
                                if cum > 0.0 {
                                    prev_codex_cum = cum;
                                }
                            }
                        }
                    }
                }
            }
            "claude" | "deepai" => {
                if let Some(v) = o.get("customTitle").and_then(Json::as_str).filter(|s| !s.trim().is_empty()) {
                    sum.title = v.to_string();
                } else if sum.title.is_empty() {
                    if let Some(v) = o.get("aiTitle").and_then(Json::as_str).filter(|s| !s.trim().is_empty()) {
                        sum.title = v.to_string();
                    }
                }
                if text(&o, "type") == "summary" && sum.title.is_empty() {
                    if let Some(v) = o.get("summary").and_then(Json::as_str).filter(|s| !s.trim().is_empty()) {
                        sum.title = v.to_string();
                    }
                }
                if text(&o, "type") == "session_info" {
                    if let Some(v) = o.get("name").and_then(Json::as_str).filter(|s| !s.trim().is_empty()) {
                        sum.title = v.to_string();
                    }
                }
                if sum.workspace.is_empty() {
                    if let Some(cwd) = o.get("cwd").and_then(Json::as_str).filter(|s| !s.is_empty()) {
                        sum.workspace = basename_clean(cwd);
                    }
                }
                let Some(u) = path_of(&o, &["message", "usage"]).or_else(|| o.get("usage")) else {
                    continue;
                };
                let msg = o.get("message");
                let id = msg
                    .map(|m| [text(m, "id"), text(m, "responseId")])
                    .into_iter()
                    .flatten()
                    .chain([text(&o, "uuid"), text(&o, "id")])
                    .find(|s| !s.is_empty());
                if let Some(id) = id {
                    if !seen.insert(id.to_string()) {
                        continue;
                    }
                }
                let Some(at) = stamp(o.get("timestamp").or_else(|| msg.and_then(|m| m.get("timestamp")))) else {
                    continue;
                };
                let inp = first(u, &["input_tokens", "prompt_tokens", "input"])
                    + first(u, &["cache_creation_input_tokens", "cacheWrite"]);
                let outp = first(u, &["output_tokens", "completion_tokens", "output"]);
                let cac = first(u, &["cache_read_input_tokens", "cached_tokens", "cacheRead"]);
                sum.add_tok(at, inp, outp, cac, first(u, &["totalTokens"]));
            }
            _ => {}
        }
    }
    sum
}

fn load_ag_titles(home: &Path) -> HashMap<String, (String, String)> {
    let mut map = HashMap::new();
    let db = home.join(".gemini").join("antigravity").join("conversation_summaries.db");
    if !db.is_file() {
        return map;
    }
    let _ = sqlite::query(
        &db,
        "SELECT conversation_id, COALESCE(title,''), COALESCE(preview,''), COALESCE(workspace_uris,'') FROM conversation_summaries",
        |row| {
            let cid = row.text(0);
            let t = row.text(1);
            let p = row.text(2);
            let ws = parse_json(&row.text(3))
                .and_then(|j| j.as_array().and_then(|a| a.first()).and_then(Json::as_str).map(basename_clean))
                .unwrap_or_default();
            let chosen = if !t.trim().is_empty() { t } else { p };
            if !cid.is_empty() {
                map.insert(cid, (clean_tsv(&chosen).chars().take(96).collect(), ws));
            }
        },
    );
    map
}

fn load_codex_titles(sessions_dir: &Path) -> HashMap<String, (String, String)> {
    let mut map = HashMap::new();
    let root = if sessions_dir
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("sessions"))
    {
        sessions_dir.parent().unwrap_or(sessions_dir)
    } else {
        sessions_dir
    };
    let db = root.join("state_5.sqlite");
    if db.is_file() {
        let _ = sqlite::query(&db, "SELECT id, COALESCE(name,''), COALESCE(title,''), COALESCE(cwd,'') FROM threads", |row| {
            let id = row.text(0);
            let n = row.text(1);
            let t = row.text(2);
            let ws = basename_clean(&row.text(3));
            let chosen = if !n.trim().is_empty() { n } else { t.lines().next().unwrap_or("").to_string() };
            if !id.is_empty() {
                map.insert(id, (clean_tsv(&chosen).chars().take(96).collect(), ws));
            }
        });
    }
    if let Ok(body) = fs::read_to_string(root.join("session_index.jsonl")) {
        for line in body.lines() {
            let Some(j) = parse_json(line) else { continue };
            let id = text(&j, "id");
            let tn = text(&j, "thread_name");
            if !id.is_empty() && !tn.trim().is_empty() {
                let entry = map.entry(id.to_string()).or_default();
                entry.0 = clean_tsv(tn).chars().take(96).collect();
            }
        }
    }
    map
}

fn snapshot_db_if_changed(
    src: &Path,
    archive_dir: &Path,
    date: &str,
    provider: &str,
    acc_slug: &str,
    manifest: &mut HashMap<String, ManifestEntry>,
    now: i64,
    stats: &mut ArchiveStats,
) {
    let Some((mt, sz)) = file_sig(src) else { return };
    let fname = src.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    if is_forbidden_filename(&fname) || fname.is_empty() {
        return;
    }
    let key = format!("db|{date}|{provider}|{acc_slug}|{}", src.to_string_lossy());
    if let Some(prev) = manifest.get(&key) {
        if prev.mtime == mt && prev.size == sz {
            stats.files_skipped += 1;
            return;
        }
    }
    let rel = format!("db-snapshots/{date}/{provider}/{acc_slug}/{fname}");
    let dst = archive_dir.join(&rel);
    if let Some(bytes) = stream_archive_file(src, &dst, "raw", false, true) {
        manifest.insert(
            key,
            ManifestEntry {
                mtime: mt,
                size: sz,
                last_archived_at: now,
                archive_rel: rel,
                out_bytes: bytes,
                hours: Vec::new(),
            },
        );
        stats.files_archived += 1;
    }
}

fn compress_closed_months(archive_dir: &Path, compress_after_days: u32, offset_secs: i64, now: i64) -> usize {
    if compress_after_days == 0 {
        return 0;
    }
    let chats_dir = archive_dir.join("chats");
    let Ok(entries) = fs::read_dir(&chats_dir) else { return 0 };
    let cur_month = date_ymd(now, offset_secs)[..7].to_string();
    let cutoff_ymd = date_ymd(now - (compress_after_days as i64) * DAY, offset_secs);
    let mut by_month: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for e in entries.flatten() {
        if !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        if name.len() == 10 && name.as_bytes()[4] == b'-' && name.as_bytes()[7] == b'-' {
            let ym = name[..7].to_string();
            if ym < cur_month && name < cutoff_ymd {
                by_month.entry(ym).or_default().push(name);
            }
        }
    }
    let tar_exe = Path::new(r"C:\Windows\System32\tar.exe");
    if !tar_exe.is_file() {
        return 0;
    }
    let mut compressed = 0usize;
    for (ym, days) in by_month {
        let out_tgz = chats_dir.join(format!("archive-{ym}.tar.gz"));
        if out_tgz.exists() {
            continue;
        }
        let mut cmd = Command::new(tar_exe);
        cmd.arg("-czf").arg(&out_tgz).current_dir(&chats_dir);
        for d in &days {
            cmd.arg(d);
        }
        cmd.creation_flags(CREATE_NO_WINDOW);
        let ok = cmd.status().is_ok_and(|s| s.success());
        if ok && out_tgz.metadata().is_ok_and(|m| m.len() > 0) {
            for d in &days {
                let _ = fs::remove_dir_all(chats_dir.join(d));
            }
            compressed += 1;
        } else {
            let _ = fs::remove_file(&out_tgz);
        }
    }
    compressed
}

fn is_ymd_dir(name: &str) -> bool {
    name.len() == 10
        && name.as_bytes()[4] == b'-'
        && name.as_bytes()[7] == b'-'
        && name.bytes().enumerate().all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
}

fn month_end_ymd(ym: &str) -> Option<String> {
    if ym.len() != 7 || ym.as_bytes()[4] != b'-' {
        return None;
    }
    let y: i64 = ym[..4].parse().ok()?;
    let m: i64 = ym[5..7].parse().ok()?;
    if !(1..=12).contains(&m) {
        return None;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0);
    let last_day = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => if leap { 29 } else { 28 },
        _ => return None,
    };
    Some(format!("{y:04}-{m:02}-{last_day:02}"))
}

fn prune_quota_history(archive_dir: &Path, cutoff_ymd: &str) -> usize {
    let qpath = archive_dir.join(QUOTA_FILE);
    let Ok(body) = fs::read_to_string(&qpath) else { return 0 };
    let mut lines = body.lines();
    let Some(hdr) = lines.next() else { return 0 };
    let mut kept = String::with_capacity(body.len());
    kept.push_str(hdr);
    kept.push('\n');
    let mut removed = 0usize;
    for line in lines {
        let f: Vec<&str> = line.split('\t').collect();
        if let Some(iso) = f.get(1) {
            if iso.len() >= 10 && &iso[..10] < cutoff_ymd {
                removed += 1;
                continue;
            }
        }
        kept.push_str(line);
        kept.push('\n');
    }
    if removed > 0 {
        let _ = atomic_write(&qpath, kept.as_bytes());
    }
    removed
}

/// Removes ONLY expired archive artifacts inside `archive_dir` — never touches live tool folders.
fn prune_expired(archive_dir: &Path, archive_cfg: &ArchiveConfig, offset_secs: i64, now: i64) -> usize {
    let mut pruned = 0usize;
    if archive_cfg.retention_days > 0 {
        let cutoff = date_ymd(now - (archive_cfg.retention_days as i64) * DAY, offset_secs);
        for sub in ["chats", "db-snapshots"] {
            let dir = archive_dir.join(sub);
            let Ok(entries) = fs::read_dir(&dir) else { continue };
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let path = e.path();
                if e.file_type().is_ok_and(|t| t.is_dir()) && is_ymd_dir(&name) && name.as_str() < cutoff.as_str() {
                    if fs::remove_dir_all(&path).is_ok() {
                        pruned += 1;
                    }
                } else if sub == "chats" && name.starts_with("archive-") && name.ends_with(".tar.gz") && name.len() == 22 {
                    let ym = &name[8..15];
                    if let Some(mend) = month_end_ymd(ym) {
                        if mend.as_str() < cutoff.as_str() && fs::remove_file(&path).is_ok() {
                            pruned += 1;
                        }
                    }
                }
            }
        }
        let mut manifest = load_manifest(archive_dir);
        let before = manifest.len();
        manifest.retain(|_, entry| {
            let d = entry.archive_rel.split('/').nth(1).unwrap_or("");
            if is_ymd_dir(d) {
                d >= cutoff.as_str()
            } else {
                true
            }
        });
        if manifest.len() != before {
            save_manifest(archive_dir, &manifest);
        }
    }

    if archive_cfg.ledger_retention_days > 0 {
        let lcut = date_ymd(now - (archive_cfg.ledger_retention_days as i64) * DAY, offset_secs);
        let mut hourly = load_hourly(archive_dir);
        let h_before = hourly.len();
        hourly.retain(|_, r| r.local_date.as_str() >= lcut.as_str());
        let mut sessions = load_sessions(archive_dir);
        let s_before = sessions.len();
        sessions.retain(|_, s| s.local_date.is_empty() || s.local_date.as_str() >= lcut.as_str());
        let q_removed = prune_quota_history(archive_dir, &lcut);
        let hs_removed = (h_before - hourly.len()) + (s_before - sessions.len());
        if hs_removed > 0 {
            let _ = save_hourly_and_daily(archive_dir, &hourly, &sessions, now);
            save_sessions(archive_dir, &sessions);
        }
        pruned += hs_removed + q_removed;
    }
    pruned
}

pub fn run_prune_only(monitor: &MonitorConfig, archive_cfg: &ArchiveConfig, data_dir: &Path) -> usize {
    if ARCHIVING.swap(true, Ordering::SeqCst) {
        return 0;
    }
    let now = now_secs();
    let offset_secs = (monitor.utc_offset_hours * HOUR as f64) as i64;
    let archive_dir = resolve_archive_dir(archive_cfg, data_dir);
    let pruned = prune_expired(&archive_dir, archive_cfg, offset_secs, now);
    LAST_PRUNED_COUNT.store(pruned as i64, Ordering::Relaxed);
    LAST_ARCHIVE_BYTES.store(dir_size_bytes(&archive_dir), Ordering::Relaxed);
    ARCHIVING.store(false, Ordering::SeqCst);
    post_archive_updated();
    pruned
}

const _: () = assert!(b'-' == 45);

fn infer_date_from_path_or_ts(path: &Path, first_ts: i64, mtime: i64, offset_secs: i64) -> String {
    let s = path.to_string_lossy();
    // Match `YYYY-MM-DD` in filename (DeepAI / Codex rollouts) first.
    let fname = path.file_name().and_then(|x| x.to_str()).unwrap_or("");
    let bytes = fname.as_bytes();
    for i in 0..bytes.len().saturating_sub(9) {
        if bytes[i..i + 4].iter().all(u8::is_ascii_digit)
            && bytes[i + 4] == b'-'
            && bytes[i + 5..i + 7].iter().all(u8::is_ascii_digit)
            && bytes[i + 7] == b'-'
            && bytes[i + 8..i + 10].iter().all(u8::is_ascii_digit)
        {
            return fname[i..i + 10].to_string();
        }
    }
    // Match Codex `sessions\YYYY\MM\DD\` directory layout.
    if s.contains("\\sessions\\") {
        let parts: Vec<&str> = s.split(['\\', '/']).collect();
        for w in parts.windows(3) {
            if w[0].len() == 4
                && w[1].len() == 2
                && w[2].len() == 2
                && w[0].bytes().all(|b| b.is_ascii_digit())
                && w[1].bytes().all(|b| b.is_ascii_digit())
                && w[2].bytes().all(|b| b.is_ascii_digit())
            {
                return format!("{}-{}-{}", w[0], w[1], w[2]);
            }
        }
    }
    let ts = if first_ts > 0 { first_ts } else { mtime };
    date_ymd(ts, offset_secs)
}

fn run_archive_inner(
    monitor: &MonitorConfig,
    archive_cfg: &ArchiveConfig,
    data_dir: &Path,
) -> ArchiveStats {
    let mut stats = ArchiveStats::default();
    let now = now_secs();
    let offset_secs = (monitor.utc_offset_hours * HOUR as f64) as i64;
    let today = date_ymd(now, offset_secs);
    let archive_dir = resolve_archive_dir(archive_cfg, data_dir);
    if fs::create_dir_all(&archive_dir).is_err() {
        crate::log_diagnostic(&format!("archive: failed to create {}", archive_dir.display()));
        return stats;
    }

    let accounts: Vec<&MonitorAccount> = monitor.accounts.iter().filter(|a| installed(a)).collect();
    let mut manifest = load_manifest(&archive_dir);
    let mut hourly = load_hourly(&archive_dir);
    let mut sessions = load_sessions(&archive_dir);

    // Per-run aggregate of (utc_hour, account) so multiple files summing into one hour never lose counts.
    let mut run_hours: BTreeMap<(i64, String), HourRow> = BTreeMap::new();
    let copy_chats = archive_cfg.chat_mode != "metadata";
    let chat_cutoff = (archive_cfg.retention_days > 0)
        .then(|| date_ymd(now - (archive_cfg.retention_days as i64) * DAY, offset_secs));

    for &acc in &accounts {
        if CANCEL_REQUESTED.load(Ordering::SeqCst) {
            stats.cancelled = true;
            break;
        }
        let root = PathBuf::from(expand_env(&acc.path));
        let acc_slug = sanitize_segment(&acc.label);
        let provider = acc.kind.as_str();

        // Snapshot companion SQLite DBs / index files once per day if changed.
        match provider {
            "antigravity" => {
                let db = root.join(".gemini").join("antigravity").join("conversation_summaries.db");
                if db.is_file() {
                    snapshot_db_if_changed(&db, &archive_dir, &today, provider, &acc_slug, &mut manifest, now, &mut stats);
                }
            }
            "codex" => {
                let croot = if root
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case("sessions"))
                {
                    root.parent().unwrap_or(&root)
                } else {
                    &root
                };
                for rel in ["state_5.sqlite", "session_index.jsonl", "history.jsonl"] {
                    let p = croot.join(rel);
                    if p.is_file() {
                        snapshot_db_if_changed(&p, &archive_dir, &today, provider, &acc_slug, &mut manifest, now, &mut stats);
                    }
                }
            }
            "opencode" => {
                if root.is_file() {
                    snapshot_db_if_changed(&root, &archive_dir, &today, provider, &acc_slug, &mut manifest, now, &mut stats);
                }
            }
            _ => {}
        }

        let ag_titles = if provider == "antigravity" { load_ag_titles(&root) } else { HashMap::new() };
        let codex_titles = if provider == "codex" { load_codex_titles(&root) } else { HashMap::new() };

        // Gather all candidate chat/transcript files (no 35-day cap!).
        let mut files: Vec<(PathBuf, String, bool)> = Vec::new(); // (path, session_id, raw_only)
        match provider {
            "claude" | "deepai" => {
                let mut found = Vec::new();
                walk_all(&root, 6, &|n| n.ends_with(".jsonl"), &mut found);
                for p in found {
                    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("chat");
                    let parent = p
                        .parent()
                        .and_then(|d| d.file_name())
                        .and_then(|s| s.to_str())
                        .unwrap_or("");
                    let sid = if parent.is_empty() || parent == "subagents" {
                        let gp = p
                            .parent()
                            .and_then(Path::parent)
                            .and_then(|d| d.file_name())
                            .and_then(|s| s.to_str())
                            .unwrap_or("");
                        sanitize_segment(&format!("{gp}__{stem}"))
                    } else {
                        sanitize_segment(&format!("{parent}__{stem}"))
                    };
                    files.push((p, sid, false));
                }
            }
            "codex" => {
                let mut found = Vec::new();
                walk_all(&root, 6, &|n| n.ends_with(".jsonl") || n.ends_with(".jsonl.zst"), &mut found);
                for p in found {
                    let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("rollout");
                    let is_zst = name.ends_with(".zst");
                    let sid = sanitize_segment(name.trim_end_matches(".zst").trim_end_matches(".jsonl"));
                    files.push((p, sid, is_zst));
                }
            }
            "antigravity" => {
                for app in ["antigravity", "antigravity-cli", "antigravity-ide"] {
                    let brain = root.join(".gemini").join(app).join("brain");
                    let Ok(entries) = fs::read_dir(&brain) else { continue };
                    for e in entries.flatten() {
                        let chat = e.file_name().to_string_lossy().into_owned();
                        let logs = e.path().join(".system_generated").join("logs");
                        let tr = logs.join("transcript.jsonl");
                        if tr.is_file() {
                            files.push((tr, sanitize_segment(&format!("{app}__{chat}")), false));
                        }
                        if archive_cfg.include_full_transcripts {
                            let trf = logs.join("transcript_full.jsonl");
                            if trf.is_file() {
                                files.push((trf, sanitize_segment(&format!("{app}__{chat}.full")), false));
                            }
                        }
                    }
                }
            }
            "gemini" => {
                let mut found = Vec::new();
                walk_all(&root, 4, &|n| n.starts_with("session-") && (n.ends_with(".json") || n.ends_with(".jsonl")), &mut found);
                for p in found {
                    let sid = sanitize_segment(p.file_stem().and_then(|s| s.to_str()).unwrap_or("session"));
                    files.push((p, sid, false));
                }
            }
            "lmstudio" => {
                let mut found = Vec::new();
                walk_all(&root, 2, &|n| n.ends_with(".conversation.json"), &mut found);
                for p in found {
                    let sid = sanitize_segment(p.file_stem().and_then(|s| s.to_str()).unwrap_or("conv"));
                    files.push((p, sid, false));
                }
            }
            "opencode" => {
                if root.is_file() {
                    let since_ms = 0i64;
                    let _ = sqlite::query(
                        &root,
                        &format!(
                            "SELECT session_id, time_updated, data FROM message WHERE time_updated >= {since_ms}"
                        ),
                        |row| {
                            let Some(doc) = parse_json(&row.text(2)) else { return };
                            let Some(tk) = doc.get("tokens") else { return };
                            let inp = num(tk.get("input")) + num(path_of(tk, &["cache", "write"]));
                            let outp = num(tk.get("output")) + num(tk.get("reasoning"));
                            let cac = num(path_of(tk, &["cache", "read"]));
                            let tot = num(tk.get("total")).max(inp + outp + cac);
                            if tot <= 0.0 {
                                return;
                            }
                            let raw_t = row.int(1);
                            let at = if raw_t > 1_000_000_000_000 { raw_t / 1000 } else { raw_t };
                            if at > 0 {
                                let utc_h = at - at.rem_euclid(HOUR);
                                let (ldate, lhour) = local_date_hour(utc_h, offset_secs);
                                let entry = run_hours
                                    .entry((utc_h, acc.label.clone()))
                                    .or_insert_with(|| HourRow {
                                        utc_hour: utc_h,
                                        local_date: ldate,
                                        local_hour: lhour,
                                        account: acc.label.clone(),
                                        provider: provider.to_string(),
                                        ..Default::default()
                                    });
                                entry.input_tokens += inp;
                                entry.output_tokens += outp;
                                entry.cached_tokens += cac;
                                entry.total_tokens += tot;
                                entry.active_tokens += inp + outp;
                            }
                        },
                    );
                }
            }
            _ => {}
        }

        for (fp, sid, raw_only) in files {
            if CANCEL_REQUESTED.load(Ordering::SeqCst) {
                stats.cancelled = true;
                break;
            }
            let Some((mt, sz)) = file_sig(&fp) else { continue };
            let mkey = format!("{provider}|{acc_slug}|{}", fp.to_string_lossy());
            let prev = manifest.get(&mkey);
            let unchanged = prev.is_some_and(|e| e.mtime == mt && e.size == sz);

            // Always parse token counts for non-zst JSONL files if changed OR if hourly ledger is empty.
            let need_parse = !raw_only && (!unchanged || hourly.is_empty());
            let need_copy = copy_chats
                && !unchanged
                && chat_cutoff.as_deref().is_none_or(|cut| {
                    infer_date_from_path_or_ts(&fp, 0, mt, offset_secs).as_str() >= cut
                });

            // Always contribute cached per-file hours for unchanged files so multi-file hours sum accurately.
            if !need_parse && !need_copy {
                if let Some(p) = prev {
                    for &(utc_h, inp, outp, cac, tot, act) in &p.hours {
                        let (ldate, lhour) = local_date_hour(utc_h, offset_secs);
                        let entry = run_hours
                            .entry((utc_h, acc.label.clone()))
                            .or_insert_with(|| HourRow {
                                utc_hour: utc_h,
                                local_date: ldate,
                                local_hour: lhour,
                                account: acc.label.clone(),
                                provider: provider.to_string(),
                                ..Default::default()
                            });
                        entry.input_tokens += inp;
                        entry.output_tokens += outp;
                        entry.cached_tokens += cac;
                        entry.total_tokens += tot;
                        entry.active_tokens += act;
                    }
                }
                stats.files_skipped += 1;
                continue;
            }

            let summary = if !raw_only && matches!(provider, "claude" | "deepai" | "codex" | "antigravity") {
                parse_jsonl_tokens(&fp, provider, &sid)
            } else {
                FileSummary::default()
            };

            let mut file_hours: Vec<(i64, f64, f64, f64, f64, f64)> = Vec::new();
            if !summary.hours.is_empty() {
                for (&utc_h, vals) in &summary.hours {
                    file_hours.push((utc_h, vals[0], vals[1], vals[2], vals[3], vals[4]));
                    let (ldate, lhour) = local_date_hour(utc_h, offset_secs);
                    let entry = run_hours
                        .entry((utc_h, acc.label.clone()))
                        .or_insert_with(|| HourRow {
                            utc_hour: utc_h,
                            local_date: ldate,
                            local_hour: lhour,
                            account: acc.label.clone(),
                            provider: provider.to_string(),
                            ..Default::default()
                        });
                    entry.input_tokens += vals[0];
                    entry.output_tokens += vals[1];
                    entry.cached_tokens += vals[2];
                    entry.total_tokens += vals[3];
                    entry.active_tokens += vals[4];
                }
            } else if let Some(p) = prev {
                file_hours = p.hours.clone();
            }

            let date_bucket = prev
                .and_then(|e| e.archive_rel.split('/').nth(1).map(str::to_string))
                .filter(|d| d.len() == 10)
                .unwrap_or_else(|| infer_date_from_path_or_ts(&fp, summary.first_ts, mt, offset_secs));

            let ext = if raw_only {
                "jsonl.zst"
            } else if fp.extension().and_then(|s| s.to_str()) == Some("json") {
                "json"
            } else {
                "jsonl"
            };
            let rel = if copy_chats {
                format!("chats/{date_bucket}/{provider}/{acc_slug}/{sid}.{ext}")
            } else {
                prev.map(|e| e.archive_rel.clone()).unwrap_or_default()
            };

            let mut out_bytes = prev.map(|e| e.out_bytes).unwrap_or(0);
            if need_copy && chat_cutoff.as_deref().is_none_or(|cut| date_bucket.as_str() >= cut) {
                let dst = archive_dir.join(&rel);
                if let Some(b) = stream_archive_file(
                    &fp,
                    &dst,
                    &archive_cfg.chat_mode,
                    archive_cfg.redact_secrets,
                    raw_only,
                ) {
                    out_bytes = b;
                    stats.files_archived += 1;
                }
            }

            let (mut tot_t, mut act_t) = summary.totals();
            if tot_t == 0.0 {
                if let Some(old) = sessions.get(&(acc.label.clone(), sid.clone())) {
                    tot_t = old.total_tokens;
                    act_t = old.active_tokens;
                }
            }
            let (mut title, mut ws) = (summary.title, summary.workspace);
            if provider == "antigravity" {
                let cid = sid.split_once("__").map(|(_, c)| c).unwrap_or(&sid).trim_end_matches(".full");
                if let Some((t, w)) = ag_titles.get(cid) {
                    if title.is_empty() { title = t.clone(); }
                    if ws.is_empty() { ws = w.clone(); }
                }
            } else if provider == "codex" {
                // Match UUID tail inside rollout filenames.
                for (id, (t, w)) in &codex_titles {
                    if sid.contains(id.as_str()) {
                        if title.is_empty() { title = t.clone(); }
                        if ws.is_empty() { ws = w.clone(); }
                        break;
                    }
                }
            }
            let s_key = (acc.label.clone(), sid.clone());
            let prev_s = sessions.get(&s_key);
            let first_seen = prev_s
                .map(|s| s.first_seen)
                .filter(|&x| x > 0)
                .unwrap_or_else(|| if summary.first_ts > 0 { summary.first_ts } else { mt });
            let last_updated = prev_s
                .map(|s| s.last_updated)
                .unwrap_or(0)
                .max(if summary.last_ts > 0 { summary.last_ts } else { mt });
            let final_title = if !title.is_empty() {
                title
            } else {
                prev_s.map(|s| s.title.clone()).unwrap_or_default()
            };
            let final_ws = if !ws.is_empty() {
                ws
            } else {
                prev_s.map(|s| s.workspace.clone()).unwrap_or_default()
            };
            sessions.insert(
                s_key,
                SessionRow {
                    session_id: sid,
                    local_date: date_bucket,
                    account: acc.label.clone(),
                    provider: provider.to_string(),
                    title: final_title,
                    workspace: final_ws,
                    first_seen,
                    last_updated,
                    total_tokens: tot_t,
                    active_tokens: act_t,
                    source_rel: fp.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
                    archive_rel: rel.clone(),
                },
            );

            manifest.insert(
                mkey,
                ManifestEntry {
                    mtime: mt,
                    size: sz,
                    last_archived_at: now,
                    archive_rel: rel,
                    out_bytes,
                    hours: file_hours,
                },
            );
        }
    }

    // Merge run_hours into persistent hourly ledger taking max() per (utc_hour, account) so deleted source files never shrink history.
    for (k, r) in run_hours {
        let e = hourly.entry(k).or_insert_with(|| r.clone());
        e.input_tokens = e.input_tokens.max(r.input_tokens);
        e.output_tokens = e.output_tokens.max(r.output_tokens);
        e.cached_tokens = e.cached_tokens.max(r.cached_tokens);
        e.total_tokens = e.total_tokens.max(r.total_tokens);
        e.active_tokens = e.active_tokens.max(r.active_tokens);
    }

    stats.quota_appended = append_quota_history(&archive_dir, data_dir, &accounts, offset_secs);
    let (drows, hrows) = save_hourly_and_daily(&archive_dir, &hourly, &sessions, now);
    stats.daily_rows = drows;
    stats.hourly_rows = hrows;
    stats.session_rows = sessions.len();
    save_sessions(&archive_dir, &sessions);
    save_manifest(&archive_dir, &manifest);
    stats.months_compressed = if !stats.cancelled {
        compress_closed_months(&archive_dir, archive_cfg.compress_after_days, offset_secs, now)
    } else {
        0
    };
    stats.pruned_items = if !stats.cancelled {
        prune_expired(&archive_dir, archive_cfg, offset_secs, now)
    } else {
        0
    };
    LAST_ARCHIVE_BYTES.store(dir_size_bytes(&archive_dir), Ordering::Relaxed);
    stats
}

/// Runs one archive pass synchronously (for `--archive-now`).
pub fn run_archive_now(
    monitor: &MonitorConfig,
    archive_cfg: &ArchiveConfig,
    data_dir: &Path,
) -> ArchiveStats {
    if ARCHIVING.swap(true, Ordering::SeqCst) {
        return ArchiveStats::default();
    }
    CANCEL_REQUESTED.store(false, Ordering::SeqCst);
    let stats = run_archive_inner(monitor, archive_cfg, data_dir);
    LAST_RUN_EPOCH.store(now_secs(), Ordering::Relaxed);
    LAST_FILES_WRITTEN.store(stats.files_archived as i64, Ordering::Relaxed);
    LAST_PRUNED_COUNT.store(stats.pruned_items as i64, Ordering::Relaxed);
    CANCEL_REQUESTED.store(false, Ordering::SeqCst);
    ARCHIVING.store(false, Ordering::SeqCst);
    stats
}

/// Spawns a non-blocking background archive pass when enabled and due (or `force == true`).
pub fn spawn_archive(
    monitor: MonitorConfig,
    archive_cfg: ArchiveConfig,
    data_dir: PathBuf,
    force: bool,
) {
    if !is_due(&archive_cfg, force) {
        return;
    }
    if ARCHIVING.swap(true, Ordering::SeqCst) {
        return;
    }
    CANCEL_REQUESTED.store(false, Ordering::SeqCst);
    let _ = std::thread::spawn(move || {
        let stats = run_archive_inner(&monitor, &archive_cfg, &data_dir);
        LAST_RUN_EPOCH.store(now_secs(), Ordering::Relaxed);
        LAST_FILES_WRITTEN.store(stats.files_archived as i64, Ordering::Relaxed);
        LAST_PRUNED_COUNT.store(stats.pruned_items as i64, Ordering::Relaxed);
        CANCEL_REQUESTED.store(false, Ordering::SeqCst);
        ARCHIVING.store(false, Ordering::SeqCst);
        post_archive_updated();
    });
}
