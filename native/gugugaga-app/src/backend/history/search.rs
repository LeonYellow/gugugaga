//! Full-text and operator search across past agent transcripts without an external database.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::time::{Duration, Instant};

use super::super::projects::workspace_path;
use super::super::Backend;
use super::actions::build_resume_command;
use super::index::Index;
use super::model::{
    contains_bytes, extract_text_from_content, matches_scope, norm_path, normalize_line,
    strip_context_wrapper, CachedSession,
};
use super::time::{format_iso_ms, parse_iso_ms, parse_timestamp_ms};

const DEFAULT_LIMIT: usize = 30;
const MAX_LIMIT: usize = 100;
const SCAN_BUDGET: Duration = Duration::from_millis(2500);
const MAX_FILES_SCANNED: usize = 500;
const MAX_LINE_BYTES: usize = 256 * 1024;

#[derive(Default)]
struct QueryParts {
    terms: Vec<String>,
    repo_terms: Vec<String>,
    path_terms: Vec<String>,
}

struct Evidence {
    snippet: String,
    role: &'static str,
    timestamp: Option<String>,
}

pub fn search_status(backend: &Backend, index: &Index) -> Value {
    let enabled = backend.preferences.setting("aiVaultSearch")["enabled"] == true;
    let sessions = index.refresh_all(None, false);
    let mut by_agent: HashMap<String, u64> = HashMap::new();
    let mut messages = 0u64;
    let mut count = 0u64;
    for s in &sessions {
        if s.non_user_origin {
            continue;
        }
        count += 1;
        messages += s.message_count;
        *by_agent.entry(s.agent.clone()).or_insert(0) += 1;
    }
    let last = index.last_scan_ms();
    json!({
        "supportedAgents": ["claude", "codex", "antigravity", "opencode", "opencode2"],
        "supportsQoderHistory": false,
        "supportsJcodeHistory": false,
        "enabled": enabled,
        "phase": "current",
        "filesIndexed": count,
        "filesDue": 0,
        "filesFailed": 0,
        "messagesIndexed": messages,
        "degradedRoots": [],
        "lastReconcileAt": last,
        "lastSweepCompletedAt": last,
        "sessionsByAgent": by_agent,
        "generation": index.generation(),
    })
}

