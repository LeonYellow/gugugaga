//! The `gugugaga` command: how agents and the user's scripts reach the running app.
//!
//! `commands.rs` lists what there is. A command's flags become the parameters of a method the app
//! answers on its socket, and `print.rs` shows the result.

mod commands;
mod guides;
mod print;

use serde_json::{json, Map, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;

use crate::platform::{default_data_dir, home_dir, LocalStream};
use crate::report;
use crate::terminals::link::socket_in;
use commands::Command;

/// The app was started as its command.
pub const ARGUMENT: &str = "--cli";

/// Runs a command and returns the program's exit code.
pub fn run(arguments: Vec<String>) -> i32 {
    let json = arguments.iter().any(|it| it == "--json");
    let words: Vec<&str> = arguments
        .iter()
        .map(String::as_str)
        .take_while(|it| !it.starts_with('-'))
        .collect();
    let wants_help =
        arguments.iter().any(|it| it == "--help" || it == "-h") || words.first() == Some(&"help");
    if arguments.iter().any(|it| it == "--version") {
        println!("{}", crate::backend::VERSION);
        return 0;
    }
    if words.is_empty() || wants_help {
        let words = words.strip_prefix(&["help"]).unwrap_or(&words);
        print!("{}", commands::help(words));
        return 0;
    }
    if words[0] == "skills" {
        return guides::run(&words[1..], &arguments);
    }
    let answer = perform(&arguments);
    match answer {
        Ok((command, result)) => {
            if json {
                println!("{}", json!({ "ok": true, "result": result }));
            } else {
                println!("{}", print::show(command, &result));
            }
            0
        }
        Err(message) => {
            // Messages begin with their code, as in `browser_no_tab: …`.
            let code = message
                .split_once(": ")
                .map(|it| it.0)
                .filter(|it| !it.contains(' '))
                .unwrap_or("failed");
            if json {
                println!(
                    "{}",
                    json!({ "ok": false, "error": { "code": code, "message": message } })
                );
            } else {
                eprintln!("{message}");
            }
            1
        }
    }
}

fn perform(arguments: &[String]) -> Result<(&'static Command, Value), String> {
    let (command, rest) = commands::find(arguments)?;
    let mut params = read_flags(command, rest)?;
    place(command, &mut params);
    if command.path == "open" {
        let own = std::env::current_exe().unwrap_or_default();
        #[cfg(target_os = "macos")]
        {
            let app = own
                .ancestors()
                .find(|it| it.extension().is_some_and(|it| it == "app"));
            let app = app.ok_or("This is not an installed GuguGaga")?;
            let opened = std::process::Command::new("/usr/bin/open")
                .arg(app)
                .status();
            return match opened {
                Ok(status) if status.success() => Ok((command, json!({ "opened": true }))),
                _ => Err("GuguGaga could not be opened".into()),
            };
        }
        #[cfg(not(target_os = "macos"))]
        {
            let opened = std::process::Command::new(&own).spawn();
            return match opened {
                Ok(_) => Ok((command, json!({ "opened": true }))),
                _ => Err("GuguGaga could not be opened".into()),
            };
        }
    }
    Ok((command, ask(command.method, &params)?))
}

/// The value after a flag, for whatever the command declares it to be.
fn read_flags(command: &Command, rest: &[String]) -> Result<Value, String> {
    let mut params = Map::new();
    let mut rest = rest.iter();
    let mut free = Vec::new();
    while let Some(word) = rest.next() {
        let Some(name) = word.strip_prefix("--") else {
            free.push(word.clone());
            continue;
        };
        let (name, given) = name
            .split_once('=')
            .map_or((name, None), |it| (it.0, Some(it.1.to_owned())));
        if name == "json" {
            continue;
        }
        // Long or secret text comes from a file or a pipe instead of the command line.
        let (name, source) = match (name.strip_suffix("-file"), name.strip_suffix("-stdin")) {
            (Some(name), _) if command.flag(name).is_some() => (name, "file"),
            (_, Some(name)) if command.flag(name).is_some() => (name, "stdin"),
            _ => (name, ""),
        };
        let kind = command.flag(name).ok_or_else(|| {
            format!(
                "unknown_flag: `gugugaga {}` has no --{name}. It takes: {}",
                command.path, command.flags
            )
        })?;
        let mut value = |what: &str| {
            let next = given.clone().or_else(|| rest.next().cloned());
            next.ok_or_else(|| format!("missing_value: --{name} needs {what}"))
        };
        let value = match (source, kind) {
            ("file", _) => {
                let path = value("a file")?;
                json!(std::fs::read_to_string(&path).map_err(|error| format!("{path}: {error}"))?)
            }
            ("stdin", _) => {
                let mut text = String::new();
                std::io::stdin()
                    .read_to_string(&mut text)
                    .map_err(|error| error.to_string())?;
                json!(text.trim_end_matches(&['\r', '\n'][..]))
            }
            (_, "") => json!(true),
            _ => typed(name, kind, &value("a value")?)?,
        };
        params.insert(camel(name), value);
    }
    // Commands about one thing take it without a flag, too.
    for (name, text) in command.free.iter().zip(&free) {
        if !params.contains_key(&camel(name)) {
            params.insert(
                camel(name),
                typed(name, command.flag(name).unwrap_or(""), text)?,
            );
        }
    }
    if let Some(extra) = free.get(command.free.len()) {
        return Err(format!(
            "unknown_argument: `gugugaga {}` does not take {extra}",
            command.path
        ));
    }
    Ok(Value::Object(params))
}

fn typed(name: &str, kind: &str, text: &str) -> Result<Value, String> {
    let here = || std::env::current_dir().unwrap_or_default();
    Ok(match kind {
        "n" => match (text.parse::<i64>(), text.parse::<f64>()) {
            (Ok(whole), _) => json!(whole),
            (_, Ok(number)) => json!(number),
            _ => {
                return Err(format!(
                    "invalid_value: --{name} needs a number, not {text}"
                ))
            }
        },
        "path" => json!(here().join(text)),
        "paths" => json!(text
            .split(',')
            .map(|it| here().join(it.trim()))
            .collect::<Vec<PathBuf>>()),
        _ => json!(text),
    })
}

fn camel(name: &str) -> String {
    let mut parts = name.split('-');
    let mut camel = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let mut letters = part.chars();
        camel.extend(letters.next().map(|it| it.to_ascii_uppercase()));
        camel.push_str(letters.as_str());
    }
    camel
}

