//! Session wire formatting and user-triggered session actions: titles, subagents, resume, handoff, delete.

use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

use super::super::document::write_whole;
use super::super::launches as recipe;
use super::super::{now, Backend};
use super::index::{mtime_ms, Index};
use super::model::{cwd_aliases, normalize_line, CachedSession};
use super::parse_claude::parse_claude;
use super::parse_other::read_opencode_handoff_text;
use super::time::{format_iso_ms, now_ms};

pub fn session_to_wire(s: &CachedSession) -> Value {
    let label = match s.agent.as_str() {
        "claude" => "Claude",
        "codex" => "Codex",
        "antigravity" => "Antigravity",
        "opencode" => "OpenCode",
        "opencode2" => "OpenCode 2",
        other => other,
    };
    let short_id: String = s.session_id.chars().take(8).collect();
    let title = s
        .title
        .clone()
        .unwrap_or_else(|| format!("{label} {short_id}"));
    let previews: Vec<Value> = s
        .preview_messages
        .iter()
        .map(|m| json!({ "role": m.role, "text": m.text, "timestamp": m.timestamp }))
        .collect();
    let mut obj = json!({
        "id": format!("local:{}:{}:{}", s.agent, s.session_id, s.file_path),
        "executionHostId": "local",
        "executionHostPlatform": crate::platform::PLATFORM,
        "agent": s.agent,
        "sessionId": s.session_id,
        "title": title,
        "cwd": s.cwd,
        "branch": s.branch,
        "model": s.model,
        "filePath": s.file_path,
        "codexHome": if s.agent == "codex" { json!(s.codex_home) } else { Value::Null },
        "createdAt": s.created_at_ms.map(format_iso_ms),
        "updatedAt": s.updated_at_ms.map(format_iso_ms),
        "modifiedAt": format_iso_ms(s.mtime_ms),
        "messageCount": s.message_count,
        "totalTokens": s.total_tokens,
        "previewMessages": previews,
        "queuedMessageCount": s.queued_message_count,
        "subagentTranscriptCount": s.subagent_transcript_count,
        "resumeCommand": build_resume_command(&s.agent, &s.session_id, s.cwd.as_deref(), s.codex_home.as_deref()),
        "subagent": Value::Null,
    });
    if let Some(cwd) = &s.cwd {
        let aliases = cwd_aliases(cwd);
        if !aliases.is_empty() {
            obj["cwdAliases"] = json!(aliases);
        }
    }
    if let Some(tk) = &s.title_kind {
        obj["titleKind"] = json!(tk);
    }
    if s.preview_truncated {
        obj["previewMessagesTruncated"] = json!(true);
    }
    if let Some(lp) = &s.last_user_prompt {
        obj["lastUserPrompt"] = json!(lp);
    }
    if let Some(tc) = &s.gugugaga_chat_id {
        obj["gugugagaChatId"] = json!(tc);
    }
    obj
}

pub fn build_resume_command(
    agent: &str,
    session_id: &str,
    cwd: Option<&str>,
    codex_home: Option<&str>,
) -> String {
    let program = match agent {
        "opencode2" => "opencode",
        "antigravity" => "agy",
        other => other,
    };
    let words = recipe::resuming(agent, session_id)
        .unwrap_or_else(|| format!("--resume {}", shell_quote(session_id)));
    let invoke = format!("{program} {words}");
    let with_env = match codex_home.filter(|s| !s.trim().is_empty()) {
        Some(home) => format!("CODEX_HOME={} {invoke}", shell_quote(home)),
        None => invoke,
    };
    match cwd.filter(|s| !s.trim().is_empty()) {
        Some(dir) => format!("cd {} && {with_env}", shell_quote(dir)),
        None => with_env,
    }
}

fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b':'))
    {
        return s.to_owned();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub fn resolve_titles(index: &Index, args: &Value) -> Value {
    let requests = args["requests"].as_array().cloned().unwrap_or_default();
    if requests.is_empty() {
        return json!({ "titles": [] });
    }
    let codex_titles = index.load_codex_index_titles();
    let agy_titles = index.load_agy_metadata_titles();
    let mut titles = Vec::new();

    for req in requests.iter().take(64) {
        let agent = req["agent"].as_str().unwrap_or_default();
        let session_id = req["sessionId"].as_str().unwrap_or_default().trim();
        if session_id.is_empty() {
            continue;
        }
        if agent == "codex" {
            if let Some(title) = codex_titles.get(session_id) {
                titles.push(json!({ "agent": agent, "sessionId": session_id, "title": title, "kind": "named" }));
                continue;
            }
        } else if agent == "antigravity" {
            if let Some(title) = agy_titles.get(session_id) {
                titles.push(json!({ "agent": agent, "sessionId": session_id, "title": title, "kind": "named" }));
                continue;
            }
        }
        let path = req["transcriptPath"]
            .as_str()
            .map(PathBuf::from)
            .filter(|p| p.is_file())
            .or_else(|| index.find_transcript_path(agent, session_id));
        if let Some(path) = path {
            if let Some(cs) = index.read_or_parse_file(agent, &path) {
                if let Some(title) = cs.title {
                    titles.push(json!({
                        "agent": agent,
                        "sessionId": session_id,
                        "title": title,
                        "kind": cs.title_kind.unwrap_or_else(|| "fallback".into()),
                    }));
                }
            }
        }
    }
    json!({ "titles": titles })
}

pub fn get_first_user_prompt(index: &Index, args: &Value) -> Value {
    let agent = args["agent"].as_str().unwrap_or_default();
    let file_path = args["filePath"].as_str().unwrap_or_default();
    let session_id = args["sessionId"].as_str().unwrap_or_default();
    if file_path.is_empty() {
        return json!({ "prompt": null });
    }
    if let Some(cs) = index.find_cached_or_parse(agent, file_path, session_id) {
        let prompt = cs.first_user_prompt.or_else(|| {
            cs.preview_messages
                .iter()
                .find(|m| m.role == "user")
                .map(|m| m.text.clone())
        });
        return json!({ "prompt": prompt });
    }
    json!({ "prompt": null })
}

pub fn list_subagents(args: &Value) -> Value {
    let agent = args["agent"].as_str().unwrap_or_default();
    let parent = Path::new(args["parentFilePath"].as_str().unwrap_or_default());
    if agent != "claude" || !parent.is_file() {
        return json!({ "sessions": [], "issues": [] });
    }
    let stem = parent
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let dir = parent
        .parent()
        .unwrap_or(Path::new(""))
        .join(stem)
        .join("subagents");
    let Ok(entries) = fs::read_dir(&dir) else {
        return json!({ "sessions": [], "issues": [] });
    };
    let mut rows = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("agent-") || !name.ends_with(".jsonl") {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let Some(mut cs) = parse_claude(&path, meta.len(), mtime_ms(&meta)) else {
            continue;
        };
        let mut agent_type = None;
        if let Ok(bytes) = fs::read(path.with_extension("meta.json")) {
            if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
                if let Some(d) = v["description"]
                    .as_str()
                    .and_then(|s| normalize_line(s, 120))
                {
                    cs.title = Some(d);
                }
                agent_type = v["agentType"].as_str().map(ToOwned::to_owned);
            }
        }
        let mut wire = session_to_wire(&cs);
        let recent = now_ms() - cs.mtime_ms <= 5 * 60_000;
        wire["subagent"] = json!({
            "parentSessionId": stem,
            "agentType": agent_type,
            "status": if recent { json!("running") } else { Value::Null },
        });
        rows.push((cs.updated_at_ms.unwrap_or(cs.mtime_ms), wire));
    }
    rows.sort_by_key(|a| std::cmp::Reverse(a.0));
    json!({ "sessions": rows.into_iter().map(|(_, v)| v).collect::<Vec<_>>(), "issues": [] })
}

