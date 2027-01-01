//! Source control: what changed, staging, committing, history, and exchanging with remotes.

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::files::decode_text;
use super::programs::{git, git_bytes, git_read, git_with_input};
use super::{wire, Answer, Backend, Call, Reply};

/// More changes than anyone reads one by one.
const MOST_CHANGES: usize = 5000;
/// Larger sides are not compared.
const LARGEST_SIDE: usize = 10 << 20;
/// Untracked files whose lines are counted.
const LARGEST_COUNTED: u64 = 2 << 20;

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The folder git keeps this checkout's own state in.
pub fn state_folder(folder: &Path) -> Option<PathBuf> {
    let dot = folder.join(".git");
    if dot.is_dir() {
        return Some(dot);
    }
    let link = std::fs::read_to_string(dot).ok()?;
    let target = Path::new(link.strip_prefix("gitdir:")?.trim());
    Some(folder.join(target))
}

fn operation(folder: &Path) -> &'static str {
    let state = state_folder(folder);
    // Elsewhere only git itself can say which of these are there.
    let has = |name: &str| match &state {
        Some(state) => state.join(name).exists(),
        None => {
            name.ends_with("HEAD")
                && git_read(folder, ["rev-parse", "--verify", "-q", name]).is_ok()
        }
    };
    if has("rebase-merge") || has("rebase-apply") {
        "rebase"
    } else if has("MERGE_HEAD") {
        "merge"
    } else if has("CHERRY_PICK_HEAD") {
        "cherry-pick"
    } else if has("REVERT_HEAD") {
        "revert"
    } else {
        "unknown"
    }
}

fn status_name(letter: u8) -> &'static str {
    match letter {
        b'A' => "added",
        b'D' => "deleted",
        b'R' => "renamed",
        b'C' => "copied",
        _ => "modified",
    }
}

fn conflict_name(letters: &str) -> &'static str {
    match letters {
        "DD" => "both_deleted",
        "AU" => "added_by_us",
        "UD" => "deleted_by_them",
        "UA" => "added_by_them",
        "DU" => "deleted_by_us",
        "AA" => "both_added",
        _ => "both_modified",
    }
}

#[derive(Default)]
struct Status {
    entries: Vec<Value>,
    head: Option<String>,
    branch: Option<String>,
    upstream: Option<String>,
    counts: (u64, u64),
    ignored: Vec<String>,
    total: usize,
}

/// Reads `git status --porcelain=v2 -z --branch`.
fn parse_status(output: &str) -> Status {
    let mut status = Status::default();
    let mut lines = output.split('\0');
    while let Some(line) = lines.next() {
        if let Some(header) = line.strip_prefix("# branch.") {
            let (name, value) = header.split_once(' ').unwrap_or((header, ""));
            match name {
                "oid" if value != "(initial)" => status.head = Some(value.to_owned()),
                "head" if value != "(detached)" => {
                    status.branch = Some(format!("refs/heads/{value}"));
                }
                "upstream" => status.upstream = Some(value.to_owned()),
                "ab" => {
                    let mut numbers = value.split(' ').map(|it| it[1..].parse().unwrap_or(0));
                    status.counts = (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0));
                }
                _ => {}
            }
            continue;
        }
        let Some((kind, rest)) = line.split_once(' ') else {
            continue;
        };
        if kind == "!" {
            status.ignored.push(rest.to_owned());
            continue;
        }
        status.total += 1;
        let over = status.entries.len() >= MOST_CHANGES;
        match kind {
            "?" if !over => {
                status
                    .entries
                    .push(json!({ "path": rest, "status": "untracked", "area": "untracked" }));
            }
            "1" | "2" => {
                let count = if kind == "1" { 8 } else { 9 };
                let fields: Vec<&str> = rest.splitn(count, ' ').collect();
                let old = (kind == "2").then(|| lines.next().unwrap_or_default());
                let (Some(path), Some([staged, unstaged])) = (
                    fields.get(count - 1),
                    fields[0].as_bytes().first_chunk::<2>(),
                ) else {
                    continue;
                };
                for (letter, area) in [(*staged, "staged"), (*unstaged, "unstaged")] {
                    if letter == b'.' || (over && area == "unstaged") {
                        continue;
                    }
                    let mut entry = json!({
                        "path": path,
                        "status": status_name(letter),
                        "area": area,
                        "indexOid": fields[6],
                    });
                    if let Some(old) = old.filter(|_| matches!(letter, b'R' | b'C')) {
                        entry["oldPath"] = json!(old);
                    }
                    if fields[3] != "100644" && fields[3] != "000000" {
                        entry["indexMode"] = json!(fields[3]);
                    }
                    if fields[1].starts_with('S') {
                        let has = |letter| fields[1].contains(letter);
                        entry["submodule"] = json!({
                            "commitChanged": has('C'),
                            "trackedChanges": has('M'),
                            "untrackedChanges": has('U'),
                        });
                    }
                    status.entries.push(entry);
                }
            }
            "u" => {
                let fields: Vec<&str> = rest.splitn(10, ' ').collect();
                if let Some(path) = fields.get(9) {
                    status.entries.push(json!({
                        "path": path,
                        "status": "modified",
                        "area": "unstaged",
                        "conflictKind": conflict_name(fields[0]),
                        "conflictStatus": "unresolved",
                    }));
                }
            }
            _ => {}
        }
    }
    status
}

/// Added and removed lines by path, from `--numstat -z`. Binary files have none.
fn parse_counts(output: &str) -> HashMap<String, (u64, u64)> {
    let mut counts = HashMap::new();
    let mut lines = output.split('\0');
    while let Some(line) = lines.next() {
        let mut fields = line.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        // A rename gives its two names on their own.
        let path = if path.is_empty() {
            lines.next();
            lines.next().unwrap_or_default()
        } else {
            path
        };
        if let (Ok(added), Ok(removed)) = (added.parse(), removed.parse()) {
            counts.insert(path.to_owned(), (added, removed));
        }
    }
    counts
}

fn counts(folder: &Path, args: &[&str]) -> HashMap<String, (u64, u64)> {
    let mut all = vec!["diff", "--numstat", "-z"];
    all.extend(args);
    git_read(folder, all).map_or_else(|_| HashMap::new(), |out| parse_counts(&text(&out)))
}

