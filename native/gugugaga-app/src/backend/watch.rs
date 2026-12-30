//! Tells the interface when files change, and when git's own state does.

use notify::event::{CreateKind, EventKind, ModifyKind, RemoveKind};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::{Backend, Call, Reply};
use crate::host::lock;

/// Programs write a file in several steps, which are told as one.
const QUIET: Duration = Duration::from_millis(80);
const LONGEST_WAIT: Duration = Duration::from_millis(400);
/// More than this at once is told as "look again".
const MOST_EVENTS: usize = 400;

#[derive(Default)]
pub struct Watches {
    folders: Mutex<HashMap<String, (RecommendedWatcher, usize)>>,
    files: Mutex<HashMap<String, RecommendedWatcher>>,
}

/// What happened in a folder until it was quiet again.
#[derive(Default)]
struct Batch {
    changes: BTreeMap<PathBuf, &'static str>,
    git: bool,
    lost: bool,
}

impl Batch {
    fn add(&mut self, event: Event) {
        self.lost |= event.need_rescan();
        let kind = match event.kind {
            EventKind::Access(_) | EventKind::Modify(ModifyKind::Metadata(_)) => return,
            EventKind::Create(CreateKind::Any | CreateKind::File | CreateKind::Folder) => "create",
            EventKind::Remove(RemoveKind::Any | RemoveKind::File | RemoveKind::Folder) => "delete",
            _ => "update",
        };
        for path in event.paths {
            if let Some(inside) = inside_git(&path) {
                self.git |= is_state(&inside);
                continue;
            }
            // A new file that is then written to is still new.
            let known = self.changes.entry(path).or_insert(kind);
            if *known != "create" || kind == "delete" {
                *known = kind;
            }
        }
    }

    fn events(&self) -> Value {
        if self.lost || self.changes.len() > MOST_EVENTS {
            return Value::Null;
        }
        self.changes
            .iter()
            .map(|(path, kind)| {
                // Moving something away looks like any change to it.
                let there = path.symlink_metadata();
                let kind = match (&there, *kind) {
                    (Err(_), _) => "delete",
                    (Ok(_), "delete") => "update",
                    (Ok(_), kind) => kind,
                };
                let folder = there.is_ok_and(|it| it.is_dir());
                json!({ "kind": kind, "absolutePath": path, "isDirectory": folder })
            })
            .collect()
    }
}

/// The part of a path inside a `.git` folder.
fn inside_git(path: &Path) -> Option<String> {
    let mut parts = path.components();
    parts.find(|part| part.as_os_str() == ".git")?;
    Some(parts.as_path().to_string_lossy().replace('\\', "/"))
}

/// What a commit, a checkout, staging or a fetch leaves behind.
fn is_state(inside: &str) -> bool {
    let inside = match inside.strip_prefix("worktrees/") {
        Some(rest) => rest.split_once('/').map_or("", |it| it.1),
        None => inside,
    };
    !inside.ends_with(".lock")
        && ([
            "HEAD",
            "index",
            "MERGE_HEAD",
            "packed-refs",
            "FETCH_HEAD",
            "REBASE_HEAD",
        ]
        .contains(&inside)
            || inside.starts_with("refs/")
            || inside.starts_with("rebase-"))
}

fn collect(events: &Receiver<Event>) -> Option<Batch> {
    let mut batch = Batch::default();
    batch.add(events.recv().ok()?);
    let started = Instant::now();
    while started.elapsed() < LONGEST_WAIT {
        match events.recv_timeout(QUIET) {
            Ok(event) => batch.add(event),
            Err(RecvTimeoutError::Timeout) => break,
            Err(RecvTimeoutError::Disconnected) => return None,
        }
    }
    Some(batch)
}

fn watcher(
    path: &Path,
    mode: RecursiveMode,
) -> Result<(RecommendedWatcher, Receiver<Event>), String> {
    let (sender, events) = channel();
    let mut watcher = notify::recommended_watcher(move |event: Result<Event, _>| {
        if let Ok(event) = event {
            let _ = sender.send(event);
        }
    })
    .map_err(|error| error.to_string())?;
    watcher
        .watch(path, mode)
        .map_err(|error| error.to_string())?;
    Ok((watcher, events))
}

