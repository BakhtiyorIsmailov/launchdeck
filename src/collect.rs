//! Native usage and limit collector. Reads local tool logs and asks the official CLIs for limits.
//! Never reads credentials, cookies or prompt text; checks Claude, Codex, and Antigravity in parallel (0 model tokens).
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::config::{atomic_write, expand_env, MonitorAccount, MonitorConfig};
use crate::json::{parse_json, Json};
use crate::sessions::collect_today_sessions;
use crate::sqlite;
use crate::usage::{civil_from_days, days_from_civil, AccountUsage, AgentSession, UsageSnapshot, WindowUsage};

const HOUR: i64 = 3_600;
const DAY: i64 = 86_400;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CACHE_FILE: &str = "usage-cache.tsv";
const CACHE_BACKUP_FILE: &str = "usage-cache.tsv.bak";
const FILES_CACHE_FILE: &str = "usage-files.tsv";

/// Which limits to ask the CLIs for. Local logs are read every time.
#[derive(Clone, Debug, PartialEq)]
pub enum Check {
    /// Panel opened: only Claude, and only if its reading is older than five minutes.
    Passive,
    All,
    One(String),
}

fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// `2026-12-20T12:02:19.000Z` or with a `+05:00` offset, to epoch seconds.
pub fn parse_iso(s: &str) -> Option<i64> {
    let num = |from: usize, to: usize| s.get(from..to)?.parse::<i64>().ok();
    let mut at = days_from_civil(num(0, 4)?, num(5, 7)?, num(8, 10)?) * DAY
        + num(11, 13)? * HOUR
        + num(14, 16)? * 60
        + num(17, 19)?;
    let tail = s.get(19..)?;
    if let Some(p) = tail.rfind(['+', '-']) {
        let z = &tail[p..];
        let off = z.get(1..3)?.parse::<i64>().ok()? * HOUR + z.get(4..6)?.parse::<i64>().ok()? * 60;
        at += if z.starts_with('+') { -off } else { off };
    }
    Some(at)
}

fn expand(path: &str) -> PathBuf {
    PathBuf::from(expand_env(path))
}

fn num(v: Option<&Json>) -> f64 {
    v.and_then(Json::as_f64).filter(|n| n.is_finite() && *n > 0.0).unwrap_or(0.0)
}

/// First of several field names that holds a number.
fn first(obj: &Json, keys: &[&str]) -> f64 {
    keys.iter().find_map(|k| obj.get(k).and_then(Json::as_f64)).filter(|n| *n > 0.0).unwrap_or(0.0)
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

fn list<'a>(v: &'a Json, key: &str) -> &'a [Json] {
    v.get(key).and_then(Json::as_array).unwrap_or(&[])
}

/// Epoch seconds from either an ISO string or a number in seconds or milliseconds.
fn stamp(v: Option<&Json>) -> Option<i64> {
    let v = v?;
    match (v.as_f64(), v.as_str()) {
        (Some(n), _) => Some(if n > 1e12 { (n / 1000.0) as i64 } else { n as i64 }),
        (_, Some(s)) => parse_iso(s),
        _ => None,
    }
}

/// Token counts per UTC hour.
#[derive(Default)]
struct Tally {
    /// hour start -> (all tokens, input + output)
    hours: HashMap<i64, (f64, f64)>,
    latest: i64,
}

impl Tally {
    fn add(&mut self, at: i64, input: f64, output: f64, cached: f64, total: f64) {
        let total = total.max(input + output + cached);
        if total <= 0.0 || at <= 0 {
            return;
        }
        let slot = self.hours.entry(at - at.rem_euclid(HOUR)).or_default();
        slot.0 += total;
        slot.1 += input + output;
        self.latest = self.latest.max(at);
    }

    fn merge(&mut self, other: &Tally) {
        for (&h, &(tot, act)) in &other.hours {
            let slot = self.hours.entry(h).or_default();
            slot.0 += tot;
            slot.1 += act;
        }
        self.latest = self.latest.max(other.latest);
    }

    /// Tokens used since `start`; an hour that straddles the start counts in proportion.
    fn since(&self, start: i64, now: i64) -> (f64, f64) {
        let mut sum = (0.0, 0.0);
        for (&h, &(total, active)) in &self.hours {
            let end = if h <= now && now < h + HOUR { now } else { h + HOUR };
            let overlap = now.min(end) - start.max(h);
            if overlap <= 0 {
                continue;
            }
            let ratio = if h >= start && end <= now {
                1.0
            } else {
                (overlap as f64 / (end - h).max(1) as f64).min(1.0)
            };
            sum.0 += total * ratio;
            sum.1 += active * ratio;
        }
        (sum.0.round(), sum.1.round())
    }
}

/// One limit window of one model pool.
struct Reading {
    account: String,
    weekly: bool,
    pool: String,
    used: f64,
    reset: i64,
    captured: i64,
}

fn parse_cache_body(body: &str) -> Vec<Reading> {
    body.lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split('\t').collect();
            Some(Reading {
                account: f.first()?.to_string(),
                weekly: *f.get(1)? == "7d",
                pool: f.get(2)?.to_string(),
                used: f.get(3)?.parse().ok()?,
                reset: f.get(4)?.parse().ok()?,
                captured: f.get(5)?.parse().ok()?,
            })
        })
        .collect()
}

fn load_cache(dir: &Path) -> Vec<Reading> {
    let primary = dir.join(CACHE_FILE);
    for attempt in 0..3 {
        if let Ok(body) = std::fs::read_to_string(&primary) {
            let rows = parse_cache_body(&body);
            if !rows.is_empty() {
                return rows;
            }
        }
        if attempt < 2 && primary.exists() {
            std::thread::sleep(Duration::from_millis(40));
        }
    }
    // Recover from backup if primary was temporarily unreadable or empty.
    if let Ok(body) = std::fs::read_to_string(dir.join(CACHE_BACKUP_FILE)) {
        return parse_cache_body(&body);
    }
    Vec::new()
}

fn save_cache(dir: &Path, readings: &[Reading]) {
    if readings.is_empty() {
        return;
    }
    let body: String = readings
        .iter()
        .map(|r| {
            let win = if r.weekly { "7d" } else { "5h" };
            format!("{}\t{}\t{}\t{}\t{}\t{}\n", r.account, win, r.pool, r.used, r.reset, r.captured)
        })
        .collect();
    let bytes = body.as_bytes();
    if atomic_write(&dir.join(CACHE_FILE), bytes).is_ok() {
        let _ = atomic_write(&dir.join(CACHE_BACKUP_FILE), bytes);
    }
}

// --- Incremental per-file token tally cache ---

#[derive(Clone, Default)]
struct CachedFile {
    mtime: i64,
    size: u64,
    latest: i64,
    /// `(hour_start, total_tokens, active_tokens)`
    hours: Vec<(i64, f64, f64)>,
    /// Codex only: `(weekly, used_pct, reset_at, captured_at)`
    codex_limits: Vec<(bool, f64, i64, i64)>,
}

fn file_sig(path: &Path) -> Option<(i64, u64)> {
    let m = std::fs::metadata(path).ok()?;
    let mtime = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
    Some((mtime, m.len()))
}

