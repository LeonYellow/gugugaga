//! Rate-limit state and usage readings for the status bar and Settings > Usage & Accounts.
//!
//! Codex limits come from Codex transcripts (`rate_limits` events) or `codex app-server`.
//! Claude and Antigravity tell of theirs themselves; see [`super::readings`]. Nobody's keychain is read.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::channel;
use std::sync::Mutex;
use std::time::Duration;

use super::super::programs;
use super::super::shell::VERSION;
use super::super::{Backend, Document};
use super::index::Index;
use super::model::{CodexLimitWindow, CodexRateLimits};
use super::parse_codex::parse_codex_rate_limits;
use super::readings::Readings;
use super::time::{format_reset_clock, now_ms};
use super::usage::{today_api_spend, Provider};
use crate::host::lock;

const SESSION_WINDOW_MINS: u64 = 300;
const WEEKLY_WINDOW_MINS: u64 = 10_080;
const RPC_TIMEOUT: Duration = Duration::from_secs(5);
/// The interface hears of what Claude says no more often than this.
const TOLD_AGAIN: i64 = 20_000;
const MAX_POINTS: usize = 400;

type LimitSeries = HashMap<String, (u64, Vec<(i64, u64, Option<i64>)>)>;

pub struct Limits {
    state: Mutex<Option<Value>>,
    series: Mutex<LimitSeries>,
    /// What Claude and Antigravity said themselves.
    pub readings: Readings,
    /// When the interface was last told that an agent said something new about its limits.
    told_claude: Mutex<i64>,
    told_codex: Mutex<i64>,
}

impl Limits {
    pub fn open(state: &Path) -> Self {
        Self {
            state: Mutex::default(),
            series: Mutex::default(),
            readings: Readings::open(state),
            told_claude: Mutex::default(),
            told_codex: Mutex::default(),
        }
    }

    pub fn get(&self, index: &Index, prefs: &Document) -> Value {
        if let Some(cached) = lock(&self.state).clone() {
            return cached;
        }
        self.refresh(index, prefs, false)
    }

    pub fn refresh(&self, index: &Index, prefs: &Document, probe_rpc: bool) -> Value {
        let now = now_ms();
        let codex_transcript = latest_codex_limits_from_transcripts(index);
        let codex_live = if probe_rpc {
            probe_codex_rpc(index)
        } else {
            None
        };
        let codex_raw = [codex_live, self.readings.codex(), codex_transcript]
            .into_iter()
            .flatten()
            .max_by_key(|rl| rl.observed_at_ms);
        let codex_spend = today_api_spend(index, prefs, Provider::Codex);
        let codex = match &codex_raw {
            Some(rl) => map_codex_limits(rl, codex_spend, now),
            None => codex_spend.map(|spend| {
                json!({
                    "provider": "codex",
                    "session": null,
                    "weekly": null,
                    "updatedAt": now,
                    "error": null,
                    "status": "unavailable",
                    "usageMetadata": { "failureKind": "usage-unavailable", "apiKeyBilling": true },
                    "apiSpend": spend,
                })
            }),
        };
        if let Some(c) = &codex {
            self.record_readings("codex", c, now);
        }

        let claude_spend = today_api_spend(index, prefs, Provider::Claude);
        let claude = self.readings.claude(claude_spend);
        let antigravity = self.readings.antigravity();
        for (name, own) in [("claude", &claude), ("antigravity", &antigravity)] {
            self.record_readings(name, own, now);
        }

        let state = empty_state(claude, codex, antigravity);
        *lock(&self.state) = Some(state.clone());
        state
    }