pub fn prepare_resume(index: &Index, backend: &Backend, args: &Value) -> Value {
    if args["sourceChat"].is_object() {
        let sid = args["sourceChat"]["sessionId"].as_str().unwrap_or_default();
        let about = backend.chats.about(sid);
        if let Some(provider_sid) = about["session"].as_str() {
            let agent = about["agent"].as_str().unwrap_or("claude");
            let file = index.find_transcript_path(agent, provider_sid);
            let workspace = about["workspace"].as_str().unwrap_or_default();
            let cwd = super::super::projects::workspace_path(workspace);
            return json!({
                "useRealCodexHome": false,
                "cliForkSource": {
                    "agent": agent,
                    "sourceAgent": agent,
                    "sessionId": provider_sid,
                    "filePath": file.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
                    "cwd": cwd,
                    "codexHome": null,
                    "executionHostPlatform": crate::platform::PLATFORM,
                }
            });
        }
    }
    let codex_home = args["codexHome"].as_str().unwrap_or_default();
    json!({ "useRealCodexHome": codex_home.ends_with("codex-runtime-home/home") })
}

pub fn prepare_handoff(data_dir: &Path, args: &Value) -> Value {
    let agent = args["agent"].as_str().unwrap_or_default();
    let file_path = args["filePath"].as_str().unwrap_or_default();
    let session_id = args["sessionId"].as_str().unwrap_or_default();
    if !matches!(agent, "opencode" | "opencode2") {
        return json!({});
    }
    let Some((db_path, sid)) = split_db_path(file_path, session_id) else {
        return json!({});
    };
    let text = read_opencode_handoff_text(Path::new(db_path), sid);
    if text.trim().is_empty() {
        return json!({});
    }
    let out_path =
        data_dir
            .join("handoff-snapshots")
            .join(format!("{}-{}.txt", sanitize_name(sid), now()));
    if write_whole(&out_path, text.as_bytes()).is_ok() {
        json!({ "transcriptPath": out_path.to_string_lossy() })
    } else {
        json!({})
    }
}

pub fn prepare_handoff_prompt(data_dir: &Path, args: &Value) -> Value {
    let title = args["title"].as_str().unwrap_or("Previous session");
    let saved = prepare_handoff(data_dir, args);
    let transcript = saved["transcriptPath"]
        .as_str()
        .map(ToOwned::to_owned)
        .or_else(|| {
            args["filePath"]
                .as_str()
                .filter(|p| !p.is_empty() && !p.contains('#'))
                .map(ToOwned::to_owned)
        });
    let mut summary = format!("Continue from the previous conversation \"{title}\".");
    if let Some(cwd) = args["cwd"].as_str().filter(|s| !s.is_empty()) {
        summary.push_str(&format!("\nWorking directory: {cwd}"));
    }
    if let Some(last) = args["lastUserPrompt"].as_str().filter(|s| !s.is_empty()) {
        summary.push_str(&format!("\nLast user request: {last}"));
    }
    let mut out = json!({ "focused": summary });
    if let Some(path) = transcript {
        out["full"] = json!(format!("{summary}\nFull transcript file: {path}"));
    }
    out
}

