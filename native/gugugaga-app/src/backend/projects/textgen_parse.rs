//! Cleaning and parsing agent-generated commit messages, pull request fields, and model catalogs.

use serde_json::{json, Value};

pub(crate) fn agent_label(agent: &str) -> &'static str {
    match agent {
        "claude" => "Claude",
        "codex" => "Codex",
        "opencode" => "OpenCode",
        "opencode2" => "OpenCode 2",
        "pi" => "Pi",
        "omp" => "OMP",
        "antigravity" | "agy" => "Antigravity",
        "cursor" => "Cursor",
        "copilot" => "Copilot",
        _ => "Custom",
    }
}

pub fn strip_ansi(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                chars.next();
                for ch in chars.by_ref() {
                    if ('@'..='~').contains(&ch) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                let mut prev_esc = false;
                for ch in chars.by_ref() {
                    if ch == '\x07' || (prev_esc && ch == '\\') {
                        break;
                    }
                    prev_esc = ch == '\x1b';
                }
            }
            _ => {}
        }
    }
    out
}

pub fn clean_generated_text(raw: &str) -> String {
    let mut text = strip_ansi(raw).trim().to_owned();
    if text.starts_with('{') {
        if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
            if let Some(inner) = parsed["text"].as_str() {
                text = inner.to_owned();
            }
        }
    }
    text = text.replace("\r\n", "\n").trim().to_owned();
    if let Some(idx) = text.find("\n[Tokens] ") {
        text = text[..idx].trim_end().to_owned();
    }
    if let Some((first, rest)) = text.split_once('\n') {
        let low = first.trim().to_lowercase();
        let dots = !low.is_empty() && low.chars().all(|c| c == '.' || c == '…');
        if low.starts_with("generating") || low.starts_with("thinking") || dots {
            text = rest.trim().to_owned();
        }
    }
    for (open, close) in [("<think>", "</think>"), ("◁think▷", "◁/think▷")] {
        if let Some(rest) = text.strip_prefix(open) {
            if let Some(end) = rest.find(close) {
                text = rest[end + close.len()..].trim().to_owned();
            }
        }
    }
    if let Some(body) = unwrap_code_fence(&text) {
        text = body.trim().to_owned();
    }
    strip_leading_list_marker(&text).trim().to_owned()
}

fn unwrap_code_fence(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("```")?;
    let (info, body) = rest.split_once('\n')?;
    if !info
        .trim()
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return None;
    }
    let body = body.strip_suffix("```")?;
    Some(body.trim_end_matches([' ', '\t', '\n']))
}

fn strip_leading_list_marker(text: &str) -> &str {
    let trimmed = text.trim_start();
    for prefix in ["- ", "* ", "• ", "● "] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return rest;
        }
    }
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 {
        let after = &trimmed[digits..];
        if let Some(rest) = after
            .strip_prefix(". ")
            .or_else(|| after.strip_prefix(") "))
        {
            return rest;
        }
    }
    text
}

pub fn format_commit_message(raw: &str) -> String {
    let cleaned = clean_generated_text(raw);
    let (subject_raw, body) = match cleaned.split_once('\n') {
        Some((s, b)) => (s, b.trim()),
        None => (cleaned.as_str(), ""),
    };
    let subject = subject_raw.trim().trim_end_matches('.').trim_end();
    let safe = if subject.is_empty() {
        "Update project files"
    } else {
        subject
    };
    if body.is_empty() {
        safe.to_owned()
    } else {
        format!("{safe}\n\n{body}")
    }
}

pub fn parse_pr_fields(
    raw: &str,
    base: &str,
    title: &str,
    body: &str,
    draft: bool,
) -> Result<Value, String> {
    let stripped = strip_ansi(raw);
    let trimmed = stripped.trim();
    let unfenced = unwrap_code_fence(trimmed).unwrap_or(trimmed).trim();
    let slice = match (unfenced.find('{'), unfenced.rfind('}')) {
        (Some(s), Some(e)) if e > s => &unfenced[s..=e],
        _ => unfenced,
    };
    let parsed: Value = serde_json::from_str(slice)
        .map_err(|_| "Generated pull request details could not be parsed.".to_owned())?;
    let Some(obj) = parsed.as_object() else {
        return Err("Generated pull request details could not be parsed.".into());
    };
    let next_base = obj
        .get("base")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(base);
    let next_title = obj
        .get("title")
        .and_then(Value::as_str)
        .map(|s| s.trim().trim_end_matches('.').trim_end())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let t = title.trim();
            (!t.is_empty()).then_some(t)
        })
        .unwrap_or("Update project files");
    let next_body = obj
        .get("body")
        .and_then(Value::as_str)
        .map(str::trim_end)
        .unwrap_or(body);
    let next_draft = obj.get("draft").and_then(Value::as_bool).unwrap_or(draft);
    Ok(json!({
        "base": next_base,
        "title": next_title,
        "body": next_body,
        "draft": next_draft,
    }))
}

