//! Streaming parser for Codex rollout JSONL transcripts (`~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl`).

use serde_json::Value;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use super::model::{
    contains_bytes, extract_text_from_content, normalize_line, push_preview, session_id_from_path,
    update_bounds, CachedSession, CodexLimitWindow, CodexRateLimits, DailyUsage, LARGE_LINE_SKIP,
    PROMPT_MAX_CHARS, TITLE_MAX_CHARS,
};
use super::pricing::CODEX_LONG_CONTEXT_THRESHOLD;
use super::time::{local_day_string, parse_timestamp_ms};

#[derive(Clone, Copy, Default)]
struct RawUsage {
    input: u64,
    cached_input: u64,
    output: u64,
    reasoning_output: u64,
    total: u64,
}

fn read_usage(v: &Value) -> Option<RawUsage> {
    if !v.is_object() {
        return None;
    }
    let input = v["input_tokens"].as_u64().unwrap_or(0);
    let cached_input = v["cached_input_tokens"]
        .as_u64()
        .or_else(|| v["cache_read_input_tokens"].as_u64())
        .unwrap_or(0);
    let output = v["output_tokens"].as_u64().unwrap_or(0);
    let reasoning_output = v["reasoning_output_tokens"].as_u64().unwrap_or(0);
    let total = v["total_tokens"].as_u64().unwrap_or(input + output);
    Some(RawUsage {
        input,
        cached_input,
        output,
        reasoning_output,
        total,
    })
}

fn is_non_user_origin(payload: &Value) -> bool {
    let thread_source = payload["thread_source"]
        .as_str()
        .or_else(|| payload["threadSource"].as_str())
        .map(str::to_ascii_lowercase);
    if thread_source.as_deref() == Some("user") {
        return false;
    }
    if matches!(
        thread_source.as_deref(),
        Some("subagent" | "guardian_review" | "memory_consolidation")
    ) {
        return true;
    }
    let outer = payload["source"].as_str().or_else(|| {
        payload["source"]
            .as_object()
            .filter(|m| m.len() == 1)
            .and_then(|m| m.keys().next().map(String::as_str))
    });
    matches!(outer, Some("subagent" | "internal"))
}

fn unwrap_request(text: &str) -> String {
    let trimmed = text.trim_start();
    if trimmed.starts_with('#') || trimmed.starts_with('<') {
        for marker in ["\n## My request:\n", "\n## My request for Codex:\n"] {
            if let Some(pos) = text.rfind(marker) {
                let body = text[pos + marker.len()..].trim();
                if !body.is_empty() {
                    return body.to_owned();
                }
            }
        }
    }
    text.trim().to_owned()
}

fn is_env_context(text: &str) -> bool {
    let s = text.trim_start();
    s.starts_with("<environment_context>")
        || s.starts_with("<INSTRUCTIONS>")
        || s.starts_with("<skill>")
}

pub fn parse_codex_rate_limits(raw: &Value, observed_at_ms: i64) -> Option<CodexRateLimits> {
    if !raw.is_object() {
        return None;
    }
    let parse_win = |w: &Value, default_mins: u64| -> Option<CodexLimitWindow> {
        let used = w["used_percent"]
            .as_f64()
            .or_else(|| w["usedPercent"].as_f64())?;
        if !used.is_finite() {
            return None;
        }
        let mins = w["window_minutes"]
            .as_u64()
            .or_else(|| w["windowDurationMins"].as_u64())
            .unwrap_or(default_mins);
        let resets_raw = w["resets_at"].as_i64().or_else(|| w["resetsAt"].as_i64());
        let resets_at_ms =
            resets_raw
                .filter(|&r| r > 0)
                .map(|r| if r >= 1_000_000_000_000 { r } else { r * 1000 });
        Some(CodexLimitWindow {
            used_percent: used.clamp(0.0, 100.0),
            window_minutes: mins,
            resets_at_ms,
        })
    };
    let primary = parse_win(&raw["primary"], 300);
    let secondary = parse_win(&raw["secondary"], 10080);
    if primary.is_none() && secondary.is_none() {
        return None;
    }
    let plan_type = raw["plan_type"]
        .as_str()
        .or_else(|| raw["planType"].as_str())
        .map(ToOwned::to_owned);
    let credits = (!raw["credits"].is_null()).then(|| raw["credits"].clone());
    Some(CodexRateLimits {
        observed_at_ms,
        primary,
        secondary,
        plan_type,
        credits,
    })
}

