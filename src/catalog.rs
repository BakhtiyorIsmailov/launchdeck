use crate::config::{ItemConfig, ItemKind};
use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{
    FOLDERID_CommonPrograms, FOLDERID_Programs, SHGetKnownFolderPath, KF_FLAG_DEFAULT,
};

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

pub fn scan_all_apps() -> Vec<ItemConfig> {
    let roots = collect_start_menu_roots();
    let mut raw = Vec::new();
    for root in &roots {
        walk_shortcuts(root, root, 0, &mut raw);
    }
    raw.sort_by(|a, b| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()));

    let mut seen = HashSet::new();
    let mut items = Vec::with_capacity(raw.len());
    for (name, folder, path) in raw {
        let key = name.to_ascii_lowercase();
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
