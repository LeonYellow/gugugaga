//! What is installed on this computer: agents, git and the hosting services' commands, and whether
//! our own `gugugaga` command is.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::chat::driver::Own;
use super::finish;
use super::projects::{expand, split_shell_words};
use super::{programs, wrappers, Answer, Backend, Call, Reply};
use crate::host::lock;

static VERSION_CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

fn version_cache() -> &'static Mutex<HashMap<String, String>> {
    VERSION_CACHE.get_or_init(Mutex::default)
}

/// Where a shell finds our command. macOS has it in every PATH.
#[cfg(not(windows))]
const COMMAND: &str = "/usr/local/bin/gugugaga";

fn catalogue() -> Vec<Value> {
    serde_json::from_str(include_str!("defaults/agents.json")).unwrap_or_default()
}

/// The agent a program belongs to.
pub fn agent_of(program: &str) -> Option<String> {
    let is_its = |agent: &Value| {
        let commands = agent["commands"].as_array().into_iter().flatten();
        agent["process"] == program || commands.into_iter().any(|it| it == program)
    };
    let found = catalogue().into_iter().find(is_its)?;
    found["id"].as_str().map(Into::into)
}

fn expected_commands(agent: &str) -> Vec<String> {
    catalogue()
        .into_iter()
        .find(|it| it["id"] == agent)
        .and_then(|entry| {
            entry["commands"].as_array().map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                    .collect()
            })
        })
        .unwrap_or_default()
}

/// Resolves an embedded CLI inside a macOS `.app` bundle when the user selects `Foo.app` via the
/// file picker (e.g. `/Applications/Antigravity.app` -> `.../Contents/Resources/app/bin/agy`).
fn resolve_app_bundle_cli(bundle: &Path, expected_cmds: &[String]) -> Option<PathBuf> {
    if !bundle
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("app"))
        || !bundle.is_dir()
    {
        return None;
    }
    let subdirs = [
        "Contents/Resources/app/bin",
        "Contents/Resources/codex-cli/bin",
        "Contents/Resources/bin",
        "Contents/Resources",
        "Contents/MacOS",
    ];
    for cmd in expected_cmds {
        for sub in subdirs {
            let cand = bundle.join(sub).join(cmd);
            if programs::is_executable_file(&cand) {
                return Some(cand);
            }
        }
    }
    // If no expected command list was available, check well-known embedded CLI subdirs (excluding
    // `Contents/MacOS`, which holds the GUI app binary).
    for sub in [
        "Contents/Resources/app/bin",
        "Contents/Resources/codex-cli/bin",
        "Contents/Resources/bin",
    ] {
        if let Ok(entries) = std::fs::read_dir(bundle.join(sub)) {
            let mut bins: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| programs::is_executable_file(p))
                .collect();
            bins.sort();
            if let Some(first) = bins.into_iter().next() {
                return Some(first);
            }
        }
    }
    None
}

/// Resolves an explicit file path (expanding `~`, macOS `.app` CLI bundles, and Windows executable extensions).
fn resolve_direct_path(raw: &str, home: &Path, expected_cmds: &[String]) -> Option<PathBuf> {
    let cleaned = raw
        .trim()
        .strip_prefix('&')
        .map(str::trim_start)
        .filter(|s| {
            s.starts_with('~')
                || s.contains(['/', '\\'])
                || s.as_bytes().get(1).is_some_and(|&b| b == b':')
        })
        .unwrap_or_else(|| raw.trim());
    let whole = expand(cleaned, home);
    if programs::is_executable_file(&whole) {
        return Some(whole);
    }
    if let Some(in_bundle) = resolve_app_bundle_cli(&whole, expected_cmds) {
        return Some(in_bundle);
    }
    #[cfg(windows)]
    if whole.extension().is_none() {
        for ext in ["exe", "cmd", "bat", "com"] {
            let cand = whole.with_extension(ext);
            if programs::is_executable_file(&cand) {
                return Some(cand);
            }
        }
    }
    None
}