fn opencode_sig(db: &Path) -> Option<(i64, u64)> {
    let (mt, sz) = file_sig(db)?;
    let name = db.file_name()?.to_string_lossy();
    let mut max_mt = mt;
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |v: u64| {
        for b in v.to_le_bytes() {
            hash ^= b as u64;
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    };
    mix(mt as u64);
    mix(sz);
    for suffix in ["-wal", "-shm"] {
        let side = db.with_file_name(format!("{name}{suffix}"));
        if let Some((smt, ssz)) = file_sig(&side) {
            max_mt = max_mt.max(smt);
            mix(smt as u64);
            mix(ssz);
        }
    }
    Some((max_mt, hash))
}

fn load_file_cache(dir: &Path) -> HashMap<String, CachedFile> {
    let mut map = HashMap::new();
    let Ok(body) = std::fs::read_to_string(dir.join(FILES_CACHE_FILE)) else {
        return map;
    };
    for line in body.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 6 {
            continue;
        }
        let Ok(mtime) = f[1].parse::<i64>() else { continue };
        let Ok(size) = f[2].parse::<u64>() else { continue };
        let Ok(latest) = f[3].parse::<i64>() else { continue };
        let mut hours = Vec::new();
        if !f[4].is_empty() {
            for part in f[4].split(',') {
                let mut it = part.split(':');
                if let (Some(h), Some(t), Some(a)) = (it.next(), it.next(), it.next()) {
                    if let (Ok(h), Ok(t), Ok(a)) = (h.parse::<i64>(), t.parse::<f64>(), a.parse::<f64>()) {
                        hours.push((h, t, a));
                    }
                }
            }
        }
        let mut codex_limits = Vec::new();
        if !f[5].is_empty() {
            for part in f[5].split(',') {
                let mut it = part.split(':');
                if let (Some(w), Some(u), Some(r), Some(c)) = (it.next(), it.next(), it.next(), it.next()) {
                    if let (Ok(u), Ok(r), Ok(c)) = (u.parse::<f64>(), r.parse::<i64>(), c.parse::<i64>()) {
                        codex_limits.push((w == "7d", u, r, c));
                    }
                }
            }
        }
        map.insert(f[0].to_string(), CachedFile { mtime, size, latest, hours, codex_limits });
    }
    map
}

fn save_file_cache(dir: &Path, cache: &HashMap<String, CachedFile>) {
    let mut body = String::with_capacity(cache.len() * 96);
    for (key, cf) in cache {
        if key.contains('\t') || key.contains('\n') || key.contains('\r') {
            continue;
        }
        body.push_str(key);
        body.push('\t');
        body.push_str(&cf.mtime.to_string());
        body.push('\t');
        body.push_str(&cf.size.to_string());
        body.push('\t');
        body.push_str(&cf.latest.to_string());
        body.push('\t');
        for (i, (h, t, a)) in cf.hours.iter().enumerate() {
            if i > 0 {
                body.push(',');
            }
            body.push_str(&format!("{h}:{t:.0}:{a:.0}"));
        }
        body.push('\t');
        for (i, (w, u, r, c)) in cf.codex_limits.iter().enumerate() {
            if i > 0 {
                body.push(',');
            }
            body.push_str(&format!("{}:{u}:{r}:{c}", if *w { "7d" } else { "5h" }));
        }
        body.push('\n');
    }
    let _ = atomic_write(&dir.join(FILES_CACHE_FILE), body.as_bytes());
}

fn cached_to_tally(cf: &CachedFile, into: &mut Tally) {
    for &(h, tot, act) in &cf.hours {
        let slot = into.hours.entry(h).or_default();
        slot.0 += tot;
        slot.1 += act;
    }
    into.latest = into.latest.max(cf.latest);
}

fn tally_to_cached(mtime: i64, size: u64, t: &Tally, codex_limits: Vec<(bool, f64, i64, i64)>) -> CachedFile {
    let mut hours: Vec<(i64, f64, f64)> = t
        .hours
        .iter()
        .map(|(&h, &(tot, act))| (h, tot, act))
        .collect();
    hours.sort_unstable_by_key(|x| x.0);
    CachedFile { mtime, size, latest: t.latest, hours, codex_limits }
}

/// Fast boot-time snapshot from `usage-cache.tsv` alone (< 1 ms, zero log scan, zero CLI spawn).
pub fn load_cached_snapshot(cfg: &MonitorConfig, dir: &Path) -> Option<UsageSnapshot> {
    let readings = load_cache(dir);
    if readings.is_empty() {
        return None;
    }
    let accounts: Vec<&MonitorAccount> = cfg.accounts.iter().filter(|a| installed(a)).collect();
    let scanned: Vec<Scanned> = accounts
        .iter()
        .map(|a| Scanned {
            label: a.label.clone(),
            kind: a.kind.clone(),
            short_label: a.short.clone(),
            match_items: a.match_items.clone(),
            tally: Tally::default(),
        })
        .collect();
    let mut snap = snapshot(cfg, &scanned, &readings, &[], "");
    snap.from_cache_only = true;
    Some(snap)
}

// --- Official CLI checks ---

fn drain(pipe: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = pipe {
            let _ = p.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    })
}

fn run_capture(mut cmd: Command, timeout: Duration) -> Result<(String, String), String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("could not start: {e}"))?;
    let out = drain(child.stdout.take());
    let err = drain(child.stderr.take());
    let deadline = Instant::now() + timeout;
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err("timed out".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok((out.join().unwrap_or_default(), err.join().unwrap_or_default()))
}

/// `Dec 25, 10pm`, `Jan 1, 2027, 10pm`, or `12:30am`, local to `offset` seconds east of UTC.
fn parse_claude_reset(s: &str, offset: i64, now: i64) -> Option<i64> {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let s = s.trim().replace(" at ", ", ");
    let (date, clock) = match s.rsplit_once(", ") {
        Some((d, c)) => (Some(d), c),
        None => (None, s.as_str()),
    };
    let is_24h = !clock.ends_with("am") && !clock.ends_with("pm");
    let pm = clock.ends_with("pm");
    let clock = clock.strip_suffix("am").or_else(|| clock.strip_suffix("pm")).unwrap_or(clock);
    let (h, m) = clock.split_once(':').unwrap_or((clock, "0"));
    let hour = h.parse::<i64>().ok()?;
    let hour24 = if is_24h {
        if (0..=23).contains(&hour) { hour } else { return None }
    } else {
        hour % 12 + if pm { 12 } else { 0 }
    };
    let secs = hour24 * HOUR + m.parse::<i64>().ok()? * 60;
    let local = now + offset;
    let today = local.div_euclid(DAY);
    let wall = match date {
        Some(d) => {
            // Handles both `"Dec 25"` and year-qualified `"Jan 1, 2027"`.
            let (md, explicit_year) = match d.split_once(", ") {
                Some((left, y)) => (left.trim(), y.trim().parse::<i64>().ok()),
                None => (d.trim(), None),
            };
            let (mon, day) = md.split_once(' ')?;
            let month = MONTHS.iter().position(|x| mon.starts_with(x))? as i64 + 1;
            let day: i64 = day.trim_end_matches(',').parse().ok()?;
            if let Some(year) = explicit_year {
                days_from_civil(year, month, day) * DAY + secs
            } else {
                let year = civil_from_days(today).0;
                let at = days_from_civil(year, month, day) * DAY + secs;
                if at + 180 * DAY < local {
                    days_from_civil(year + 1, month, day) * DAY + secs
                } else {
                    at
                }
            }
        }
        None => {
            let at = today * DAY + secs;
            if at <= local {
                at + DAY
            } else {
                at
            }
        }
    };
    Some(wall - offset)
}

