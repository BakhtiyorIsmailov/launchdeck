use crate::config::{expand_env, resolve_in_path, which_exists, wide_null, ItemConfig, ItemKind};
use std::env;
use std::path::Path;
use std::ptr;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};

fn shell_exec(hwnd: HWND, verb: &str, file: &str, args: &str, workdir: &str) -> Result<(), String> {
    shell_exec_show(hwnd, verb, file, args, workdir, SW_SHOWNORMAL)
}

fn shell_exec_show(
    hwnd: HWND,
    verb: &str,
    file: &str,
    args: &str,
    workdir: &str,
    show: windows::Win32::UI::WindowsAndMessaging::SHOW_WINDOW_CMD,
) -> Result<(), String> {
    let v = wide_null(verb);
    let f = wide_null(file);
    let a = if args.is_empty() {
        None
    } else {
        Some(wide_null(args))
    };
    let w = if workdir.is_empty() {
        None
    } else {
        Some(wide_null(workdir))
    };

    let res = unsafe {
        ShellExecuteW(
            hwnd,
            PCWSTR(v.as_ptr()),
            PCWSTR(f.as_ptr()),
            a.as_ref()
                .map(|b| PCWSTR(b.as_ptr()))
                .unwrap_or(PCWSTR::null()),
            w.as_ref()
                .map(|b| PCWSTR(b.as_ptr()))
                .unwrap_or(PCWSTR::null()),
            show,
        )
    };
    if (res.0 as isize) <= 32 {
        Err(format!("Failed to launch '{file}' (code {})", res.0 as isize))
    } else {
        Ok(())
    }
}

pub fn open_url_safe(hwnd: HWND, url: &str) -> Result<(), String> {
    let u = url.trim();
    if !(u.starts_with("https://") || u.starts_with("http://")) {
        return Err("Refusing non-HTTP URL".to_string());
    }
    shell_exec(hwnd, "open", u, "", "")
}

pub fn launch_item(hwnd: HWND, item: &ItemConfig, terminal_pref: &str) -> Result<(), String> {
    let target = expand_env(item.target.trim());
    let args = expand_env(item.args.trim());
    let workdir = expand_env(item.workdir.trim());

    match item.kind {
        ItemKind::System => match target.as_str() {
            "builtin:lock" => {
                unsafe { LockWorkStation() }.map_err(|e| format!("Lock failed: {e}"))?;
                Ok(())
            }
            "builtin:explorer" => shell_exec(hwnd, "open", "explorer.exe", "", &workdir),
            "builtin:terminal" => launch_terminal(hwnd, terminal_pref, "", &workdir),
            "builtin:settings" => shell_exec(hwnd, "open", "ms-settings:", "", ""),
            "builtin:taskmgr" => shell_exec(hwnd, "open", "taskmgr.exe", "", ""),
            "builtin:control" => shell_exec(hwnd, "open", "control.exe", "", ""),
            "builtin:run" => shell_exec(hwnd, "open", "explorer.exe", "shell:::{2559a1f3-21d7-11d4-bdaf-00c04f60b9f0}", ""),
            other => shell_exec(hwnd, "open", other, &args, &workdir),
        },
        ItemKind::Uwp => {
            let folder_arg = if target.to_ascii_lowercase().starts_with("shell:") {
                target
            } else {
                format!("shell:AppsFolder\\{target}")
            };
            shell_exec(hwnd, "open", "explorer.exe", &folder_arg, "")
        }
        ItemKind::Url => shell_exec(hwnd, "open", &target, "", ""),
        ItemKind::Cli => {
            let cmd = if target.contains(' ') && !target.starts_with('"') {
                if args.is_empty() {
                    format!("& \"{target}\"")
                } else {
                    format!("& \"{target}\" {args}")
                }
            } else if args.is_empty() {
                target
            } else {
                format!("{target} {args}")
            };
            launch_terminal(hwnd, terminal_pref, &cmd, &workdir)
        }
        ItemKind::App => {
            let t_low = target.to_ascii_lowercase();
            let a_norm: String = args.split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_lowercase();
            // Hide helper wrapper consoles (`cmd /C ...` and `powershell -WindowStyle Hidden` / `-w hidden`).
            let hide_wrapper = (t_low.ends_with("cmd.exe") && (a_norm.contains("/c ") || a_norm.starts_with("/c")))
                || ((t_low.ends_with("powershell.exe") || t_low.ends_with("pwsh.exe"))
                    && (a_norm.contains("-windowstyle hidden") || a_norm.contains("-w hidden")));
            let show = if hide_wrapper { SW_HIDE } else { SW_SHOWNORMAL };
            shell_exec_show(hwnd, "open", &target, &args, &workdir, show)
        }
    }
}