pub fn search_sessions(backend: &Backend, index: &Index, request: &Value) -> Value {
    let started = Instant::now();
    let raw_query = request["query"].as_str().unwrap_or_default();
    let query = parse_query(raw_query);
    let limit = request["limit"]
        .as_u64()
        .map_or(DEFAULT_LIMIT, |n| (n as usize).clamp(1, MAX_LIMIT));
    let sort_newest = request["filters"]["sort"].as_str() == Some("newest");
    let search_titles = request["titles"] != false;

    let generation = index.generation();
    let offset = match request["cursor"].as_str() {
        None | Some("") => 0usize,
        Some(cursor) => match parse_cursor(cursor) {
            Some((gen, off)) if gen == generation => off,
            Some((gen, _)) => {
                return json!({
                    "kind": "stale-cursor",
                    "generation": generation,
                    "expectedGeneration": gen,
                });
            }
            None => return json!({ "kind": "malformed-cursor" }),
        },
    };

    let agents_filter: Option<HashSet<String>> =
        request["filters"]["agents"].as_array().map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        });
    let since_ms = request["filters"]["since"].as_str().and_then(parse_iso_ms);
    let scope_paths = resolve_scope_paths(backend, request);
    if request["within"].is_object() && scope_paths.is_empty() {
        return json!({ "kind": "unavailable", "reason": "scope-unknown" });
    }

    let named_map: HashMap<(String, String), u64> = request["namedSessions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let a = entry["agent"].as_str()?.to_owned();
            let id = entry["sessionId"].as_str()?.to_owned();
            let fit = entry["fit"].as_u64().unwrap_or(1);
            Some(((a, id), fit))
        })
        .collect();

    let mut sessions = index.refresh_all(None, true);
    let owned = index.owned_provider_sessions();
    sessions.retain(|s| {
        !s.non_user_origin
            && (s.gugugaga_chat_id.is_some()
                || !owned.contains(&(s.agent.clone(), s.session_id.clone())))
    });
    // Filter metadata predicates first so we scan the minimum set of transcript files.
    sessions.retain(|s| {
        if let Some(allowed) = &agents_filter {
            if !allowed.contains(&s.agent) {
                return false;
            }
        }
        if !scope_paths.is_empty()
            && !s
                .cwd
                .as_deref()
                .is_some_and(|c| matches_scope(c, &scope_paths))
        {
            return false;
        }
        if let Some(since) = since_ms {
            let at = s.updated_at_ms.unwrap_or(s.mtime_ms);
            if at < since {
                return false;
            }
        }
        if !matches_operators(s, &query) {
            return false;
        }
        true
    });
    // Check newest sessions first so bounded scans always cover recent history.
    sessions.sort_by(|a, b| {
        let at = a.updated_at_ms.unwrap_or(a.mtime_ms);
        let bt = b.updated_at_ms.unwrap_or(b.mtime_ms);
        bt.cmp(&at)
    });

    let lower_terms: Vec<String> = query
        .terms
        .iter()
        .map(|t| t.to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    let mut hits: Vec<(f64, i64, Value)> = Vec::new();
    let mut scanned = 0usize;
    let mut truncated_candidates = false;

    for s in &sessions {
        let mut score = 0.0f64;
        let mut evidence: Option<Evidence> = None;

        if lower_terms.is_empty() {
            // Operator-only query (`repo:foo` or `path:bar`).
            score = 1.0;
        } else {
            if let Some(&fit) = named_map.get(&(s.agent.clone(), s.session_id.clone())) {
                score += 60.0 + fit as f64 * 10.0;
            }
            if search_titles {
                if let Some(title) = &s.title {
                    let t_score = match_all_terms(&title.to_lowercase(), &lower_terms);
                    if t_score > 0.0 {
                        score += 50.0 * t_score;
                    }
                }
            }
            // Check cached previews before opening the file.
            for m in &s.preview_messages {
                let m_score = match_all_terms(&m.text.to_lowercase(), &lower_terms);
                if m_score > 0.0 {
                    score += 25.0 * m_score;
                    if evidence.is_none() {
                        evidence = Some(Evidence {
                            snippet: make_snippet(&m.text, &lower_terms[0]),
                            role: role_static(&m.role),
                            timestamp: m.timestamp.clone(),
                        });
                    }
                    break;
                }
            }
            // Full-text scan of the transcript file when no preview evidence was found yet.
            if evidence.is_none() && !s.file_path.contains('#') {
                if scanned >= MAX_FILES_SCANNED || started.elapsed() >= SCAN_BUDGET {
                    truncated_candidates = true;
                } else {
                    scanned += 1;
                    if let Some(ev) =
                        scan_file_for_terms(Path::new(&s.file_path), &s.agent, &lower_terms)
                    {
                        score += 30.0;
                        evidence = Some(ev);
                    }
                }
            }
            if score <= 0.0 {
                continue;
            }
        }

        let updated_ms = s.updated_at_ms.unwrap_or(s.mtime_ms);
        let title = s.title.clone().unwrap_or_else(|| {
            let short: String = s.session_id.chars().take(8).collect();
            format!("{} {short}", s.agent)
        });
        let resume = build_resume_command(
            &s.agent,
            &s.session_id,
            s.cwd.as_deref(),
            s.codex_home.as_deref(),
        );
        let mut source = json!({ "presence": "present", "filePath": s.file_path });
        if let Some(ch) = &s.codex_home {
            source["codexHome"] = json!(ch);
        }
        let ev_json = evidence
            .map(|e| json!({ "snippet": e.snippet, "role": e.role, "timestamp": e.timestamp }));
        let mut hit = json!({
            "agent": s.agent,
            "executionHostId": "local",
            "sessionId": s.session_id,
            "title": title,
            "cwd": s.cwd,
            "branch": s.branch,
            "updatedAt": format_iso_ms(updated_ms),
            "messageCount": s.message_count,
            "score": score,
            "source": source,
            "evidence": ev_json,
            "resumeCommand": resume,
        });
        if let Some(cid) = &s.gugugaga_chat_id {
            hit["gugugagaChatId"] = json!(cid);
        }
        hits.push((score, updated_ms, hit));
    }

    if sort_newest {
        hits.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.total_cmp(&a.0)));
    } else {
        hits.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    }

    let total = hits.len();
    let page_hits: Vec<Value> = hits
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|(_, _, h)| h)
        .collect();
    let next_offset = offset + page_hits.len();
    let has_more = next_offset < total;
    let next_cursor = has_more.then(|| format!("{generation}:{next_offset}"));

    json!({
        "kind": "results",
        "hits": page_hits,
        "page": { "cursor": next_cursor, "hasMore": has_more },
        "generation": generation,
        "truncated": {
            "candidates": truncated_candidates,
            "snippets": 0,
            "query": false,
            "freshness": false,
        },
        "durationMs": started.elapsed().as_millis() as u64,
    })
}