/// Claude Code answers `/usage` itself, so this spends no model tokens.
fn check_claude(account: &str, offset: i64) -> Result<Vec<Reading>, String> {
    let local = expand("%USERPROFILE%\\.local\\bin\\claude.exe");
    let exe = if local.is_file() { local } else { PathBuf::from("claude") };
    // Run `claude.exe` directly with CREATE_NO_WINDOW so piped stdout stays intact.
    let mut cmd = Command::new(&exe);
    cmd.args(["-p", "/usage", "--strict-mcp-config", "--no-session-persistence", "--setting-sources", ""])
        .current_dir(std::env::temp_dir())
        .env_remove("SSH_CONNECTION");
    for (key, _) in std::env::vars_os() {
        let k = key.to_string_lossy().to_ascii_uppercase();
        if (k.starts_with("CLAUDE") || k.starts_with("ANTHROPIC")) && k != "CLAUDE_CONFIG_DIR" {
            cmd.env_remove(&key);
        }
    }
    let (raw_out, raw_err) = run_capture(cmd, Duration::from_secs(45))?;
    let out = strip_ansi(&raw_out);
    let now = now_secs();
    let mut found = Vec::new();
    // Match by substring because `claude -p /usage` may omit newlines between sections.
    for (weekly, marker) in [
        (false, "Current session: "),
        (true, "Current week (all models): "),
    ] {
        let Some(pos) = out.find(marker) else {
            continue;
        };
        let rest = &out[pos + marker.len()..];
        // Bound `rest` to this section so 5H never borrows 7D's "resets ..." timestamp.
        let rest = rest.split('\n').next().unwrap_or(rest);
        let rest = if !weekly {
            rest.split("Current week").next().unwrap_or(rest)
        } else {
            rest.split("What's contributing").next().unwrap_or(rest)
        };
        let Some(used) = rest.split_once("% used").and_then(|(n, _)| n.trim().parse::<f64>().ok()) else {
            continue;
        };
        let reset = rest
            .split_once("resets ")
            .and_then(|(_, r)| r.split_once(" ("))
            .and_then(|(r, _)| parse_claude_reset(r, offset, now))
            .unwrap_or(0);
        found.push(Reading { account: account.into(), weekly, pool: String::new(), used, reset, captured: now });
    }
    if found.is_empty() {
        let err_clean = strip_ansi(&raw_err);
        let snippet: String = err_clean.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(72).collect();
        if snippet.is_empty() {
            Err("no limits reported (is Claude Code signed in?)".into())
        } else {
            Err(format!("claude error: {snippet}"))
        }
    } else {
        Ok(found)
    }
}

