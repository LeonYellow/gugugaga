//! Live turn activity shown while an agent works: provider retries, compaction and silent-stream hints.

use serde_json::{json, Value};

use super::super::now;

/// Matches `NATIVE_CHAT_COMPACTING_ACTIVITY` so the renderer localizes it automatically.
pub const COMPACTING: &str = "Compacting the conversation";

const MAX_RAW_MESSAGE: usize = 280;

const TRANSPORT_DROPS: &[&str] = &[
    "stream disconnected before completion: stream closed before response.completed",
    "stream disconnected before completion: idle timeout waiting for SSE",
    "stream disconnected before completion: idle timeout waiting for websocket",
    "stream disconnected before completion: idle timeout sending websocket request",
    "stream disconnected before completion: websocket closed",
];

const TRANSPORT_PREFIXES: &[&str] = &[
    "Connection failed:",
    "stream disconnected before completion: IO error:",
    "stream disconnected before completion: Transport error: network error:",
];

pub fn text(words: impl Into<String>) -> Value {
    json!({ "text": words.into() })
}

pub fn stall_notice(elapsed_secs: u64) -> Value {
    text(format!(
        "已等待 {elapsed_secs} 秒未收到响应，可能在深度思考；若持续无动静可点停止重发"
    ))
}

/// Extracts a concise live preview line from growing reasoning text so collapsed thinking is never opaque.
pub fn thought_preview(reasoning: &str) -> Option<Value> {
    let line = reasoning
        .lines()
        .rev()
        .map(str::trim)
        .find(|it| !it.is_empty())?;
    if line.starts_with("**") && !line[2..].contains("**") {
        return None;
    }
    let cleaned = line
        .trim_start_matches(['#', '-', '*', '>', ' '])
        .replace("**", "")
        .replace('`', "");
    let normalized = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if !normalized.chars().any(char::is_alphabetic) {
        return None;
    }
    Some(text(bound_chars(&normalized, 110)))
}

/// Builds a turn-activity payload from Claude Code's `system` / `api_retry` event.
pub fn claude_retry(message: &Value) -> Value {
    let status = positive_u64(&message["error_status"]);
    let error = trimmed(&message["error"]);
    let attempt = positive_u64(&message["attempt"]);
    let max_attempts = positive_u64(&message["max_retries"]);
    let delay_ms = message["retry_delay_ms"]
        .as_f64()
        .filter(|it| it.is_finite() && *it > 0.0)
        .map(|it| it.round() as u64);
    let raw = trimmed(&message["error_message"]).or_else(|| trimmed(&message["message"]));
    let connection_error = message.get("error_status").is_some_and(Value::is_null)
        || raw.as_deref().is_some_and(is_network_text);
    build_retry(
        status,
        error.as_deref(),
        attempt,
        max_attempts,
        delay_ms,
        raw.as_deref(),
        false,
        connection_error,
    )
}

/// Builds a turn-activity payload from Codex's `error` notification when `willRetry` is true.
pub fn codex_retry(params: &Value) -> Option<Value> {
    if params["willRetry"] != true {
        return None;
    }
    let error_obj = &params["error"];
    let message = trimmed(&error_obj["message"]);
    let details = trimmed(&error_obj["additionalDetails"]);
    let (info_code, info_status) = codex_error_info(&error_obj["codexErrorInfo"]);
    let ratio = message.as_deref().and_then(parse_reconnecting_ratio);
    let overloaded = details.as_deref().is_some_and(is_codex_overloaded);
    let connection = details.as_deref().is_some_and(is_codex_connection_drop)
        || details.as_deref().is_some_and(is_network_text);
    let raw = details.or_else(|| if info_status.is_some() { None } else { message });
    Some(build_retry(
        info_status,
        info_code.as_deref(),
        ratio.map(|it| it.0),
        ratio.map(|it| it.1),
        None,
        raw.as_deref(),
        overloaded,
        connection,
    ))
}

