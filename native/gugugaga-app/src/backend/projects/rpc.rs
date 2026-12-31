//! Runtime RPC methods (`runtime:call`) for projects, worktrees, cleanup, and local git helpers.

use serde_json::{json, Value};
use std::path::PathBuf;

use super::super::programs::git;
use super::super::runtime::Stream;
use super::super::{Answer, Backend};
use super::{base_sync, cleanup, groups};

fn worktree_id_from_selector(backend: &Backend, params: &Value) -> Result<String, String> {
    let raw = params["worktree"]
        .as_str()
        .or_else(|| params["worktree"]["selector"].as_str())
        .or_else(|| params["worktreeId"].as_str())
        .unwrap_or_default();
    if let Some(stripped) = raw.strip_prefix("id:") {
        if stripped.starts_with("folder:") || stripped.contains("::") {
            return Ok(stripped.to_owned());
        }
    }
    if raw.starts_with("folder:") {
        return Ok(raw.to_owned());
    }
    let ws = backend.projects.named_workspace(raw)?;
    Ok(ws["id"].as_str().unwrap_or_default().to_owned())
}

/// Handles live `runtime:call` methods for projects, cleanup, and local git branch sync.
pub fn call(backend: &Backend, method: &str, params: &Value) -> Option<Answer> {
    let (group, action) = method.split_once('.')?;
    match group {
        "repo" => repo(backend, action, params),
        "projectGroup" => project_group(backend, action, params),
        "worktree" => worktree(backend, action, params),
        "workspaceCleanup" => workspace_cleanup(backend, action, params),
        "git" => git_extra(backend, action, params),
        _ => None,
    }
}

pub fn subscribe(_backend: &Backend, _stream: &Stream) -> Option<Result<(), String>> {
    None
}

fn repo(backend: &Backend, action: &str, params: &Value) -> Option<Answer> {
    Some(match action {
        "show" => (|| {
            let repo = backend
                .projects
                .named_repo(params["repo"].as_str().unwrap_or_default())?;
            Ok(json!({ "repo": repo }))
        })(),
        "clone" => backend
            .request("repos:clone", params.clone())
            .map(|repo| json!({ "repo": repo })),
        _ => return None,
    })
}

fn project_group(backend: &Backend, action: &str, params: &Value) -> Option<Answer> {
    Some(match action {
        "update" => Ok(json!({
            "group": groups::update_group(
                backend,
                params["groupId"].as_str().unwrap_or_default(),
                &params["updates"],
            )
        })),
        _ => return None,
    })
}

fn worktree(backend: &Backend, action: &str, params: &Value) -> Option<Answer> {
    Some(match action {
        "archive" | "restore" => (|| {
            let wid = worktree_id_from_selector(backend, params)?;
            let archived = action == "archive";
            backend
                .projects
                .change_details(&wid, &json!({ "isArchived": archived }));
            if let Some((repo_id, _)) = wid.split_once("::") {
                backend.emit_all("worktrees:changed", &json!([{ "repoId": repo_id }]));
            }
            Ok(json!({ "worktreeId": wid, "isArchived": archived }))
        })(),
        _ => return None,
    })
}

fn workspace_cleanup(backend: &Backend, action: &str, params: &Value) -> Option<Answer> {
    Some(match action {
        "preview" => Ok(cleanup::preview(backend, params)),
        "applyRules" => Ok(cleanup::apply_rules(backend, params)),
        "report" => Ok(cleanup::report(backend)),
        "reportUnsavedEditors" => {
            let reporter = params["reporterId"].as_str().unwrap_or("local");
            let ids: Vec<String> = params["worktreeIds"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            Ok(cleanup::report_unsaved_editors(backend, reporter, &ids))
        }
        "codexHistoryDiskUsage" => Ok(cleanup::codex_history_disk_usage(backend)),
        "gugugagaChatHistoryDiskUsage" => Ok(cleanup::chat_history_disk_usage(backend)),
        _ => return None,
    })
}

/// The checkout a request is about: the one of a workspace, or a folder on this or another computer.
fn checkout(backend: &Backend, params: &Value) -> Result<PathBuf, String> {
    if let Some(folder) = params["worktreePath"].as_str() {
        return Ok(PathBuf::from(folder));
    }
    let named = params["worktree"].as_str().unwrap_or_default();
    let found = backend.projects.named_workspace(named)?;
    let folder = found["path"].as_str().unwrap_or_default();
    Ok(PathBuf::from(folder))
}

fn git_extra(backend: &Backend, action: &str, params: &Value) -> Option<Answer> {
    match action {
        "localBranches" => Some((|| {
            let folder = checkout(backend, params)?;
            let current = git(&folder, ["symbolic-ref", "--short", "-q", "HEAD"]).ok();
            let listed = git(
                &folder,
                [
                    "for-each-ref",
                    "--sort=-committerdate",
                    "--format=%(refname:short)",
                    "refs/heads",
                ],
            )
            .unwrap_or_default();
            let branches: Vec<Value> = listed
                .lines()
                .filter(|l| !l.is_empty())
                .map(|name| json!({ "name": name, "current": current.as_deref() == Some(name) }))
                .collect();
            Ok(json!({ "branches": branches, "currentBranch": current }))
        })()),
        "switchBranch" => Some((|| {
            let folder = checkout(backend, params)?;
            let branch = params["branch"].as_str().unwrap_or_default();
            if params["detached"] == true {
                git(&folder, ["checkout", "--detach", branch])?;
            } else if params["track"] == true {
                git(&folder, ["switch", "--track", branch])?;
            } else {
                git(&folder, ["switch", branch])?;
            }
            backend.git_changed(&folder.to_string_lossy());
            let head = git(&folder, ["rev-parse", "HEAD"]).ok();
            Ok(json!({ "switched": true, "branch": branch, "headOid": head }))
        })()),
        "localBaseBranchSyncStatus" => {
            Some(checkout(backend, params).map(|it| base_sync::status(&it)))
        }
        "syncLocalBaseBranch" => {
            Some(checkout(backend, params).and_then(|it| base_sync::sync(&it, params)))
        }
        "undoLocalBaseBranchSync" => {
            Some(checkout(backend, params).and_then(|it| base_sync::undo(&it, params)))
        }
        _ => None,
    }
}
