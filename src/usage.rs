use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Default)]
pub struct WindowUsage {
    pub is_quota: bool,
    pub pct_used: Option<f64>,
    pub pct_left: Option<f64>,
    pub global_share_pct: Option<f64>,
    pub total_tokens: f64,
    pub active_tokens: f64,
    /// Epoch seconds, 0 when unknown.
    pub reset_at: i64,
    /// The account was used after this reading was taken.
    pub stale: bool,
    /// Percent left per model pool (`G` Gemini, `C` Claude and GPT), only when there are two.
    pub pools: Vec<(String, f64)>,
}

#[derive(Clone, Debug, Default)]
pub struct AccountUsage {
    pub label: String,
    pub provider: String,
    pub short_label: String,
    pub match_items: Vec<String>,
    pub five_hour: WindowUsage,
    pub weekly: WindowUsage,
    pub daily_tokens: f64,
    pub monthly_tokens: f64,
    /// Present for Antigravity cards: `[gemini_5h, gemini_7d, claude_5h, claude_7d]` rendered side-by-side inside one block.
    pub split_pools: Option<[WindowUsage; 4]>,
}

#[derive(Clone, Debug, Default)]
pub struct AgentSession {
    pub title: String,
    pub agent_label: String,
    pub provider: String,
    pub workspace: String,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Default)]
pub struct UsageSnapshot {
    pub online: bool,
    pub warning_pct: f64,
    pub critical_pct: f64,
    pub token_basis: String,
    pub warning_count: u64,
    pub critical_count: u64,
    pub total_1h: f64,
    pub total_5h: f64,
    pub total_1d: f64,
    pub total_7d: f64,
    pub total_30d: f64,
    pub accounts: Vec<AccountUsage>,
    pub note: String,
    /// Epoch seconds when the newest limit reading or snapshot was captured (0 if unknown).
    pub captured_at: i64,
    /// True when showing cached readings before the initial log scan finishes.
    pub from_cache_only: bool,
    /// AI agent sessions active today (local midnight onward), newest first.
    pub today_sessions: Vec<AgentSession>,
}

/// Ordered by severity so the worst of several windows can be picked with `max`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BarKind {
    Share,
    Ok,
    Warning,
    Critical,
}

#[derive(Clone, Debug)]
pub struct UsageDisplay {
    pub text: String,
    pub bar_frac: f32,
    pub bar_kind: BarKind,
}

impl WindowUsage {
    fn quota_text(&self, left: f64, now: i64) -> String {
        let wait = time_until_at(self.reset_at, now);
        let mark = if self.stale { "~" } else { "" };
        if !self.pools.is_empty() {
            let pools: Vec<String> = self.pools.iter().map(|(p, l)| format!("{p} {mark}{}", fmt_pct(*l))).collect();
            // Only the largest unit fits beside two pools.
            let short = wait.as_deref().and_then(|w| w.split(' ').next()).map(|w| format!(" · {w}"));
            return format!("{}{}", pools.join(" · "), short.unwrap_or_default());
        }
        match wait {
            _ if self.stale => format!("~{} left · old", fmt_pct(left)),
            Some(wait) => format!("{} left · {wait}", fmt_pct(left)),
            None => format!("{} left", fmt_pct(left)),
        }
    }

    /// One gauge bar: `% left` for real quotas, otherwise tokens and fleet share.
    pub fn to_bar(&self, warning_pct: f64, critical_pct: f64, token_basis: &str, now: i64) -> UsageDisplay {
        if let (true, Some(left)) = (self.is_quota, self.pct_left) {
            let used = self.pct_used.unwrap_or(100.0 - left);
            return UsageDisplay {
                text: self.quota_text(left, now),
                bar_frac: (left / 100.0).clamp(0.0, 1.0) as f32,
                bar_kind: if used >= critical_pct {
                    BarKind::Critical
                } else if used >= warning_pct {
                    BarKind::Warning
                } else {
                    BarKind::Ok
                },
            };
        }
        let tokens = if token_basis.eq_ignore_ascii_case("active") {
            self.active_tokens
        } else {
            self.total_tokens
        };
        let share = self.global_share_pct.unwrap_or(0.0).clamp(0.0, 100.0);
        UsageDisplay {
            text: if tokens > 0.0 {
                format!("{} · {} shr", fmt_tokens(tokens), fmt_pct(share))
            } else {
                "0 tok".to_string()
            },
            bar_frac: (share / 100.0) as f32,
            bar_kind: BarKind::Share,
        }
    }
}

