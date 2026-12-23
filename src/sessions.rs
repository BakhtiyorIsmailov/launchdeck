//! Zero-crate, privacy-safe scanner for AI agent sessions used today (local midnight onward).
//! Reads only session titles, timestamps, and workspace folder names — never prompt bodies or credentials.
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::collect::parse_iso;
use crate::config::{expand_env, MonitorAccount};
use crate::json::{parse_json, Json};
use crate::sqlite;
use crate::usage::{base_account_label, civil_from_days, AgentSession};

const DAY: i64 = 86_400;
const CHUNK_BYTES: usize = 64 * 1024;
const MAX_PER_ACCOUNT: usize = 12;
const MAX_TOTAL_SESSIONS: usize = 24;

pub fn collect_today_sessions(accounts: &[&MonitorAccount], offset_secs: i64, now: i64) -> Vec<AgentSession> {
    let now_local = now + offset_secs;
    let midnight_utc = (now_local - now_local.rem_euclid(DAY)) - offset_secs;
    let utc_iso = format_utc_sql(midnight_utc);
    let midnight_ms = midnight_utc * 1000;

    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for &acc in accounts {
        let root = PathBuf::from(expand_env(&acc.path));
        let found = match acc.kind.as_str() {
            "antigravity" => scan_antigravity(&root, &acc.label, &utc_iso),
            "claude" => scan_claude(&root, &acc.label, midnight_utc),
            "codex" => scan_codex(&root, &acc.label, midnight_utc),
            "deepai" => scan_deepai(&root, &acc.label, midnight_utc),
            "opencode" => scan_opencode(&root, &acc.label, midnight_ms),
            _ => Vec::new(),
        };
        for s in found {
            let key = format!("{}|{}", s.agent_label.to_ascii_lowercase(), s.title.to_ascii_lowercase());
            if seen.insert(key) {
                out.push(s);
            }
        }
    }

    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    out.truncate(MAX_TOTAL_SESSIONS);
    out
}

pub fn session_badge(provider: &str, agent_label: &str) -> String {
    let base = base_account_label(agent_label).to_ascii_lowercase();
    match provider {
        "claude" => "CL".to_string(),
        "codex" => "CX".to_string(),
        "deepai" => "DA".to_string(),
        "opencode" => "OC".to_string(),
        "antigravity" => {
            if let Some(digit) = base.chars().last().filter(|c| c.is_ascii_digit()) {
                format!("A{digit}")
            } else {
                "AG".to_string()
            }
        }
        _ => "AI".to_string(),
    }
}

fn format_utc_sql(epoch: i64) -> String {
    let days = epoch.div_euclid(DAY);
    let rem = epoch.rem_euclid(DAY);
    let (y, m, d) = civil_from_days(days);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;
    format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}:{ss:02}")
}

fn clean_title(raw: &str) -> String {
    let flat = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut s: String = flat.chars().take(72).collect();
    if flat.chars().count() > 72 {
        s.push('…');
    }
    s
}

