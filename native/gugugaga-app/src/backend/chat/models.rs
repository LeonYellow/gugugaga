//! Live model catalog discovery for installed agents, cached on disk and coalesced across callers.
//!
//! Probes run read-only handshakes or listing commands (never sending a prompt or spending tokens):
//! - Claude: `claude -p --input-format stream-json ...` (`control_request` `list_models`)
//! - Codex: `codex app-server` (`model/list`)
//! - OpenCode / Kilo / MiMo: `<cmd> models --verbose`
//! - Antigravity (`agy`): `agy acp` in a disposable `--gemini-dir` copy of auth/config
//! - Other ACP agents: short-lived `initialize` + `session/new` in a temp directory

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use super::super::{finish, new_id, now, programs, shell::VERSION, Backend, Document};
use super::{acp, served};
use crate::host::lock;

const CACHE_TTL_MS: u64 = 6 * 60 * 60 * 1000;
const CATALOG_VERSION: &str = "v4";
const FAIL_BACKOFF_MS: u64 = 60 * 1000;
const WAIT_TIMEOUT: Duration = Duration::from_secs(12);
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
/// Programs asked at the same time. 4 lets installed providers (e.g. Codex + Antigravity + OpenCode)
/// finish in parallel without stalling behind a slow or signed-out provider.
const PROBES: usize = 4;

type InflightSignal = Arc<(Mutex<bool>, Condvar)>;

pub struct Catalog {
    /// How many more programs may be asked now.
    free: (Mutex<usize>, Condvar),
    saved: Document,
    inflight: Mutex<HashMap<String, InflightSignal>>,
    failed_at: Mutex<HashMap<String, u64>>,
    last_error: Mutex<HashMap<String, String>>,
}

impl Catalog {
    pub fn open(state: &Path) -> Self {
        Self {
            free: (Mutex::new(PROBES), Condvar::new()),
            saved: Document::open(state, "chat-models", || json!({})),
            inflight: Mutex::default(),
            failed_at: Mutex::default(),
            last_error: Mutex::default(),
        }
    }

    pub fn flush(&self) {
        self.saved.flush();
    }

    /// Reads the last saved entry for `agent` without starting a probe.
    pub fn peek(&self, agent: &str) -> Value {
        self.saved.read()[agent].clone()
    }

