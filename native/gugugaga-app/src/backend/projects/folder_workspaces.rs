//! Folder workspaces inside project groups: listing, path checks, creation, updates, and deletion.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use super::super::{new_id, now, Answer, Backend};
use super::groups::find_group;
use super::hooks::{
    default_hook_settings, prepare_create_setup, run_archive_hook_gate, unread_archive,
    without_shared,
};

pub fn list_folder_workspaces(backend: &Backend) -> Vec<Value> {
    let mut list = backend.projects.all.read()["folderWorkspaces"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    list.extend(backend.folders.all());
    list
}

pub fn find_folder_workspace(backend: &Backend, id: &str) -> Option<Value> {
    list_folder_workspaces(backend)
        .into_iter()
        .find(|fw| fw["id"] == id)
}

pub fn inspect_folder_path(path: &str, home: &Path) -> Value {
    if path.is_empty() {
        return json!({ "path": "", "exists": false, "reason": "missing" });
    }
    let expanded = super::expand(path, home);
    match std::fs::metadata(&expanded) {
        Ok(m) if m.is_dir() => json!({ "path": path, "exists": true }),
        Ok(_) => json!({ "path": path, "exists": false, "reason": "not-directory" }),
        Err(_) => json!({ "path": path, "exists": false, "reason": "missing" }),
    }
}

pub fn folder_path_status(backend: &Backend, args: &Value) -> Value {
    let path = match args["scope"].as_str() {
        Some("folder-workspace") => {
            let id = args["folderWorkspaceId"].as_str().unwrap_or_default();
            find_folder_workspace(backend, id)
                .and_then(|fw| fw["folderPath"].as_str().map(str::to_owned))
                .unwrap_or_default()
        }
        Some("project-group") => {
            let id = args["projectGroupId"].as_str().unwrap_or_default();
            find_group(backend, id)
                .and_then(|g| g["parentPath"].as_str().map(str::to_owned))
                .unwrap_or_default()
        }
        _ => args["path"].as_str().unwrap_or_default().to_owned(),
    };
    inspect_folder_path(&path, &backend.home)
}

pub fn create_folder_workspace(backend: &Backend, args: &Value) -> Answer {
    let group_id = args["projectGroupId"].as_str().unwrap_or_default();
    let group = find_group(backend, group_id)
        .ok_or_else(|| format!("Project group not found: {group_id}"))?;
    let folder_path = args["folderPath"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            group["parentPath"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
        })
        .ok_or("Enter a folder path for the workspace.")?;
    let expanded = super::expand(folder_path, &backend.home);
    if !expanded.is_dir() {
        return Err(format!("Folder not found: {folder_path}"));
    }
    let resolved = std::fs::canonicalize(&expanded)
        .unwrap_or(expanded)
        .to_string_lossy()
        .into_owned();
    let stamp = now();
    let default_name = resolved.rsplit('/').next().unwrap_or("Workspace");
    let name = args["name"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_name);
    let id = new_id();
    let mut fw = json!({
        "id": id,
        "projectGroupId": group_id,
        "name": name,
        "folderPath": resolved,
        "connectionId": args["connectionId"].as_str().or_else(|| group["connectionId"].as_str()),
        "executionHostId": "local",
        "creatorProvenance": { "kind": "host" },
        "linkedTask": args.get("linkedTask").cloned().unwrap_or(Value::Null),
        "comment": args["comment"].as_str().unwrap_or_default(),
        "isArchived": false,
        "isUnread": false,
        "isPinned": false,
        "sortOrder": stamp,
        "workspaceStatus": "in-progress",
        "lastActivityAt": stamp,
        "createdAt": stamp,
        "updatedAt": stamp,
    });
    for field in [
        "linkedItems",
        "linkedTaskSourceContext",
        "createdWithAgent",
        "pendingFirstAgentMessageRename",
        "projectId",
        "taskFolderMembers",
        "taskFolderExtraRoots",
    ] {
        if let Some(val) = args.get(field) {
            fw[field] = val.clone();
        }
    }
    backend.projects.all.change(|all| {
        if !all["folderWorkspaces"].is_array() {
            all["folderWorkspaces"] = json!([]);
        }
        if let Some(arr) = all["folderWorkspaces"].as_array_mut() {
            arr.push(fw.clone());
        }
    });
    let mut owner = group.clone();
    owner["kind"] = json!("folder");
    if owner["hookSettings"].is_null() {
        owner["hookSettings"] = default_hook_settings();
    }
    let hooks_root = PathBuf::from(group["parentPath"].as_str().unwrap_or(&resolved));
    let mut reply = json!({ "folderWorkspace": fw });
    let ws_key = format!("folder:{id}");
    if let Ok(extra) = prepare_create_setup(
        backend,
        &owner,
        &format!("group:{group_id}"),
        &hooks_root,
        Path::new(&resolved),
        &ws_key,
        Some(name),
        args,
        true,
    ) {
        if let Some(obj) = reply.as_object_mut() {
            obj.extend(extra);
        }
    }
    backend.emit_all("repos:changed", &json!([]));
    Ok(reply)
}

pub fn update_folder_workspace(backend: &Backend, id: &str, updates: &Value) -> Option<Value> {
    if backend.folders.has(id) {
        let updated = backend.folders.change(id, updates);
        if !updated.is_null() {
            backend.emit_all("repos:changed", &json!([]));
            if let Some(unread) = updates["isUnread"].as_bool() {
                super::super::attention::marked(backend, &format!("folder:{id}"), unread);
            }
            return Some(updated);
        }
    }
    let updated = backend.projects.all.change(|all| {
        let fws = all["folderWorkspaces"].as_array_mut()?;
        let fw = fws.iter_mut().find(|fw| fw["id"] == id)?;
        for (k, v) in updates.as_object().into_iter().flatten() {
            if !matches!(
                k.as_str(),
                "id" | "projectGroupId" | "diffCommentsBase" | "linkedItemsBase"
            ) {
                fw[k] = v.clone();
            }
        }
        fw["updatedAt"] = json!(now());
        Some(fw.clone())
    });
    if updated.is_some() {
        backend.emit_all("repos:changed", &json!([]));
        if let Some(unread) = updates["isUnread"].as_bool() {
            super::super::attention::marked(backend, &format!("folder:{id}"), unread);
        }
    }
    updated
}

pub fn delete_folder_workspace(backend: &Backend, id: &str, args: &Value) -> Answer {
    let Some(fw) = find_folder_workspace(backend, id) else {
        return Ok(json!({ "deleted": false }));
    };
    let group_id = fw["projectGroupId"].as_str().unwrap_or_default();
    let mut reply = json!({ "deleted": true });
    if let Some(mut group) = find_group(backend, group_id) {
        group["kind"] = json!("folder");
        let hooks_root = PathBuf::from(
            group["parentPath"]
                .as_str()
                .or_else(|| fw["folderPath"].as_str())
                .unwrap_or_default(),
        );
        let cwd = PathBuf::from(fw["folderPath"].as_str().unwrap_or_default());
        let skip = args["runHooks"] == false;
        let allow_failed = args["allowFailedArchiveHook"] == true;
        let trusted = &backend.preferences.ui()["trustedGugugagaHooks"];
        let unread = unread_archive(&group, &format!("group:{group_id}"), &hooks_root, trusted);
        if unread.is_some() {
            group = without_shared(&group);
        }
        let outcome = run_archive_hook_gate(
            &group,
            &hooks_root,
            &cwd,
            &format!("folder:{id}"),
            fw["name"].as_str(),
            true,
            skip,
            allow_failed,
        )?;
        if let Some(ov) = outcome.failure_override {
            reply["archiveHookOverride"] = ov;
        }
        if let Some(reason) = outcome.skipped_reason {
            reply["archiveHookSkipped"] = json!({ "reason": reason });
        } else if unread.is_some() {
            reply["archiveHookSkipped"] = json!({ "reason": "unread" });
        }
    }
    backend.terminals.abandon(backend, &format!("folder:{id}"));
    if backend.folders.has(id) {
        backend.folders.remove(id);
    }
    backend.projects.all.change(|all| {
        if let Some(fws) = all["folderWorkspaces"].as_array_mut() {
            fws.retain(|item| item["id"] != id);
        }
    });
    backend.emit_all("repos:changed", &json!([]));
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspects_folder_workspace_paths() {
        let base = std::env::temp_dir().join(format!("gugugaga-test-fw-{}", new_id()));
        let file = base.join("plain.txt");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(&file, "hi").unwrap();

        assert_eq!(
            inspect_folder_path(&base.to_string_lossy(), &base)["exists"],
            true
        );
        let not_dir = inspect_folder_path(&file.to_string_lossy(), &base);
        assert_eq!(not_dir["exists"], false);
        assert_eq!(not_dir["reason"], "not-directory");
        let missing = inspect_folder_path(&base.join("nope").to_string_lossy(), &base);
        assert_eq!(missing["exists"], false);
        assert_eq!(missing["reason"], "missing");
        let _ = std::fs::remove_dir_all(&base);
    }
}
