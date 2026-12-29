//! Worktree lineage, workspace sleep/wake, sparse checkout presets, nested removal preview,
//! and pull/merge request base branch resolution.

use serde_json::{json, Value};
use std::path::Path;

use super::super::layout::Place;
use super::super::programs::git;
use super::super::{new_id, now, Answer, Backend};
use super::worktrees::checkouts;
use super::{root, Projects};

// ---- Lineage ----

pub(crate) fn record_lineage(
    projects: &Projects,
    child_id: &str,
    child_instance: &str,
    parent_key: &str,
    stamp: u64,
) -> (Value, Value) {
    let child_key = format!("worktree:{child_id}");
    if parent_key == child_key || parent_key == child_id {
        return (Value::Null, Value::Null);
    }
    let normalized_parent_key =
        if parent_key.starts_with("worktree:") || parent_key.starts_with("folder:") {
            parent_key.to_owned()
        } else {
            format!("worktree:{parent_key}")
        };
    let parent_wt_id = normalized_parent_key.strip_prefix("worktree:");
    let parent_instance = parent_wt_id
        .and_then(|pid| {
            projects.workspace_details(pid)["instanceId"]
                .as_str()
                .map(str::to_owned)
        })
        .or_else(|| {
            normalized_parent_key
                .strip_prefix("folder:")
                .map(str::to_owned)
        });

    let wt_lineage = parent_wt_id.map(|pid| {
        json!({
            "worktreeId": child_id,
            "worktreeInstanceId": child_instance,
            "parentWorktreeId": pid,
            "parentWorktreeInstanceId": parent_instance.clone().unwrap_or_default(),
            "origin": "manual",
            "capture": { "source": "manual-action", "confidence": "explicit" },
            "createdAt": stamp,
        })
    });
    let ws_lineage = json!({
        "childWorkspaceKey": child_key,
        "childInstanceId": child_instance,
        "parentWorkspaceKey": normalized_parent_key,
        "parentInstanceId": parent_instance,
        "origin": "manual",
        "capture": { "source": "manual-action", "confidence": "explicit" },
        "createdAt": stamp,
    });
    projects.all.change(|all| {
        if !all["lineage"].is_object() {
            all["lineage"] = json!({});
        }
        if !all["workspaceLineage"].is_object() {
            all["workspaceLineage"] = json!({});
        }
        // Below a folder it is no longer below the workspace it was made from.
        match &wt_lineage {
            Some(own) => all["lineage"][child_id] = own.clone(),
            None => {
                all["lineage"].as_object_mut().map(|it| it.remove(child_id));
            }
        }
        all["workspaceLineage"][&child_key] = ws_lineage.clone();
    });
    projects.bump_sequence();
    (wt_lineage.unwrap_or(Value::Null), ws_lineage)
}

pub fn list_lineage(projects: &Projects) -> Value {
    let all = projects.all.read();
    let lineage = if all["lineage"].is_object() {
        all["lineage"].clone()
    } else {
        json!({})
    };
    let ws_lineage = if all["workspaceLineage"].is_object() {
        all["workspaceLineage"].clone()
    } else {
        json!({})
    };
    json!({
        "lineage": lineage,
        "workspaceLineage": ws_lineage,
        "crossStoreLineage": {},
        "installationId": all["installationId"],
        "revision": format!("{}:{}", projects.epoch, projects.seq()),
    })
}

