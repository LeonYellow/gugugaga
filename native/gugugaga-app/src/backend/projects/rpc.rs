//! Runtime RPC methods (`runtime:call`) and streams (`runtime:subscribe`) for projects,
//! repositories, worktrees, project groups, folder workspaces, cleanup, disk space, and local git helpers.

use serde_json::{json, Value};
use std::path::PathBuf;

use super::super::programs::git;
use super::super::runtime::Stream;
use super::super::{now, Answer, Backend};
use super::{base_sync, cleanup, groups, hooks, multi_repo, rename, space, worktrees};

fn repo_id_from_selector(backend: &Backend, params: &Value) -> Result<String, String> {
    let raw = params["repo"].as_str().unwrap_or_default();
    let repo = backend.projects.named_repo(raw)?;
    Ok(repo["id"].as_str().unwrap_or_default().to_owned())
}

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

/// Handles `runtime:call` methods for this area. Leaves `repo.list`, `repo.add`, `worktree.list`,
/// `worktree.show`, `worktree.create`, `worktree.set`, `worktree.rm` to `methods.rs`.
pub fn call(backend: &Backend, method: &str, params: &Value) -> Option<Answer> {
    let (group, action) = method.split_once('.')?;
    match group {
        "repo" => repo(backend, action, params),
        "project" => project(backend, action, params),
        "projectHostSetup" => host_setup(backend, action, params),
        "projectGroup" => project_group(backend, action, params),
        "folderWorkspace" => folder_workspace(backend, action, params),
        "worktree" => worktree(backend, action, params),
        "workspaceCleanup" => workspace_cleanup(backend, action, params),
        "workspaceSpace" => workspace_space(backend, action, params),
        "git" => git_extra(backend, action, params),
        _ => None,
    }
}

pub fn subscribe(backend: &Backend, stream: &Stream) -> Option<Result<(), String>> {
    match stream.method.as_str() {
        "workspaceCleanup.scanStream" => Some(cleanup::subscribe_scan_stream(backend, stream)),
        "workspaceSpace.analyzeStream" => Some(space::subscribe_analyze_stream(backend, stream)),
        _ => None,
    }
}

