//! Opt-in, event-driven (`WM_CLIPBOARDUPDATE`), memory-only clipboard history.
//! Strictly skips password-manager and cloud-excluded entries. Never writes to disk.
use std::sync::OnceLock;
use windows::core::w;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, GetClipboardData, IsClipboardFormatAvailable,
    OpenClipboard, RegisterClipboardFormatW, RemoveClipboardFormatListener,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::CF_UNICODETEXT;

const MAX_CLIP_ITEMS: usize = 25;
const MAX_CLIP_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug)]
pub struct ClipboardEntry {
    pub text: String,
    pub preview: String,
    pub pinned: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ClipboardState {
    pub items: Vec<ClipboardEntry>,
    pub listening: bool,
}

struct PrivacyFormats {
    exclude_monitor: u32,
    can_history: u32,
    viewer_ignore: u32,
    cloud_exclude: u32,
}

static PRIVACY_FMTS: OnceLock<PrivacyFormats> = OnceLock::new();

fn privacy_formats() -> &'static PrivacyFormats {
    PRIVACY_FMTS.get_or_init(|| unsafe {
        PrivacyFormats {
            exclude_monitor: RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")),
            can_history: RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")),
            viewer_ignore: RegisterClipboardFormatW(w!("Clipboard Viewer Ignore")),
            cloud_exclude: RegisterClipboardFormatW(w!("CanUploadToCloudClipboard")),
        }
    })
}

fn is_sensitive_clipboard() -> bool {
    let f = privacy_formats();
    unsafe {
        if f.exclude_monitor != 0 && IsClipboardFormatAvailable(f.exclude_monitor).is_ok() {
            return true;
        }
        if f.viewer_ignore != 0 && IsClipboardFormatAvailable(f.viewer_ignore).is_ok() {
            return true;
        }
        // Check DWORD flag `CanIncludeInClipboardHistory == 0`.
        for fmt in [f.can_history, f.cloud_exclude] {
            if fmt != 0 && IsClipboardFormatAvailable(fmt).is_ok() {
                if let Ok(h) = GetClipboardData(fmt) {
                    let gmem = windows::Win32::Foundation::HGLOBAL(h.0);
                    let p = GlobalLock(gmem) as *const u32;
                    if !p.is_null() {
                        let allowed = *p;
                        let _ = GlobalUnlock(gmem);
                        if allowed == 0 {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

fn make_preview(text: &str) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut s: String = flat.chars().take(72).collect();
    if flat.chars().count() > 72 {
        s.push('…');
    }
    s
}

impl ClipboardState {
    pub fn sync_listener(&mut self, hwnd: HWND, enabled: bool) {
        if enabled && !self.listening {
            if unsafe { AddClipboardFormatListener(hwnd) }.is_ok() {
                self.listening = true;
            }
        } else if !enabled && self.listening {
            unsafe {
                let _ = RemoveClipboardFormatListener(hwnd);
            }
            self.listening = false;
            self.items.clear();
        }
    }

    pub fn capture(&mut self, hwnd: HWND) -> bool {
        if !self.listening {
            return false;
        }
        let text = unsafe {
            if OpenClipboard(hwnd).is_err() {
                return false;
            }
            let out = if is_sensitive_clipboard() || IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_err() {
                None
            } else if let Ok(h) = GetClipboardData(CF_UNICODETEXT.0 as u32) {
                let gmem = windows::Win32::Foundation::HGLOBAL(h.0);
                let ptr = GlobalLock(gmem) as *const u16;
                if ptr.is_null() {
                    None
                } else {
                    let max_units = MAX_CLIP_BYTES / 2;
                    let mut len = 0usize;
                    while len < max_units && *ptr.add(len) != 0 {
                        len += 1;
                    }
                    let slice = std::slice::from_raw_parts(ptr, len);
                    let s = String::from_utf16_lossy(slice);
                    let _ = GlobalUnlock(gmem);
                    Some(s)
                }
            } else {
                None
            };
            let _ = CloseClipboard();
            out
        };
        let Some(text) = text else { return false };
        if text.trim().is_empty() {
            return false;
        }
        self.push_text(text)
    }

    fn push_text(&mut self, text: String) -> bool {
        if let Some(pos) = self.items.iter().position(|e| e.text == text) {
            let entry = self.items.remove(pos);
            self.items.insert(0, entry);
            return pos != 0;
        }
        let preview = make_preview(&text);
        self.items.insert(
            0,
            ClipboardEntry {
                text,
                preview,
                pinned: false,
            },
        );
        while self.items.len() > MAX_CLIP_ITEMS {
            if let Some(pos) = self.items.iter().rposition(|e| !e.pinned) {
                self.items.remove(pos);
            } else {
                self.items.pop();
            }
        }
        true
    }

    pub fn toggle_pin(&mut self, idx: usize) -> bool {
        if let Some(e) = self.items.get_mut(idx) {
            e.pinned = !e.pinned;
            return true;
        }
        false
    }

    pub fn clear_unpinned(&mut self) {
        self.items.retain(|e| e.pinned);
    }
}