/// How the user wants an agent's program to be run.
///
/// If an explicit `agentCmdOverrides` path no longer exists on this machine (for example after
/// syncing config across machines or uninstalling `ChatGPT.app`), falls back automatically to an
/// auto-detected runnable binary for the same agent when available, while preserving extra args
/// and environment variables.
pub fn own(backend: &Backend, agent: &str) -> Own {
    own_for_model(backend, agent, None)
}

/// Same as [`own`], also considering `selected_model` so selecting a custom model from an unbound
/// provider in `Settings -> Models` automatically routes to that provider instead of official APIs.
pub fn own_for_model(backend: &Backend, agent: &str, selected_model: Option<&str>) -> Own {
    let settings = backend.preferences.settings();
    let raw = settings["agentCmdOverrides"][agent]
        .as_str()
        .unwrap_or_default()
        .trim();
    let expected = expected_commands(agent);
    // Accept an unquoted file path that contains spaces (e.g. `C:\Program Files\...\agy.exe`)
    // before splitting shell words so pasted/browsed paths always work.
    let mut command = if !raw.is_empty()
        && (raw.contains(['/', '\\']) || raw.starts_with('~'))
        && !raw.starts_with(['"', '\''])
    {
        if let Some(direct) = resolve_direct_path(raw, &backend.home, &expected) {
            vec![direct.to_string_lossy().into_owned()]
        } else {
            let mut words = split_shell_words(raw);
            if let Some(program) = words
                .first_mut()
                .filter(|it| it.contains(['/', '\\']) || it.starts_with('~'))
            {
                let resolved = resolve_direct_path(program, &backend.home, &expected)
                    .unwrap_or_else(|| expand(program, &backend.home));
                *program = resolved.to_string_lossy().into_owned();
            }
            words
        }
    } else {
        let mut words = split_shell_words(raw);
        if let Some(program) = words
            .first_mut()
            .filter(|it| it.contains(['/', '\\']) || it.starts_with('~'))
        {
            let resolved = resolve_direct_path(program, &backend.home, &expected)
                .unwrap_or_else(|| expand(program, &backend.home));
            *program = resolved.to_string_lossy().into_owned();
        }
        words
    };
    if let Some(first) = command.first() {
        let override_exists = resolve_command_token(first, &backend.home, &expected).is_some();
        if !override_exists {
            if let Some(fallback) = resolve_default_program(agent, &backend.home, None) {
                command[0] = fallback.to_string_lossy().into_owned();
            }
        }
    }
    let bound = backend
        .model_providers
        .resolve_for(backend, agent, selected_model);
    let mut env = serde_json::Map::new();
    if let Some(ref b) = bound {
        for (k, v) in super::model_providers::ModelProviders::env_for_bound(b, agent) {
            env.insert(k, json!(v));
        }
    }
    if let Some(user_env) = settings["agentDefaultEnv"][agent].as_object() {
        for (k, v) in user_env {
            env.insert(k.clone(), v.clone());
        }
    }
    let (codex_extra_args, codex_thread_config) = if agent == "codex" {
        if let Some(ref b) = bound {
            (
                backend.model_providers.codex_args_for_bound(backend, b),
                backend.model_providers.codex_thread_config_for_bound(b),
            )
        } else {
            (Vec::new(), None)
        }
    } else {
        (Vec::new(), None)
    };
    Own {
        command,
        env,
        provider_id: bound.map(|b| b.id),
        codex_extra_args,
        codex_thread_config,
    }
}

/// Resolves whether a shell command string (unquoted path with spaces, quoted path, `.app` bundle,
/// or bare program name) points to an existing runnable executable.
fn resolve_command_token(command: &str, home: &Path, expected_cmds: &[String]) -> Option<PathBuf> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return None;
    }
    if (trimmed.contains(['/', '\\']) || trimmed.starts_with('~'))
        && !trimmed.starts_with(['"', '\''])
    {
        if let Some(direct) = resolve_direct_path(trimmed, home, expected_cmds) {
            return Some(direct);
        }
    }
    let words = split_shell_words(trimmed);
    let program = words.first()?.as_str();
    if program.contains(['/', '\\']) || program.starts_with('~') {
        resolve_direct_path(program, home, expected_cmds)
    } else {
        programs::find(program)
    }
}