fn count_lines(path: &Path) -> Option<u64> {
    let about = path.symlink_metadata().ok()?;
    if !about.is_file() || about.len() > LARGEST_COUNTED {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if bytes.contains(&0) {
        return None;
    }
    let ends = bytes.iter().filter(|byte| **byte == b'\n').count() as u64;
    Some(ends + u64::from(!bytes.is_empty() && !bytes.ends_with(b"\n")))
}

fn status(folder: &Path, args: &Value) -> Answer {
    let mut command = vec![
        "status",
        "--porcelain=v2",
        "-z",
        "--branch",
        "--untracked-files=all",
        "--find-renames",
    ];
    if args["includeIgnored"] == true {
        command.push("--ignored=traditional");
    }
    let output = match git_read(folder, command) {
        Ok(output) => text(&output),
        Err(error) => {
            return Ok(
                json!({ "entries": [], "conflictOperation": "unknown", "readError": error.message }),
            );
        }
    };
    let mut status = parse_status(&output);
    if args["includeLineStats"] != false {
        let has = |area: &str| status.entries.iter().any(|entry| entry["area"] == area);
        let staged = if has("staged") {
            counts(folder, &["--cached", "-M"])
        } else {
            HashMap::new()
        };
        let unstaged = if has("unstaged") {
            counts(folder, &[])
        } else {
            HashMap::new()
        };
        let mut untracked = 0;
        for entry in &mut status.entries {
            let path = entry["path"].as_str().unwrap_or_default();
            let found = match entry["area"].as_str() {
                Some("staged") => staged.get(path).copied(),
                Some("unstaged") => unstaged.get(path).copied(),
                _ => {
                    untracked += 1;
                    let lines = (untracked <= 300)
                        .then(|| count_lines(&folder.join(path)))
                        .flatten();
                    if let Some(lines) = lines {
                        entry["added"] = json!(lines);
                    }
                    None
                }
            };
            if let Some((added, removed)) = found {
                entry["added"] = json!(added);
                entry["removed"] = json!(removed);
            }
        }
    }
    let mut result = json!({
        "entries": status.entries,
        "conflictOperation": operation(folder),
        "head": status.head,
        "branch": status.branch,
        "upstreamStatus": {
            "hasUpstream": status.upstream.is_some(),
            "ahead": status.counts.0,
            "behind": status.counts.1,
        },
    });
    if let Some(name) = &status.upstream {
        result["upstreamStatus"]["upstreamName"] = json!(name);
    }
    if status.total > MOST_CHANGES {
        result["didHitLimit"] = json!(true);
        result["statusLength"] = json!(status.total);
    }
    if args["includeIgnored"] == true {
        result["ignoredPaths"] = json!(status.ignored);
    }
    if let Some(base) = args["branchLineTotalMergeBase"].as_str() {
        let (mut added, mut removed) = (0, 0);
        for (plus, minus) in counts(folder, &[base]).into_values() {
            added += plus;
            removed += minus;
        }
        for entry in result["entries"].as_array().into_iter().flatten() {
            if entry["area"] == "untracked" {
                added += entry["added"].as_u64().unwrap_or(0);
            }
        }
        result["branchLineTotal"] =
            json!({ "added": added, "removed": removed, "mergeBase": base });
    }
    Ok(result)
}

// ---- comparing ----

fn image_type(path: &str) -> Option<&'static str> {
    let extension = path.rsplit('.').next()?.to_lowercase();
    Some(match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "avif" => "image/avif",
        "pdf" => "application/pdf",
        _ => return None,
    })
}

/// A file as some commit, or the index for an empty `at`, has it.
fn blob(folder: &Path, at: &str, path: &str) -> Vec<u8> {
    git_read(folder, ["show", &format!("{at}:{path}")]).unwrap_or_default()
}

fn on_disk(folder: &Path, path: &str) -> (Vec<u8>, bool, bool) {
    let file = folder.join(path);
    if let Ok(target) = std::fs::read_link(&file) {
        return (
            target.to_string_lossy().into_owned().into_bytes(),
            true,
            false,
        );
    }
    let there = file.exists();
    (std::fs::read(&file).unwrap_or_default(), false, !there)
}

fn compare(path: &str, original: &[u8], modified: &[u8]) -> Value {
    let binary = |bytes: &[u8]| bytes[..bytes.len().min(8000)].contains(&0);
    let large = original.len() > LARGEST_SIDE || modified.len() > LARGEST_SIDE;
    let picture = image_type(path);
    if large || picture.is_some() || binary(original) || binary(modified) {
        let shown = |bytes: &[u8]| {
            if picture.is_some() && !large {
                STANDARD.encode(bytes)
            } else {
                String::new()
            }
        };
        let mut result = json!({
            "kind": "binary",
            "originalContent": shown(original),
            "modifiedContent": shown(modified),
            "originalIsBinary": true,
            "modifiedIsBinary": true,
        });
        if let Some(kind) = picture {
            result["isImage"] = json!(true);
            result["mimeType"] = json!(kind);
        }
        if large {
            result["tooLarge"] = json!(true);
        }
        return result;
    }
    json!({
        "kind": "text",
        "originalContent": decode_text(original),
        "modifiedContent": decode_text(modified),
        "originalIsBinary": false,
        "modifiedIsBinary": false,
    })
}

fn diff(folder: &Path, args: &Value) -> Answer {
    let path = args["filePath"].as_str().unwrap_or_default();
    let old = args["oldPath"].as_str().unwrap_or(path);
    if args["staged"] == true {
        return Ok(compare(
            path,
            &blob(folder, "HEAD", old),
            &blob(folder, "", path),
        ));
    }
    let from = if args["compareAgainstHead"] == true {
        "HEAD"
    } else {
        ""
    };
    let (modified, link, gone) = on_disk(folder, path);
    let mut result = compare(path, &blob(folder, from, old), &modified);
    if link {
        result["modifiedIsSymlink"] = json!(true);
    }
    if gone && result["kind"] == "binary" {
        result["modifiedDeleted"] = json!(true);
    }
    Ok(result)
}

/// The files that differ between two commits.
fn changes(folder: &Path, from: &str, to: &str) -> Result<Vec<Value>, String> {
    let names = git_read(
        folder,
        ["diff", "--name-status", "-z", "-M", from, to, "--"],
    )?;
    let counts = counts(folder, &["-M", from, to, "--"]);
    let names = text(&names);
    let mut fields = names.split('\0');
    let mut all = Vec::new();
    while let (Some(letter), Some(path)) = (fields.next(), fields.next()) {
        let kind = letter.bytes().next().unwrap_or(b'M');
        let mut entry = json!({ "status": status_name(kind) });
        let path = if matches!(kind, b'R' | b'C') {
            entry["oldPath"] = json!(path);
            fields.next().unwrap_or_default()
        } else {
            path
        };
        entry["path"] = json!(path);
        if let Some((added, removed)) = counts.get(path) {
            entry["added"] = json!(added);
            entry["removed"] = json!(removed);
        }
        all.push(entry);
    }
    Ok(all)
}