impl AccountUsage {
    /// Returns `(gemini_min_left, claude_min_left)` across 5H and 7D when an account has both pools.
    pub fn pool_split(&self) -> Option<(f64, f64)> {
        if let Some([g5, g7, c5, c7]) = &self.split_pools {
            let g = [g5, g7].iter().filter(|w| w.is_quota).filter_map(|w| w.pct_left).reduce(f64::min)?;
            let c = [c5, c7].iter().filter(|w| w.is_quota).filter_map(|w| w.pct_left).reduce(f64::min)?;
            return Some((g, c));
        }
        let mut g_min: Option<f64> = None;
        let mut c_min: Option<f64> = None;
        for w in [&self.five_hour, &self.weekly] {
            for (k, v) in &w.pools {
                if k == "G" {
                    g_min = Some(g_min.map_or(*v, |cur| cur.min(*v)));
                } else if k == "C" {
                    c_min = Some(c_min.map_or(*v, |cur| cur.min(*v)));
                }
            }
        }
        Some((g_min?, c_min?))
    }

    pub fn to_display(&self, warning_pct: f64, critical_pct: f64, token_basis: &str) -> UsageDisplay {
        let use_active = token_basis.eq_ignore_ascii_case("active");
        let w5 = &self.five_hour;
        let ww = &self.weekly;
        let tok5 = if use_active { w5.active_tokens } else { w5.total_tokens };

        if let Some((g_left, c_left)) = self.pool_split() {
            let g_used = (100.0 - g_left).clamp(0.0, 100.0);
            // Main indicator follows Gemini's own limit only (Claude/GPT does not change its color).
            let kind = if g_used >= critical_pct {
                BarKind::Critical
            } else if g_used >= warning_pct {
                BarKind::Warning
            } else {
                BarKind::Ok
            };
            return UsageDisplay {
                text: format!("G {} · C {}", fmt_pct(g_left), fmt_pct(c_left)),
                bar_frac: (g_left / 100.0).clamp(0.0, 1.0) as f32,
                bar_kind: kind,
            };
        }

        if w5.is_quota {
            if let Some(left) = w5.pct_left {
                let mut bar_left = left;
                let mut used = w5.pct_used.unwrap_or((100.0 - left).clamp(0.0, 100.0));
                let mut text = format!("5H {} left", fmt_pct(left));
                if ww.is_quota {
                    if let Some(wleft) = ww.pct_left {
                        let wused = ww.pct_used.unwrap_or((100.0 - wleft).clamp(0.0, 100.0));
                        if wused > used {
                            used = wused;
                            bar_left = wleft;
                        }
                        text.push_str(&format!(" · 7D {}", fmt_pct(wleft)));
                    }
                } else if tok5 > 0.0 {
                    text.push_str(&format!(" · {}", fmt_tokens(tok5)));
                }
                let kind = if used >= critical_pct {
                    BarKind::Critical
                } else if used >= warning_pct {
                    BarKind::Warning
                } else {
                    BarKind::Ok
                };
                return UsageDisplay {
                    text,
                    bar_frac: (bar_left / 100.0).clamp(0.0, 1.0) as f32,
                    bar_kind: kind,
                };
            }
        }

        // DeepAI Code uses a daily Theos balance (tracked server-side, not 5H/7D quotas).
        if self.provider == "deepai" {
            let text = if self.daily_tokens > 0.0 || self.monthly_tokens > 0.0 {
                format!("24H {} · 30D {}", fmt_tokens(self.daily_tokens), fmt_tokens(self.monthly_tokens))
            } else {
                "24H 0 tok (idle)".to_string()
            };
            return UsageDisplay {
                text,
                bar_frac: (w5.global_share_pct.unwrap_or(0.0).clamp(0.0, 100.0) / 100.0) as f32,
                bar_kind: BarKind::Share,
            };
        }

        // Uncapped local account: show honest token usage & fleet share % (never invent a quota limit).
        let share = w5.global_share_pct.unwrap_or(0.0).clamp(0.0, 100.0);
        let text = if tok5 > 0.0 {
            format!("5H {} · {} shr", fmt_tokens(tok5), fmt_pct(share))
        } else if self.daily_tokens > 0.0 {
            format!("5H 0 · 1D {}", fmt_tokens(self.daily_tokens))
        } else if self.monthly_tokens > 0.0 {
            format!("5H 0 · 30D {}", fmt_tokens(self.monthly_tokens))
        } else {
            "5H 0 tok (idle)".to_string()
        };
        UsageDisplay {
            text,
            bar_frac: (share / 100.0).clamp(0.0, 1.0) as f32,
            bar_kind: BarKind::Share,
        }
    }
}

