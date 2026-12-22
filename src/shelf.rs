//! Reference-only Drag-and-Drop File Shelf (`WM_DROPFILES`). Never copies or moves files on disk.
use crate::config::{atomic_write, wide_null};
use std::mem::size_of;
use std::path::Path;
use std::ptr;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_HDROP;
use windows::Win32::UI::Shell::{DragFinish, DragQueryFileW, ShellExecuteW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const SHELF_FILE: &str = "shelf.tsv";
const MAX_SHELF_ITEMS: usize = 12;

#[derive(Clone, Debug)]
pub struct ShelfItem {
    pub path: String,
    pub name: String,
    pub pinned: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ShelfState {
    pub items: Vec<ShelfItem>,
}

impl ShelfState {
    pub fn load(dir: &Path) -> Self {
        let mut items = Vec::new();
        if let Ok(body) = std::fs::read_to_string(dir.join(SHELF_FILE)) {
            for line in body.lines() {
                let mut parts = line.splitn(2, '\t');
                let Some(flag) = parts.next() else { continue };
                let Some(path) = parts.next() else { continue };
                let path = path.trim();
                if path.is_empty() || !Path::new(path).exists() {
                    continue;
                }
                let name = Path::new(path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(path)
                    .to_string();
                items.push(ShelfItem {
                    path: path.to_string(),
                    name,
                    pinned: flag == "1",
                });
                if items.len() >= MAX_SHELF_ITEMS {
                    break;
                }
            }
        }
        Self { items }
    }

    pub fn save(&self, dir: &Path) {
        let body: String = self
            .items
            .iter()
            .filter(|it| !it.path.contains('\t') && !it.path.contains('\n') && !it.path.contains('\r'))
            .map(|it| format!("{}\t{}\n", if it.pinned { "1" } else { "0" }, it.path))
            .collect();
        let _ = atomic_write(&dir.join(SHELF_FILE), body.as_bytes());
    }

    pub fn add_paths(&mut self, paths: Vec<String>) -> bool {
        let mut changed = false;
        for raw in paths {
            let p = raw.trim();
            if p.is_empty() || !Path::new(p).exists() {
                continue;
            }
            if self.items.iter().any(|it| it.path.eq_ignore_ascii_case(p)) {
                continue;
            }
            let name = Path::new(p)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(p)
                .to_string();
            self.items.insert(
                0,
                ShelfItem {
                    path: p.to_string(),
                    name,
                    pinned: false,
                },
            );
            changed = true;
            while self.items.len() > MAX_SHELF_ITEMS {
                if let Some(pos) = self.items.iter().rposition(|it| !it.pinned) {
                    self.items.remove(pos);
                } else {
                    self.items.pop();
                }
            }
        }
        changed
    }

    pub fn toggle_pin(&mut self, path: &str) -> bool {
        if let Some(it) = self.items.iter_mut().find(|i| i.path.eq_ignore_ascii_case(path)) {
            it.pinned = !it.pinned;
            return true;
        }
        false
    }

    pub fn remove_path(&mut self, path: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|i| !i.path.eq_ignore_ascii_case(path));
        self.items.len() != before
    }

    pub fn clear_unpinned(&mut self) -> bool {
        let before = self.items.len();
        self.items.retain(|i| i.pinned);
        self.items.len() != before
    }
}

pub fn extract_drop_paths(wparam: usize) -> Vec<String> {
    let hdrop = HDROP(wparam as *mut _);
    let mut paths = Vec::new();
    unsafe {
        let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
        for i in 0..count.min(MAX_SHELF_ITEMS as u32) {
            let len = DragQueryFileW(hdrop, i, None);
            if len == 0 {
                continue;
            }
            let mut buf = vec![0u16; (len + 1) as usize];
            let got = DragQueryFileW(hdrop, i, Some(&mut buf));
            if got > 0 {
                paths.push(String::from_utf16_lossy(&buf[..got as usize]));
            }
        }
        DragFinish(hdrop);
    }
    paths
}

pub fn open_shelf_path(hwnd: HWND, path: &str) -> Result<(), String> {
    let verb = wide_null("open");
    let file = wide_null(path);
    let res = unsafe {
        ShellExecuteW(
            hwnd,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (res.0 as isize) <= 32 {
        Err(format!("Failed to open '{path}'"))
    } else {
        Ok(())
    }
}

/// Copies a single file path onto the clipboard as `CF_HDROP` so Ctrl+V pastes the file directly into any app.
pub fn copy_file_drop_to_clipboard(hwnd: HWND, path: &str) -> Result<(), String> {
    #[repr(C)]
    struct DropFilesHeader {
        p_files: u32,
        pt_x: i32,
        pt_y: i32,
        f_nc: i32,
        f_wide: i32,
    }
    let mut wide = wide_null(path);
    wide.push(0); // double-NUL terminator required by CF_HDROP
    let header_sz = size_of::<DropFilesHeader>();
    let total_bytes = header_sz + wide.len() * 2;
    let hdr = DropFilesHeader {
        p_files: header_sz as u32,
        pt_x: 0,
        pt_y: 0,
        f_nc: 0,
        f_wide: 1,
    };
    unsafe {
        OpenClipboard(hwnd).map_err(|e| format!("OpenClipboard failed: {e}"))?;
        let _ = EmptyClipboard();
        let hmem = match GlobalAlloc(GMEM_MOVEABLE, total_bytes) {
            Ok(h) => h,
            Err(e) => {
                let _ = CloseClipboard();
                return Err(format!("GlobalAlloc failed: {e}"));
            }
        };
        let ptr = GlobalLock(hmem) as *mut u8;
        if ptr.is_null() {
            let _ = GlobalFree(hmem);
            let _ = CloseClipboard();
            return Err("GlobalLock failed".to_string());
        }
        ptr::copy_nonoverlapping(&hdr as *const _ as *const u8, ptr, header_sz);
        ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, ptr.add(header_sz), wide.len() * 2);
        let _ = GlobalUnlock(hmem);
        if SetClipboardData(CF_HDROP.0 as u32, HANDLE(hmem.0)).is_err() {
            let _ = GlobalFree(hmem);
            let _ = CloseClipboard();
            return Err("SetClipboardData(CF_HDROP) failed".to_string());
        }
        let _ = CloseClipboard();
    }
    Ok(())
}
