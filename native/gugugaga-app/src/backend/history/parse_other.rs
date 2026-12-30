//! Parsers for Antigravity and OpenCode (JSON and read-only SQLite) transcripts.

use serde_json::Value;
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;
#[cfg(not(windows))]
use std::process::{Command, Stdio};
#[cfg(not(windows))]
use std::time::{Duration, Instant};

#[cfg(not(windows))]
use super::super::finish;
use super::model::{
    contains_bytes, normalize_line, push_preview, session_id_from_path, update_bounds,
    CachedSession, DailyUsage, LARGE_LINE_SKIP, PROMPT_MAX_CHARS, TITLE_MAX_CHARS,
};
use super::parse_antigravity::cwd_from_agy_db;
use super::time::{local_day_string, parse_timestamp_ms};

#[cfg(not(windows))]
const SQLITE_TIMEOUT: Duration = Duration::from_secs(10);
#[cfg(not(windows))]
const SQLITE_MAX_BYTES: usize = 32 << 20;

pub fn antigravity_session_id(path: &Path) -> Option<String> {
    let parts: Vec<&str> = path.iter().filter_map(|p| p.to_str()).collect();
    let idx = parts.iter().rposition(|&p| p == "brain")?;
    parts.get(idx + 1).map(|s| (*s).to_owned())
}

pub fn parse_antigravity(path: &Path, size: u64, mtime_ms: i64) -> Option<CachedSession> {
    let session_id = antigravity_session_id(path)?;
    let file = File::open(path).ok()?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut buf = Vec::with_capacity(8192);

    let mut title: Option<String> = None;
    let mut created_ms: Option<i64> = None;
    let mut updated_ms: Option<i64> = None;
    let mut message_count = 0u64;
    let mut previews = Vec::new();
    let mut preview_truncated = false;
    let mut first_user_prompt: Option<String> = None;
    let mut is_subagent: Option<bool> = None;

    while reader.read_until(b'\n', &mut buf).ok().unwrap_or(0) > 0 {
        let keep = contains_bytes(&buf, b"USER")
            || contains_bytes(&buf, b"MODEL")
            || contains_bytes(&buf, b"SYSTEM_MESSAGE");
        if keep && buf.len() <= LARGE_LINE_SKIP {
            if let Ok(rec) = serde_json::from_slice::<Value>(&buf) {
                let ts = parse_timestamp_ms(&rec["created_at"]);
                update_bounds(&mut created_ms, &mut updated_ms, ts);
                let src = rec["source"].as_str().unwrap_or_default();
                let kind = rec["type"].as_str().unwrap_or_default();
                let content = rec["content"].as_str().unwrap_or_default();
                if is_subagent.is_none()
                    && rec["step_index"].as_u64().unwrap_or(0) == 0
                    && src == "SYSTEM"
                    && kind == "SYSTEM_MESSAGE"
                    && content.starts_with("The following is a <SYSTEM_MESSAGE>")
                {
                    is_subagent = Some(true);
                }
                if matches!(src, "USER_EXPLICIT" | "USER")
                    && matches!(kind, "USER_INPUT" | "REQUEST")
                {
                    is_subagent = Some(false);
                    let req = extract_user_request_tag(content);
                    if !req.is_empty() {
                        message_count += 1;
                        if title.is_none() {
                            title = normalize_line(req, TITLE_MAX_CHARS);
                        }
                        if first_user_prompt.is_none() {
                            first_user_prompt = normalize_line(req, PROMPT_MAX_CHARS);
                        }
                        push_preview(&mut previews, &mut preview_truncated, "user", req, ts);
                    }
                } else if src == "MODEL" && kind == "PLANNER_RESPONSE" && !content.trim().is_empty()
                {
                    message_count += 1;
                    push_preview(
                        &mut previews,
                        &mut preview_truncated,
                        "assistant",
                        content,
                        ts,
                    );
                }
            }
        }
        buf.clear();
    }

    Some(CachedSession {
        agent: "antigravity".into(),
        session_id: session_id.clone(),
        file_path: path.to_string_lossy().into_owned(),
        size,
        mtime_ms,
        codex_home: None,
        title,
        title_kind: Some("fallback".into()),
        cwd: antigravity_meta_cwd(path, &session_id),
        branch: None,
        model: None,
        created_at_ms: created_ms,
        updated_at_ms: updated_ms,
        message_count,
        total_tokens: 0,
        preview_messages: previews,
        preview_truncated,
        first_user_prompt,
        last_user_prompt: None,
        queued_message_count: 0,
        subagent_transcript_count: 0,
        non_user_origin: is_subagent == Some(true),
        daily: Vec::new(),
        rate_limits: None,
        gugugaga_chat_id: None,
    })
}

