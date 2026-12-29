//! Project host setups and project secret bindings.

use serde_json::{json, Value};

use super::super::{new_id, now, Answer, Backend};
use super::multi_repo::{list_projects, project_from_repo, setup_from_repo};

// ---- Project secret bindings ----

fn secret_key(project_id: &str, name: &str) -> String {
    format!("project-secret:{project_id}:{name}")
}

pub fn list_secret_bindings(backend: &Backend, project_id: &str) -> Vec<Value> {
    backend.projects.all.read()["secretBindings"][project_id]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(_, v)| v.clone())
        .collect()
}

pub fn set_secret_binding(backend: &Backend, args: &Value) -> Answer {
    let project_id = args["projectId"].as_str().unwrap_or_default();
    let name = args["name"].as_str().unwrap_or_default().trim();
    let kind = args["kind"].as_str().unwrap_or("host-vault");
    if project_id.is_empty() || name.is_empty() {
        return Err("Project id and secret name are required.".into());
    }
    let stamp = now();
    let mut summary = json!({
        "projectId": project_id,
        "name": name,
        "kind": kind,
        "updatedAt": stamp,
    });
    match kind {
        "host-vault" => {
            let val = args["literalValue"].as_str().unwrap_or_default();
            backend
                .secrets
                .set(&secret_key(project_id, name), json!(val))?;
            summary["hasValue"] = json!(!val.is_empty());
        }
        "host-env" => {
            summary["envVarName"] = args["envVarName"].clone();
        }
        "aws-secrets-manager" => {
            for f in ["secretId", "jsonKey", "region", "profile"] {
                if !args[f].is_null() {
                    summary[f] = args[f].clone();
                }
            }
        }
        "onepassword" => {
            for f in ["reference", "account"] {
                if !args[f].is_null() {
                    summary[f] = args[f].clone();
                }
            }
        }
        _ => {}
    }
    backend.projects.all.change(|all| {
        if !all["secretBindings"].is_object() {
            all["secretBindings"] = json!({});
        }
        if !all["secretBindings"][project_id].is_object() {
            all["secretBindings"][project_id] = json!({});
        }
        all["secretBindings"][project_id][name] = summary.clone();
    });
    Ok(summary)
}

pub fn delete_secret_binding(backend: &Backend, project_id: &str, name: &str) -> bool {
    let _ = backend
        .secrets
        .set(&secret_key(project_id, name), Value::Null);
    backend.projects.all.change(|all| {
        all["secretBindings"][project_id]
            .as_object_mut()
            .is_some_and(|m| m.remove(name).is_some())
    })
}

pub fn check_secrets_readiness(backend: &Backend, args: &Value) -> Value {
    let project_id = args["projectId"].as_str().unwrap_or_default();
    let declarations = args["declarations"].as_array().cloned().unwrap_or_default();
    let bindings = list_secret_bindings(backend, project_id);
    let mut all_ready = true;
    let mut entries = Vec::new();
    for decl in declarations {
        let name = decl["name"].as_str().unwrap_or_default();
        let required = decl["required"].as_bool().unwrap_or(true);
        let binding = bindings.iter().find(|b| b["name"] == name);
        let status = match binding {
            None => "missing",
            Some(b) if b["kind"] == "host-vault" => {
                if backend
                    .secrets
                    .get(&secret_key(project_id, name))
                    .as_str()
                    .is_some_and(|s| !s.is_empty())
                {
                    "ready"
                } else {
                    "missing"
                }
            }
            Some(b) if b["kind"] == "host-env" => {
                let var = b["envVarName"].as_str().unwrap_or(name);
                if std::env::var(var).is_ok_and(|v| !v.is_empty()) {
                    "ready"
                } else {
                    "missing"
                }
            }
            Some(_) => "ready",
        };
        if required && status != "ready" {
            all_ready = false;
        }
        entries.push(json!({
            "name": name,
            "required": required,
            "status": status,
            "binding": binding.cloned().unwrap_or(Value::Null),
        }));
    }
    json!({ "ready": all_ready, "entries": entries, "protectionGap": Value::Null })
}

// ---- Host setup mutations ----

