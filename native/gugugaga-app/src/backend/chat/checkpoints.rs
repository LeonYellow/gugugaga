//! Turn-level Shadow Git Index checkpoints.
//!
//! Captures working-tree snapshots into a per-chat shadow index and hidden
//! `refs/gugugaga/checkpoints/<chat_id>/<turn_id>-<phase>` refs without ever touching the user's
//! real `.git/index`, `HEAD`, or branch state.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use super::super::finish::{self, Ended};
use super::super::programs::{git_command, git_with_input};

const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_OUTPUT: usize = 8 << 20;
const MAX_FILES: usize = 60;
const MAX_FILE_DIFF: usize = 16 << 10;
const MAX_TOTAL_DIFF: usize = 256 << 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub repo_root: PathBuf,
    pub tree: String,
}

fn sanitize_name(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn shadow_index_path(state_dir: &Path, chat_id: &str) -> PathBuf {
    state_dir
        .join("checkpoints")
        .join(format!("{}.index", sanitize_name(chat_id)))
}

fn run_git_env(
    cwd: &Path,
    args: &[&str],
    extra_env: &[(&str, &str)],
    reads: bool,
) -> Result<Vec<u8>, String> {
    let mut full_args = Vec::with_capacity(args.len() + 4);
    full_args.extend(["-c", "core.autocrlf=false", "-c", "core.safecrlf=false"]);
    full_args.extend_from_slice(args);
    let mut cmd = git_command(cwd, &full_args, reads);
    cmd.env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_AUTHOR_NAME", "GuguGaga")
        .env("GIT_AUTHOR_EMAIL", "checkpoint@gugugaga.local")
        .env("GIT_COMMITTER_NAME", "GuguGaga")
        .env("GIT_COMMITTER_EMAIL", "checkpoint@gugugaga.local")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let child = cmd
        .spawn()
        .map_err(|err| format!("git could not be started: {err}"))?;
    let started = Instant::now();
    let ended = finish::wait(child, MAX_OUTPUT, |_: &Ended| started.elapsed() > TIMEOUT)
        .map_err(|err| format!("git failed: {err}"))?;
    let Some(status) = ended.status else {
        return Err("git timed out.".into());
    };
    if status.success() {
        return Ok(ended.stdout);
    }
    let stderr = String::from_utf8_lossy(&ended.stderr).trim().to_owned();
    let stdout = String::from_utf8_lossy(&ended.stdout).trim().to_owned();
    Err(if stderr.is_empty() { stdout } else { stderr })
}

fn resolve_repo(folder: &Path) -> Option<(PathBuf, PathBuf)> {
    if folder.as_os_str().is_empty() || !folder.is_dir() {
        return None;
    }
    let top = run_git_env(folder, &["rev-parse", "--show-toplevel"], &[], true).ok()?;
    let root_str = String::from_utf8_lossy(&top).trim().to_owned();
    if root_str.is_empty() {
        return None;
    }
    let repo_root = PathBuf::from(&root_str);
    repo_root.parent()?;
    let home_path = crate::platform::home_dir();
    if !home_path.as_os_str().is_empty() {
        if repo_root == home_path {
            return None;
        }
        if let (Ok(r), Ok(h)) = (
            std::fs::canonicalize(&repo_root),
            std::fs::canonicalize(&home_path),
        ) {
            if r == h {
                return None;
            }
        }
    }
    let git_dir_out = run_git_env(folder, &["rev-parse", "--git-dir"], &[], true).ok()?;
    let git_dir_raw = PathBuf::from(String::from_utf8_lossy(&git_dir_out).trim());
    let git_dir = if git_dir_raw.is_absolute() {
        git_dir_raw
    } else {
        folder.join(git_dir_raw)
    };
    Some((repo_root, git_dir))
}

fn ensure_shadow_index(state_dir: &Path, chat_id: &str, git_dir: &Path) -> Result<PathBuf, String> {
    let idx = shadow_index_path(state_dir, chat_id);
    if let Some(parent) = idx.parent() {
        std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    if !idx.exists() {
        let real_index = git_dir.join("index");
        if real_index.is_file() {
            let _ = std::fs::copy(&real_index, &idx);
        }
    }
    Ok(idx)
}

fn capture_tree(
    state_dir: &Path,
    chat_id: &str,
    repo_root: &Path,
    git_dir: &Path,
) -> Result<String, String> {
    let idx = ensure_shadow_index(state_dir, chat_id, git_dir)?;
    let idx_str = idx.to_string_lossy().into_owned();
    let env = [("GIT_INDEX_FILE", idx_str.as_str())];
    run_git_env(repo_root, &["add", "-A", "--", "."], &env, false)?;
    let out = run_git_env(repo_root, &["write-tree"], &env, false)?;
    let tree = String::from_utf8_lossy(&out).trim().to_owned();
    if tree.is_empty() {
        return Err("empty tree oid".into());
    }
    Ok(tree)
}

/// Captures a working-tree snapshot into a shadow index and pins it with a hidden ref.
pub fn capture(
    state_dir: &Path,
    chat_id: &str,
    turn_id: &str,
    phase: &str,
    folder: &Path,
) -> Option<Snapshot> {
    let (repo_root, git_dir) = resolve_repo(folder)?;
    let tree = capture_tree(state_dir, chat_id, &repo_root, &git_dir).ok()?;
    let commit_out = run_git_env(
        &repo_root,
        &["commit-tree", &tree, "-m", "gugugaga-checkpoint"],
        &[],
        false,
    )
    .ok()?;
    let commit = String::from_utf8_lossy(&commit_out).trim().to_owned();
    if !commit.is_empty() {
        let ref_name = format!(
            "refs/gugugaga/checkpoints/{}/{}-{}",
            sanitize_name(chat_id),
            sanitize_name(turn_id),
            sanitize_name(phase),
        );
        let _ = run_git_env(&repo_root, &["update-ref", &ref_name, &commit], &[], false);
    }
    Some(Snapshot { repo_root, tree })
}

/// Computes a bounded structured diff between two snapshot tree OIDs.
pub fn diff_trees(repo_root: &Path, pre_tree: &str, post_tree: &str) -> Option<Value> {
    if pre_tree == post_tree {
        return Some(json!({
            "repoRoot": repo_root.to_string_lossy(),
            "preTree": pre_tree,
            "postTree": post_tree,
            "files": [],
            "totalAdded": 0,
            "totalRemoved": 0,
        }));
    }
    let out = run_git_env(
        repo_root,
        &[
            "diff-tree",
            "-r",
            "-p",
            "--no-color",
            "-U3",
            "-M",
            pre_tree,
            post_tree,
        ],
        &[],
        true,
    )
    .ok()?;
    let raw = String::from_utf8_lossy(&out);
    let parsed = parse_diff_output(repo_root, &raw);
    let total_added: usize = parsed
        .iter()
        .filter_map(|f| f["added"].as_u64())
        .sum::<u64>() as usize;
    let total_removed: usize = parsed
        .iter()
        .filter_map(|f| f["removed"].as_u64())
        .sum::<u64>() as usize;
    Some(json!({
        "repoRoot": repo_root.to_string_lossy(),
        "preTree": pre_tree,
        "postTree": post_tree,
        "files": parsed,
        "totalAdded": total_added,
        "totalRemoved": total_removed,
    }))
}

fn parse_diff_output(repo_root: &Path, raw: &str) -> Vec<Value> {
    let mut files = Vec::new();
    let mut total_bytes = 0usize;
    let mut chunks = raw.split("\ndiff --git ");
    let first = chunks.next().unwrap_or_default();
    let mut sections: Vec<&str> = Vec::new();
    if let Some(stripped) = first.strip_prefix("diff --git ") {
        sections.push(stripped);
    } else if let Some(at) = first.find("\ndiff --git ") {
        sections.push(&first[at + 12..]);
    }
    sections.extend(chunks);

    for section in sections {
        if files.len() >= MAX_FILES {
            break;
        }
        let mut lines = section.lines();
        let Some(header) = lines.next() else {
            continue;
        };
        let (old_hdr, new_hdr) = parse_git_diff_header(header);
        let mut rel = if new_hdr != "/dev/null" {
            new_hdr.to_owned()
        } else {
            old_hdr.to_owned()
        };
        let mut status = "modified";
        let mut added = 0usize;
        let mut removed = 0usize;
        let mut body = String::new();
        let mut in_hunk = false;
        let mut binary = false;

        for line in lines {
            if !in_hunk {
                if line.starts_with("new file mode") {
                    status = "added";
                } else if line.starts_with("deleted file mode") {
                    status = "deleted";
                } else if let Some(to) = line.strip_prefix("rename to ") {
                    status = "renamed";
                    rel = strip_quotes(to);
                } else if let Some(from) = line.strip_prefix("rename from ") {
                    status = "renamed";
                    if rel.is_empty() {
                        rel = strip_quotes(from);
                    }
                } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
                    binary = true;
                } else if line.starts_with("@@") {
                    in_hunk = true;
                    push_capped(&mut body, line, MAX_FILE_DIFF);
                }
                continue;
            }
            if let Some(first_b) = line.as_bytes().first() {
                if *first_b == b'+' && !line.starts_with("+++") {
                    added += 1;
                } else if *first_b == b'-' && !line.starts_with("---") {
                    removed += 1;
                }
            }
            push_capped(&mut body, line, MAX_FILE_DIFF);
        }

        if rel.is_empty() {
            continue;
        }
        if binary && body.is_empty() {
            body.push_str("(binary file changed)");
        }
        if total_bytes >= MAX_TOTAL_DIFF {
            body.clear();
        } else if total_bytes + body.len() > MAX_TOTAL_DIFF {
            let room = MAX_TOTAL_DIFF - total_bytes;
            let mut end = room;
            while end > 0 && !body.is_char_boundary(end) {
                end -= 1;
            }
            body.truncate(end);
            body.push_str("\n… (truncated)");
        }
        total_bytes += body.len();
        let abs = repo_root.join(&rel);
        files.push(json!({
            "relativePath": rel,
            "path": abs.to_string_lossy(),
            "status": status,
            "added": added,
            "removed": removed,
            "diff": body,
        }));
    }
    files
}

fn push_capped(buf: &mut String, line: &str, cap: usize) {
    if buf.len() >= cap {
        return;
    }
    let need = line.len() + 1;
    if buf.len() + need <= cap {
        buf.push_str(line);
        buf.push('\n');
    } else {
        buf.push_str("… (truncated)\n");
    }
}

fn parse_git_diff_header(header: &str) -> (String, String) {
    let trimmed = header.trim();
    if let Some((left, right)) = trimmed.split_once(" b/") {
        let old = left.strip_prefix("a/").unwrap_or(left);
        return (strip_quotes(old), strip_quotes(right));
    }
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    if parts.len() >= 2 {
        let old = parts[0].strip_prefix("a/").unwrap_or(parts[0]);
        let new = parts[1].strip_prefix("b/").unwrap_or(parts[1]);
        return (strip_quotes(old), strip_quotes(new));
    }
    (String::new(), String::new())
}

fn strip_quotes(s: &str) -> String {
    s.trim()
        .strip_prefix('"')
        .and_then(|it| it.strip_suffix('"'))
        .map_or_else(|| s.trim().to_owned(), ToOwned::to_owned)
}

/// Restores the working tree to match `target_tree` via a binary-safe patch, leaving `.git/index`
/// and `HEAD` completely untouched.
pub fn restore_to_tree(
    state_dir: &Path,
    chat_id: &str,
    repo_root: &Path,
    target_tree: &str,
) -> Result<bool, String> {
    let (_, git_dir) = resolve_repo(repo_root).ok_or("仓库目录不可用")?;
    let cur_tree = capture_tree(state_dir, chat_id, repo_root, &git_dir)?;
    if cur_tree == target_tree {
        return Ok(false);
    }
    let patch = run_git_env(
        repo_root,
        &[
            "diff-tree",
            "-r",
            "--binary",
            "--full-index",
            "-M",
            &cur_tree,
            target_tree,
        ],
        &[],
        true,
    )?;
    if patch.is_empty() {
        return Ok(false);
    }
    git_with_input(
        repo_root,
        [
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.safecrlf=false",
            "apply",
            "--check",
            "--whitespace=nowarn",
        ],
        &patch,
    )
    .map_err(|err| format!("无法恢复工作区文件：{}", err.message))?;
    git_with_input(
        repo_root,
        [
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.safecrlf=false",
            "apply",
            "--whitespace=nowarn",
        ],
        &patch,
    )
    .map_err(|err| format!("无法恢复工作区文件：{}", err.message))?;
    Ok(true)
}

/// Reverse-applies only the changes introduced between `pre_tree` and `post_tree`.
pub fn revert_turn_patch(
    repo_root: &Path,
    pre_tree: &str,
    post_tree: &str,
) -> Result<bool, String> {
    if pre_tree == post_tree {
        return Ok(false);
    }
    let patch = run_git_env(
        repo_root,
        &[
            "diff-tree",
            "-r",
            "--binary",
            "--full-index",
            "-M",
            pre_tree,
            post_tree,
        ],
        &[],
        true,
    )?;
    if patch.is_empty() {
        return Ok(false);
    }
    if git_with_input(
        repo_root,
        [
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.safecrlf=false",
            "apply",
            "-R",
            "--check",
            "--whitespace=nowarn",
        ],
        &patch,
    )
    .is_err()
    {
        return Err("后续改动与该轮重叠，无法单独逆向撤销该轮文件改动".into());
    }
    git_with_input(
        repo_root,
        [
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.safecrlf=false",
            "apply",
            "-R",
            "--whitespace=nowarn",
        ],
        &patch,
    )
    .map_err(|err| format!("撤销该轮文件改动失败：{}", err.message))?;
    Ok(true)
}

fn tree_changed_names(repo_root: &Path, from_tree: &str, to_tree: &str) -> HashSet<String> {
    if from_tree == to_tree {
        return HashSet::new();
    }
    let Ok(out) = run_git_env(
        repo_root,
        &["diff-tree", "-r", "--name-only", "-z", from_tree, to_tree],
        &[],
        true,
    ) else {
        return HashSet::new();
    };
    out.split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect()
}

type TreeDiffRow = (String, String, usize, usize, bool);

fn tree_status_and_stats(
    repo_root: &Path,
    from_tree: &str,
    to_tree: &str,
) -> Result<Vec<TreeDiffRow>, String> {
    if from_tree == to_tree {
        return Ok(Vec::new());
    }
    let status_out = run_git_env(
        repo_root,
        &["diff-tree", "-r", "--name-status", "-z", from_tree, to_tree],
        &[],
        true,
    )?;
    let num_out = run_git_env(
        repo_root,
        &["diff-tree", "-r", "--numstat", "-z", from_tree, to_tree],
        &[],
        true,
    )?;
    let mut stats: HashMap<String, (usize, usize, bool)> = HashMap::new();
    for entry in num_out.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        let line = String::from_utf8_lossy(entry);
        let mut parts = line.splitn(3, '\t');
        let (Some(a), Some(r), Some(p)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let binary = a == "-" || r == "-";
        stats.insert(
            p.to_owned(),
            (
                a.parse::<usize>().unwrap_or(0),
                r.parse::<usize>().unwrap_or(0),
                binary,
            ),
        );
    }
    let mut raw_tokens = status_out.split(|&b| b == 0).filter(|s| !s.is_empty());
    let mut out = Vec::new();
    while let (Some(st), Some(p)) = (raw_tokens.next(), raw_tokens.next()) {
        let status = String::from_utf8_lossy(st).into_owned();
        let rel = String::from_utf8_lossy(p).into_owned();
        let (added, removed, binary) = stats.get(&rel).copied().unwrap_or((0, 0, false));
        out.push((status, rel, added, removed, binary));
    }
    Ok(out)
}

/// Performs a zero-side-effect file-level safety precheck before rewinding or undoing a turn.
pub fn preview_rewind(
    state_dir: &Path,
    chat_id: &str,
    repo_root: &Path,
    mode: &str,
    pre_tree: &str,
    post_tree: &str,
) -> Result<Value, String> {
    if mode == "conversation" {
        return Ok(json!({
            "mode": "conversation",
            "canApply": true,
            "safeFiles": [],
            "conflictFiles": [],
            "laterModifiedCount": 0,
        }));
    }
    let (real_root, git_dir) = resolve_repo(repo_root).ok_or("仓库目录不可用")?;
    let cur_tree = capture_tree(state_dir, chat_id, &real_root, &git_dir)?;
    let later_changed = tree_changed_names(&real_root, post_tree, &cur_tree);

    let (from_tree, to_tree, reverse) = if mode == "files-only" {
        (pre_tree, post_tree, true)
    } else {
        (cur_tree.as_str(), pre_tree, false)
    };
    let entries = tree_status_and_stats(&real_root, from_tree, to_tree)?;
    if entries.is_empty() {
        return Ok(json!({
            "mode": mode,
            "canApply": true,
            "safeFiles": [],
            "conflictFiles": [],
            "laterModifiedCount": 0,
        }));
    }

    let whole_patch = run_git_env(
        &real_root,
        &[
            "diff-tree",
            "-r",
            "--binary",
            "--full-index",
            from_tree,
            to_tree,
        ],
        &[],
        true,
    )?;
    let whole_ok = whole_patch.is_empty()
        || if reverse {
            git_with_input(
                &real_root,
                ["apply", "-R", "--check", "--whitespace=nowarn"],
                &whole_patch,
            )
            .is_ok()
        } else {
            git_with_input(
                &real_root,
                ["apply", "--check", "--whitespace=nowarn"],
                &whole_patch,
            )
            .is_ok()
        };

    let mut safe_files = Vec::new();
    let mut conflict_files = Vec::new();
    let mut later_modified_count = 0usize;

    for (idx, (raw_status, rel, added, removed, binary)) in entries.into_iter().enumerate() {
        let action = match (reverse, raw_status.chars().next().unwrap_or('M')) {
            (true, 'A') | (false, 'D') => "delete",
            (true, 'D') | (false, 'A') => "recreate",
            _ => "restore",
        };
        let (eff_add, eff_rem) = if reverse {
            (removed, added)
        } else {
            (added, removed)
        };
        let modified_after = later_changed.contains(&rel);
        let file_ok = if whole_ok {
            true
        } else if idx >= 120 {
            false
        } else {
            let fpatch = run_git_env(
                &real_root,
                &[
                    "diff-tree",
                    "-r",
                    "--binary",
                    "--full-index",
                    from_tree,
                    to_tree,
                    "--",
                    &rel,
                ],
                &[],
                true,
            )
            .unwrap_or_default();
            fpatch.is_empty()
                || if reverse {
                    git_with_input(
                        &real_root,
                        ["apply", "-R", "--check", "--whitespace=nowarn"],
                        &fpatch,
                    )
                    .is_ok()
                } else {
                    git_with_input(
                        &real_root,
                        ["apply", "--check", "--whitespace=nowarn"],
                        &fpatch,
                    )
                    .is_ok()
                }
        };
        let abs = real_root.join(&rel);
        let mut item = json!({
            "path": abs.to_string_lossy(),
            "relativePath": rel,
            "action": action,
            "added": eff_add,
            "removed": eff_rem,
            "binary": binary,
            "modifiedAfterTurn": modified_after,
        });
        if modified_after {
            later_modified_count += 1;
        }
        if file_ok {
            safe_files.push(item);
        } else {
            item["reason"] = json!(if modified_after {
                "modified_after_turn"
            } else {
                "patch_conflict"
            });
            conflict_files.push(item);
        }
    }

    let can_apply = whole_ok && conflict_files.is_empty();
    Ok(json!({
        "mode": mode,
        "canApply": can_apply,
        "safeFiles": safe_files,
        "conflictFiles": conflict_files,
        "laterModifiedCount": later_modified_count,
    }))
}

/// Removes a chat's shadow index file and any hidden checkpoint refs inside `folder`'s repository.
pub fn cleanup_chat(state_dir: &Path, chat_id: &str, folder: &Path) {
    let idx = shadow_index_path(state_dir, chat_id);
    let _ = std::fs::remove_file(idx);
    let Some((repo_root, _)) = resolve_repo(folder) else {
        return;
    };
    let prefix = format!("refs/gugugaga/checkpoints/{}/", sanitize_name(chat_id));
    let Ok(out) = run_git_env(
        &repo_root,
        &["for-each-ref", "--format=%(refname)", &prefix],
        &[],
        true,
    ) else {
        return;
    };
    for ref_name in String::from_utf8_lossy(&out).lines() {
        let name = ref_name.trim();
        if !name.is_empty() {
            let _ = run_git_env(&repo_root, &["update-ref", "-d", name], &[], false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::new_id;
    use std::fs;
    use std::process::Command;

    fn init_repo() -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("gugugaga-ckpt-{}", new_id()));
        let state = root.join(".state");
        let repo = root.join("repo");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .current_dir(&repo)
                .args(args)
                .env("GIT_AUTHOR_NAME", "Tester")
                .env("GIT_AUTHOR_EMAIL", "t@example.com")
                .env("GIT_COMMITTER_NAME", "Tester")
                .env("GIT_COMMITTER_EMAIL", "t@example.com")
                .output()
                .unwrap();
            assert!(out.status.success(), "{:?}: {:?}", args, out);
        };
        git(&["init", "-b", "main"]);
        fs::write(repo.join("a.txt"), "line1\nline2\n").unwrap();
        fs::write(repo.join("b.txt"), "hello\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-m", "init"]);
        (root, repo)
    }

    #[test]
    fn captures_diffs_reverts_and_restores_without_touching_index_or_head() {
        let (root, repo) = init_repo();
        let state = root.join(".state");
        let head_before = run_git_env(&repo, &["rev-parse", "HEAD"], &[], true).unwrap();
        let index_before = fs::read(repo.join(".git/index")).unwrap();

        // Pre-existing unstaged edit before Turn 1 must be preserved on rollback to Turn 1 pre.
        fs::write(repo.join("a.txt"), "line1\nuser-edit\n").unwrap();
        let pre1 = capture(&state, "c1", "t1", "pre", &repo).unwrap();

        // Turn 1 simulates a Bash command editing a.txt, deleting b.txt, and creating c.txt.
        fs::write(repo.join("a.txt"), "line1\nturn1-edit\n").unwrap();
        fs::remove_file(repo.join("b.txt")).unwrap();
        fs::write(repo.join("c.txt"), "created-by-bash\n").unwrap();
        let post1 = capture(&state, "c1", "t1", "post", &repo).unwrap();

        // Turn 2 touches a separate file d.txt.
        let pre2 = capture(&state, "c1", "t2", "pre", &repo).unwrap();
        fs::write(repo.join("d.txt"), "turn2-file\n").unwrap();
        let post2 = capture(&state, "c1", "t2", "post", &repo).unwrap();

        let diff1 = diff_trees(&pre1.repo_root, &pre1.tree, &post1.tree).unwrap();
        assert_eq!(diff1["files"].as_array().unwrap().len(), 3);
        assert!(diff1["totalAdded"].as_u64().unwrap() >= 2);
        assert!(diff1["totalRemoved"].as_u64().unwrap() >= 2);

        // Neither real HEAD nor real .git/index was touched.
        assert_eq!(
            run_git_env(&repo, &["rev-parse", "HEAD"], &[], true).unwrap(),
            head_before
        );
        assert_eq!(fs::read(repo.join(".git/index")).unwrap(), index_before);

        // Reverting only Turn 1 undoes a.txt/b.txt/c.txt while preserving Turn 2's d.txt!
        assert!(revert_turn_patch(&pre1.repo_root, &pre1.tree, &post1.tree).unwrap());
        assert_eq!(
            fs::read_to_string(repo.join("a.txt")).unwrap(),
            "line1\nuser-edit\n"
        );
        assert_eq!(fs::read_to_string(repo.join("b.txt")).unwrap(), "hello\n");
        assert!(!repo.join("c.txt").exists());
        assert_eq!(
            fs::read_to_string(repo.join("d.txt")).unwrap(),
            "turn2-file\n"
        );

        // Full restore to post2 brings back Turn 1 + Turn 2 state cleanly.
        assert!(restore_to_tree(&state, "c1", &pre2.repo_root, &post2.tree).unwrap());
        assert_eq!(
            fs::read_to_string(repo.join("a.txt")).unwrap(),
            "line1\nturn1-edit\n"
        );
        assert!(!repo.join("b.txt").exists());
        assert_eq!(
            fs::read_to_string(repo.join("c.txt")).unwrap(),
            "created-by-bash\n"
        );
        assert_eq!(
            fs::read_to_string(repo.join("d.txt")).unwrap(),
            "turn2-file\n"
        );

        // Full restore to pre1 recovers the exact pre-Turn-1 state including user's unstaged edit.
        assert!(restore_to_tree(&state, "c1", &pre1.repo_root, &pre1.tree).unwrap());
        assert_eq!(
            fs::read_to_string(repo.join("a.txt")).unwrap(),
            "line1\nuser-edit\n"
        );
        assert_eq!(fs::read_to_string(repo.join("b.txt")).unwrap(), "hello\n");
        assert!(!repo.join("c.txt").exists());
        assert!(!repo.join("d.txt").exists());

        cleanup_chat(&state, "c1", &repo);
        assert!(!shadow_index_path(&state, "c1").exists());
        let refs = run_git_env(
            &repo,
            &["for-each-ref", "refs/gugugaga/checkpoints/c1/"],
            &[],
            true,
        )
        .unwrap();
        assert!(refs.is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn previews_safe_and_conflicting_files_before_rewind() {
        let (root, repo) = init_repo();
        let state = root.join(".state");

        let pre1 = capture(&state, "c2", "t1", "pre", &repo).unwrap();
        fs::write(repo.join("a.txt"), "turn1-a\nline2\n").unwrap();
        fs::remove_file(repo.join("b.txt")).unwrap();
        fs::write(repo.join("c.txt"), "new-c\n").unwrap();
        let post1 = capture(&state, "c2", "t1", "post", &repo).unwrap();

        // Clean preview before any external modification: all 3 files safe.
        let clean = preview_rewind(
            &state,
            "c2",
            &pre1.repo_root,
            "files-only",
            &pre1.tree,
            &post1.tree,
        )
        .unwrap();
        assert_eq!(clean["canApply"], true);
        assert_eq!(clean["safeFiles"].as_array().unwrap().len(), 3);
        assert_eq!(clean["conflictFiles"].as_array().unwrap().len(), 0);

        // External conflicting edit on a.txt plus unrelated new file d.txt.
        fs::write(repo.join("a.txt"), "external-override\nline2\n").unwrap();
        fs::write(repo.join("d.txt"), "later-file\n").unwrap();

        let partial = preview_rewind(
            &state,
            "c2",
            &pre1.repo_root,
            "files-only",
            &pre1.tree,
            &post1.tree,
        )
        .unwrap();
        assert_eq!(partial["canApply"], false);
        assert_eq!(partial["safeFiles"].as_array().unwrap().len(), 2);
        let conflicts = partial["conflictFiles"].as_array().unwrap();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0]["relativePath"], "a.txt");
        assert_eq!(conflicts[0]["reason"], "modified_after_turn");

        // Full "both" restore preview flags both a.txt and d.txt as modifiedAfterTurn, and can apply.
        let full = preview_rewind(
            &state,
            "c2",
            &pre1.repo_root,
            "both",
            &pre1.tree,
            &post1.tree,
        )
        .unwrap();
        assert_eq!(full["canApply"], true);
        assert_eq!(full["safeFiles"].as_array().unwrap().len(), 4);
        assert!(full["laterModifiedCount"].as_u64().unwrap() >= 2);

        let _ = fs::remove_dir_all(&root);
    }
}