fn repo(backend: &Backend, action: &str, params: &Value) -> Option<Answer> {
    Some(match action {
        "hooks" | "hooksCheck" => (|| {
            let repo_id = repo_id_from_selector(backend, params)?;
            let mut args = json!({ "repoId": repo_id });
            if !params["background"].is_null() {
                args["background"] = params["background"].clone();
            }
            if !params["createSource"].is_null() {
                args["createSource"] = params["createSource"].clone();
            }
            backend.request("hooks:check", args)
        })(),
        "setupScriptImports" => (|| {
            let repo_id = repo_id_from_selector(backend, params)?;
            backend.request(
                "hooks:inspectSetupScriptImports",
                json!({ "repoId": repo_id }),
            )
        })(),
        "issueCommandRead" => (|| {
            let repo_id = repo_id_from_selector(backend, params)?;
            backend.request(
                "hooks:readIssueCommand",
                json!({ "repoId": repo_id, "wakeWslDistro": params["wakeWslDistro"] }),
            )
        })(),
        "issueCommandWrite" => (|| {
            let repo_id = repo_id_from_selector(backend, params)?;
            backend.request(
                "hooks:writeIssueCommand",
                json!({ "repoId": repo_id, "content": params["content"] }),
            )?;
            Ok(json!({ "saved": true }))
        })(),
        "sparsePresets" => (|| {
            let repo_id = repo_id_from_selector(backend, params)?;
            let presets = worktrees::list_sparse_presets(&backend.projects, &repo_id);
            Ok(json!({ "presets": presets }))
        })(),
        "saveSparsePreset" => (|| {
            let repo_id = repo_id_from_selector(backend, params)?;
            let preset = worktrees::save_sparse_preset(
                &backend.projects,
                backend,
                &json!({
                    "repoId": repo_id,
                    "id": params["id"],
                    "name": params["name"],
                    "directories": params["directories"],
                }),
            )?;
            Ok(json!({ "preset": preset }))
        })(),
        "removeSparsePreset" => (|| {
            let repo_id = repo_id_from_selector(backend, params)?;
            worktrees::remove_sparse_preset(
                &backend.projects,
                backend,
                &repo_id,
                params["presetId"].as_str().unwrap_or_default(),
            )?;
            Ok(json!({ "removed": true }))
        })(),
        "show" => (|| {
            let repo = backend
                .projects
                .named_repo(params["repo"].as_str().unwrap_or_default())?;
            Ok(json!({ "repo": repo }))
        })(),
        "update" => (|| {
            let repo_id = repo_id_from_selector(backend, params)?;
            let repo = backend.request(
                "repos:update",
                json!({ "repoId": repo_id, "updates": params["updates"] }),
            )?;
            Ok(json!({ "repo": repo }))
        })(),
        "setHidden" => (|| {
            let repo_id = repo_id_from_selector(backend, params)?;
            let hidden = params["hidden"] == true;
            let hidden_at = if hidden { json!(now()) } else { Value::Null };
            let repo = backend.request(
                "repos:update",
                json!({ "repoId": repo_id, "updates": { "hiddenAt": hidden_at } }),
            )?;
            Ok(json!({ "repo": repo, "hostId": super::host(&repo), "hidden": hidden }))
        })(),
        "setBaseRef" => (|| {
            let repo_id = repo_id_from_selector(backend, params)?;
            let repo = backend.request(
                "repos:update",
                json!({ "repoId": repo_id, "updates": { "worktreeBaseRef": params["ref"] } }),
            )?;
            Ok(json!({ "repo": repo }))
        })(),
        "rm" => (|| {
            let repo_id = repo_id_from_selector(backend, params)?;
            backend.request("repos:removeForHost", json!({ "repoId": repo_id }))?;
            Ok(json!({ "removed": true }))
        })(),
        "reorder" => backend.request("repos:reorder", params.clone()),
        "create" => backend.request("repos:create", params.clone()),
        "defaultCreateParent" => {
            Ok(json!({ "parentPath": backend.home.join("gugugaga/projects") }))
        }
        "gitAvailable" => Ok(json!({ "available": super::super::programs::find("git").is_some() })),
        "clone" | "cloneCancellable" => backend
            .request("repos:clone", params.clone())
            .map(|repo| json!({ "repo": repo })),
        "cloneCancel" => {
            let _ = backend.request("repos:cloneAbort", json!({}));
            Ok(json!({ "cancelled": true }))
        }
        "checkCloneTarget" => backend
            .request("repos:checkCloneTarget", params.clone())
            .map(|target| json!({ "target": target })),
        "baseRefDefault" => (|| {
            let repo_id = repo_id_from_selector(backend, params)?;
            backend.request("repos:getBaseRefDefault", json!({ "repoId": repo_id }))
        })(),
        "searchRefs" => (|| {
            let repo_id = repo_id_from_selector(backend, params)?;
            let refs = backend.request(
                "repos:searchBaseRefs",
                json!({ "repoId": repo_id, "query": params["query"], "limit": params["limit"] }),
            )?;
            Ok(json!({ "refs": refs }))
        })(),
        _ => return None,
    })
}

fn project(backend: &Backend, action: &str, params: &Value) -> Option<Answer> {
    Some(match action {
        "list" => Ok(json!({ "projects": multi_repo::list_projects(backend) })),
        "readInlineIcons" => Ok(json!({ "icons": {} })),
        "update" => Ok(json!({
            "project": multi_repo::update_project(
                backend,
                params["projectId"].as_str().unwrap_or_default(),
                &params["updates"],
            )
        })),
        "listSecretBindings" => Ok(json!({
            "bindings": multi_repo::list_secret_bindings(backend, params["projectId"].as_str().unwrap_or_default())
        })),
        "setSecretBinding" => {
            multi_repo::set_secret_binding(backend, params).map(|b| json!({ "binding": b }))
        }
        "deleteSecretBinding" => Ok(json!({
            "deleted": multi_repo::delete_secret_binding(
                backend,
                params["projectId"].as_str().unwrap_or_default(),
                params["name"].as_str().unwrap_or_default(),
            )
        })),
        "checkSecretsReadiness" => Ok(multi_repo::check_secrets_readiness(backend, params)),
        _ => return None,
    })
}

fn host_setup(backend: &Backend, action: &str, params: &Value) -> Option<Answer> {
    Some(match action {
        "list" => Ok(json!({ "setups": multi_repo::list_host_setups(backend) })),
        "create" => multi_repo::create_host_setup(backend, params).map(|r| json!({ "result": r })),
        "setupExistingFolder" => {
            multi_repo::setup_existing_folder(backend, params).map(|r| json!({ "result": r }))
        }
        "update" => multi_repo::update_host_setup(backend, params).map(|r| json!({ "result": r })),
        "delete" => multi_repo::delete_host_setup(backend, params).map(|r| json!({ "result": r })),
        _ => return None,
    })
}