fn commit_of(folder: &Path, name: &str) -> Option<String> {
    git(
        folder,
        [
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{name}^{{commit}}"),
        ],
    )
    .ok()
}

fn ahead_behind(folder: &Path, ours: &str, theirs: &str) -> (u64, u64) {
    let range = format!("{ours}...{theirs}");
    let counted = git(folder, ["rev-list", "--left-right", "--count", &range]).unwrap_or_default();
    let mut numbers = counted.split_whitespace().map(|it| it.parse().unwrap_or(0));
    (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0))
}

fn branch_compare(folder: &Path, args: &Value) -> Answer {
    let base = args["baseRef"].as_str().unwrap_or_default();
    let branch =
        git(folder, ["symbolic-ref", "--short", "-q", "HEAD"]).unwrap_or_else(|_| "HEAD".into());
    let mut summary = json!({
        "baseRef": base, "baseOid": null, "compareRef": branch, "headOid": null, "mergeBase": null,
        "changedFiles": 0,
    });
    let failed = |mut summary: Value, status: &str| {
        summary["status"] = json!(status);
        Ok(json!({ "summary": summary, "entries": [] }))
    };
    let Some(head) = commit_of(folder, "HEAD") else {
        return failed(summary, "unborn-head");
    };
    summary["headOid"] = json!(head);
    let Some(base_commit) = commit_of(folder, base) else {
        return failed(summary, "invalid-base");
    };
    summary["baseOid"] = json!(base_commit);
    if let Ok(full) = git(folder, ["rev-parse", "--symbolic-full-name", base]) {
        summary["resolvedBaseRef"] = json!(full);
    }
    let Ok(shared) = git(folder, ["merge-base", &base_commit, &head]) else {
        return failed(summary, "no-merge-base");
    };
    let entries = changes(folder, &shared, &head)?;
    let (ahead, behind) = ahead_behind(folder, &head, &base_commit);
    summary["mergeBase"] = json!(shared);
    summary["changedFiles"] = json!(entries.len());
    summary["commitsAhead"] = json!(ahead);
    summary["commitsBehind"] = json!(behind);
    summary["status"] = json!("ready");
    Ok(json!({ "summary": summary, "entries": entries }))
}

fn commit_compare(folder: &Path, args: &Value) -> Answer {
    // The empty tree stands in for the parent of a first commit.
    const NOTHING: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
    let wanted = args["commitId"].as_str().unwrap_or_default();
    let Some(commit) = commit_of(folder, wanted) else {
        return Ok(json!({
            "summary": {
                "commitOid": wanted, "parentOid": null, "compareRef": wanted, "baseRef": "",
                "changedFiles": 0, "status": "invalid-commit",
            },
            "entries": [],
        }));
    };
    let parent = commit_of(folder, &format!("{commit}^"));
    let entries = changes(folder, parent.as_deref().unwrap_or(NOTHING), &commit)?;
    Ok(json!({
        "summary": {
            "commitOid": commit,
            "parentOid": parent,
            "compareRef": &commit[..7.min(commit.len())],
            "baseRef": parent.as_deref().map_or("", |it| &it[..7.min(it.len())]),
            "changedFiles": entries.len(),
            "status": "ready",
        },
        "entries": entries,
    }))
}

fn upstream(folder: &Path) -> Value {
    let name = [
        "rev-parse",
        "--abbrev-ref",
        "--symbolic-full-name",
        "@{upstream}",
    ];
    let Ok(name) = git(folder, name) else {
        return json!({ "hasUpstream": false, "ahead": 0, "behind": 0 });
    };
    let (ahead, behind) = ahead_behind(folder, "HEAD", "@{upstream}");
    json!({
        "hasUpstream": true, "upstreamName": name, "ahead": ahead, "behind": behind,
        "headOid": commit_of(folder, "HEAD"), "upstreamOid": commit_of(folder, "@{upstream}"),
    })
}

// ---- history ----

/// One commit per record, its fields apart by bytes no text has.
const LOG: &str = "--format=%x1e%H%x1f%P%x1f%an%x1f%ae%x1f%at%x1f%D%x1f%s%x1f%B%x1f";

fn reference(name: &str, commit: &str) -> Option<Value> {
    let name = name.trim();
    let (id, shown, category) = if let Some(tag) = name.strip_prefix("tag: refs/tags/") {
        (format!("refs/tags/{tag}"), tag, "tags")
    } else {
        let full = name.strip_prefix("HEAD -> ").unwrap_or(name);
        if let Some(branch) = full.strip_prefix("refs/heads/") {
            (full.to_owned(), branch, "branches")
        } else {
            let remote = full.strip_prefix("refs/remotes/")?;
            (full.to_owned(), remote, "remote branches")
        }
    };
    if shown.ends_with("/HEAD") {
        return None;
    }
    Some(json!({ "id": id, "name": shown, "revision": commit, "category": category }))
}

fn parse_log(output: &str) -> Vec<Value> {
    output
        .split('\x1e')
        .skip(1)
        .filter_map(|record| {
            let fields: Vec<&str> = record.split('\x1f').collect();
            let [id, parents, author, email, time, refs, subject, message, rest @ ..] = fields.as_slice()
            else {
                return None;
            };
            let mut item = json!({
                "id": id,
                "parentIds": parents.split_whitespace().collect::<Vec<_>>(),
                "displayId": &id[..7.min(id.len())],
                "author": author,
                "authorEmail": email,
                "timestamp": time.parse::<u64>().unwrap_or(0) * 1000,
                "references": refs.split(", ").filter_map(|it| reference(it, id)).collect::<Vec<_>>(),
                "subject": subject,
                "message": message.trim_end(),
            });
            // ` 2 files changed, 3 insertions(+), 1 deletion(-)`
            let summary = rest.first().copied().unwrap_or_default().trim();
            if !summary.is_empty() {
                let number = |word: &str| {
                    let part = summary.split(", ").find(|part| part.contains(word));
                    let digits = part.and_then(|part| part.split_whitespace().next());
                    digits.and_then(|it| it.parse::<u64>().ok()).unwrap_or(0)
                };
                item["statistics"] = json!({
                    "files": number("file"),
                    "insertions": number("insertion"),
                    "deletions": number("deletion"),
                });
            }
            Some(item)
        })
        .collect()
}