pub fn discover_models(agent_id: &str) -> Value {
    let claude_thinking = json!([
        { "id": "low", "label": "Low" },
        { "id": "medium", "label": "Medium" },
        { "id": "high", "label": "High" },
    ]);
    let openai_thinking = json!([
        { "id": "low", "label": "Low" },
        { "id": "medium", "label": "Medium" },
        { "id": "high", "label": "High" },
        { "id": "xhigh", "label": "Extra High" },
    ]);
    let (models, default_id, source): (Value, &str, &str) = match agent_id {
        "claude" => (
            json!([
                { "id": "haiku", "label": "Haiku", "thinkingLevels": claude_thinking },
                {
                    "id": "sonnet",
                    "label": "Sonnet",
                    "thinkingLevels": claude_thinking,
                    "defaultThinkingLevel": "low",
                    "isDefault": true,
                },
                {
                    "id": "opus",
                    "label": "Opus",
                    "thinkingLevels": claude_thinking,
                    "defaultThinkingLevel": "low",
                },
            ]),
            "sonnet",
            "dynamic",
        ),
        "codex" => (
            json!([
                {
                    "id": "gpt-5.4",
                    "label": "GPT-5.4",
                    "thinkingLevels": openai_thinking,
                    "defaultThinkingLevel": "low",
                    "isDefault": true,
                },
                {
                    "id": "gpt-5.4-mini",
                    "label": "GPT-5.4 Mini",
                    "thinkingLevels": openai_thinking,
                    "defaultThinkingLevel": "low",
                },
                {
                    "id": "gpt-5.3-codex",
                    "label": "GPT-5.3 Codex",
                    "thinkingLevels": openai_thinking,
                    "defaultThinkingLevel": "low",
                },
            ]),
            "gpt-5.4",
            "dynamic",
        ),
        "opencode" | "opencode2" => (
            json!([{ "id": "default", "label": "Config default", "isDefault": true }]),
            "default",
            "dynamic",
        ),
        "pi" | "omp" | "antigravity" | "agy" | "cursor" | "copilot" => (
            json!([{ "id": "default", "label": "Config default", "isDefault": true }]),
            "default",
            "dynamic",
        ),
        other => {
            return json!({
                "success": false,
                "error": format!("Agent \"{other}\" does not support AI commit messages."),
            });
        }
    };
    let label = agent_label(agent_id);
    json!({
        "success": true,
        "capability": {
            "id": agent_id,
            "label": label,
            "modelSource": source,
            "models": models,
            "defaultModelId": default_id,
        },
        "models": models,
        "defaultModelId": default_id,
        "catalogOrigin": "spec",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_commit_message_reasoning_fences_and_bullets() {
        let raw = "Generating...\n<think>inspecting diff</think>\n```text\n- Fix login redirect.\n\nEnsure callback preserves return URL.\n```";
        assert_eq!(
            format_commit_message(raw),
            "Fix login redirect\n\nEnsure callback preserves return URL."
        );
        let jcode = r#"{"text":"Add dark mode.\n[Tokens] 120"}"#;
        assert_eq!(format_commit_message(jcode), "Add dark mode");
    }

    #[test]
    fn parses_pr_fields_from_fenced_json_and_falls_back() {
        let raw = "Here are the details:\n```json\n{\"base\":\"main\",\"title\":\"Add caching.\",\"body\":\"## Problem\\nSlow\\n## Solution\\nCache  \",\"draft\":true}\n```";
        let fields = parse_pr_fields(raw, "develop", "Old", "", false).unwrap();
        assert_eq!(fields["base"], "main");
        assert_eq!(fields["title"], "Add caching");
        assert_eq!(fields["body"], "## Problem\nSlow\n## Solution\nCache");
        assert_eq!(fields["draft"], true);
        assert!(parse_pr_fields("not json at all", "main", "", "", false).is_err());
    }
}
