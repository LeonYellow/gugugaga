//! Small commands that stand before the agents' own in the PATH of our terminals. They start the real
//! program with one more option, so it tells this app what it does. The user's own configuration of
//! an agent is never touched.

use serde_json::{json, Map, Value};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::document::write_whole;

/// Where terminals find them first.
pub fn folder(data: &Path) -> PathBuf {
    data.join("bin")
}

/// Leaves this folder out of PATH, so the next command of the same name is the real one.
#[cfg(unix)]
const REAL: &str = r#"own=${0%/*}
rest=
IFS=:
for folder in $PATH; do
	[ "$folder" = "$own" ] || rest=$rest:$folder
done
unset IFS
PATH=${rest#:}
export PATH
"#;

#[cfg(unix)]
const CLAUDE: &str = r#"case ${1-} in
	# A subcommand such as "claude mcp" holds no conversation.
	[a-z]*[!a-z-]* | -* | '' | [!a-z]*) ;;
	*) exec claude "$@" ;;
esac
for argument; do
	[ "$argument" != --settings ] || exec claude "$@"
done
[ -r "$settings" ] || exec claude "$@"
exec claude --settings "$settings" "$@"
"#;

/// A `notify` of the user's own is left to them.
#[cfg(unix)]
const CODEX: &str = r#"! grep -qs '^ *notify *=' "${CODEX_HOME:-$HOME/.codex}/config.toml" || exec codex "$@"
exec codex -c "notify=$notify" "$@"
"#;

#[cfg(unix)]
pub fn write(data: &Path) -> std::io::Result<()> {
    let app = std::env::current_exe()?.to_string_lossy().into_owned();
    let settings = data.join("agents/claude.json");
    write_changed(&settings, &claude_settings(&app).to_string())?;
    let notify = json!([app, crate::report::ARGUMENT, "codex"]).to_string();
    for (name, setup, body) in [
        (
            "claude",
            format!("settings={}\n", quoted(&settings.to_string_lossy())),
            CLAUDE,
        ),
        ("codex", format!("notify={}\n", quoted(&notify)), CODEX),
    ] {
        let note = "# GuguGaga starts the real command with this, to hear what the agent does.\n";
        let file = folder(data).join(name);
        write_changed(&file, &format!("#!/bin/sh\n{note}{REAL}{setup}{body}"))?;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))?;
    }
    let command = folder(data).join("gugugaga");
    let start = format!(
        "#!/bin/sh\nexec {} {} \"$@\"\n",
        quoted(&app),
        crate::cli::ARGUMENT
    );
    write_changed(&command, &start)?;
    std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o755))
}

#[cfg(windows)]
pub fn write(data: &Path) -> std::io::Result<()> {
    let app = std::env::current_exe()?.to_string_lossy().into_owned();
    let settings = data.join("agents").join("claude.json");
    write_changed(&settings, &claude_settings(&app).to_string())?;
    let notify = json!([app, crate::report::ARGUMENT, "codex"]).to_string();
    let bin = folder(data);
    let bin_str = bin.to_string_lossy().into_owned();

    // Strip our wrapper dir from PATH before calling the real CLI to avoid recursion.
    let claude_cmd = format!(
        "@echo off\r\nsetlocal\r\nset \"PATH=%PATH:{bin_str};=%\"\r\nset \"PATH=%PATH:;{bin_str}=%\"\r\nset \"GUGUGAGA_SETTINGS={}\"\r\nif exist \"%GUGUGAGA_SETTINGS%\" (\r\n  claude --settings \"%GUGUGAGA_SETTINGS%\" %*\r\n) else (\r\n  claude %*\r\n)\r\n",
        settings.to_string_lossy()
    );
    write_changed(&bin.join("claude.cmd"), &claude_cmd)?;

    let codex_cmd = format!(
        "@echo off\r\nsetlocal\r\nset \"PATH=%PATH:{bin_str};=%\"\r\nset \"PATH=%PATH:;{bin_str}=%\"\r\ncodex -c \"notify={}\" %*\r\n",
        notify.replace('"', "\"\"")
    );
    write_changed(&bin.join("codex.cmd"), &codex_cmd)?;

    let gugugaga_cmd = format!("@echo off\r\n\"{app}\" {} %*\r\n", crate::cli::ARGUMENT);
    write_changed(&bin.join("gugugaga.cmd"), &gugugaga_cmd)
}

