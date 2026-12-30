//! Read-only parser for Antigravity SQLite conversation databases (`~/.gemini/antigravity-cli/conversations/*.db`).
//!
//! Extracts per-turn token counts, model names, timestamps, and workspace URIs directly from the
//! `gen_metadata`, `steps`, and `trajectory_metadata_blob` tables using a minimal bounds-checked
//! protobuf wire decoder.

use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
#[cfg(not(windows))]
use std::process::{Command, Stdio};
#[cfg(not(windows))]
use std::time::{Duration, Instant};

#[cfg(not(windows))]
use super::super::finish;
use super::model::{normalize_line, CachedSession, DailyUsage, TITLE_MAX_CHARS};
use super::time::local_day_string;

#[cfg(not(windows))]
const SUMMARY_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(not(windows))]
const DB_TIMEOUT: Duration = Duration::from_secs(10);
#[cfg(not(windows))]
const SUMMARY_MAX_BYTES: usize = 32 << 20;
#[cfg(not(windows))]
const DB_MAX_BYTES: usize = 128 << 20;

#[derive(Clone, Debug, Default)]
pub struct AgySummary {
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub non_top_level: bool,
}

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

#[cfg(not(windows))]
fn run_sqlite(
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

#[cfg(windows)]
const SUMMARY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
#[cfg(windows)]
const DB_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
#[cfg(windows)]
const SUMMARY_MAX_BYTES: usize = 32 << 20;
#[cfg(windows)]
const DB_MAX_BYTES: usize = 128 << 20;

#[cfg(windows)]
fn run_sqlite(
    db_path: &Path,
    sql: &str,
    _timeout: std::time::Duration,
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

fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    let s = hex.trim();
    if s.is_empty() || !s.len().is_multiple_of(2) {
        return None;
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let val = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    for pair in bytes.as_chunks::<2>().0 {
        out.push((val(pair[0])? << 4) | val(pair[1])?);
    }
    Some(out)
}

/// Minimal protobuf wire reader. Never allocates for skipped fields and stops safely on truncation.
fn read_varint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut out = 0u64;
    let mut shift = 0u32;
    while *pos < buf.len() {
        let b = buf[*pos];
        *pos += 1;
        out |= u64::from(b & 0x7f).checked_shl(shift)?;
        if b & 0x80 == 0 {
            return Some(out);
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
    None
}

enum Field<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    Other,
}

fn next_field<'a>(buf: &'a [u8], pos: &mut usize) -> Option<(u32, Field<'a>)> {
    if *pos >= buf.len() {
        return None;
    }
    let tag = read_varint(buf, pos)?;
    let num = u32::try_from(tag >> 3).ok().filter(|&n| n > 0)?;
    let wire = tag & 7;
    let field = match wire {
        0 => Field::Varint(read_varint(buf, pos)?),
        1 => {
            *pos = pos.checked_add(8)?;
            if *pos > buf.len() {
                return None;
            }
            Field::Other
        }
        2 => {
            let len = usize::try_from(read_varint(buf, pos)?).ok()?;
            let end = pos.checked_add(len)?;
            if end > buf.len() {
                return None;
            }
            let chunk = &buf[*pos..end];
            *pos = end;
            Field::Bytes(chunk)
        }
        5 => {
            *pos = pos.checked_add(4)?;
            if *pos > buf.len() {
                return None;
            }
            Field::Other
        }
        _ => return None,
    };
    Some((num, field))
}

fn first_packed_varint(buf: &[u8]) -> Option<u64> {
    let mut pos = 0;
    read_varint(buf, &mut pos)
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let hex = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_owned())
}

fn file_uri_to_path(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let path = percent_decode(rest);
    (!path.is_empty()).then_some(path)
}

/// Prefer a real project workspace over an agent-pack home directory when multiple URIs are attached.
fn pick_workspace_path(uris: &[String]) -> Option<String> {
    let paths: Vec<String> = uris.iter().filter_map(|u| file_uri_to_path(u)).collect();
    paths
        .iter()
        .find(|p| !p.contains("/.mirasim/agent-homes/"))
        .or_else(|| paths.first())
        .cloned()
}

