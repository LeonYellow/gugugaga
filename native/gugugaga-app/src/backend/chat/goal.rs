//! Long-running `/goal` auto-verification & no-progress circuit-breaker loop for structured chats.
//!
//! When enabled on a chat, each completed turn triggers a non-blocking shell verification command
//! via [`crate::backend::finish::wait`]. If the command exits 0 the goal finishes cleanly; if it
//! fails, a bounded error tail is injected as an `origin: "goal"` follow-up turn. Two consecutive
//! rounds with identical Git workspace diff fingerprint and identical verification error digest trip
//! the circuit breaker automatically so the loop never burns tokens spinning in place.

use serde_json::{json, Value};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::session::digest;
use crate::backend::{finish, now, programs};

/// Default maximum continuation rounds when the user does not override.
pub const DEFAULT_MAX_ROUNDS: u32 = 5;
/// Maximum allowed rounds cap.
pub const MAX_ALLOWED_ROUNDS: u32 = 20;
/// Maximum verification command runtime before automatic timeout cancellation.
pub const VERIFY_TIMEOUT: Duration = Duration::from_secs(180);
/// Maximum captured bytes per stream (stdout/stderr) from a verification command.
const VERIFY_CAPTURE_BYTES: usize = 64 * 1024;
/// Maximum tail characters forwarded into the follow-up prompt.
const PROMPT_TAIL_CHARS: usize = 2400;

#[derive(Clone, Debug, PartialEq)]
pub struct GoalState {
    pub enabled: bool,
    pub objective: String,
    pub verify_command: String,
    pub max_rounds: u32,
    pub round: u32,
    /// `"active"` | `"verifying"` | `"passed"` | `"circuit_broken"` | `"max_rounds"` | `"paused"` | `"error"`
    pub status: String,
    pub last_exit_code: Option<i32>,
    pub last_summary: String,
    pub last_diff_digest: Option<String>,
    pub last_error_digest: Option<String>,
    pub updated_at: u64,
}

impl GoalState {
    pub fn new(objective: String, verify_command: String, max_rounds: u32) -> Self {
        Self {
            enabled: true,
            objective,
            verify_command,
            max_rounds: max_rounds.clamp(1, MAX_ALLOWED_ROUNDS),
            round: 1,
            status: "active".into(),
            last_exit_code: None,
            last_summary: String::new(),
            last_diff_digest: None,
            last_error_digest: None,
            updated_at: now(),
        }
    }

    pub fn from_json(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        let verify_command = obj
            .get("verifyCommand")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if verify_command.trim().is_empty() {
            return None;
        }
        let max_rounds = obj
            .get("maxRounds")
            .and_then(Value::as_u64)
            .unwrap_or(u64::from(DEFAULT_MAX_ROUNDS))
            .clamp(1, u64::from(MAX_ALLOWED_ROUNDS)) as u32;
        let round = obj.get("round").and_then(Value::as_u64).unwrap_or(1).max(1) as u32;
        let mut status = obj
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("paused")
            .to_owned();
        // If the app restarted mid-verification, come back paused rather than stuck verifying.
        if status == "verifying" {
            status = "paused".into();
        }
        Some(Self {
            enabled: obj.get("enabled").and_then(Value::as_bool).unwrap_or(false),
            objective: obj
                .get("objective")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            verify_command,
            max_rounds,
            round,
            status,
            last_exit_code: obj
                .get("lastExitCode")
                .and_then(Value::as_i64)
                .map(|v| v as i32),
            last_summary: obj
                .get("lastSummary")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            last_diff_digest: obj
                .get("lastDiffDigest")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            last_error_digest: obj
                .get("lastErrorDigest")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            updated_at: obj
                .get("updatedAt")
                .and_then(Value::as_u64)
                .unwrap_or_else(now),
        })
    }