pub fn update_lineage(projects: &Projects, backend: &Backend, args: &Value) -> Value {
    let wt_id = args["worktreeId"].as_str().unwrap_or_default();
    let child_key = format!("worktree:{wt_id}");
    if let Some(expected_parent) = args["ifParentWorkspace"].as_str() {
        let cur = projects.all.read()["workspaceLineage"][&child_key]["parentWorkspaceKey"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if cur != expected_parent {
            let all = projects.all.read();
            return json!({
                "lineage": all["lineage"].get(wt_id).cloned().unwrap_or(Value::Null),
                "workspaceLineage": all["workspaceLineage"].get(&child_key).cloned().unwrap_or(Value::Null),
            });
        }
    }
    if args["noParent"] == true || args["parentWorktreeId"].is_null() {
        projects.all.change(|all| {
            if let Some(m) = all["lineage"].as_object_mut() {
                m.remove(wt_id);
            }
            if let Some(m) = all["workspaceLineage"].as_object_mut() {
                m.remove(&child_key);
            }
        });
        projects.bump_sequence();
        if let Some((repo_id, _)) = wt_id.split_once("::") {
            backend.emit_all("worktrees:changed", &json!([{ "repoId": repo_id }]));
        }
        return json!({ "lineage": null, "workspaceLineage": null });
    }
    let parent = args["parentWorktreeId"].as_str().unwrap_or_default();
    let instance_id = projects.workspace_details(wt_id)["instanceId"]
        .as_str()
        .map_or_else(new_id, str::to_owned);
    let (lin, wlin) = record_lineage(projects, wt_id, &instance_id, parent, now());
    if let Some((repo_id, _)) = wt_id.split_once("::") {
        backend.emit_all("worktrees:changed", &json!([{ "repoId": repo_id }]));
    }
    json!({ "lineage": lin, "workspaceLineage": wlin })
}

pub fn child_worktree_ids(projects: &Projects, parent_id: &str) -> Vec<Value> {
    let all = projects.all.read();
    let Some(lin) = all["lineage"].as_object() else {
        return Vec::new();
    };
    lin.iter()
        .filter(|(_, v)| v["parentWorktreeId"] == parent_id)
        .map(|(k, _)| json!(k))
        .collect()
}

// ---- Workspace sleep & wake ----

pub fn sleep_workspaces(backend: &Backend, request: &Value) -> Vec<Value> {
    let targets = request["targets"].as_array().cloned().unwrap_or_default();
    let mut outcomes = Vec::new();
    for target in targets {
        let wt_id = target["worktreeId"].as_str().unwrap_or_default();
        if wt_id.is_empty() {
            continue;
        }
        backend.emit_all(
            "ui:workspaceSleep",
            &json!([{ "worktreeId": wt_id, "phase": "started" }]),
        );
        let mut stopped = Vec::new();
        let mut records = Vec::new();
        for (place, pty_id) in backend.layout.bound() {
            if place.workspace != wt_id {
                continue;
            }
            let pane_key = place.key();
            if let Some((agent, session)) = backend.agents.session(&pane_key) {
                let rec = json!({
                    "worktreeId": wt_id,
                    "paneKey": pane_key,
                    "tabId": place.tab,
                    "leafId": place.leaf,
                    "agentType": agent,
                    "providerSession": session,
                    "origin": "worktree-sleep",
                    "state": "sleeping",
                    "sleptAt": now(),
                });
                records.push(rec);
            }
            let record = records.last().filter(|it| it["paneKey"] == pane_key);
            backend.terminals.stop(backend, &pty_id);
            backend.layout.change_leaf(backend, &place, |leaf| {
                leaf.resume = record.cloned();
                leaf.pty = None;
                leaf.incarnation = None;
                leaf.status = None;
            });
            stopped.push(pty_id);
        }
        let chats = backend.chats.sleep(wt_id);
        backend.emit_all(
            "ui:workspaceSleep",
            &json!([{
                "worktreeId": wt_id,
                "phase": "ended",
                "stoppedPtyIds": stopped,
                "slept": true,
                "records": records,
            }]),
        );
        outcomes.push(json!({
            "worktreeId": wt_id,
            "chatFailed": false,
            "receipts": [{ "executionHostId": "local", "stoppedSessionIds": chats }],
        }));
    }
    outcomes
}

pub fn resume_slept_pane(backend: &Backend, pane: &Value) -> bool {
    let wt_id = pane["worktreeId"].as_str().unwrap_or_default();
    let tab_id = pane["tabId"].as_str().unwrap_or_default();
    let leaf_id = pane["leafId"].as_str().unwrap_or_default();
    let place = Place {
        workspace: wt_id.to_owned(),
        tab: tab_id.to_owned(),
        leaf: leaf_id.to_owned(),
    };
    let Some(leaf) = backend.layout.leaf(&place) else {
        return false;
    };
    if leaf.pty.is_some() {
        return true;
    }
    backend
        .terminals
        .create(
            backend,
            &json!({ "worktree": wt_id, "tabId": tab_id, "leafId": leaf_id }),
        )
        .is_ok()
}

// ---- Sparse presets ----

pub fn list_sparse_presets(projects: &Projects, repo_id: &str) -> Vec<Value> {
    projects.all.read()["sparsePresets"][repo_id]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

pub fn save_sparse_preset(projects: &Projects, backend: &Backend, args: &Value) -> Answer {
    let repo_id = args["repoId"].as_str().unwrap_or_default();
    projects.repo(repo_id)?;
    let name = args["name"].as_str().unwrap_or_default().trim();
    if name.is_empty() {
        return Ok(json!({ "code": "invalid_name", "message": "Preset name is required." }));
    }
    let dirs: Vec<String> = args["directories"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|s| s.trim().trim_matches('/').to_owned())
        .filter(|s| !s.is_empty() && !s.split('/').any(|seg| seg == ".."))
        .collect();
    if dirs.is_empty() {
        return Ok(
            json!({ "code": "empty_directories", "message": "Choose at least one directory." }),
        );
    }
    let stamp = now();
    let id = args["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map_or_else(new_id, str::to_owned);
    let is_taken = |it: &Value| {
        let own = it["name"].as_str().unwrap_or_default();
        it["id"] != id.as_str() && own.to_lowercase() == name.to_lowercase()
    };
    if list_sparse_presets(projects, repo_id).iter().any(is_taken) {
        return Ok(json!({ "code": "name_taken", "message": "There is a preset with this name." }));
    }
    let saved = projects.all.change(|all| {
        if !all["sparsePresets"].is_object() {
            all["sparsePresets"] = json!({});
        }
        if !all["sparsePresets"][repo_id].is_array() {
            all["sparsePresets"][repo_id] = json!([]);
        }
        let mut created_at = stamp;
        if let Some(arr) = all["sparsePresets"][repo_id].as_array_mut() {
            if let Some(pos) = arr.iter().position(|p| p["id"] == id.as_str()) {
                created_at = arr[pos]["createdAt"].as_u64().unwrap_or(stamp);
                arr.remove(pos);
            }
            let preset = json!({
                "id": id,
                "repoId": repo_id,
                "name": name,
                "directories": dirs,
                "createdAt": created_at,
                "updatedAt": stamp,
            });
            arr.push(preset.clone());
            preset
        } else {
            json!({})
        }
    });
    backend.emit_all("sparsePresets:changed", &json!([{ "repoId": repo_id }]));
    Ok(saved)
}

pub fn remove_sparse_preset(
    projects: &Projects,
    backend: &Backend,
    repo_id: &str,
    preset_id: &str,
) -> Result<(), String> {
    projects.repo(repo_id)?;
    projects.all.change(|all| {
        if let Some(arr) = all["sparsePresets"][repo_id].as_array_mut() {
            arr.retain(|p| p["id"] != preset_id);
        }
    });
    backend.emit_all("sparsePresets:changed", &json!([{ "repoId": repo_id }]));
    Ok(())
}

// ---- Nested removal preview & PR/MR base resolution ----

pub fn preview_nested_removal(projects: &Projects, worktree_id: &str) -> Answer {
    let (repo_id, target_path) = worktree_id.split_once("::").ok_or("Unknown workspace")?;
    let repo = projects.repo(repo_id)?;
    if repo["kind"] == "folder" {
        return Ok(json!([]));
    }
    let parent = Path::new(target_path);
    let nested: Vec<Value> = checkouts(&root(&repo))?
        .into_iter()
        .skip(1)
        .filter(|c| c.path != target_path && Path::new(&c.path).starts_with(parent))
        .map(|c| {
            json!({
                "path": c.path,
                "head": c.head,
                "branch": c.branch,
                "isBare": c.bare,
                "isMainWorktree": false,
            })
        })
        .collect();
    Ok(Value::Array(nested))
}

pub fn resolve_review_base(projects: &Projects, args: &Value, is_mr: bool) -> Answer {
    let repo = projects.repo(args["repoId"].as_str().unwrap_or_default())?;
    if repo["kind"] == "folder" {
        return Ok(json!({ "error": "Folder projects do not support pull requests." }));
    }
    let folder = root(&repo);
    let remote = git(&folder, ["remote"])
        .ok()
        .and_then(|r| {
            r.lines()
                .find(|l| *l == "origin")
                .or_else(|| r.lines().next())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "origin".into());
    let head_ref = if is_mr {
        args["sourceBranch"].as_str()
    } else {
        args["headRefName"].as_str()
    };
    let base_ref = if is_mr {
        args["targetBranch"].as_str()
    } else {
        args["baseRefName"].as_str()
    };
    if let Some(branch) = head_ref.filter(|s| !s.is_empty()) {
        if args["isCrossRepository"] != true {
            let spec = format!("+refs/heads/{branch}:refs/remotes/{remote}/{branch}");
            if git(&folder, ["fetch", "--no-tags", "--", &remote, &spec]).is_ok() {
                let mut out = json!({ "baseBranch": format!("{remote}/{branch}") });
                if let Some(b) = base_ref.filter(|s| !s.is_empty()) {
                    out["compareBaseRef"] = json!(format!("{remote}/{b}"));
                }
                return Ok(out);
            }
        }
    }
    let number = if is_mr {
        args["mrIid"].as_u64()
    } else {
        args["prNumber"].as_u64()
    }
    .unwrap_or(0);
    let remote_ref = if is_mr {
        format!("refs/merge-requests/{number}/head")
    } else {
        format!("refs/pull/{number}/head")
    };
    if number > 0 && git(&folder, ["fetch", "--no-tags", "--", &remote, &remote_ref]).is_ok() {
        if let Ok(oid) = git(&folder, ["rev-parse", "FETCH_HEAD"]) {
            let mut out = json!({ "baseBranch": oid });
            if let Some(b) = base_ref.filter(|s| !s.is_empty()) {
                out["compareBaseRef"] = json!(format!("{remote}/{b}"));
            }
            return Ok(out);
        }
    }
    Ok(json!({ "error": "Could not fetch review branch from remote." }))
}
