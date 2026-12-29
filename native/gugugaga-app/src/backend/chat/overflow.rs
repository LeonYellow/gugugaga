//! Automatic handling for long-context chats so first-token latency stays low:
//! manual (off), automatic `/compact`, or automatic hand-off to a fresh chat tab.

use serde_json::Value;
use std::path::Path;

use super::super::Backend;
use super::journal::Item;

pub const DEFAULT_THRESHOLD: u64 = 70;
const MAX_SUMMARY_CHARS: usize = 24_000;
const MAX_RECENT_ENTRY_CHARS: usize = 6_000;
const MAX_ENTRY_CHARS: usize = 1_800;
const RECENT_FULL_MESSAGES: usize = 4;
const MAX_UNSEEN_IMAGES: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy {
    Manual,
    Compact,
    NewSession,
}

pub fn policy(backend: &Backend) -> (Policy, u64) {
    let action = backend
        .preferences
        .setting("nativeChatLongContextAction")
        .as_str()
        .unwrap_or("manual")
        .to_owned();
    let threshold = backend
        .preferences
        .setting("nativeChatLongContextThreshold")
        .as_u64()
        .unwrap_or(DEFAULT_THRESHOLD)
        .clamp(30, 95);
    let mode = match action.as_str() {
        "compact" => Policy::Compact,
        "new-session" => Policy::NewSession,
        _ => Policy::Manual,
    };
    (mode, threshold)
}

pub fn supports_compact(agent: &str) -> bool {
    matches!(agent, "claude" | "codex")
}

/// Computes the live context window occupancy (0..=100+) matching the composer ring.
pub fn percentage(context: &Value) -> Option<u64> {
    let used = &context["used"];
    match used["kind"].as_str()? {
        "report" => {
            if let Some(pct) = used["percentage"].as_u64() {
                return Some(pct);
            }
            let tokens = used["usedTokens"].as_u64()?;
            let window = used["windowTokens"]
                .as_u64()
                .or_else(|| context["window"]["tokens"].as_u64())
                .filter(|it| *it > 0)?;
            Some(((tokens * 100) + window / 2) / window)
        }
        "percentage" => used["percentage"]
            .as_f64()
            .filter(|it| it.is_finite() && *it >= 0.0)
            .map(|it| it.round() as u64),
        "estimate" => {
            let window = context["window"]["tokens"].as_u64().filter(|it| *it > 0)?;
            let usage = &used["usage"];
            let total = usage["inputTokens"].as_u64().unwrap_or(0)
                + usage["cacheCreationInputTokens"].as_u64().unwrap_or(0)
                + usage["cacheReadInputTokens"].as_u64().unwrap_or(0);
            Some(((total * 100) + window / 2) / window)
        }
        _ => None,
    }
}

/// Returns `Some(pct)` when a completed turn should trigger automatic `/compact`.
pub fn should_compact(backend: &Backend, agent: &str, context: &Value) -> Option<u64> {
    let (mode, threshold) = policy(backend);
    if mode != Policy::Compact || !supports_compact(agent) {
        return None;
    }
    percentage(context).filter(|pct| *pct >= threshold)
}

/// Returns `Some(pct)` when sending the next user message should continue in a fresh chat session.
pub fn should_handoff(backend: &Backend, agent: &str, context: &Value) -> Option<u64> {
    let (mode, threshold) = policy(backend);
    let wants_handoff =
        mode == Policy::NewSession || (mode == Policy::Compact && !supports_compact(agent));
    if !wants_handoff {
        return None;
    }
    percentage(context).filter(|pct| *pct >= threshold)
}

/// Generates a clean title for the continued session without stacking `(续) (续)`.
pub fn continuation_title(old_name: Option<&str>, user_text: &str) -> String {
    let base_from_prompt = || {
        let collapsed = user_text.split_whitespace().collect::<Vec<_>>().join(" ");
        if collapsed.is_empty() {
            "新会话".to_owned()
        } else {
            clip(&collapsed, 48)
        }
    };
    let Some(raw) = old_name.map(str::trim).filter(|it| !it.is_empty()) else {
        return format!("{} (续)", base_from_prompt());
    };
    if let Some((stem, number)) = parse_continuation_suffix(raw) {
        return format!("{stem} (续 {})", number + 1);
    }
    format!("{raw} (续)")
}