    /// Stores models observed during a live chat session, preserving richer per-model efforts
    /// from an existing fresh cache of the same basis so partial updates never drop effort tiers.
    pub fn record_live(&self, backend: &Backend, agent: &str, models: Vec<Value>) {
        if models.is_empty() {
            return;
        }
        let basis = basis_of(backend, agent);
        self.saved.change(|all| {
            let prev_models = all[agent]
                .as_object()
                .filter(|obj| obj.get("basis").and_then(Value::as_str) == Some(basis.as_str()))
                .and_then(|obj| obj.get("models"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let merged: Vec<Value> = models
                .into_iter()
                .map(|mut m| {
                    let id = m["id"].as_str().unwrap_or_default();
                    let cur_len = m["efforts"].as_array().map_or(0, Vec::len);
                    if let Some(prev) = prev_models.iter().find(|p| p["id"] == id) {
                        let prev_efforts = prev["efforts"].as_array();
                        let prev_len = prev_efforts.map_or(0, Vec::len);
                        if prev_len > cur_len {
                            let cur_is_subset = m["efforts"].as_array().is_none_or(|cur| {
                                cur.iter().all(|c| {
                                    prev_efforts.is_some_and(|pe| {
                                        pe.iter().any(|p| p["value"] == c["value"])
                                    })
                                })
                            });
                            if cur_is_subset {
                                m["efforts"] = prev["efforts"].clone();
                                if m["defaultEffort"].is_null() && !prev["defaultEffort"].is_null()
                                {
                                    m["defaultEffort"] = prev["defaultEffort"].clone();
                                }
                            }
                        }
                    }
                    m
                })
                .collect();
            all[agent] = json!({
                "origin": "live-session",
                "models": merged,
                "fetchedAt": now(),
                "basis": basis,
            });
        });
        lock(&self.failed_at).remove(agent);
        lock(&self.last_error).remove(agent);
    }

    /// Drops every cached listing so the next read (or refresh) probes live CLIs again.
    pub fn clear_all(&self) {
        self.saved.change(|all| *all = json!({}));
        lock(&self.failed_at).clear();
        lock(&self.last_error).clear();
    }

    fn clear_agent(&self, agent: &str) {
        self.saved.change(|all| {
            if let Some(map) = all.as_object_mut() {
                map.remove(agent);
            }
        });
        lock(&self.failed_at).remove(agent);
        lock(&self.last_error).remove(agent);
    }

    fn fresh_entry(&self, backend: &Backend, agent: &str) -> Option<Value> {
        let entry = self.saved.read()[agent].clone();
        let has_models = entry["models"].as_array().is_some_and(|it| !it.is_empty());
        if !entry.is_object() || !has_models {
            return None;
        }
        let fetched = entry["fetchedAt"].as_u64().unwrap_or(0);
        // A program that was updated, or a provider that serves more, has other models.
        let is_behind = agent == "codex" && served::codex_is_behind();
        let holds = !is_behind && entry["basis"].as_str() == Some(&basis_of(backend, agent));
        (holds && now().saturating_sub(fetched) < CACHE_TTL_MS).then_some(entry)
    }

    fn recently_failed(&self, agent: &str) -> bool {
        lock(&self.failed_at)
            .get(agent)
            .is_some_and(|at| now().saturating_sub(*at) < FAIL_BACKOFF_MS)
    }

    fn error_of(&self, agent: &str) -> Option<String> {
        lock(&self.last_error).get(agent).cloned()
    }

    fn with_error(&self, agent: &str, mut value: Value) -> Value {
        let empty = value["models"].as_array().is_none_or(Vec::is_empty);
        if empty {
            if let Some(err) = self.error_of(agent) {
                value["error"] = json!(err);
            }
        }
        value
    }

    /// Answers `agentSession.modelCatalog`. Supports `savedOnly`, `waitForListing`, and `relist`.
    pub fn read(&self, backend: &Backend, params: &Value) -> Value {
        let mut told = self.listed(backend, params);
        // Its provider is still being asked, and may turn out to serve more.
        if params["agent"] == "codex" && params["savedOnly"] != true && served::is_asking() {
            told["listingInProgress"] = json!(true);
        }
        told
    }

    fn listed(&self, backend: &Backend, params: &Value) -> Value {
        let agent = params["agent"].as_str().unwrap_or_default();
        if agent.is_empty() {
            return json!({ "origin": "unknown" });
        }
        let saved_only = params["savedOnly"] == true;
        let wait = params["waitForListing"] == true;
        let relist = params["relist"] == true || params["forceRefresh"] == true;

        if saved_only {
            let saved = self.peek(agent);
            return if saved.is_object() {
                saved
            } else {
                json!({ "origin": "unknown" })
            };
        }
        if relist {
            self.clear_agent(agent);
            if agent == "codex" {
                served::ask_again();
            }
        } else if let Some(entry) = self.fresh_entry(backend, agent) {
            return entry;
        }
        if !can_probe(backend, agent) || (!relist && self.recently_failed(agent)) {
            let saved = self.peek(agent);
            let base = if saved.is_object() {
                saved
            } else {
                json!({ "origin": "unknown" })
            };
            return self.with_error(agent, base);
        }

        let gate = self.start_probe(backend, agent);
        if !wait && !relist {
            let saved = self.peek(agent);
            if saved.is_object() {
                let mut reply = saved;
                reply["listingInProgress"] = json!(true);
                return reply;
            }
            return json!({ "origin": "unknown", "listingInProgress": true });
        }

        let timed_out = wait_gate(&gate, WAIT_TIMEOUT);
        if let Some(entry) = self.fresh_entry(backend, agent) {
            return entry;
        }
        if timed_out {
            return json!({ "origin": "unknown", "listingInProgress": true, "waitExpired": true });
        }
        let saved = self.peek(agent);
        let base = if saved.is_object() {
            saved
        } else {
            json!({ "origin": "unknown" })
        };
        self.with_error(agent, base)
    }

    fn in_turn<T>(&self, probe: impl FnOnce() -> T) -> T {
        let mut free = lock(&self.free.0);
        while *free == 0 {
            free = self
                .free
                .1
                .wait(free)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        *free -= 1;
        drop(free);
        let found = probe();
        *lock(&self.free.0) += 1;
        self.free.1.notify_one();
        found
    }

    fn start_probe(&self, backend: &Backend, agent: &str) -> Arc<(Mutex<bool>, Condvar)> {
        let mut inflight = lock(&self.inflight);
        if let Some(existing) = inflight.get(agent) {
            return Arc::clone(existing);
        }
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        inflight.insert(agent.to_owned(), Arc::clone(&gate));
        drop(inflight);

        let own = backend.clone();
        let name = agent.to_owned();
        let done = Arc::clone(&gate);
        std::thread::spawn(move || {
            let probed = own.chats.models.in_turn(|| probe_agent(&own, &name));
            match probed {
                Ok(entry) => {
                    own.chats.models.saved.change(|all| all[&name] = entry);
                    lock(&own.chats.models.failed_at).remove(&name);
                    lock(&own.chats.models.last_error).remove(&name);
                }
                Err(error) => {
                    lock(&own.chats.models.failed_at).insert(name.clone(), now());
                    if !error.trim().is_empty() {
                        lock(&own.chats.models.last_error).insert(name.clone(), error);
                    }
                }
            }
            lock(&own.chats.models.inflight).remove(&name);
            let mut finished = lock(&done.0);
            *finished = true;
            done.1.notify_all();
        });
        gate
    }
}

fn wait_gate(gate: &Arc<(Mutex<bool>, Condvar)>, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    let mut finished = lock(&gate.0);
    while !*finished {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else {
            return true;
        };
        let result = gate.1.wait_timeout(finished, left);
        finished = match result {
            Ok((guard, _)) => guard,
            Err(poisoned) => poisoned.into_inner().0,
        };
    }
    false
}

/// Where the program of an agent is, if it is on this computer (honoring `agentCmdOverrides`).
fn program_of(backend: &Backend, agent: &str) -> Option<PathBuf> {
    let fallback = match agent {
        "claude" | "codex" | "opencode" | "opencode2" | "kilo" => Some(agent),
        "mimo-code" | "mimo" => Some("mimo"),
        "antigravity" => Some("agy"),
        other => acp::command_of(other),
    };
    super::super::installed::program_path(backend, agent, fallback)
}

fn can_probe(backend: &Backend, agent: &str) -> bool {
    backend
        .model_providers
        .catalog_models_for(backend, agent)
        .is_some()
        || program_of(backend, agent).is_some()
}

/// Stands for all the models of an agent depend on: its program (and any command/env override),
/// which may have been updated since, and for Codex what its provider serves.
fn basis_of(backend: &Backend, agent: &str) -> String {
    let about = program_of(backend, agent).and_then(|it| it.metadata().ok());
    let changed = about.as_ref().and_then(|it| it.modified().ok());
    let changed = changed.and_then(|it| it.duration_since(std::time::UNIX_EPOCH).ok());
    let program = (
        about.map_or(0, |it| it.len()),
        changed.map_or(0, |it| it.as_secs()),
    );
    let own = super::super::installed::own(backend, agent);
    let custom_sig = if own.command.is_empty() && own.env.is_empty() {
        String::new()
    } else {
        let raw = json!({ "cmd": own.command, "env": own.env }).to_string();
        super::session_digest(&raw)[..12].to_owned()
    };
    let more = match agent {
        "codex" => served::codex_basis(),
        "opencode" | "opencode2" => {
            let env = programs::environment();
            let config = env
                .get("XDG_CONFIG_HOME")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .or_else(|| {
                    env.get("HOME")
                        .or_else(|| env.get("USERPROFILE"))
                        .map(|h| Path::new(h).join(".config"))
                })
                .map(|dir| dir.join("opencode/opencode.json"));
            let meta = config.and_then(|p| p.metadata().ok());
            let secs = meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            format!("{}:{}", meta.map_or(0, |m| m.len()), secs)
        }
        _ => String::new(),
    };
    let bound_sig = backend
        .model_providers
        .bound_for(backend, agent)
        .map(|b| {
            format!(
                "bound:{}:{}:{}:{}",
                b.id,
                b.base_url,
                b.pinned_models.join(","),
                b.available_models.len()
            )
        })
        .unwrap_or_default();
    format!(
        "{CATALOG_VERSION} {} {} {custom_sig} {bound_sig} {more}",
        program.0, program.1
    )
}

fn probe_agent(backend: &Backend, agent: &str) -> Result<Value, String> {
    if let Some(bound_models) = backend.model_providers.catalog_models_for(backend, agent) {
        return Ok(json!({
            "origin": "bound-provider",
            "models": bound_models,
            "fetchedAt": now(),
            "basis": basis_of(backend, agent),
            "listingNamesConfiguredModel": true,
        }));
    }
    let (models, names_configured) = match agent {
        "claude" => (probe_claude(backend)?, false),
        "codex" => (probe_codex(backend)?, true),
        "opencode" | "opencode2" | "kilo" | "mimo-code" | "mimo" => {
            (probe_opencode(backend, agent)?, false)
        }
        "antigravity" => (probe_antigravity(backend)?, false),
        other => (probe_acp_generic(backend, other)?, false),
    };
    if models.is_empty() {
        return Err("No models returned by CLI".into());
    }
    Ok(json!({
        "origin": "probe",
        "models": models,
        "fetchedAt": now(),
        "basis": basis_of(backend, agent),
        "listingNamesConfiguredModel": names_configured,
    }))
}

// ---- subprocess helpers ----

fn run_with_timeout(
    mut command: Command,
    stdin_bytes: Option<&[u8]>,
    limit: Duration,
) -> Result<(String, String), String> {
    command
        .stdin(if stdin_bytes.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    if let (Some(bytes), Some(mut stdin)) = (stdin_bytes, child.stdin.take()) {
        let payload = bytes.to_owned();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&payload);
        });
    }
    let start = Instant::now();
    let late = |_: &finish::Ended| start.elapsed() >= limit;
    let ended = finish::wait(child, usize::MAX, late).map_err(|e| e.to_string())?;
    if ended.status.is_none() {
        return Err("Timed out querying models".into());
    }
    Ok((
        String::from_utf8_lossy(&ended.stdout).into_owned(),
        String::from_utf8_lossy(&ended.stderr).into_owned(),
    ))
}

fn kill_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Runs a JSON-RPC stdio server, writes `requests`, and returns the response matching `target_id`.
pub(crate) fn run_jsonrpc_until(
    mut command: Command,
    requests: &[Value],
    target_id: i64,
    limit: Duration,
) -> Option<Value> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn().ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let mut payload = String::new();
        for req in requests {
            payload.push_str(&req.to_string());
            payload.push('\n');
        }
        std::thread::spawn(move || {
            let _ = stdin.write_all(payload.as_bytes());
            let _ = stdin.flush();
            // Keep pipe open briefly so servers that exit on EOF finish answering first.
            std::thread::sleep(limit);
        });
    }
    let stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let trimmed = strip_ansi_prefix(line.trim());
            if !trimmed.starts_with('{') {
                continue;
            }
            if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
                if parsed["id"].as_i64() == Some(target_id) {
                    let _ = tx.send(parsed);
                    return;
                }
            }
        }
    });
    let answer = rx.recv_timeout(limit).ok();
    kill_child(&mut child);
    answer
}