/// Days from 1970-01-01 to a calendar date (proleptic Gregorian, years after 0).
pub const fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y / 400;
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}
// Checked at compile time, because Smart App Control blocks test executables here.
const _: () = assert!(days_from_civil(1970, 1, 1) == 0);
const _: () = assert!(days_from_civil(2026, 12, 20) == 20807);
const _: () = assert!(days_from_civil(2028, 3, 1) == 21244);

/// Calendar date for a day number counted from 1970-01-01.
pub const fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
}
const _: () = assert!(matches!(civil_from_days(20807), (2026, 12, 20)));

pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Time left until an epoch-second timestamp relative to `now`; `None` if past or unknown.
pub fn time_until_short_at(at: i64, now: i64) -> Option<String> {
    let mins = (at - now) / 60;
    if at <= now {
        None
    } else if mins >= 1_440 {
        let d = mins / 1_440;
        let h = (mins % 1_440) / 60;
        if h > 0 { Some(format!("{d}d{h}h")) } else { Some(format!("{d}d")) }
    } else if mins >= 60 {
        Some(format!("{}h", mins / 60))
    } else {
        Some(format!("{}m", mins.max(1)))
    }
}

fn time_until_at(at: i64, now: i64) -> Option<String> {
    let mins = (at - now) / 60;
    if at <= now {
        None
    } else if mins >= 1_440 {
        Some(format!("{}d {}h", mins / 1_440, mins % 1_440 / 60))
    } else if mins >= 60 {
        Some(format!("{}h {}m", mins / 60, mins % 60))
    } else {
        Some(format!("{}m", mins.max(1)))
    }
}

pub fn fmt_pct(v: f64) -> String {
    let clamped = v.clamp(0.0, 100.0);
    if (clamped - clamped.round()).abs() < 0.05 {
        format!("{}%", clamped.round() as i64)
    } else {
        format!("{clamped:.1}%")
    }
}

pub fn fmt_tokens(n: f64) -> String {
    if n >= 1_000_000_000.0 {
        format!("{:.2}B", n / 1_000_000_000.0)
    } else if n >= 1_000_000.0 {
        let m = n / 1_000_000.0;
        if m >= 100.0 {
            format!("{m:.0}M")
        } else {
            format!("{m:.1}M")
        }
    } else if n >= 1_000.0 {
        let k = n / 1_000.0;
        if k >= 100.0 {
            format!("{k:.0}K")
        } else {
            format!("{k:.1}K")
        }
    } else {
        format!("{}", n.round() as i64)
    }
}

/// Strips split-pool card suffixes (` · Gemini`, ` · Claude/GPT`) to get the base account label.
pub fn base_account_label(label: &str) -> &str {
    let t = label.trim();
    t.strip_suffix(" · Gemini")
        .or_else(|| t.strip_suffix(" · Claude/GPT"))
        .unwrap_or(t)
}

/// Matches a LaunchDeck card name on the Tools page to a monitored account label (preferring Gemini when split).
pub fn match_account_for_item<'a>(
    snap: &'a UsageSnapshot,
    item_name: &str,
) -> Option<&'a AccountUsage> {
    if !snap.online {
        return None;
    }
    let name = item_name.trim().to_ascii_lowercase();
    if let Some(explicit) = snap.accounts.iter().find(|a| {
        a.match_items
            .iter()
            .any(|m| m.trim().eq_ignore_ascii_case(&name))
    }) {
        return Some(explicit);
    }
    let target_labels: &[&str] = match name.as_str() {
        "claude code" | "claude" => &["claude code"],
        "codex cli" | "chatgpt" | "chatgpt codex" => &["chatgpt codex"],
        "antigravity" | "antigravity cli" | "antigravity ide" | "antigravity 1" => {
            &["antigravity 1", "antigravity"]
        }
        "opencode" | "opencode desktop" => &["opencode"],
        "deepai code" => &["deepai code"],
        "lm studio" | "lm studio cli" => &["lm studio"],
        "gemini" | "gemini cli" => &["gemini cli"],
        _ => return None,
    };
    snap.accounts
        .iter()
        .find(|a| {
            let base = base_account_label(&a.label).to_ascii_lowercase();
            target_labels.contains(&base.as_str())
        })
}