    pub fn to_json(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "objective": self.objective,
            "verifyCommand": self.verify_command,
            "maxRounds": self.max_rounds,
            "round": self.round,
            "status": self.status,
            "lastExitCode": self.last_exit_code,
            "lastSummary": self.last_summary,
            "lastDiffDigest": self.last_diff_digest,
            "lastErrorDigest": self.last_error_digest,
            "stalled": self.status == "circuit_broken",
            "updatedAt": self.updated_at,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifyResult {
    pub exit_code: Option<i32>,
    pub cancelled: bool,
    pub timed_out: bool,
    pub output_tail: String,
    pub spawn_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GoalDecision {
    Passed,
    Cancelled,
    MaxRounds,
    CircuitBroken,
    Continue {
        next_round: u32,
        exit_code: i32,
        prompt: String,
    },
    Error(String),
}

fn tail_chars(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    let count = trimmed.chars().count();
    if count <= max_chars {
        return trimmed.to_owned();
    }
    trimmed.chars().skip(count - max_chars).collect()
}

fn first_meaningful_line(text: &str) -> String {
    text.lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .chars()
        .take(180)
        .collect()
}

/// Runs `command` in `cwd` inside its own process group, bounded by `timeout` and `cancel`.
pub fn run_verify(
    cwd: &str,
    command: &str,
    cancel: Arc<AtomicBool>,
    timeout: Duration,
) -> VerifyResult {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("cmd");
        c.args(["/C", command]);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("/bin/sh");
        c.args(["-lc", command]);
        c
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::platform::own_group(&mut cmd);
    if !cwd.trim().is_empty() && Path::new(cwd).is_dir() {
        cmd.current_dir(cwd);
    }
    let child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            return VerifyResult {
                exit_code: None,
                cancelled: false,
                timed_out: false,
                output_tail: String::new(),
                spawn_error: Some(err.to_string()),
            };
        }
    };
    let started = Instant::now();
    let mut timed_out = false;
    let mut cancelled = false;
    let ended = match finish::wait(child, VERIFY_CAPTURE_BYTES, |_| {
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            return true;
        }
        if started.elapsed() >= timeout {
            timed_out = true;
            return true;
        }
        false
    }) {
        Ok(ended) => ended,
        Err(err) => {
            return VerifyResult {
                exit_code: None,
                cancelled,
                timed_out,
                output_tail: String::new(),
                spawn_error: Some(err.to_string()),
            };
        }
    };
    let stdout = String::from_utf8_lossy(&ended.stdout);
    let stderr = String::from_utf8_lossy(&ended.stderr);
    let combined = match (stdout.trim().is_empty(), stderr.trim().is_empty()) {
        (true, true) => String::new(),
        (false, true) => stdout.into_owned(),
        (true, false) => stderr.into_owned(),
        (false, false) => format!("{stdout}\n{stderr}"),
    };
    VerifyResult {
        exit_code: ended.status.and_then(|s| s.code()),
        cancelled,
        timed_out,
        output_tail: tail_chars(&combined, PROMPT_TAIL_CHARS),
        spawn_error: None,
    }
}

/// Computes a lightweight SHA-256 fingerprint of uncommitted changes in `cwd` (empty for non-git).
pub fn workspace_fingerprint(cwd: &str) -> String {
    if cwd.trim().is_empty() || !Path::new(cwd).is_dir() {
        return String::new();
    }
    let run_git = |args: &[&str]| -> String {
        let mut cmd = programs::git_command(Path::new(cwd), args, true);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        crate::platform::own_group(&mut cmd);
        let Ok(child) = cmd.spawn() else {
            return String::new();
        };
        let started = Instant::now();
        match finish::wait(child, 256 * 1024, |_| {
            started.elapsed() >= Duration::from_secs(5)
        }) {
            Ok(ended) if ended.status.is_some_and(|s| s.success()) => {
                String::from_utf8_lossy(&ended.stdout).into_owned()
            }
            _ => String::new(),
        }
    };
    let status = run_git(&["status", "--porcelain=v1"]);
    let diff = run_git(&["diff", "HEAD"]);
    if status.is_empty() && diff.is_empty() {
        return String::new();
    }
    digest(&format!("{status}\n---\n{diff}"))
}