fn strip_ansi_prefix(text: &str) -> &str {
    let mut rest = text;
    while rest.starts_with('\u{1b}') {
        if let Some(end) = rest.find(|ch: char| ch.is_ascii_alphabetic()) {
            rest = rest[end + 1..].trim_start();
        } else {
            break;
        }
    }
    rest
}

// ---- provider probes & parsers ----

fn first_error_line(stdout: &str, stderr: &str) -> String {
    for line in stdout.lines() {
        let trimmed = strip_ansi_prefix(line.trim());
        if trimmed.starts_with('{') {
            if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
                if let Some(err) = v["errors"][0]
                    .as_str()
                    .or_else(|| v["error"]["message"].as_str())
                    .or_else(|| v["result"].as_str().filter(|_| v["is_error"] == true))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return err.chars().take(180).collect();
                }
            }
        }
    }
    stderr
        .lines()
        .chain(stdout.lines())
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('{'))
        .map(|s| s.chars().take(180).collect())
        .unwrap_or_else(|| "Model discovery returned no models".into())
}

fn probe_claude(backend: &Backend) -> Result<Vec<Value>, String> {
    let mut cmd = super::super::installed::command_for(backend, "claude", "claude");
    cmd.args([
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--no-session-persistence",
        "--strict-mcp-config",
    ])
    .env("CLAUDE_CODE_ENTRYPOINT", "gugugaga-chat");
    let req = json!({
        "type": "control_request",
        "request_id": "gugugaga-model-discovery",
        "request": { "subtype": "list_models" },
    });
    let stdin = format!("{req}\n");
    let (stdout, stderr) = run_with_timeout(cmd, Some(stdin.as_bytes()), PROBE_TIMEOUT)?;
    let models = parse_claude_models(&stdout);
    if models.is_empty() {
        Err(first_error_line(&stdout, &stderr))
    } else {
        Ok(models)
    }
}

pub fn parse_claude_models(stdout: &str) -> Vec<Value> {
    let Some(raw_models) = stdout.lines().find_map(|line| {
        let trimmed = strip_ansi_prefix(line.trim());
        if !trimmed.starts_with('{') || !trimmed.contains("control_response") {
            return None;
        }
        let parsed: Value = serde_json::from_str(trimmed).ok()?;
        if parsed["type"] != "control_response" || parsed["response"]["subtype"] != "success" {
            return None;
        }
        parsed["response"]["response"]["models"].as_array().cloned()
    }) else {
        return Vec::new();
    };
    parse_claude_model_entries(&raw_models)
}

