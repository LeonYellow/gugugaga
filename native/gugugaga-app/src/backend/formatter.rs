//! Formats the text of a file with the program its project names, which reads the text and prints it
//! anew. The file itself is not touched.

use ignore::overrides::OverrideBuilder;
use serde_json::{json, Value};
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use super::finish::{self, Ended};
use super::projects::{expand, split_shell_words};
use super::{programs, Backend, Call, Reply};

const PATIENCE: Duration = Duration::from_secs(10);
/// Whoever prints as much does more than to format, and what is cut off must not be saved.
const MOST: usize = 10 << 20;
/// The files it is for, unless the project says so.
pub const USUAL: &str = "**/*.{ts,tsx,js,jsx,json,css,scss,html,md,yaml,yml}";

/// Whether the formatter is for a file, by its path within the workspace.
fn is_for(include: &[String], inside: &str) -> Result<bool, String> {
    let mut all = OverrideBuilder::new("");
    for glob in include {
        all.add(glob).map_err(|error| error.to_string())?;
    }
    let all = all.build().map_err(|error| error.to_string())?;
    Ok(all.matched(inside, false).is_whitelist())
}

/// The program and what it is told. Paths are filled in last, so nothing in them counts as more.
fn words(command: &str, file: &str, inside: &str) -> Result<Vec<String>, String> {
    let words = split_shell_words(command);
    if words.is_empty() {
        return Err("The formatter has no name".into());
    }
    if words.iter().any(|it| it == "--write" || it == "-w") {
        return Err("The formatter has to print the text: leave out --write and -w".into());
    }
    let fill = |it: &String| {
        it.replace("${relativeFile}", inside)
            .replace("${file}", file)
    };
    Ok(words.iter().map(fill).collect())
}

fn format(
    _host: Option<&str>,
    folder: &str,
    words: &[String],
    text: &str,
) -> Result<String, String> {
    let mut program = programs::command(&words[0]);
    program
        .args(&words[1..])
        .current_dir(folder)
        .process_group(0);
    let pipes = program.stdin(Stdio::piped()).stdout(Stdio::piped());
    let child = pipes.stderr(Stdio::piped()).spawn();
    let mut child = child.map_err(|error| format!("{}: {error}", words[0]))?;
    if let Some(mut stdin) = child.stdin.take() {
        let text = text.to_owned();
        // It may begin to print before it has read everything.
        std::thread::spawn(move || stdin.write_all(text.as_bytes()));
    }
    let began = Instant::now();
    let late = |_: &Ended| began.elapsed() > PATIENCE;
    let ended = finish::wait(child, MOST, late);
    let ended = ended.map_err(|error| error.to_string())?;
    let Some(status) = ended.status else {
        let seconds = PATIENCE.as_secs();
        return Err(format!("The formatter took longer than {seconds} seconds"));
    };
    if !status.success() {
        let said = String::from_utf8_lossy(&ended.stderr);
        let said: String = said.trim().chars().take(600).collect();
        let ended = || format!("The formatter failed ({status})");
        return Err(Some(said).filter(|it| !it.is_empty()).unwrap_or_else(ended));
    }
    if ended.stdout.len() >= MOST {
        return Err("The formatter printed too much".into());
    }
    let printed = String::from_utf8(ended.stdout);
    let printed = printed.map_err(|_| "The formatter did not print UTF-8")?;
    if printed.trim().is_empty() && !text.trim().is_empty() {
        return Err("The formatter printed nothing".into());
    }
    Ok(printed.to_owned())
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    if call.channel != "fs:formatText" {
        return None;
    }
    let args = call.arg(0).clone();
    let project = args["repoId"].as_str().unwrap_or_default();
    let formatter = backend.projects.repo(project).unwrap_or_default()["editorFormatter"].clone();
    let home = backend.home.clone();
    Reply::later(move || {
        let text = |name: &str| args[name].as_str().unwrap_or_default();
        let (folder, file) = (text("worktreePath"), text("filePath"));
        let command = formatter["command"].as_str().unwrap_or_default().trim();
        let include = formatter["include"].as_array().into_iter().flatten();
        let include = include.filter_map(|it| it.as_str().map(ToOwned::to_owned));
        let mut include: Vec<String> = include.collect();
        if include.is_empty() {
            include.push(USUAL.into());
        }
        let inside = Path::new(file).strip_prefix(folder).ok();
        let Some(inside) = inside.and_then(Path::to_str) else {
            return Ok(Value::Null);
        };
        if command.is_empty() || !is_for(&include, inside)? {
            return Ok(Value::Null);
        }
        let mut words = words(command, file, inside)?;
        let host = args["connectionId"].as_str().filter(|it| !it.is_empty());
        if host.is_none() && words[0].contains('/') {
            // It is one of the workspace, or a whole path.
            let program = Path::new(folder).join(expand(&words[0], &home));
            words[0] = program.to_string_lossy().into_owned();
        }
        let text = format(host, folder, &words, text("content"))?;
        Ok(json!({ "content": text }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_only_for_the_files_named() {
        let usual = [USUAL.to_owned()];
        assert!(is_for(&usual, "src/a.tsx").unwrap() && is_for(&usual, "b.json").unwrap());
        assert!(!is_for(&usual, "src/a.rs").unwrap());
        let own = ["src/**/*.rs".to_owned(), "!src/made/**".to_owned()];
        assert!(is_for(&own, "src/a/b.rs").unwrap());
        assert!(!is_for(&own, "tests/b.rs").unwrap() && !is_for(&own, "src/made/b.rs").unwrap());
    }

    #[test]
    fn paths_stay_single_words() {
        let words = |command| words(command, "/w/a b/$(x).ts", "a b/$(x).ts");
        let filled = words(r#"fmt --name "${relativeFile}" ${file}"#).unwrap();
        assert_eq!(filled, ["fmt", "--name", "a b/$(x).ts", "/w/a b/$(x).ts"]);
        assert!(words("prettier --write ${file}").is_err());
    }

    #[test]
    fn takes_only_a_whole_text() {
        let run = |line: &str| {
            let words = ["/bin/sh", "-c", line].map(ToOwned::to_owned);
            format(None, "/tmp", &words, "b\na\n")
        };
        assert_eq!(run("sort").as_deref(), Ok("a\nb\n"));
        assert!(run("cat >/dev/null").is_err());
        assert_eq!(run("echo half; echo no >&2; exit 3"), Err("no".into()));
        assert!(run("yes | head -c 11000000").is_err());
    }
}
