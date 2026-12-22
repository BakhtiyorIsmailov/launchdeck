//! Pure-Rust search prefix helpers: math (`=`), duration parsing (`t `), and on-demand process listing (`kill `).
use std::mem::size_of;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};

const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
const INVALID_HANDLE_VALUE: isize = -1;

#[repr(C)]
struct ProcessEntry32W {
    dw_size: u32,
    cnt_usage: u32,
    th32_process_id: u32,
    th32_default_heap_id: usize,
    th32_module_id: u32,
    cnt_threads: u32,
    th32_parent_process_id: u32,
    pc_pri_class_base: i32,
    dw_flags: u32,
    sz_exe_file: [u16; 260],
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> HANDLE;
    fn Process32FirstW(h_snapshot: HANDLE, lppe: *mut ProcessEntry32W) -> i32;
    fn Process32NextW(h_snapshot: HANDLE, lppe: *mut ProcessEntry32W) -> i32;
}

/// Lists matching processes on demand (called only while typing `kill ...`). Zero idle CPU.
pub fn list_processes(filter: &str, max: usize) -> Vec<(u32, String)> {
    let q = filter.trim().to_ascii_lowercase();
    let own_pid = std::process::id();
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_invalid() || snap.0 as isize == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut entry = std::mem::zeroed::<ProcessEntry32W>();
        entry.dw_size = size_of::<ProcessEntry32W>() as u32;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let pid = entry.th32_process_id;
                if pid > 4 && pid != own_pid {
                    let end = entry
                        .sz_exe_file
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.sz_exe_file.len());
                    let name = String::from_utf16_lossy(&entry.sz_exe_file[..end]);
                    if q.is_empty() || name.to_ascii_lowercase().contains(&q) || pid.to_string().contains(&q) {
                        out.push((pid, name));
                        if out.len() >= max {
                            break;
                        }
                    }
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out.sort_by(|a, b| a.1.to_ascii_lowercase().cmp(&b.1.to_ascii_lowercase()));
    out
}

pub fn terminate_process(pid: u32) -> Result<(), String> {
    if pid <= 4 || pid == std::process::id() {
        return Err("Refusing to terminate protected process".to_string());
    }
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, false, pid)
            .map_err(|e| format!("Cannot open PID {pid}: {e}"))?;
        let res = TerminateProcess(h, 1);
        let _ = CloseHandle(h);
        res.map_err(|e| format!("TerminateProcess failed for PID {pid}: {e}"))
    }
}

/// Parses durations like `25m`, `90s`, `1h`, `1h30m`, or bare minutes (`15`).
pub fn parse_duration_secs(input: &str) -> Option<u64> {
    let s = input.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    if let Ok(mins) = s.parse::<u64>() {
        return (mins > 0 && mins <= 1440).then_some(mins * 60);
    }
    let mut total = 0u64;
    let mut num_buf = String::new();
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            num_buf.push(ch);
        } else if ch.is_whitespace() {
            continue;
        } else {
            let n = num_buf.parse::<u64>().ok()?;
            num_buf.clear();
            let mult = match ch {
                's' => 1,
                'm' => 60,
                'h' => 3600,
                _ => return None,
            };
            total = total.checked_add(n.checked_mul(mult)?)?;
        }
    }
    if !num_buf.is_empty() {
        let n = num_buf.parse::<u64>().ok()?;
        total = total.checked_add(n.checked_mul(60)?)?;
    }
    (total > 0 && total <= 86_400).then_some(total)
}

/// Safe recursive-descent arithmetic evaluator (`+ - * / % ^` and parentheses).
pub fn eval_math(expr: &str) -> Option<f64> {
    let bytes: Vec<u8> = expr
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if bytes.is_empty() || bytes.len() > 128 {
        return None;
    }
    let mut p = MathParser { b: &bytes, i: 0 };
    let val = p.expr(0)?;
    if p.i != p.b.len() || !val.is_finite() {
        return None;
    }
    Some(val)
}

struct MathParser<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> MathParser<'a> {
    fn expr(&mut self, depth: usize) -> Option<f64> {
        if depth > 24 {
            return None;
        }
        let mut lhs = self.term(depth + 1)?;
        while let Some(&op) = self.b.get(self.i) {
            if op == b'+' || op == b'-' {
                self.i += 1;
                let rhs = self.term(depth + 1)?;
                lhs = if op == b'+' { lhs + rhs } else { lhs - rhs };
            } else {
                break;
            }
        }
        Some(lhs)
    }

    fn term(&mut self, depth: usize) -> Option<f64> {
        let mut lhs = self.power(depth + 1)?;
        while let Some(&op) = self.b.get(self.i) {
            if op == b'*' || op == b'/' || op == b'%' {
                self.i += 1;
                let rhs = self.power(depth + 1)?;
                lhs = match op {
                    b'*' => lhs * rhs,
                    b'/' => {
                        if rhs == 0.0 {
                            return None;
                        }
                        lhs / rhs
                    }
                    _ => {
                        if rhs == 0.0 {
                            return None;
                        }
                        lhs % rhs
                    }
                };
            } else {
                break;
            }
        }
        Some(lhs)
    }

    fn power(&mut self, depth: usize) -> Option<f64> {
        let base = self.unary(depth + 1)?;
        if self.b.get(self.i) == Some(&b'^') {
            self.i += 1;
            let exp = self.power(depth + 1)?;
            let r = base.powf(exp);
            return r.is_finite().then_some(r);
        }
        Some(base)
    }

    fn unary(&mut self, depth: usize) -> Option<f64> {
        if depth > 24 {
            return None;
        }
        match self.b.get(self.i)? {
            b'+' => {
                self.i += 1;
                self.unary(depth + 1)
            }
            b'-' => {
                self.i += 1;
                Some(-self.unary(depth + 1)?)
            }
            b'(' => {
                self.i += 1;
                let v = self.expr(depth + 1)?;
                if self.b.get(self.i) != Some(&b')') {
                    return None;
                }
                self.i += 1;
                Some(v)
            }
            _ => self.number(),
        }
    }

    fn number(&mut self) -> Option<f64> {
        let start = self.i;
        let mut dot = false;
        while let Some(&c) = self.b.get(self.i) {
            if c.is_ascii_digit() {
                self.i += 1;
            } else if c == b'.' && !dot {
                dot = true;
                self.i += 1;
            } else {
                break;
            }
        }
        if self.i == start {
            return None;
        }
        let s = std::str::from_utf8(&self.b[start..self.i]).ok()?;
        s.parse::<f64>().ok()
    }
}

pub fn format_math(v: f64) -> String {
    if (v - v.round()).abs() < 1e-10 && v.abs() < 1e15 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{v:.6}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}