fn groups_of(root: &Json) -> Option<&[Json]> {
    path_of(root, &["command", "data", "groups"])
        .or_else(|| path_of(root, &["data", "groups"]))
        .or_else(|| root.get("groups"))
        .and_then(Json::as_array)
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1B {
            i += 1;
            if i < bytes.len() && bytes[i] == b'[' {
                i += 1;
                while i < bytes.len() && !(0x40..=0x7E).contains(&bytes[i]) {
                    i += 1;
                }
                i += 1;
            } else if i < bytes.len() && bytes[i] == b']' {
                i += 1;
                while i < bytes.len() && bytes[i] != 0x07 {
                    if bytes[i] == 0x1B && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == 0x07 {
                    i += 1;
                }
            }
            continue;
        }
        if let Some(ch) = s[i..].chars().next() {
            if !ch.is_control() || ch == ' ' || ch == '\n' {
                out.push(ch);
            }
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn check_agy(acc: &MonitorAccount) -> Result<Vec<Reading>, String> {
    let exe = if acc.cli.is_empty() {
        expand("%LOCALAPPDATA%\\agy\\bin\\agy.exe")
    } else {
        expand(&acc.cli)
    };
    let home = expand(&acc.path);
    if !home.is_dir() {
        return Err("profile folder is missing".into());
    }
    // Invoke `agy.exe` directly with CREATE_NO_WINDOW so piped stdout stays intact in GUI parents.
    let mut cmd = Command::new(&exe);
    cmd.args(["usage", "--json"]);
    let h = home.to_string_lossy().into_owned();
    let drive = if h.len() >= 2 && h.is_char_boundary(2) && h.as_bytes()[1] == b':' {
        (&h[..2], &h[2..])
    } else {
        ("C:", h.as_str())
    };
    cmd.env("USERPROFILE", &home)
        .env("HOME", &home)
        .env("HOMEDRIVE", drive.0)
        .env("HOMEPATH", drive.1)
        .env("LOCALAPPDATA", home.join("AppData\\Local"))
        .env("APPDATA", home.join("AppData\\Roaming"));
    let real_home = std::env::var("USERPROFILE").unwrap_or_default();
    if !home.to_string_lossy().eq_ignore_ascii_case(&real_home) {
        // Isolated profile: keeps this profile's login in its own folder.
        cmd.env("SSH_CONNECTION", "1");
    } else {
        // Main profile: never inherit SSH_CONNECTION from a parent IDE or shell.
        cmd.env_remove("SSH_CONNECTION");
    }
    let (out, err) = run_capture(cmd, Duration::from_secs(45))?;
    // Extract `{...}` defensively in case a CLI prepends/appends VT or banner lines.
    let clean_json = out
        .find('{')
        .zip(out.rfind('}'))
        .filter(|(a, b)| b > a)
        .map(|(a, b)| &out[a..=b]);
    let parsed = clean_json
        .and_then(parse_json)
        .filter(|j| groups_of(j).is_some())
        .or_else(|| parse_json(out.trim()).filter(|j| groups_of(j).is_some()))
        .or_else(|| {
            out.lines().rev().find_map(|l| {
                let s = l.find('{').zip(l.rfind('}')).filter(|(a, b)| b > a).map(|(a, b)| &l[a..=b])?;
                parse_json(s).filter(|j| groups_of(j).is_some())
            })
        });
    let Some(root) = parsed else {
        let all = strip_ansi(&format!("{out} {err}"));
        let low = all.to_ascii_lowercase();
        return Err(if low.contains("please sign in") {
            "not signed in (use its agy Account tile)".into()
        } else {
            let snippet: String = all.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(72).collect();
            if snippet.is_empty() {
                "agy returned no usage data".into()
            } else {
                format!("agy error: {snippet}")
            }
        });
    };
    let now = now_secs();
    let mut found = Vec::new();
    for group in groups_of(&root).unwrap_or(&[]) {
        let name = ["name", "label", "id"].iter().map(|k| text(group, k)).find(|s| !s.is_empty()).unwrap_or("");
        let pool = if name.to_ascii_lowercase().contains("gemini") { "G" } else { "C" };
        for b in list(group, "buckets") {
            let status_low = text(b, "status").to_ascii_lowercase();
            let desc_low = text(b, "description").to_ascii_lowercase();
            if matches!(b.get("disabled"), Some(Json::Bool(true)))
                || status_low == "disabled"
                || desc_low.contains("disabled")
            {
                continue;
            }
            let Some(left) = b
                .get("remaining_fraction")
                .or_else(|| b.get("remainingFraction"))
                .and_then(Json::as_f64)
                .filter(|f| (0.0..=1.0).contains(f))
            else {
                continue;
            };
            let reset = stamp(b.get("reset_time").or_else(|| b.get("resetTime"))).unwrap_or(0);
            if reset != 0 && reset <= now {
                continue;
            }
            let id = format!("{} {}", text(b, "id"), text(b, "name")).to_ascii_lowercase();
            let weekly = id.contains("week") || id.contains("7d") || reset - now > 12 * HOUR;
            let used = ((100.0 - left * 100.0) * 10.0).round() / 10.0;
            // Disabled 5H buckets come back with no reset time and 0% used; skip them so they never look "100% left".
            if !weekly && reset == 0 && used == 0.0 {
                continue;
            }
            found.push(Reading { account: acc.label.clone(), weekly, pool: pool.into(), used, reset, captured: now });
        }
    }
    if found.is_empty() {
        Err("no quota buckets reported".into())
    } else {
        Ok(found)
    }
}

fn find_codex_exe(acc: &MonitorAccount) -> Option<PathBuf> {
    if !acc.cli.trim().is_empty() {
        let p = expand(&acc.cli);
        if p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
            return Some(p);
        }
    }
    let rels = [
        "node_modules\\@openai\\codex\\node_modules\\@openai\\codex-win32-x64\\vendor\\x86_64-pc-windows-msvc\\bin\\codex.exe",
        "node_modules\\@openai\\codex\\node_modules\\@openai\\codex-win32-arm64\\vendor\\aarch64-pc-windows-msvc\\bin\\codex.exe",
        "node_modules\\@openai\\codex\\vendor\\x86_64-pc-windows-msvc\\bin\\codex.exe",
        "node_modules\\@openai\\codex\\vendor\\aarch64-pc-windows-msvc\\bin\\codex.exe",
    ];
    let mut roots = vec![expand("%APPDATA%\\npm")];
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let exe = dir.join("codex.exe");
            if exe.is_file() {
                return Some(exe);
            }
            if dir.join("codex.cmd").is_file() || dir.join("codex.CMD").is_file() {
                roots.push(dir);
            }
        }
    }
    for root in roots {
        for rel in rels {
            let cand = root.join(rel);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

fn codex_home_for(acc: &MonitorAccount) -> Option<PathBuf> {
    let p = expand(&acc.path);
    if p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("sessions")) {
        p.parent().filter(|d| d.is_dir()).map(Path::to_path_buf)
    } else if p.is_dir() {
        Some(p)
    } else {
        None
    }
}

fn parse_codex_rate_limits(resp: &Json, account: &str, now: i64) -> Result<Vec<Reading>, String> {
    if let Some(err) = resp.get("error") {
        let msg = text(err, "message");
        return Err(if msg.is_empty() {
            "codex rpc error".into()
        } else {
            msg.chars().take(72).collect()
        });
    }
    let Some(res) = resp.get("result") else {
        return Err("missing rate limit result".into());
    };
    let Some(rl) = res
        .get("rateLimits")
        .or_else(|| path_of(res, &["rateLimitsByLimitId", "codex"]))
    else {
        return Err("no codex rate limits reported".into());
    };
    let mut found = Vec::new();
    for (key, default_weekly) in [("primary", false), ("secondary", true)] {
        let Some(b) = rl.get(key) else { continue };
        let Some(used) = b
            .get("usedPercent")
            .or_else(|| b.get("used_percent"))
            .and_then(Json::as_f64)
            .filter(|v| v.is_finite() && (0.0..=100.0).contains(v))
        else {
            continue;
        };
        let dur_mins = b
            .get("windowDurationMins")
            .or_else(|| b.get("window_minutes"))
            .and_then(Json::as_f64)
            .unwrap_or(if default_weekly { 10_080.0 } else { 300.0 });
        let weekly = dur_mins > 720.0;
        let reset = stamp(b.get("resetsAt").or_else(|| b.get("resets_at"))).unwrap_or(0);
        found.push(Reading {
            account: account.into(),
            weekly,
            pool: String::new(),
            used,
            reset,
            captured: now,
        });
    }
    if found.is_empty() {
        Err("codex returned empty rate limits".into())
    } else {
        Ok(found)
    }
}

/// Asks Codex's official local app-server for `account/rateLimits/read` (0 model tokens, no credentials read).
fn check_codex(acc: &MonitorAccount) -> Result<Vec<Reading>, String> {
    let Some(exe) = find_codex_exe(acc) else {
        return Err("codex CLI executable not found".into());
    };
    let mut cmd = Command::new(&exe);
    cmd.args(["app-server", "--stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);
    if let Some(home) = codex_home_for(acc) {
        cmd.env("CODEX_HOME", home);
    }
    let mut child = cmd.spawn().map_err(|e| format!("could not start codex: {e}"))?;
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("codex stdio unavailable".into());
    };
    let err_handle = drain(child.stderr.take());
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let deadline = Instant::now() + Duration::from_secs(15);
    let result = (|| -> Result<Vec<Reading>, String> {
        let init_msg = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"clientInfo\":{\"name\":\"launchdeck\",\"version\":\"1.2.0\"},\"capabilities\":null}}\n";
        stdin.write_all(init_msg.as_bytes()).map_err(|e| format!("codex write failed: {e}"))?;
        stdin.flush().map_err(|e| format!("codex flush failed: {e}"))?;

        let wait_id = |target_id: f64| -> Result<Json, String> {
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err("timed out".into());
                }
                let line = rx.recv_timeout(left).map_err(|_| "codex closed before replying".to_string())?;
                if let Some(obj) = parse_json(&line) {
                    if obj.get("id").and_then(Json::as_f64) == Some(target_id) {
                        return Ok(obj);
                    }
                }
            }
        };

        let init_resp = wait_id(1.0)?;
        if let Some(err) = init_resp.get("error") {
            let msg = text(err, "message");
            return Err(if msg.is_empty() { "codex init error".into() } else { msg.chars().take(72).collect() });
        }
        let req = "{\"jsonrpc\":\"2.0\",\"method\":\"initialized\",\"params\":{}}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"account/rateLimits/read\",\"params\":null}\n";
        stdin.write_all(req.as_bytes()).map_err(|e| format!("codex write failed: {e}"))?;
        stdin.flush().map_err(|e| format!("codex flush failed: {e}"))?;

        let resp = wait_id(2.0)?;
        parse_codex_rate_limits(&resp, &acc.label, now_secs())
    })();

    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    let _stderr = err_handle.join().unwrap_or_default();
    result.map_err(|e| {
        if e == "codex closed before replying" {
            let clean = strip_ansi(&_stderr);
            let snippet: String = clean.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(72).collect();
            if snippet.is_empty() { e } else { format!("codex error: {snippet}") }
        } else {
            e
        }
    })
}

// --- Local logs ---

/// Files under `dir` that match `want` and changed after `since`.
fn walk(dir: &Path, depth: u32, since: i64, want: &dyn Fn(&str) -> bool, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            if depth > 0 {
                walk(&e.path(), depth - 1, since, want, out);
            }
        } else if want(&e.file_name().to_string_lossy()) {
            let changed = e
                .metadata()
                .ok()
                .filter(|m| m.len() <= 64 << 20)
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok());
            if changed.is_some_and(|d| d.as_secs() as i64 >= since) {
                out.push(e.path());
            }
        }
    }
}

