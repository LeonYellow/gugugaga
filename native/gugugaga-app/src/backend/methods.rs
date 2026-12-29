//! What other programs ask for by name, answered by the parts that answer the interface.

use serde_json::{json, Value};
use std::path::PathBuf;

use super::{Answer, Backend};

/// The workspace a request names, where the interface sends its id or its folder.
fn workspace(backend: &Backend, params: &Value) -> Answer {
    backend
        .projects
        .named_workspace(params["worktree"].as_str().unwrap_or_default())
}

pub fn call(backend: &Backend, method: &str, params: &Value) -> Option<Answer> {
    let (group, action) = method.split_once('.')?;
    match group {
        "git" => Some(git(backend, action, params)),
        "repo" => repo(backend, action, params),
        "worktree" => worktree(backend, action, params),
        "settings" => settings(backend, action, params),
        "file" if action == "open" => Some(open_file(backend, params)),
        _ => None,
    }
}

fn git(backend: &Backend, action: &str, params: &Value) -> Answer {
    let mut args = params.clone();
    let mut workspace = workspace(backend, params)?;
    args["connectionId"] = json!(backend.projects.connection(text(&workspace["id"])));
    args["worktreePath"] = workspace["path"].take();
    let action = if action == "forkSync" {
        "syncFork"
    } else {
        action
    };
    backend.request(&format!("git:{action}"), args)
}

fn repo(backend: &Backend, action: &str, params: &Value) -> Option<Answer> {
    let short = |repo: &Value| json!({ "id": repo["id"], "name": repo["displayName"], "path": repo["path"], "kind": repo["kind"] });
    Some(match action {
        "list" => {
            Ok(json!({ "repos": backend.projects.repos().iter().map(short).collect::<Vec<_>>() }))
        }
        "addRemote" => backend.request("repos:addRemote", params.clone()),
        "add" => backend
            .request("repos:add", params.clone())
            .and_then(|added| match added["error"].as_str() {
                Some(error) => Err(error.to_owned()),
                None => Ok(short(&added["repo"])),
            }),
        _ => return None,
    })
}

/// A workspace without what only the interface needs.
fn short(backend: &Backend, workspace: &Value) -> Value {
    let agents = backend
        .agents
        .all()
        .into_iter()
        .filter(|it| it["worktreeId"] == workspace["id"]);
    let agents: Vec<String> = agents
        .map(|it| format!("{}:{}", text(&it["agentType"]), text(&it["state"])))
        .collect();
    json!({
        "id": workspace["id"], "name": workspace["displayName"], "path": workspace["path"],
        "branch": text(&workspace["branch"]).trim_start_matches("refs/heads/"),
        "comment": workspace["comment"], "status": workspace["workspaceStatus"], "agents": agents,
    })
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn worktree(backend: &Backend, action: &str, params: &Value) -> Option<Answer> {
    let work = || -> Answer {
        match action {
            "list" => {
                let all = match params["repo"].as_str() {
                    Some(repo) => backend
                        .projects
                        .workspaces(&backend.projects.named_repo(repo)?)?,
                    None => backend.projects.all_workspaces(),
                };
                Ok(
                    json!({ "worktrees": all.iter().map(|it| short(backend, it)).collect::<Vec<_>>() }),
                )
            }
            "show" => Ok(short(backend, &workspace(backend, params)?)),
            "create" => {
                let repo = match params["repo"].as_str() {
                    Some(repo) => backend.projects.named_repo(repo)?["id"].take(),
                    None => workspace(backend, params)
                        .map_err(|_| "Name the project with --repo. See repo list.")?["repoId"]
                        .take(),
                };
                let made = backend.request(
                    "worktrees:create",
                    json!({
                        "repoId": repo, "name": params["name"], "baseBranch": params["baseBranch"],
                        "displayName": params["displayName"], "cliProvenance": params["byCommand"],
                    }),
                )?;
                Ok(short(backend, &made["worktree"]))
            }
            "set" => {
                let id = workspace(backend, params)?["id"].take();
                let mut updates = json!({});
                for name in ["displayName", "comment", "workspaceStatus"] {
                    if params[name].is_string() {
                        updates[name] = params[name].clone();
                    }
                }
                if params["read"] == true || params["unread"] == true {
                    updates["isUnread"] = json!(params["unread"] == true);
                }
                backend.request(
                    "worktrees:updateMeta",
                    json!({ "worktreeId": id, "updates": updates }),
                )?;
                Ok(short(
                    backend,
                    &workspace(backend, &json!({ "worktree": id }))?,
                ))
            }
            _ => {
                let id = workspace(backend, params)?["id"].take();
                let request = json!({ "worktreeId": id, "force": params["force"] == true });
                let mut done = backend.request("worktrees:remove", request)?;
                done["removed"] = id;
                Ok(done)
            }
        }
    };
    ["list", "show", "create", "set", "rm"]
        .contains(&action)
        .then(work)
}

fn settings(backend: &Backend, action: &str, params: &Value) -> Option<Answer> {
    match action {
        "getTerminalQuickCommands" => Some(Ok(json!({
            "terminalQuickCommands": backend.preferences.setting("terminalQuickCommands")
        }))),
        "updateTerminalQuickCommands" => {
            let mut list = backend
                .preferences
                .setting("terminalQuickCommands")
                .as_array()
                .cloned()
                .unwrap_or_default();
            let mutation = if params.get("mutation").is_some_and(Value::is_object) {
                &params["mutation"]
            } else {
                params
            };
            match mutation["type"].as_str() {
                Some("upsert") => {
                    let cmd = mutation["command"].clone();
                    let Some(id) = cmd["id"].as_str().filter(|s| !s.is_empty()) else {
                        return Some(Err("Quick command requires a non-empty id".into()));
                    };
                    if let Some(slot) = list.iter_mut().find(|it| it["id"].as_str() == Some(id)) {
                        *slot = cmd;
                    } else {
                        list.push(cmd);
                    }
                }
                Some("delete") => {
                    let Some(id) = mutation["id"].as_str() else {
                        return Some(Err("Quick command delete requires an id".into()));
                    };
                    list.retain(|it| it["id"].as_str() != Some(id));
                }
                _ => return Some(Err("Unknown quick command mutation type".into())),
            }
            super::preferences::change_settings(
                backend,
                &json!({ "terminalQuickCommands": list }),
                None,
            );
            Some(Ok(json!({ "terminalQuickCommands": list })))
        }
        _ => None,
    }
}

fn open_file(backend: &Backend, params: &Value) -> Answer {
    let path = PathBuf::from(text(&params["path"]));
    if !path.is_file() {
        return Err(format!(
            "file_not_found: There is no file {}",
            path.display()
        ));
    }
    let workspace = workspace(backend, params)?;
    let relative = path.strip_prefix(text(&workspace["path"])).unwrap_or(&path);
    let file = json!([{
        "worktreeId": workspace["id"], "filePath": path, "relativePath": relative,
        "position": params["line"].is_u64().then(|| json!({ "line": params["line"], "column": 1 })),
    }]);
    backend.emit_all(
        "ui:activateWorktree",
        &json!([{ "worktreeId": workspace["id"] }]),
    );
    backend.emit_all("ui:openFileFromMobile", &file);
    Ok(json!({ "opened": path }))
}