    pub fn readings(&self, host_id: Option<&str>) -> Value {
        let filter = host_id.filter(|s| !s.is_empty());
        let mut out = serde_json::Map::new();
        for (key, (window_mins, points)) in lock(&self.series).iter() {
            if let Some(h) = filter {
                if key.split('|').next() != Some(h) {
                    continue;
                }
            }
            let pts: Vec<Value> = points.iter().map(|(t, u, r)| json!([t, u, r])).collect();
            out.insert(
                key.clone(),
                json!({ "windowMinutes": window_mins, "points": pts }),
            );
        }
        json!({ "version": 1, "series": out })
    }

    fn record_readings(&self, provider: &str, limits: &Value, now: i64) {
        let t_sec = now / 1000;
        let mut series = lock(&self.series);
        for (win_key, field) in [("session", "session"), ("weekly", "weekly")] {
            let win = &limits[field];
            let Some(used) = win["usedPercent"].as_f64() else {
                continue;
            };
            let mins = win["windowMinutes"].as_u64().unwrap_or(SESSION_WINDOW_MINS);
            let resets_sec = win["resetsAt"].as_i64().map(|ms| ms / 1000);
            let key = format!("local|{provider}|default|{win_key}");
            let entry = series.entry(key).or_insert_with(|| (mins, Vec::new()));
            let used_int = used.round().clamp(0.0, 100.0) as u64;
            if entry.1.last().is_some_and(|(lt, lu, lr)| {
                t_sec - *lt < 60 && *lu == used_int && *lr == resets_sec
            }) {
                continue;
            }
            entry.1.push((t_sec, used_int, resets_sec));
            if entry.1.len() > MAX_POINTS {
                let drop = entry.1.len() - MAX_POINTS;
                entry.1.drain(..drop);
            }
        }
    }
}

fn emit_soon(backend: &Backend, slot: &Mutex<i64>) {
    let mut told = lock(slot);
    if now_ms() - *told < TOLD_AGAIN {
        return;
    }
    *told = now_ms();
    drop(told);
    let own = backend.clone();
    std::thread::spawn(move || {
        refresh_and_emit(&own, false);
    });
}

/// Claude told of its plan with an answer in a chat. The interface hears of it, though not of every
/// answer: many come shortly after each other.
pub fn heard_claude(backend: &Backend, info: &Value) {
    if backend.history.limits.readings.heard_claude(info) {
        emit_soon(backend, &backend.history.limits.told_claude);
    }
}

/// Codex told of its limits during a chat.
pub fn heard_codex(backend: &Backend, info: &Value) {
    if backend.history.limits.readings.heard_codex(info) {
        emit_soon(backend, &backend.history.limits.told_codex);
    }
}

/// Asks Antigravity for its quota in the background, when that was a while ago or has to be `now`.
pub fn ask_antigravity(backend: &Backend, now: bool) {
    if !backend.history.limits.readings.begins_asking(now) {
        return;
    }
    let own = backend.clone();
    std::thread::spawn(move || {
        let reading = super::readings::ask_antigravity(&own.home);
        if own.history.limits.readings.keep_antigravity(reading) {
            refresh_and_emit(&own, false);
        }
    });
}

pub fn refresh_and_emit(backend: &Backend, probe_rpc: bool) -> Value {
    let state = backend.history.limits.refresh(
        &backend.history.index,
        &backend.history.usage_prefs,
        probe_rpc,
    );
    backend.emit_all("rateLimits:update", &json!([state]));
    state
}

fn empty_state(claude: Value, codex: Option<Value>, antigravity: Value) -> Value {
    json!({
        "claude": claude,
        "codex": codex,
        "gemini": null,
        "opencodeGo": null,
        "kimi": null,
        "minimax": null,
        "grok": null,
        "antigravity": antigravity,
        "cursor": null,
        "copilot": null,
        "zcode": null,
        "muse": null,
        "deepseek": null,
        "mistralVibe": null,
        "minimaxCookieConfigured": false,
        "minimaxApiKeyConfigured": false,
        "opencodeGoApiKeyConfigured": false,
        "grokAuthConfigured": false,
        "cursorAuthConfigured": false,
        "copilotAuthConfigured": false,
        "zcodePlanApiKeyConfigured": false,
        "deepseekApiKeyConfigured": false,
        "claudeTarget": { "runtime": "host", "wslDistro": null },
        "codexTarget": { "runtime": "host", "wslDistro": null },
        "antigravityTarget": { "runtime": "host", "wslDistro": null },
        "inactiveClaudeAccounts": [],
        "inactiveCodexAccounts": [],
        "antigravityAccounts": [],
        "inactiveAntigravityReads": [],
    })
}