impl Watches {
    fn folder(&self, backend: &Backend, folder: &str) -> Result<(), String> {
        let mut folders = lock(&self.folders);
        if let Some((_, users)) = folders.get_mut(folder) {
            *users += 1;
            return Ok(());
        }
        let (mut watcher, events) = watcher(Path::new(folder), RecursiveMode::Recursive)?;
        // A second checkout keeps its state in the first one's folder.
        if let Some(state) = super::git::state_folder(Path::new(folder)) {
            if !state.starts_with(folder) {
                let _ = watcher.watch(&state, RecursiveMode::Recursive);
            }
        }
        folders.insert(folder.to_owned(), (watcher, 1));
        let (backend, folder) = (backend.clone(), folder.to_owned());
        // FSEvents names files by their real path; the interface knows them by the one it gave.
        let real = std::fs::canonicalize(&folder).unwrap_or_else(|_| folder.clone().into());
        std::thread::spawn(move || {
            while let Some(batch) = collect(&events) {
                let mut changes = batch.events();
                if changes.is_null() {
                    changes = json!([{ "kind": "overflow", "absolutePath": folder }]);
                }
                if real != Path::new(&folder) {
                    for change in changes.as_array_mut().into_iter().flatten() {
                        let path = change["absolutePath"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned();
                        if let Ok(inside) = Path::new(&path).strip_prefix(&real) {
                            change["absolutePath"] = json!(Path::new(&folder).join(inside));
                        }
                    }
                }
                if changes.as_array().is_some_and(|it| !it.is_empty()) {
                    let payload = json!([{ "worktreePath": folder, "events": changes }]);
                    backend.emit_all("fs:changed", &payload);
                }
                if batch.git {
                    backend.git_changed(&folder);
                }
            }
        });
        Ok(())
    }

    fn leave(&self, folder: &str) {
        let mut folders = lock(&self.folders);
        if let Some((_, users)) = folders.get_mut(folder) {
            *users -= 1;
            if *users == 0 {
                folders.remove(folder);
            }
        }
    }

    fn file(&self, backend: &Backend, id: &str, path: &str) -> Result<(), String> {
        // Editors replace files, so the folder is watched and not the file that will be gone.
        let folder = Path::new(path).parent().ok_or("No folder")?;
        let (watcher, events) = watcher(folder, RecursiveMode::NonRecursive)?;
        lock(&self.files).insert(id.to_owned(), watcher);
        let (backend, path) = (backend.clone(), path.to_owned());
        let real = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone().into());
        std::thread::spawn(move || {
            let mut last = look(&path);
            while let Some(batch) = collect(&events) {
                let touched = |it: &PathBuf| *it == real || it == Path::new(&path);
                let now = look(&path);
                if (batch.lost || batch.changes.keys().any(touched)) && now != last {
                    let kind = if now["state"] == "missing" {
                        "delete"
                    } else {
                        "update"
                    };
                    let payload = json!([{ "filePath": path, "kind": kind, "snapshot": now }]);
                    backend.emit_all("fs:fileChanged", &payload);
                    last = now;
                }
            }
        });
        Ok(())
    }
}

/// What tells one state of a file from another.
fn look(path: &str) -> Value {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match std::fs::metadata(path) {
            Ok(it) => json!({
                "state": "bound",
                "identity": format!("{}:{}", it.dev(), it.ino()),
                "stamp": format!("{}:{}.{}", it.len(), it.mtime(), it.mtime_nsec()),
            }),
            Err(_) => json!({ "state": "missing" }),
        }
    }
    #[cfg(not(unix))]
    {
        match std::fs::metadata(path) {
            Ok(it) => {
                let (secs, nanos) = it
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()));
                let id = std::fs::canonicalize(path)
                    .map(|p| p.to_string_lossy().to_lowercase())
                    .unwrap_or_else(|_| path.to_lowercase());
                json!({
                    "state": "bound",
                    "identity": id,
                    "stamp": format!("{}:{secs}.{nanos}", it.len()),
                })
            }
            Err(_) => json!({ "state": "missing" }),
        }
    }
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let args = call.arg(0);
    let folder = args["worktreePath"].as_str().unwrap_or_default().to_owned();
    let own = backend.clone();
    match call.channel.as_str() {
        "fs:watchWorktree" => Reply::later(move || {
            Ok(match own.watches.folder(&own, &folder) {
                Ok(()) => {
                    let state = json!([{ "worktreePath": folder, "paused": false }]);
                    own.emit_all("fs:watchPaused", &state);
                    json!("watching")
                }
                Err(error) => {
                    eprintln!("[backend] cannot watch {folder}: {error}");
                    json!("unavailable")
                }
            })
        }),
        "fs:unwatchWorktree" => {
            backend.watches.leave(&folder);
            Reply::done()
        }
        "fs:watchFile" => {
            let (id, path) = (call.text("id").to_owned(), call.text("filePath").to_owned());
            Reply::later(move || {
                let watching = own.watches.file(&own, &id, &path).is_ok();
                let status = if watching { "watching" } else { "unavailable" };
                Ok(json!({ "status": status, "snapshot": look(&path) }))
            })
        }
        "fs:unwatchFile" => {
            lock(&backend.watches.files).remove(args.as_str().unwrap_or_default());
            Reply::done()
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_gits_own_files() {
        let inside = |path: &str| inside_git(Path::new(path));
        assert_eq!(inside("/a/src/b.ts"), None);
        assert!(is_state(&inside("/a/.git/index").unwrap()));
        assert!(is_state(&inside("/a/.git/refs/heads/main").unwrap()));
        assert!(is_state(&inside("/a/.git/worktrees/b/HEAD").unwrap()));
        assert!(!is_state(&inside("/a/.git/index.lock").unwrap()));
        assert!(!is_state(&inside("/a/.git/objects/ab/cd").unwrap()));
    }
}
