//! Read-only access through the SQLite library that ships with Windows (`winsqlite3.dll`).
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::Path;
use std::sync::OnceLock;

use windows::core::{s, w, PCSTR};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

static SQLITE_LIB: OnceLock<Option<isize>> = OnceLock::new();

type Handle = *mut c_void;
type Open = unsafe extern "system" fn(*const c_char, *mut Handle, c_int, *const c_char) -> c_int;
type Prepare = unsafe extern "system" fn(Handle, *const c_char, c_int, *mut Handle, *mut *const c_char) -> c_int;
type Step = unsafe extern "system" fn(Handle) -> c_int;
type ColumnText = unsafe extern "system" fn(Handle, c_int) -> *const c_char;
type ColumnInt = unsafe extern "system" fn(Handle, c_int) -> i64;
type Timeout = unsafe extern "system" fn(Handle, c_int) -> c_int;

const OPEN_READONLY: c_int = 1;
const ROW: c_int = 100;

pub struct Row {
    stmt: Handle,
    column_text: ColumnText,
    column_int: ColumnInt,
}

impl Row {
    pub fn text(&self, i: c_int) -> String {
        let p = unsafe { (self.column_text)(self.stmt, i) };
        if p.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
        }
    }

    pub fn int(&self, i: c_int) -> i64 {
        unsafe { (self.column_int)(self.stmt, i) }
    }
}

unsafe fn load<T: Copy>(lib: HMODULE, name: PCSTR) -> Option<T> {
    let f = GetProcAddress(lib, name)?;
    Some(std::mem::transmute_copy(&f))
}

/// Calls `visit` for each row. Returns `true` if the database opened and the query prepared cleanly.
pub fn query(db: &Path, sql: &str, visit: impl FnMut(&Row)) -> bool {
    unsafe { run(db, sql, visit).unwrap_or(false) }
}

unsafe fn run(db: &Path, sql: &str, mut visit: impl FnMut(&Row)) -> Option<bool> {
    if !db.is_file() {
        return None;
    }
    let lib_raw = (*SQLITE_LIB.get_or_init(|| LoadLibraryW(w!("winsqlite3.dll")).ok().map(|h| h.0 as isize)))?;
    let lib = HMODULE(lib_raw as *mut c_void);
    let open: Open = load(lib, s!("sqlite3_open_v2"))?;
    let prepare: Prepare = load(lib, s!("sqlite3_prepare_v2"))?;
    let step: Step = load(lib, s!("sqlite3_step"))?;
    let finalize: Step = load(lib, s!("sqlite3_finalize"))?;
    let close: Step = load(lib, s!("sqlite3_close"))?;
    let busy: Timeout = load(lib, s!("sqlite3_busy_timeout"))?;
    let column_text: ColumnText = load(lib, s!("sqlite3_column_text"))?;
    let column_int: ColumnInt = load(lib, s!("sqlite3_column_int64"))?;

    let path = CString::new(db.to_str()?).ok()?;
    let sql = CString::new(sql).ok()?;
    let mut conn: Handle = std::ptr::null_mut();
    let mut ok = false;
    if open(path.as_ptr(), &mut conn, OPEN_READONLY, std::ptr::null()) == 0 {
        busy(conn, 2000);
        let mut stmt: Handle = std::ptr::null_mut();
        if prepare(conn, sql.as_ptr(), -1, &mut stmt, std::ptr::null_mut()) == 0 {
            let row = Row { stmt, column_text, column_int };
            while step(stmt) == ROW {
                visit(&row);
            }
            finalize(stmt);
            ok = true;
        }
    }
    close(conn);
    Some(ok)
}
