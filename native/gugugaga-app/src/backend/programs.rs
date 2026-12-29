//! Runs other programs the way the user's own shell would find them.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::finish::{self, Ended};
use crate::host::lock;

const SHELL_TIMEOUT: Duration = Duration::from_secs(6);
const MARK: &str = "__GUGUGAGA_ENV__";

type Environment = Arc<HashMap<String, String>>;

static ENVIRONMENT: Mutex<Option<Environment>> = Mutex::new(None);

/// The environment a login shell has. An app opened from the Dock starts with next to none of it.
pub fn environment() -> Environment {
    let mut known = lock(&ENVIRONMENT);
    Arc::clone(known.get_or_insert_with(|| Arc::new(read().0)))
}

/// Asks the shell again, after the user installed something. False when it did not answer.
pub fn read_again() -> bool {
    let (environment, answered) = read();
    if answered {
        *lock(&ENVIRONMENT) = Some(Arc::new(environment));
    }
    answered
}

fn read() -> (HashMap<String, String>, bool) {
    let mut all: HashMap<String, String> = std::env::vars()
        // What this app was started with is its own business.
        .filter(|(name, _)| !name.starts_with("GUGUGAGA_"))
        .collect();
    let shell = login_shell();
    let answered = shell.is_some();
    match shell {
        Some(shell) => all.extend(shell),
        None => {
            let path = all.entry("PATH".into()).or_default();
            for folder in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
                if !path.split(':').any(|it| it == folder) {
                    path.push(':');
                    path.push_str(folder);
                }
            }
        }
    }
    (all, answered)
}

pub fn shell() -> String {
    std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into())
}

fn login_shell() -> Option<HashMap<String, String>> {
    let child = Command::new(shell())
        .args([
            "-ilc",
            &format!("printf {MARK}; /usr/bin/env -0; printf {MARK}"),
        ])
        .env("GUGUGAGA_READING_ENVIRONMENT", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let started = Instant::now();
    // A start-up file that waits for something must not keep the app waiting too.
    let late = |_: &Ended| started.elapsed() > SHELL_TIMEOUT;
    let ended = finish::wait(child, usize::MAX, late).ok()?;
    ended.status?;
    let text = String::from_utf8_lossy(&ended.stdout);
    let inside = text.split(MARK).nth(1)?;
    let found: HashMap<String, String> = inside
        .split('\0')
        .filter_map(|entry| entry.split_once('='))
        .filter(|(name, _)| {
            !matches!(
                *name,
                "_" | "PWD" | "OLDPWD" | "SHLVL" | "GUGUGAGA_READING_ENVIRONMENT"
            )
        })
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    found.contains_key("PATH").then_some(found)
}

/// Where the user's shell would find `program`.
pub fn find(program: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let runs = |file: &Path| {
        file.metadata()
            .is_ok_and(|it| it.is_file() && it.permissions().mode() & 0o111 != 0)
    };
    environment()
        .get("PATH")?
        .split(':')
        .map(|folder| Path::new(folder).join(program))
        .find(|file| runs(file))
}

pub fn command(program: &str) -> Command {
    let mut command = Command::new(find(program).unwrap_or_else(|| program.into()));
    command
        .env_clear()
        .envs(environment().iter())
        .stdin(Stdio::null());
    command
}

// ---- git ----

#[derive(Debug)]
pub struct GitError {
    pub code: Option<i32>,
    pub message: String,
    /// What it printed besides.
    pub printed: String,
}

impl From<GitError> for String {
    fn from(error: GitError) -> Self {
        error.message
    }
}

/// Commands that change nothing, whatever follows them.
const READS: [&str; 21] = [
    "blame",
    "cat-file",
    "check-attr",
    "check-ignore",
    "check-ref-format",
    "cherry",
    "describe",
    "diff",
    "diff-tree",
    "for-each-ref",
    "log",
    "ls-files",
    "ls-tree",
    "merge-base",
    "merge-tree",
    "name-rev",
    "rev-list",
    "rev-parse",
    "show",
    "show-ref",
    "status",
];
/// Commands that talk to a server.
const NETWORK: [&str; 5] = ["clone", "fetch", "ls-remote", "pull", "push"];
/// How long one that only reads may take. A disk that is gone would keep it for good.
const READING: Duration = Duration::from_secs(120);
/// A server that sends nothing for two minutes is gone. git keeps slow ones talking by itself.
const SILENCE: [(&str, &str); 2] = [
    ("GIT_HTTP_LOW_SPEED_LIMIT", "1"),
    ("GIT_HTTP_LOW_SPEED_TIME", "120"),
];
/// The same for ssh, which would not notice for hours.
const SSH: &str = "ssh -o ConnectTimeout=20 -o ServerAliveInterval=15 -o ServerAliveCountMax=4";

/// The command and what follows it, without the settings before it.
fn words<S: AsRef<OsStr>>(args: &[S]) -> Vec<String> {
    let mut words = args.iter().map(|it| it.as_ref().to_string_lossy());
    let mut found = Vec::new();
    while let Some(word) = words.next() {
        if matches!(&*word, "-c" | "-C") {
            words.next();
        } else if !word.starts_with('-') {
            found.push(word.into_owned());
            break;
        }
    }
    found.extend(words.map(std::borrow::Cow::into_owned));
    found
}

fn only_reads(words: &[String]) -> bool {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words[..] {
        ["worktree", "list", ..] | ["remote"] | ["remote", "-v" | "get-url", ..] => true,
        ["config", "--get" | "--get-all" | "--get-regexp" | "--list", ..] => true,
        ["symbolic-ref", ref rest @ ..] => {
            let changes = |it: &&str| matches!(*it, "-d" | "--delete" | "-m");
            // A second name would be what the first one is set to.
            !rest.iter().any(changes) && rest.iter().filter(|it| !it.starts_with('-')).count() < 2
        }
        [command, ..] => READS.contains(&command),
        [] => false,
    }
}

/// Whether the user says themselves how git reaches servers over ssh.
fn has_own_ssh(folder: &Path) -> bool {
    let environment = environment();
    let named = ["GIT_SSH_COMMAND", "GIT_SSH"];
    named.iter().any(|it| environment.contains_key(*it))
        || git(folder, ["config", "--get", "core.sshCommand"]).is_ok()
}

/// git in a folder, which may be on another computer. Nobody is there to answer a prompt, and messages
/// are read by us.
pub fn git_command<S: AsRef<OsStr>>(
    folder: &Path,
    args: impl IntoIterator<Item = S>,
    reads: bool,
) -> Command {
    let args: Vec<S> = args.into_iter().collect();
    let mut settings = vec![
        ("GIT_TERMINAL_PROMPT", "0"),
        ("LC_ALL", "C.UTF-8"),
        ("LANGUAGE", "en"),
    ];
    if reads {
        // Without the index lock it never gets in the way of the user's own git.
        settings.push(("GIT_OPTIONAL_LOCKS", "0"));
    }
    let mut git = command("git");
    let own = environment();
    let silence = SILENCE.iter().filter(|it| !own.contains_key(it.0));
    git.current_dir(folder)
        .envs(settings)
        .envs(silence.copied());
    let talks = words(&args)
        .first()
        .is_some_and(|it| NETWORK.contains(&it.as_str()));
    if talks && !has_own_ssh(folder) {
        git.env("GIT_SSH_COMMAND", SSH);
    }
    git.args(args);
    git
}

/// Runs git to its end, or to the end of its time when it only reads.
fn run<S: AsRef<OsStr>>(
    folder: &Path,
    args: impl IntoIterator<Item = S>,
    reads: bool,
    input: Option<&[u8]>,
) -> Result<Vec<u8>, GitError> {
    let args: Vec<S> = args.into_iter().collect();
    let limited = reads || only_reads(&words(&args));
    let failed = |error: std::io::Error| GitError {
        code: None,
        message: format!("git could not be started: {error}"),
        printed: String::new(),
    };
    let mut git = git_command(folder, &args, reads);
    if input.is_some() {
        git.stdin(Stdio::piped());
    }
    git.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = git.spawn().map_err(failed)?;
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        use std::io::Write;
        let input = input.to_owned();
        std::thread::spawn(move || stdin.write_all(&input));
    }
    let began = Instant::now();
    let late = |_: &Ended| limited && began.elapsed() > READING;
    let ended = finish::wait(child, usize::MAX, late);
    let ended = ended.map_err(failed)?;
    let Some(status) = ended.status else {
        return Err(GitError {
            code: None,
            message: "git timed out.".into(),
            printed: String::new(),
        });
    };
    if status.success() {
        return Ok(ended.stdout);
    }
    let error = String::from_utf8_lossy(&ended.stderr).trim().to_owned();
    let said = String::from_utf8_lossy(&ended.stdout).trim().to_owned();
    Err(GitError {
        code: status.code(),
        message: if error.is_empty() {
            said.clone()
        } else {
            error
        },
        printed: said,
    })
}

