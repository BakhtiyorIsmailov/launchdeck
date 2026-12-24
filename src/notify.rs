//! Zero-CPU OS-event watcher (`FindFirstChangeNotificationW` + `WaitForMultipleObjects`)
//! that detects finished AI turns in Claude Code, ChatGPT Codex, Antigravity, and DeepAI Code
//! and posts `WM_AI_FINISHED` to the main window.
//! Reads only completion event tags, timestamps, and titles — never prompt bodies or credentials.
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::collect::parse_iso;
use crate::config::{expand_env, wide_null, MonitorAccount};
use crate::json::{parse_json, Json};
use crate::sqlite;
use crate::win_shell::WM_AI_FINISHED;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, WAIT_FAILED, WAIT_OBJECT_0, WPARAM};
use windows::Win32::Storage::FileSystem::{
    FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
};
use windows::Win32::System::Threading::{WaitForMultipleObjects, INFINITE};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

const TAIL_BYTES: usize = 32 * 1024;
const HEAD_BYTES: usize = 32 * 1024;
const FRESH_SECS: i64 = 180;
const DEBOUNCE_MS: u64 = 350;
const MAX_WATCHES: usize = 64;

#[derive(Clone, Debug)]
pub struct AiFinishEvent {
    pub agent: String,
    pub title: String,
}

pub static PENDING_AI_NOTIFY: Mutex<Vec<AiFinishEvent>> = Mutex::new(Vec::new());
pub static NOTIFY_ENABLED: AtomicBool = AtomicBool::new(true);
static WATCHER_STARTED: AtomicBool = AtomicBool::new(false);

pub fn set_notify_enabled(on: bool) {
    NOTIFY_ENABLED.store(on, Ordering::SeqCst);
}

enum WatchKind {
    Antigravity {
        db: PathBuf,
        running: HashMap<String, bool>,
    },
    Jsonl {
        dir: PathBuf,
        provider: &'static str,
        max_depth: u32,
        /// file path -> `(last_size, last_done_ts)`
        files: HashMap<PathBuf, (u64, String)>,
    },
}

struct WatchTarget {
    label: String,
    watch_dir: PathBuf,
    recursive: bool,
    kind: WatchKind,
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn file_mtime_size(p: &Path) -> Option<(i64, u64)> {
    let m = std::fs::metadata(p).ok()?;
    let mt = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
    Some((mt, m.len()))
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

fn clean_title(raw: &str, fallback: &str) -> String {
    let flat = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return fallback.to_string();
    }
    let mut s: String = flat.chars().take(72).collect();
    if flat.chars().count() > 72 {
        s.push('…');
    }
    s
}

fn read_head(path: &Path, max_bytes: usize) -> String {
    let Ok(mut f) = File::open(path) else {
        return String::new();
    };
    let mut buf = vec![0u8; max_bytes];
    let Ok(n) = f.read(&mut buf) else {
        return String::new();
    };
    buf.truncate(n);
    String::from_utf8_lossy(&buf).into_owned()
}

fn read_tail(path: &Path, size: u64, max_bytes: usize) -> String {
    let Ok(mut f) = File::open(path) else {
        return String::new();
    };
    let start = size.saturating_sub(max_bytes as u64);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut buf = Vec::new();
    if f.read_to_end(&mut buf).is_err() {
        return String::new();
    }
    let s = String::from_utf8_lossy(&buf);
    if start > 0 {
        if let Some(pos) = s.find('\n') {
            return s[pos + 1..].to_string();
        }
    }
    s.into_owned()
}

fn walk_jsonl(dir: &Path, depth: u32, min_mtime: i64, skip_subagents: bool, out: &mut Vec<(PathBuf, i64, u64)>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        if ft.is_dir() {
            if depth > 0 && !(skip_subagents && name.eq_ignore_ascii_case("subagents")) {
                walk_jsonl(&e.path(), depth - 1, min_mtime, skip_subagents, out);
            }
        } else if name.ends_with(".jsonl") {
            let p = e.path();
            if let Some((mt, sz)) = file_mtime_size(&p) {
                if mt >= min_mtime {
                    out.push((p, mt, sz));
                }
            }
        }
    }
}