fn project_group(backend: &Backend, action: &str, params: &Value) -> Option<Answer> {
    Some(match action {
        "list" => Ok(json!({ "groups": groups::list_groups(backend) })),
        "checkHooks" => Ok(groups::check_group_hooks(
            backend,
            params["groupId"].as_str().unwrap_or_default(),
        )),
        "create" => groups::create_group(backend, params).map(|g| json!({ "group": g })),
        "update" => Ok(json!({
            "group": groups::update_group(backend, params["groupId"].as_str().unwrap_or_default(), &params["updates"])
        })),
        "updateMany" => Ok(json!({
            "groups": groups::update_many_groups(backend, &params["mutations"])
        })),
        "delete" => Ok(
            json!({ "deleted": groups::delete_group(backend, params["groupId"].as_str().unwrap_or_default()) }),
        ),
        "moveProject" => (|| {
            let repo_id = repo_id_from_selector(backend, params)?;
            Ok(json!({
                "repo": groups::move_project_to_group(backend, &repo_id, params["groupId"].as_str(), params["order"].as_u64())
            }))
        })(),
        "scanNested" => {
            let root = super::expand(params["path"].as_str().unwrap_or_default(), &backend.home);
            Ok(groups::scan_nested_repos(
                &root,
                4,
                200,
                Some(15_000),
                None,
                |_| {},
            ))
        }
        "importNested" => groups::import_nested_repos(backend, params),
        _ => return None,
    })
}

fn folder_workspace(backend: &Backend, action: &str, params: &Value) -> Option<Answer> {
    Some(match action {
        "list" => Ok(json!({ "folderWorkspaces": groups::list_folder_workspaces(backend) })),
        "show" => Ok(json!({
            "folderWorkspace": groups::find_folder_workspace(
                backend,
                params["folderWorkspaceId"].as_str().unwrap_or_default(),
            )
        })),
        "create" => groups::create_folder_workspace(backend, params),
        "update" => Ok(json!({
            "folderWorkspace": groups::update_folder_workspace(
                backend,
                params["folderWorkspaceId"].as_str().unwrap_or_default(),
                &params["updates"],
            )
        })),
        "delete" => groups::delete_folder_workspace(
            backend,
            params["folderWorkspaceId"].as_str().unwrap_or_default(),
            params,
        ),
        "getPathStatus" => Ok(json!({ "status": groups::folder_path_status(backend, params) })),
        _ => return None,
    })
}