fn history(folder: &Path, args: &Value) -> Answer {
    let limit = args["limit"].as_u64().unwrap_or(50).clamp(1, 200) as usize;
    let skip = args["skip"].as_u64().unwrap_or(0);
    let named = |name: &str| {
        let commit = commit_of(folder, name)?;
        let full = git(folder, ["rev-parse", "--symbolic-full-name", name]).unwrap_or_default();
        reference(&full, &commit).or_else(|| {
            Some(json!({ "id": commit, "name": &commit[..7], "revision": commit, "category": "commits" }))
        })
    };
    let current = named("HEAD");
    let remote = named("@{upstream}");
    let base = args["baseRef"].as_str().and_then(named);
    let revision = |it: &Option<Value>| {
        it.as_ref()
            .and_then(|it| it["revision"].as_str().map(str::to_owned))
    };
    let mut command = vec![
        "log".to_owned(),
        LOG.into(),
        "--decorate=full".into(),
        "--topo-order".into(),
        "--shortstat".into(),
        format!("--max-count={}", limit + 1),
        format!("--skip={skip}"),
    ];
    let only_branch = args["branchOnly"] == true && base.is_some();
    match &args["refs"] {
        Value::String(all) if all == "all" => {
            command.extend(["--branches", "--remotes", "--tags", "HEAD"].map(Into::into));
        }
        Value::Array(names) => {
            command.extend(names.iter().filter_map(Value::as_str).map(Into::into))
        }
        _ if only_branch => {
            command.push(format!("{}..HEAD", revision(&base).unwrap_or_default()));
        }
        _ => {
            command.push("HEAD".into());
            command.extend(revision(&remote));
            command.extend(revision(&base));
        }
    }
    command.push("--".into());
    let mut items = match git_read(folder, &command) {
        Ok(output) => parse_log(&text(&output)),
        // A repository without a commit has no history yet.
        Err(_) if current.is_none() => Vec::new(),
        Err(error) => return Err(error.message),
    };
    let more = items.len() > limit;
    items.truncate(limit);
    let (outgoing, incoming) = match (&current, &remote) {
        (Some(_), Some(_)) => ahead_behind(folder, "HEAD", "@{upstream}"),
        _ => (0, 0),
    };
    let mut result = json!({
        "items": items,
        "currentRef": current,
        "remoteRef": remote,
        "baseRef": base,
        "hasIncomingChanges": incoming > 0,
        "hasOutgoingChanges": outgoing > 0,
        "hasMore": more,
        "limit": limit,
        "skip": skip,
        "refs": args["refs"],
    });
    if let (Some(_), Some(theirs)) = (&current, revision(&remote).or_else(|| revision(&base))) {
        result["mergeBase"] = json!(git(folder, ["merge-base", "HEAD", &theirs]).ok());
    }
    if only_branch {
        let base_commit = revision(&base).unwrap_or_default();
        let (ahead, behind) = ahead_behind(folder, "HEAD", &base_commit);
        let unpushed = if remote.is_some() {
            outgoing.min(ahead)
        } else {
            ahead
        };
        result["branch"] = json!({
            "baseRef": base, "ahead": ahead, "behind": behind, "unpushed": unpushed,
        });
    }
    Ok(result)
}

fn references(folder: &Path, args: &Value) -> Answer {
    let listing = git(
        folder,
        [
            "for-each-ref",
            "--sort=-committerdate",
            "--count=500",
            "--format=%(refname) %(objectname)",
            "refs/heads",
            "refs/remotes",
            "refs/tags",
        ],
    )?;
    let query = args["query"].as_str().unwrap_or_default().to_lowercase();
    Ok(listing
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(name, _)| name.to_lowercase().contains(&query))
        .filter_map(|(name, commit)| {
            let tagged = name
                .starts_with("refs/tags/")
                .then(|| format!("tag: {name}"));
            reference(tagged.as_deref().unwrap_or(name), commit)
        })
        .collect())
}

fn blame(folder: &Path, args: &Value) -> Answer {
    let path = args["filePath"].as_str().unwrap_or_default();
    let Some(head) = commit_of(folder, "HEAD") else {
        return Ok(json!({ "kind": "untracked" }));
    };
    if args["knownHeadOid"] == head.as_str() {
        return Ok(json!({ "kind": "unchanged" }));
    }
    let content = blob(folder, "HEAD", path);
    if content.len() as u64 > LARGEST_COUNTED {
        return Ok(json!({ "kind": "too-large" }));
    }
    let Ok(output) = git_read(folder, ["blame", "--incremental", "HEAD", "--", path]) else {
        return Ok(json!({ "kind": "untracked" }));
    };
    let (commits, ranges) = parse_blame(&text(&output));
    Ok(json!({
        "kind": "ready",
        "headOid": head,
        "headText": decode_text(&content),
        "commits": commits,
        "ranges": ranges,
    }))
}

/// The line that makes git ignore this file, and no other one.
fn ignoring(path: &str) -> String {
    let mut line = String::from("/");
    for letter in path.chars() {
        if matches!(letter, '*' | '?' | '[' | '\\' | ' ') {
            line.push('\\');
        }
        line.push(letter);
    }
    line + "\n"
}

fn parse_blame(output: &str) -> (Vec<Value>, Vec<u64>) {
    let mut commits: Vec<Value> = Vec::new();
    let mut known: HashMap<String, usize> = HashMap::new();
    let mut ranges: Vec<[u64; 3]> = Vec::new();
    let mut at = 0;
    for line in output.lines() {
        let (name, value) = line.split_once(' ').unwrap_or((line, ""));
        let numbers: Vec<u64> = value.split(' ').filter_map(|it| it.parse().ok()).collect();
        if let ([_, start, count], true) = (numbers.as_slice(), name.len() >= 40) {
            at = *known.entry(name.to_owned()).or_insert_with(|| {
                commits.push(json!({ "oid": name }));
                commits.len() - 1
            });
            ranges.push([*start, *count, at as u64]);
            continue;
        }
        let Some(commit) = commits.get_mut(at) else {
            continue;
        };
        match name {
            "author" => commit["author"] = json!(value),
            "author-mail" => commit["authorEmail"] = json!(value.trim_matches(['<', '>'])),
            "author-time" => {
                commit["authorTime"] = json!(value.parse::<u64>().unwrap_or(0) * 1000);
            }
            "summary" => commit["summary"] = json!(value),
            _ => {}
        }
    }
    ranges.sort_unstable();
    (commits, ranges.into_iter().flatten().collect())
}

// ---- changing things ----

fn paths(args: &Value) -> Vec<String> {
    let many = args["filePaths"].as_array().into_iter().flatten();
    many.chain([&args["filePath"]])
        .filter_map(Value::as_str)
        .map(Into::into)
        .collect()
}