/// Pure state-machine transition deciding what happens after a verification run completes.
pub fn decide_next(
    state: &mut GoalState,
    verify: &VerifyResult,
    diff_digest: String,
) -> GoalDecision {
    state.updated_at = now();
    if verify.cancelled {
        state.status = "paused".into();
        state.enabled = false;
        state.last_summary = "已手动停止目标续跑".into();
        return GoalDecision::Cancelled;
    }
    if let Some(err) = &verify.spawn_error {
        state.status = "error".into();
        state.enabled = false;
        state.last_exit_code = None;
        state.last_summary = format!("无法启动验收命令：{err}");
        return GoalDecision::Error(err.clone());
    }
    if verify.timed_out {
        state.status = "error".into();
        state.enabled = false;
        state.last_exit_code = None;
        state.last_summary = "验收命令超时，已自动终止".into();
        return GoalDecision::Error("Verification command timed out".into());
    }
    let code = verify.exit_code.unwrap_or(1);
    state.last_exit_code = Some(code);
    if code == 0 {
        state.status = "passed".into();
        state.enabled = false;
        state.last_summary = format!("第 {}/{} 轮验收通过", state.round, state.max_rounds);
        return GoalDecision::Passed;
    }

    let tail = &verify.output_tail;
    let err_digest = digest(&format!("exit={code}\n{}", tail.trim()));
    let summary_line = first_meaningful_line(tail);
    state.last_summary = if summary_line.is_empty() {
        format!("退出码 {code}")
    } else {
        format!("退出码 {code}：{summary_line}")
    };

    if state.round >= state.max_rounds {
        state.status = "max_rounds".into();
        state.enabled = false;
        return GoalDecision::MaxRounds;
    }

    let no_progress = state.last_diff_digest.as_deref() == Some(diff_digest.as_str())
        && state.last_error_digest.as_deref() == Some(err_digest.as_str());
    if no_progress {
        state.status = "circuit_broken".into();
        state.enabled = false;
        return GoalDecision::CircuitBroken;
    }

    state.last_diff_digest = Some(diff_digest);
    state.last_error_digest = Some(err_digest);
    state.round += 1;
    state.status = "active".into();

    let mut prompt = String::new();
    prompt.push_str(&format!(
        "[Goal Auto-Verify · Round {}/{}]\n",
        state.round, state.max_rounds
    ));
    if !state.objective.trim().is_empty() {
        prompt.push_str(&format!("Objective: {}\n", state.objective.trim()));
    }
    prompt.push_str(&format!(
        "Verification command `{}` failed with exit code {code}.\n",
        state.verify_command.trim()
    ));
    if !tail.is_empty() {
        prompt.push_str("Output tail:\n```\n");
        prompt.push_str(tail);
        prompt.push_str("\n```\n");
    }
    prompt.push_str(
        "Please diagnose and fix the remaining failure so the verification command exits 0.",
    );

    GoalDecision::Continue {
        next_round: state.round,
        exit_code: code,
        prompt,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(code: i32, out: &str) -> VerifyResult {
        VerifyResult {
            exit_code: Some(code),
            cancelled: false,
            timed_out: false,
            output_tail: out.into(),
            spawn_error: None,
        }
    }

    #[test]
    fn passes_when_verify_command_succeeds() {
        let mut g = GoalState::new("fix build".into(), "cargo test".into(), 5);
        let ok = VerifyResult {
            exit_code: Some(0),
            cancelled: false,
            timed_out: false,
            output_tail: "all passed".into(),
            spawn_error: None,
        };
        assert_eq!(decide_next(&mut g, &ok, "d1".into()), GoalDecision::Passed);
        assert_eq!(g.status, "passed");
        assert!(!g.enabled);
    }

    #[test]
    fn continues_and_circuit_breaks_on_two_identical_failures() {
        let mut g = GoalState::new("fix tests".into(), "npm test".into(), 5);
        let first = decide_next(&mut g, &failed(1, "FAIL auth.test.ts"), "diff-a".into());
        assert!(matches!(
            first,
            GoalDecision::Continue {
                next_round: 2,
                exit_code: 1,
                ..
            }
        ));
        // Progress made (new diff hash) continues to round 3.
        let second = decide_next(&mut g, &failed(1, "FAIL login.test.ts"), "diff-b".into());
        assert!(matches!(
            second,
            GoalDecision::Continue {
                next_round: 3,
                exit_code: 1,
                ..
            }
        ));
        // Identical diff + identical error trips circuit breaker immediately.
        let stuck = decide_next(&mut g, &failed(1, "FAIL login.test.ts"), "diff-b".into());
        assert_eq!(stuck, GoalDecision::CircuitBroken);
        assert_eq!(g.status, "circuit_broken");
        assert!(!g.enabled);
    }

    #[test]
    fn stops_at_max_rounds() {
        let mut g = GoalState::new("ship".into(), "cargo check".into(), 2);
        let r1 = decide_next(&mut g, &failed(1, "err1"), "d1".into());
        assert!(matches!(r1, GoalDecision::Continue { next_round: 2, .. }));
        let r2 = decide_next(&mut g, &failed(1, "err2"), "d2".into());
        assert_eq!(r2, GoalDecision::MaxRounds);
        assert_eq!(g.status, "max_rounds");
        assert!(!g.enabled);
    }

    #[test]
    fn runs_real_shell_verify_command_and_cancels_cleanly() {
        let cwd = std::env::temp_dir().to_string_lossy().into_owned();
        let ok_cmd = if cfg!(windows) {
            "echo verify-ok"
        } else {
            "printf 'verify-ok'"
        };
        let sleep_cmd = if cfg!(windows) {
            "ping -n 6 127.0.0.1 >nul"
        } else {
            "sleep 5"
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let ok = run_verify(&cwd, ok_cmd, Arc::clone(&cancel), Duration::from_secs(5));
        assert_eq!(ok.exit_code, Some(0));
        assert_eq!(ok.output_tail, "verify-ok");

        let cancel2 = Arc::new(AtomicBool::new(true));
        let stopped = run_verify(&cwd, sleep_cmd, cancel2, Duration::from_secs(5));
        assert!(stopped.cancelled);
    }
}