/// Ordered LaunchDeck tile names (Desktop app first, CLI second) for a monitored account label.
pub fn preferred_item_names(account_label: &str) -> &'static [&'static str] {
    match base_account_label(account_label).to_ascii_lowercase().as_str() {
        "claude code" => &["Claude", "Claude Code"],
        "chatgpt codex" => &["ChatGPT", "Codex CLI"],
        "antigravity 1" | "antigravity" => &["Antigravity", "Antigravity CLI"],
        "opencode" => &["OpenCode Desktop", "OpenCode"],
        "deepai code" => &["DeepAI Code"],
        "lm studio" => &["LM Studio", "LM Studio CLI"],
        "gemini cli" => &["Gemini CLI"],
        _ => &[],
    }
}

/// Picks the configured account with the highest active `min(5H, 7D)` `% left` (pure-Gemini for Antigravity).
pub fn best_headroom_hint(snap: &UsageSnapshot) -> Option<String> {
    if !snap.online {
        return None;
    }
    let mut best: Option<(&str, f64)> = None;
    for acc in &snap.accounts {
        let min_left = if let Some((g_left, _)) = acc.pool_split() {
            Some(g_left)
        } else {
            [&acc.five_hour, &acc.weekly]
                .iter()
                .filter(|w| w.is_quota)
                .filter_map(|w| w.pct_left)
                .reduce(f64::min)
        };
        if let Some(left) = min_left {
            if best.is_none_or(|(_, b)| left > b) {
                best = Some((base_account_label(&acc.label), left));
            }
        }
    }
    best.map(|(lbl, left)| format!("Best headroom: {lbl} ({} left)", fmt_pct(left)))
}

pub fn fleet_banner_text(snap: &UsageSnapshot) -> String {
    // A check in progress, or why one failed, takes the whole line.
    if !snap.note.is_empty() {
        return snap.note.clone();
    }
    let mut parts = vec![
        format!("5H: {} tok", fmt_tokens(snap.total_5h)),
        format!("7D: {}", fmt_tokens(snap.total_7d)),
    ];
    if snap.critical_count > 0 {
        parts.push(format!("{} critical", snap.critical_count));
    } else if snap.warning_count > 0 {
        parts.push(format!("{} warning", snap.warning_count));
    }
    for acc in &snap.accounts {
        let short = if !acc.short_label.trim().is_empty() {
            acc.short_label.trim().to_string()
        } else {
            match base_account_label(&acc.label).to_ascii_lowercase().as_str() {
                "chatgpt codex" => "Codex".to_string(),
                "claude code" => "Claude".to_string(),
                "antigravity 1" | "antigravity" => "AG1".to_string(),
                _ => continue,
            }
        };
        let left = if let Some((g_left, _)) = acc.pool_split() {
            Some(g_left)
        } else if acc.five_hour.is_quota && acc.five_hour.pct_left.is_some() {
            acc.five_hour.pct_left
        } else if acc.weekly.is_quota {
            acc.weekly.pct_left
        } else {
            None
        };
        if let Some(l) = left {
            parts.push(format!("{short} {}", fmt_pct(l)));
        }
    }
    parts.join(" · ")
}

