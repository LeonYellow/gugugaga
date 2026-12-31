//! Shared cached transcript record types, path normalization/aliases and fast byte helpers.

use serde_json::{json, Value};
use std::path::Path;

use super::time::format_iso_ms;

pub const PREVIEW_LIMIT: usize = 5;
pub const PREVIEW_MAX_CHARS: usize = 240;
pub const TITLE_MAX_CHARS: usize = 120;
pub const PROMPT_MAX_CHARS: usize = 2000;
pub const LARGE_LINE_SKIP: usize = 512 * 1024;

/// Strips synthetic cross-provider/handoff context wrappers injected by GuguGaga so history
/// titles, previews, transcripts, and search snippets only show what the user actually wrote.
pub fn strip_context_wrapper(raw: &str) -> &str {
    for close in ["</conversation_context>", "</prior_session_context>"] {
        let open = if close.contains("conversation") {
            "<conversation_context>"
        } else {
            "<prior_session_context>"
        };
        if let Some(after_open) = raw.trim_start().strip_prefix(open) {
            if let Some(end) = after_open.find(close) {
                return after_open[end + close.len()..].trim_start();
            }
        }
    }
    raw
}

#[derive(Clone, Debug)]
pub struct PreviewMessage {
    pub role: String,
    pub text: String,
    pub timestamp: Option<String>,
}