/// Canonical parser for Claude CLI `supported_models` entries (shared by both probe & live chat).
pub fn parse_claude_model_entries(raw_models: &[Value]) -> Vec<Value> {
    let entries: Vec<&Value> = raw_models
        .iter()
        .filter(|it| {
            it["disabled"] != true && it["value"].as_str().is_some_and(|v| !v.trim().is_empty())
        })
        .collect();
    let default_resolved = entries
        .iter()
        .find(|it| it["value"] == "default")
        .and_then(|it| it["resolvedModel"].as_str())
        .map(str::to_owned);

    let mut rows: Vec<Value> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();

    for entry in entries.iter().filter(|it| it["value"] != "default") {
        let value = entry["value"].as_str().unwrap_or_default().trim();
        let resolved = entry["resolvedModel"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let id = match resolved {
            Some(res) if base_model_id(res) != base_model_id(value) => res.to_owned(),
            _ => value.to_owned(),
        };
        if id == "default" || !seen_ids.insert(id.clone()) {
            continue;
        }
        let raw_label = entry["displayName"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&id);
        let label = strip_claude_vendor(raw_label);
        let is_default = default_resolved
            .as_deref()
            .is_some_and(|def| def == id || base_model_id(def) == base_model_id(&id));
        let alias = (value != id).then_some(value);
        rows.push(claude_model_row(&id, &label, entry, is_default, alias));
    }
    rows
}

fn claude_model_row(
    id: &str,
    label: &str,
    entry: &Value,
    is_default: bool,
    alias: Option<&str>,
) -> Value {
    let efforts: Vec<Value> = if entry["supportsEffort"] == true {
        entry["supportedEffortLevels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|v| json!({ "value": v, "label": effort_label(v) }))
            .collect()
    } else {
        Vec::new()
    };
    let default_effort = if !efforts.is_empty() {
        ["high", "medium"]
            .into_iter()
            .find(|cand| efforts.iter().any(|e| e["value"] == *cand))
            .or_else(|| efforts.first().and_then(|e| e["value"].as_str()))
    } else {
        None
    };
    let mut row = json!({
        "id": id,
        "label": label,
        "isDefault": is_default,
        "efforts": efforts,
        "supportsFastMode": entry["supportsFastMode"] == true,
    });
    if let Some(def) = default_effort {
        row["defaultEffort"] = json!(def);
    }
    if let Some(desc) = entry["description"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
    {
        row["description"] = json!(desc);
    }
    if let Some(res) = entry["resolvedModel"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
    {
        row["resolvedModel"] = json!(res);
    }
    if let Some(alias) = alias.filter(|s| !s.is_empty()) {
        row["alias"] = json!(alias);
    }
    if let Some(auto) = entry["supportsAutoMode"].as_bool() {
        row["supportsAutoMode"] = json!(auto);
    }
    row
}

fn base_model_id(id: &str) -> &str {
    id.split('[').next().unwrap_or(id)
}

fn strip_claude_vendor(label: &str) -> String {
    if let Some(rest) = label
        .strip_prefix("Claude ")
        .or_else(|| label.strip_prefix("claude "))
    {
        let mut words = rest.split_whitespace();
        let first = words.next().unwrap_or_default();
        let second = words.next().unwrap_or_default();
        if !first.is_empty() && second.chars().next().is_some_and(|ch| ch.is_ascii_digit()) {
            return rest.to_owned();
        }
    }
    label.to_owned()
}

fn probe_codex(backend: &Backend) -> Result<Vec<Value>, String> {
    let own = super::super::installed::own(backend, "codex");
    let mut cmd = super::super::installed::command_for(backend, "codex", "codex");
    cmd.args(["app-server", "-c", "project_root_markers=[]"]);
    // With these it also lists what its provider serves and it was not told of.
    if !own.codex_extra_args.is_empty() {
        cmd.args(&own.codex_extra_args);
    } else if !own.env.contains_key("CODEX_HOME") {
        cmd.args(served::codex_arguments_for(None, Some(&own)));
    }
    let requests = [
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "clientInfo": { "name": "gugugaga", "version": VERSION }, "capabilities": {} }
        }),
        json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "model/list", "params": { "includeHidden": false } }),
    ];
    let response = run_jsonrpc_until(cmd, &requests, 2, Duration::from_secs(12))
        .ok_or_else(|| "Codex app-server did not return a model list".to_owned())?;
    if let Some(err) = response["error"]["message"].as_str() {
        return Err(err.to_owned());
    }
    let models = parse_codex_models(&response["result"]);
    if models.is_empty() {
        Err("Codex returned no models".into())
    } else {
        Ok(models)
    }
}