/// Resolves the auto-detected executable path for `agent` from `agents.json` / `fallback_cmd`,
/// ignoring any `agentCmdOverrides`.
fn resolve_default_program(
    agent: &str,
    home: &Path,
    fallback_cmd: Option<&str>,
) -> Option<PathBuf> {
    let expected = expected_commands(agent);
    if let Some(entry) = catalogue().into_iter().find(|it| it["id"] == agent) {
        let names = |list: &Value| -> Vec<String> {
            list.as_array()
                .into_iter()
                .flatten()
                .filter_map(|it| it.as_str().map(Into::into))
                .collect()
        };
        let reqs_ok = names(&entry["requires"])
            .iter()
            .all(|it| resolve_command_token(it, home, &[]).is_some());
        if !reqs_ok {
            return None;
        }
        if let Some(found) = names(&entry["commands"])
            .iter()
            .find_map(|it| resolve_command_token(it, home, &expected))
        {
            return Some(found);
        }
    }
    fallback_cmd.and_then(|cmd| resolve_command_token(cmd, home, &expected))
}

/// Resolves the actual executable path for `agent`, respecting `agentCmdOverrides` first and
/// falling back to auto-detected commands in `agents.json` (or `fallback_cmd` if given) when an
/// override is absent or points to a missing path from another machine.
pub fn program_path(backend: &Backend, agent: &str, fallback_cmd: Option<&str>) -> Option<PathBuf> {
    let settings = backend.preferences.settings();
    let expected = expected_commands(agent);
    if let Some(custom) = settings["agentCmdOverrides"][agent]
        .as_str()
        .filter(|s| !s.trim().is_empty())
    {
        if let Some(found) = resolve_command_token(custom, &backend.home, &expected) {
            return Some(found);
        }
    }
    resolve_default_program(agent, &backend.home, fallback_cmd)
}

/// Whether `agent` is installed on this computer (respecting `agentCmdOverrides` and `agents.json`).
pub fn is_agent_installed(backend: &Backend, agent: &str, fallback_cmd: Option<&str>) -> bool {
    program_path(backend, agent, fallback_cmd).is_some()
}

/// Builds a `Command` for running `agent` (e.g. for model discovery), honoring any custom command
/// override and environment variables configured by the user in Settings -> Agents.
pub fn command_for(backend: &Backend, agent: &str, default_program: &str) -> Command {
    let custom = own(backend, agent);
    let (program, args) = match custom.command.split_first() {
        Some((first, rest)) => (first.as_str(), rest),
        None => (default_program, [].as_slice()),
    };
    let mut cmd = programs::command(program);
    cmd.args(args);
    cmd.envs(
        custom
            .env
            .iter()
            .filter_map(|(name, value)| Some((name, value.as_str()?))),
    );
    cmd
}

/// Returns a map `{ "<agentId>": "<resolved executable path>" }` for all detected agents
/// (honoring `agentCmdOverrides`), so Settings can display the exact path that matched.
fn agent_paths(backend: &Backend) -> Value {
    let mut map = serde_json::Map::new();
    for entry in catalogue() {
        let Some(id) = entry["id"].as_str() else {
            continue;
        };
        if let Some(path) = program_path(backend, id, None) {
            map.insert(id.to_owned(), json!(path.to_string_lossy()));
        }
    }
    Value::Object(map)
}

/// Extracts a compact `vX.Y.Z` semantic version token from a CLI `--version` output.
pub fn parse_version_string(raw: &str) -> Option<String> {
    for token in raw.split(|c: char| {
        c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | ',' | ';' | ':' | '"' | '\'')
    }) {
        let trimmed = token.trim().trim_start_matches(['v', 'V']);
        let core = trimmed.split(['-', '+']).next().unwrap_or_default();
        let parts: Vec<&str> = core.split('.').collect();
        if parts.len() >= 2
            && parts.len() <= 4
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        {
            return Some(format!("v{core}"));
        }
    }
    None
}