/// Per-day, per-model usage totals stored inside a cached file record.
#[derive(Clone, Debug, Default)]
pub struct DailyUsage {
    pub day: String,
    pub model: Option<String>,
    pub turns: u64,
    pub zero_cache_read_turns: u64,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub cache_write_1h: u64,
    pub reasoning_output: u64,
    pub total: u64,
    pub long_input: u64,
    pub long_output: u64,
    pub long_cache_read: u64,
    pub long_cache_write: u64,
    pub long_cache_write_1h: u64,
    pub cost_usd: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct CodexLimitWindow {
    pub used_percent: f64,
    pub window_minutes: u64,
    pub resets_at_ms: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct CodexRateLimits {
    pub observed_at_ms: i64,
    pub primary: Option<CodexLimitWindow>,
    pub secondary: Option<CodexLimitWindow>,
    pub plan_type: Option<String>,
    pub credits: Option<Value>,
}

#[derive(Clone, Debug)]
pub struct CachedSession {
    pub agent: String,
    pub session_id: String,
    pub file_path: String,
    pub size: u64,
    pub mtime_ms: i64,
    pub codex_home: Option<String>,
    pub title: Option<String>,
    pub title_kind: Option<String>,
    pub cwd: Option<String>,
    pub branch: Option<String>,
    pub model: Option<String>,
    pub created_at_ms: Option<i64>,
    pub updated_at_ms: Option<i64>,
    pub message_count: u64,
    pub total_tokens: u64,
    pub preview_messages: Vec<PreviewMessage>,
    pub preview_truncated: bool,
    pub first_user_prompt: Option<String>,
    pub last_user_prompt: Option<String>,
    pub queued_message_count: u64,
    pub subagent_transcript_count: u64,
    pub non_user_origin: bool,
    pub daily: Vec<DailyUsage>,
    pub rate_limits: Option<CodexRateLimits>,
    pub gugugaga_chat_id: Option<String>,
}

impl CachedSession {
    pub fn to_json(&self) -> Value {
        json!({
            "a": self.agent,
            "id": self.session_id,
            "p": self.file_path,
            "sz": self.size,
            "mt": self.mtime_ms,
            "ch": self.codex_home,
            "t": self.title,
            "tk": self.title_kind,
            "cwd": self.cwd,
            "br": self.branch,
            "m": self.model,
            "ca": self.created_at_ms,
            "ua": self.updated_at_ms,
            "mc": self.message_count,
            "tt": self.total_tokens,
            "pm": self.preview_messages.iter().map(|m| json!([m.role, m.text, m.timestamp])).collect::<Vec<_>>(),
            "pt": self.preview_truncated,
            "fp": self.first_user_prompt,
            "lp": self.last_user_prompt,
            "qc": self.queued_message_count,
            "sc": self.subagent_transcript_count,
            "nu": self.non_user_origin,
            "d": self.daily.iter().map(DailyUsage::to_json).collect::<Vec<_>>(),
            "rl": self.rate_limits.as_ref().map(CodexRateLimits::to_json),
            "tc": self.gugugaga_chat_id,
        })
    }

    pub fn from_json(v: &Value) -> Option<Self> {
        let preview_messages = v["pm"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| {
                Some(PreviewMessage {
                    role: row.get(0)?.as_str()?.to_owned(),
                    text: row.get(1)?.as_str()?.to_owned(),
                    timestamp: row.get(2).and_then(Value::as_str).map(ToOwned::to_owned),
                })
            })
            .collect();
        let daily = v["d"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(DailyUsage::from_json)
            .collect();
        Some(Self {
            agent: v["a"].as_str()?.to_owned(),
            session_id: v["id"].as_str()?.to_owned(),
            file_path: v["p"].as_str()?.to_owned(),
            size: v["sz"].as_u64()?,
            mtime_ms: v["mt"].as_i64()?,
            codex_home: v["ch"].as_str().map(ToOwned::to_owned),
            title: v["t"].as_str().map(ToOwned::to_owned),
            title_kind: v["tk"].as_str().map(ToOwned::to_owned),
            cwd: v["cwd"].as_str().map(ToOwned::to_owned),
            branch: v["br"].as_str().map(ToOwned::to_owned),
            model: v["m"].as_str().map(ToOwned::to_owned),
            created_at_ms: v["ca"].as_i64(),
            updated_at_ms: v["ua"].as_i64(),
            message_count: v["mc"].as_u64().unwrap_or(0),
            total_tokens: v["tt"].as_u64().unwrap_or(0),
            preview_messages,
            preview_truncated: v["pt"] == true,
            first_user_prompt: v["fp"].as_str().map(ToOwned::to_owned),
            last_user_prompt: v["lp"].as_str().map(ToOwned::to_owned),
            queued_message_count: v["qc"].as_u64().unwrap_or(0),
            subagent_transcript_count: v["sc"].as_u64().unwrap_or(0),
            non_user_origin: v["nu"] == true,
            daily,
            rate_limits: CodexRateLimits::from_json(&v["rl"]),
            gugugaga_chat_id: v["tc"].as_str().map(ToOwned::to_owned),
        })
    }
}

impl DailyUsage {
    fn to_json(&self) -> Value {
        json!([
            self.day,
            self.model,
            self.turns,
            self.zero_cache_read_turns,
            self.input,
            self.output,
            self.cache_read,
            self.cache_write,
            self.cache_write_1h,
            self.reasoning_output,
            self.total,
            self.long_input,
            self.long_output,
            self.long_cache_read,
            self.long_cache_write,
            self.long_cache_write_1h,
            self.cost_usd
        ])
    }

    fn from_json(v: &Value) -> Option<Self> {
        let a = v.as_array()?;
        let num = |i: usize| a.get(i).and_then(Value::as_u64).unwrap_or(0);
        Some(Self {
            day: a.first()?.as_str()?.to_owned(),
            model: a.get(1).and_then(Value::as_str).map(ToOwned::to_owned),
            turns: num(2),
            zero_cache_read_turns: num(3),
            input: num(4),
            output: num(5),
            cache_read: num(6),
            cache_write: num(7),
            cache_write_1h: num(8),
            reasoning_output: num(9),
            total: num(10),
            long_input: num(11),
            long_output: num(12),
            long_cache_read: num(13),
            long_cache_write: num(14),
            long_cache_write_1h: num(15),
            cost_usd: a.get(16).and_then(Value::as_f64),
        })
    }
}

impl CodexRateLimits {
    fn to_json(&self) -> Value {
        let win = |w: &Option<CodexLimitWindow>| {
            w.as_ref()
                .map(|w| json!([w.used_percent, w.window_minutes, w.resets_at_ms]))
        };
        json!({
            "at": self.observed_at_ms, "p": win(&self.primary), "s": win(&self.secondary),
            "pt": self.plan_type, "c": self.credits,
        })
    }

    fn from_json(v: &Value) -> Option<Self> {
        if !v.is_object() {
            return None;
        }
        let win = |w: &Value| -> Option<CodexLimitWindow> {
            let a = w.as_array()?;
            Some(CodexLimitWindow {
                used_percent: a.first()?.as_f64()?,
                window_minutes: a.get(1)?.as_u64()?,
                resets_at_ms: a.get(2).and_then(Value::as_i64),
            })
        };
        Some(Self {
            observed_at_ms: v["at"].as_i64()?,
            primary: win(&v["p"]),
            secondary: win(&v["s"]),
            plan_type: v["pt"].as_str().map(ToOwned::to_owned),
            credits: (!v["c"].is_null()).then(|| v["c"].clone()),
        })
    }
}

pub fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return needle.is_empty();
    }
    let first = needle[0];
    let limit = haystack.len() - needle.len() + 1;
    let mut i = 0;
    while i < limit {
        if let Some(rel) = haystack[i..limit].iter().position(|&b| b == first) {
            let pos = i + rel;
            if &haystack[pos..pos + needle.len()] == needle {
                return true;
            }
            i = pos + 1;
        } else {
            break;
        }
    }
    false
}

pub fn normalize_line(text: &str, max_chars: usize) -> Option<String> {
    let mut out = String::new();
    let mut count = 0usize;
    let mut prev_ws = true;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                if count >= max_chars {
                    break;
                }
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
        } else {
            if count >= max_chars {
                break;
            }
            out.push(ch);
            count += 1;
            prev_ws = false;
        }
    }
    let trimmed = out.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

pub fn push_preview(
    list: &mut Vec<PreviewMessage>,
    truncated: &mut bool,
    role: &str,
    text: &str,
    ts_ms: Option<i64>,
) {
    let Some(clean) = normalize_line(text, PREVIEW_MAX_CHARS) else {
        return;
    };
    list.push(PreviewMessage {
        role: role.to_owned(),
        text: clean,
        timestamp: ts_ms.map(format_iso_ms),
    });
    if list.len() > PREVIEW_LIMIT {
        list.remove(0);
        *truncated = true;
    }
}