/// Gives git a list of paths of any length, each taken literally.
fn with_paths(folder: &Path, command: &[&str], paths: &[String]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    let mut args = vec!["--literal-pathspecs"];
    args.extend(command);
    args.extend(["--pathspec-from-file=-", "--pathspec-file-nul"]);
    git_with_input(folder, args, paths.join("\0").as_bytes())?;
    Ok(())
}

fn unstage(folder: &Path, paths: &[String]) -> Result<(), String> {
    if commit_of(folder, "HEAD").is_some() {
        with_paths(folder, &["restore", "--staged"], paths)
    } else {
        with_paths(folder, &["rm", "--cached", "-r", "-q"], paths)
    }
}

/// Those of some files in which there are still signs git left at a conflict.
fn with_signs(folder: &Path, paths: &[String]) -> Result<Vec<String>, String> {
    let mut args = vec!["--literal-pathspecs", "-c", "core.quotePath=false"];
    args.extend(["diff", "--check", "--"]);
    args.extend(paths.iter().map(String::as_str));
    let said = match git(folder, args) {
        Ok(_) => return Ok(Vec::new()),
        // It ends like this when it has found something, which may only be a space too many.
        Err(error) if error.code == Some(2) => error.printed,
        Err(error) => return Err(error.message),
    };
    let sign = |line: &str| {
        let place = line.strip_suffix(": leftover conflict marker")?;
        Some(place.rsplit_once(':')?.0.to_owned())
    };
    let mut all: Vec<String> = said.lines().filter_map(sign).collect();
    all.dedup();
    Ok(all)
}