/// Fast header probe: reads line 1 (`session_meta`) to check `cwd` without scanning the rest of the file.
pub fn probe_codex_cwd(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut reader = BufReader::with_capacity(8192, file);
    let mut buf = Vec::with_capacity(4096);
    for _ in 0..4 {
        buf.clear();
        if reader.read_until(b'\n', &mut buf).ok()? == 0 {
            break;
        }
        if contains_bytes(&buf, b"session_meta") {
            let rec: Value = serde_json::from_slice(&buf).ok()?;
            return rec["payload"]["cwd"].as_str().map(ToOwned::to_owned);
        }
    }
    None
}

pub fn parse_codex(
    path: &Path,
    size: u64,
    mtime_ms: i64,
    codex_home: Option<String>,
) -> Option<CachedSession> {
    let file = File::open(path).ok()?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut buf = Vec::with_capacity(16 * 1024);

    let mut session_id = session_id_from_path(path);
    let mut title: Option<String> = None;
    let mut title_kind = "fallback";
    let mut cwd: Option<String> = None;
    let mut branch: Option<String> = None;
    let mut model: Option<String> = None;
    let mut created_ms: Option<i64> = None;
    let mut updated_ms: Option<i64> = None;
    let mut message_count = 0u64;
    let mut total_tokens = 0u64;
    let mut previews = Vec::new();
    let mut preview_truncated = false;
    let mut first_user_prompt: Option<String> = None;
    let mut last_user_prompt: Option<String> = None;
    let mut saw_meta = false;
    let mut non_user_origin = false;
    let mut paginated = false;
    let mut prev_totals: Option<RawUsage> = None;
    let mut daily_map: HashMap<(String, Option<String>), DailyUsage> = HashMap::new();
    let mut rate_limits: Option<CodexRateLimits> = None;

    loop {
        buf.clear();
        if reader.read_until(b'\n', &mut buf).ok()? == 0 {
            break;
        }
        let keep = contains_bytes(&buf, b"session_meta")
            || contains_bytes(&buf, b"turn_context")
            || contains_bytes(&buf, b"token_count")
            || contains_bytes(&buf, b"thread_settings_applied")
            || contains_bytes(&buf, b"UserMessage")
            || contains_bytes(&buf, b"AgentMessage")
            || contains_bytes(&buf, b"user_message")
            || contains_bytes(&buf, b"agent_message")
            || (!paginated
                && (contains_bytes(&buf, b"\"type\":\"message\"")
                    || contains_bytes(&buf, b"\"type\": \"message\"")));
        if !keep {
            continue;
        }
        if buf.len() > LARGE_LINE_SKIP
            && !contains_bytes(&buf, b"token_count")
            && !contains_bytes(&buf, b"session_meta")
        {
            continue;
        }
        let Ok(rec) = serde_json::from_slice::<Value>(&buf) else {
            continue;
        };
        let ts = parse_timestamp_ms(&rec["timestamp"]);
        update_bounds(&mut created_ms, &mut updated_ms, ts);

        let kind = rec["type"].as_str().unwrap_or_default();
        let payload = &rec["payload"];
        if !payload.is_object() {
            continue;
        }

        match kind {
            "session_meta" if !saw_meta => {
                non_user_origin = is_non_user_origin(payload);
                saw_meta = true;
                paginated = payload["history_mode"].as_str() == Some("paginated");
                if let Some(id) = payload["id"]
                    .as_str()
                    .or_else(|| payload["session_id"].as_str())
                    .filter(|s| !s.is_empty())
                {
                    session_id = id.to_owned();
                }
                if let Some(c) = payload["cwd"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    cwd = Some(c.to_owned());
                }
                if let Some(b) = payload["git"]["branch"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    branch = Some(b.to_owned());
                }
                if !non_user_origin {
                    if let Some(t) = payload["title"]
                        .as_str()
                        .and_then(|s| normalize_line(s, TITLE_MAX_CHARS))
                    {
                        title = Some(t);
                        title_kind = "named";
                    }
                }
            }
            "turn_context" => {
                if let Some(c) = payload["cwd"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    cwd = Some(c.to_owned());
                }
                if let Some(m) = payload["model"]
                    .as_str()
                    .or_else(|| payload["model_name"].as_str())
                    .filter(|s| !s.is_empty())
                {
                    model = Some(m.to_owned());
                }
            }
            "response_item"
                if !paginated
                    && !non_user_origin
                    && payload["type"].as_str() == Some("message") =>
            {
                let role = match payload["role"].as_str() {
                    Some("user") => "user",
                    Some("assistant") => "assistant",
                    _ => continue,
                };
                let Some(raw) = extract_text_from_content(&payload["content"]) else {
                    continue;
                };
                if role == "user" && is_env_context(&raw) {
                    continue;
                }
                record_message(
                    role,
                    &raw,
                    ts,
                    &mut message_count,
                    &mut title,
                    &mut first_user_prompt,
                    &mut last_user_prompt,
                    &mut previews,
                    &mut preview_truncated,
                );
            }
            "event_msg" => match payload["type"].as_str().unwrap_or_default() {
                "thread_settings_applied" => {
                    let ts = &payload["thread_settings"];
                    if payload["thread_id"].is_null()
                        || payload["thread_id"].as_str() == Some(session_id.as_str())
                    {
                        if let Some(c) = ts["cwd"].as_str().filter(|s| !s.is_empty()) {
                            cwd = Some(c.to_owned());
                        }
                        if let Some(m) = ts["model"]
                            .as_str()
                            .or_else(|| ts["model_name"].as_str())
                            .filter(|s| !s.is_empty())
                        {
                            model = Some(m.to_owned());
                        }
                    }
                }
                "item_completed" if paginated && !non_user_origin => {
                    let item = &payload["item"];
                    let role = match item["type"].as_str() {
                        Some("UserMessage" | "user_message") => "user",
                        Some("AgentMessage" | "agent_message") => "assistant",
                        _ => continue,
                    };
                    if let Some(raw) = extract_text_from_content(&item["content"]) {
                        record_message(
                            role,
                            &raw,
                            ts,
                            &mut message_count,
                            &mut title,
                            &mut first_user_prompt,
                            &mut last_user_prompt,
                            &mut previews,
                            &mut preview_truncated,
                        );
                    } else {
                        message_count += 1;
                    }
                }
                "user_message" | "agent_message" if !paginated && !non_user_origin => {
                    let role = if payload["type"] == "user_message" {
                        "user"
                    } else {
                        "assistant"
                    };
                    if let Some(raw) = extract_text_from_content(&payload["message"]) {
                        record_message(
                            role,
                            &raw,
                            ts,
                            &mut message_count,
                            &mut title,
                            &mut first_user_prompt,
                            &mut last_user_prompt,
                            &mut previews,
                            &mut preview_truncated,
                        );
                    } else {
                        message_count += 1;
                    }
                }
                "token_count" => {
                    if let Some(rl) =
                        parse_codex_rate_limits(&payload["rate_limits"], ts.unwrap_or(mtime_ms))
                    {
                        rate_limits = Some(rl);
                    }
                    let info = &payload["info"];
                    if !info.is_object() {
                        continue;
                    }
                    if let Some(m) = payload["model"]
                        .as_str()
                        .or_else(|| info["model"].as_str())
                        .filter(|s| !s.is_empty())
                    {
                        model = Some(m.to_owned());
                    }
                    let total_u = read_usage(&info["total_token_usage"]);
                    let last_u = read_usage(&info["last_token_usage"]);
                    let delta = compute_delta(total_u, last_u, &mut prev_totals);
                    if let Some(d) = delta {
                        let cached = d.cached_input.min(d.input);
                        if d.input + cached + d.output + d.reasoning_output + d.total > 0 {
                            total_tokens += d.total;
                            let day = local_day_string(ts.unwrap_or(mtime_ms));
                            let is_long =
                                last_u.is_some() && d.input > CODEX_LONG_CONTEXT_THRESHOLD;
                            let e = daily_map
                                .entry((day.clone(), model.clone()))
                                .or_insert_with(|| DailyUsage {
                                    day,
                                    model: model.clone(),
                                    ..Default::default()
                                });
                            e.turns += 1;
                            e.input += d.input;
                            e.cache_read += cached;
                            e.output += d.output;
                            e.reasoning_output += d.reasoning_output;
                            e.total += d.total;
                            if is_long {
                                e.long_input += d.input;
                                e.long_cache_read += cached;
                                e.long_output += d.output;
                            }
                        }
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    Some(CachedSession {
        agent: "codex".into(),
        session_id,
        file_path: path.to_string_lossy().into_owned(),
        size,
        mtime_ms,
        codex_home,
        title,
        title_kind: Some(title_kind.into()),
        cwd,
        branch,
        model,
        created_at_ms: created_ms,
        updated_at_ms: updated_ms,
        message_count,
        total_tokens,
        preview_messages: previews,
        preview_truncated,
        first_user_prompt,
        last_user_prompt,
        queued_message_count: 0,
        subagent_transcript_count: 0,
        non_user_origin,
        daily: daily_map.into_values().collect(),
        rate_limits,
        gugugaga_chat_id: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn record_message(
    role: &str,
    raw: &str,
    ts: Option<i64>,
    message_count: &mut u64,
    title: &mut Option<String>,
    first_prompt: &mut Option<String>,
    last_prompt: &mut Option<String>,
    previews: &mut Vec<super::model::PreviewMessage>,
    truncated: &mut bool,
) {
    *message_count += 1;
    let text = if role == "user" {
        unwrap_request(raw)
    } else {
        raw.to_owned()
    };
    if role == "user" {
        if title.is_none() {
            *title = normalize_line(&text, TITLE_MAX_CHARS);
        }
        if first_prompt.is_none() {
            *first_prompt = normalize_line(&text, PROMPT_MAX_CHARS);
        }
        if let Some(p) = normalize_line(&text, PROMPT_MAX_CHARS) {
            *last_prompt = Some(p);
        }
    }
    push_preview(previews, truncated, role, &text, ts);
}

fn same_usage(a: RawUsage, b: RawUsage) -> bool {
    a.input == b.input
        && a.cached_input == b.cached_input
        && a.output == b.output
        && a.reasoning_output == b.reasoning_output
}

fn is_monotonic(cur: RawUsage, prev: RawUsage) -> bool {
    cur.input >= prev.input
        && cur.cached_input >= prev.cached_input
        && cur.output >= prev.output
        && cur.reasoning_output >= prev.reasoning_output
}

fn usage_magnitude(u: RawUsage) -> u64 {
    u.input + u.cached_input + u.output + u.reasoning_output
}

fn looks_like_stale_regression(cur: RawUsage, prev: RawUsage, last: RawUsage) -> bool {
    let (pm, cm, lm) = (
        usage_magnitude(prev),
        usage_magnitude(cur),
        usage_magnitude(last),
    );
    if pm == 0 || cm == 0 || lm == 0 {
        return false;
    }
    cm.saturating_mul(100) >= pm.saturating_mul(98) || cm.saturating_add(lm.saturating_mul(2)) >= pm
}

fn compute_delta(
    total_u: Option<RawUsage>,
    last_u: Option<RawUsage>,
    prev: &mut Option<RawUsage>,
) -> Option<RawUsage> {
    match (total_u, last_u) {
        (Some(tot), Some(last)) => {
            if let Some(p) = *prev {
                if same_usage(tot, p) {
                    return None;
                }
                if !is_monotonic(tot, p) && looks_like_stale_regression(tot, p, last) {
                    return None;
                }
            }
            // On split/resumed rollouts or compaction, `last_token_usage` is the real turn delta.
            *prev = Some(tot);
            Some(last)
        }
        (Some(tot), None) => {
            if let Some(p) = *prev {
                if same_usage(tot, p) {
                    return None;
                }
                if !is_monotonic(tot, p) {
                    *prev = Some(tot);
                    return None;
                }
                *prev = Some(tot);
                return Some(RawUsage {
                    input: tot.input - p.input,
                    cached_input: tot.cached_input - p.cached_input,
                    output: tot.output - p.output,
                    reasoning_output: tot.reasoning_output - p.reasoning_output,
                    total: tot.total.saturating_sub(p.total),
                });
            }
            *prev = Some(tot);
            Some(tot)
        }
        (None, Some(last)) => {
            if let Some(p) = *prev {
                *prev = Some(RawUsage {
                    input: p.input + last.input,
                    cached_input: p.cached_input + last.cached_input,
                    output: p.output + last.output,
                    reasoning_output: p.reasoning_output + last.reasoning_output,
                    total: p.total + last.total,
                });
            }
            Some(last)
        }
        (None, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    #[test]
    fn parses_codex_paginated_tokens_and_rate_limits() {
        let dir = std::env::temp_dir().join(format!("ts-hist-cx-{}", crate::backend::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path =
            dir.join("rollout-2026-06-01T10-00-00-22222222-2222-2222-2222-222222222222.jsonl");
        let mut f = File::create(&path).unwrap();
        for l in [
            json!({"timestamp":"2026-06-01T10:00:00.000Z","type":"session_meta","payload":{"id":"c1","cwd":"/tmp/repo","history_mode":"paginated","source":"cli","git":{"branch":"dev"}}}),
            json!({"timestamp":"2026-06-01T10:00:01.000Z","type":"turn_context","payload":{"cwd":"/tmp/repo","model":"gpt-5.5"}}),
            json!({"timestamp":"2026-06-01T10:00:02.000Z","type":"event_msg","payload":{"type":"item_completed","item":{"type":"UserMessage","content":[{"type":"text","text":"Run unit tests"}]}}}),
            json!({"timestamp":"2026-06-01T10:00:05.000Z","type":"event_msg","payload":{"type":"item_completed","item":{"type":"AgentMessage","content":[{"type":"Text","text":"All 12 passed."}]}}}),
            json!({"timestamp":"2026-06-01T10:00:06.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":12000,"cached_input_tokens":9000,"output_tokens":300,"reasoning_output_tokens":100,"total_tokens":12300},"last_token_usage":{"input_tokens":12000,"cached_input_tokens":9000,"output_tokens":300,"reasoning_output_tokens":100,"total_tokens":12300}},"rate_limits":{"primary":{"used_percent":37,"window_minutes":300,"resets_at":1800000000},"secondary":{"used_percent":12,"window_minutes":10080,"resets_at":1800300000},"plan_type":"plus"}}}),
        ] {
            writeln!(f, "{l}").unwrap();
        }
        let meta = std::fs::metadata(&path).unwrap();
        let s = parse_codex(&path, meta.len(), 1_780_000_000_000, None).unwrap();
        assert_eq!(s.session_id, "c1");
        assert_eq!(s.title.as_deref(), Some("Run unit tests"));
        assert_eq!(s.total_tokens, 12300);
        assert_eq!(s.daily[0].cache_read, 9000);
        assert_eq!(
            s.rate_limits
                .as_ref()
                .unwrap()
                .primary
                .as_ref()
                .unwrap()
                .used_percent,
            37.0
        );
        assert_eq!(
            CachedSession::from_json(&s.to_json()).unwrap().session_id,
            "c1"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn handles_split_rollout_heartbeats_settings_model_and_subagents() {
        let dir =
            std::env::temp_dir().join(format!("ts-hist-cx-split-{}", crate::backend::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rollout-2026-10-15T11-42-42-sub_1.jsonl");
        let mut f = File::create(&path).unwrap();
        for l in [
            json!({"timestamp":"2026-10-15T03:42:42Z","type":"session_meta","payload":{"id":"sub-1","cwd":"/tmp/r","source":{"subagent":"x"}}}),
            json!({"timestamp":"2026-10-15T03:42:43Z","type":"event_msg","payload":{"type":"thread_settings_applied","thread_id":"sub-1","thread_settings":{"model":"gpt-6-astra"}}}),
            json!({"timestamp":"2026-10-15T03:43:00Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1_000_000_000,"cached_input_tokens":900_000_000,"output_tokens":100_000,"reasoning_output_tokens":10_000,"total_tokens":1_000_100_000},"last_token_usage":{"input_tokens":9_000,"cached_input_tokens":8_000,"output_tokens":1_000,"reasoning_output_tokens":100,"total_tokens":10_000}}}}),
            json!({"timestamp":"2026-10-15T03:43:20Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1_000_000_000,"cached_input_tokens":900_000_000,"output_tokens":100_000,"reasoning_output_tokens":10_000,"total_tokens":1_000_100_000},"last_token_usage":{"input_tokens":9_000,"cached_input_tokens":8_000,"output_tokens":1_000,"reasoning_output_tokens":100,"total_tokens":10_000}}}}),
        ] {
            writeln!(f, "{l}").unwrap();
        }
        let meta = std::fs::metadata(&path).unwrap();
        let s = parse_codex(&path, meta.len(), 1_780_000_000_000, None).unwrap();
        assert!(s.non_user_origin);
        assert_eq!(s.model.as_deref(), Some("gpt-6-astra"));
        assert_eq!(s.total_tokens, 10_000);
        assert_eq!(s.daily.len(), 1);
        assert_eq!(s.daily[0].model.as_deref(), Some("gpt-6-astra"));
        assert_eq!(s.daily[0].turns, 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
