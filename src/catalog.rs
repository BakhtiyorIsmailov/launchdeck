use crate::config::{ItemConfig, ItemKind};
use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{
    FOLDERID_CommonPrograms, FOLDERID_Programs, IEnumIDList, IShellFolder, SHBindToObject,
    SHGetKnownFolderPath, SHParseDisplayName, KF_FLAG_DEFAULT, SHCONTF_NONFOLDERS, SHGDN_FORPARSING,
    SHGDN_NORMAL,
};
use windows::Win32::UI::Shell::Common::{ITEMIDLIST, STRRET_CSTR, STRRET_OFFSET, STRRET_WSTR};

const SKIP_KEYWORDS: &[&str] = &[
    "uninstall",
    "remove ",
    "readme",
    "read me",
    "release notes",
    "license",
    "commuter",
    "manual",
    "documentation",
    "module docs",
    "faq",
    "on the web",
    "html)",
    "pdf)",
    "help",
    "diagnostics",
    "reset spyder",
    "telemetry log",
    "install additional tools",
    "command line reference",
];

fn known_folder(rfid: &windows::core::GUID) -> Option<PathBuf> {
    unsafe {
        let ptr = SHGetKnownFolderPath(rfid, KF_FLAG_DEFAULT, None).ok()?;
        let s = ptr.to_string().ok();
        CoTaskMemFree(Some(ptr.0 as *const _));
        s.map(PathBuf::from)
    }
}

fn collect_start_menu_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut seen = HashSet::new();

    let mut push = |p: PathBuf| {
        if p.is_dir() {
            let key = p.to_string_lossy().to_ascii_lowercase();
            if seen.insert(key) {
                roots.push(p);
            }
        }
    };

    if let Some(p) = known_folder(&FOLDERID_Programs) {
        push(p);
    }
    if let Some(p) = known_folder(&FOLDERID_CommonPrograms) {
        push(p);
    }
    if let Ok(appdata) = env::var("APPDATA") {
        push(
            PathBuf::from(appdata)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
        );
    }
    if let Ok(program_data) = env::var("PROGRAMDATA") {
        push(
            PathBuf::from(program_data)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
        );
    }
    // Check C:\Users\<name>\AppData\Roaming only if it's the current account's parent differs via PUBLIC/USERNAME.
    if let Ok(username) = env::var("USERNAME") {
        push(
            PathBuf::from(r"C:\Users")
                .join(username)
                .join("AppData")
                .join("Roaming")
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
        );
    }
    roots
}

fn walk_shortcuts(dir: &Path, root: &Path, depth: usize, out: &mut Vec<(String, String, PathBuf)>) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            walk_shortcuts(&path, root, depth + 1, out);
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if ext != "lnk" && ext != "url" {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let lower = stem.to_ascii_lowercase();
        if SKIP_KEYWORDS.iter().any(|kw| lower.contains(kw)) {
            continue;
        }
        let folder = path
            .parent()
            .filter(|p| *p != root)
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or("Apps")
            .to_string();
        if folder.eq_ignore_ascii_case("startup") {
            continue;
        }
        out.push((stem.trim().to_string(), folder, path));
    }
}

fn strret_to_string(sr: &windows::Win32::UI::Shell::Common::STRRET, pidl: *const ITEMIDLIST) -> Option<String> {
    unsafe {
        match sr.uType {
            x if x == STRRET_WSTR.0 as u32 => {
                let ptr = sr.Anonymous.pOleStr;
                if ptr.is_null() {
                    return None;
                }
                let s = ptr.to_string().ok();
                CoTaskMemFree(Some(ptr.0 as *const _));
                s
            }
            x if x == STRRET_CSTR.0 as u32 => {
                let bytes = &sr.Anonymous.cStr;
                let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
                Some(String::from_utf8_lossy(&bytes[..end]).into_owned())
            }
            x if x == STRRET_OFFSET.0 as u32 && !pidl.is_null() => {
                let base = pidl as *const u8;
                let cptr = base.add(sr.Anonymous.uOffset as usize) as *const std::ffi::c_char;
                Some(std::ffi::CStr::from_ptr(cptr).to_string_lossy().into_owned())
            }
            _ => None,
        }
    }
}

