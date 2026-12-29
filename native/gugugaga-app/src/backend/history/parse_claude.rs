//! Streaming parser for Claude Code JSONL transcripts (`~/.claude/projects/<bucket>/<id>.jsonl`).

use serde_json::Value;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use super::model::{
    contains_bytes, encode_claude_project_path, extract_text_from_content, normalize_line,
    push_preview, session_id_from_path, update_bounds, CachedSession, DailyUsage, LARGE_LINE_SKIP,
    PROMPT_MAX_CHARS, TITLE_MAX_CHARS,
};
use super::pricing::{
    claude_long_context_threshold, normalize_codex_model, CODEX_LONG_CONTEXT_THRESHOLD,
};
use super::time::{local_day_string, parse_timestamp_ms};

struct ClaudeTurn {
    day: String,
    model: Option<String>,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    cache_write_1h: u64,
}

fn is_harness_text(text: &str) -> bool {
    let s = text.trim_start();
    [
        "<local-command-caveat",
        "<command-name>",
        "<local-command-stdout>",
        "<task-notification>",
        "<system-reminder>",
        "<bash-input>",
        "<bash-stdout>",
    ]
    .iter()
    .any(|prefix| s.starts_with(prefix))
}

fn count_subagents(file: &Path) -> u64 {
    let Some(parent) = file.parent() else {
        return 0;
    };
    let stem = file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let Ok(entries) = std::fs::read_dir(parent.join(stem).join("subagents")) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            let s = name.to_string_lossy();
            s.starts_with("agent-") && s.ends_with(".jsonl")
        })
        .count() as u64
}