fn resolve_scope_paths(backend: &Backend, request: &Value) -> Vec<String> {
    if let Some(arr) = request["filters"]["scopePaths"].as_array() {
        return arr
            .iter()
            .filter_map(Value::as_str)
            .map(norm_path)
            .filter(|s| !s.is_empty())
            .collect();
    }
    let within = &request["within"];
    if !within.is_object() {
        return Vec::new();
    }
    match within["kind"].as_str() {
        Some("workspace") => {
            let wid = within["worktreeId"].as_str().unwrap_or_default();
            if let Some(p) = workspace_path(wid) {
                return vec![norm_path(p)];
            }
            backend
                .projects
                .all_workspaces()
                .into_iter()
                .find(|w| w["id"] == wid)
                .and_then(|w| w["path"].as_str().map(norm_path))
                .into_iter()
                .collect()
        }
        Some("project") => {
            let key = within["projectKey"].as_str().unwrap_or_default();
            let repo_id = key.strip_prefix("repo:").unwrap_or(key);
            let mut paths = Vec::new();
            if let Ok(repo) = backend.projects.repo(repo_id) {
                if let Some(p) = repo["path"].as_str() {
                    paths.push(norm_path(p));
                }
                if let Ok(wts) = backend.projects.workspaces(&repo) {
                    for w in wts {
                        if let Some(p) = w["path"].as_str() {
                            let n = norm_path(p);
                            if !paths.contains(&n) {
                                paths.push(n);
                            }
                        }
                    }
                }
            }
            paths
        }
        _ => Vec::new(),
    }
}

fn parse_query(raw: &str) -> QueryParts {
    let mut parts = QueryParts::default();
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let rest = &raw[i..];
        let lower_rest = rest.to_ascii_lowercase();
        let op = if lower_rest.starts_with("repo:") {
            Some(("repo", 5))
        } else if lower_rest.starts_with("path:") {
            Some(("path", 5))
        } else {
            None
        };
        if let Some((kind, len)) = op {
            i += len;
            let (val, next) = read_token(raw, i);
            i = next;
            let val = val.trim();
            if !val.is_empty() {
                if kind == "repo" {
                    parts.repo_terms.push(val.to_lowercase());
                } else {
                    parts.path_terms.push(val.to_lowercase());
                }
            }
            continue;
        }
        let (val, next) = read_token(raw, i);
        i = next;
        let val = val.trim();
        if !val.is_empty() {
            parts.terms.push(val.to_owned());
        }
    }
    parts
}

fn read_token(s: &str, start: usize) -> (String, usize) {
    let b = s.as_bytes();
    if start >= b.len() {
        return (String::new(), start);
    }
    if b[start] == b'"' || b[start] == b'\'' {
        let q = b[start];
        if let Some(rel) = b[start + 1..].iter().position(|&c| c == q) {
            return (s[start + 1..start + 1 + rel].to_owned(), start + 2 + rel);
        }
    }
    let mut end = start;
    while end < b.len() && !b[end].is_ascii_whitespace() {
        end += 1;
    }
    (s[start..end].to_owned(), end)
}