/// Parses each line that contains one of `needles`.
fn each_line(file: &Path, needles: &[&str], mut visit: impl FnMut(&Json)) {
    let Ok(f) = std::fs::File::open(file) else { return };
    for chunk in BufReader::new(f).split(b'\n').map_while(Result::ok) {
        if chunk.len() > 512 << 10 {
            continue;
        }
        let line = String::from_utf8_lossy(&chunk);
        if needles.iter().any(|n| line.contains(n)) {
            if let Some(json) = parse_json(&line) {
                visit(&json);
            }
        }
    }
}

fn read_json(file: &Path) -> Option<Json> {
    parse_json(&std::fs::read_to_string(file).ok()?)
}

/// Claude Code and DeepAI Code keep a `usage` object on each reply.
fn read_usage_logs_cached(
    root: &Path,
    kind: &str,
    since: i64,
    t: &mut Tally,
    cache: &mut HashMap<String, CachedFile>,
    seen_keys: &mut HashSet<String>,
    dirty: &mut bool,
) {
    let mut files = Vec::new();
    walk(root, 5, since, &|n| n.ends_with(".jsonl"), &mut files);
    for file in files {
        let key = format!("{kind}|{}", file.to_string_lossy());
        seen_keys.insert(key.clone());
        let Some((mtime, size)) = file_sig(&file) else { continue };
        if let Some(cf) = cache.get(&key) {
            if cf.mtime == mtime && cf.size == size {
                cached_to_tally(cf, t);
                continue;
            }
        }
        let mut local = Tally::default();
        let mut seen = HashSet::new();
        each_line(&file, &["\"usage\""], |o| {
            let Some(u) = path_of(o, &["message", "usage"]).or_else(|| o.get("usage")) else { return };
            let message = o.get("message");
            let id = message
                .map(|m| [text(m, "id"), text(m, "responseId")])
                .into_iter()
                .flatten()
                .chain([text(o, "uuid"), text(o, "id")])
                .find(|s| !s.is_empty());
            if let Some(id) = id {
                if !seen.insert(id.to_string()) {
                    return;
                }
            }
            let Some(at) = stamp(o.get("timestamp").or_else(|| message.and_then(|m| m.get("timestamp")))) else {
                return;
            };
            if at < since {
                return;
            }
            let input = first(u, &["input_tokens", "prompt_tokens", "input"])
                + first(u, &["cache_creation_input_tokens", "cacheWrite"]);
            let output = first(u, &["output_tokens", "completion_tokens", "output"]);
            let cached = first(u, &["cache_read_input_tokens", "cached_tokens", "cacheRead"]);
            local.add(at, input, output, cached, first(u, &["totalTokens"]));
        });
        t.merge(&local);
        cache.insert(key, tally_to_cached(mtime, size, &local, Vec::new()));
        *dirty = true;
    }
}

/// Codex rollouts carry both token counts and the provider's own rate limits.
fn read_codex_cached(
    root: &Path,
    account: &str,
    since: i64,
    t: &mut Tally,
    cache: &mut HashMap<String, CachedFile>,
    seen_keys: &mut HashSet<String>,
    dirty: &mut bool,
) -> Vec<Reading> {
    let mut files = Vec::new();
    walk(root, 5, since, &|n| n.ends_with(".jsonl"), &mut files);
    // Always re-read the newest Codex session file because Windows NTFS can cache mtime/size on open files.
    let newest_file = files
        .iter()
        .filter_map(|p| file_sig(p).map(|(m, _)| (m, p.clone())))
        .max_by_key(|x| x.0)
        .map(|x| x.1);
    let mut latest: (i64, Vec<Reading>) = (0, Vec::new());
    for file in files {
        let key = format!("codex|{}", file.to_string_lossy());
        seen_keys.insert(key.clone());
        let Some((mtime, size)) = file_sig(&file) else { continue };
        let is_newest = newest_file.as_ref() == Some(&file);
        if !is_newest {
            if let Some(cf) = cache.get(&key) {
                if cf.mtime == mtime && cf.size == size {
                    cached_to_tally(cf, t);
                    if let Some(max_cap) = cf.codex_limits.iter().map(|x| x.3).max() {
                        if max_cap >= latest.0 {
                            latest = (
                                max_cap,
                                cf.codex_limits
                                    .iter()
                                    .map(|&(weekly, used, reset, captured)| Reading {
                                        account: account.into(),
                                        weekly,
                                        pool: String::new(),
                                        used,
                                        reset,
                                        captured,
                                    })
                                    .collect(),
                            );
                        }
                    }
                    continue;
                }
            }
        }
        let mut local = Tally::default();
        let mut file_latest: (i64, Vec<(bool, f64, i64, i64)>) = (0, Vec::new());
        let mut previous = 0.0;
        each_line(&file, &["\"token_count\""], |o| {
            let Some(p) = o.get("payload") else { return };
            if text(o, "type") != "event_msg" || text(p, "type") != "token_count" {
                return;
            }
            let Some(at) = stamp(o.get("timestamp")).filter(|at| *at >= since) else { return };
            let cumulative = num(path_of(p, &["info", "total_token_usage", "total_tokens"]));
            if let Some(u) = path_of(p, &["info", "last_token_usage"]) {
                // The same running total means the event was repeated.
                if cumulative <= 0.0 || cumulative != previous {
                    let input = num(u.get("input_tokens"));
                    let cached = num(u.get("cached_input_tokens")).min(input);
                    let total = (input + num(u.get("output_tokens"))).max(num(u.get("total_tokens")));
                    local.add(at, input - cached, (total - input).max(0.0), cached, total);
                }
                if cumulative > 0.0 {
                    previous = cumulative;
                }
            }
            let Some(limits) = p.get("rate_limits").filter(|_| at >= file_latest.0) else { return };
            let found: Vec<(bool, f64, i64, i64)> = [("primary", false), ("secondary", true)]
                .into_iter()
                .filter_map(|(key, weekly)| {
                    let b = limits.get(key)?;
                    let used = b.get("used_percent")?.as_f64()?;
                    if !used.is_finite() || !(0.0..=100.0).contains(&used) {
                        return None;
                    }
                    let reset = num(b.get("resets_at")).max(0.0) as i64;
                    Some((weekly, used, reset, at))
                })
                .collect();
            if !found.is_empty() {
                file_latest = (at, found);
            }
        });
        t.merge(&local);
        if file_latest.0 >= latest.0 && !file_latest.1.is_empty() {
            latest = (
                file_latest.0,
                file_latest
                    .1
                    .iter()
                    .map(|&(weekly, used, reset, captured)| Reading {
                        account: account.into(),
                        weekly,
                        pool: String::new(),
                        used,
                        reset,
                        captured,
                    })
                    .collect(),
            );
        }
        cache.insert(key, tally_to_cached(mtime, size, &local, file_latest.1));
        *dirty = true;
    }
    latest.1
}