/// Returns `(latest_completion_ts, title_opt)` from the tail of one JSONL file.
fn inspect_jsonl_completion(path: &Path, size: u64, provider: &str) -> (String, Option<String>) {
    let tail = read_tail(path, size, TAIL_BYTES);
    let mut done_ts = String::new();
    let mut title: Option<String> = None;
    let mut cwd: Option<String> = None;

    for line in tail.lines().rev() {
        let t = line.trim();
        if !t.starts_with('{') {
            continue;
        }
        match provider {
            "claude" => {
                if done_ts.is_empty() && t.contains("\"end_turn\"") {
                    if let Some(o) = parse_json(t) {
                        if o.get("type").and_then(Json::as_str) == Some("assistant") {
                            if let Some(msg) = o.get("message") {
                                if msg.get("stop_reason").and_then(Json::as_str) == Some("end_turn") {
                                    if let Some(ts) = o.get("timestamp").and_then(Json::as_str) {
                                        done_ts = ts.to_string();
                                    }
                                }
                            }
                        }
                    }
                }
                if title.is_none() && (t.contains("\"customTitle\"") || t.contains("\"aiTitle\"") || t.contains("\"summary\"")) {
                    if let Some(o) = parse_json(t) {
                        for k in ["customTitle", "aiTitle", "summary"] {
                            if let Some(v) = o.get(k).and_then(Json::as_str).filter(|s| !s.trim().is_empty()) {
                                title = Some(v.to_string());
                                break;
                            }
                        }
                    }
                }
                if cwd.is_none() && t.contains("\"cwd\"") {
                    if let Some(o) = parse_json(t) {
                        if let Some(v) = o.get("cwd").and_then(Json::as_str).filter(|s| !s.trim().is_empty()) {
                            cwd = Some(basename_clean(v));
                        }
                    }
                }
            }
            "codex" => {
                if done_ts.is_empty() && t.contains("\"task_complete\"") {
                    if let Some(o) = parse_json(t) {
                        if o.get("type").and_then(Json::as_str) == Some("event_msg") {
                            if o.get("payload").and_then(|p| p.get("type")).and_then(Json::as_str) == Some("task_complete") {
                                if let Some(ts) = o.get("timestamp").and_then(Json::as_str) {
                                    done_ts = ts.to_string();
                                }
                            }
                        }
                    }
                }
            }
            "deepai" => {
                if done_ts.is_empty() && t.contains("\"stopReason\"") && t.contains("\"stop\"") {
                    if let Some(o) = parse_json(t) {
                        if o.get("type").and_then(Json::as_str) == Some("message") {
                            if let Some(msg) = o.get("message") {
                                if msg.get("role").and_then(Json::as_str) == Some("assistant")
                                    && msg.get("stopReason").and_then(Json::as_str) == Some("stop")
                                {
                                    if let Some(ts) = o.get("timestamp").and_then(Json::as_str) {
                                        done_ts = ts.to_string();
                                    }
                                }
                            }
                        }
                    }
                }
                if title.is_none() && t.contains("\"session_info\"") {
                    if let Some(o) = parse_json(t) {
                        if let Some(v) = o.get("name").and_then(Json::as_str).filter(|s| !s.trim().is_empty()) {
                            title = Some(v.to_string());
                        }
                    }
                }
            }
            _ => {}
        }
    }

    if title.is_none() && !done_ts.is_empty() {
        let head = read_head(path, HEAD_BYTES);
        for line in head.lines() {
            let t = line.trim();
            if !t.starts_with('{') {
                continue;
            }
            if provider == "claude" && (t.contains("\"customTitle\"") || t.contains("\"aiTitle\"")) {
                if let Some(o) = parse_json(t) {
                    if let Some(v) = o
                        .get("customTitle")
                        .or_else(|| o.get("aiTitle"))
                        .and_then(Json::as_str)
                        .filter(|s| !s.trim().is_empty())
                    {
                        title = Some(v.to_string());
                        break;
                    }
                }
            } else if provider == "deepai" && t.contains("\"session_info\"") {
                if let Some(o) = parse_json(t) {
                    if let Some(v) = o.get("name").and_then(Json::as_str).filter(|s| !s.trim().is_empty()) {
                        title = Some(v.to_string());
                        break;
                    }
                }
            }
            if cwd.is_none() && t.contains("\"cwd\"") {
                if let Some(o) = parse_json(t) {
                    let v = o
                        .get("cwd")
                        .or_else(|| o.get("payload").and_then(|p| p.get("cwd")))
                        .and_then(Json::as_str);
                    if let Some(c) = v.filter(|s| !s.trim().is_empty()) {
                        cwd = Some(basename_clean(c));
                    }
                }
            }
        }
    }

    (done_ts, title.or(cwd))
}