/// Strips trailing effort suffix (e.g. `(High)`, `(XHigh)`, `(Medium)`, `(Low)`) while keeping
/// model-family suffixes such as `(Neon)`, `(Carbon)`, or `(Orchestrator)`.
pub fn clean_antigravity_model(label: Option<&str>, id: Option<&str>) -> Option<String> {
    if let Some(raw) = label.map(str::trim).filter(|s| !s.is_empty()) {
        for suffix in [
            " (High)",
            " (XHigh)",
            " (Medium)",
            " (Low)",
            " (Minimal)",
            " (Max)",
            " (Ultra)",
        ] {
            if let Some(stripped) = raw.strip_suffix(suffix) {
                let trimmed = stripped.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_owned());
                }
            }
        }
        return Some(raw.to_owned());
    }
    id.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn parse_trajectory_cwd(blob: &[u8]) -> Option<String> {
    let mut uris = Vec::new();
    let mut pos = 0;
    while let Some((num, field)) = next_field(blob, &mut pos) {
        if num == 1 {
            if let Field::Bytes(sub) = field {
                let mut sp = 0;
                while let Some((snum, sfield)) = next_field(sub, &mut sp) {
                    if snum == 1 {
                        if let Field::Bytes(s) = sfield {
                            if let Ok(text) = std::str::from_utf8(s) {
                                uris.push(text.to_owned());
                            }
                        }
                    }
                }
            }
        }
    }
    pick_workspace_path(&uris)
}

fn parse_step_timestamp_ms(prefix: &[u8]) -> Option<i64> {
    let mut pos = 0;
    while let Some((num, field)) = next_field(prefix, &mut pos) {
        if num == 1 {
            if let Field::Bytes(sub) = field {
                let mut sp = 0;
                while let Some((snum, sfield)) = next_field(sub, &mut sp) {
                    if snum == 1 {
                        if let Field::Varint(secs) = sfield {
                            if secs > 1_000_000_000 && secs < 4_000_000_000 {
                                return Some((secs as i64) * 1000);
                            }
                        }
                    }
                }
            }
            break;
        }
    }
    None
}

struct TurnUsage {
    step_idx: Option<u64>,
    model: Option<String>,
    input: u64,
    output: u64,
    cache_read: u64,
    reasoning_output: u64,
}

