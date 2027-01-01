//! Shared read-only SQLite query helpers used by OpenCode and Antigravity transcript parsers.
//!
//! Uses `/usr/bin/sqlite3` on macOS/Unix (via `finish::wait` for timeout + output-size safety) and
//! bundled `rusqlite` in read-only mode on Windows.

use serde_json::Value;
use std::path::Path;
#[cfg(not(windows))]
use std::process::{Command, Stdio};
use std::time::Duration;
#[cfg(not(windows))]
use std::time::Instant;

#[cfg(not(windows))]
use super::super::finish;

#[cfg(not(windows))]
fn sqlite_uri_path(db_path: &Path) -> String {
    let raw = db_path.to_string_lossy();
    let mut encoded = String::with_capacity(raw.len() + 24);
    encoded.push_str("file:");
    for b in raw.bytes() {
        match b {
            b'%' => encoded.push_str("%25"),
            b'?' => encoded.push_str("%3F"),
            b'#' => encoded.push_str("%23"),
            b' ' => encoded.push_str("%20"),
            _ => encoded.push(b as char),
        }
    }
    encoded.push_str("?mode=ro&immutable=1");
    encoded
}

#[cfg(not(windows))]
fn has_nonempty_wal(db_path: &Path) -> bool {
    let mut wal = db_path.as_os_str().to_os_string();
    wal.push("-wal");
    std::fs::metadata(wal).is_ok_and(|m| m.len() > 0)
}

#[cfg(not(windows))]
fn run_sqlite_with(
    target: &std::ffi::OsStr,
    readonly_flag: bool,
    sql: &str,
    timeout: Duration,
    max_bytes: usize,
    json_mode: bool,
) -> Option<Vec<u8>> {
    let mut cmd = Command::new("/usr/bin/sqlite3");
    if readonly_flag {
        cmd.arg("-readonly");
    }
    if json_mode {
        cmd.arg("-json");
    } else {
        cmd.args(["-separator", "\t"]);
    }
    cmd.arg(target)
        .arg(sql)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let began = Instant::now();
    let child = cmd.spawn().ok()?;
    let ended = finish::wait(child, max_bytes, |_| began.elapsed() > timeout).ok()?;
    ended.status.filter(|st| st.success())?;
    Some(ended.stdout)
}

/// Runs a read-only SQL query and returns raw UTF-8 bytes (either JSON array or TSV rows).
#[cfg(not(windows))]
pub(super) fn run_sqlite(
    db_path: &Path,
    sql: &str,
    timeout: Duration,
    max_bytes: usize,
    json_mode: bool,
) -> Option<Vec<u8>> {
    // Active WAL DBs must be opened via `-readonly` so uncommitted frames are visible; idle DBs
    // without a WAL need `immutable=1` because SQLite otherwise fails trying to create `-shm` (14).
    if has_nonempty_wal(db_path) {
        if let Some(out) = run_sqlite_with(
            db_path.as_os_str(),
            true,
            sql,
            timeout,
            max_bytes,
            json_mode,
        ) {
            return Some(out);
        }
    }
    let uri = sqlite_uri_path(db_path);
    run_sqlite_with(uri.as_ref(), false, sql, timeout, max_bytes, json_mode)
}

/// Runs a read-only SQL query on Windows via bundled `rusqlite`.
#[cfg(windows)]
pub(super) fn run_sqlite(
    db_path: &Path,
    sql: &str,
    _timeout: Duration,
    _max_bytes: usize,
    json_mode: bool,
) -> Option<Vec<u8>> {
    use rusqlite::{types::ValueRef, Connection, OpenFlags};
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let mut stmt = conn.prepare(sql).ok()?;
    let col_names: Vec<String> = stmt.column_names().into_iter().map(str::to_owned).collect();
    if json_mode {
        let rows = stmt
            .query_map([], |row| {
                let mut obj = serde_json::Map::with_capacity(col_names.len());
                for (idx, name) in col_names.iter().enumerate() {
                    let val = match row.get_ref(idx)? {
                        ValueRef::Null => Value::Null,
                        ValueRef::Integer(i) => serde_json::json!(i),
                        ValueRef::Real(f) => serde_json::json!(f),
                        ValueRef::Text(t) => serde_json::json!(String::from_utf8_lossy(t)),
                        ValueRef::Blob(b) => serde_json::json!(b),
                    };
                    obj.insert(name.clone(), val);
                }
                Ok(Value::Object(obj))
            })
            .ok()?;
        let collected: Vec<Value> = rows.filter_map(Result::ok).collect();
        serde_json::to_vec(&collected).ok()
    } else {
        let rows = stmt
            .query_map([], |row| {
                let mut parts = Vec::with_capacity(col_names.len());
                for idx in 0..col_names.len() {
                    let s = match row.get_ref(idx)? {
                        ValueRef::Null => String::new(),
                        ValueRef::Integer(i) => i.to_string(),
                        ValueRef::Real(f) => f.to_string(),
                        ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
                        ValueRef::Blob(b) => b.iter().map(|x| format!("{x:02X}")).collect(),
                    };
                    parts.push(s);
                }
                Ok(parts.join("\t"))
            })
            .ok()?;
        let mut out = String::new();
        for line in rows.filter_map(Result::ok) {
            out.push_str(&line);
            out.push('\n');
        }
        Some(out.into_bytes())
    }
}

/// Convenience helper returning parsed JSON rows from a read-only SQLite query.
pub(super) fn query_json(
    db_path: &Path,
    sql: &str,
    timeout: Duration,
    max_bytes: usize,
) -> Option<Vec<Value>> {
    let bytes = run_sqlite(db_path, sql, timeout, max_bytes, true)?;
    Some(serde_json::from_slice(&bytes).unwrap_or_default())
}