fn read_antigravity_cached(
    home: &Path,
    since: i64,
    t: &mut Tally,
    cache: &mut HashMap<String, CachedFile>,
    seen_keys: &mut HashSet<String>,
    dirty: &mut bool,
) {
    for app in ["antigravity", "antigravity-cli", "antigravity-ide"] {
        let brain = home.join(".gemini").join(app).join("brain");
        let Ok(entries) = std::fs::read_dir(&brain) else { continue };
        for e in entries.flatten() {
            let file = e.path().join(".system_generated\\logs\\transcript.jsonl");
            let Some((mtime, size)) = file_sig(&file) else { continue };
            if mtime < since {
                continue;
            }
            let key = format!("ag|{app}|{}", file.to_string_lossy());
            seen_keys.insert(key.clone());
            if let Some(cf) = cache.get(&key) {
                if cf.mtime == mtime && cf.size == size {
                    cached_to_tally(cf, t);
                    continue;
                }
            }
            let chat = e.file_name().to_string_lossy().into_owned();
            let mut local = Tally::default();
            let mut seen = HashSet::new();
            each_line(&file, &["input_tokens", "output_tokens", "cache_read_tokens"], |o| {
                let Some(at) = stamp(o.get("created_at")).filter(|at| *at >= since) else { return };
                if let Some(step) = o.get("step_index").and_then(Json::as_f64) {
                    if !seen.insert(format!("{app}:{chat}:{step}")) {
                        return;
                    }
                }
                let n = |k| num(o.get(k));
                local.add(at, n("input_tokens"), n("output_tokens"), n("cache_read_tokens"), 0.0);
            });
            t.merge(&local);
            cache.insert(key, tally_to_cached(mtime, size, &local, Vec::new()));
            *dirty = true;
        }
    }
}

fn read_gemini_cached(
    root: &Path,
    since: i64,
    t: &mut Tally,
    cache: &mut HashMap<String, CachedFile>,
    seen_keys: &mut HashSet<String>,
    dirty: &mut bool,
) {
    let mut files = Vec::new();
    let want = |n: &str| n.starts_with("session-") && (n.ends_with(".json") || n.ends_with(".jsonl"));
    walk(root, 3, since, &want, &mut files);
    for file in files {
        let key = format!("gemini|{}", file.to_string_lossy());
        seen_keys.insert(key.clone());
        let Some((mtime, size)) = file_sig(&file) else { continue };
        if let Some(cf) = cache.get(&key) {
            if cf.mtime == mtime && cf.size == size {
                cached_to_tally(cf, t);
                continue;
            }
        }
        let mut local = Tally::default();
        let mut seen = HashSet::new();
        let mut record = |o: &Json, fallback: i64, rkey: String| {
            let Some(tk) = o
                .get("tokens")
                .or_else(|| o.get("usageMetadata"))
                .or_else(|| path_of(o, &["message", "tokens"]))
            else {
                return;
            };
            let at = stamp(o.get("timestamp")).unwrap_or(fallback);
            if at < since || !seen.insert(rkey) {
                return;
            }
            let input = first(tk, &["input", "promptTokenCount"]) + first(tk, &["tool"]);
            let output = first(tk, &["output", "candidatesTokenCount"]) + first(tk, &["thoughts", "thoughtsTokenCount"]);
            let cached = first(tk, &["cached", "cachedContentTokenCount"]);
            local.add(at, input, output, cached, first(tk, &["total", "totalTokenCount"]));
        };
        let name = file.to_string_lossy().into_owned();
        if name.ends_with(".jsonl") {
            let mut header = 0;
            let mut index = 0;
            each_line(&file, &["{"], |o| {
                header = stamp(o.get("lastUpdated").or_else(|| o.get("startTime"))).unwrap_or(header);
                index += 1;
                record(o, header, format!("{name}:{}:{index}", text(o, "id")));
            });
        } else if let Some(doc) = read_json(&file) {
            let header = stamp(doc.get("lastUpdated").or_else(|| doc.get("startTime"))).unwrap_or(0);
            for (i, m) in list(&doc, "messages").iter().enumerate() {
                record(m, header, format!("{name}:{}:{i}", text(m, "id")));
            }
        }
        t.merge(&local);
        cache.insert(key, tally_to_cached(mtime, size, &local, Vec::new()));
        *dirty = true;
    }
}

fn read_lmstudio_cached(
    dir: &Path,
    since: i64,
    t: &mut Tally,
    cache: &mut HashMap<String, CachedFile>,
    seen_keys: &mut HashSet<String>,
    dirty: &mut bool,
) {
    let mut files = Vec::new();
    walk(dir, 0, since, &|n| n.ends_with(".conversation.json"), &mut files);
    for file in files {
        let key = format!("lmstudio|{}", file.to_string_lossy());
        seen_keys.insert(key.clone());
        let Some((mtime, size)) = file_sig(&file) else { continue };
        if let Some(cf) = cache.get(&key) {
            if cf.mtime == mtime && cf.size == size {
                cached_to_tally(cf, t);
                continue;
            }
        }
        let mut local = Tally::default();
        let Some(doc) = read_json(&file) else {
            // Skip caching on transient read/parse failure so next refresh retries.
            continue;
        };
        let at = stamp(doc.get("assistantLastMessagedAt").or_else(|| doc.get("createdAt"))).unwrap_or(0);
        if at >= since {
            let steps = list(&doc, "messages")
                .iter()
                .flat_map(|m| list(m, "versions"))
                .flat_map(|v| list(v, "steps"));
            for step in steps {
                if let Some(s) = path_of(step, &["genInfo", "stats"]) {
                    let input = num(s.get("promptTokensCount"));
                    let output = num(s.get("predictedTokensCount"));
                    local.add(at, input, output, 0.0, num(s.get("totalTokensCount")));
                }
            }
        }
        t.merge(&local);
        cache.insert(key, tally_to_cached(mtime, size, &local, Vec::new()));
        *dirty = true;
    }
}