fn latest_codex_limits_from_transcripts(index: &Index) -> Option<CodexRateLimits> {
    let sessions = index.refresh_all(Some(&["codex"]), false);
    sessions
        .into_iter()
        .filter_map(|s| s.rate_limits)
        .max_by_key(|rl| rl.observed_at_ms)
}

pub fn map_codex_limits(raw: &CodexRateLimits, spend: Option<Value>, now: i64) -> Option<Value> {
    let mut session: Option<&CodexLimitWindow> = None;
    let mut weekly: Option<&CodexLimitWindow> = None;
    for win in [&raw.primary, &raw.secondary].into_iter().flatten() {
        if win.resets_at_ms.is_some_and(|r| r <= now) {
            continue;
        }
        if win.window_minutes.abs_diff(SESSION_WINDOW_MINS) <= 1 && session.is_none() {
            session = Some(win);
        } else if win.window_minutes.abs_diff(WEEKLY_WINDOW_MINS) <= 1 && weekly.is_none() {
            weekly = Some(win);
        }
    }
    if session.is_none() {
        if let Some(p) = raw
            .primary
            .as_ref()
            .filter(|w| w.resets_at_ms.is_none_or(|r| r > now))
        {
            if p.window_minutes.abs_diff(WEEKLY_WINDOW_MINS) > 1 {
                session = Some(p);
            }
        }
    }
    if weekly.is_none() {
        if let Some(s) = raw
            .secondary
            .as_ref()
            .filter(|w| w.resets_at_ms.is_none_or(|r| r > now))
        {
            if s.window_minutes.abs_diff(SESSION_WINDOW_MINS) > 1 {
                weekly = Some(s);
            }
        }
    }

    let extra = raw.credits.as_ref().and_then(|credits| {
        let has = credits["hasCredits"] == true || credits["has_credits"] == true;
        let unlimited = credits["unlimited"] == true;
        let bal = credits["balance"].as_f64().or_else(|| {
            credits["balance"]
                .as_str()
                .and_then(|s| s.parse::<f64>().ok())
        });
        (has || unlimited).then(|| {
            json!({
                "enabled": true,
                "disabledReason": null,
                "resetsAt": null,
                "unit": "credits",
                "balance": bal.unwrap_or(0.0),
                "unlimited": unlimited,
            })
        })
    });

    if session.is_none() && weekly.is_none() && extra.is_none() {
        return spend.map(|api_spend| {
            json!({
                "provider": "codex",
                "session": null,
                "weekly": null,
                "updatedAt": now,
                "error": null,
                "status": "unavailable",
                "usageMetadata": { "failureKind": "usage-unavailable", "apiKeyBilling": true },
                "apiSpend": api_spend,
            })
        });
    }

    let map_win = |w: Option<&CodexLimitWindow>, expected_mins: u64| -> Value {
        let Some(w) = w else { return Value::Null };
        let desc = w.resets_at_ms.map(|r| format_reset_clock(r, now));
        json!({
            "usedPercent": w.used_percent.clamp(0.0, 100.0),
            "windowMinutes": expected_mins,
            "resetsAt": w.resets_at_ms,
            "resetDescription": desc,
        })
    };

    let mut out = json!({
        "provider": "codex",
        "session": map_win(session, SESSION_WINDOW_MINS),
        "weekly": map_win(weekly, WEEKLY_WINDOW_MINS),
        "updatedAt": raw.observed_at_ms.max(1),
        "error": null,
        "status": "ok",
        "usageMetadata": { "source": "cli" },
        "apiSpend": spend,
    });
    if let Some(plan) = &raw.plan_type {
        out["planType"] = json!(plan);
    }
    if let Some(extra) = extra {
        out["extraUsage"] = extra;
    }
    Some(out)
}