#[allow(clippy::too_many_arguments)]
fn build_retry(
    status: Option<u64>,
    error: Option<&str>,
    attempt: Option<u64>,
    max_attempts: Option<u64>,
    delay_ms: Option<u64>,
    raw_message: Option<&str>,
    server_overloaded: bool,
    connection_error: bool,
) -> Value {
    let max_attempts = match (attempt, max_attempts) {
        (Some(a), Some(m)) if m >= a => Some(m),
        _ => None,
    };
    let resolved_raw = resolve_raw_message(raw_message, status, error);
    let kind = classify_kind(
        status,
        error,
        raw_message.or(resolved_raw.as_deref()),
        server_overloaded,
        connection_error,
    );
    let reason = raw_message
        .or(resolved_raw.as_deref())
        .and_then(classify_network_reason);

    let mut retry = json!({ "kind": kind });
    if kind == "temporary_error" {
        if let Some(code) = status {
            retry["httpStatus"] = json!(code);
        }
    }
    if let Some(a) = attempt {
        retry["attempt"] = json!(a);
    }
    if let Some(m) = max_attempts {
        retry["maxAttempts"] = json!(m);
    }
    if let Some(delay) = delay_ms {
        retry["retryAt"] = json!(now().saturating_add(delay));
    }
    if let Some(reason) = reason {
        retry["reason"] = json!(reason);
    }
    if let Some(raw) = &resolved_raw {
        retry["rawMessage"] = json!(raw);
    }

    // Keep `text` empty so `selectStructuredAgentTurnActivity` renders the localized countdown.
    json!({
        "text": "",
        "retry": retry,
    })
}

fn classify_kind(
    status: Option<u64>,
    error: Option<&str>,
    raw: Option<&str>,
    server_overloaded: bool,
    connection_error: bool,
) -> &'static str {
    let code = error
        .unwrap_or_default()
        .to_ascii_lowercase()
        .replace('-', "_");
    if status == Some(429)
        || matches!(
            code.as_str(),
            "rate_limit"
                | "rate_limit_exceeded"
                | "ratelimitexceeded"
                | "too_many_requests"
                | "toomanyrequests"
        )
    {
        return "rate_limited";
    }
    if status.is_none()
        && raw.is_some_and(|text| {
            let lower = text.to_ascii_lowercase();
            lower.contains("429")
                || lower.contains("rate limit")
                || lower.contains("too many requests")
        })
    {
        return "rate_limited";
    }
    if matches!(status, Some(503 | 529))
        || (status.is_none()
            && (server_overloaded || matches!(code.as_str(), "overloaded" | "serveroverloaded")))
    {
        return "server_error";
    }
    if status.is_none() && connection_error {
        return "connection_error";
    }
    "temporary_error"
}

fn classify_network_reason(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase();
    if lower.contains("stream idle timeout") || lower.contains("idle timeout") {
        Some("stream_idle_timeout")
    } else if lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("deadline exceeded")
    {
        Some("request_timed_out")
    } else if lower.contains("connection refused") {
        Some("connection_refused")
    } else if lower.contains("eof")
        || lower.contains("broken pipe")
        || lower.contains("connection reset")
        || lower.contains("connection closed")
        || lower.contains("stream closed")
    {
        Some("connection_closed")
    } else if lower.contains("no such host")
        || lower.contains("network is unreachable")
        || lower.contains("tls:")
        || lower.contains("handshake")
    {
        Some("network_error")
    } else {
        None
    }
}

fn is_network_text(text: &str) -> bool {
    classify_network_reason(text).is_some()
}

fn is_codex_connection_drop(details: &str) -> bool {
    TRANSPORT_DROPS.contains(&details)
        || TRANSPORT_PREFIXES
            .iter()
            .any(|prefix| details.starts_with(prefix))
}

fn is_codex_overloaded(details: &str) -> bool {
    let lower = details.to_ascii_lowercase();
    lower.contains("experiencing high demand")
        || lower.contains("capacity is unavailable")
        || lower.contains("server overloaded")
}

fn codex_error_info(info: &Value) -> (Option<String>, Option<u64>) {
    if let Some(bare) = trimmed(info) {
        return (Some(bare), None);
    }
    if let Some(map) = info.as_object() {
        if let Some((variant, fields)) = map.iter().next() {
            return (
                Some(variant.clone()),
                positive_u64(&fields["httpStatusCode"]),
            );
        }
    }
    (None, None)
}