fn scan_target(target: &mut WatchTarget, seed: bool, now: i64, out: &mut Vec<AiFinishEvent>) {
    match &mut target.kind {
        WatchKind::Antigravity { db, running } => {
            if !db.is_file() {
                return;
            }
            let mut rows: Vec<(String, String, bool, i64)> = Vec::new();
            let ok = sqlite::query(
                db,
                "SELECT conversation_id, title, preview, status, not_fully_idle, step_count \
                 FROM conversation_summaries \
                 WHERE nesting_depth = 0 AND killed = 0 \
                 ORDER BY last_modified_time DESC LIMIT 16",
                |row| {
                    let cid = row.text(0);
                    if cid.is_empty() {
                        return;
                    }
                    let title = row.text(1);
                    let preview = row.text(2);
                    let status = row.text(3);
                    let not_idle = row.int(4);
                    let steps = row.int(5);
                    let is_run = status == "CASCADE_RUN_STATUS_RUNNING" || not_idle != 0;
                    let chosen = if !title.trim().is_empty() { title } else { preview };
                    rows.push((cid, chosen, is_run, steps));
                },
            );
            if !ok {
                return;
            }
            for (cid, raw_title, is_run, steps) in rows {
                let was_run = running.insert(cid, is_run).unwrap_or(false);
                if !seed && was_run && !is_run && steps > 2 {
                    out.push(AiFinishEvent {
                        agent: target.label.clone(),
                        title: clean_title(&raw_title, "Chat completed"),
                    });
                }
            }
        }
        WatchKind::Jsonl { dir, provider, max_depth, files } => {
            let min_mtime = if seed { now - 86_400 } else { now - 45 };
            let mut found = Vec::new();
            walk_jsonl(dir, *max_depth, min_mtime, *provider == "claude", &mut found);
            for (p, _mt, sz) in found {
                let prev = files.get(&p).cloned();
                if let Some((prev_sz, _)) = &prev {
                    if sz <= *prev_sz {
                        continue;
                    }
                }
                let (done_ts, title_opt) = inspect_jsonl_completion(&p, sz, provider);
                let prev_ts = prev.map(|x| x.1).unwrap_or_default();
                let is_fresh = parse_iso(&done_ts).is_some_and(|at| (now - at).abs() <= FRESH_SECS);
                if !seed && !done_ts.is_empty() && done_ts != prev_ts && is_fresh {
                    let fallback = match *provider {
                        "codex" => "Codex task completed",
                        "deepai" => "DeepAI chat completed",
                        _ => "Session completed",
                    };
                    let title = title_opt
                        .as_deref()
                        .map(|t| clean_title(t, fallback))
                        .unwrap_or_else(|| fallback.to_string());
                    out.push(AiFinishEvent {
                        agent: target.label.clone(),
                        title,
                    });
                }
                let store_ts = if done_ts.is_empty() { prev_ts } else { done_ts };
                files.insert(p, (sz, store_ts));
            }
        }
    }
}