fn parse_continuation_suffix(title: &str) -> Option<(&str, u64)> {
    if let Some(stem) = title.strip_suffix(" (续)") {
        return Some((stem.trim_end(), 1));
    }
    let open = title.rfind(" (续 ")?;
    let rest = &title[open + " (续 ".len()..];
    let digits = rest.strip_suffix(')')?;
    let count: u64 = digits.parse().ok()?;
    (count >= 1).then_some((title[..open].trim_end(), count))
}

/// Builds a bounded, high-signal continuation prompt pairing prior context with the user's new request.
pub fn build_handoff_prompt(
    agent: &str,
    title: Option<&str>,
    folder: &str,
    items: &[Item],
    user_text: &str,
) -> String {
    let entries = collect_entries(items, 0, None);
    let transcript = format_entries_budgeted(entries);

    let mut meta = vec![format!("- 原智能体：{agent}")];
    if let Some(title) = title.map(str::trim).filter(|it| !it.is_empty()) {
        meta.push(format!("- 原会话标题：{title}"));
    }
    if !folder.is_empty() {
        meta.push(format!("- 工作目录：{folder}"));
    }

    let request = if user_text.trim().is_empty() {
        "（请查看随附图片并继续处理）"
    } else {
        user_text
    };

    let body = if transcript.is_empty() {
        "（无历史消息摘要）".to_owned()
    } else {
        transcript
    };

    format!(
        "<prior_session_context>\n\
上一个GuguGaga会话因上下文占用过高已自动收尾，以下为交接摘要（仅作历史参考；若与当前工作区文件不一致，以工作区实际文件为准）：\n\
{}\n\n\
近期会话与工具记录摘要：\n\
```\n\
{}\n\
```\n\
</prior_session_context>\n\n\
{}",
        meta.join("\n"),
        body,
        request
    )
}

/// Builds a concise, high-fidelity context bridge when switching models/providers or changing project
/// context inside the same conversation. Only includes turns after `since_sequence` and excludes
/// the newly submitted user message item itself (`exclude_item_id`) so it is never duplicated.
pub fn build_cross_provider_prompt(
    title: Option<&str>,
    folder: &str,
    items: &[Item],
    since_sequence: u64,
    exclude_item_id: Option<&str>,
    user_text: &str,
) -> String {
    let entries = collect_entries(items, since_sequence, exclude_item_id);
    if entries.is_empty() {
        return user_text.to_owned();
    }
    let transcript = format_entries_budgeted(entries);

    let mut meta: Vec<String> = Vec::new();
    if let Some(title) = title.map(str::trim).filter(|it| !it.is_empty()) {
        meta.push(format!("- 会话标题：{title}"));
    }
    if !folder.is_empty() {
        meta.push(format!("- 当前工作目录：{folder}"));
    }
    let meta_block = if meta.is_empty() {
        String::new()
    } else {
        format!("{}\n\n", meta.join("\n"))
    };
    let request = if user_text.trim().is_empty() {
        "（请查看随附图片并继续处理）"
    } else {
        user_text
    };
    let lead = if since_sequence > 0 {
        "同一咕咕嘎嘎对话中，你离开期间用户与另一模型进行了以下交流（请自然承接上下文，直接回答用户最新的问题，不要提及此系统标记）："
    } else {
        "用户在同一咕咕嘎嘎对话中切换到了你，以下是此前的对话上下文（请自然承接并直接回答用户最新的问题，不要提及此系统标记）："
    };

    format!(
        "<conversation_context>\n\
{lead}\n\
{meta_block}\
```\n\
{transcript}\n\
```\n\
</conversation_context>\n\n\
{request}"
    )
}