fn matches_operators(s: &CachedSession, q: &QueryParts) -> bool {
    let cwd_lower = s.cwd.as_deref().unwrap_or_default().to_lowercase();
    let repo_name = Path::new(s.cwd.as_deref().unwrap_or_default())
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_lowercase();
    for term in &q.repo_terms {
        if !repo_name.contains(term) && !cwd_lower.contains(term) {
            return false;
        }
    }
    for term in &q.path_terms {
        if !cwd_lower.contains(term) {
            return false;
        }
    }
    true
}

fn match_all_terms(lower_haystack: &str, lower_terms: &[String]) -> f64 {
    if lower_terms.is_empty() {
        return 0.0;
    }
    if lower_terms
        .iter()
        .all(|t| lower_haystack.contains(t.as_str()))
    {
        return 1.0;
    }
    0.0
}

fn scan_file_for_terms(path: &Path, agent: &str, lower_terms: &[String]) -> Option<Evidence> {
    let file = File::open(path).ok()?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut buf = Vec::with_capacity(16 * 1024);
    let first = lower_terms.first()?;
    let is_ascii = first.is_ascii();

    while reader.read_until(b'\n', &mut buf).ok()? > 0 {
        if buf.len() <= MAX_LINE_BYTES {
            // Fast pre-check before JSON decoding.
            let maybe = if is_ascii {
                contains_ascii_ci(&buf, first.as_bytes())
            } else {
                contains_bytes(&buf, first.as_bytes())
            };
            if maybe {
                if let Some((role, text, ts)) = extract_searchable_line(agent, &buf) {
                    let lower = text.to_lowercase();
                    if lower_terms.iter().all(|t| lower.contains(t.as_str())) {
                        return Some(Evidence {
                            snippet: make_snippet(&text, first),
                            role,
                            timestamp: ts.map(format_iso_ms),
                        });
                    }
                }
            }
        }
        buf.clear();
    }
    None
}

fn extract_searchable_line(
    agent: &str,
    line: &[u8],
) -> Option<(&'static str, String, Option<i64>)> {
    let rec: Value = serde_json::from_slice(line).ok()?;
    if rec["itemId"].is_string() && rec["body"]["kind"] == "message" {
        let role = match rec["body"]["role"].as_str()? {
            "user" => "user",
            "assistant" => "assistant",
            _ => return None,
        };
        let text = extract_text_from_content(&rec["body"]["blocks"])?;
        let cleaned = strip_context_wrapper(&text).trim();
        return (!cleaned.is_empty())
            .then(|| (role, cleaned.to_owned(), rec["observedAt"].as_i64()));
    }
    match agent {
        "claude" => {
            let role = match rec["type"].as_str()? {
                "user" => "user",
                "assistant" => "assistant",
                _ => return None,
            };
            let text = extract_text_from_content(&rec["message"]["content"])?;
            Some((role, text, parse_timestamp_ms(&rec["timestamp"])))
        }
        "codex" => {
            let ts = parse_timestamp_ms(&rec["timestamp"]);
            let payload = &rec["payload"];
            match rec["type"].as_str()? {
                "response_item" if payload["type"] == "message" => {
                    let role = match payload["role"].as_str()? {
                        "user" => "user",
                        "assistant" => "assistant",
                        _ => return None,
                    };
                    Some((role, extract_text_from_content(&payload["content"])?, ts))
                }
                "event_msg" => match payload["type"].as_str()? {
                    "item_completed" => {
                        let item = &payload["item"];
                        let role = match item["type"].as_str()? {
                            "UserMessage" | "user_message" => "user",
                            "AgentMessage" | "agent_message" => "assistant",
                            _ => return None,
                        };
                        Some((role, extract_text_from_content(&item["content"])?, ts))
                    }
                    "user_message" => {
                        Some(("user", extract_text_from_content(&payload["message"])?, ts))
                    }
                    "agent_message" => Some((
                        "assistant",
                        extract_text_from_content(&payload["message"])?,
                        ts,
                    )),
                    _ => None,
                },
                _ => None,
            }
        }
        "antigravity" => {
            let src = rec["source"].as_str().unwrap_or_default();
            let role = if matches!(src, "USER_EXPLICIT" | "USER") {
                "user"
            } else if src == "MODEL" {
                "assistant"
            } else {
                return None;
            };
            let text = rec["content"].as_str()?.trim();
            (!text.is_empty()).then(|| {
                (
                    role,
                    text.to_owned(),
                    parse_timestamp_ms(&rec["created_at"]),
                )
            })
        }
        _ => None,
    }
}