/// Probes `--version` for detected agents in parallel (with a 3s timeout and in-memory cache).
fn agent_versions(backend: &Backend, force: bool) -> Value {
    if force {
        lock(version_cache()).clear();
    }
    let detected: Vec<(String, PathBuf)> = catalogue()
        .into_iter()
        .filter_map(|entry| {
            let id = entry["id"].as_str()?.to_owned();
            let path = program_path(backend, &id, None)?;
            Some((id, path))
        })
        .collect();
    let cached_snapshot = lock(version_cache()).clone();
    let to_probe: Vec<(String, PathBuf)> = detected
        .iter()
        .filter(|(id, _)| !cached_snapshot.contains_key(id))
        .cloned()
        .collect();
    if !to_probe.is_empty() {
        let probed: Vec<(String, Option<String>)> = std::thread::scope(|scope| {
            let handles: Vec<_> = to_probe
                .into_iter()
                .map(|(id, path)| {
                    scope.spawn(move || {
                        let mut cmd = programs::command(&path.to_string_lossy());
                        cmd.arg("--version")
                            .stdin(Stdio::null())
                            .stdout(Stdio::piped())
                            .stderr(Stdio::piped());
                        let ver = cmd.spawn().ok().and_then(|child| {
                            let started = Instant::now();
                            let ended = finish::wait(child, 8192, |_| {
                                started.elapsed() > Duration::from_secs(3)
                            })
                            .ok()?;
                            let text = format!(
                                "{} {}",
                                String::from_utf8_lossy(&ended.stdout),
                                String::from_utf8_lossy(&ended.stderr)
                            );
                            parse_version_string(&text)
                        });
                        (id, ver)
                    })
                })
                .collect();
            handles.into_iter().filter_map(|h| h.join().ok()).collect()
        });
        let mut cache = lock(version_cache());
        for (id, ver) in probed {
            cache.insert(id, ver.unwrap_or_default());
        }
    }
    let cache = lock(version_cache());
    let mut out = serde_json::Map::new();
    for (id, _) in detected {
        if let Some(ver) = cache.get(&id).filter(|s| !s.is_empty()) {
            out.insert(id, json!(ver));
        }
    }
    Value::Object(out)
}

/// Returns per-agent diagnostic status so Settings can distinguish valid custom overrides,
/// stale cross-machine overrides that fell back to auto-detection, desktop-app fallbacks, and
/// missing binaries.
fn agent_diagnostics(backend: &Backend) -> Value {
    let settings = backend.preferences.settings();
    let mut map = serde_json::Map::new();
    for entry in catalogue() {
        let Some(id) = entry["id"].as_str() else {
            continue;
        };
        let expected = expected_commands(id);
        let raw_override = settings["agentCmdOverrides"][id]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let resolved_override =
            raw_override.and_then(|cmd| resolve_command_token(cmd, &backend.home, &expected));
        let auto_path = resolve_default_program(id, &backend.home, None);
        let active_path = resolved_override.clone().or_else(|| auto_path.clone());
        let override_missing = raw_override.is_some() && resolved_override.is_none();
        let fallback = override_missing && auto_path.is_some();
        let source = if resolved_override.is_some() {
            "override"
        } else if let Some(p) = &active_path {
            if programs::is_desktop_app_cli(p) {
                "desktop-app"
            } else {
                "auto"
            }
        } else {
            "missing"
        };
        if active_path.is_some() || raw_override.is_some() {
            map.insert(
                id.to_owned(),
                json!({
                    "path": active_path.as_ref().map(|p| p.to_string_lossy().into_owned()),
                    "override": raw_override,
                    "overrideMissing": override_missing,
                    "fallback": fallback,
                    "source": source,
                }),
            );
        }
    }
    Value::Object(map)
}