fn extract_user_request_tag(content: &str) -> &str {
    const OPEN: &str = "<USER_REQUEST>";
    const CLOSE: &str = "</USER_REQUEST>";
    let Some(start) = content.find(OPEN) else {
        return content.trim();
    };
    let body = &content[start + OPEN.len()..];
    match body.rfind(CLOSE) {
        Some(end) => body[..end].trim(),
        None => body.trim(),
    }
}

fn antigravity_meta_cwd(transcript: &Path, session_id: &str) -> Option<String> {
    let mut cur = transcript.parent()?;
    while cur.file_name().and_then(|s| s.to_str()) != Some("brain") {
        cur = cur.parent()?;
    }
    let conv_dir = cur.parent()?.join("conversations");
    let meta_path = conv_dir.join(format!("{session_id}.meta"));
    if let Ok(text) = std::fs::read_to_string(meta_path) {
        if let Ok(v) = serde_json::from_str::<Value>(&text) {
            if let Some(cwd) = v["cwd"]
                .as_str()
                .or_else(|| v["workspace"].as_str())
                .filter(|s| !s.is_empty())
            {
                return Some(cwd.to_owned());
            }
        }
    }
    cwd_from_agy_db(&conv_dir.join(format!("{session_id}.db")))
}

/// Turns OpenCode's `session.model` (which may be a JSON object string like
/// `{"id":"gpt-6-astra","providerID":"mirasim-byok"}`) into a readable `provider/id` label.
pub fn parse_opencode_model(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{') {
        if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
            let id = v["id"]
                .as_str()
                .or_else(|| v["modelID"].as_str())
                .or_else(|| v["modelId"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            let provider = v["providerID"]
                .as_str()
                .or_else(|| v["providerId"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            return Some(match provider {
                Some(p) => format!("{p}/{id}"),
                None => id.to_owned(),
            });
        }
        return None;
    }
    Some(trimmed.to_owned())
}

pub fn parse_opencode_json(path: &Path, size: u64, mtime_ms: i64) -> Option<CachedSession> {
    let bytes = std::fs::read(path).ok()?;
    let rec: Value = serde_json::from_slice(&bytes).ok()?;
    let session_id = rec["id"]
        .as_str()
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| session_id_from_path(path));
    Some(CachedSession {
        agent: "opencode".into(),
        session_id,
        file_path: path.to_string_lossy().into_owned(),
        size,
        mtime_ms,
        codex_home: None,
        title: rec["title"]
            .as_str()
            .and_then(|s| normalize_line(s, TITLE_MAX_CHARS)),
        title_kind: Some("named".into()),
        cwd: rec["directory"].as_str().map(ToOwned::to_owned),
        branch: None,
        model: None,
        created_at_ms: parse_timestamp_ms(&rec["time"]["created"]),
        updated_at_ms: parse_timestamp_ms(&rec["time"]["updated"]),
        message_count: 1,
        total_tokens: 0,
        preview_messages: Vec::new(),
        preview_truncated: false,
        first_user_prompt: None,
        last_user_prompt: None,
        queued_message_count: 0,
        subagent_transcript_count: 0,
        non_user_origin: false,
        daily: Vec::new(),
        rate_limits: None,
        gugugaga_chat_id: None,
    })
}

#[cfg(windows)]
fn sqlite_query_json(db_path: &Path, sql: &str) -> Option<Vec<Value>> {
    use rusqlite::{types::ValueRef, Connection, OpenFlags};
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let mut stmt = conn.prepare(sql).ok()?;
    let col_names: Vec<String> = stmt.column_names().into_iter().map(str::to_owned).collect();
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
    Some(rows.filter_map(Result::ok).collect())
}

pub fn query_opencode_sqlite(db_path: &Path, size: u64, mtime_ms: i64) -> Vec<CachedSession> {
    let db = db_path.to_string_lossy();
    let run = |sql: &str| -> Option<Vec<Value>> {
        #[cfg(windows)]
        {
            sqlite_query_json(db_path, sql)
        }
        #[cfg(not(windows))]
        {
            let mut cmd = Command::new("/usr/bin/sqlite3");
            cmd.args(["-readonly", "-json", &db, sql])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            let began = Instant::now();
            let child = cmd.spawn().ok()?;
            let ended = finish::wait(child, SQLITE_MAX_BYTES, |_| {
                began.elapsed() > SQLITE_TIMEOUT
            })
            .ok()?;
            ended.status.filter(|s| s.success())?;
            Some(serde_json::from_slice(&ended.stdout).unwrap_or_default())
        }
    };
    let Some(tables) = run(
        "SELECT name FROM sqlite_master WHERE type='table' AND name IN ('session_v2','session','message')",
    ) else {
        return Vec::new();
    };
    let names: HashSet<&str> = tables.iter().filter_map(|r| r["name"].as_str()).collect();
    let has_message = names.contains("message");
    let (table, agent) = if names.contains("session_v2") {
        ("session_v2", "opencode2")
    } else if names.contains("session") {
        ("session", "opencode")
    } else {
        return Vec::new();
    };
    let Some(cols_json) = run(&format!("PRAGMA table_info({table})")) else {
        return Vec::new();
    };
    let cols: HashSet<&str> = cols_json
        .iter()
        .filter_map(|c| c["name"].as_str())
        .collect();
    let sel = |name: &str, fb: &str| {
        if cols.contains(name) {
            format!("s.{name}")
        } else {
            fb.to_owned()
        }
    };
    let wp = if cols.contains("parent_id") {
        "AND s.parent_id IS NULL"
    } else {
        ""
    };
    let wa = if cols.contains("time_archived") {
        "AND s.time_archived IS NULL"
    } else {
        ""
    };
    let tu_col = sel("time_updated", "0");
    let tc_col = sel("time_created", "0");
    let sql = format!(
        "SELECT s.id, {} AS title, {} AS directory, {} AS model, {tc_col} AS tc, {tu_col} AS tu, \
         {} AS ti, {} AS to_, {} AS tr, {} AS tcr, {} AS tcw, {} AS cost \
         FROM {table} s WHERE 1=1 {wp} {wa} \
         ORDER BY CASE WHEN {tu_col} > 0 THEN {tu_col} ELSE {tc_col} END DESC LIMIT 2000",
        sel("title", "NULL"),
        sel("directory", "NULL"),
        sel("model", "NULL"),
        sel("tokens_input", "0"),
        sel("tokens_output", "0"),
        sel("tokens_reasoning", "0"),
        sel("tokens_cache_read", "0"),
        sel("tokens_cache_write", "0"),
        sel("cost", "0"),
    );
    let Some(rows) = run(&sql) else {
        return Vec::new();
    };
    let mut by_session_daily: std::collections::HashMap<String, Vec<DailyUsage>> =
        std::collections::HashMap::new();
    if has_message {
        let msg_sql = format!(
            "SELECT session_id, \
                    CASE WHEN ts > 0 THEN date(CASE WHEN ts < 10000000000 THEN ts ELSE ts / 1000 END, 'unixepoch', 'localtime') ELSE NULL END AS day, \
                    provider, model, COUNT(*) AS turns, \
                    SUM(ti) AS ti, SUM(to_) AS to_, SUM(tr) AS tr, SUM(tcr) AS tcr, SUM(tcw) AS tcw, \
                    SUM(cost) AS cost \
             FROM ( \
               SELECT m.session_id, \
                      COALESCE(NULLIF(json_extract(m.data, '$.time.completed'), 0), \
                               NULLIF(json_extract(m.data, '$.time.created'), 0), \
                               NULLIF(m.time_created, 0), \
                               NULLIF({tu_col}, 0), {tc_col}) AS ts, \
                      COALESCE(json_extract(m.data, '$.providerID'), json_extract(m.data, '$.providerId'), '') AS provider, \
                      COALESCE(json_extract(m.data, '$.modelID'), json_extract(m.data, '$.modelId'), '') AS model, \
                      COALESCE(json_extract(m.data, '$.tokens.input'), 0) AS ti, \
                      COALESCE(json_extract(m.data, '$.tokens.output'), 0) AS to_, \
                      COALESCE(json_extract(m.data, '$.tokens.reasoning'), 0) AS tr, \
                      COALESCE(json_extract(m.data, '$.tokens.cache.read'), 0) AS tcr, \
                      COALESCE(json_extract(m.data, '$.tokens.cache.write'), 0) AS tcw, \
                      COALESCE(json_extract(m.data, '$.cost'), 0) AS cost \
               FROM message m \
               JOIN {table} s ON s.id = m.session_id \
               WHERE 1=1 {wp} {wa} \
                 AND json_valid(m.data) \
                 AND json_extract(m.data, '$.role') = 'assistant' \
             ) \
             WHERE ti + to_ + tr + tcr + tcw > 0 OR cost > 0 \
             GROUP BY session_id, day, provider, model"
        );
        if let Some(mrows) = run(&msg_sql) {
            for r in mrows {
                let Some(sid) = r["session_id"].as_str() else {
                    continue;
                };
                let (ti, to, tr, tcr, tcw) = (
                    r["ti"].as_u64().unwrap_or(0),
                    r["to_"].as_u64().unwrap_or(0),
                    r["tr"].as_u64().unwrap_or(0),
                    r["tcr"].as_u64().unwrap_or(0),
                    r["tcw"].as_u64().unwrap_or(0),
                );
                let total = ti + to + tr + tcr + tcw;
                let cost = r["cost"].as_f64().filter(|c| c.is_finite() && *c > 0.0);
                let prov = r["provider"].as_str().unwrap_or_default().trim();
                let mod_id = r["model"].as_str().unwrap_or_default().trim();
                let model = if !mod_id.is_empty() {
                    Some(if prov.is_empty() {
                        mod_id.to_owned()
                    } else {
                        format!("{prov}/{mod_id}")
                    })
                } else {
                    None
                };
                let day = r["day"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map_or_else(|| local_day_string(mtime_ms), ToOwned::to_owned);
                by_session_daily
                    .entry(sid.to_owned())
                    .or_default()
                    .push(DailyUsage {
                        day,
                        model,
                        turns: r["turns"].as_u64().unwrap_or(1).max(1),
                        input: ti,
                        output: to,
                        cache_read: tcr,
                        cache_write: tcw,
                        reasoning_output: tr,
                        total,
                        cost_usd: cost,
                        ..Default::default()
                    });
            }
        }
    }
    rows.into_iter()
        .filter_map(|r| {
            let sid = r["id"].as_str()?.to_owned();
            let tc = r["tc"].as_i64().filter(|&n| n > 0);
            let tu = r["tu"].as_i64().filter(|&n| n > 0).or(tc);
            let (ti, to, tr, tcr, tcw) = (
                r["ti"].as_u64().unwrap_or(0),
                r["to_"].as_u64().unwrap_or(0),
                r["tr"].as_u64().unwrap_or(0),
                r["tcr"].as_u64().unwrap_or(0),
                r["tcw"].as_u64().unwrap_or(0),
            );
            let session_total = ti + to + tr + tcr + tcw;
            let cost = r["cost"].as_f64().filter(|c| c.is_finite() && *c > 0.0);
            let session_model = r["model"].as_str().and_then(parse_opencode_model);
            let (daily, total_tokens) = match by_session_daily.remove(&sid) {
                Some(mut rows) if !rows.is_empty() => {
                    for d in &mut rows {
                        if d.model.is_none() {
                            d.model.clone_from(&session_model);
                        }
                    }
                    let sum: u64 = rows.iter().map(|d| d.total).sum();
                    (rows, sum)
                }
                _ if session_total > 0 || cost.is_some() => (
                    vec![DailyUsage {
                        day: local_day_string(tu.unwrap_or(mtime_ms)),
                        model: session_model.clone(),
                        turns: 1,
                        input: ti,
                        output: to,
                        cache_read: tcr,
                        cache_write: tcw,
                        reasoning_output: tr,
                        total: session_total,
                        cost_usd: cost,
                        ..Default::default()
                    }],
                    session_total,
                ),
                _ => (Vec::new(), 0),
            };
            Some(CachedSession {
                agent: agent.into(),
                session_id: sid.clone(),
                file_path: format!("{db}#{sid}"),
                size,
                mtime_ms: tu.unwrap_or(mtime_ms),
                codex_home: None,
                title: r["title"]
                    .as_str()
                    .and_then(|s| normalize_line(s, TITLE_MAX_CHARS)),
                title_kind: Some("named".into()),
                cwd: r["directory"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                branch: None,
                model: session_model,
                created_at_ms: tc,
                updated_at_ms: tu,
                message_count: 1,
                total_tokens,
                preview_messages: Vec::new(),
                preview_truncated: false,
                first_user_prompt: None,
                last_user_prompt: None,
                queued_message_count: 0,
                subagent_transcript_count: 0,
                non_user_origin: false,
                daily,
                rate_limits: None,
                gugugaga_chat_id: None,
            })
        })
        .collect()
}

pub fn read_opencode_handoff_text(db_path: &Path, session_id: &str) -> String {
    let safe_id = session_id.replace('\'', "''");
    let sql = format!("SELECT data FROM message WHERE session_id = '{safe_id}' ORDER BY time_created ASC LIMIT 200");
    #[cfg(windows)]
    let rows = sqlite_query_json(db_path, &sql).unwrap_or_default();
    #[cfg(not(windows))]
    let rows: Vec<Value> = {
        let Ok(out) = Command::new("/usr/bin/sqlite3")
            .args(["-readonly", "-json", &db_path.to_string_lossy(), &sql])
            .output()
        else {
            return String::new();
        };
        serde_json::from_slice(&out.stdout).unwrap_or_default()
    };
    let mut lines = Vec::new();
    for r in rows {
        if let Some(raw) = r["data"].as_str() {
            if let Ok(v) = serde_json::from_str::<Value>(raw) {
                let role = v["role"].as_str().unwrap_or("message");
                if let Some(t) = v["content"].as_str().filter(|s| !s.trim().is_empty()) {
                    lines.push(format!("[{role}] {t}"));
                }
            }
        }
    }
    lines.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_opencode_model_and_message_daily_rows() {
        assert_eq!(
            parse_opencode_model(
                r#"{"id":"gpt-6-astra","providerID":"mirasim-byok","variant":"default"}"#
            )
            .as_deref(),
            Some("mirasim-byok/gpt-6-astra")
        );
        assert_eq!(
            parse_opencode_model("openai/gpt-6.1-sol").as_deref(),
            Some("openai/gpt-6.1-sol")
        );

        let dir = std::env::temp_dir().join(format!("ts-oc-db-{}", crate::backend::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("opencode.db");
        let sql = r#"
            CREATE TABLE session (id TEXT PRIMARY KEY, parent_id TEXT, title TEXT, directory TEXT, model TEXT, time_created INTEGER, time_updated INTEGER, time_archived INTEGER, tokens_input INTEGER, tokens_output INTEGER, tokens_reasoning INTEGER, tokens_cache_read INTEGER, tokens_cache_write INTEGER, cost REAL);
            CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, time_updated INTEGER, data TEXT);
            INSERT INTO session VALUES ('s1', NULL, 'Demo', '/tmp/p', '{"id":"gpt-6-astra","providerID":"mirasim-byok"}', 1780000000000, 1780090000000, NULL, 999, 999, 0, 0, 0, 0);
            INSERT INTO session VALUES ('s2', NULL, 'Migrated', '/tmp/p', '{"id":"gpt-6.1-sol","providerID":"mirasim-byok"}', 1780000000000, 1780000000000, NULL, 500, 50, 0, 100, 0, 0);
            INSERT INTO message VALUES ('m1', 's1', 1780000000000, 1780000000000, '{"role":"assistant","providerID":"mirasim-byok","modelID":"gpt-6-astra","time":{"completed":1780000000000},"tokens":{"input":1000,"output":200,"reasoning":10,"cache":{"read":4000,"write":0}},"cost":0}');
            INSERT INTO message VALUES ('m2', 's1', 1780090000000, 1780090000000, '{"role":"assistant","providerID":"mirasim-byok","modelID":"gpt-6-astra","time":{"completed":1780090000000},"tokens":{"input":2000,"output":300,"reasoning":0,"cache":{"read":5000,"write":0}},"cost":0}');
        "#;
        #[cfg(windows)]
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute_batch(sql).unwrap();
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
        let meta = std::fs::metadata(&db).unwrap();
        let sessions = query_opencode_sqlite(&db, meta.len(), 1_780_090_000_000);
        assert_eq!(sessions.len(), 2);
        let s1 = sessions.iter().find(|s| s.session_id == "s1").unwrap();
        assert_eq!(s1.model.as_deref(), Some("mirasim-byok/gpt-6-astra"));
        assert_eq!(s1.daily.len(), 2);
        assert_eq!(s1.total_tokens, 12_510);
        assert!(s1
            .daily
            .iter()
            .all(|d| d.model.as_deref() == Some("mirasim-byok/gpt-6-astra")));
        let s2 = sessions.iter().find(|s| s.session_id == "s2").unwrap();
        assert_eq!(s2.model.as_deref(), Some("mirasim-byok/gpt-6.1-sol"));
        assert_eq!(s2.daily.len(), 1);
        assert_eq!(s2.total_tokens, 650);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
