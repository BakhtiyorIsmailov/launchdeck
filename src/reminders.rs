//! Local, persistent, zero-network reminders (`reminders.tsv`). Zero polling; one-shot timer only when a timed reminder exists.
use crate::commands::parse_duration_secs;
use crate::config::atomic_write;
use crate::weather::local_hm;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const REMINDERS_FILE: &str = "reminders.tsv";
const MAX_REMINDERS: usize = 32;

#[derive(Clone, Debug, Default)]
pub struct ReminderItem {
    pub id: u64,
    /// Epoch seconds when due, or `0` for an untimed note/reminder.
    pub due_at: i64,
    pub done: bool,
    pub text: String,
}

#[derive(Clone, Debug, Default)]
pub struct RemindersState {
    pub items: Vec<ReminderItem>,
    next_id: u64,
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl RemindersState {
    pub fn load(dir: &Path) -> Self {
        let mut items = Vec::new();
        let mut max_id = 0u64;
        if let Ok(body) = std::fs::read_to_string(dir.join(REMINDERS_FILE)) {
            for line in body.lines() {
                let f: Vec<&str> = line.splitn(4, '\t').collect();
                if f.len() < 4 {
                    continue;
                }
                let Ok(id) = f[0].parse::<u64>() else { continue };
                let due_at = f[1].parse::<i64>().unwrap_or(0);
                let done = f[2] == "1";
                let text = f[3].trim().to_string();
                if text.is_empty() {
                    continue;
                }
                max_id = max_id.max(id);
                items.push(ReminderItem {
                    id,
                    due_at,
                    done,
                    text,
                });
                if items.len() >= MAX_REMINDERS {
                    break;
                }
            }
        }
        Self {
            items,
            next_id: max_id + 1,
        }
    }

    pub fn save(&self, dir: &Path) {
        let body: String = self
            .items
            .iter()
            .map(|r| {
                format!(
                    "{}\t{}\t{}\t{}\n",
                    r.id,
                    r.due_at,
                    if r.done { "1" } else { "0" },
                    r.text.replace(['\t', '\n', '\r'], " ")
                )
            })
            .collect();
        let _ = atomic_write(&dir.join(REMINDERS_FILE), body.as_bytes());
    }

    /// Parses optional leading time (`14:30` or `15m`/`2h`/`90s`) and adds a reminder.
    pub fn add_from_input(&mut self, input: &str, offset_secs: i64) -> Option<ReminderItem> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return None;
        }
        let now = now_secs();
        let (due_at, text) = if let Some((tok, rest)) = trimmed.split_once(' ') {
            if let Some(secs) = parse_duration_secs(tok) {
                (now + secs as i64, rest.trim().to_string())
            } else if let Some(ts) = parse_hhmm_next(tok, now, offset_secs) {
                (ts, rest.trim().to_string())
            } else {
                (0, trimmed.to_string())
            }
        } else {
            (0, trimmed.to_string())
        };
        if text.is_empty() {
            return None;
        }
        let item = ReminderItem {
            id: self.next_id,
            due_at,
            done: false,
            text,
        };
        self.next_id += 1;
        self.items.push(item.clone());
        self.sort();
        while self.items.len() > MAX_REMINDERS {
            if let Some(pos) = self.items.iter().rposition(|r| r.done) {
                self.items.remove(pos);
            } else {
                self.items.remove(0);
            }
        }
        Some(item)
    }

    pub fn toggle_done(&mut self, id: u64) -> bool {
        if let Some(r) = self.items.iter_mut().find(|r| r.id == id) {
            r.done = !r.done;
            self.sort();
            return true;
        }
        false
    }

    pub fn clear_done(&mut self) -> bool {
        let before = self.items.len();
        self.items.retain(|r| !r.done);
        self.items.len() != before
    }

    pub fn active_count(&self) -> usize {
        self.items.iter().filter(|r| !r.done).count()
    }

    /// Nearest undone reminder (due ones first, then soonest timed, then untimed).
    pub fn top_active(&self) -> Option<&ReminderItem> {
        self.items.iter().find(|r| !r.done)
    }

    /// Milliseconds until the nearest upcoming (future) undone timed reminder, if any.
    pub fn next_timer_ms(&self) -> Option<u32> {
        let now = now_secs();
        let next = self
            .items
            .iter()
            .filter(|r| !r.done && r.due_at > now)
            .map(|r| r.due_at)
            .min()?;
        let delta_s = (next - now).max(1);
        // Clamp to 12 hours so SetTimer never overflows signed 32-bit ticks.
        Some((delta_s.min(43_200) as u32) * 1000)
    }

    pub fn has_due_now(&self) -> bool {
        let now = now_secs();
        self.items.iter().any(|r| !r.done && r.due_at > 0 && r.due_at <= now)
    }

    fn sort(&mut self) {
        self.items.sort_by_key(|r| {
            let group = if r.done {
                2
            } else if r.due_at > 0 {
                0
            } else {
                1
            };
            (group, if r.due_at > 0 { r.due_at } else { i64::MAX }, r.id)
        });
    }
}

pub fn format_reminder_line(r: &ReminderItem, use_24h: bool, offset_secs: i64) -> (String, bool) {
    let now = now_secs();
    if r.done {
        return (format!("Done · {}", r.text), false);
    }
    if r.due_at <= 0 {
        return (r.text.clone(), false);
    }
    if r.due_at <= now {
        return (format!("Due · {}", r.text), true);
    }
    let delta = r.due_at - now;
    let when = if delta < 3600 {
        format!("{}m", ((delta + 59) / 60).max(1))
    } else {
        local_hm(r.due_at, offset_secs, use_24h)
    };
    (format!("{when} · {}", r.text), false)
}

fn parse_hhmm_next(tok: &str, now: i64, offset_secs: i64) -> Option<i64> {
    let (h_s, m_s) = tok.split_once(':')?;
    if h_s.is_empty() || m_s.len() != 2 {
        return None;
    }
    let h: i64 = h_s.parse().ok()?;
    let m: i64 = m_s.parse().ok()?;
    if !(0..=23).contains(&h) || !(0..=59).contains(&m) {
        return None;
    }
    let now_local = now + offset_secs;
    let midnight_local = now_local - now_local.rem_euclid(86_400);
    let mut target_local = midnight_local + h * 3600 + m * 60;
    if target_local <= now_local {
        target_local += 86_400;
    }
    Some(target_local - offset_secs)
}
