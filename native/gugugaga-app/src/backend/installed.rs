//! What is installed on this computer: agents, git and the hosting services' commands, and whether
//! our own `gugugaga` command is.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::chat::driver::Own;
use super::projects::{expand, split_shell_words};
use super::{programs, wrappers, Answer, Backend, Call, Reply};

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
pub fn own(backend: &Backend, agent: &str) -> Own {
    let settings = backend.preferences.settings();
    let raw = settings["agentCmdOverrides"][agent]
        .as_str()
        .unwrap_or_default()
        .trim();
    let expected = expected_commands(agent);
    // Accept an unquoted file path that contains spaces (e.g. `C:\Program Files\...\agy.exe`)
    // before splitting shell words so pasted/browsed paths always work.
    let command = if !raw.is_empty()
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
    let env = settings["agentDefaultEnv"][agent].as_object().cloned();
    Own {
        command,
        env: env.unwrap_or_default(),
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

/// Resolves the actual executable path for `agent`, respecting `agentCmdOverrides` first and
/// falling back to the command aliases in `agents.json` (or `fallback_cmd` if given).
pub fn program_path(backend: &Backend, agent: &str, fallback_cmd: Option<&str>) -> Option<PathBuf> {
    let settings = backend.preferences.settings();
    let expected = expected_commands(agent);
    if let Some(custom) = settings["agentCmdOverrides"][agent]
        .as_str()
        .filter(|s| !s.trim().is_empty())
    {
        return resolve_command_token(custom, &backend.home, &expected);
    }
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
            .all(|it| resolve_command_token(it, &backend.home, &[]).is_some());
        if !reqs_ok {
            return None;
        }
        if let Some(found) = names(&entry["commands"])
            .iter()
            .find_map(|it| resolve_command_token(it, &backend.home, &expected))
        {
            return Some(found);
        }
    }
    fallback_cmd.and_then(|cmd| resolve_command_token(cmd, &backend.home, &expected))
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
        "preflight:refreshAgents" => Reply::later(move || {
            let read = programs::read_again();
            own.chats.models.clear_all();
            own.chats.publish_availability(&own);
            Ok(json!({
                "agents": agents(&own, enabled_only),
                "paths": agent_paths(&own),
                "addedPathSegments": [],
                "shellHydrationOk": read,
                "pathSource": if read { "shell_hydrate" } else { "sync_seed_only" },
                "pathFailureReason": if read { "none" } else { "timeout" },
            }))
        }),
        "preflight:detectRemoteAgents" => Reply::ok(json!([])),
        "preflight:zcodeInteractiveCapability" => Reply::ok(Value::Null),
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
}