fn read_opencode_cached(
    db: &Path,
    since: i64,
    t: &mut Tally,
    cache: &mut HashMap<String, CachedFile>,
    seen_keys: &mut HashSet<String>,
    dirty: &mut bool,
) {
    let Some((mtime, size)) = opencode_sig(db) else { return };
    let key = format!("opencode|{}", db.to_string_lossy());
    seen_keys.insert(key.clone());
    if let Some(cf) = cache.get(&key) {
        if cf.mtime == mtime && cf.size == size {
            cached_to_tally(cf, t);
            return;
        }
    }
    let mut local = Tally::default();
    let secs = |raw: i64| if raw > 1_000_000_000_000 { raw / 1000 } else { raw };
    let mut with_messages = HashSet::new();
    let since_ms = since.saturating_mul(1000);
    let msg_sql = format!(
        "SELECT session_id, time_updated, data FROM message \
         WHERE (time_updated >= {since} AND time_updated < 1000000000000) OR time_updated >= {since_ms}"
    );
    let ok1 = sqlite::query(db, &msg_sql, |row| {
        let Some(doc) = parse_json(&row.text(2)) else { return };
        let Some(tk) = doc.get("tokens") else { return };
        let input = num(tk.get("input")) + num(path_of(tk, &["cache", "write"]));
        let output = num(tk.get("output")) + num(tk.get("reasoning"));
        let cached = num(path_of(tk, &["cache", "read"]));
        if input + output + cached + num(tk.get("total")) > 0.0 {
            with_messages.insert(row.text(0));
            let at = secs(row.int(1));
            if at >= since {
                local.add(at, input, output, cached, num(tk.get("total")));
            }
        }
    });
    // Sessions recorded before per-message counts existed.
    let sql = format!(
        "SELECT id, time_updated, tokens_input + tokens_cache_write, tokens_output + tokens_reasoning, \
         tokens_cache_read FROM session \
         WHERE (time_updated >= {since} AND time_updated < 1000000000000) OR time_updated >= {since_ms}"
    );
    let ok2 = sqlite::query(db, &sql, |row| {
        let at = secs(row.int(1));
        if at >= since && !with_messages.contains(&row.text(0)) {
            local.add(at, row.int(2) as f64, row.int(3) as f64, row.int(4) as f64, 0.0);
        }
    });
    t.merge(&local);
    if ok1 && ok2 {
        cache.insert(key, tally_to_cached(mtime, size, &local, Vec::new()));
        *dirty = true;
    }
}

// --- Snapshot ---

/// Start times of the 1h, 5h, day, week and month windows.
fn window_starts(now: i64, offset: i64) -> [i64; 5] {
    let day = (now + offset).div_euclid(DAY);
    let (y, m, _) = civil_from_days(day);
    let monday = day - (day + 3).rem_euclid(7);
    [
        now - (now + offset).rem_euclid(HOUR),
        now - 5 * HOUR,
        day * DAY - offset,
        monday * DAY - offset,
        days_from_civil(y, m, 1) * DAY - offset,
    ]
}

fn window_pool(
    readings: &[Reading],
    account: &str,
    weekly: bool,
    pool_filter: Option<&str>,
    latest: i64,
    critical: f64,
    now: i64,
) -> WindowUsage {
    let mut pools: BTreeMap<&str, &Reading> = BTreeMap::new();
    let current = readings
        .iter()
        .filter(|r| {
            r.account == account
                && r.weekly == weekly
                && (r.reset == 0 || r.reset > now)
                && !(!r.weekly && r.reset == 0 && r.used == 0.0 && r.pool == "C")
                && pool_filter.is_none_or(|p| r.pool == p)
        });
    for r in current {
        let worst = pools.entry(r.pool.as_str()).or_insert(r);
        if r.used > worst.used {
            *worst = r;
        }
    }
    let Some(tightest) = pools.values().max_by(|a, b| a.used.total_cmp(&b.used)) else {
        // Only treat an expired 5H window as 100% left when we have an active 7D quota AND
        // no local activity happened after that 5H window's reset time (never fabricate 100% after use!).
        let expired_reset = (!weekly)
            .then(|| {
                readings
                    .iter()
                    .filter(|r| {
                        r.account == account
                            && !r.weekly
                            && r.reset > 0
                            && r.reset <= now
                            && pool_filter.is_none_or(|p| r.pool == p)
                    })
                    .map(|r| r.reset)
                    .max()
            })
            .flatten();
        let active_7d = readings.iter().any(|r| {
            r.account == account
                && r.weekly
                && (r.reset == 0 || r.reset > now)
                && pool_filter.is_none_or(|p| r.pool == p)
        });
        if let Some(old_reset) = expired_reset {
            if active_7d && latest <= old_reset {
                return WindowUsage {
                    is_quota: true,
                    pct_used: Some(0.0),
                    pct_left: Some(100.0),
                    reset_at: 0,
                    stale: false,
                    ..Default::default()
                };
            }
        }
        return WindowUsage::default();
    };
    WindowUsage {
        is_quota: true,
        pct_used: Some(tightest.used),
        pct_left: Some((100.0 - tightest.used).clamp(0.0, 100.0)),
        reset_at: if !weekly && tightest.reset > now + 12 * HOUR {
            0
        } else {
            tightest.reset
        },
        // Quota only shrinks until it resets, so a critical reading stays true even when old.
        stale: latest > tightest.captured + 300 && tightest.used < critical,
        pools: if pool_filter.is_none() && pools.len() > 1 {
            // Gemini first, then Claude and GPT.
            pools.iter().rev().map(|(k, r)| (k.to_string(), 100.0 - r.used)).collect()
        } else {
            Vec::new()
        },
        ..Default::default()
    }
}

struct Scanned {
    label: String,
    kind: String,
    short_label: String,
    match_items: Vec<String>,
    tally: Tally,
}

fn offset_of(cfg: &MonitorConfig) -> i64 {
    (cfg.utc_offset_hours * HOUR as f64) as i64
}

fn snapshot(
    cfg: &MonitorConfig,
    scanned: &[Scanned],
    readings: &[Reading],
    sessions: &[AgentSession],
    note: &str,
) -> UsageSnapshot {
    let now = now_secs();
    let starts = window_starts(now, offset_of(cfg));
    let active = cfg.token_basis.eq_ignore_ascii_case("active");
    let used: Vec<[(f64, f64); 5]> = scanned.iter().map(|s| starts.map(|at| s.tally.since(at, now))).collect();
    let pick = |v: (f64, f64)| if active { v.1 } else { v.0 };
    let totals: [f64; 5] = std::array::from_fn(|i| used.iter().map(|u| pick(u[i])).sum());

    let captured_at = readings.iter().map(|r| r.captured).max().unwrap_or(now);
    let mut snap = UsageSnapshot {
        online: true,
        warning_pct: cfg.warning_pct,
        critical_pct: cfg.critical_pct,
        token_basis: cfg.token_basis.clone(),
        total_1h: totals[0],
        total_5h: totals[1],
        total_1d: totals[2],
        total_7d: totals[3],
        total_30d: totals[4],
        note: note.to_string(),
        captured_at,
        from_cache_only: false,
        today_sessions: sessions.to_vec(),
        ..Default::default()
    };
    for (s, u) in scanned.iter().zip(&used) {
        let is_ag = s.kind == "antigravity";
        let split_pools = if is_ag {
            let g5 = window_pool(readings, &s.label, false, Some("G"), s.tally.latest, cfg.critical_pct, now);
            let g7 = window_pool(readings, &s.label, true, Some("G"), s.tally.latest, cfg.critical_pct, now);
            let c5 = window_pool(readings, &s.label, false, Some("C"), s.tally.latest, cfg.critical_pct, now);
            let c7 = window_pool(readings, &s.label, true, Some("C"), s.tally.latest, cfg.critical_pct, now);
            if g5.is_quota || g7.is_quota || c5.is_quota || c7.is_quota {
                Some([g5, g7, c5, c7])
            } else {
                None
            }
        } else {
            None
        };
        let fill = |i: usize, weekly: bool| {
            let pf = if is_ag && split_pools.is_some() { Some("G") } else { None };
            let mut w = window_pool(readings, &s.label, weekly, pf, s.tally.latest, cfg.critical_pct, now);
            w.total_tokens = u[i].0;
            w.active_tokens = u[i].1;
            w.global_share_pct = (totals[i] > 0.0).then(|| (pick(u[i]) / totals[i] * 1000.0).round() / 10.0);
            w
        };
        let account = AccountUsage {
            label: s.label.clone(),
            provider: s.kind.clone(),
            short_label: s.short_label.clone(),
            match_items: s.match_items.clone(),
            five_hour: fill(1, false),
            weekly: fill(3, true),
            daily_tokens: u[2].0,
            monthly_tokens: u[4].0,
            split_pools,
        };
        let worst = [&account.five_hour, &account.weekly]
            .iter()
            .filter_map(|w| w.pct_used)
            .fold(0.0, f64::max);
        if worst >= cfg.critical_pct {
            snap.critical_count += 1;
        } else if worst >= cfg.warning_pct {
            snap.warning_count += 1;
        }
        snap.accounts.push(account);
    }
    snap
}