fn write_changed(file: &Path, content: &str) -> std::io::Result<()> {
    if std::fs::read_to_string(file).is_ok_and(|it| it == content) {
        return Ok(());
    }
    write_whole(file, content.as_bytes())
}

#[cfg(unix)]
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn claude_settings(app: &str) -> Value {
    const EVENTS: [&str; 14] = [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PermissionRequest",
        "PostToolUse",
        "PostToolUseFailure",
        "Elicitation",
        "ElicitationResult",
        "SubagentStart",
        "SubagentStop",
        "PostCompact",
        "Stop",
        "StopFailure",
        "SessionEnd",
    ];
    #[cfg(unix)]
    let command = {
        let app = quoted(app);
        // An app that was moved or deleted must not get in Claude's way.
        format!("[ ! -x {app} ] || {app} {} claude", crate::report::ARGUMENT)
    };
    #[cfg(windows)]
    let command = format!(
        "if exist \"{app}\" \"{app}\" {} claude",
        crate::report::ARGUMENT
    );
    let hook = json!([{ "hooks": [{ "type": "command", "command": command, "timeout": 5 }] }]);
    let hooks: Map<String, Value> = EVENTS
        .into_iter()
        .map(|event| (event.to_owned(), hook.clone()))
        .collect();
    json!({ "hooks": hooks })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Starts a wrapper with a stand-in for the real program, which prints how it was called.
    #[cfg(unix)]
    #[test]
    fn start_the_real_program() {
        use std::process::Command;
        let data = std::env::temp_dir().join(format!("gugugaga-test-{}", super::super::new_id()));
        write(&data).unwrap();
        let real = data.join("real");
        for name in ["claude", "codex"] {
            let file = real.join(name);
            write_whole(&file, b"#!/bin/sh\nprintf '%s|' \"$@\"\n").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let run = |name: &str, arguments: &[&str]| {
            let path = format!(
                "{}:{}:/usr/bin:/bin",
                folder(&data).display(),
                real.display()
            );
            let output = Command::new(folder(&data).join(name))
                .args(arguments)
                .env("PATH", path)
                .env("HOME", &data)
                .env_remove("CODEX_HOME")
                .output()
                .unwrap();
            String::from_utf8(output.stdout).unwrap()
        };
        let settings = data.join("agents/claude.json").display().to_string();
        assert_eq!(run("claude", &[]), format!("--settings|{settings}|"));
        assert_eq!(
            run("claude", &["--resume", "x"]),
            format!("--settings|{settings}|--resume|x|")
        );
        assert_eq!(
            run("claude", &["fix it"]),
            format!("--settings|{settings}|fix it|")
        );
        assert_eq!(run("claude", &["mcp", "list"]), "mcp|list|");
        assert_eq!(run("claude", &["--settings", "a"]), "--settings|a|");
        assert!(run("codex", &["hi"]).starts_with("-c|notify=[\"/"));
        write_whole(&data.join(".codex/config.toml"), b"notify = [\"x\"]\n").unwrap();
        assert_eq!(run("codex", &["hi"]), "hi|");
        std::fs::remove_dir_all(data).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn writes_windows_wrappers() {
        let data = std::env::temp_dir().join(format!("gugugaga-test-{}", super::super::new_id()));
        write(&data).unwrap();
        assert!(folder(&data).join("claude.cmd").is_file());
        assert!(folder(&data).join("codex.cmd").is_file());
        assert!(folder(&data).join("gugugaga.cmd").is_file());
        assert!(data.join("agents").join("claude.json").is_file());
        std::fs::remove_dir_all(data).unwrap();
    }
}