fn url_decode_simple(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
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

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn basename_clean(path: &str) -> String {
    let p = path.trim().trim_start_matches("\\\\?\\").trim_end_matches(['/', '\\']);
    p.rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

fn workspace_from_uris(uris_json: &str) -> String {
    let Some(parsed) = parse_json(uris_json) else {
        return String::new();
    };
    let Some(first) = parsed.as_array().and_then(|a| a.first()).and_then(Json::as_str) else {
        return String::new();
    };
    let decoded = url_decode_simple(first);
    basename_clean(&decoded)
}

fn scan_antigravity(home: &Path, label: &str, utc_iso: &str) -> Vec<AgentSession> {
    let db = home.join(".gemini").join("antigravity").join("conversation_summaries.db");
    if !db.is_file() {
        return Vec::new();
    }
    // `utc_iso` contains only digits, `-`, `:`, and a single space.
    let sql = format!(
        "SELECT title, preview, last_modified_time, workspace_uris \
         FROM conversation_summaries \
         WHERE nesting_depth = 0 AND killed = 0 AND last_modified_time >= '{utc_iso}' \
         ORDER BY last_modified_time DESC LIMIT {MAX_PER_ACCOUNT}"
    );
    let mut out = Vec::new();
    sqlite::query(&db, &sql, |row| {
        let raw_t = row.text(0);
        let raw_p = row.text(1);
        let ts_s = row.text(2);
        let ws = workspace_from_uris(&row.text(3));
        let chosen = if !raw_t.trim().is_empty() {
            raw_t
        } else if !raw_p.trim().is_empty() {
            raw_p
        } else {
            ws.clone()
        };
        let title = clean_title(&chosen);
        if title.is_empty() {
            return;
        }
        let updated_at = parse_iso(&ts_s.replace(' ', "T")).unwrap_or(0);
        out.push(AgentSession {
            title,
            agent_label: label.to_string(),
            provider: "antigravity".to_string(),
            workspace: ws,
            updated_at,
        });
    });
    out
}

fn read_head_tail(path: &Path) -> Vec<String> {
    let Ok(mut f) = File::open(path) else { return Vec::new() };
    let Ok(meta) = f.metadata() else { return Vec::new() };
    let len = meta.len() as usize;
    if len == 0 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut buf = vec![0u8; len.min(CHUNK_BYTES)];
    if let Ok(n) = f.read(&mut buf) {
        for l in String::from_utf8_lossy(&buf[..n]).lines() {
            lines.push(l.to_string());
        }
    }
    if len > CHUNK_BYTES {
        let start = (len - CHUNK_BYTES) as u64;
        if f.seek(SeekFrom::Start(start)).is_ok() {
            let mut tbuf = vec![0u8; CHUNK_BYTES];
            if let Ok(n) = f.read(&mut tbuf) {
                let s = String::from_utf8_lossy(&tbuf[..n]);
                // Skip first potentially cut line after seeking mid-file.
                for l in s.lines().skip(1) {
                    lines.push(l.to_string());
                }
            }
        }
    }
    lines
}

fn scan_claude(projects_dir: &Path, label: &str, midnight_utc: i64) -> Vec<AgentSession> {
    let Ok(proj_entries) = std::fs::read_dir(projects_dir) else {
        return Vec::new();
    };
    let mut candidates: Vec<(i64, PathBuf, String)> = Vec::new();
    for proj in proj_entries.flatten() {
        let ppath = proj.path();
        if !ppath.is_dir() {
            continue;
        }
        let proj_name = ppath
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let Ok(files) = std::fs::read_dir(&ppath) else { continue };
        for ent in files.flatten() {
            let fp = ent.path();
            if !fp.is_file() || fp.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                continue;
            }
            let Ok(meta) = ent.metadata() else { continue };
            if meta.len() == 0 {
                continue;
            }
            let Ok(mt) = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .ok_or(())
            else {
                continue;
            };
            if mt >= midnight_utc {
                candidates.push((mt, fp, proj_name.clone()));
            }
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    candidates.truncate(MAX_PER_ACCOUNT);

    let mut out = Vec::new();
    for (mt, fp, proj_name) in candidates {
        let mut custom_title = String::new();
        let mut ai_title = String::new();
        let mut summary = String::new();
        let mut cwd = String::new();

        for line in read_head_tail(&fp) {
            if !line.contains("\"customTitle\"")
                && !line.contains("\"aiTitle\"")
                && !line.contains("\"summary\"")
                && !line.contains("\"cwd\"")
            {
                continue;
            }
            let Some(j) = parse_json(&line) else { continue };
            if let Some(v) = j.get("customTitle").and_then(Json::as_str).filter(|s| !s.trim().is_empty()) {
                custom_title = v.to_string();
            }
            if let Some(v) = j.get("aiTitle").and_then(Json::as_str).filter(|s| !s.trim().is_empty()) {
                ai_title = v.to_string();
            }
            if j.get("type").and_then(Json::as_str) == Some("summary") {
                if let Some(v) = j.get("summary").and_then(Json::as_str).filter(|s| !s.trim().is_empty()) {
                    summary = v.to_string();
                }
            }
            if cwd.is_empty() {
                if let Some(v) = j.get("cwd").and_then(Json::as_str).filter(|s| !s.trim().is_empty()) {
                    cwd = v.to_string();
                }
            }
        }

        let ws = if !cwd.is_empty() {
            basename_clean(&cwd)
        } else {
            proj_name
                .split('-')
                .rev()
                .take(2)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join(" ")
        };
        let chosen = if !custom_title.is_empty() {
            custom_title
        } else if !ai_title.is_empty() {
            ai_title
        } else if !summary.is_empty() {
            summary
        } else if !ws.is_empty() {
            ws.clone()
        } else {
            continue;
        };
        out.push(AgentSession {
            title: clean_title(&chosen),
            agent_label: label.to_string(),
            provider: "claude".to_string(),
            workspace: ws,
            updated_at: mt,
        });
    }
    out
}

fn load_codex_index(codex_root: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(body) = std::fs::read_to_string(codex_root.join("session_index.jsonl")) else {
        return map;
    };
    for line in body.lines() {
        let Some(j) = parse_json(line) else { continue };
        let Some(id) = j.get("id").and_then(Json::as_str) else { continue };
        let Some(name) = j.get("thread_name").and_then(Json::as_str).filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        map.insert(id.to_string(), name.to_string());
    }
    map
}

fn scan_codex(sessions_dir: &Path, label: &str, midnight_utc: i64) -> Vec<AgentSession> {
    let codex_root = if sessions_dir
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("sessions"))
    {
        sessions_dir.parent().unwrap_or(sessions_dir)
    } else {
        sessions_dir
    };
    let db = codex_root.join("state_5.sqlite");
    if !db.is_file() {
        return Vec::new();
    }
    let idx_names = load_codex_index(codex_root);
    let sql = format!(
        "SELECT id, COALESCE(name, ''), title, cwd, MAX(updated_at, recency_at) \
         FROM threads \
         WHERE archived = 0 AND MAX(updated_at, recency_at) >= {midnight_utc} \
         ORDER BY MAX(updated_at, recency_at) DESC LIMIT {MAX_PER_ACCOUNT}"
    );
    let mut out = Vec::new();
    sqlite::query(&db, &sql, |row| {
        let id = row.text(0);
        let name = row.text(1);
        let title_raw = row.text(2);
        let ws = basename_clean(&row.text(3));
        let updated_at = row.int(4);
        let chosen = if let Some(n) = idx_names.get(&id).filter(|s| !s.trim().is_empty()) {
            n.clone()
        } else if !name.trim().is_empty() {
            name
        } else {
            let first_line = title_raw.lines().next().unwrap_or("").trim();
            if !first_line.is_empty() && !first_line.starts_with("# Files") && first_line.chars().count() <= 80 {
                first_line.to_string()
            } else if !ws.is_empty() {
                ws.clone()
            } else {
                first_line.to_string()
            }
        };
        let title = clean_title(&chosen);
        if title.is_empty() {
            return;
        }
        out.push(AgentSession {
            title,
            agent_label: label.to_string(),
            provider: "codex".to_string(),
            workspace: ws,
            updated_at,
        });
    });
    out
}

fn scan_deepai(sessions_dir: &Path, label: &str, midnight_utc: i64) -> Vec<AgentSession> {
    let Ok(ws_entries) = std::fs::read_dir(sessions_dir) else {
        return Vec::new();
    };
    let mut candidates: Vec<(i64, PathBuf, String)> = Vec::new();
    for ws_dir in ws_entries.flatten() {
        let ppath = ws_dir.path();
        if !ppath.is_dir() {
            continue;
        }
        let slug = ppath
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .trim_matches('-')
            .to_string();
        let Ok(files) = std::fs::read_dir(&ppath) else { continue };
        for ent in files.flatten() {
            let fp = ent.path();
            if !fp.is_file() || fp.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                continue;
            }
            let Ok(meta) = ent.metadata() else { continue };
            if meta.len() == 0 {
                continue;
            }
            let Ok(mt) = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .ok_or(())
            else {
                continue;
            };
            if mt >= midnight_utc {
                candidates.push((mt, fp, slug.clone()));
            }
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    candidates.truncate(MAX_PER_ACCOUNT);

    let mut out = Vec::new();
    for (mt, fp, slug) in candidates {
        let mut session_name = String::new();
        let mut cwd = String::new();
        for line in read_head_tail(&fp) {
            if !line.contains("\"session_info\"") && !line.contains("\"cwd\"") {
                continue;
            }
            let Some(j) = parse_json(&line) else { continue };
            match j.get("type").and_then(Json::as_str) {
                Some("session_info") => {
                    if let Some(v) = j.get("name").and_then(Json::as_str).filter(|s| !s.trim().is_empty()) {
                        session_name = v.to_string();
                    }
                }
                Some("session") => {
                    if cwd.is_empty() {
                        if let Some(v) = j.get("cwd").and_then(Json::as_str).filter(|s| !s.trim().is_empty()) {
                            cwd = v.to_string();
                        }
                    }
                }
                _ => {}
            }
        }
        let ws = if !cwd.is_empty() {
            basename_clean(&cwd)
        } else {
            slug.rsplit('-').next().unwrap_or("").to_string()
        };
        let chosen = if !session_name.is_empty() {
            session_name
        } else if !ws.is_empty() {
            ws.clone()
        } else {
            continue;
        };
        out.push(AgentSession {
            title: clean_title(&chosen),
            agent_label: label.to_string(),
            provider: "deepai".to_string(),
            workspace: ws,
            updated_at: mt,
        });
    }
    out
}

fn scan_opencode(db: &Path, label: &str, midnight_ms: i64) -> Vec<AgentSession> {
    if !db.is_file() {
        return Vec::new();
    }
    let sql = format!(
        "SELECT title, directory, time_updated \
         FROM session \
         WHERE parent_id IS NULL AND time_archived IS NULL AND time_updated >= {midnight_ms} \
         ORDER BY time_updated DESC LIMIT {MAX_PER_ACCOUNT}"
    );
    let mut out = Vec::new();
    sqlite::query(db, &sql, |row| {
        let t = clean_title(&row.text(0));
        let ws = basename_clean(&row.text(1));
        let updated_at = row.int(2) / 1000;
        let title = if t.is_empty() { ws.clone() } else { t };
        if !title.is_empty() {
            out.push(AgentSession {
                title,
                agent_label: label.to_string(),
                provider: "opencode".to_string(),
                workspace: ws,
                updated_at,
            });
        }
    });
    out
}
