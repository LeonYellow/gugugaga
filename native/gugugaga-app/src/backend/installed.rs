//! What is installed on this computer: agents, git and the hosting services' commands, and whether
//! our own `gugugaga` command is.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::chat::driver::Own;
use super::projects::{expand, split_shell_words};
use super::{programs, wrappers, Answer, Backend, Call, Reply};

/// Where a shell finds our command. macOS has it in every PATH.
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

/// How the user wants an agent's program to be run.
pub fn own(backend: &Backend, agent: &str) -> Own {
    let settings = backend.preferences.settings();
    let command = settings["agentCmdOverrides"][agent].as_str();
    let mut command = split_shell_words(command.unwrap_or_default());
    if let Some(program) = command.first_mut().filter(|it| it.contains('/')) {
        let whole = expand(program, &backend.home);
        *program = whole.to_string_lossy().into_owned();
    }
    let env = settings["agentDefaultEnv"][agent].as_object().cloned();
    Own {
        command,
        env: env.unwrap_or_default(),
    }
}

/// The agents that can be started, but not those the user switched off.
fn agents(backend: &Backend, enabled_only: bool) -> Vec<Value> {
    let settings = backend.preferences.settings();
    let off = settings["disabledTuiAgents"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let own = &settings["agentCmdOverrides"];
    let is_there = |command: &str| {
        let program = command.split_whitespace().next().unwrap_or_default();
        if program.contains('/') {
            expand(program, &backend.home).exists()
        } else {
            programs::find(program).is_some()
        }
    };
    let names = |list: &Value| -> Vec<String> {
        let list = list.as_array().into_iter().flatten();
        list.filter_map(|it| it.as_str().map(Into::into)).collect()
    };
    catalogue()
        .iter()
        .filter(|agent| !(enabled_only && off.contains(&agent["id"])))
        .filter(|agent| {
            let id = agent["id"].as_str().unwrap_or_default();
            if own[id].as_str().is_some_and(is_there) {
                return true;
            }
            names(&agent["commands"]).iter().any(|it| is_there(it))
                && names(&agent["requires"]).iter().all(|it| is_there(it))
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
    wrappers::folder(&backend.data).join("gugugaga")
}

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
        "platform": "darwin",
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

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let own = backend.clone();
    let enabled_only = call.arg(0)["enabledOnly"] == true;
    match call.channel.as_str() {
        "preflight:check" => Reply::later(|| Ok(check())),
        "preflight:detectAgents" => Reply::later(move || Ok(json!(agents(&own, enabled_only)))),
        "preflight:refreshAgents" => Reply::later(move || {
            let read = programs::read_again();
            own.chats.models.clear_all();
            own.chats.publish_availability(&own);
            Ok(json!({
                "agents": agents(&own, enabled_only),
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
}
