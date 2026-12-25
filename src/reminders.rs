//! Local, persistent, zero-network reminders, to-do tasks, and notes (`reminders.tsv`).
//! Zero polling; one-shot timer only when an undone timed reminder exists.
use crate::commands::parse_duration_secs;
use crate::config::atomic_write;
use crate::weather::local_hm;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const REMINDERS_FILE: &str = "reminders.tsv";
const MAX_REMINDERS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum EntryKind {
    #[default]
    Reminder,
    Todo,
    Note,
}

impl EntryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EntryKind::Reminder => "rem",
            EntryKind::Todo => "todo",
            EntryKind::Note => "note",
        }
    }

    pub fn from_tag(s: &str, due_at: i64) -> Self {
        match s.trim() {
            "rem" => EntryKind::Reminder,
            "todo" => EntryKind::Todo,
            "note" => EntryKind::Note,
            _ if due_at > 0 => EntryKind::Reminder,
            _ => EntryKind::Todo,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ReminderItem {
    pub id: u64,
    /// Epoch seconds when due (reminders only), or `0` for untimed items.
    pub due_at: i64,
    pub done: bool,
    pub kind: EntryKind,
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
                let f5: Vec<&str> = line.splitn(5, '\t').collect();
                let (id_s, due_s, done_s, kind_s, text_raw) = if f5.len() == 5
                    && matches!(f5[3], "rem" | "todo" | "note")
                {
                    (f5[0], f5[1], f5[2], f5[3], f5[4])
                } else {
                    // Backward-compatible 4-column rows: `id\tdue_at\tdone\ttext`.
                    let f4: Vec<&str> = line.splitn(4, '\t').collect();
                    if f4.len() < 4 {
                        continue;
                    }
                    (f4[0], f4[1], f4[2], "", f4[3])
                };
                let Ok(id) = id_s.parse::<u64>() else { continue };
                let due_at = due_s.parse::<i64>().unwrap_or(0);
                let done = done_s == "1";
                let kind = EntryKind::from_tag(kind_s, due_at);
                let text = text_raw.trim().to_string();
                if text.is_empty() {
                    continue;
                }
                max_id = max_id.max(id);
                items.push(ReminderItem {
                    id,
                    due_at,
                    done,
                    kind,
                    text,
                });
                if items.len() >= MAX_REMINDERS {
                    break;
                }
            }
        }
        let mut state = Self {
            items,
            next_id: max_id + 1,
        };
        state.sort();
        state
    }

    pub fn save(&self, dir: &Path) {
        let body: String = self
            .items
            .iter()
            .map(|r| {
                format!(
                    "{}\t{}\t{}\t{}\t{}\n",
                    r.id,
                    r.due_at,
                    if r.done { "1" } else { "0" },
                    r.kind.as_str(),
                    r.text.replace(['\t', '\n', '\r'], " ")
                )
            })
            .collect();
        let _ = atomic_write(&dir.join(REMINDERS_FILE), body.as_bytes());
    }

    /// Adds an item of the given kind. Only `Reminder` parses a leading `15m`/`14:30` time token.
    pub fn add_typed(&mut self, kind: EntryKind, input: &str, offset_secs: i64) -> Option<ReminderItem> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return None;
        }
        let now = now_secs();
        let (due_at, text) = if kind == EntryKind::Reminder {
            if let Some((tok, rest)) = trimmed.split_once(' ') {
                if let Some(secs) = parse_duration_secs(tok) {
                    (now + secs as i64, rest.trim().to_string())
                } else if let Some(ts) = parse_hhmm_next(tok, now, offset_secs) {
                    (ts, rest.trim().to_string())
                } else {
                    (0, trimmed.to_string())
                }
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
            kind,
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

    pub fn add_from_input(&mut self, input: &str, offset_secs: i64) -> Option<ReminderItem> {
        self.add_typed(EntryKind::Reminder, input, offset_secs)
    }

    pub fn toggle_done(&mut self, id: u64) -> bool {
        if let Some(r) = self.items.iter_mut().find(|r| r.id == id) {
            r.done = !r.done;
            self.sort();
            return true;
        }
        false
    }

    pub fn delete(&mut self, id: u64) -> bool {
        let before = self.items.len();
        self.items.retain(|r| r.id != id);
        self.items.len() != before
    }

    pub fn clear_done(&mut self) -> bool {
        self.clear_done_kind(None)
    }

    pub fn clear_done_kind(&mut self, kind: Option<EntryKind>) -> bool {
        let before = self.items.len();
        self.items
            .retain(|r| !r.done || kind.is_some_and(|k| r.kind != k));
        self.items.len() != before
    }

    pub fn get_text(&self, id: u64) -> Option<String> {
        self.items.iter().find(|r| r.id == id).map(|r| r.text.clone())
    }

    pub fn has_done(&self) -> bool {
        self.items.iter().any(|r| r.done)
    }

    pub fn active_actionable_count(&self) -> usize {
        self.items
            .iter()
            .filter(|r| !r.done && r.kind != EntryKind::Note)
            .count()
    }

    /// Nearest undone reminder or to-do (plain notes stay on the Tasks tab only).
    pub fn top_active(&self) -> Option<&ReminderItem> {
        self.items
            .iter()
            .find(|r| !r.done && r.kind != EntryKind::Note)
    }

    /// Milliseconds until the nearest upcoming (future) undone timed reminder, if any.
    pub fn next_timer_ms(&self) -> Option<u32> {
        let now = now_secs();
        let next = self
            .items
            .iter()
            .filter(|r| !r.done && r.kind == EntryKind::Reminder && r.due_at > now)
            .map(|r| r.due_at)
            .min()?;
        let delta_s = (next - now).max(1);
        // Clamp to 12 hours so SetTimer never overflows signed 32-bit ticks.
        Some((delta_s.min(43_200) as u32) * 1000)
    }

    pub fn due_now_items(&self) -> Vec<ReminderItem> {
        let now = now_secs();
        self.items
            .iter()
            .filter(|r| !r.done && r.kind == EntryKind::Reminder && r.due_at > 0 && r.due_at <= now)
            .cloned()
            .collect()
    }

    fn sort(&mut self) {
        self.items.sort_by_key(|r| {
            let group = match (r.done, r.kind) {
                (false, EntryKind::Reminder) if r.due_at > 0 => 0,
                (false, EntryKind::Reminder) => 1,
                (false, EntryKind::Todo) => 2,
                (false, EntryKind::Note) => 3,
                (true, _) => 4,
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