/// Extracts up to `MAX_UNSEEN_IMAGES` existing local image paths attached in unseen user messages
/// so they can be forwarded directly to the target provider on model/context switch.
pub fn collect_unseen_images(
    items: &[Item],
    since_sequence: u64,
    exclude_item_id: Option<&str>,
) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for item in items.iter().rev() {
        if found.len() >= MAX_UNSEEN_IMAGES {
            break;
        }
        if exclude_item_id.is_some_and(|ex| ex == item.id) || item.sequence() <= since_sequence {
            continue;
        }
        let body = &item.body;
        if body["kind"] != "message" || body["role"] != "user" {
            continue;
        }
        for block in body["blocks"].as_array().into_iter().flatten().rev() {
            if found.len() >= MAX_UNSEEN_IMAGES {
                break;
            }
            if block["type"] != "image-ref" {
                continue;
            }
            if let Some(p) = block["path"].as_str().filter(|s| !s.is_empty()) {
                if Path::new(p).is_file() && !found.iter().any(|existing| existing == p) {
                    found.push(p.to_owned());
                }
            }
        }
    }
    found.reverse();
    found
}

enum RawEntry {
    Message { role: &'static str, text: String },
    Other { text: String },
}

fn collect_entries(
    items: &[Item],
    since_sequence: u64,
    exclude_item_id: Option<&str>,
) -> Vec<(usize, RawEntry)> {
    let mut out = Vec::new();
    for (index, item) in items.iter().enumerate() {
        if exclude_item_id.is_some_and(|ex| ex == item.id) {
            continue;
        }
        if item.sequence() <= since_sequence {
            continue;
        }
        let body = &item.body;
        match body["kind"].as_str() {
            Some("message") => {
                let role = match body["role"].as_str() {
                    Some("user") => "user",
                    Some("assistant") => "assistant",
                    _ => continue,
                };
                let text = message_text(body);
                if text.is_empty() {
                    continue;
                }
                out.push((index, RawEntry::Message { role, text }));
            }
            Some("turn") => {
                if let Some(files) = body["checkpoint"]["files"].as_array() {
                    if !files.is_empty() {
                        let summary: Vec<String> = files
                            .iter()
                            .take(12)
                            .filter_map(|f| {
                                let rel = f["relativePath"].as_str()?;
                                let add = f["added"].as_u64().unwrap_or(0);
                                let rem = f["removed"].as_u64().unwrap_or(0);
                                Some(format!("{rel} (+{add} -{rem})"))
                            })
                            .collect();
                        if !summary.is_empty() {
                            let more = if files.len() > 12 {
                                format!(", … (+{} more)", files.len() - 12)
                            } else {
                                String::new()
                            };
                            out.push((
                                index,
                                RawEntry::Other {
                                    text: format!("[turn changes] {}{more}", summary.join(", ")),
                                },
                            ));
                        }
                    }
                }
            }
            Some("tool-call") => {
                let name = body["name"].as_str().unwrap_or("Tool");
                let state = body["state"].as_str().unwrap_or("completed");
                let preview = tool_preview(&body["input"]);
                let out_tail = body["output"]["head"]
                    .as_str()
                    .map(str::trim)
                    .filter(|it| !it.is_empty())
                    .map(|it| format!(" -> {}", clip(it, 360)))
                    .unwrap_or_default();
                let line = if preview.is_empty() {
                    format!("[tool {name} ({state})]{out_tail}")
                } else {
                    format!("[tool {name}: {} ({state})]{out_tail}", clip(&preview, 220))
                };
                out.push((index, RawEntry::Other { text: line }));
            }
            _ => {}
        }
    }
    out
}

fn format_entries_budgeted(entries: Vec<(usize, RawEntry)>) -> String {
    let mut rendered: Vec<(usize, bool, String)> = Vec::with_capacity(entries.len());
    let mut msg_seen_from_end = 0usize;
    let mut first_user_pos: Option<usize> = None;

    for (idx, entry) in entries {
        match entry {
            RawEntry::Message { role, text } => {
                if role == "user" && first_user_pos.is_none() {
                    first_user_pos = Some(rendered.len());
                }
                rendered.push((idx, role == "user", format!("[{role}] {text}")));
            }
            RawEntry::Other { text } => {
                rendered.push((idx, false, text));
            }
        }
    }

    // Apply higher retention limit to the most recent `RECENT_FULL_MESSAGES` messages.
    let mut formatted: Vec<(usize, String)> = vec![(0, String::new()); rendered.len()];
    for pos in (0..rendered.len()).rev() {
        let (idx, _, ref raw) = rendered[pos];
        let is_msg = raw.starts_with("[user] ") || raw.starts_with("[assistant] ");
        let cap = if is_msg && msg_seen_from_end < RECENT_FULL_MESSAGES {
            msg_seen_from_end += 1;
            MAX_RECENT_ENTRY_CHARS
        } else if is_msg {
            MAX_ENTRY_CHARS
        } else {
            usize::MAX
        };
        formatted[pos] = (idx, clip(raw, cap));
    }

    let mut chosen: Vec<(usize, String)> = Vec::new();
    let mut budget = MAX_SUMMARY_CHARS;
    if let Some(fu_pos) = first_user_pos {
        let (idx, ref line) = formatted[fu_pos];
        budget = budget.saturating_sub(line.len() + 2);
        chosen.push((idx, line.clone()));
    }
    for (pos, (idx, line)) in formatted.into_iter().enumerate().rev() {
        if first_user_pos == Some(pos) {
            continue;
        }
        if line.len() + 2 > budget {
            if chosen.len() > 1 {
                break;
            }
            chosen.push((idx, clip(&line, budget.max(256))));
            break;
        }
        budget -= line.len() + 2;
        chosen.push((idx, line));
    }
    chosen.sort_by_key(|(idx, _)| *idx);
    chosen
        .into_iter()
        .map(|(_, line)| line)
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn message_text(body: &Value) -> String {
    body["blocks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|it| it["type"] == "text")
        .filter_map(|it| it["text"].as_str())
        .map(str::trim)
        .filter(|it| !it.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn tool_preview(input: &Value) -> String {
    for key in [
        "command",
        "file_path",
        "path",
        "pattern",
        "url",
        "query",
        "description",
        "prompt",
    ] {
        if let Some(val) = input[key]
            .as_str()
            .map(str::trim)
            .filter(|it| !it.is_empty())
        {
            return val.split_whitespace().collect::<Vec<_>>().join(" ");
        }
    }
    String::new()
}

fn clip(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn computes_context_percentage_for_all_provider_shapes() {
        let claude_est = json!({
            "window": { "tokens": 200_000 },
            "used": {
                "kind": "estimate",
                "usage": {
                    "inputTokens": 40_000,
                    "cacheCreationInputTokens": 10_000,
                    "cacheReadInputTokens": 100_000,
                    "outputTokens": 4_000,
                }
            }
        });
        assert_eq!(percentage(&claude_est), Some(75));

        let acp_report = json!({
            "used": { "kind": "report", "usedTokens": 140_000, "windowTokens": 200_000, "percentage": 70 }
        });
        assert_eq!(percentage(&acp_report), Some(70));

        let unknown = json!({ "used": { "kind": "unknown" }, "window": { "tokens": 200_000 } });
        assert_eq!(percentage(&unknown), None);
    }

    #[test]
    fn increments_continuation_titles_without_stacking() {
        assert_eq!(continuation_title(Some("修登录"), "继续"), "修登录 (续)");
        assert_eq!(
            continuation_title(Some("修登录 (续)"), "继续"),
            "修登录 (续 2)"
        );
        assert_eq!(
            continuation_title(Some("修登录 (续 2)"), "继续"),
            "修登录 (续 3)"
        );
    }

    #[test]
    fn cross_provider_prompt_filters_since_and_excludes_current_message() {
        use super::super::journal::Journal;
        let dir = std::env::temp_dir().join(format!("gugugaga-xp-{}", crate::backend::new_id()));
        let file = dir.join("chat.jsonl");
        let mut journal = Journal::open(&file);
        journal.put(
            "gugugaga:m1",
            json!({ "kind": "message", "role": "user", "blocks": [{ "type": "text", "text": "暗号是珊瑚海豚" }] }),
            None,
            None,
        );
        journal.put(
            "asst:1",
            json!({ "kind": "message", "role": "assistant", "blocks": [{ "type": "text", "text": "收到，我记住了珊瑚海豚" }] }),
            None,
            None,
        );
        let mark_after_first = journal.head;
        journal.put(
            "gugugaga:m2",
            json!({ "kind": "message", "role": "user", "blocks": [{ "type": "text", "text": "第二轮补充：颜色是蓝色" }] }),
            None,
            None,
        );
        journal.put(
            "asst:2",
            json!({ "kind": "message", "role": "assistant", "blocks": [{ "type": "text", "text": "好的，蓝色" }] }),
            None,
            None,
        );
        journal.put(
            "gugugaga:m3",
            json!({ "kind": "message", "role": "user", "blocks": [{ "type": "text", "text": "刚才的暗号和颜色是什么？" }] }),
            None,
            None,
        );

        let full = build_cross_provider_prompt(
            Some("测试"),
            "/tmp/repo",
            journal.items(),
            0,
            Some("gugugaga:m3"),
            "刚才的暗号和颜色是什么？",
        );
        assert!(full.contains("暗号是珊瑚海豚"));
        assert!(full.contains("颜色是蓝色"));
        assert!(!full.contains("chat.jsonl"));
        assert_eq!(full.matches("刚才的暗号和颜色是什么？").count(), 1);

        let delta = build_cross_provider_prompt(
            Some("测试"),
            "/tmp/repo",
            journal.items(),
            mark_after_first,
            Some("gugugaga:m3"),
            "刚才的暗号和颜色是什么？",
        );
        assert!(!delta.contains("暗号是珊瑚海豚"));
        assert!(delta.contains("颜色是蓝色"));
        assert_eq!(delta.matches("刚才的暗号和颜色是什么？").count(), 1);

        let empty = build_cross_provider_prompt(
            None,
            "",
            journal.items(),
            journal.head,
            Some("gugugaga:m3"),
            "hello",
        );
        assert_eq!(empty, "hello");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cross_provider_bridge_includes_turn_diffs_images_and_keeps_recent_long_text() {
        use super::super::journal::Journal;
        let dir =
            std::env::temp_dir().join(format!("gugugaga-xp-img-{}", crate::backend::new_id()));
        let file = dir.join("chat.jsonl");
        let img = dir.join("err.png");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&img, b"png").unwrap();

        let long_plan = "方案内容".repeat(700); // > 1800 chars, < 6000 chars
        let mut journal = Journal::open(&file);
        journal.put(
            "gugugaga:m1",
            json!({
                "kind": "message",
                "role": "user",
                "blocks": [
                    { "type": "image-ref", "path": img.to_string_lossy() },
                    { "type": "text", "text": "看报错截图" }
                ]
            }),
            None,
            None,
        );
        journal.put(
            "asst:1",
            json!({ "kind": "message", "role": "assistant", "blocks": [{ "type": "text", "text": long_plan }] }),
            None,
            None,
        );
        journal.put(
            "turn:1",
            json!({
                "kind": "turn",
                "state": "completed",
                "checkpoint": {
                    "files": [
                        { "relativePath": "src/auth.rs", "added": 12, "removed": 3 }
                    ]
                }
            }),
            None,
            None,
        );
        journal.put(
            "gugugaga:m2",
            json!({ "kind": "message", "role": "user", "blocks": [{ "type": "text", "text": "继续" }] }),
            None,
            None,
        );

        let bridged = build_cross_provider_prompt(
            Some("修登录"),
            "/tmp/repo",
            journal.items(),
            0,
            Some("gugugaga:m2"),
            "继续",
        );
        assert!(
            bridged.contains(&long_plan),
            "recent long reply must stay intact"
        );
        assert!(bridged.contains("[turn changes] src/auth.rs (+12 -3)"));
        assert!(!bridged.contains("chat.jsonl"));
        let imgs = collect_unseen_images(journal.items(), 0, Some("gugugaga:m2"));
        assert_eq!(imgs, vec![img.to_string_lossy().into_owned()]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