pub fn launch_item_admin(hwnd: HWND, item: &ItemConfig, terminal_pref: &str) -> Result<(), String> {
    let target = expand_env(item.target.trim());
    let args = expand_env(item.args.trim());
    let workdir = expand_env(item.workdir.trim());

    match item.kind {
        ItemKind::App | ItemKind::System => shell_exec(hwnd, "runas", &target, &args, &workdir),
        ItemKind::Cli => {
            let shell = if which_exists("pwsh") {
                "pwsh.exe"
            } else {
                "powershell.exe"
            };
            let full = if args.is_empty() {
                format!("-NoExit -Command \"{target}\"")
            } else {
                format!("-NoExit -Command \"{target} {args}\"")
            };
            let _ = terminal_pref;
            shell_exec(hwnd, "runas", shell, &full, &workdir)
        }
        _ => launch_item(hwnd, item, terminal_pref),
    }
}

pub fn launch_terminal(
    hwnd: HWND,
    terminal_pref: &str,
    command: &str,
    workdir: &str,
) -> Result<(), String> {
    let default_dir = if workdir.is_empty() {
        env::var("USERPROFILE").unwrap_or_else(|_| "C:\\".to_string())
    } else {
        workdir.to_string()
    };

    let pref = terminal_pref.trim().to_ascii_lowercase();
    let shell_bin = if pref == "powershell" || !which_exists("pwsh") {
        "powershell.exe"
    } else if pref == "cmd" {
        "cmd.exe"
    } else {
        "pwsh.exe"
    };

    if which_exists("wt") && pref != "cmd-legacy" {
        let wt_args = if command.is_empty() {
            format!("-d \"{default_dir}\"")
        } else if shell_bin == "cmd.exe" {
            format!("-d \"{default_dir}\" cmd /k \"{command}\"")
        } else {
            let escaped = command.replace('"', "\\\"");
            format!("-d \"{default_dir}\" {shell_bin} -NoExit -Command \"{escaped}\"")
        };
        if shell_exec(hwnd, "open", "wt.exe", &wt_args, &default_dir).is_ok() {
            return Ok(());
        }
    }

    if command.is_empty() {
        shell_exec(hwnd, "open", shell_bin, "", &default_dir)
    } else if shell_bin == "cmd.exe" {
        shell_exec(hwnd, "open", "cmd.exe", &format!("/k {command}"), &default_dir)
    } else {
        let args = format!("-NoExit -Command \"{command}\"");
        shell_exec(hwnd, "open", shell_bin, &args, &default_dir)
    }
}

pub fn open_file_location(hwnd: HWND, item: &ItemConfig) -> Result<(), String> {
    let target = expand_env(item.target.trim());
    if target.is_empty() || item.kind == ItemKind::Url || item.kind == ItemKind::Uwp {
        return Err("No local file path for this entry".to_string());
    }
    let resolved = if Path::new(&target).exists() {
        target
    } else {
        resolve_in_path(&target).ok_or_else(|| format!("File not found: {target}"))?
    };
    shell_exec(
        hwnd,
        "open",
        "explorer.exe",
        &format!("/select,\"{resolved}\""),
        "",
    )
}

pub fn open_in_editor(hwnd: HWND, path: &Path) -> Result<(), String> {
    let p = path.to_string_lossy().to_string();
    if shell_exec(hwnd, "open", &p, "", "").is_ok() {
        return Ok(());
    }
    shell_exec(hwnd, "open", "notepad.exe", &format!("\"{p}\""), "")
}

pub fn command_string(item: &ItemConfig) -> String {
    let target = expand_env(item.target.trim());
    let args = expand_env(item.args.trim());
    if args.is_empty() {
        target
    } else {
        format!("{target} {args}")
    }
}

pub fn open_web_search(hwnd: HWND, query: &str) -> Result<(), String> {
    let encoded: String = query
        .trim()
        .bytes()
        .flat_map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => vec![b as char],
            b' ' => vec!['+'],
            other => format!("%{other:02X}").chars().collect(),
        })
        .collect();
    if encoded.is_empty() {
        return Err("Empty search query".to_string());
    }
    shell_exec(hwnd, "open", &format!("https://duckduckgo.com/?q={encoded}"), "", "")
}

pub fn copy_text_to_clipboard(hwnd: HWND, text: &str) -> Result<(), String> {
    let wide: Vec<u16> = HSTRING::from(text).as_wide().iter().copied().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * 2;
    unsafe {
        OpenClipboard(hwnd).map_err(|e| format!("OpenClipboard failed: {e}"))?;
        let _ = EmptyClipboard();
        let hmem = match GlobalAlloc(GMEM_MOVEABLE, bytes) {
            Ok(h) => h,
            Err(e) => {
                let _ = CloseClipboard();
                return Err(format!("GlobalAlloc failed: {e}"));
            }
        };
        let ptr = GlobalLock(hmem) as *mut u16;
        if ptr.is_null() {
            let _ = GlobalFree(hmem);
            let _ = CloseClipboard();
            return Err("GlobalLock failed".to_string());
        }
        ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        let _ = GlobalUnlock(hmem);
        if SetClipboardData(CF_UNICODETEXT.0 as u32, HANDLE(hmem.0)).is_err() {
            let _ = GlobalFree(hmem);
            let _ = CloseClipboard();
            return Err("SetClipboardData failed".to_string());
        }
        let _ = CloseClipboard();
    }
    Ok(())
}