fn scan_uwp_apps(out: &mut Vec<ItemConfig>) {
    unsafe {
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        if SHParseDisplayName(windows::core::w!("shell:AppsFolder"), None, &mut pidl, 0, None).is_err()
            || pidl.is_null()
        {
            return;
        }
        let res: windows::core::Result<IShellFolder> = SHBindToObject(None, pidl, None);
        CoTaskMemFree(Some(pidl as *const _));
        let Ok(folder) = res else { return };
        let mut enum_ptr: Option<IEnumIDList> = None;
        if folder.EnumObjects(None, SHCONTF_NONFOLDERS.0 as u32, &mut enum_ptr).is_err() {
            return;
        }
        let Some(en) = enum_ptr else { return };
        let mut child: *mut ITEMIDLIST = std::ptr::null_mut();
        let mut fetched = 0u32;
        while en.Next(std::slice::from_mut(&mut child), Some(&mut fetched)).is_ok() && fetched == 1 && !child.is_null() {
            let mut sr_name = windows::Win32::UI::Shell::Common::STRRET::default();
            let name = folder
                .GetDisplayNameOf(child, SHGDN_NORMAL, &mut sr_name)
                .ok()
                .and_then(|_| strret_to_string(&sr_name, child));
            let mut sr_target = windows::Win32::UI::Shell::Common::STRRET::default();
            let target = folder
                .GetDisplayNameOf(child, SHGDN_FORPARSING, &mut sr_target)
                .ok()
                .and_then(|_| strret_to_string(&sr_target, child));
            CoTaskMemFree(Some(child as *const _));
            child = std::ptr::null_mut();
            if let (Some(name), Some(target)) = (name, target) {
                let name = name.trim().to_string();
                let target = target.trim().to_string();
                // Only add true Package!App UWP entries (Start Menu already covers .lnk desktop apps).
                if name.is_empty() || !target.contains('!') {
                    continue;
                }
                let lower = name.to_ascii_lowercase();
                if SKIP_KEYWORDS.iter().any(|kw| lower.contains(kw)) {
                    continue;
                }
                let badge = make_badge(&name);
                let section = section_letter(&name);
                out.push(ItemConfig {
                    name,
                    subtitle: "Windows App".to_string(),
                    kind: ItemKind::Uwp,
                    target: format!("shell:AppsFolder\\{target}"),
                    args: String::new(),
                    workdir: String::new(),
                    section,
                    badge,
                    accent: String::new(),
                    pinned: false,
                    badge_only: false,
                });
            }
        }
    }
}

pub fn scan_all_apps(include_uwp: bool) -> Vec<ItemConfig> {
    let roots = collect_start_menu_roots();
    let mut raw = Vec::new();
    for root in &roots {
        walk_shortcuts(root, root, 0, &mut raw);
    }
    raw.sort_by(|a, b| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()));

    let mut seen = HashSet::new();
    let mut items = Vec::with_capacity(raw.len());
    for (name, folder, path) in raw {
        let key = format!("{}|{}", name.to_ascii_lowercase(), folder.to_ascii_lowercase());
        if !seen.insert(key) {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let kind = if ext == "url" {
            ItemKind::Url
        } else {
            ItemKind::App
        };
        let badge = make_badge(&name);
        let section = section_letter(&name);
        items.push(ItemConfig {
            name,
            subtitle: folder,
            kind,
            target: path.to_string_lossy().to_string(),
            args: String::new(),
            workdir: String::new(),
            section,
            badge,
            accent: String::new(),
            pinned: false,
            badge_only: false,
        });
    }
    if include_uwp {
        let mut uwp = Vec::new();
        scan_uwp_apps(&mut uwp);
        for it in uwp {
            let key = format!("{}|uwp", it.name.to_ascii_lowercase());
            if seen.insert(key) {
                items.push(it);
            }
        }
        items.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    }
    items
}

pub fn make_badge(name: &str) -> String {
    let words: Vec<&str> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    match words.len() {
        0 => "?".to_string(),
        1 => words[0].chars().take(2).collect::<String>().to_ascii_uppercase(),
        _ => {
            let mut b = String::with_capacity(2);
            if let Some(c) = words[0].chars().next() {
                b.push(c);
            }
            if let Some(c) = words[1].chars().next() {
                b.push(c);
            }
            b.to_ascii_uppercase()
        }
    }
}

fn section_letter(name: &str) -> String {
    match name.chars().next() {
        Some(c) if c.is_ascii_alphabetic() => c.to_ascii_uppercase().to_string(),
        Some(c) if c.is_ascii_digit() => "#".to_string(),
        _ => "Other".to_string(),
    }
}