fn parse_gen_metadata(blob: &[u8]) -> Option<TurnUsage> {
    let mut step_idx = None;
    let mut model_id: Option<&str> = None;
    let mut model_label: Option<&str> = None;
    let mut input = 0u64;
    let mut output = 0u64;
    let mut cache_read = 0u64;
    let mut reasoning_output = 0u64;

    let mut pos = 0;
    while let Some((num, field)) = next_field(blob, &mut pos) {
        match (num, field) {
            (2, Field::Varint(v)) if step_idx.is_none() => step_idx = Some(v),
            (2, Field::Bytes(b)) if step_idx.is_none() => step_idx = first_packed_varint(b),
            (1, Field::Bytes(sub)) => {
                let mut sp = 0;
                while let Some((snum, sfield)) = next_field(sub, &mut sp) {
                    match (snum, sfield) {
                        (19, Field::Bytes(s)) => model_id = std::str::from_utf8(s).ok(),
                        (21, Field::Bytes(s)) => model_label = std::str::from_utf8(s).ok(),
                        (17, Field::Bytes(f17)) => {
                            let mut p17 = 0;
                            while let Some((n17, f)) = next_field(f17, &mut p17) {
                                if n17 == 2 {
                                    if let Field::Bytes(u) = f {
                                        let mut pu = 0;
                                        while let Some((un, uf)) = next_field(u, &mut pu) {
                                            if let Field::Varint(v) = uf {
                                                match un {
                                                    2 => input = v,
                                                    3 => output = v,
                                                    5 => cache_read = v,
                                                    9 => reasoning_output = v,
                                                    _ => {}
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    if input + output + cache_read == 0 {
        return None;
    }
    Some(TurnUsage {
        step_idx,
        model: clean_antigravity_model(model_label, model_id),
        input,
        output,
        cache_read,
        reasoning_output,
    })
}

pub fn load_agy_summaries(agy_root: &Path) -> HashMap<String, AgySummary> {
    let db = agy_root.join("conversation_summaries.db");
    if !db.is_file() {
        return HashMap::new();
    }
    let Some(cols_out) = run_sqlite(
        &db,
        "PRAGMA table_info(conversation_summaries);",
        SUMMARY_TIMEOUT,
        1 << 20,
        true,
    ) else {
        return HashMap::new();
    };
    let cols: Vec<Value> = serde_json::from_slice(&cols_out).unwrap_or_default();
    let has_non_top = cols.iter().any(|c| c["name"] == "non_top_level");
    let sql = if has_non_top {
        "SELECT conversation_id, title, workspace_uris, non_top_level FROM conversation_summaries;"
    } else {
        "SELECT conversation_id, title, workspace_uris, 0 AS non_top_level FROM conversation_summaries;"
    };
    let Some(out) = run_sqlite(&db, sql, SUMMARY_TIMEOUT, SUMMARY_MAX_BYTES, true) else {
        return HashMap::new();
    };
    let rows: Vec<Value> = serde_json::from_slice(&out).unwrap_or_default();
    let mut map = HashMap::with_capacity(rows.len());
    for row in rows {
        let Some(id) = row["conversation_id"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let title = row["title"]
            .as_str()
            .and_then(|s| normalize_line(s, TITLE_MAX_CHARS));
        let uris: Vec<String> = row["workspace_uris"]
            .as_str()
            .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
            .unwrap_or_default();
        let non_top_level = row["non_top_level"].as_i64().unwrap_or(0) != 0;
        map.insert(
            id.to_owned(),
            AgySummary {
                title,
                cwd: pick_workspace_path(&uris),
                non_top_level,
            },
        );
    }
    map
}

pub fn cwd_from_agy_db(db_path: &Path) -> Option<String> {
    if !db_path.is_file() {
        return None;
    }
    let out = run_sqlite(
        db_path,
        "SELECT hex(data) FROM trajectory_metadata_blob WHERE id='main' LIMIT 1;",
        SUMMARY_TIMEOUT,
        4 << 20,
        false,
    )?;
    let line = String::from_utf8_lossy(&out);
    let blob = decode_hex(line.lines().next()?)?;
    parse_trajectory_cwd(&blob)
}

pub fn parse_antigravity_db(
    path: &Path,
    size: u64,
    mtime_ms: i64,
    summary: Option<&AgySummary>,
) -> Option<CachedSession> {
    let session_id = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())?
        .to_owned();
    let sql = "SELECT 'M', 0, hex(data) FROM trajectory_metadata_blob WHERE id='main' \
               UNION ALL \
               SELECT 'S', idx, hex(substr(metadata, 1, 32)) FROM steps WHERE metadata IS NOT NULL \
               UNION ALL \
               SELECT 'G', idx, hex(data) FROM gen_metadata;";
    let out = run_sqlite(path, sql, DB_TIMEOUT, DB_MAX_BYTES, false)?;
    let text = String::from_utf8_lossy(&out);

    let mut cwd: Option<String> = None;
    let mut step_ts: HashMap<u64, i64> = HashMap::new();
    let mut gen_rows: Vec<(u64, Vec<u8>)> = Vec::new();

    for line in text.lines() {
        let mut parts = line.splitn(3, '\t');
        let (Some(tag), Some(idx_str), Some(hex_str)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let Some(blob) = decode_hex(hex_str) else {
            continue;
        };
        match tag {
            "M" => cwd = parse_trajectory_cwd(&blob),
            "S" => {
                if let (Ok(idx), Some(ts)) =
                    (idx_str.parse::<u64>(), parse_step_timestamp_ms(&blob))
                {
                    step_ts.insert(idx, ts);
                }
            }
            "G" => {
                if let Ok(idx) = idx_str.parse::<u64>() {
                    gen_rows.push((idx, blob));
                }
            }
            _ => {}
        }
    }

    gen_rows.sort_by_key(|(idx, _)| *idx);
    let mut daily_map: HashMap<(String, Option<String>), DailyUsage> = HashMap::new();
    let mut last_ts: Option<i64> = None;
    let mut created_ms: Option<i64> = None;
    let mut updated_ms: Option<i64> = None;
    let mut last_model: Option<String> = None;
    let mut total_tokens = 0u64;
    let mut turns = 0u64;

    for (_, blob) in gen_rows {
        let Some(turn) = parse_gen_metadata(&blob) else {
            continue;
        };
        let ts = turn
            .step_idx
            .and_then(|s| step_ts.get(&s).copied())
            .or(last_ts)
            .unwrap_or(mtime_ms);
        last_ts = Some(ts);
        if created_ms.is_none_or(|c| ts < c) {
            created_ms = Some(ts);
        }
        if updated_ms.is_none_or(|u| ts >= u) {
            updated_ms = Some(ts);
        }
        if let Some(m) = &turn.model {
            last_model = Some(m.clone());
        }
        let sum = turn.input + turn.output + turn.cache_read;
        total_tokens += sum;
        turns += 1;
        let day = local_day_string(ts);
        let entry = daily_map
            .entry((day.clone(), turn.model.clone()))
            .or_insert_with(|| DailyUsage {
                day,
                model: turn.model,
                ..Default::default()
            });
        entry.turns += 1;
        entry.input += turn.input;
        entry.output += turn.output;
        entry.cache_read += turn.cache_read;
        entry.reasoning_output += turn.reasoning_output;
        entry.total += sum;
    }

    Some(CachedSession {
        agent: "antigravity-db".into(),
        session_id,
        file_path: path.to_string_lossy().into_owned(),
        size,
        mtime_ms,
        codex_home: None,
        title: summary.and_then(|s| s.title.clone()),
        title_kind: Some("named".into()),
        cwd: cwd.or_else(|| summary.and_then(|s| s.cwd.clone())),
        branch: None,
        model: last_model,
        created_at_ms: created_ms,
        updated_at_ms: updated_ms,
        message_count: turns,
        total_tokens,
        preview_messages: Vec::new(),
        preview_truncated: false,
        first_user_prompt: None,
        last_user_prompt: None,
        queued_message_count: 0,
        subagent_transcript_count: 0,
        non_user_origin: summary.is_some_and(|s| s.non_top_level),
        daily: daily_map.into_values().collect(),
        rate_limits: None,
        gugugaga_chat_id: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            out.push(b);
            if v == 0 {
                break;
            }
        }
    }

    fn tag_bytes(field: u64, payload: &[u8], out: &mut Vec<u8>) {
        varint((field << 3) | 2, out);
        varint(payload.len() as u64, out);
        out.extend_from_slice(payload);
    }

    fn tag_varint(field: u64, value: u64, out: &mut Vec<u8>) {
        varint(field << 3, out);
        varint(value, out);
    }

    fn to_hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn cleans_effort_suffix_and_decodes_synthetic_db() {
        assert_eq!(
            clean_antigravity_model(Some("Claude Opus 5.5 (High)"), None).as_deref(),
            Some("Claude Opus 5.5")
        );
        assert_eq!(
            clean_antigravity_model(Some("Orchestrator (Neon)"), None).as_deref(),
            Some("Orchestrator (Neon)")
        );
        assert_eq!(
            clean_antigravity_model(Some("Gemini Neon (XHigh)"), None).as_deref(),
            Some("Gemini Neon")
        );
        assert_eq!(
            file_uri_to_path("file:///Users/a/my%20repo").as_deref(),
            Some("/Users/a/my repo")
        );

        let dir = std::env::temp_dir().join(format!("ts-agy-db-{}", crate::backend::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("12345678-1234-1234-1234-1234567890ab.db");

        // Build trajectory_metadata_blob with agent-home URI first and real repo second.
        let mut inner_home = Vec::new();
        tag_bytes(
            1,
            b"file:///Users/u/.mirasim/agent-homes/pack",
            &mut inner_home,
        );
        let mut inner_repo = Vec::new();
        tag_bytes(1, b"file:///Users/u/my%20app", &mut inner_repo);
        let mut traj = Vec::new();
        tag_bytes(1, &inner_home, &mut traj);
        tag_bytes(1, &inner_repo, &mut traj);

        // Build step metadata timestamp (field 1 -> field 1 = 1_780_000_000).
        let mut ts_msg = Vec::new();
        tag_varint(1, 1_780_000_000, &mut ts_msg);
        let mut step_meta = Vec::new();
        tag_bytes(1, &ts_msg, &mut step_meta);

        // Build gen_metadata row with packed step idx [1, 2], model + usage.
        let mut usage_inner = Vec::new();
        tag_varint(2, 1200, &mut usage_inner);
        tag_varint(3, 400, &mut usage_inner);
        tag_varint(5, 5000, &mut usage_inner);
        tag_varint(9, 150, &mut usage_inner);
        let mut f17 = Vec::new();
        tag_bytes(2, &usage_inner, &mut f17);
        let mut f1 = Vec::new();
        tag_bytes(17, &f17, &mut f1);
        tag_bytes(19, b"claude-opus-5-5-high", &mut f1);
        tag_bytes(21, b"Claude Opus 5.5 (High)", &mut f1);
        let mut gm = Vec::new();
        tag_bytes(2, &[1, 2], &mut gm);
        tag_bytes(1, &f1, &mut gm);

        let sql = format!(
            "CREATE TABLE trajectory_metadata_blob (id TEXT PRIMARY KEY, data BLOB);\
             CREATE TABLE steps (idx INTEGER PRIMARY KEY, metadata BLOB);\
             CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);\
             INSERT INTO trajectory_metadata_blob VALUES ('main', X'{}');\
             INSERT INTO steps VALUES (1, X'{}');\
             INSERT INTO gen_metadata VALUES (0, X'{}');",
            to_hex(&traj),
            to_hex(&step_meta),
            to_hex(&gm)
        );
        #[cfg(windows)]
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute_batch(&sql).unwrap();
        }
        #[cfg(not(windows))]
        {
            let ok = Command::new("/usr/bin/sqlite3")
                .arg(&db)
                .arg(sql)
                .status()
                .unwrap()
                .success();
            assert!(ok);
        }

        let summary = AgySummary {
            title: Some("Demo".into()),
            cwd: None,
            non_top_level: false,
        };
        let meta = std::fs::metadata(&db).unwrap();
        let parsed =
            parse_antigravity_db(&db, meta.len(), 1_780_000_000_000, Some(&summary)).unwrap();
        assert_eq!(parsed.cwd.as_deref(), Some("/Users/u/my app"));
        assert_eq!(parsed.model.as_deref(), Some("Claude Opus 5.5"));
        assert_eq!(parsed.total_tokens, 6600);
        assert_eq!(parsed.daily.len(), 1);
        assert_eq!(parsed.daily[0].input, 1200);
        assert_eq!(parsed.daily[0].output, 400);
        assert_eq!(parsed.daily[0].cache_read, 5000);
        assert_eq!(parsed.daily[0].reasoning_output, 150);
        assert_eq!(parsed.daily[0].day, local_day_string(1_780_000_000_000));
        // Malformed protobuf returns None without panicking.
        assert!(parse_gen_metadata(&[0xff, 0xff, 0xff]).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