pub fn start_ai_watcher(hwnd_raw: isize, accounts: Vec<MonitorAccount>) {
    if WATCHER_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = std::thread::spawn(move || {
        let mut targets = Vec::new();
        for acc in accounts {
            let root = PathBuf::from(expand_env(&acc.path));
            let target = match acc.kind.as_str() {
                "antigravity" => {
                    let ag_dir = root.join(".gemini").join("antigravity");
                    let db = ag_dir.join("conversation_summaries.db");
                    if ag_dir.is_dir() && db.is_file() {
                        Some(WatchTarget {
                            label: acc.label,
                            watch_dir: ag_dir,
                            recursive: false,
                            kind: WatchKind::Antigravity { db, running: HashMap::new() },
                        })
                    } else {
                        None
                    }
                }
                "claude" if root.is_dir() => Some(WatchTarget {
                    label: acc.label,
                    watch_dir: root.clone(),
                    recursive: true,
                    kind: WatchKind::Jsonl { dir: root, provider: "claude", max_depth: 1, files: HashMap::new() },
                }),
                "codex" if root.is_dir() => Some(WatchTarget {
                    label: acc.label,
                    watch_dir: root.clone(),
                    recursive: true,
                    kind: WatchKind::Jsonl { dir: root, provider: "codex", max_depth: 4, files: HashMap::new() },
                }),
                "deepai" if root.is_dir() => Some(WatchTarget {
                    label: acc.label,
                    watch_dir: root.clone(),
                    recursive: true,
                    kind: WatchKind::Jsonl { dir: root, provider: "deepai", max_depth: 2, files: HashMap::new() },
                }),
                _ => None,
            };
            if let Some(t) = target {
                if targets.len() < MAX_WATCHES {
                    targets.push(t);
                }
            }
        }
        if targets.is_empty() {
            return;
        }

        let now = now_secs();
        let mut dummy = Vec::new();
        for t in &mut targets {
            scan_target(t, true, now, &mut dummy);
        }

        let flags = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE;
        let mut handles: Vec<HANDLE> = Vec::with_capacity(targets.len());
        let mut live_targets: Vec<WatchTarget> = Vec::with_capacity(targets.len());
        for t in targets {
            let wpath = wide_null(&t.watch_dir.to_string_lossy());
            let h = unsafe { FindFirstChangeNotificationW(PCWSTR(wpath.as_ptr()), t.recursive, flags) };
            if let Ok(handle) = h {
                if !handle.is_invalid() {
                    handles.push(handle);
                    live_targets.push(t);
                }
            }
        }
        if handles.is_empty() {
            return;
        }

        let mut last_sent: HashMap<(String, String), i64> = HashMap::new();
        loop {
            let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
            if wait == WAIT_FAILED {
                break;
            }
            let base = WAIT_OBJECT_0.0;
            let idx = (wait.0.saturating_sub(base)) as usize;
            if idx >= handles.len() {
                break;
            }

            let mut fired = vec![false; handles.len()];
            fired[idx] = true;
            unsafe {
                let _ = FindNextChangeNotification(handles[idx]);
            }
            std::thread::sleep(Duration::from_millis(DEBOUNCE_MS));

            // Drain any additional targets that signaled during debounce.
            for (i, &h) in handles.iter().enumerate() {
                if unsafe { WaitForMultipleObjects(&[h], false, 0) } == WAIT_OBJECT_0 {
                    fired[i] = true;
                    unsafe {
                        let _ = FindNextChangeNotification(h);
                    }
                }
            }

            let now = now_secs();
            let enabled = NOTIFY_ENABLED.load(Ordering::SeqCst);
            let mut events = Vec::new();
            for (i, t) in live_targets.iter_mut().enumerate() {
                if fired[i] {
                    // Keep baseline state updated even when muted so re-enabling doesn't replay old chats.
                    let mut found = Vec::new();
                    scan_target(t, !enabled, now, &mut found);
                    for ev in found {
                        let key = (ev.agent.clone(), ev.title.clone());
                        let prev = last_sent.get(&key).copied().unwrap_or(0);
                        if now - prev >= 10 {
                            last_sent.insert(key, now);
                            events.push(ev);
                        }
                    }
                }
            }
            if !events.is_empty() {
                if let Ok(mut q) = PENDING_AI_NOTIFY.lock() {
                    q.extend(events);
                }
                unsafe {
                    let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_AI_FINISHED, WPARAM(0), LPARAM(0));
                }
            }
            if last_sent.len() > 128 {
                last_sent.retain(|_, ts| now - *ts < 300);
            }
        }

        for h in handles {
            unsafe {
                let _ = FindCloseChangeNotification(h);
            }
        }
    });
}