/// Runs git for its exact output.
pub fn git_bytes<S: AsRef<OsStr>>(
    folder: &Path,
    args: impl IntoIterator<Item = S>,
) -> Result<Vec<u8>, GitError> {
    run(folder, args, false, None)
}

/// Runs git for one trimmed text.
pub fn git<S: AsRef<OsStr>>(
    folder: &Path,
    args: impl IntoIterator<Item = S>,
) -> Result<String, GitError> {
    git_bytes(folder, args).map(|out| String::from_utf8_lossy(&out).trim().to_owned())
}

/// Reads without taking the index lock, so it never gets in the way of the user's own git.
pub fn git_read<S: AsRef<OsStr>>(
    folder: &Path,
    args: impl IntoIterator<Item = S>,
) -> Result<Vec<u8>, GitError> {
    run(folder, args, true, None)
}

pub fn git_with_input<S: AsRef<OsStr>>(
    folder: &Path,
    args: impl IntoIterator<Item = S>,
    input: &[u8],
) -> Result<Vec<u8>, GitError> {
    run(folder, args, false, Some(input))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stopping one of these halfway could cost the user something.
    #[test]
    fn never_takes_a_change_for_reading() {
        let reads = |line: &str| only_reads(&words(&line.split(' ').collect::<Vec<_>>()));
        for line in [
            "commit -m status",
            "-c a.b=log commit",
            "worktree remove list",
            "remote add origin x",
            "config user.name --get",
            "symbolic-ref HEAD refs/heads/a",
            "symbolic-ref -d HEAD",
            "branch -d diff",
            "fetch --prune",
        ] {
            assert!(!reads(line), "{line}");
        }
        for line in ["-c a.b=c log -1", "worktree list", "symbolic-ref -q HEAD"] {
            assert!(reads(line), "{line}");
        }
    }
}
