//! On-demand Focus / Pomodoro timer. `SetTimer` runs only while active; killed immediately at rest (0% idle CPU).
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default)]
pub struct FocusTimer {
    total_secs: u64,
    end_at: Option<Instant>,
    paused_left_secs: Option<u64>,
    pub label: String,
}

impl FocusTimer {
    pub fn start(&mut self, secs: u64, label: String) {
        let secs = secs.clamp(1, 86_400);
        self.total_secs = secs;
        self.end_at = Some(Instant::now() + Duration::from_secs(secs));
        self.paused_left_secs = None;
        self.label = label;
    }

    pub fn stop(&mut self) {
        self.total_secs = 0;
        self.end_at = None;
        self.paused_left_secs = None;
        self.label.clear();
    }

    pub fn is_running(&self) -> bool {
        self.end_at.is_some()
    }

    pub fn is_active(&self) -> bool {
        self.end_at.is_some() || self.paused_left_secs.is_some()
    }

    pub fn toggle_pause(&mut self) -> bool {
        if let Some(end) = self.end_at.take() {
            let left = end.saturating_duration_since(Instant::now()).as_secs();
            if left == 0 {
                self.stop();
                false
            } else {
                self.paused_left_secs = Some(left);
                false
            }
        } else if let Some(left) = self.paused_left_secs.take() {
            self.end_at = Some(Instant::now() + Duration::from_secs(left));
            true
        } else {
            false
        }
    }

    pub fn remaining_secs(&self) -> u64 {
        if let Some(end) = self.end_at {
            let dur = end.saturating_duration_since(Instant::now());
            // Round up so 24:59.2 displays 25:00 -> 24:59 cleanly.
            dur.as_secs() + u64::from(dur.subsec_millis() > 0)
        } else {
            self.paused_left_secs.unwrap_or(0)
        }
    }

    pub fn progress(&self) -> f32 {
        if self.total_secs == 0 {
            return 0.0;
        }
        (self.remaining_secs() as f32 / self.total_secs as f32).clamp(0.0, 1.0)
    }

    /// Returns `true` when the running countdown has reached zero (caller should kill timer and chime).
    pub fn check_done(&mut self) -> bool {
        if let Some(end) = self.end_at {
            if Instant::now() >= end {
                self.stop();
                return true;
            }
        }
        false
    }

    pub fn format_mmss(&self) -> String {
        let secs = self.remaining_secs();
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        let s = secs % 60;
        if h > 0 {
            format!("{h}:{m:02}:{s:02}")
        } else {
            format!("{m:02}:{s:02}")
        }
    }
}