pub fn parse_codex_models(result: &Value) -> Vec<Value> {
    result["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|it| it["hidden"] != true)
        .filter_map(|it| {
            let id = it["model"].as_str().or_else(|| it["id"].as_str())?;
            let label = it["displayName"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(id);
            let efforts: Vec<Value> = it["supportedReasoningEfforts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|e| {
                    let val = e["reasoningEffort"].as_str()?;
                    let mut obj = json!({ "value": val, "label": effort_label(val) });
                    if let Some(desc) = e["description"].as_str().filter(|s| !s.is_empty()) {
                        obj["description"] = json!(desc);
                    }
                    Some(obj)
                })
                .collect();
            let mut row = json!({
                "id": id,
                "label": label,
                "isDefault": it["isDefault"] == true,
                "efforts": efforts,
            });
            if let Some(desc) = it["description"].as_str().filter(|s| !s.is_empty()) {
                row["description"] = json!(desc);
            }
            if let Some(def) = it["defaultReasoningEffort"]
                .as_str()
                .filter(|s| !s.is_empty())
            {
                row["defaultEffort"] = json!(def);
            }
            Some(row)
        })
        .collect()
}

fn probe_opencode(backend: &Backend, agent: &str) -> Result<Vec<Value>, String> {
    let bin = match agent {
        "opencode2" => "opencode2",
        "kilo" => "kilo",
        "mimo-code" | "mimo" => "mimo",
        _ => "opencode",
    };
    let mut cmd = super::super::installed::command_for(backend, agent, bin);
    cmd.args(["models", "--verbose"]);
    let (stdout, stderr) = run_with_timeout(cmd, None, Duration::from_secs(12))?;
    let models = parse_opencode_models(&stdout);
    if models.is_empty() {
        Err(first_error_line(&stdout, &stderr))
    } else {
        Ok(models)
    }
}

pub fn parse_opencode_models(stdout: &str) -> Vec<Value> {
    let lines: Vec<&str> = stdout.lines().collect();
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let id = lines[i].split(" — ").next().unwrap_or_default().trim();
        let valid_id = id
            .find('/')
            .is_some_and(|slash| slash > 0 && slash + 1 < id.len())
            && !id.chars().any(char::is_whitespace)
            && !id.starts_with('{');
        if !valid_id {
            i += 1;
            continue;
        }
        let mut meta = Value::Null;
        if lines.get(i + 1).is_some_and(|next| next.starts_with('{')) {
            let start = i + 1;
            let mut end = start;
            while end < lines.len() {
                let t = lines[end].trim_end();
                if t == "}" || (end == start && t == "{}") {
                    break;
                }
                end += 1;
            }
            if end < lines.len() {
                let text = lines[start..=end].join("\n");
                meta = serde_json::from_str(&text).unwrap_or(Value::Null);
                i = end;
            }
        }
        if seen.insert(id.to_owned()) {
            let provider = id.split('/').next().unwrap_or_default();
            let label = meta["name"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map_or_else(|| id.to_owned(), |name| format!("{provider}/{name}"));
            let variants: Vec<String> = meta["variants"]
                .as_object()
                .map(|map| map.keys().cloned().collect())
                .unwrap_or_default();
            let mut row = json!({
                "id": id,
                "label": label,
                "isDefault": false,
                "efforts": [],
            });
            if !variants.is_empty() {
                let runs = if variants.iter().any(|v| v == "default") {
                    "default".to_owned()
                } else {
                    variants[0].clone()
                };
                let mut choices = variants.clone();
                if !choices.iter().any(|v| v == "default") {
                    choices.push("default".into());
                }
                row["efforts"] = choices
                    .into_iter()
                    .map(|v| json!({ "value": v, "label": capitalize_words(&v) }))
                    .collect();
                row["defaultEffort"] = json!(runs);
                row["declaredDefaultEffort"] = json!(runs);
            } else {
                row["declaredDefaultEffort"] = Value::Null;
            }
            out.push(row);
        }
        i += 1;
    }
    out
}

/// Probes `agy acp` in a disposable `--gemini-dir` copy so the user's conversation store is untouched.
fn probe_antigravity(backend: &Backend) -> Result<Vec<Value>, String> {
    let dir = TempDir::create(&backend.data.join("agy-discovery"))
        .ok_or_else(|| "Could not create temp discovery directory".to_owned())?;
    let agy_home = dir.path.join("agy-home");
    let target = agy_home.join("antigravity-cli");
    std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(agy_home.join("config")).map_err(|e| e.to_string())?;

    let src_gemini = backend.home.join(".gemini");
    let src_app = if src_gemini.join("antigravity-cli").is_dir() {
        src_gemini.join("antigravity-cli")
    } else {
        src_gemini.join("antigravity")
    };
    for name in [
        "settings.json",
        "installation_id",
        "jetski_state.pbtxt",
        "accounts.json",
    ] {
        let from = src_app.join(name);
        if from.is_file() {
            let _ = std::fs::copy(&from, target.join(name));
        }
    }
    let gateway_cfg = src_gemini.join("config/config.json");
    if gateway_cfg.is_file() {
        let _ = std::fs::copy(&gateway_cfg, agy_home.join("config/config.json"));
    }
    if let Ok(entries) = std::fs::read_dir(&src_app) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let lower = name.to_lowercase();
            let is_auth = ["token", "oauth", "cred", "unified", "auth"]
                .iter()
                .any(|k| lower.contains(k));
            if is_auth && entry.path().is_file() {
                let _ = std::fs::copy(entry.path(), target.join(&name));
            }
        }
    }
    let marker = src_app.join("cache/antigravity-keyring-unavailable");
    if marker.is_file() {
        let _ = std::fs::create_dir_all(target.join("cache"));
        let _ = std::fs::copy(
            &marker,
            target.join("cache/antigravity-keyring-unavailable"),
        );
    }

    let mut cmd = super::super::installed::command_for(backend, "antigravity", "agy");
    cmd.args(["acp", "--gemini-dir"])
        .arg(&agy_home)
        .args(["--app-data-dir", "antigravity-cli"])
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .current_dir(&dir.path);

    let requests = acp_probe_requests(&dir.path);
    let response = run_jsonrpc_until(cmd, &requests, 2, PROBE_TIMEOUT)
        .ok_or_else(|| "Antigravity ACP did not return a model list".to_owned())?;
    if let Some(err) = response["error"]["message"].as_str() {
        return Err(err.to_owned());
    }
    let models = parse_acp_session_models(&response["result"]);
    if models.is_empty() {
        Err("Antigravity returned no models".into())
    } else {
        Ok(models)
    }
}

fn probe_acp_generic(backend: &Backend, agent: &str) -> Result<Vec<Value>, String> {
    let (line, extra_env) = acp::launch_spec(agent)
        .ok_or_else(|| format!("{agent} does not support ACP model discovery"))?;
    let dir = TempDir::create(&backend.data.join("acp-discovery"))
        .ok_or_else(|| "Could not create temp discovery directory".to_owned())?;
    let mut cmd = super::super::installed::command_for(backend, agent, line[0]);
    cmd.args(&line[1..]).current_dir(&dir.path);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let requests = acp_probe_requests(&dir.path);
    let response = run_jsonrpc_until(cmd, &requests, 2, Duration::from_secs(12))
        .ok_or_else(|| format!("{agent} ACP did not return a model list"))?;
    if let Some(err) = response["error"]["message"].as_str() {
        return Err(err.to_owned());
    }
    let models = parse_acp_session_models(&response["result"]);
    if models.is_empty() {
        Err(format!("{agent} returned no models"))
    } else {
        Ok(models)
    }
}

fn acp_probe_requests(cwd: &Path) -> [Value; 2] {
    [
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {
                "protocolVersion": 1,
                "clientInfo": { "name": "gugugaga", "version": VERSION },
                "clientCapabilities": {}
            }
        }),
        json!({
            "jsonrpc": "2.0", "id": 2, "method": "session/new",
            "params": { "cwd": cwd, "mcpServers": [] }
        }),
    ]
}