pub fn update_bounds(created: &mut Option<i64>, updated: &mut Option<i64>, ts: Option<i64>) {
    let Some(ts) = ts else { return };
    if created.is_none_or(|c| ts < c) {
        *created = Some(ts);
    }
    if updated.is_none_or(|u| ts >= u) {
        *updated = Some(ts);
    }
}

pub fn session_id_from_path(path: &Path) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if stem.len() >= 36 {
        let tail = &stem[stem.len() - 36..];
        let b = tail.as_bytes();
        if b[8] == b'-'
            && b[13] == b'-'
            && b[18] == b'-'
            && b[23] == b'-'
            && tail
                .bytes()
                .enumerate()
                .all(|(i, c)| matches!(i, 8 | 13 | 18 | 23) || c.is_ascii_hexdigit())
        {
            return tail.to_owned();
        }
    }
    stem.to_owned()
}

pub fn extract_text_from_content(content: &Value) -> Option<String> {
    if let Some(s) = content.as_str() {
        let trimmed = s.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    let arr = content.as_array()?;
    let mut parts = Vec::new();
    for block in arr {
        if let Some(s) = block.as_str() {
            let t = s.trim();
            if !t.is_empty() {
                parts.push(t);
            }
            continue;
        }
        let kind = block["type"].as_str().unwrap_or_default();
        if matches!(kind, "text" | "input_text" | "output_text" | "Text") || kind.is_empty() {
            if let Some(t) = block["text"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                parts.push(t);
            }
        }
    }
    (!parts.is_empty()).then(|| parts.join("\n"))
}

pub fn encode_claude_project_path(path: &str) -> String {
    let trimmed = if path == "/" {
        path
    } else {
        path.trim_end_matches('/')
    };
    trimmed
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

pub fn norm_path(path: &str) -> String {
    let trimmed = path.trim();
    #[cfg(windows)]
    let stripped = crate::platform::strip_unc(std::path::PathBuf::from(trimmed));
    #[cfg(windows)]
    let trimmed = stripped.to_string_lossy();
    #[cfg(windows)]
    let trimmed = trimmed.as_ref();
    if trimmed == "/" {
        return "/".into();
    }
    #[cfg(windows)]
    {
        let normalized = trimmed.replace('\\', "/");
        if normalized.len() == 3 && normalized.as_bytes()[1] == b':' && normalized.ends_with('/') {
            normalized
        } else {
            normalized.trim_end_matches('/').to_owned()
        }
    }
    #[cfg(not(windows))]
    {
        trimmed.trim_end_matches('/').to_owned()
    }
}

/// Alternate spellings of `path` on macOS (`/tmp` <-> `/private/tmp`, `/var` <-> `/private/var`, symlinks).
pub fn path_variants(path: &str) -> Vec<String> {
    let base = norm_path(path);
    if base.is_empty() {
        return Vec::new();
    }
    let mut out = vec![base.clone()];
    let mut push = |p: String| {
        if !p.is_empty() && !out.contains(&p) {
            out.push(p);
        }
    };
    if let Ok(real) = std::fs::canonicalize(&base) {
        push(norm_path(&real.to_string_lossy()));
    }
    #[cfg(not(windows))]
    for (link, real) in [("/tmp", "/private/tmp"), ("/var", "/private/var")] {
        if base == link || base.starts_with(&format!("{link}/")) {
            push(format!("{real}{}", &base[link.len()..]));
        } else if base == real || base.starts_with(&format!("{real}/")) {
            push(format!("{link}{}", &base[real.len()..]));
        }
    }
    out
}

/// Alternate spellings other than `path` itself, for `AiVaultSession.cwdAliases`.
pub fn cwd_aliases(cwd: &str) -> Vec<String> {
    let base = norm_path(cwd);
    path_variants(cwd)
        .into_iter()
        .filter(|p| p != &base)
        .collect()
}

pub fn matches_scope(cwd: &str, scopes: &[String]) -> bool {
    let cwd_vars = path_variants(cwd);
    for scope in scopes {
        for sv in path_variants(scope) {
            #[cfg(windows)]
            {
                let sv_low = sv.to_lowercase();
                let prefix = if sv_low.ends_with('/') {
                    sv_low.clone()
                } else {
                    format!("{sv_low}/")
                };
                if cwd_vars.iter().any(|cv| {
                    let cv_low = cv.to_lowercase();
                    cv_low == sv_low || cv_low.starts_with(&prefix)
                }) {
                    return true;
                }
            }
            #[cfg(not(windows))]
            {
                let prefix = if sv == "/" {
                    "/".to_owned()
                } else {
                    format!("{sv}/")
                };
                if cwd_vars
                    .iter()
                    .any(|cv| cv == &sv || cv.starts_with(&prefix))
                {
                    return true;
                }
            }
        }
    }
    false
}
