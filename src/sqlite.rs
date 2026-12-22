//! Read-only access through the SQLite library that ships with Windows (`winsqlite3.dll`).
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::Path;
use std::sync::OnceLock;

use windows::core::{s, w, PCSTR};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

type Handle = *mut c_void;
type Open = unsafe extern "system" fn(*const c_char, *mut Handle, c_int, *const c_char) -> c_int;
type Prepare = unsafe extern "system" fn(Handle, *const c_char, c_int, *mut Handle, *mut *const c_char) -> c_int;
type Step = unsafe extern "system" fn(Handle) -> c_int;
type ColumnText = unsafe extern "system" fn(Handle, c_int) -> *const c_char;
type ColumnInt = unsafe extern "system" fn(Handle, c_int) -> i64;
type Timeout = unsafe extern "system" fn(Handle, c_int) -> c_int;

struct SqliteApi {
    open: Open,
    prepare: Prepare,
    step: Step,
    finalize: Step,
    close: Step,
    busy: Timeout,
    column_text: ColumnText,
    column_int: ColumnInt,
}

static SQLITE_API: OnceLock<Option<SqliteApi>> = OnceLock::new();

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

fn api() -> Option<&'static SqliteApi> {
    SQLITE_API
        .get_or_init(|| unsafe {
            let lib = LoadLibraryW(w!("winsqlite3.dll")).ok()?;
            Some(SqliteApi {
                open: load(lib, s!("sqlite3_open_v2"))?,
                prepare: load(lib, s!("sqlite3_prepare_v2"))?,
                step: load(lib, s!("sqlite3_step"))?,
                finalize: load(lib, s!("sqlite3_finalize"))?,
                close: load(lib, s!("sqlite3_close"))?,
                busy: load(lib, s!("sqlite3_busy_timeout"))?,
                column_text: load(lib, s!("sqlite3_column_text"))?,
                column_int: load(lib, s!("sqlite3_column_int64"))?,
            })
        })
        .as_ref()
}

/// Calls `visit` for each row. Returns `true` if the database opened and the query prepared cleanly.
pub fn query(db: &Path, sql: &str, visit: impl FnMut(&Row)) -> bool {
    unsafe { run(db, sql, visit).unwrap_or(false) }
}

unsafe fn run(db: &Path, sql: &str, mut visit: impl FnMut(&Row)) -> Option<bool> {
    if !db.is_file() {
        return None;
    }
    let api = api()?;
    let Some(db_str) = db.to_str() else {
        crate::log_diagnostic("sqlite: skipped non-UTF-8 database path");
        return None;
    };
    let path = CString::new(db_str).ok()?;
    let sql = CString::new(sql).ok()?;
    let mut conn: Handle = std::ptr::null_mut();
    let mut ok = false;
    if (api.open)(path.as_ptr(), &mut conn, OPEN_READONLY, std::ptr::null()) == 0 {
        (api.busy)(conn, 2000);
        let mut stmt: Handle = std::ptr::null_mut();
        if (api.prepare)(conn, sql.as_ptr(), -1, &mut stmt, std::ptr::null_mut()) == 0 {
            let row = Row {
                stmt,
                column_text: api.column_text,
                column_int: api.column_int,
            };
            while (api.step)(stmt) == ROW {
                visit(&row);
            }
            (api.finalize)(stmt);
            ok = true;
        }
    }
    if !conn.is_null() {
        (api.close)(conn);
    }
    Some(ok)
}