/// Queries live Codex limits via `codex app-server` when Codex auth exists on disk.
fn probe_codex_rpc(index: &Index) -> Option<CodexRateLimits> {
    let codex_home = std::env::var_os("CODEX_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| index.home().join(".codex"));
    if !codex_home.join("auth.json").is_file() {
        return None;
    }
    programs::find("codex")?;
    let mut cmd = programs::command("codex");
    cmd.arg("app-server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().ok()?;
    let mut stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;

    let (tx, rx) = channel::<Option<Value>>();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let mut got_init = false;
        while reader.read_line(&mut line).ok().unwrap_or(0) > 0 {
            if let Ok(msg) = serde_json::from_str::<Value>(&line) {
                if msg["id"] == 1 && !got_init {
                    got_init = true;
                    let _ = tx.send(Some(json!("init")));
                } else if msg["id"] == 2 {
                    let _ = tx.send(msg.get("result").cloned());
                    return;
                }
            }
            line.clear();
        }
        let _ = tx.send(None);
    });

    let init = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "clientInfo": { "name": "gugugaga", "title": "GuguGaga", "version": VERSION } },
    });
    let _ = writeln!(stdin, "{init}");
    let _ = stdin.flush();
    if rx.recv_timeout(RPC_TIMEOUT).ok().flatten().is_none() {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }
    let _ = writeln!(
        stdin,
        "{}",
        json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} })
    );
    let _ = writeln!(
        stdin,
        "{}",
        json!({ "jsonrpc": "2.0", "id": 2, "method": "account/rateLimits/read", "params": {} })
    );
    let _ = stdin.flush();
    let result = rx.recv_timeout(RPC_TIMEOUT).ok().flatten();
    let _ = child.kill();
    let _ = child.wait();
    let res = result?;
    parse_codex_rate_limits(&res["rateLimits"], now_ms())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_codex_windows() {
        let raw = CodexRateLimits {
            observed_at_ms: 1_780_000_000_000,
            primary: Some(CodexLimitWindow {
                used_percent: 42.5,
                window_minutes: 300,
                resets_at_ms: Some(1_780_010_000_000),
            }),
            secondary: Some(CodexLimitWindow {
                used_percent: 15.0,
                window_minutes: 10080,
                resets_at_ms: Some(1_780_300_000_000),
            }),
            plan_type: Some("plus".into()),
            credits: Some(json!({ "hasCredits": true, "unlimited": false, "balance": "12.5" })),
        };
        let mapped = map_codex_limits(&raw, None, 1_780_000_000_000).unwrap();
        assert_eq!(mapped["status"], "ok");
        assert_eq!(mapped["session"]["usedPercent"], 42.5);
        assert_eq!(mapped["session"]["windowMinutes"], 300);
        assert_eq!(mapped["weekly"]["usedPercent"], 15.0);
        assert_eq!(mapped["planType"], "plus");
        assert_eq!(mapped["extraUsage"]["balance"], 12.5);
        // Expired windows drop out while unexpired extra credits remain.
        let credits_only = map_codex_limits(&raw, None, 1_780_400_000_000).unwrap();
        assert!(credits_only["session"].is_null());
        assert!(credits_only["weekly"].is_null());
        assert_eq!(credits_only["extraUsage"]["balance"], 12.5);
        // Without extra credits or spend, expired windows disappear completely.
        let no_credits = CodexRateLimits {
            credits: None,
            ..raw
        };
        assert!(map_codex_limits(&no_credits, None, 1_780_400_000_000).is_none());
    }
}