/// Fills in the workspace and the terminal the command is run from.
fn place(command: &Command, params: &mut Value) {
    let own = std::env::var("GUGUGAGA_WORKTREE_ID")
        .ok()
        .filter(|it| !it.is_empty());
    let here = own.map_or_else(
        || {
            format!(
                "path:{}",
                std::env::current_dir().unwrap_or_default().display()
            )
        },
        |id| format!("id:{id}"),
    );
    let named = params["worktree"].as_str();
    if matches!(named, Some("active" | "current" | "here")) || named.is_none() && command.is_local()
    {
        params["worktree"] = json!(here);
    }
    if matches!(command.method, "agent.launch" | "chat.create" | "chat.fork")
        && params["report"] == true
    {
        params["reportTo"] = json!(caller());
    }
    if matches!(command.method, "agent.send" | "chat.send" | "chat.create")
        && params.get("fromChat").is_none()
    {
        if let Ok(chat) = std::env::var("GUGUGAGA_CHAT_ID") {
            if !chat.trim().is_empty() {
                params["fromChat"] = json!(chat);
            }
        }
    }
}

/// The agent that runs this command, by the name others can reach it under.
fn caller() -> Option<String> {
    let chat = std::env::var("GUGUGAGA_CHAT_ID")
        .ok()
        .filter(|it| !it.is_empty());
    chat.or_else(|| {
        let pane = std::env::var(report::PANE).ok()?;
        pane.rsplit_once(':')
            .map(|(_, leaf)| format!("term_{leaf}"))
    })
}

fn socket() -> PathBuf {
    if let Some(socket) = std::env::var_os(report::SOCKET) {
        return socket.into();
    }
    if let Some(data) = std::env::var_os("GUGUGAGA_DEV_USER_DATA_PATH") {
        return socket_in(data.as_ref(), "app.sock");
    }
    socket_in(&default_data_dir(&home_dir()), "app.sock")
}

fn ask(method: &str, params: &Value) -> Result<Value, String> {
    let gone = |_| {
        "runtime_unavailable: GuguGaga is not running. Start it with `gugugaga open`.".to_owned()
    };
    let mut stream = LocalStream::connect(socket()).map_err(gone)?;
    let message = json!({ "op": "call", "method": method, "params": params });
    writeln!(stream, "{message}").map_err(gone)?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).map_err(gone)?;
    let answer: Value =
        serde_json::from_str(&line).map_err(|_| "GuguGaga ended before it answered".to_owned())?;
    if answer["ok"] == true {
        Ok(answer["result"].clone())
    } else {
        Err(answer["error"]
            .as_str()
            .unwrap_or("The command failed")
            .to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &str) -> Result<(&'static str, Value), String> {
        let words: Vec<String> = line.split(' ').map(Into::into).collect();
        let (command, rest) = commands::find(&words)?;
        Ok((command.method, read_flags(command, rest)?))
    }

    #[test]
    fn turns_flags_into_parameters() {
        let (method, params) =
            read("terminal wait --terminal term_1 --for exit --timeout-ms 500 --json").unwrap();
        assert_eq!(method, "terminal.wait");
        assert_eq!(
            params,
            json!({ "terminal": "term_1", "for": "exit", "timeoutMs": 500 })
        );
        assert_eq!(
            read("terminal send --terminal term_1 --text hi --enter").unwrap(),
            (
                "terminal.send",
                json!({ "terminal": "term_1", "text": "hi", "enter": true })
            )
        );
        assert_eq!(
            read("worktree create feat --base-branch main").unwrap().1,
            json!({ "name": "feat", "baseBranch": "main" })
        );
        assert!(read("terminal send --nope")
            .unwrap_err()
            .starts_with("unknown_flag"));
        assert!(read("worktree create feat extra")
            .unwrap_err()
            .starts_with("unknown_argument"));
        assert!(read("terminal fly")
            .unwrap_err()
            .starts_with("unknown_command"));
        assert_eq!(
            read("chat read chat_123 --limit 20").unwrap(),
            ("chat.read", json!({ "id": "chat_123", "limit": 20 }))
        );
        assert_eq!(
            read("chat fork chat_123 --new-worktree exp-1 --carry-changes").unwrap(),
            (
                "chat.fork",
                json!({ "id": "chat_123", "newWorktree": "exp-1", "carryChanges": true })
            )
        );
    }
}