fn dedupe_key(rec: &Value, msg: &Value) -> Option<String> {
    let mid = msg["id"].as_str().filter(|s| !s.is_empty());
    let rid = rec["requestId"].as_str().filter(|s| !s.is_empty());
    match (mid, rid) {
        (Some(m), Some(r)) => Some(format!("{m}:{r}")),
        (Some(m), None) => Some(m.to_owned()),
        (None, Some(r)) => Some(r.to_owned()),
        (None, None) => rec["uuid"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
    }
}

pub fn parse_claude(path: &Path, size: u64, mtime_ms: i64) -> Option<CachedSession> {
    let file = File::open(path).ok()?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut buf = Vec::with_capacity(16 * 1024);

    let is_subagent = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        == Some("subagents");
    let bucket = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .map(ToOwned::to_owned);
    let mut session_id = session_id_from_path(path);
    let mut custom_title: Option<String> = None;
    let mut ai_title: Option<String> = None;
    let mut meta_title: Option<String> = None;
    let mut first_user_title: Option<String> = None;
    let mut first_user_prompt: Option<String> = None;
    let mut last_user_prompt: Option<String> = None;
    let mut cwd: Option<String> = None;
    let mut cwd_locked = false;
    let mut branch: Option<String> = None;
    let mut model: Option<String> = None;
    let mut created_ms: Option<i64> = None;
    let mut updated_ms: Option<i64> = None;
    let mut message_count = 0u64;
    let mut queued = 0u64;
    let mut previews = Vec::new();
    let mut preview_truncated = false;
    let mut after_caveat = false;
    let mut turns: Vec<ClaudeTurn> = Vec::new();
    let mut turn_idx: HashMap<String, usize> = HashMap::new();

    loop {
        buf.clear();
        if reader.read_until(b'\n', &mut buf).ok()? == 0 {
            break;
        }
        let interesting = contains_bytes(&buf, b"\"assistant\"")
            || contains_bytes(&buf, b"\"user\"")
            || contains_bytes(&buf, b"\"custom-title\"")
            || contains_bytes(&buf, b"\"ai-title\"")
            || contains_bytes(&buf, b"\"agent-name\"")
            || contains_bytes(&buf, b"\"last-prompt\"")
            || contains_bytes(&buf, b"\"queue-operation\"");
        if !interesting {
            continue;
        }
        if buf.len() > LARGE_LINE_SKIP
            && !contains_bytes(&buf, b"\"assistant\"")
            && contains_bytes(&buf, b"\"tool_result\"")
        {
            message_count += 1;
            continue;
        }
        let Ok(rec) = serde_json::from_slice::<Value>(&buf) else {
            continue;
        };
        let Some(kind) = rec["type"].as_str() else {
            continue;
        };

        if let Some(sid) = rec["sessionId"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            session_id = sid.to_owned();
        }
        let ts = parse_timestamp_ms(&rec["timestamp"]);
        update_bounds(&mut created_ms, &mut updated_ms, ts);

        if let Some(c) = rec["cwd"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            if !cwd_locked {
                if bucket
                    .as_deref()
                    .is_some_and(|b| encode_claude_project_path(c) == b)
                {
                    cwd = Some(c.to_owned());
                    cwd_locked = true;
                } else if cwd.is_none() {
                    cwd = Some(c.to_owned());
                }
            }
        }
        if let Some(b) = rec["gitBranch"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            branch = Some(b.to_owned());
        }

        match kind {
            "custom-title" => {
                custom_title = rec["customTitle"]
                    .as_str()
                    .and_then(|s| normalize_line(s, TITLE_MAX_CHARS));
            }
            "ai-title" => {
                if let Some(t) = rec["aiTitle"]
                    .as_str()
                    .and_then(|s| normalize_line(s, TITLE_MAX_CHARS))
                {
                    ai_title = Some(t);
                }
            }
            "agent-name" if ai_title.is_none() && meta_title.is_none() => {
                meta_title = rec["agentName"]
                    .as_str()
                    .and_then(|s| normalize_line(s, TITLE_MAX_CHARS));
            }
            "last-prompt" => {
                if let Some(p) = rec["lastPrompt"]
                    .as_str()
                    .and_then(|s| normalize_line(s, PROMPT_MAX_CHARS))
                {
                    last_user_prompt = Some(p);
                }
            }
            "queue-operation" => match rec["operation"].as_str() {
                Some("enqueue")
                    if rec["content"]
                        .as_str()
                        .is_some_and(|s| !s.trim().is_empty()) =>
                {
                    queued += 1
                }
                Some("remove" | "dequeue") => queued = queued.saturating_sub(1),
                _ => {}
            },
            "user" if !is_subagent => {
                message_count += 1;
                if let Some(text) = extract_text_from_content(&rec["message"]["content"]) {
                    let harness = is_harness_text(&text);
                    let meta = rec["isMeta"] == true || harness;
                    let follows_caveat = after_caveat;
                    after_caveat =
                        harness && text.trim_start().starts_with("<local-command-caveat");
                    if !meta {
                        if first_user_title.is_none() {
                            first_user_title = normalize_line(&text, TITLE_MAX_CHARS);
                        }
                        if first_user_prompt.is_none() {
                            first_user_prompt = normalize_line(&text, PROMPT_MAX_CHARS);
                        }
                        push_preview(&mut previews, &mut preview_truncated, "user", &text, ts);
                    } else if (!harness || (!follows_caveat && !after_caveat))
                        && meta_title.is_none()
                    {
                        meta_title = normalize_line(&text, TITLE_MAX_CHARS);
                    }
                }
            }
            "assistant" => {
                let msg = &rec["message"];
                let m = msg["model"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if m == Some("<synthetic>") {
                    continue;
                }
                message_count += 1;
                if let Some(m) = m {
                    model = Some(m.to_owned());
                }
                if !is_subagent {
                    if let Some(text) = extract_text_from_content(&msg["content"]) {
                        push_preview(
                            &mut previews,
                            &mut preview_truncated,
                            "assistant",
                            &text,
                            ts,
                        );
                    }
                }
                let u = &msg["usage"];
                if u.is_object() {
                    let input = u["input_tokens"].as_u64().unwrap_or(0);
                    let output = u["output_tokens"].as_u64().unwrap_or(0);
                    let cache_read = u["cache_read_input_tokens"].as_u64().unwrap_or(0);
                    let cache_write = u["cache_creation_input_tokens"].as_u64().unwrap_or(0);
                    let cache_write_1h = u["cache_creation"]["ephemeral_1h_input_tokens"]
                        .as_u64()
                        .unwrap_or(0)
                        .min(cache_write);
                    if input + output + cache_read + cache_write > 0 {
                        let day = local_day_string(ts.unwrap_or(mtime_ms));
                        if let Some(key) = dedupe_key(&rec, msg) {
                            if let Some(&idx) = turn_idx.get(&key) {
                                let t = &mut turns[idx];
                                t.input = t.input.max(input);
                                t.output = t.output.max(output);
                                t.cache_read = t.cache_read.max(cache_read);
                                t.cache_write = t.cache_write.max(cache_write);
                                t.cache_write_1h = t.cache_write_1h.max(cache_write_1h);
                                continue;
                            }
                            turn_idx.insert(key, turns.len());
                        }
                        turns.push(ClaudeTurn {
                            day,
                            model: m.map(ToOwned::to_owned),
                            input,
                            output,
                            cache_read,
                            cache_write,
                            cache_write_1h,
                        });
                    }
                }
            }
            _ => {}
        }
    }

    let mut daily_map: HashMap<(String, Option<String>), DailyUsage> = HashMap::new();
    let mut total_tokens = 0u64;
    for t in turns {
        let sum = t.input + t.output + t.cache_read + t.cache_write;
        total_tokens += sum;
        let prompt = t.input + t.cache_read + t.cache_write;
        let is_long = claude_long_context_threshold(t.model.as_deref())
            .or_else(|| {
                normalize_codex_model(t.model.as_deref()?).map(|_| CODEX_LONG_CONTEXT_THRESHOLD)
            })
            .is_some_and(|th| prompt > th);
        let e = daily_map
            .entry((t.day.clone(), t.model.clone()))
            .or_insert_with(|| DailyUsage {
                day: t.day,
                model: t.model,
                ..Default::default()
            });
        e.turns += 1;
        if t.cache_read == 0 {
            e.zero_cache_read_turns += 1;
        }
        e.input += t.input;
        e.output += t.output;
        e.cache_read += t.cache_read;
        e.cache_write += t.cache_write;
        e.cache_write_1h += t.cache_write_1h;
        e.total += sum;
        if is_long {
            e.long_input += t.input;
            e.long_output += t.output;
            e.long_cache_read += t.cache_read;
            e.long_cache_write += t.cache_write;
            e.long_cache_write_1h += t.cache_write_1h;
        }
    }

    let (title, title_kind) = if custom_title.is_some() {
        (custom_title, Some("named".into()))
    } else if ai_title.is_some() {
        (ai_title, Some("named".into()))
    } else {
        (first_user_title.or(meta_title), Some("fallback".into()))
    };

    Some(CachedSession {
        agent: "claude".into(),
        session_id,
        file_path: path.to_string_lossy().into_owned(),
        size,
        mtime_ms,
        codex_home: None,
        title,
        title_kind,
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
        queued_message_count: queued,
        subagent_transcript_count: if is_subagent {
            0
        } else {
            count_subagents(path)
        },
        non_user_origin: is_subagent,
        daily: daily_map.into_values().collect(),
        rate_limits: None,
        gugugaga_chat_id: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    #[test]
    fn parses_claude_dedupes_usage_and_extracts_title() {
        let dir = std::env::temp_dir().join(format!("ts-hist-cl-{}", crate::backend::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("11111111-1111-1111-1111-111111111111.jsonl");
        let mut f = File::create(&path).unwrap();
        for l in [
            json!({"type":"user","cwd":"/tmp/demo","gitBranch":"main","timestamp":"2026-06-01T10:00:00.000Z","sessionId":"s1","message":{"role":"user","content":"Fix the build"}}),
            json!({"type":"assistant","cwd":"/tmp/demo","timestamp":"2026-06-01T10:00:05.000Z","sessionId":"s1","requestId":"r1","message":{"id":"m1","model":"claude-opus-5-6","content":[{"type":"thinking","thinking":"hmm"}],"usage":{"input_tokens":10,"output_tokens":5,"cache_read_input_tokens":100,"cache_creation_input_tokens":50,"cache_creation":{"ephemeral_1h_input_tokens":50}}}}),
            json!({"type":"assistant","cwd":"/tmp/demo","timestamp":"2026-06-01T10:00:06.000Z","sessionId":"s1","requestId":"r1","message":{"id":"m1","model":"claude-opus-5-6","content":[{"type":"text","text":"Build is green."}],"usage":{"input_tokens":10,"output_tokens":40,"cache_read_input_tokens":100,"cache_creation_input_tokens":50,"cache_creation":{"ephemeral_1h_input_tokens":50}}}}),
            json!({"type":"last-prompt","lastPrompt":"Fix the build","sessionId":"s1"}),
            json!({"type":"ai-title","aiTitle":"Fix build error","sessionId":"s1"}),
        ] {
            writeln!(f, "{l}").unwrap();
        }
        let meta = std::fs::metadata(&path).unwrap();
        let s = parse_claude(&path, meta.len(), 1_780_000_000_000).unwrap();
        assert_eq!(s.session_id, "s1");
        assert_eq!(s.title.as_deref(), Some("Fix build error"));
        assert_eq!(s.title_kind.as_deref(), Some("named"));
        assert_eq!(s.total_tokens, 200);
        assert_eq!(s.daily[0].turns, 1);
        assert_eq!(s.daily[0].cache_write_1h, 50);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn parses_subagent_usage_and_gpt_long_context_inside_claude() {
        let dir = std::env::temp_dir().join(format!("ts-hist-cl-sub-{}", crate::backend::new_id()));
        let sub = dir.join("parent/subagents");
        std::fs::create_dir_all(&sub).unwrap();
        let path = sub.join("agent-a1.jsonl");
        let mut f = File::create(&path).unwrap();
        writeln!(
            f,
            "{}",
            json!({"type":"assistant","cwd":"/tmp/demo","timestamp":"2026-06-01T10:00:05Z","sessionId":"parent-id","requestId":"r1","message":{"id":"m1","model":"gpt-6.2-astra","content":[{"type":"text","text":"done"}],"usage":{"input_tokens":100_000,"output_tokens":500,"cache_read_input_tokens":200_000,"cache_creation_input_tokens":0}}})
        )
        .unwrap();
        let meta = std::fs::metadata(&path).unwrap();
        let s = parse_claude(&path, meta.len(), 1_780_000_000_000).unwrap();
        assert!(s.non_user_origin);
        assert_eq!(s.session_id, "parent-id");
        assert!(s.preview_messages.is_empty());
        assert_eq!(s.daily.len(), 1);
        assert_eq!(s.daily[0].long_input, 100_000);
        assert_eq!(s.daily[0].long_cache_read, 200_000);
        assert_eq!(s.daily[0].long_output, 500);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