/// Returns an explicitly configured `CODEX_HOME` directory (from per-agent env, process env, or
/// user shell environment), expanded relative to `home`.
pub fn custom_codex_home(
    home: &Path,
    custom_env: Option<&serde_json::Map<String, Value>>,
) -> Option<PathBuf> {
    custom_env
        .and_then(|env| env.get("CODEX_HOME"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|s| expand(s, home))
        .or_else(|| {
            std::env::var_os("CODEX_HOME")
                .filter(|s| !s.is_empty())
                .map(|s| expand(&s.to_string_lossy(), home))
        })
        .or_else(|| {
            programs::environment()
                .get("CODEX_HOME")
                .filter(|s| !s.trim().is_empty())
                .map(|s| expand(s, home))
        })
}

/// Resolves the active Codex home directory (`CODEX_HOME` if configured, otherwise `<home>/.codex`).
pub fn codex_home(home: &Path, custom_env: Option<&serde_json::Map<String, Value>>) -> PathBuf {
    custom_codex_home(home, custom_env).unwrap_or_else(|| home.join(".codex"))
}

/// Reads the user's `~/.codex/config.toml` (or `CODEX_HOME/config.toml`) summary so Settings ->
/// Agents -> Codex can show the active custom provider & model without shelling out.
fn codex_config_info(backend: &Backend) -> Value {
    let custom = own(backend, "codex");
    let codex_home = codex_home(&backend.home, Some(&custom.env));
    let config_path = codex_home.join("config.toml");
    let exists = config_path.is_file();
    let mut provider = String::new();
    let mut model = String::new();
    let mut base_url = String::new();
    if let Ok(text) = std::fs::read_to_string(&config_path) {
        let mut section = String::new();
        for raw_line in text.lines() {
            let line = raw_line.split('#').next().unwrap_or_default().trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                section = line[1..line.len() - 1].trim().to_owned();
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim().trim_matches('"').trim_matches('\'');
            if section.is_empty() {
                if key == "model_provider" && provider.is_empty() {
                    provider = val.to_owned();
                } else if key == "model" && model.is_empty() {
                    model = val.to_owned();
                }
            } else if !provider.is_empty()
                && (section == format!("model_providers.{provider}")
                    || section == format!("model_providers.\"{provider}\""))
                && key == "base_url"
                && base_url.is_empty()
            {
                base_url = val.to_owned();
            }
        }
    }
    json!({
        "configPath": config_path.to_string_lossy(),
        "exists": exists,
        "provider": provider,
        "baseUrl": base_url,
        "model": model,
    })
}

/// The agents that can be started, but not those the user switched off.
fn agents(backend: &Backend, enabled_only: bool) -> Vec<Value> {
    let settings = backend.preferences.settings();
    let off = settings["disabledTuiAgents"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    catalogue()
        .iter()
        .filter(|agent| !(enabled_only && off.contains(&agent["id"])))
        .filter(|agent| {
            let id = agent["id"].as_str().unwrap_or_default();
            program_path(backend, id, None).is_some()
        })
        .map(|agent| agent["id"].clone())
        .collect()
}

fn check() -> Value {
    let has = |program: &str| programs::find(program).is_some();
    let signed_in = |program: &str| {
        has(program)
            && programs::command(program)
                .args(["auth", "status"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
    };
    let nobody = || json!({ "configured": false, "authenticated": false, "account": null });
    let mut azure = nobody();
    azure["baseUrl"] = Value::Null;
    azure["tokenConfigured"] = json!(false);
    let mut gitea = azure.clone();
    gitea["baseUrlFromEnv"] = json!(false);
    std::thread::scope(|scope| {
        let github = scope.spawn(|| signed_in("gh"));
        let gitlab = scope.spawn(|| signed_in("glab"));
        json!({
            "git": { "installed": has("git") },
            "gh": { "installed": has("gh"), "authenticated": github.join().unwrap_or(false) },
            "glab": { "installed": has("glab"), "authenticated": gitlab.join().unwrap_or(false) },
            "bitbucket": nobody(),
            "azureDevOps": azure,
            "gitea": gitea,
        })
    })
}

// ---- our own command ----

fn launcher(backend: &Backend) -> PathBuf {
    #[cfg(windows)]
    {
        wrappers::folder(&backend.data).join("gugugaga.cmd")
    }
    #[cfg(not(windows))]
    {
        wrappers::folder(&backend.data).join("gugugaga")
    }
}

#[cfg(not(windows))]
fn command_status(backend: &Backend) -> Value {
    let launcher = launcher(backend);
    let target = std::fs::read_link(COMMAND).ok();
    let state = match &target {
        Some(target) if *target == launcher => "installed",
        Some(_) => "stale",
        None if Path::new(COMMAND).exists() => "conflict",
        None => "not_installed",
    };
    let detail = match state {
        "installed" => format!("{COMMAND} starts GuguGaga's command."),
        "conflict" => format!("Another program is at {COMMAND}."),
        _ => format!("Register {COMMAND} to use GuguGaga from the terminal."),
    };
    json!({
        "platform": crate::platform::PLATFORM,
        "commandName": "gugugaga",
        "commandPath": COMMAND,
        "pathDirectory": "/usr/local/bin",
        "pathConfigured": true,
        "launcherPath": launcher,
        "installMethod": "symlink",
        "supported": true,
        "state": state,
        "currentTarget": target,
        "unsupportedReason": null,
        "detail": detail,
    })
}

/// Runs a shell line, and asks the user for their password when the folder belongs to root.
#[cfg(not(windows))]
fn as_owner(line: &str) -> Result<(), String> {
    let run = |program: &str, arguments: &[&str]| {
        let output = Command::new(program)
            .args(arguments)
            .stdin(Stdio::null())
            .output();
        let output = output.map_err(|error| error.to_string())?;
        if output.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
        }
    };
    if run("/bin/sh", &["-c", line]).is_ok() {
        return Ok(());
    }
    let script = format!(
        "do shell script {} with administrator privileges",
        json!(line)
    );
    run("/usr/bin/osascript", &["-e", &script])
}

#[cfg(not(windows))]
fn change_command(backend: &Backend, install: bool) -> Answer {
    if command_status(backend)["state"] == "conflict" {
        return Err(format!("Another program is at {COMMAND}. Remove it first."));
    }
    let line = if install {
        let launcher = launcher(backend).to_string_lossy().replace('\'', r"'\''");
        format!("mkdir -p /usr/local/bin && ln -sfn '{launcher}' {COMMAND}")
    } else {
        format!("rm -f {COMMAND}")
    };
    as_owner(&line)?;
    Ok(command_status(backend))
}

#[cfg(windows)]
fn read_user_path() -> String {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    };
    let subkey: Vec<u16> = "Environment\0".encode_utf16().collect();
    let value_name: Vec<u16> = "Path\0".encode_utf16().collect();
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: valid HKCU subkey query.
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_READ,
            &raw mut key,
        )
    } != 0
        || key.is_null()
    {
        return String::new();
    }
    let mut bytes = 0u32;
    // SAFETY: querying required buffer size for `Path`.
    let q = unsafe {
        RegQueryValueExW(
            key,
            value_name.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut bytes,
        )
    };
    let mut result = String::new();
    if q == 0 && bytes > 0 {
        let mut buf = vec![0u16; (bytes as usize).div_ceil(2)];
        // SAFETY: `buf` has enough space for `bytes`.
        let r = unsafe {
            RegQueryValueExW(
                key,
                value_name.as_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &raw mut bytes,
            )
        };
        if r == 0 {
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            result = String::from_utf16_lossy(&buf[..len]);
        }
    }
    // SAFETY: closing opened registry handle.
    unsafe {
        let _ = RegCloseKey(key);
    }
    result
}