/// Puts files back as they were, and removes those git did not know.
fn discard(folder: &Path, args: &Value) -> Result<(), String> {
    let staged: Vec<String> = args["stagedPaths"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(Into::into)
        .collect();
    unstage(folder, &staged)?;
    let listed = git_with_input(folder, ["ls-files", "-z", "--cached"], b"")?;
    let listed = text(&listed);
    let known: std::collections::HashSet<&str> = listed.split('\0').collect();
    let within = |path: &String| {
        known.contains(path.as_str()) || known.iter().any(|it| it.starts_with(&format!("{path}/")))
    };
    let (tracked, new): (Vec<String>, Vec<String>) = paths(args).into_iter().partition(within);
    with_paths(folder, &["restore", "--worktree"], &tracked)?;
    for path in new {
        let file = folder.join(&path);
        let removed = if file.is_dir() && !file.is_symlink() {
            std::fs::remove_dir_all(&file)
        } else {
            std::fs::remove_file(&file)
        };
        if let Err(error) = removed {
            if error.kind() != std::io::ErrorKind::NotFound {
                return Err(super::files::explain(&error, &file));
            }
        }
    }
    Ok(())
}

fn commit(folder: &Path, message: &str) -> Value {
    match git_with_input(folder, ["commit", "--file=-"], message.as_bytes()) {
        Ok(_) => json!({ "success": true }),
        Err(error) => json!({ "success": false, "error": error.message }),
    }
}

/// Where a push goes when the branch has nowhere to go yet.
fn push(folder: &Path, args: &Value) -> Result<(), String> {
    let mut command = vec!["push".to_owned()];
    if args["forceWithLease"] == true {
        command.push("--force-with-lease".into());
    }
    let target = &args["pushTarget"];
    let has_upstream = git(folder, ["rev-parse", "--verify", "--quiet", "@{upstream}"]).is_ok();
    if let Some(remote) = target["remoteName"].as_str() {
        let branch = target["branchName"].as_str().unwrap_or("HEAD");
        command.extend([
            "--set-upstream".into(),
            remote.into(),
            format!("HEAD:refs/heads/{branch}"),
        ]);
    } else if args["publish"] == true || !has_upstream {
        let remotes = git(folder, ["remote"])?;
        let remote = remotes
            .lines()
            .find(|it| *it == "origin")
            .or_else(|| remotes.lines().next())
            .ok_or("This repository has no remote to publish to.")?;
        command.extend(["--set-upstream".into(), remote.into(), "HEAD".into()]);
    }
    git(folder, command)?;
    Ok(())
}

/// Runs something that may stop at a conflict, and says which it was.
fn try_action(folder: &Path, command: &[&str]) -> Value {
    match git(folder, command) {
        Ok(_) => json!({
            "outcome": "landed",
            "commitId": commit_of(folder, "HEAD"),
            "branch": git(folder, ["symbolic-ref", "--short", "-q", "HEAD"]).ok(),
        }),
        Err(error) if operation(folder) != "unknown" => {
            json!({ "outcome": "conflicted", "message": error.message })
        }
        Err(error) => json!({ "outcome": "refused", "message": error.message }),
    }
}

fn continue_rebase(folder: &Path, args: &Value) -> Value {
    if operation(folder) != "rebase" {
        return json!({ "outcome": "not_rebasing" });
    }
    if args["action"] == "inspect" {
        return json!({ "outcome": "inspected" });
    }
    match git(folder, ["-c", "core.editor=true", "rebase", "--continue"]) {
        Ok(_) => json!({ "outcome": "completed", "headOid": commit_of(folder, "HEAD") }),
        Err(error) => {
            let still = operation(folder) == "rebase";
            json!({ "outcome": if still { "conflicted" } else { "failed" }, "message": error.message })
        }
    }
}

/// The web page of a remote, from any way of writing its address.
fn web_address(remote: &str) -> Option<String> {
    let remote = remote.trim().trim_end_matches('/').trim_end_matches(".git");
    if let Some((_, rest)) = remote.split_once("://") {
        let rest = rest.rsplit_once('@').map_or(rest, |it| it.1);
        return Some(format!("https://{rest}"));
    }
    let (host, path) = remote.split_once(':')?;
    let host = host.rsplit_once('@').map_or(host, |it| it.1);
    Some(format!("https://{host}/{path}"))
}

fn remote_page(folder: &Path) -> Option<String> {
    let remotes = git(folder, ["remote"]).ok()?;
    let name = remotes
        .lines()
        .find(|it| *it == "origin")
        .or_else(|| remotes.lines().next())?;
    web_address(&git(folder, ["remote", "get-url", name]).ok()?)
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let action = call.channel.strip_prefix("git:")?;
    let args = call.arg(0).clone();
    let folder = PathBuf::from(args["worktreePath"].as_str().unwrap_or_default());
    let own = backend.clone();
    let action = action.to_owned();
    if matches!(
        action.as_str(),
        "setStatusUpstreamRefWatch" | "cancelStatus" | "cancelAtRiskLocalFiles"
    ) {
        return Reply::done();
    }
    if !KNOWN.contains(&action.as_str()) {
        return None;
    }
    Reply::later(move || {
        let result = run(&folder, &action, &args);
        if CHANGES.contains(&action.as_str()) {
            own.git_changed(&folder.to_string_lossy());
        }
        result
    })
}

/// What leaves the repository in another state.
const CHANGES: &[&str] = &[
    "stage",
    "bulkStage",
    "unstage",
    "bulkUnstage",
    "discard",
    "bulkDiscard",
    "commit",
    "completeMerge",
    "createBranch",
    "cherryPick",
    "revert",
    "sequencerAbort",
    "sequencerContinue",
    "abortMerge",
    "abortRebase",
    "continueRebase",
    "rebaseFromBase",
    "fetch",
    "pull",
    "fastForward",
    "push",
    "syncFork",
    "resolveConflict",
    "appendGitignore",
];
const KNOWN: &[&str] = &[
    "stage",
    "bulkStage",
    "unstage",
    "bulkUnstage",
    "discard",
    "bulkDiscard",
    "commit",
    "completeMerge",
    "createBranch",
    "cherryPick",
    "revert",
    "sequencerAbort",
    "sequencerContinue",
    "abortMerge",
    "abortRebase",
    "continueRebase",
    "rebaseFromBase",
    "fetch",
    "pull",
    "fastForward",
    "push",
    "syncFork",
    "resolveConflict",
    "appendGitignore",
    "status",
    "submoduleStatus",
    "checkIgnored",
    "diff",
    "branchCompare",
    "branchDiff",
    "commitCompare",
    "commitDiff",
    "upstreamStatus",
    "history",
    "refs",
    "blame",
    "conflictOperation",
    "mutationInFlight",
    "rebaseAutoStash",
    "remoteFileUrl",
    "remoteCommitUrl",
    "atRiskLocalFiles",
    "findHugeFoldersToIgnore",
];

fn run(folder: &Path, action: &str, args: &Value) -> Answer {
    let text = |name: &str| args[name].as_str().unwrap_or_default().to_owned();
    let plain = |command: &[&str]| {
        git(folder, command)
            .map(|_| wire::undefined())
            .map_err(Into::into)
    };
    let done = |result: Result<(), String>| result.map(|()| wire::undefined());
    match action {
        "status" => status(folder, args),
        "submoduleStatus" => status(&folder.join(text("submodulePath")), args),
        "checkIgnored" => {
            let asked: Vec<&str> = args["paths"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            // It fails when nothing is ignored.
            let found = git_with_input(
                folder,
                ["check-ignore", "-z", "--stdin"],
                asked.join("\0").as_bytes(),
            );
            let found = found.map(|out| self::text(&out)).unwrap_or_default();
            Ok(found.split('\0').filter(|it| !it.is_empty()).collect())
        }
        "diff" => diff(folder, args),
        "branchCompare" => branch_compare(folder, args),
        "branchDiff" => {
            let (path, compared) = (text("filePath"), &args["compare"]);
            let old = args["oldPath"].as_str().unwrap_or(&path);
            let side = |name: &str| compared[name].as_str().unwrap_or_default();
            Ok(compare(
                &path,
                &blob(folder, side("mergeBase"), old),
                &blob(folder, side("headOid"), &path),
            ))
        }
        "commitCompare" => commit_compare(folder, args),
        "commitDiff" => {
            let (path, commit) = (text("filePath"), text("commitOid"));
            let old = args["oldPath"].as_str().unwrap_or(&path);
            let parent = args["parentOid"]
                .as_str()
                .map_or(format!("{commit}^"), Into::into);
            let mut result = compare(
                &path,
                &blob(folder, &parent, old),
                &blob(folder, &commit, &path),
            );
            result["modifiedFromCommit"] = json!(true);
            Ok(result)
        }
        "upstreamStatus" => Ok(upstream(folder)),
        "history" => history(folder, args),
        "refs" => references(folder, args),
        "blame" => blame(folder, args),
        "conflictOperation" => Ok(json!(operation(folder))),
        "mutationInFlight" => {
            let locked =
                state_folder(folder).is_some_and(|state| state.join("index.lock").exists());
            Ok(json!({ "inFlight": locked }))
        }
        "rebaseAutoStash" => Ok(json!(git(
            folder,
            ["config", "--type=bool", "--get", "rebase.autoStash"]
        )
        .is_ok_and(|it| it == "true"))),
        "remoteFileUrl" => Ok(remote_page(folder).map_or(Value::Null, |page| {
            let at = commit_of(folder, "HEAD").unwrap_or_default();
            let mut url = format!(
                "{page}/blob/{at}/{}#L{}",
                text("relativePath"),
                args["line"]
            );
            if let Some(end) = args["endLine"].as_u64() {
                url.push_str(&format!("-L{end}"));
            }
            json!(url)
        })),
        "remoteCommitUrl" => Ok(json!(
            remote_page(folder).map(|page| format!("{page}/commit/{}", text("sha")))
        )),
        "atRiskLocalFiles" => Ok(super::projects::losses::only_here(folder)),
        "findHugeFoldersToIgnore" => Ok(json!([])),
        "stage" | "bulkStage" => {
            let paths = paths(args);
            if args["refuseSigns"] == true {
                let left = with_signs(folder, &paths)?;
                if !left.is_empty() {
                    return Ok(json!({ "signs": left }));
                }
            }
            done(with_paths(folder, &["add", "--all"], &paths))
        }
        "unstage" | "bulkUnstage" => done(unstage(folder, &paths(args))),
        "discard" | "bulkDiscard" => done(discard(folder, args)),
        "commit" => Ok(commit(folder, &text("message"))),
        "completeMerge" => Ok(match git(folder, ["commit", "--no-edit"]) {
            Ok(_) => json!({ "success": true }),
            Err(error) => json!({ "success": false, "error": error.message }),
        }),
        "createBranch" => Ok(try_action(
            folder,
            &["switch", "-c", &text("name"), &text("startPoint")],
        )),
        "cherryPick" => Ok(try_action(folder, &["cherry-pick", &text("commitId")])),
        "revert" => Ok(try_action(
            folder,
            &["revert", "--no-edit", &text("commitId")],
        )),
        "sequencerAbort" => plain(&[&text("operation"), "--abort"]),
        "sequencerContinue" => Ok(try_action(
            folder,
            &["-c", "core.editor=true", &text("operation"), "--continue"],
        )),
        "abortMerge" => plain(&["merge", "--abort"]),
        "abortRebase" => plain(&["rebase", "--abort"]),
        "continueRebase" => Ok(continue_rebase(folder, args)),
        "rebaseFromBase" => {
            let base = text("baseRef");
            let mut command = vec!["rebase"];
            command.extend((args["autostash"] == true).then_some("--autostash"));
            command.push(&base);
            git(folder, command)?;
            Ok(json!({ "headOid": commit_of(folder, "HEAD") }))
        }
        "fetch" => plain(&["fetch", "--prune"]),
        "pull" => {
            git(folder, ["pull"])?;
            Ok(json!({}))
        }
        "fastForward" => {
            git(folder, ["pull", "--ff-only"])?;
            Ok(json!({}))
        }
        "push" => done(push(folder, args)),
        "syncFork" => super::projects::fork::sync_fork(folder, args),
        "resolveConflict" => {
            let (path, side) = (text("filePath"), text("resolution"));
            let is_theirs = side.contains("their") || side.contains("incoming");
            // A side that has deleted the file has no version of it.
            let versions = git(folder, ["ls-files", "--unmerged", "-z", "--", &path])?;
            if versions.trim().is_empty() {
                // It was settled before, and what came of that must not be lost.
                return Err("This file has no conflict any more".into());
            }
            let has = |stage: &str| versions.split('\0').any(|it| it.contains(stage));
            let is_gone = match side.as_str() {
                "delete" => true,
                "keep" => false,
                _ => !has(if is_theirs { " 3\t" } else { " 2\t" }),
            };
            if is_gone {
                let removed = with_paths(folder, &["rm", "-f", "--quiet"], &[path]);
                return done(removed);
            }
            if side != "keep" {
                let side = if is_theirs { "--theirs" } else { "--ours" };
                git_bytes(folder, ["checkout", side, "--", &path])?;
            }
            done(with_paths(folder, &["add"], &[path]))
        }
        "appendGitignore" => {
            let file = folder.join(".gitignore");
            let mut content = std::fs::read_to_string(&file).unwrap_or_default();
            if !content.is_empty() && !content.ends_with('\n') {
                content.push('\n');
            }
            content += &match args["filePath"].as_str() {
                Some(path) => ignoring(path),
                None => format!("{}/\n", text("folderName").trim_end_matches('/')),
            };
            std::fs::write(&file, content).map_err(|error| super::files::explain(&error, &file))?;
            Ok(json!(true))
        }
        _ => Err(format!("git:{action} is not available yet")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_just_one_file() {
        assert_eq!(ignoring("a b/[x]*.txt"), "/a\\ b/\\[x]\\*.txt\n");
        assert_eq!(ignoring("#notes"), "/#notes\n");
    }

    struct Repo(PathBuf);

    impl Repo {
        fn new() -> Self {
            let folder =
                std::env::temp_dir().join(format!("gugugaga-test-{}", super::super::new_id()));
            std::fs::create_dir_all(folder.join("src")).unwrap();
            let repo = Self(folder);
            repo.git(&["init", "-q", "-b", "main"]);
            repo.git(&["config", "user.name", "t"]);
            repo.git(&["config", "user.email", "t@t"]);
            repo.git(&["config", "core.autocrlf", "false"]);
            repo.write("src/a.txt", "one\ntwo\n");
            repo.write("keep.txt", "keep\n");
            repo.git(&["add", "."]);
            repo.git(&["commit", "-q", "-m", "first"]);
            repo
        }
        fn git(&self, args: &[&str]) {
            git(&self.0, args).unwrap();
        }
        fn write(&self, path: &str, content: &str) {
            std::fs::write(self.0.join(path), content).unwrap();
        }
        fn run(&self, action: &str, args: Value) -> Value {
            run(&self.0, action, &args).unwrap()
        }
        fn entries(&self) -> Vec<(String, String, String)> {
            let status = self.run("status", json!({}));
            let field = |entry: &Value, name: &str| entry[name].as_str().unwrap().to_owned();
            let entries = status["entries"].as_array().unwrap();
            entries
                .iter()
                .map(|it| (field(it, "path"), field(it, "area"), field(it, "status")))
                .collect()
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn change(path: &str, area: &str, status: &str) -> (String, String, String) {
        (path.into(), area.into(), status.into())
    }

    #[test]
    fn stages_unstages_and_commits() {
        let repo = Repo::new();
        repo.write("src/a.txt", "one\n2\n");
        repo.write("中文 名.txt", "x");
        assert_eq!(
            repo.entries(),
            [
                change("src/a.txt", "unstaged", "modified"),
                change("中文 名.txt", "untracked", "untracked")
            ]
        );
        repo.run(
            "bulkStage",
            json!({ "filePaths": ["src/a.txt", "中文 名.txt"] }),
        );
        assert_eq!(repo.entries()[1], change("中文 名.txt", "staged", "added"));
        repo.run("unstage", json!({ "filePath": "中文 名.txt" }));
        assert_eq!(repo.entries().len(), 2);
        assert_eq!(
            repo.run("commit", json!({ "message": "第二次\n\n正文" }))["success"],
            true
        );
        let history = repo.run("history", json!({}));
        assert_eq!(history["items"][0]["subject"], "第二次");
        assert_eq!(
            history["items"][0]["statistics"],
            json!({ "files": 1, "insertions": 1, "deletions": 1 })
        );
        assert_eq!(history["items"][0]["references"][0]["name"], "main");
        assert_eq!(
            repo.run("commit", json!({ "message": "nothing" }))["success"],
            false
        );
    }

    #[test]
    fn compares_and_counts() {
        let repo = Repo::new();
        repo.write("src/a.txt", "one\ntwo\nthree\n");
        let status = repo.run("status", json!({}));
        assert_eq!(
            (
                &status["entries"][0]["added"],
                &status["entries"][0]["removed"]
            ),
            (&json!(1), &json!(0))
        );
        assert_eq!(status["branch"], "refs/heads/main");
        let diff = repo.run("diff", json!({ "filePath": "src/a.txt", "staged": false }));
        assert_eq!(
            (&diff["originalContent"], &diff["modifiedContent"]),
            (&json!("one\ntwo\n"), &json!("one\ntwo\nthree\n"))
        );
        repo.git(&["switch", "-q", "-c", "topic"]);
        repo.git(&["mv", "keep.txt", "kept.txt"]);
        repo.git(&["commit", "-q", "-a", "-m", "move"]);
        let compared = repo.run("branchCompare", json!({ "baseRef": "main" }));
        assert_eq!(compared["summary"]["commitsAhead"], 1);
        let renamed = compared["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|it| it["status"] == "renamed")
            .unwrap();
        assert_eq!(
            (&renamed["oldPath"], &renamed["path"]),
            (&json!("keep.txt"), &json!("kept.txt"))
        );
        assert_eq!(
            repo.run("branchCompare", json!({ "baseRef": "nope" }))["summary"]["status"],
            "invalid-base"
        );
    }

    #[test]
    fn discards_only_what_was_named() {
        let repo = Repo::new();
        repo.write("src/a.txt", "changed");
        repo.write("keep.txt", "changed too");
        repo.write("new.txt", "new");
        repo.run(
            "bulkDiscard",
            json!({ "filePaths": ["src/a.txt", "new.txt"] }),
        );
        assert_eq!(repo.entries(), [change("keep.txt", "unstaged", "modified")]);
        assert_eq!(
            std::fs::read_to_string(repo.0.join("src/a.txt")).unwrap(),
            "one\ntwo\n"
        );
    }

    #[test]
    fn reports_conflicts() {
        let repo = Repo::new();
        repo.git(&["switch", "-q", "-c", "topic"]);
        repo.write("keep.txt", "topic\n");
        repo.git(&["commit", "-q", "-a", "-m", "topic"]);
        repo.git(&["switch", "-q", "main"]);
        repo.write("keep.txt", "main\n");
        repo.git(&["commit", "-q", "-a", "-m", "main"]);
        assert_eq!(
            repo.run("cherryPick", json!({ "commitId": "topic" }))["outcome"],
            "conflicted"
        );
        let status = repo.run("status", json!({}));
        assert_eq!(status["conflictOperation"], "cherry-pick");
        assert_eq!(status["entries"][0]["conflictKind"], "both_modified");
        repo.run("sequencerAbort", json!({ "operation": "cherry-pick" }));
        assert_eq!(repo.run("conflictOperation", json!({})), "unknown");
    }

    #[test]
    fn stages_no_signs_of_a_conflict_unasked() {
        let repo = Repo::new();
        for (branch, text) in [("other", "theirs\n"), ("main", "ours\n")] {
            if branch == "other" {
                repo.git(&["switch", "-q", "-c", "other"]);
            } else {
                repo.git(&["switch", "-q", "main"]);
            }
            repo.write("keep.txt", text);
            repo.write("src/a.txt", text);
            repo.git(&["commit", "-q", "-a", "-m", branch]);
        }
        assert!(git(&repo.0, ["merge", "-q", "other"]).is_err());
        // One is settled, though not tidy. In the other a single sign was overlooked.
        repo.write("keep.txt", "both  \n");
        repo.write("src/a.txt", "ours\n=======\ntheirs\n");
        let paths = json!(["keep.txt", "src/a.txt"]);
        let careful = json!({ "filePaths": paths, "refuseSigns": true });
        let told = repo.run("bulkStage", careful);
        assert_eq!(told, json!({ "signs": ["src/a.txt"] }));
        let unmerged = || git(&repo.0, ["ls-files", "--unmerged"]).unwrap();
        assert!(unmerged().contains("keep.txt"));
        repo.run(
            "bulkStage",
            json!({ "filePaths": ["keep.txt"], "refuseSigns": true }),
        );
        assert!(!unmerged().contains("keep.txt"));
        repo.run("bulkStage", json!({ "filePaths": paths }));
        assert_eq!(unmerged(), "");
    }

    #[test]
    fn gives_a_renamed_file_its_name_back() {
        let repo = Repo::new();
        repo.git(&["mv", "keep.txt", "new.txt"]);
        let both = json!(["new.txt", "keep.txt"]);
        repo.run(
            "bulkDiscard",
            json!({ "filePaths": both, "stagedPaths": both }),
        );
        assert!(repo.0.join("keep.txt").exists() && !repo.0.join("new.txt").exists());
        assert!(repo.entries().is_empty());
    }

    #[test]
    fn settles_conflicts_only_once() {
        let repo = Repo::new();
        repo.write("gone.txt", "one\n");
        repo.git(&["add", "."]);
        repo.git(&["commit", "-q", "-m", "second"]);
        repo.git(&["switch", "-q", "-c", "other"]);
        repo.write("keep.txt", "theirs\n");
        repo.git(&["rm", "-q", "gone.txt"]);
        repo.git(&["commit", "-q", "-a", "-m", "theirs"]);
        repo.git(&["switch", "-q", "main"]);
        repo.write("keep.txt", "ours\n");
        repo.write("gone.txt", "one\ntwo\n");
        repo.git(&["commit", "-q", "-a", "-m", "ours"]);
        assert!(git(&repo.0, ["merge", "-q", "other"]).is_err());
        let settle = |path: &str, resolution: &str| {
            let request = json!({ "filePath": path, "resolution": resolution });
            run(&repo.0, "resolveConflict", &request)
        };
        let read = |path: &str| std::fs::read_to_string(repo.0.join(path)).ok();
        settle("keep.txt", "ours").unwrap();
        assert_eq!(read("keep.txt").as_deref(), Some("ours\n"));
        // Nobody has a version of it any more, which does not mean that it was deleted.
        assert!(settle("keep.txt", "theirs").is_err() && settle("keep.txt", "delete").is_err());
        assert_eq!(read("keep.txt").as_deref(), Some("ours\n"));
        settle("gone.txt", "theirs").unwrap();
        assert_eq!(read("gone.txt"), None);
        assert_eq!(repo.entries().len(), 1);
    }

    #[test]
    fn reads_blame() {
        let repo = Repo::new();
        repo.write("src/a.txt", "one\n2\n");
        repo.git(&["commit", "-q", "-a", "-m", "second"]);
        let blame = repo.run("blame", json!({ "filePath": "src/a.txt" }));
        assert_eq!(blame["commits"].as_array().unwrap().len(), 2);
        assert_eq!(blame["ranges"].as_array().unwrap().len(), 6);
        assert_eq!(
            (&blame["ranges"][0], &blame["ranges"][3]),
            (&json!(1), &json!(2))
        );
        assert_eq!(
            repo.run("blame", json!({ "filePath": "none" }))["kind"],
            "untracked"
        );
    }

    #[test]
    fn finds_the_web_page_of_a_remote() {
        for remote in [
            "git@github.com:a/b.git",
            "https://x@github.com/a/b.git",
            "ssh://git@github.com/a/b",
        ] {
            assert_eq!(
                web_address(remote).as_deref(),
                Some("https://github.com/a/b"),
                "{remote}"
            );
        }
    }
}
