//! Zero-crate media detection (Spotify, YouTube/Music, VLC) and global media-key controls.
//! Reads only window titles via `EnumWindows` — zero subprocesses, zero network, zero polling.
use std::path::Path;
use windows::core::PWSTR;
use windows::Win32::Foundation::{BOOL, CloseHandle, HWND, LPARAM};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    keybd_event, KEYEVENTF_KEYUP, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
};

const VK_MEDIA_NEXT: u8 = 0xB0;
const VK_MEDIA_PREV: u8 = 0xB1;
const VK_MEDIA_PLAY_PAUSE: u8 = 0xB3;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MediaInfo {
    pub active: bool,
    pub playing: bool,
    pub source: String,
    pub title: String,
    pub artist: String,
}

impl MediaInfo {
    pub fn has_track(&self) -> bool {
        !self.title.is_empty()
    }

    pub fn display_line(&self) -> String {
        if !self.title.is_empty() && !self.artist.is_empty() {
            format!("{} — {}", self.title, self.artist)
        } else if !self.title.is_empty() {
            self.title.clone()
        } else if !self.source.is_empty() {
            format!("{} (paused)", self.source)
        } else {
            "No active player".to_string()
        }
    }
}

fn send_media_key(vk: u8) {
    unsafe {
        keybd_event(vk, 0, Default::default(), 0);
        keybd_event(vk, 0, KEYEVENTF_KEYUP, 0);
        let _ = VIRTUAL_KEY(vk as u16);
    }
}

pub fn media_prev() {
    send_media_key(VK_MEDIA_PREV);
}

pub fn media_play_pause() {
    send_media_key(VK_MEDIA_PLAY_PAUSE);
}

pub fn media_next() {
    send_media_key(VK_MEDIA_NEXT);
}

struct ScanState {
    spotify: Option<MediaInfo>,
    other: Option<MediaInfo>,
}

fn process_exe_name(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 260];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        if !ok || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        Path::new(&full)
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
    }
}

unsafe extern "system" fn enum_media_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == 0 || pid == std::process::id() {
        return BOOL(1);
    }
    let mut buf = [0u16; 256];
    let n = GetWindowTextW(hwnd, &mut buf);
    if n <= 0 {
        return BOOL(1);
    }
    let title = String::from_utf16_lossy(&buf[..n as usize]);
    let title = title.trim();
    if title.is_empty() {
        return BOOL(1);
    }
    let st = &mut *(lparam.0 as *mut ScanState);

    // Fast path: check Spotify titles first (most accurate live state).
    let Some(exe) = process_exe_name(pid) else {
        return BOOL(1);
    };
    if exe == "spotify.exe" {
        let low = title.to_ascii_lowercase();
        let paused = matches!(low.as_str(), "spotify" | "spotify free" | "spotify premium" | "angle");
        if paused {
            if st.spotify.is_none() {
                st.spotify = Some(MediaInfo {
                    active: true,
                    playing: false,
                    source: "Spotify".to_string(),
                    title: String::new(),
                    artist: String::new(),
                });
            }
        } else if let Some((artist, track)) = title.split_once(" - ") {
            st.spotify = Some(MediaInfo {
                active: true,
                playing: true,
                source: "Spotify".to_string(),
                title: track.trim().to_string(),
                artist: artist.trim().to_string(),
            });
            return BOOL(0); // Playing Spotify wins immediately.
        } else {
            st.spotify = Some(MediaInfo {
                active: true,
                playing: true,
                source: "Spotify".to_string(),
                title: title.to_string(),
                artist: String::new(),
            });
            return BOOL(0);
        }
        return BOOL(1);
    }

    if st.other.is_some() {
        return BOOL(1);
    }

    if exe == "vlc.exe" {
        if let Some(track) = title.strip_suffix(" - VLC media player") {
            let t = track.trim();
            if !t.is_empty() && !t.eq_ignore_ascii_case("VLC media player") {
                st.other = Some(MediaInfo {
                    active: true,
                    playing: true,
                    source: "VLC".to_string(),
                    title: t.to_string(),
                    artist: String::new(),
                });
            }
        }
    } else if matches!(exe.as_str(), "chrome.exe" | "msedge.exe" | "firefox.exe" | "brave.exe" | "opera.exe") {
        let stripped = title
            .strip_suffix(" - Google Chrome")
            .or_else(|| title.strip_suffix(" - Microsoft​ Edge"))
            .or_else(|| title.strip_suffix(" - Microsoft Edge"))
            .or_else(|| title.strip_suffix(" — Mozilla Firefox"))
            .or_else(|| title.strip_suffix(" - Brave"))
            .unwrap_or(title);
        if let Some(name) = stripped.strip_suffix(" - YouTube Music") {
            st.other = Some(MediaInfo {
                active: true,
                playing: true,
                source: "YouTube Music".to_string(),
                title: name.trim().to_string(),
                artist: String::new(),
            });
        } else if let Some(name) = stripped.strip_suffix(" - YouTube") {
            st.other = Some(MediaInfo {
                active: true,
                playing: true,
                source: "YouTube".to_string(),
                title: name.trim().to_string(),
                artist: String::new(),
            });
        }
    }
    BOOL(1)
}

/// Refreshes media state while preserving last-known Spotify track name when paused.
pub fn query_media(prev: &MediaInfo) -> MediaInfo {
    let mut scan = ScanState {
        spotify: None,
        other: None,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_media_cb), LPARAM(&mut scan as *mut _ as isize));
    }
    if let Some(mut sp) = scan.spotify {
        if !sp.playing && sp.title.is_empty() && prev.source == "Spotify" && !prev.title.is_empty() {
            sp.title = prev.title.clone();
            sp.artist = prev.artist.clone();
        }
        return sp;
    }
    if let Some(ot) = scan.other {
        return ot;
    }
    MediaInfo::default()
}