/// Accounts for tools this PC has never used are left off the Limits page.
fn installed(acc: &MonitorAccount) -> bool {
    let root = expand(&acc.path);
    if acc.kind != "antigravity" {
        return root.exists();
    }
    // The default profile is the user folder, which always exists: look for Antigravity's own data.
    let own_profile = !root.to_string_lossy().eq_ignore_ascii_case(&std::env::var("USERPROFILE").unwrap_or_default());
    (own_profile && root.is_dir())
        || ["antigravity", "antigravity-cli", "antigravity-ide"]
            .iter()
            .any(|app| root.join(".gemini").join(app).is_dir())
}

/// Reads the logs incrementally (skipping unchanged files), then runs requested CLI checks.
pub fn collect(cfg: &MonitorConfig, dir: &Path, check: &Check, publish: &dyn Fn(UsageSnapshot)) {
    let now = now_secs();
    let offset = offset_of(cfg);
    let since = now - 35 * DAY;
    let mut readings = load_cache(dir);
    let mut readings_dirty = false;
    let mut file_cache = load_file_cache(dir);
    let mut seen_keys = HashSet::new();
    let mut cache_dirty = false;
    let mut scanned = Vec::new();

    let accounts: Vec<&MonitorAccount> = cfg.accounts.iter().filter(|a| installed(a)).collect();

    for &acc in &accounts {
        let root = expand(&acc.path);
        let mut tally = Tally::default();
        match acc.kind.as_str() {
            "claude" | "deepai" => {
                read_usage_logs_cached(&root, &acc.kind, since, &mut tally, &mut file_cache, &mut seen_keys, &mut cache_dirty);
            }
            "codex" => {
                let found = read_codex_cached(&root, &acc.label, since, &mut tally, &mut file_cache, &mut seen_keys, &mut cache_dirty);
                let found_cap = found.iter().map(|r| r.captured).max().unwrap_or(0);
                let existing_cap = readings.iter().filter(|r| r.account == acc.label).map(|r| r.captured).max().unwrap_or(0);
                // Never let an older session JSONL overwrite a newer live `account/rateLimits/read` reading.
                if !found.is_empty() && found_cap >= existing_cap {
                    readings.retain(|r| r.account != acc.label);
                    readings.extend(found);
                    readings_dirty = true;
                }
            }
            "antigravity" => {
                read_antigravity_cached(&root, since, &mut tally, &mut file_cache, &mut seen_keys, &mut cache_dirty);
            }
            "gemini" => {
                read_gemini_cached(&root, since, &mut tally, &mut file_cache, &mut seen_keys, &mut cache_dirty);
            }
            "lmstudio" => {
                read_lmstudio_cached(&root, since, &mut tally, &mut file_cache, &mut seen_keys, &mut cache_dirty);
            }
            "opencode" => {
                read_opencode_cached(&root, since, &mut tally, &mut file_cache, &mut seen_keys, &mut cache_dirty);
            }
            _ => {}
        }
        scanned.push(Scanned {
            label: acc.label.clone(),
            kind: acc.kind.clone(),
            short_label: acc.short.clone(),
            match_items: acc.match_items.clone(),
            tally,
        });
    }

    let before_len = file_cache.len();
    file_cache.retain(|k, cf| seen_keys.contains(k) && cf.mtime >= since);
    if file_cache.len() != before_len {
        cache_dirty = true;
    }
    if cache_dirty {
        save_file_cache(dir, &file_cache);
    }

    let due: Vec<&MonitorAccount> = accounts
        .iter()
        .copied()
        .filter(|a| {
            let captured = readings.iter().filter(|r| r.account == a.label).map(|r| r.captured).max();
            let age = now - captured.unwrap_or(0);
            let asked = match check {
                Check::Passive => false,
                Check::All => true,
                Check::One(label) => a.label.eq_ignore_ascii_case(crate::usage::base_account_label(label)),
            };
            match a.kind.as_str() {
                "claude" => age > if asked { 30 } else { 300 },
                "codex" => age > if asked { 15 } else { 300 },
                "antigravity" => age > if asked { 15 } else { 300 },
                _ => false,
            }
        })
        .collect();

    let mut problems = Vec::new();
    let sessions = collect_today_sessions(&accounts, offset, now);
    if !due.is_empty() {
        let labels = if due.len() == 1 {
            due[0].label.clone()
        } else {
            format!("{} accounts", due.len())
        };
        publish(snapshot(cfg, &scanned, &readings, &sessions, &format!("Checking {labels}…")));
        let (tx, rx) = std::sync::mpsc::channel::<(&MonitorAccount, Result<Vec<Reading>, String>)>();
        std::thread::scope(|s| {
            for &acc in &due {
                let tx = tx.clone();
                s.spawn(move || {
                    let result = match acc.kind.as_str() {
                        "claude" => check_claude(&acc.label, offset),
                        "codex" => check_codex(acc),
                        _ => check_agy(acc),
                    };
                    let _ = tx.send((acc, result));
                });
            }
            drop(tx);
            let mut done = 0usize;
            while let Ok((acc, result)) = rx.recv() {
                done += 1;
                match result {
                    Ok(found) => {
                        readings.retain(|r| r.account != acc.label);
                        readings.extend(found);
                        readings_dirty = true;
                        save_cache(dir, &readings);
                    }
                    Err(why) => {
                        let msg = format!("{}: {why}", acc.label);
                        crate::log_diagnostic(&format!("usage check failed: {msg}"));
                        problems.push(msg);
                    }
                }
                let remaining = due.len().saturating_sub(done);
                let note = if !problems.is_empty() {
                    problems.join("  ·  ")
                } else if remaining > 0 {
                    format!("Checking {remaining} more…")
                } else {
                    String::new()
                };
                publish(snapshot(cfg, &scanned, &readings, &sessions, &note));
            }
        });
    }
    if readings_dirty {
        save_cache(dir, &readings);
    }
    publish(snapshot(cfg, &scanned, &readings, &sessions, &problems.join("  ·  ")));
}