fn worktree(backend: &Backend, action: &str, params: &Value) -> Option<Answer> {
    Some(match action {
        "runApprovedSetup" => (|| {
            let wid = worktree_id_from_selector(backend, params)?;
            let hash = params["approvedSetupHash"].as_str().unwrap_or_default();
            hooks::run_approved_setup(backend, &wid, hash)
        })(),
        "detectedList" => (|| {
            let repo_id = repo_id_from_selector(backend, params)?;
            backend.request("worktrees:listDetected", json!({ "repoId": repo_id }))
        })(),
        "ps" => {
            let limit = params["limit"].as_u64().unwrap_or(500) as usize;
            let all: Vec<Value> = backend
                .projects
                .all_workspaces()
                .into_iter()
                .take(limit)
                .collect();
            Ok(json!({ "worktrees": all }))
        }
        "listRetiredNames" => (|| {
            let repo_id = repo_id_from_selector(backend, params)?;
            Ok(rename::retired_names_for(backend, &repo_id))
        })(),
        "lineageList" => Ok(worktrees::list_lineage(&backend.projects)),
        "persistSortOrder" => {
            let _ = backend.request("worktrees:persistSortOrder", params.clone());
            Ok(json!({ "persisted": true }))
        }
        "prefetchCreateBase" => (|| {
            let repo_id = repo_id_from_selector(backend, params)?;
            let _ = backend.request("worktrees:prefetchCreateBase", json!({ "repoId": repo_id }));
            Ok(Value::Null)
        })(),
        "previewNestedRemoval" => (|| {
            let wid = worktree_id_from_selector(backend, params)?;
            worktrees::preview_nested_removal(&backend.projects, &wid)
        })(),
        "forceDeleteBranch" => (|| {
            let wid = worktree_id_from_selector(backend, params)?;
            backend.request(
                "worktrees:forceDeletePreservedBranch",
                json!({ "worktreeId": wid, "branchName": params["branchName"] }),
            )
        })(),
        "resolvePrBase" => (|| {
            let repo_id = repo_id_from_selector(backend, params)?;
            let mut args = params.clone();
            args["repoId"] = json!(repo_id);
            worktrees::resolve_review_base(&backend.projects, &args, false)
        })(),
        "resolveMrBase" => (|| {
            let repo_id = repo_id_from_selector(backend, params)?;
            let mut args = params.clone();
            args["repoId"] = json!(repo_id);
            worktrees::resolve_review_base(&backend.projects, &args, true)
        })(),
        "sleep" => (|| {
            let wid = worktree_id_from_selector(backend, params)?;
            let outcomes = worktrees::sleep_workspaces(
                backend,
                &json!({
                    "targets": [{ "worktreeId": wid, "terminalHost": { "kind": "self" }, "chatHosts": [] }],
                    "markChatsAsleep": params["markChatsAsleep"],
                }),
            );
            Ok(outcomes.into_iter().next().unwrap_or_else(
                || json!({ "worktreeId": wid, "chatFailed": false, "receipts": [] }),
            ))
        })(),
        "activate" => (|| {
            let wid = worktree_id_from_selector(backend, params)?;
            backend.emit_all("ui:activateWorktree", &json!([{ "worktreeId": wid }]));
            Ok(json!({ "activated": true, "worktreeId": wid }))
        })(),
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
        "resolveCallerParent" => Ok(json!({ "parent": Value::Null })),
        "releaseBotHome" => Ok(json!({ "released": false })),
        "adoptProvisionedRoot" => Err("Provisioned roots require a remote host runtime.".into()),
        "autoName.availability" => Ok(rename::retry_availability(
            backend,
            params["worktreeId"].as_str().unwrap_or_default(),
        )),
        "autoName.retry" => Ok(rename::retry_now(
            backend,
            params["worktreeId"].as_str().unwrap_or_default(),
        )),
        "autoName.dismiss" => Ok(rename::dismiss(
            backend,
            params["worktreeId"].as_str().unwrap_or_default(),
        )),
        "autoName.wait" => Ok(rename::wait_attempt(
            backend,
            params["worktreeId"].as_str().unwrap_or_default(),
            params["attemptId"].as_u64().unwrap_or(0),
        )),
        _ => return None,
    })
}

fn workspace_cleanup(backend: &Backend, action: &str, params: &Value) -> Option<Answer> {
    Some(match action {
        "scan" => Ok(cleanup::scan(backend, params, None, |_| {})),
        "getCachedScan" => Ok(backend.projects.cleanup.cached_scan_value()),
        "preview" => Ok(cleanup::preview(backend, params)),
        "runNow" => Ok(cleanup::run_now(
            backend,
            params["trigger"].as_str().unwrap_or("run-now"),
            None,
            &params["knownLocalFiles"],
        )),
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
        "releaseCodexHistoryDiskUsage" => Ok(json!({ "released": true })),
        "gugugagaChatHistoryDiskUsage" => Ok(cleanup::chat_history_disk_usage(backend)),
        "oldGugugagaChats" => Ok(cleanup::preview_old_chats(backend)),
        "deleteOldGugugagaChats" => Ok(cleanup::delete_old_chats(
            backend,
            params["previewId"].as_str().unwrap_or_default(),
        )),
        _ => return None,
    })
}

fn workspace_space(backend: &Backend, action: &str, params: &Value) -> Option<Answer> {
    Some(match action {
        "analyze" => {
            let scan_id = params["scanId"].as_str().unwrap_or_default().to_owned();
            Ok(space::analyze(backend, &scan_id, |_| {}))
        }
        "cancel" => Ok(json!({ "cancelled": space::cancel(backend) })),
        "getCachedAnalysis" => Ok(space::cached_analysis(backend)),
        "getAnalysisPage" => Ok(space::analysis_page(backend, params)),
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
        "switchBranch" | "checkout" => Some((|| {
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
        "taskFolderStatus" => Some(multi_repo::multi_repo_status(backend, params)),
        "taskFolderCommitMember" => Some(multi_repo::commit_companion_member(backend, params)),
        "taskFolderPushMember" | "taskFolderPushReviewedMember" => {
            Some(multi_repo::push_companion_member(backend, params))
        }
        "taskFolderMemberDiff" => Some(multi_repo::companion_file_diff(params)),
        _ => None,
    }
}