pub fn create_host_setup(backend: &Backend, args: &Value) -> Answer {
    let project_id = args["projectId"].as_str().unwrap_or_default();
    let project = list_projects(backend)
        .into_iter()
        .find(|p| p["id"] == project_id)
        .ok_or_else(|| format!("Project not found: {project_id}"))?;
    let stamp = now();
    let setup = json!({
        "id": args["setupId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map_or_else(new_id, str::to_owned),
        "projectId": project_id,
        "memberId": args["memberId"],
        "hostId": args["hostId"].as_str().unwrap_or("local"),
        "repoId": args["setupId"].as_str().unwrap_or_default(),
        "path": args["path"].as_str().unwrap_or_default(),
        "displayName": args["displayName"]
            .as_str()
            .or_else(|| project["displayName"].as_str())
            .unwrap_or_default(),
        "kind": args["kind"].as_str().unwrap_or("git"),
        "worktreeBasePath": args["worktreeBasePath"],
        "gitUsername": args["gitUsername"],
        "setupState": args["setupState"].as_str().unwrap_or("not-set-up"),
        "setupMethod": args["setupMethod"].as_str().unwrap_or("imported-existing-folder"),
        "createdAt": stamp,
        "updatedAt": stamp,
    });
    backend.projects.all.change(|all| {
        if !all["hostSetups"].is_array() {
            all["hostSetups"] = json!([]);
        }
        if let Some(arr) = all["hostSetups"].as_array_mut() {
            arr.push(setup.clone());
        }
    });
    backend.emit_all("repos:changed", &json!([]));
    Ok(json!({ "project": project, "setup": setup }))
}

pub fn setup_existing_folder(backend: &Backend, args: &Value) -> Answer {
    let path = args["path"].as_str().unwrap_or_default();
    let kind = args["kind"].as_str();
    let added = backend.projects.add(path, kind)?;
    let repo = added["repo"].clone();
    let setup = setup_from_repo(&repo);
    let project = project_from_repo(&repo);
    backend.emit_all("repos:changed", &json!([]));
    Ok(json!({ "project": project, "setup": setup, "repo": repo }))
}

pub fn update_host_setup(backend: &Backend, args: &Value) -> Answer {
    let setup_id = args["setupId"].as_str().unwrap_or_default();
    let updates = &args["updates"];
    let repo = backend.projects.change_repos(|repos| {
        let r = repos.iter_mut().find(|r| r["id"] == setup_id)?;
        for (k, v) in updates.as_object().into_iter().flatten() {
            if k != "pinFolderProjectId" {
                r[k] = v.clone();
            }
        }
        r["updatedAt"] = json!(now());
        Some(r.clone())
    });
    if let Some(repo) = repo {
        backend.emit_all("repos:changed", &json!([]));
        return Ok(json!({
            "project": project_from_repo(&repo),
            "setup": setup_from_repo(&repo),
            "repo": repo,
        }));
    }
    let updated = backend.projects.all.change(|all| {
        let arr = all["hostSetups"].as_array_mut()?;
        let s = arr.iter_mut().find(|s| s["id"] == setup_id)?;
        for (k, v) in updates.as_object().into_iter().flatten() {
            s[k] = v.clone();
        }
        s["updatedAt"] = json!(now());
        Some(s.clone())
    });
    let setup = updated.ok_or_else(|| format!("Project host setup not found: {setup_id}"))?;
    let project = list_projects(backend)
        .into_iter()
        .find(|p| p["id"] == setup["projectId"])
        .unwrap_or_else(
            || json!({ "id": setup["projectId"], "displayName": setup["displayName"] }),
        );
    backend.emit_all("repos:changed", &json!([]));
    Ok(json!({ "project": project, "setup": setup }))
}

pub fn delete_host_setup(backend: &Backend, args: &Value) -> Answer {
    let setup_id = args["setupId"].as_str().unwrap_or_default();
    let repo = backend.projects.change_repos(|repos| {
        let pos = repos.iter().position(|r| r["id"] == setup_id)?;
        Some(repos.remove(pos))
    });
    if let Some(repo) = repo {
        backend.emit_all("repos:changed", &json!([]));
        return Ok(json!({
            "project": project_from_repo(&repo),
            "setup": setup_from_repo(&repo),
            "repo": repo,
        }));
    }
    let removed = backend.projects.all.change(|all| {
        let arr = all["hostSetups"].as_array_mut()?;
        let pos = arr.iter().position(|s| s["id"] == setup_id)?;
        Some(arr.remove(pos))
    });
    let setup = removed.ok_or_else(|| format!("Project host setup not found: {setup_id}"))?;
    let project = list_projects(backend)
        .into_iter()
        .find(|p| p["id"] == setup["projectId"])
        .unwrap_or_else(
            || json!({ "id": setup["projectId"], "displayName": setup["displayName"] }),
        );
    backend.emit_all("repos:changed", &json!([]));
    Ok(json!({ "project": project, "setup": setup }))
}