fn parse_reconnecting_ratio(text: &str) -> Option<(u64, u64)> {
    let trimmed = text.trim();
    let rest = trimmed
        .strip_prefix("Reconnecting...")
        .or_else(|| trimmed.strip_prefix("Reconnecting…"))
        .or_else(|| trimmed.strip_prefix("reconnecting..."))?
        .trim();
    let (left, right) = rest.split_once('/')?;
    let attempt: u64 = left.trim().parse().ok()?;
    let max: u64 = right.trim().parse().ok()?;
    (attempt > 0 && max >= attempt).then_some((attempt, max))
}

fn resolve_raw_message(
    raw: Option<&str>,
    status: Option<u64>,
    error: Option<&str>,
) -> Option<String> {
    if let Some(raw) = raw {
        return Some(bound_chars(raw, MAX_RAW_MESSAGE));
    }
    if let Some(code) = status {
        let reason = match code {
            429 => Some("Too Many Requests"),
            500 => Some("Internal Server Error"),
            502 => Some("Bad Gateway"),
            503 => Some("Service Unavailable"),
            504 => Some("Gateway Timeout"),
            529 => Some("Overloaded"),
            _ => None,
        };
        return Some(match (reason, error) {
            (Some(reason), _) => format!("{code} {reason}"),
            (None, Some(error)) => format!("{code} {error}"),
            (None, None) => format!("HTTP {code}"),
        });
    }
    error.map(|it| bound_chars(it, MAX_RAW_MESSAGE))
}

fn bound_chars(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text.to_owned(),
    }
}

fn positive_u64(value: &Value) -> Option<u64> {
    value.as_u64().filter(|it| *it > 0)
}

fn trimmed(value: &Value) -> Option<String> {
    let raw = value.as_str()?;
    let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    (!normalized.is_empty()).then_some(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_claude_rate_limit_and_overload_retries() {
        let limited = claude_retry(&json!({
            "type": "system",
            "subtype": "api_retry",
            "error_status": 429,
            "error": "rate_limit_exceeded",
            "attempt": 2,
            "max_retries": 8,
            "retry_delay_ms": 12000,
        }));
        assert_eq!(limited["retry"]["kind"], "rate_limited");
        assert_eq!(limited["retry"]["attempt"], 2);
        assert_eq!(limited["retry"]["maxAttempts"], 8);
        assert!(limited["retry"]["retryAt"].as_u64().unwrap() >= now());

        let overloaded = claude_retry(&json!({
            "error_status": 529,
            "attempt": 1,
            "max_retries": 5,
        }));
        assert_eq!(overloaded["retry"]["kind"], "server_error");
        assert_eq!(overloaded["retry"]["rawMessage"], "529 Overloaded");

        let dropped = claude_retry(&json!({
            "error_status": null,
            "error_message": "stream idle timeout",
            "attempt": 1,
        }));
        assert_eq!(dropped["retry"]["kind"], "connection_error");
        assert_eq!(dropped["retry"]["reason"], "stream_idle_timeout");
    }

    #[test]
    fn classifies_codex_reconnecting_retries() {
        assert!(codex_retry(&json!({ "willRetry": false })).is_none());

        let retry = codex_retry(&json!({
            "willRetry": true,
            "error": {
                "message": "Reconnecting... 3/10",
                "additionalDetails": "stream disconnected before completion: idle timeout waiting for SSE",
                "codexErrorInfo": "responseStreamDisconnected",
            }
        }))
        .unwrap();
        assert_eq!(retry["retry"]["kind"], "connection_error");
        assert_eq!(retry["retry"]["attempt"], 3);
        assert_eq!(retry["retry"]["maxAttempts"], 10);
        assert_eq!(retry["retry"]["reason"], "stream_idle_timeout");
    }

    #[test]
    fn extracts_live_thought_preview_from_reasoning() {
        assert_eq!(
            thought_preview("**Checking auth**\n正在核对 token 刷新边界条件").unwrap()["text"],
            json!("正在核对 token 刷新边界条件")
        );
        // Incomplete bold header waits until closed so it does not flicker raw asterisks.
        assert!(thought_preview("**Checking").is_none());
    }
}
