//! Project groups, nested repository discovery/import, and folder workspaces.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::super::programs::git;
use super::super::{new_id, now, Answer, Backend, Call, Reply};
use super::hooks::{
    default_hook_settings, inspect_hooks, setup_config_for_owner, setup_run_policy,
};
use crate::host::lock;

const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    ".next",
    ".nuxt",
    "dist",
    "build",
    "target",
    ".venv",
    "venv",
    "__pycache__",
    ".cache",
    ".turbo",
    "vendor",
    "Pods",
    "DerivedData",
];

#[derive(Default)]
pub struct GroupState {
    active_scans: Mutex<HashMap<String, Arc<AtomicBool>>>,
    completed_scans: Mutex<HashMap<String, Value>>,
}

// ---- Project groups ----

pub fn list_groups(backend: &Backend) -> Vec<Value> {
    backend.projects.all.read()["groups"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

pub fn find_group(backend: &Backend, group_id: &str) -> Option<Value> {
    list_groups(backend)
        .into_iter()
        .find(|g| g["id"] == group_id)
}

pub fn create_group(backend: &Backend, args: &Value) -> Result<Value, String> {
    let name = args["name"].as_str().unwrap_or_default().trim();
    if name.is_empty() {
        return Err("Enter a group name.".into());
    }
    let stamp = now();
    let tab_order = list_groups(backend)
        .iter()
        .filter_map(|g| g["tabOrder"].as_u64())
        .max()
        .map_or(0, |m| m + 1);
    let group = json!({
        "id": new_id(),
        "name": name,
        "parentPath": args["parentPath"].as_str(),
        "connectionId": args["connectionId"].as_str(),
        "parentGroupId": args["parentGroupId"].as_str(),
        "createdFrom": args["createdFrom"].as_str().unwrap_or("manual"),
        "tabOrder": tab_order,
        "isCollapsed": false,
        "color": Value::Null,
        "createdAt": stamp,
        "updatedAt": stamp,
    });
    backend.projects.all.change(|all| {
        if !all["groups"].is_array() {
            all["groups"] = json!([]);
        }
        if let Some(arr) = all["groups"].as_array_mut() {
            arr.push(group.clone());
        }
    });
    backend.emit_all("repos:changed", &json!([]));
    Ok(group)
}

pub fn update_group(backend: &Backend, group_id: &str, updates: &Value) -> Option<Value> {
    let updated = backend.projects.all.change(|all| {
        let groups = all["groups"].as_array_mut()?;
        let group = groups.iter_mut().find(|g| g["id"] == group_id)?;
        for field in [
            "name",
            "isCollapsed",
            "tabOrder",
            "color",
            "hookSettings",
            "rootProjectOrder",
        ] {
            if let Some(val) = updates.get(field) {
                group[field] = val.clone();
            }
        }
        group["updatedAt"] = json!(now());
        Some(group.clone())
    });
    if updated.is_some() {
        backend.emit_all("repos:changed", &json!([]));
    }
    updated
}

pub fn update_many_groups(backend: &Backend, mutations: &Value) -> Option<Vec<Value>> {
    let list = mutations.as_array()?;
    let updated = backend.projects.all.change(|all| {
        let groups = all["groups"].as_array_mut()?;
        let mut out = Vec::new();
        for m in list {
            let gid = m["groupId"].as_str().unwrap_or_default();
            if let Some(group) = groups.iter_mut().find(|g| g["id"] == gid) {
                for field in [
                    "name",
                    "isCollapsed",
                    "tabOrder",
                    "color",
                    "hookSettings",
                    "rootProjectOrder",
                ] {
                    if let Some(val) = m["updates"].get(field) {
                        group[field] = val.clone();
                    }
                }
                group["updatedAt"] = json!(now());
                out.push(group.clone());
            }
        }
        Some(out)
    });
    if updated.as_ref().is_some_and(|v| !v.is_empty()) {
        backend.emit_all("repos:changed", &json!([]));
    }
    updated
}

pub fn delete_group(backend: &Backend, group_id: &str) -> bool {
    let all_groups = list_groups(backend);
    let subtree = subtree_ids(&all_groups, group_id);
    if !subtree.contains(group_id) {
        return false;
    }
    let removed_folders: Vec<String> = list_folder_workspaces(backend)
        .into_iter()
        .filter(|fw| {
            fw["projectGroupId"]
                .as_str()
                .is_some_and(|id| subtree.contains(id))
        })
        .filter_map(|fw| fw["id"].as_str().map(str::to_owned))
        .collect();
    for fid in &removed_folders {
        backend.terminals.abandon(backend, &format!("folder:{fid}"));
    }
    backend.projects.all.change(|all| {
        if let Some(groups) = all["groups"].as_array_mut() {
            groups.retain(|g| !g["id"].as_str().is_some_and(|id| subtree.contains(id)));
        }
        if let Some(repos) = all["repos"].as_array_mut() {
            for repo in repos {
                if repo["projectGroupId"]
                    .as_str()
                    .is_some_and(|id| subtree.contains(id))
                {
                    if let Some(obj) = repo.as_object_mut() {
                        obj.remove("projectGroupId");
                        obj.remove("projectGroupOrder");
                    }
                }
            }
        }
        if let Some(fws) = all["folderWorkspaces"].as_array_mut() {
            fws.retain(|fw| {
                !fw["projectGroupId"]
                    .as_str()
                    .is_some_and(|id| subtree.contains(id))
            });
        }
    });
    backend.emit_all("repos:changed", &json!([]));
    true
}

fn subtree_ids(groups: &[Value], root_id: &str) -> HashSet<String> {
    let mut set = HashSet::new();
    if !groups.iter().any(|g| g["id"] == root_id) {
        return set;
    }
    set.insert(root_id.to_owned());
    loop {
        let before = set.len();
        for g in groups {
            if let (Some(id), Some(parent)) = (g["id"].as_str(), g["parentGroupId"].as_str()) {
                if set.contains(parent) {
                    set.insert(id.to_owned());
                }
            }
        }
        if set.len() == before {
            break;
        }
    }
    set
}

pub fn move_project_to_group(
    backend: &Backend,
    project_id: &str,
    group_id: Option<&str>,
    order: Option<u64>,
) -> Option<Value> {
    let next_order = order.unwrap_or_else(|| {
        backend
            .projects
            .repos()
            .iter()
            .filter(|r| r["projectGroupId"].as_str() == group_id)
            .filter_map(|r| r["projectGroupOrder"].as_u64())
            .max()
            .map_or(0, |m| m + 1)
    });
    let moved = backend.projects.change_repos(|repos| {
        let repo = repos.iter_mut().find(|r| r["id"] == project_id)?;
        match group_id {
            Some(gid) => {
                repo["projectGroupId"] = json!(gid);
                repo["projectGroupOrder"] = json!(next_order);
            }
            None => {
                if let Some(obj) = repo.as_object_mut() {
                    obj.remove("projectGroupId");
                    obj.remove("projectGroupOrder");
                }
            }
        }
        Some(repo.clone())
    });
    if moved.is_some() {
        backend.emit_all("repos:changed", &json!([]));
    }
    moved
}

pub fn check_group_hooks(backend: &Backend, group_id: &str) -> Value {
    let Some(group) = find_group(backend, group_id) else {
        return json!({
            "status": "error", "hasHooks": false, "hooks": null, "mayNeedUpdate": false,
            "setupRunPolicy": "run-by-default", "setupConfig": null,
        });
    };
    let mut owner = group.clone();
    owner["kind"] = json!("folder");
    if owner["hookSettings"].is_null() {
        owner["hookSettings"] = default_hook_settings();
    }
    let inspected = match group["parentPath"].as_str().filter(|p| !p.is_empty()) {
        Some(path) => inspect_hooks(Path::new(path), true, None),
        None => json!({ "status": "ok", "hasHooks": false, "hooks": null, "mayNeedUpdate": false }),
    };
    let yaml_hooks = (!inspected["hooks"].is_null()).then_some(&inspected["hooks"]);
    json!({
        "status": inspected["status"],
        "hasHooks": inspected["hasHooks"],
        "hooks": inspected["hooks"],
        "mayNeedUpdate": inspected["mayNeedUpdate"],
        "hookSettings": owner["hookSettings"],
        "setupRunPolicy": setup_run_policy(&owner),
        "setupConfig": setup_config_for_owner(&owner, yaml_hooks),
    })
}

pub fn upgrade_group_to_multi_repo(backend: &Backend, group_id: &str) -> Value {
    let Some(group) = find_group(backend, group_id) else {
        return json!({ "upgraded": false });
    };
    let subtree = subtree_ids(&list_groups(backend), group_id);
    let member_repos: Vec<Value> = backend
        .projects
        .repos()
        .into_iter()
        .filter(|r| {
            r["projectGroupId"]
                .as_str()
                .is_some_and(|id| subtree.contains(id))
        })
        .collect();
    let members: Vec<Value> = member_repos
        .iter()
        .map(|r| {
            json!({
                "id": r["id"],
                "displayName": r["displayName"],
                "kind": r["kind"],
                "repoId": r["id"],
                "path": r["path"],
            })
        })
        .collect();
    let project = super::multi_repo::create_standalone_project(
        backend,
        &json!({
            "displayName": group["name"],
            "badgeColor": group["color"].as_str().unwrap_or("#737373"),
            "members": members,
        }),
    );
    let project_id = project["id"].as_str().unwrap_or_default().to_owned();
    let first_repo_id = member_repos
        .first()
        .and_then(|r| r["id"].as_str())
        .map(str::to_owned);
    backend.emit_all("repos:changed", &json!([]));
    json!({
        "upgraded": true,
        "projectId": project_id,
        "repoId": first_repo_id,
        "migratedWorktreeIds": [],
    })
}

// ---- Nested repository scanning & importing ----

fn has_git_marker(dir: &Path) -> bool {
    let dot = dir.join(".git");
    if std::fs::symlink_metadata(&dot).is_ok_and(|m| m.is_dir() || m.is_file()) {
        return true;
    }
    dir.join("HEAD").is_file() && dir.join("objects").is_dir() && dir.join("refs").is_dir()
}

pub fn scan_nested_repos(
    root: &Path,
    max_depth: usize,
    max_repos: usize,
    timeout_ms: Option<u64>,
    cancel: Option<&AtomicBool>,
    mut on_progress: impl FnMut(&Value),
) -> Value {
    let started = Instant::now();
    let root_str = root.to_string_lossy().into_owned();
    let make = |kind: &str, repos: &[Value], truncated: bool, timed_out: bool, stopped: bool| {
        json!({
            "selectedPath": root_str,
            "selectedPathKind": kind,
            "repos": repos,
            "truncated": truncated,
            "timedOut": timed_out,
            "stopped": stopped,
            "durationMs": started.elapsed().as_millis() as u64,
            "maxDepth": max_depth,
            "maxRepos": max_repos,
            "timeoutMs": timeout_ms,
        })
    };
    let is_stopped = || cancel.is_some_and(|c| c.load(Ordering::Relaxed));
    if has_git_marker(root) {
        return make("git_repo", &[], false, false, false);
    }
    if is_stopped() {
        return make("non_git_folder", &[], false, false, true);
    }

    let mut repos: Vec<Value> = Vec::new();
    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::from([(root.to_path_buf(), 0)]);
    let (mut truncated, mut timed_out, mut stopped) = (false, false, false);
    let timeout = timeout_ms.map(Duration::from_millis);

    while let Some((dir, depth)) = queue.pop_front() {
        if repos.len() >= max_repos {
            truncated = true;
            break;
        }
        if timeout.is_some_and(|limit| started.elapsed() > limit) {
            timed_out = true;
            break;
        }
        if is_stopped() {
            stopped = true;
            break;
        }
        if depth > max_depth {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<(String, PathBuf)> = rd
            .flatten()
            .filter_map(|entry| {
                let ft = entry.file_type().ok()?;
                if !ft.is_dir() || ft.is_symlink() {
                    return None;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                Some((name, entry.path()))
            })
            .collect();
        children.sort_by(|a, b| a.0.cmp(&b.0));

        for (name, child_path) in children {
            if repos.len() >= max_repos {
                truncated = true;
                break;
            }
            if timeout.is_some_and(|limit| started.elapsed() > limit) {
                timed_out = true;
                break;
            }
            if is_stopped() {
                stopped = true;
                break;
            }
            if SKIP_DIRS.contains(&name.as_str()) || (depth > 0 && name.starts_with('.')) {
                continue;
            }
            if has_git_marker(&child_path) {
                repos.push(json!({
                    "path": child_path.to_string_lossy(),
                    "displayName": name,
                    "depth": depth + 1,
                }));
                let snap = make("non_git_folder", &repos, truncated, timed_out, stopped);
                on_progress(&snap);
                continue;
            }
            if depth < max_depth {
                queue.push_back((child_path, depth + 1));
            }
        }
    }
    let kind = if repos.is_empty() && git(root, ["rev-parse", "--show-toplevel"]).is_ok() {
        "git_repo"
    } else {
        "non_git_folder"
    };
    make(kind, &repos, truncated, timed_out, stopped)
}

pub fn import_nested_repos(backend: &Backend, args: &Value) -> Answer {
    let parent_path = super::expand(
        args["parentPath"].as_str().unwrap_or_default(),
        &backend.home,
    );
    let parent_str = std::fs::canonicalize(&parent_path)
        .unwrap_or(parent_path)
        .to_string_lossy()
        .into_owned();
    let mode = args["mode"].as_str().unwrap_or("group");
    let group_name = args["groupName"].as_str().unwrap_or_default().trim();
    let requested: Vec<String> = args["projectPaths"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();

    let scan = args["scanId"]
        .as_str()
        .and_then(|id| {
            lock(&backend.projects.groups.completed_scans)
                .get(id)
                .cloned()
        })
        .unwrap_or_else(|| {
            scan_nested_repos(Path::new(&parent_str), 4, 200, Some(15_000), None, |_| {})
        });
    let allowed: HashSet<String> = scan["repos"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| r["path"].as_str())
        .map(normalize_path_key)
        .collect();

    let mut group: Option<Value> = None;
    let mut created_group_id: Option<String> = None;
    if mode == "group" {
        let existing = list_groups(backend).into_iter().find(|g| {
            g["parentPath"].as_str().map(normalize_path_key)
                == Some(normalize_path_key(&parent_str))
        });
        group = match existing {
            Some(g) => Some(g),
            None => {
                let fallback = parent_str.rsplit('/').next().unwrap_or(&parent_str);
                let g = create_group(
                    backend,
                    &json!({
                        "name": if group_name.is_empty() { fallback } else { group_name },
                        "parentPath": parent_str,
                        "createdFrom": "folder-scan",
                    }),
                )?;
                created_group_id = g["id"].as_str().map(str::to_owned);
                Some(g)
            }
        };
    }

    let mut projects_out = Vec::new();
    let mut imported_count = 0_u64;
    let mut already_known_count = 0_u64;
    let mut failed_count = 0_u64;
    let mut members = Vec::new();

    for path in requested {
        if !allowed.contains(&normalize_path_key(&path)) {
            failed_count += 1;
            projects_out.push(json!({
                "path": path,
                "status": "failed",
                "errorCode": "not_in_scan",
                "error": "Repository was not found in the nested repo scan result",
            }));
            continue;
        }
        match backend.projects.add(&path, Some("git")) {
            Ok(added) => {
                let repo = &added["repo"];
                let repo_id = repo["id"].as_str().unwrap_or_default();
                if let Some(g) = &group {
                    let gid = g["id"].as_str();
                    if repo["projectGroupId"].as_str() != gid {
                        let _ = move_project_to_group(backend, repo_id, gid, None);
                    }
                }
                members.push(json!({
                    "id": repo_id,
                    "displayName": repo["displayName"],
                    "kind": "git",
                    "repoId": repo_id,
                    "path": repo["path"],
                }));
                let status = if added["alreadyExists"] == true {
                    already_known_count += 1;
                    "already-known"
                } else {
                    imported_count += 1;
                    "imported"
                };
                projects_out.push(json!({
                    "path": path,
                    "projectId": repo_id,
                    "status": status,
                }));
            }
            Err(err) => {
                failed_count += 1;
                projects_out.push(json!({
                    "path": path,
                    "status": "failed",
                    "errorCode": "not_git_repository",
                    "error": err,
                }));
            }
        }
    }

    if mode == "project" && !members.is_empty() {
        let fallback = parent_str.rsplit('/').next().unwrap_or(&parent_str);
        super::multi_repo::create_standalone_project(
            backend,
            &json!({
                "displayName": if group_name.is_empty() { fallback } else { group_name },
                "members": members,
            }),
        );
    }

    if imported_count + already_known_count == 0 {
        if let Some(gid) = created_group_id {
            delete_group(backend, &gid);
            group = None;
        }
    }

    backend.emit_all("repos:changed", &json!([]));
    let mut result = json!({
        "projects": projects_out,
        "importedCount": imported_count,
        "alreadyKnownCount": already_known_count,
        "failedCount": failed_count,
    });
    if let Some(g) = group {
        result["group"] = g;
    }
    Ok(result)
}

fn normalize_path_key(path: &str) -> String {
    let p = Path::new(path);
    std::fs::canonicalize(p)
        .unwrap_or_else(|_| p.to_path_buf())
        .to_string_lossy()
        .trim_end_matches('/')
        .to_owned()
}

pub use super::folder_workspaces::{
    create_folder_workspace, delete_folder_workspace, find_folder_workspace, folder_path_status,
    list_folder_workspaces, update_folder_workspace,
};

// ---- IPC handlers ----

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let args = call.arg(0).clone();
    let own = backend.clone();
    match call.channel.as_str() {
        "projectGroups:list" => Reply::ok(Value::Array(list_groups(backend))),
        "projectGroups:create" => Reply::later(move || create_group(&own, &args)),
        "projectGroups:update" => {
            let gid = args["groupId"].as_str().unwrap_or_default();
            Reply::ok(update_group(backend, gid, &args["updates"]).unwrap_or(Value::Null))
        }
        "projectGroups:updateMany" => Reply::ok(
            update_many_groups(backend, &args["mutations"]).map_or(Value::Null, Value::Array),
        ),
        "projectGroups:delete" => {
            let gid = args["groupId"].as_str().unwrap_or_default();
            Reply::ok(json!(delete_group(backend, gid)))
        }
        "projectGroups:moveProject" => {
            let pid = args["projectId"].as_str().unwrap_or_default();
            let gid = args["groupId"].as_str();
            let order = args["order"].as_u64();
            Reply::ok(move_project_to_group(backend, pid, gid, order).unwrap_or(Value::Null))
        }
        "projectGroups:checkHooks" => Reply::later(move || {
            let gid = args["groupId"].as_str().unwrap_or_default();
            Ok(check_group_hooks(&own, gid))
        }),
        "projectGroups:upgradeToMultiRepoProject" => Reply::later(move || {
            let gid = args["groupId"].as_str().unwrap_or_default();
            Ok(upgrade_group_to_multi_repo(&own, gid))
        }),
        "projectGroups:scanNested" => Reply::later(move || {
            let scan_id = args["scanId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map_or_else(new_id, str::to_owned);
            let root = super::expand(args["path"].as_str().unwrap_or_default(), &own.home);
            let opts = &args["options"];
            let max_depth = opts["maxDepth"].as_u64().unwrap_or(4).min(12) as usize;
            let max_repos = opts["maxRepos"].as_u64().unwrap_or(200).min(1000) as usize;
            let timeout_ms = opts["timeoutMs"].as_u64().or(Some(15_000));
            let cancel = Arc::new(AtomicBool::new(false));
            lock(&own.projects.groups.active_scans).insert(scan_id.clone(), Arc::clone(&cancel));
            let scan = scan_nested_repos(
                &root,
                max_depth,
                max_repos,
                timeout_ms,
                Some(&cancel),
                |progress| {
                    own.emit_all(
                        "projectGroups:scanNestedProgress",
                        &json!([{ "scanId": scan_id, "scan": progress }]),
                    );
                },
            );
            lock(&own.projects.groups.active_scans).remove(&scan_id);
            lock(&own.projects.groups.completed_scans).insert(scan_id, scan.clone());
            Ok(scan)
        }),
        "projectGroups:cancelNestedScan" => {
            let scan_id = args["scanId"].as_str().unwrap_or_default();
            let cancelled = lock(&backend.projects.groups.active_scans)
                .get(scan_id)
                .map(|flag| {
                    flag.store(true, Ordering::SeqCst);
                    true
                })
                .unwrap_or(false);
            Reply::ok(json!(cancelled))
        }
        "projectGroups:importNested" => Reply::later(move || import_nested_repos(&own, &args)),
        "folderWorkspaces:list" => Reply::ok(Value::Array(list_folder_workspaces(backend))),
        "folderWorkspaces:get" => {
            let id = args["folderWorkspaceId"].as_str().unwrap_or_default();
            Reply::ok(find_folder_workspace(backend, id).unwrap_or(Value::Null))
        }
        "folderWorkspaces:getPathStatus" => {
            Reply::later(move || Ok(folder_path_status(&own, &args)))
        }
        "folderWorkspaces:create" => Reply::later(move || create_folder_workspace(&own, &args)),
        "folderWorkspaces:update" => {
            let id = args["folderWorkspaceId"].as_str().unwrap_or_default();
            Reply::ok(update_folder_workspace(backend, id, &args["updates"]).unwrap_or(Value::Null))
        }
        "folderWorkspaces:delete" => Reply::later(move || {
            let id = args["folderWorkspaceId"].as_str().unwrap_or_default();
            delete_folder_workspace(&own, id, &args)
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_nested_git_repos_and_skips_node_modules() {
        let root = std::env::temp_dir().join(format!("gugugaga-test-nested-{}", new_id()));
        std::fs::create_dir_all(root.join("apps/web/.git")).unwrap();
        std::fs::create_dir_all(root.join("apps/api/.git")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/pkg/.git")).unwrap();
        std::fs::create_dir_all(root.join("plain")).unwrap();

        let mut progress_count = 0;
        let scan = scan_nested_repos(&root, 4, 50, Some(5_000), None, |_| progress_count += 1);
        assert_eq!(scan["selectedPathKind"], "non_git_folder");
        let names: Vec<&str> = scan["repos"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["displayName"].as_str())
            .collect();
        assert_eq!(names, vec!["api", "web"]);
        assert_eq!(progress_count, 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn computes_nested_group_subtree_for_deletion() {
        let groups = vec![
            json!({ "id": "g1", "parentGroupId": null }),
            json!({ "id": "g2", "parentGroupId": "g1" }),
            json!({ "id": "g3", "parentGroupId": "g2" }),
            json!({ "id": "other", "parentGroupId": null }),
        ];
        let sub = subtree_ids(&groups, "g1");
        assert!(sub.contains("g1") && sub.contains("g2") && sub.contains("g3"));
        assert!(!sub.contains("other"));
    }
}