fn contains_ascii_ci(haystack: &[u8], lower_needle: &[u8]) -> bool {
    if lower_needle.is_empty() || lower_needle.len() > haystack.len() {
        return lower_needle.is_empty();
    }
    let first = lower_needle[0];
    let limit = haystack.len() - lower_needle.len() + 1;
    for i in 0..limit {
        if haystack[i].to_ascii_lowercase() == first
            && haystack[i..i + lower_needle.len()]
                .iter()
                .zip(lower_needle)
                .all(|(h, n)| h.to_ascii_lowercase() == *n)
        {
            return true;
        }
    }
    false
}

fn make_snippet(text: &str, lower_term: &str) -> String {
    let clean = normalize_line(text, 2000).unwrap_or_default();
    let lower = clean.to_lowercase();
    let Some(byte_idx) = lower.find(lower_term) else {
        return normalize_line(&clean, 180).unwrap_or_default();
    };
    let char_idx = lower[..byte_idx].chars().count();
    let chars: Vec<char> = clean.chars().collect();
    let start = char_idx.saturating_sub(60);
    let end = (start + 180).min(chars.len());
    let mut snippet: String = chars[start..end].iter().collect();
    if start > 0 {
        snippet.insert(0, '…');
    }
    if end < chars.len() {
        snippet.push('…');
    }
    snippet
}

fn role_static(role: &str) -> &'static str {
    match role {
        "user" => "user",
        "assistant" => "assistant",
        "tool" => "tool",
        "system" => "system",
        _ => "unknown",
    }
}

fn parse_cursor(cursor: &str) -> Option<(u64, usize)> {
    let (g, o) = cursor.split_once(':')?;
    Some((g.parse().ok()?, o.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn parses_query_operators_and_quotes() {
        let q = parse_query("repo:demo \"exact phrase\" path:/tmp/a word");
        assert_eq!(q.repo_terms, vec!["demo"]);
        assert_eq!(q.path_terms, vec!["/tmp/a"]);
        assert_eq!(q.terms, vec!["exact phrase", "word"]);
    }

    #[test]
    fn scans_transcript_for_full_text_snippet() {
        let dir = std::env::temp_dir().join(format!("ts-hist-search-{}", crate::backend::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s1.jsonl");
        let mut f = File::create(&path).unwrap();
        writeln!(f, "{}", json!({"type":"user","timestamp":"2026-06-01T10:00:00Z","message":{"role":"user","content":"Investigate the zebra timeout bug in worker"}})).unwrap();
        drop(f);
        let ev = scan_file_for_terms(&path, "claude", &["zebra".into(), "timeout".into()]).unwrap();
        assert_eq!(ev.role, "user");
        assert!(ev.snippet.contains("zebra timeout"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn scans_gugugaga_journal_and_strips_context_wrapper() {
        let dir = std::env::temp_dir().join(format!("ts-hist-search-{}", crate::backend::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("chat-1.jsonl");
        let mut f = File::create(&path).unwrap();
        let wrapped = "<conversation_context>\nsecret-bridge-header\n</conversation_context>\n\nFix the giraffe panic";
        writeln!(
            f,
            "{}",
            json!({
                "itemId": "m1",
                "sequence": 1,
                "observedAt": 1_750_000_000_000i64,
                "body": { "kind": "message", "role": "user", "blocks": [{ "type": "text", "text": wrapped }] }
            })
        )
        .unwrap();
        drop(f);
        assert!(
            scan_file_for_terms(&path, "antigravity", &["secret-bridge-header".into()]).is_none()
        );
        let ev =
            scan_file_for_terms(&path, "antigravity", &["giraffe".into(), "panic".into()]).unwrap();
        assert_eq!(ev.role, "user");
        assert!(ev.snippet.contains("giraffe panic"));
        assert!(!ev.snippet.contains("conversation_context"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