pub fn parse_acp_session_models(opened: &Value) -> Vec<Value> {
    // Read thought_level configOptions when present. Note that servers like Antigravity only list
    // thought levels for the *currently active* model in `configOptions`, whereas
    // `models.availableModels` always enumerates every concrete `<modelId>-<effort>` combination.
    let mut global_efforts: Vec<(String, Value)> = Vec::new();
    let mut global_effort_labels: HashMap<String, String> = HashMap::new();
    let mut default_effort: Option<String> = None;
    for option in opened["configOptions"].as_array().into_iter().flatten() {
        if option["category"] != "thought_level" {
            continue;
        }
        default_effort = option["currentValue"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let choices = option["options"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|it| {
                it["options"]
                    .as_array()
                    .cloned()
                    .unwrap_or_else(|| vec![it.clone()])
            });
        for it in choices {
            if let Some(val) = it["value"].as_str().filter(|s| !s.is_empty()) {
                let label = it["name"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| effort_label(val));
                global_effort_labels
                    .entry(val.to_owned())
                    .or_insert_with(|| label.clone());
                if !global_efforts.iter().any(|(v, _)| v == val) {
                    global_efforts.push((val.to_owned(), json!({ "value": val, "label": label })));
                }
            }
        }
    }
    let available_models: Vec<String> = opened["models"]["availableModels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|it| it["modelId"].as_str().map(ToOwned::to_owned))
        .collect();

    let mut base_entries: Vec<(String, String, bool, Option<String>)> = Vec::new();
    let mut base_ids: HashSet<String> = HashSet::new();
    for option in opened["configOptions"].as_array().into_iter().flatten() {
        if option["category"] != "model" {
            continue;
        }
        let current = &option["currentValue"];
        let choices = option["options"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|it| {
                it["options"]
                    .as_array()
                    .cloned()
                    .unwrap_or_else(|| vec![it.clone()])
            });
        for it in choices {
            if let Some(id) = it["value"].as_str().filter(|s| !s.is_empty()) {
                if !base_ids.insert(id.to_owned()) {
                    continue;
                }
                let label = it["name"].as_str().filter(|s| !s.is_empty()).unwrap_or(id);
                let desc = it["description"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                base_entries.push((
                    id.to_owned(),
                    label.to_owned(),
                    current.as_str() == Some(id),
                    desc,
                ));
            }
        }
    }

    let mut models = Vec::new();
    for (id, label, is_default, desc) in base_entries {
        let mut efforts_pairs: Vec<(String, Value)> = if !available_models.is_empty() {
            // Derive each model's full supported thought levels directly from `availableModels`
            // (e.g. `gemini-4-neon-{low,medium,high,xhigh}`), so starting/resuming on a 3-tier or
            // 0-tier model never truncates another model's 4 effort tiers.
            let prefix = format!("{id}-");
            let mut found: Vec<(String, Value)> = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();
            for avail in &available_models {
                if base_ids.contains(avail) {
                    continue;
                }
                let Some(suffix) = avail.strip_prefix(&prefix) else {
                    continue;
                };
                if suffix.is_empty()
                    || (!is_known_effort_value(suffix)
                        && !global_effort_labels.contains_key(suffix))
                {
                    continue;
                }
                if seen.insert(suffix.to_owned()) {
                    let lbl = global_effort_labels
                        .get(suffix)
                        .cloned()
                        .unwrap_or_else(|| effort_label(suffix));
                    found.push((suffix.to_owned(), json!({ "value": suffix, "label": lbl })));
                }
            }
            // If this is the currently active model and the server returned `thought_level`
            // options whose values don't appear as `<id>-<val>` suffixes, keep them.
            if found.is_empty()
                && is_default
                && !global_efforts.is_empty()
                && available_models.iter().all(|a| !a.starts_with(&prefix))
            {
                let any_has_suffix = available_models.iter().any(|a| {
                    !base_ids.contains(a)
                        && a.rsplit_once('-')
                            .is_some_and(|(_, s)| is_known_effort_value(s))
                });
                if !any_has_suffix {
                    found = global_efforts.clone();
                }
            }
            found
        } else {
            global_efforts.clone()
        };

        efforts_pairs.sort_by_key(|(val, _)| {
            let pos = global_efforts
                .iter()
                .position(|(v, _)| v == val)
                .unwrap_or(usize::MAX);
            (effort_rank(val), pos)
        });
        let efforts: Vec<Value> = efforts_pairs.into_iter().map(|(_, obj)| obj).collect();
        let mut row = json!({
            "id": id,
            "label": label,
            "isDefault": is_default,
            "efforts": efforts,
        });
        if let Some(arr) = row["efforts"].as_array().filter(|a| !a.is_empty()) {
            let pick_def = default_effort
                .as_deref()
                .filter(|def| arr.iter().any(|e| e["value"] == *def))
                .or_else(|| {
                    ["high", "medium"]
                        .into_iter()
                        .find(|cand| arr.iter().any(|e| e["value"] == *cand))
                })
                .or_else(|| arr.first().and_then(|e| e["value"].as_str()));
            if let Some(def) = pick_def {
                row["defaultEffort"] = json!(def);
            }
        }
        if let Some(desc) = desc {
            row["description"] = json!(desc);
        }
        models.push(row);
    }
    if models.is_empty() {
        let older = &opened["models"];
        let current = &older["currentModelId"];
        for it in older["availableModels"].as_array().into_iter().flatten() {
            if let Some(id) = it["modelId"].as_str().filter(|s| !s.is_empty()) {
                let label = it["name"].as_str().filter(|s| !s.is_empty()).unwrap_or(id);
                let mut row = json!({
                    "id": id,
                    "label": label,
                    "isDefault": current.as_str() == Some(id),
                    "efforts": [],
                });
                if let Some(desc) = it["description"].as_str().filter(|s| !s.is_empty()) {
                    row["description"] = json!(desc);
                }
                models.push(row);
            }
        }
    }
    models
}

pub fn effort_rank(val: &str) -> u8 {
    match val.to_ascii_lowercase().as_str() {
        "none" | "off" => 0,
        "minimal" | "min" => 1,
        "low" => 2,
        "medium" | "med" => 3,
        "high" => 4,
        "xhigh" | "extra-high" | "extra_high" => 5,
        "max" | "maximum" => 6,
        "ultra" => 7,
        "persistent" => 8,
        "default" => 9,
        _ => 10,
    }
}

pub fn is_known_effort_value(val: &str) -> bool {
    matches!(
        val.to_ascii_lowercase().as_str(),
        "none"
            | "off"
            | "minimal"
            | "min"
            | "low"
            | "medium"
            | "med"
            | "high"
            | "xhigh"
            | "extra-high"
            | "extra_high"
            | "max"
            | "maximum"
            | "ultra"
            | "persistent"
    )
}

/// Finds the catalog row matching `chosen` (exact `id`/`resolvedModel`, or base ID after stripping
/// an effort suffix such as `gemini-4-neon-high` -> `gemini-4-neon`).
/// Falls back to `isDefault` (or the first row) ONLY when `chosen` is empty or `"default"`, so an
/// unlisted/custom model ID is never falsely displayed with another model's effort tiers.
pub fn find_model<'a>(models: &'a [Value], chosen: &str) -> Option<&'a Value> {
    let chosen = chosen.trim();
    if !chosen.is_empty() && chosen != "default" {
        if let Some(hit) = models
            .iter()
            .find(|it| it["id"] == chosen || it["resolvedModel"] == chosen || it["alias"] == chosen)
        {
            return Some(hit);
        }
        if let Some((base, suffix)) = chosen.rsplit_once('-') {
            if is_known_effort_value(suffix) {
                if let Some(hit) = models.iter().find(|it| {
                    it["id"] == base || it["resolvedModel"] == base || it["alias"] == base
                }) {
                    return Some(hit);
                }
            }
        }
        return None;
    }
    models
        .iter()
        .find(|it| it["isDefault"] == true)
        .or_else(|| models.first())
}

/// Resolves the effective effort value for `model` given an optional `wanted` effort:
/// - Returns `None` if `model` has no effort tiers.
/// - Preserves `wanted` when supported by `model`.
/// - When `wanted` is unsupported by `model` (e.g., switching from 4-tier `xhigh` to 3-tier
///   `low/medium/high`, or from `ultra` to `low..max`), clamps to the nearest supported tier by
///   `effort_rank` (tie-breaking toward `defaultEffort`).
/// - When `wanted` is absent/empty, uses `defaultEffort`, then `"high"`, `"medium"`, or the first.
pub fn resolve_effort_for_model<'a>(model: &'a Value, wanted: Option<&str>) -> Option<&'a str> {
    let efforts = model["efforts"].as_array().filter(|arr| !arr.is_empty())?;
    let valid: Vec<&str> = efforts
        .iter()
        .filter_map(|e| e["value"].as_str().filter(|s| !s.is_empty()))
        .collect();
    if valid.is_empty() {
        return None;
    }
    let def = model["defaultEffort"]
        .as_str()
        .filter(|d| valid.contains(d));
    if let Some(w) = wanted.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(&exact) = valid.iter().find(|&&v| v == w) {
            return Some(exact);
        }
        let target = effort_rank(w);
        return valid.iter().copied().min_by_key(|&v| {
            let dist = effort_rank(v).abs_diff(target);
            let not_def = u8::from(def != Some(v));
            (dist, not_def, effort_rank(v))
        });
    }
    def.or_else(|| {
        ["high", "medium"]
            .into_iter()
            .find(|cand| valid.contains(cand))
    })
    .or_else(|| valid.first().copied())
}