pub fn delete_session(index: &Index, args: &Value) -> Value {
    let agent = args["agent"].as_str().unwrap_or_default();
    let file_path = args["filePath"].as_str().unwrap_or_default();
    if file_path.is_empty() {
        return json!({ "outcome": "rejected", "agent": agent, "reason": "invalid-path" });
    }
    if file_path.contains('#') {
        return json!({ "outcome": "rejected", "agent": agent, "reason": "synthetic-path" });
    }
    let chats_dir = index.state_dir().join("chats");
    let is_gugugaga_chat =
        args["gugugagaChatId"].is_string() || Path::new(file_path).starts_with(&chats_dir);
    let allowed_roots: Vec<PathBuf> = if is_gugugaga_chat {
        vec![chats_dir.clone()]
    } else {
        match agent {
            "claude" => index.claude_roots(),
            "codex" => index.codex_roots().into_iter().map(|(p, _)| p).collect(),
            "antigravity" => vec![
                index.home().join(".gemini/antigravity-cli/brain"),
                index.home().join(".gemini/antigravity/brain"),
            ],
            "opencode" => vec![index.home().join(".local/share/opencode/storage")],
            _ => {
                return json!({ "outcome": "rejected", "agent": agent, "reason": "unsupported-agent" });
            }
        }
    };
    let target = Path::new(file_path);
    let Ok(meta) = fs::symlink_metadata(target) else {
        if !missing_target_inside_roots(target, &allowed_roots) {
            return json!({ "outcome": "rejected", "agent": agent, "reason": "path-outside-known-roots" });
        }
        index.evict(file_path);
        return json!({ "outcome": "deleted" });
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return json!({ "outcome": "rejected", "agent": agent, "reason": "unexpected-target-kind" });
    }
    let Ok(real_target) = fs::canonicalize(target) else {
        return json!({ "outcome": "rejected", "agent": agent, "reason": "invalid-path" });
    };
    let inside = allowed_roots.iter().any(|root| {
        fs::canonicalize(root)
            .map(|r| real_target.starts_with(&r) && real_target != r)
            .unwrap_or(false)
    });
    if !inside {
        return json!({ "outcome": "rejected", "agent": agent, "reason": "path-outside-known-roots" });
    }
    if let Err(err) = fs::remove_file(&real_target) {
        return json!({ "outcome": "failed", "agent": agent, "error": err.to_string() });
    }
    if is_gugugaga_chat {
        let chat_id = args["gugugagaChatId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                real_target
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(ToOwned::to_owned)
            });
        if let Some(cid) = chat_id {
            let meta_path = index.state_dir().join("chats.json");
            if let Ok(bytes) = fs::read(&meta_path) {
                if let Ok(mut doc) = serde_json::from_slice::<Value>(&bytes) {
                    if let Some(obj) = doc.as_object_mut() {
                        if obj.remove(&cid).is_some() {
                            let _ = write_whole(&meta_path, doc.to_string().as_bytes());
                        }
                    }
                }
            }
        }
    } else if agent == "claude" {
        let stem = real_target
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if !stem.is_empty() {
            let comp = real_target.parent().unwrap_or(Path::new("")).join(stem);
            if comp.is_dir()
                && !fs::symlink_metadata(&comp).is_ok_and(|m| m.file_type().is_symlink())
            {
                let _ = fs::remove_dir_all(comp);
            }
        }
    }
    index.evict(file_path);
    json!({ "outcome": "deleted" })
}

fn missing_target_inside_roots(target: &Path, allowed_roots: &[PathBuf]) -> bool {
    if !target.is_absolute()
        || target
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return false;
    }
    let mut tail = Vec::new();
    let mut cur = Some(target);
    let mut resolved = None;
    while let Some(path) = cur {
        if let Ok(canon) = fs::canonicalize(path) {
            let mut full = canon;
            for part in tail.into_iter().rev() {
                full.push(part);
            }
            resolved = Some(full);
            break;
        }
        if let Some(name) = path.file_name() {
            tail.push(name.to_os_string());
            cur = path.parent();
        } else {
            break;
        }
    }
    let Some(real_target) = resolved else {
        return false;
    };
    allowed_roots.iter().any(|root| {
        fs::canonicalize(root)
            .map(|r| real_target.starts_with(&r) && real_target != r)
            .unwrap_or(false)
    })
}

fn split_db_path<'a>(file_path: &'a str, fallback_sid: &'a str) -> Option<(&'a str, &'a str)> {
    if let Some((db, sid)) = file_path.split_once('#') {
        if !db.is_empty() && !sid.is_empty() {
            return Some((db, sid));
        }
    }
    (!file_path.is_empty() && !fallback_sid.is_empty()).then_some((file_path, fallback_sid))
}

fn sanitize_name(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect()
}