#[cfg(windows)]
fn write_user_path(value: &str) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
        REG_EXPAND_SZ,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
    };
    let subkey: Vec<u16> = "Environment\0".encode_utf16().collect();
    let value_name: Vec<u16> = "Path\0".encode_utf16().collect();
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: opening user Environment registry key for writing.
    let open = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &raw mut key,
        )
    };
    if open != 0 || key.is_null() {
        return Err(format!("Cannot open HKCU\\Environment (error {open})"));
    }
    let wide: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide` is NUL-terminated UTF-16 and byte length matches `REG_EXPAND_SZ`.
    let set = unsafe {
        RegSetValueExW(
            key,
            value_name.as_ptr(),
            0,
            REG_EXPAND_SZ,
            wide.as_ptr().cast(),
            (wide.len() * 2) as u32,
        )
    };
    // SAFETY: closing registry handle.
    unsafe {
        let _ = RegCloseKey(key);
    }
    if set != 0 {
        return Err(format!(
            "Cannot update HKCU\\Environment\\Path (error {set})"
        ));
    }
    let env_name: Vec<u16> = "Environment\0".encode_utf16().collect();
    // SAFETY: broadcasting WM_SETTINGCHANGE to notify Explorer/new terminals.
    unsafe {
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            env_name.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            2000,
            std::ptr::null_mut(),
        );
    }
    Ok(())
}

#[cfg(windows)]
fn command_status(backend: &Backend) -> Value {
    let dir = wrappers::folder(&backend.data);
    let launcher = launcher(backend);
    let dir_str = dir.to_string_lossy().into_owned();
    let dir_norm = dir_str.trim_end_matches(['\\', '/']).to_lowercase();
    let user_path = read_user_path();
    let in_path = user_path.split(';').any(|part| {
        part.trim()
            .trim_end_matches(['\\', '/'])
            .eq_ignore_ascii_case(&dir_norm)
    });
    let state = if in_path && launcher.is_file() {
        "installed"
    } else {
        "not_installed"
    };
    let detail = if state == "installed" {
        format!("{} is on your user PATH.", launcher.display())
    } else {
        format!(
            "Add {} to your user PATH to use `gugugaga` from any terminal.",
            dir_str
        )
    };
    json!({
        "platform": crate::platform::PLATFORM,
        "commandName": "gugugaga",
        "commandPath": launcher,
        "pathDirectory": dir_str,
        "pathConfigured": in_path,
        "launcherPath": launcher,
        "installMethod": "path",
        "supported": true,
        "state": state,
        "currentTarget": if state == "installed" { json!(launcher) } else { Value::Null },
        "unsupportedReason": null,
        "detail": detail,
    })
}

#[cfg(windows)]
fn change_command(backend: &Backend, install: bool) -> Answer {
    let dir = wrappers::folder(&backend.data);
    let dir_str = dir.to_string_lossy().into_owned();
    let dir_norm = dir_str.trim_end_matches(['\\', '/']).to_lowercase();
    if install {
        let _ = wrappers::write(&backend.data);
    }
    let current = read_user_path();
    let mut parts: Vec<String> = current
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter(|s| {
            !s.trim_end_matches(['\\', '/'])
                .eq_ignore_ascii_case(&dir_norm)
        })
        .map(str::to_owned)
        .collect();
    if install {
        parts.push(dir_str);
    }
    write_user_path(&parts.join(";"))?;
    Ok(command_status(backend))
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let own = backend.clone();
    let enabled_only = call.arg(0)["enabledOnly"] == true;
    match call.channel.as_str() {
        "preflight:check" => Reply::later(|| Ok(check())),
        "preflight:detectAgents" => Reply::later(move || Ok(json!(agents(&own, enabled_only)))),
        "preflight:agentPaths" => Reply::later(move || Ok(agent_paths(&own))),
        "preflight:agentDiagnostics" => Reply::later(move || Ok(agent_diagnostics(&own))),
        "preflight:agentVersions" => Reply::later(move || Ok(agent_versions(&own, false))),
        "preflight:codexConfig" => Reply::later(move || Ok(codex_config_info(&own))),
        "preflight:refreshAgents" => Reply::later(move || {
            let read = programs::read_again();
            own.chats.models.clear_all();
            Ok(json!({
                "agents": agents(&own, enabled_only),
                "paths": agent_paths(&own),
                "diagnostics": agent_diagnostics(&own),
                "versions": agent_versions(&own, true),
                "codexConfig": codex_config_info(&own),
                "addedPathSegments": [],
                "shellHydrationOk": read,
                "pathSource": if read { "shell_hydrate" } else { "sync_seed_only" },
                "pathFailureReason": if read { "none" } else { "timeout" },
            }))
        }),
        "cli:getInstallStatus" => Reply::ok(command_status(backend)),
        "cli:install" => Reply::later(move || change_command(&own, true)),
        "cli:remove" => Reply::later(move || change_command(&own, false)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_catalogue_is_whole() {
        let all = super::catalogue();
        assert!(all.len() > 40);
        assert!(all
            .iter()
            .all(|it| it["commands"][0].is_string() && it["process"].is_string()));
        assert_eq!(super::agent_of("cursor-agent").as_deref(), Some("cursor"));
        assert_eq!(super::agent_of("vim"), None);
    }

    #[test]
    fn resolves_quoted_unquoted_and_tilde_command_overrides() {
        let root = std::env::temp_dir().join(format!(
            "gugugaga-installed-test-{}",
            super::super::new_id()
        ));
        let spaced = root.join("my tools");
        std::fs::create_dir_all(&spaced).unwrap();
        let ext = if cfg!(windows) { ".cmd" } else { "" };
        let bin = spaced.join(format!("custom-agent{ext}"));
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Non-executable file must be rejected on Unix.
            assert_eq!(
                super::resolve_command_token(&bin.to_string_lossy(), &root, &[]),
                None
            );
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        // Unquoted path containing spaces works directly (e.g. pasted or picked from dialog).
        assert_eq!(
            super::resolve_command_token(&bin.to_string_lossy(), &root, &[]),
            Some(bin.clone())
        );
        // Quoted path with extra args works.
        let quoted = format!("\"{}\" --flag", bin.display());
        assert_eq!(
            super::resolve_command_token(&quoted, &root, &[]),
            Some(bin.clone())
        );
        // Unquoted and quoted tilde paths (both `~/` and `~\`) resolve as direct file paths.
        assert_eq!(
            super::resolve_command_token(&format!("~/my tools/custom-agent{ext}"), &root, &[]),
            Some(bin.clone())
        );
        assert_eq!(
            super::resolve_command_token(&format!(r"~\my tools\custom-agent{ext}"), &root, &[]),
            Some(bin.clone())
        );
        assert_eq!(
            super::resolve_command_token(
                &format!("\"~/my tools/custom-agent{ext}\" --x"),
                &root,
                &[]
            ),
            Some(bin)
        );

        // Selecting a `.app` bundle on macOS resolves its embedded CLI binary automatically.
        let app_bundle = root.join("Antigravity.app");
        let app_cli = app_bundle.join(format!("Contents/Resources/app/bin/agy{ext}"));
        std::fs::create_dir_all(app_cli.parent().unwrap()).unwrap();
        std::fs::write(&app_cli, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&app_cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(
            super::resolve_command_token(
                &format!("\"{}\"", app_bundle.display()),
                &root,
                &["agy".into()]
            ),
            Some(app_cli)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stale_command_override_falls_back_to_auto_detected_binary() {
        let root = std::env::temp_dir().join(format!(
            "gugugaga-stale-override-{}",
            super::super::new_id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        // `resolve_command_token` must return None for a missing ChatGPT.app path.
        assert_eq!(
            super::resolve_command_token(
                "/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex-nonexistent",
                &root,
                &["codex".into()]
            ),
            None
        );
        assert_eq!(
            super::parse_version_string("codex-cli 0.180.0 (abc123)").as_deref(),
            Some("v0.180.0")
        );
        assert_eq!(
            super::parse_version_string("2.1.358 (Claude Code)").as_deref(),
            Some("v2.1.358")
        );
        assert_eq!(
            super::parse_version_string("agy v1.6.6-beta.1").as_deref(),
            Some("v1.6.6")
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