fn effort_label(value: &str) -> String {
    match value {
        "xhigh" | "extra-high" => "Extra high".into(),
        other => capitalize_words(other),
    }
}

fn capitalize_words(raw: &str) -> String {
    raw.split(['_', '-'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn create(root: &Path) -> Option<Self> {
        let _ = std::fs::create_dir_all(root);
        let path = root.join(format!("run-{}-{}", std::process::id(), &new_id()[..8]));
        std::fs::create_dir_all(&path).ok()?;
        Some(Self { path })
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_claude_list_models_response() {
        let sample = json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": "r1",
                "response": {
                    "models": [
                        { "value": "default", "resolvedModel": "claude-opus-5-6", "displayName": "Default (recommended)" },
                        { "value": "opus", "resolvedModel": "claude-opus-5-6", "displayName": "Opus 5.6", "supportsEffort": true, "supportedEffortLevels": ["low", "xhigh"], "supportsAutoMode": true },
                        { "value": "disabled-x", "disabled": true, "displayName": "Disabled" }
                    ]
                }
            }
        })
        .to_string();
        let rows = parse_claude_models(&sample);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], "claude-opus-5-6");
        assert_eq!(rows[0]["alias"], "opus");
        assert_eq!(rows[0]["label"], "Opus 5.6");
        assert_eq!(rows[0]["isDefault"], true);
        assert_eq!(rows[0]["efforts"][1]["label"], "Extra high");
        assert_eq!(find_model(&rows, "opus").unwrap()["id"], "claude-opus-5-6");
    }

    #[test]
    fn parses_codex_and_opencode_and_acp_models() {
        let codex = parse_codex_models(&json!({
            "data": [
                { "model": "gpt-6.1-sol", "displayName": "GPT-6.1-Sol", "isDefault": true, "defaultReasoningEffort": "high", "supportedReasoningEfforts": [{ "reasoningEffort": "xhigh", "description": "Deep" }] },
                { "model": "old", "hidden": true }
            ]
        }));
        assert_eq!(codex.len(), 1);
        assert_eq!(codex[0]["id"], "gpt-6.1-sol");
        assert_eq!(codex[0]["efforts"][0]["label"], "Extra high");

        let opencode = parse_opencode_models("opencode/deepseek-v4\n{\n  \"name\": \"DeepSeek V4\",\n  \"variants\": { \"fast\": {} }\n}\n");
        assert_eq!(opencode.len(), 1);
        assert_eq!(opencode[0]["label"], "opencode/DeepSeek V4");
        assert_eq!(opencode[0]["efforts"].as_array().unwrap().len(), 2);

        let agy = parse_acp_session_models(&json!({
            "models": {
                "currentModelId": "gemini-4-neon-high",
                "availableModels": [
                    { "modelId": "gemini-4-neon-low", "name": "Gemini Neon (Low)" },
                    { "modelId": "gemini-4-neon-high", "name": "Gemini Neon (High)" },
                    { "modelId": "gemini-4-neon-xhigh", "name": "Gemini Neon (XHigh)" },
                    { "modelId": "gemini-4-carbon-low", "name": "Gemini Carbon (Low)" },
                    { "modelId": "gemini-4-carbon-high", "name": "Gemini Carbon (High)" },
                    { "modelId": "gemini-pro-orchestrator-neon", "name": "Orchestrator (Neon)" }
                ]
            },
            "configOptions": [
                {
                    "id": "model",
                    "category": "model",
                    "currentValue": "gemini-4-neon",
                    "options": [
                        { "value": "gemini-4-neon", "name": "Gemini Neon" },
                        { "value": "gemini-4-carbon", "name": "Gemini Carbon" },
                        { "value": "gemini-pro-orchestrator-neon", "name": "Orchestrator (Neon)" }
                    ]
                },
                {
                    "id": "thought_level",
                    "category": "thought_level",
                    "currentValue": "high",
                    "options": [
                        { "value": "low", "name": "Low" },
                        { "value": "medium", "name": "Medium" },
                        { "value": "high", "name": "High" },
                        { "value": "xhigh", "name": "Extra" }
                    ]
                }
            ]
        }));
        assert_eq!(agy.len(), 3);
        assert_eq!(agy[0]["id"], "gemini-4-neon");
        assert_eq!(agy[0]["isDefault"], true);
        assert_eq!(agy[0]["defaultEffort"], "high");
        assert_eq!(agy[0]["efforts"].as_array().unwrap().len(), 3);
        assert_eq!(agy[1]["efforts"].as_array().unwrap().len(), 2);
        assert_eq!(agy[2]["efforts"].as_array().unwrap().len(), 0);
        assert_eq!(
            first_error_line(
                r#"{"type":"result","is_error":true,"errors":["HTTP 421 org settings"]}"#,
                ""
            ),
            "HTTP 421 org settings"
        );
    }

    #[test]
    fn acp_preserves_all_four_neon_efforts_even_when_opened_on_3_tier_or_0_tier_model() {
        // Real `agy acp` returns unsorted `availableModels` with all concrete `<id>-<effort>` pairs,
        // while `configOptions[thought_level]` ONLY lists levels for the *active* model.
        let available = json!([
            { "modelId": "gemini-4-neon-high", "name": "Gemini Neon (High)" },
            { "modelId": "gemini-4-neon-xhigh", "name": "Gemini Neon (XHigh)" },
            { "modelId": "gemini-4-neon-medium", "name": "Gemini Neon (Medium)" },
            { "modelId": "gemini-4-neon-low", "name": "Gemini Neon (Low)" },
            { "modelId": "gemini-4-carbon-high", "name": "Gemini Carbon (High)" },
            { "modelId": "gemini-4-carbon-medium", "name": "Gemini Carbon (Medium)" },
            { "modelId": "gemini-4-carbon-low", "name": "Gemini Carbon (Low)" },
            { "modelId": "gemini-pro-orchestrator-neon", "name": "Orchestrator (Neon)" },
            { "modelId": "gemini-pro-orchestrator", "name": "Orchestrator (Carbon)" }
        ]);
        let model_options = json!([
            { "value": "gemini-4-neon", "name": "Gemini Neon" },
            { "value": "gemini-4-carbon", "name": "Gemini Carbon" },
            { "value": "gemini-pro-orchestrator-neon", "name": "Orchestrator (Neon)" },
            { "value": "gemini-pro-orchestrator", "name": "Orchestrator (Carbon)" }
        ]);

        // Case 1: Session opened on 3-tier Gemini Carbon (thought_level lacks `xhigh`).
        let from_carbon = parse_acp_session_models(&json!({
            "models": { "currentModelId": "gemini-4-carbon-medium", "availableModels": available },
            "configOptions": [
                { "id": "model", "category": "model", "currentValue": "gemini-4-carbon", "options": model_options },
                {
                    "id": "thought_level",
                    "category": "thought_level",
                    "currentValue": "medium",
                    "options": [
                        { "value": "low", "name": "Low" },
                        { "value": "medium", "name": "Medium" },
                        { "value": "high", "name": "High" }
                    ]
                }
            ]
        }));
        let neon_efforts: Vec<&str> = from_carbon[0]["efforts"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["value"].as_str())
            .collect();
        let carbon_efforts: Vec<&str> = from_carbon[1]["efforts"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["value"].as_str())
            .collect();
        assert_eq!(neon_efforts, vec!["low", "medium", "high", "xhigh"]);
        assert_eq!(carbon_efforts, vec!["low", "medium", "high"]);
        assert_eq!(from_carbon[2]["efforts"].as_array().unwrap().len(), 0);
        assert_eq!(from_carbon[3]["efforts"].as_array().unwrap().len(), 0);

        // Case 2: Session opened on 0-tier Orchestrator (no `thought_level` configOption at all).
        let from_orch = parse_acp_session_models(&json!({
            "models": { "currentModelId": "gemini-pro-orchestrator-neon", "availableModels": available },
            "configOptions": [
                { "id": "model", "category": "model", "currentValue": "gemini-pro-orchestrator-neon", "options": model_options }
            ]
        }));
        let neon_efforts_orch: Vec<&str> = from_orch[0]["efforts"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["value"].as_str())
            .collect();
        assert_eq!(neon_efforts_orch, vec!["low", "medium", "high", "xhigh"]);
        assert_eq!(from_orch[0]["defaultEffort"], "high");
        assert_eq!(from_orch[1]["efforts"].as_array().unwrap().len(), 3);
        assert_eq!(from_orch[2]["efforts"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn find_model_and_effort_clamping_handle_all_switches_cleanly() {
        let catalog = vec![
            json!({
                "id": "gemini-4-neon",
                "isDefault": true,
                "defaultEffort": "high",
                "efforts": [
                    { "value": "low" }, { "value": "medium" }, { "value": "high" }, { "value": "xhigh" }
                ]
            }),
            json!({
                "id": "gemini-4-carbon",
                "isDefault": false,
                "defaultEffort": "medium",
                "efforts": [
                    { "value": "low" }, { "value": "medium" }, { "value": "high" }
                ]
            }),
            json!({
                "id": "gemini-pro-orchestrator-neon",
                "isDefault": false,
                "efforts": []
            }),
            json!({
                "id": "gpt-6-luna",
                "isDefault": false,
                "defaultEffort": "low",
                "efforts": [
                    { "value": "low" }, { "value": "medium" }, { "value": "high" }, { "value": "xhigh" }, { "value": "max" }
                ]
            }),
        ];
        // Empty / "default" resolves to default model; unlisted custom ID does NOT hijack default.
        assert_eq!(find_model(&catalog, "").unwrap()["id"], "gemini-4-neon");
        assert_eq!(
            find_model(&catalog, "default").unwrap()["id"],
            "gemini-4-neon"
        );
        assert_eq!(
            find_model(&catalog, "gemini-4-neon-xhigh").unwrap()["id"],
            "gemini-4-neon"
        );
        assert!(find_model(&catalog, "custom-unlisted-model").is_none());

        // Switching Neon(xhigh) -> Carbon clamps to nearest ("high"), not default ("medium").
        assert_eq!(
            resolve_effort_for_model(&catalog[1], Some("xhigh")),
            Some("high")
        );
        // Switching Astra(ultra) -> Luna clamps to nearest ("max"), not default ("low").
        assert_eq!(
            resolve_effort_for_model(&catalog[3], Some("ultra")),
            Some("max")
        );
        // Switching to 0-tier Orchestrator yields None.
        assert_eq!(resolve_effort_for_model(&catalog[2], Some("high")), None);
        // Absence of wanted effort uses defaultEffort.
        assert_eq!(resolve_effort_for_model(&catalog[1], None), Some("medium"));
    }
}