/// Compact pill tuple for the Dynamic Island: `(short_label, window_tag, value_text, bar_frac, kind)`.
/// Uses configured `short_label` when present; otherwise falls back to standard provider slots.
pub fn island_pills(snap: &UsageSnapshot) -> (Vec<(String, &'static str, String, f32, BarKind)>, BarKind) {
    fn pick_window(acc: &AccountUsage) -> Option<(&WindowUsage, &'static str)> {
        let h5 = (acc.five_hour.is_quota && acc.five_hour.pct_left.is_some()).then_some(&acc.five_hour);
        let d7 = (acc.weekly.is_quota && acc.weekly.pct_left.is_some()).then_some(&acc.weekly);
        match (h5, d7) {
            (Some(a), Some(b)) => {
                // Show the tighter binding window so an exhausted weekly quota is never hidden behind 5H %.
                let a_used = a.pct_used.unwrap_or(100.0 - a.pct_left.unwrap_or(0.0));
                let b_used = b.pct_used.unwrap_or(100.0 - b.pct_left.unwrap_or(0.0));
                if b_used > a_used { Some((b, "7D")) } else { Some((a, "5H")) }
            }
            (Some(a), None) => Some((a, "5H")),
            (None, Some(b)) => Some((b, "7D")),
            (None, None) => None,
        }
    }
    let mut pills = Vec::new();
    let mut worst = BarKind::Share;

    // Collect accounts with either an explicit `short_label` or a recognized default slot.
    let mut entries: Vec<(usize, String, &AccountUsage)> = Vec::new();
    for acc in &snap.accounts {
        let base = base_account_label(&acc.label).to_ascii_lowercase();
        let (rank, short) = if !acc.short_label.trim().is_empty() {
            let s = acc.short_label.trim().to_ascii_uppercase();
            let r = match s.as_str() {
                "CL" => 0,
                "CX" => 1,
                _ if s.starts_with('A') => 2,
                _ => 3,
            };
            (r, s)
        } else {
            match base.as_str() {
                "claude code" => (0, "CL".to_string()),
                "chatgpt codex" => (1, "CX".to_string()),
                "antigravity 1" | "antigravity" => (2, "A1".to_string()),
                _ => continue,
            }
        };
        entries.push((rank, short, acc));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    for (_rank, short, acc) in entries {
        if let Some((g_left, c_left)) = acc.pool_split() {
            let g_clamped = g_left.clamp(0.0, 100.0);
            let c_clamped = c_left.clamp(0.0, 100.0);
            let g_used = 100.0 - g_clamped;
            // Main Island LED & bar follow Gemini's own limit only.
            let kind = if g_used >= snap.critical_pct {
                BarKind::Critical
            } else if g_used >= snap.warning_pct {
                BarKind::Warning
            } else {
                BarKind::Ok
            };
            if kind > worst {
                worst = kind;
            }
            let val_text = format!(
                "G{} C{}",
                fmt_pct(g_clamped).trim_end_matches('%'),
                fmt_pct(c_clamped).trim_end_matches('%')
            );
            pills.push((short, "GC", val_text, (g_clamped / 100.0) as f32, kind));
            continue;
        }
        if let Some((w, tag)) = pick_window(acc) {
            if let Some(left) = w.pct_left {
                let used = w.pct_used.unwrap_or((100.0 - left).clamp(0.0, 100.0));
                let kind = if used >= snap.critical_pct {
                    BarKind::Critical
                } else if used >= snap.warning_pct {
                    BarKind::Warning
                } else {
                    BarKind::Ok
                };
                if kind > worst {
                    worst = kind;
                }
                pills.push((short, tag, fmt_pct(left), (left / 100.0).clamp(0.0, 1.0) as f32, kind));
                continue;
            }
        }
        pills.push((short, "", "—".to_string(), 0.0, BarKind::Share));
    }
    (pills, worst)
}

#[derive(Clone, Debug)]
pub struct IslandWindowBar {
    pub frac: f32,
    pub kind: BarKind,
}

#[derive(Clone, Debug)]
pub struct IslandAccountDual {
    pub short: String,
    pub header_kind: BarKind,
    pub h5: IslandWindowBar,
    pub d7: IslandWindowBar,
}

/// Dual-window (5H hourly above, 7D weekly below) entries for the expanded Dynamic Island.
pub fn island_dual_pills(snap: &UsageSnapshot) -> Vec<IslandAccountDual> {
    let make_bar = |w: &WindowUsage| -> IslandWindowBar {
        if let (true, Some(left)) = (w.is_quota, w.pct_left) {
            let clamped = left.clamp(0.0, 100.0);
            let used = w.pct_used.unwrap_or((100.0 - clamped).clamp(0.0, 100.0));
            let kind = if used >= snap.critical_pct {
                BarKind::Critical
            } else if used >= snap.warning_pct {
                BarKind::Warning
            } else {
                BarKind::Ok
            };
            IslandWindowBar {
                frac: (clamped / 100.0) as f32,
                kind,
            }
        } else {
            IslandWindowBar {
                frac: 0.0,
                kind: BarKind::Share,
            }
        }
    };

    let mut entries: Vec<(usize, String, &AccountUsage)> = Vec::new();
    for acc in &snap.accounts {
        let base = base_account_label(&acc.label).to_ascii_lowercase();
        let (rank, short) = if !acc.short_label.trim().is_empty() {
            let s = acc.short_label.trim().to_ascii_uppercase();
            let r = match s.as_str() {
                "CL" => 0,
                "CX" => 1,
                _ if s.starts_with('A') => 2,
                _ => 3,
            };
            (r, s)
        } else {
            match base.as_str() {
                "claude code" => (0, "CL".to_string()),
                "chatgpt codex" => (1, "CX".to_string()),
                "antigravity 1" | "antigravity" => (2, "A1".to_string()),
                _ => continue,
            }
        };
        entries.push((rank, short, acc));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    entries
        .into_iter()
        .map(|(_rank, short, acc)| {
            if let Some([g5, g7, _c5, _c7]) = &acc.split_pools {
                let h5 = make_bar(g5);
                let d7 = make_bar(g7);
                // Main header indicator strictly follows Gemini's own 5H/7D limits.
                let header_kind = h5.kind.max(d7.kind);
                IslandAccountDual { short, header_kind, h5, d7 }
            } else {
                let h5 = make_bar(&acc.five_hour);
                let d7 = make_bar(&acc.weekly);
                let header_kind = h5.kind.max(d7.kind);
                IslandAccountDual { short, header_kind, h5, d7 }
            }
        })
        .collect()
}

/// Live `(short_label, is_weekly, pct_left, reset_at)` for a target tag like `"CL:5H"`, `"CX:7D"`, or `"A1:7D"`.
/// Uses Gemini's own pool for split-pool Antigravity accounts.
pub fn quota_window_for(snap: &UsageSnapshot, tag: &str) -> Option<(String, bool, f64, i64)> {
    let (short_raw, win_raw) = tag.trim().split_once(':')?;
    let want_short = short_raw.trim().to_ascii_uppercase();
    let weekly = win_raw.trim().eq_ignore_ascii_case("7D");
    for (short, w, is_w) in quota_renew_candidates_raw(snap) {
        if short == want_short && is_w == weekly {
            if let Some(left) = w.pct_left {
                return Some((short, weekly, left.clamp(0.0, 100.0), w.reset_at));
            }
        }
    }
    None
}

/// All active quota windows `(short, is_weekly, pct_left, reset_at)` with a future `reset_at`.
pub fn quota_renew_candidates(snap: &UsageSnapshot) -> Vec<(String, bool, f64, i64)> {
    quota_renew_candidates_raw(snap)
        .into_iter()
        .filter_map(|(short, w, weekly)| {
            let left = w.pct_left?.clamp(0.0, 100.0);
            (w.reset_at > 0).then_some((short, weekly, left, w.reset_at))
        })
        .collect()
}

fn quota_renew_candidates_raw(snap: &UsageSnapshot) -> Vec<(String, &WindowUsage, bool)> {
    let mut out = Vec::new();
    for acc in &snap.accounts {
        let base = base_account_label(&acc.label).to_ascii_lowercase();
        let short = if !acc.short_label.trim().is_empty() {
            acc.short_label.trim().to_ascii_uppercase()
        } else {
            match base.as_str() {
                "claude code" => "CL".to_string(),
                "chatgpt codex" => "CX".to_string(),
                "antigravity 1" | "antigravity" => "A1".to_string(),
                _ => continue,
            }
        };
        let (w5, w7) = if let Some([g5, g7, _, _]) = &acc.split_pools {
            (g5, g7)
        } else {
            (&acc.five_hour, &acc.weekly)
        };
        if w5.is_quota && w5.pct_left.is_some() {
            out.push((short.clone(), w5, false));
        }
        if w7.is_quota && w7.pct_left.is_some() {
            out.push((short, w7, true));
        }
    }
    out
}

/// Human-friendly short age label (e.g. "just now", "4m ago", "2h ago").
pub fn fmt_age(captured_at: i64) -> Option<String> {
    if captured_at <= 0 {
        return None;
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
    let secs = (now - captured_at).max(0);
    if secs < 60 {
        Some("just now".to_string())
    } else if secs < 3_600 {
        Some(format!("{}m ago", secs / 60))
    } else if secs < 86_400 {
        Some(format!("{}h ago", secs / 3_600))
    } else {
        Some(format!("{}d ago", secs / 86_400))
    }
}
