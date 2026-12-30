//! Multi-repository projects, project host setups, project secret bindings, and per-member
//! source control status/commit/push/diff.

use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::super::programs::{git, git_read, git_with_input};
use super::super::{new_id, now, Answer, Backend, Call, Reply};
pub use super::host_setups::{
    check_secrets_readiness, create_host_setup, delete_host_setup, delete_secret_binding,
    list_secret_bindings, set_secret_binding, setup_existing_folder, update_host_setup,
};

// ---- Projects & host setups ----

pub fn list_projects(backend: &Backend) -> Vec<Value> {
    let mut out: Vec<Value> = backend.projects.all.read()["standaloneProjects"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let seen: HashSet<String> = out
        .iter()
        .filter_map(|p| p["id"].as_str().map(str::to_owned))
        .collect();
    for repo in backend.projects.repos() {
        let id = format!("repo:{}", repo["id"].as_str().unwrap_or_default());
        if !seen.contains(&id) {
            out.push(project_from_repo(&repo));
        }
    }
    out
}

pub fn project_from_repo(repo: &Value) -> Value {
    json!({
        "id": format!("repo:{}", repo["id"].as_str().unwrap_or_default()),
        "displayName": repo["displayName"],
        "badgeColor": repo["badgeColor"],
        "repoIcon": repo["repoIcon"],
        "kind": repo["kind"],
        "sourceRepoIds": [repo["id"]],
        "createdAt": repo["addedAt"],
        "updatedAt": repo["addedAt"],
    })
}

pub fn setup_from_repo(repo: &Value) -> Value {
    let mut s = json!({
        "id": repo["id"],
        "projectId": repo["projectId"].as_str().map_or_else(
            || format!("repo:{}", repo["id"].as_str().unwrap_or_default()),
            str::to_owned
        ),
        "hostId": super::host(repo),
        "repoId": repo["id"],
        "path": repo["path"],
        "displayName": repo["displayName"],
        "kind": repo["kind"],
        "setupState": repo["setupState"].as_str().unwrap_or("ready"),
        "setupMethod": repo["projectHostSetupMethod"].as_str().unwrap_or("legacy-repo"),
        "createdAt": repo["addedAt"],
        "updatedAt": repo["updatedAt"].as_u64().or_else(|| repo["addedAt"].as_u64()).unwrap_or(0),
    });
    for field in [
        "worktreeBasePath",
        "hookSettings",
        "gitUsername",
        "sourceControlAi",
        "memberId",
    ] {
        if !repo[field].is_null() {
            s[field] = repo[field].clone();
        }
    }
    s
}

pub fn list_host_setups(backend: &Backend) -> Vec<Value> {
    let mut setups: Vec<Value> = backend
        .projects
        .repos()
        .iter()
        .map(setup_from_repo)
        .collect();
    let extra = backend.projects.all.read()["hostSetups"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    setups.extend(extra);
    setups
}

pub fn create_standalone_project(backend: &Backend, args: &Value) -> Value {
    let stamp = now();
    let id = args["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map_or_else(new_id, str::to_owned);
    let source_ids: Vec<Value> = args["members"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["repoId"].as_str().map(|s| json!(s)))
        .collect();
    let project = json!({
        "id": id,
        "displayName": args["displayName"].as_str().unwrap_or("Project"),
        "badgeColor": args["badgeColor"].as_str().unwrap_or("#737373"),
        "repoIcon": args.get("repoIcon").cloned().unwrap_or(Value::Null),
        "shortCode": args.get("shortCode").cloned().unwrap_or(Value::Null),
        "isStandalone": true,
        "members": args["members"].as_array().cloned().unwrap_or_default(),
        "config": args.get("config").cloned().unwrap_or_else(|| json!({})),
        "sourceRepoIds": source_ids,
        "createdAt": stamp,
        "updatedAt": stamp,
    });
    backend.projects.all.change(|all| {
        if !all["standaloneProjects"].is_array() {
            all["standaloneProjects"] = json!([]);
        }
        if let Some(arr) = all["standaloneProjects"].as_array_mut() {
            arr.push(project.clone());
        }
    });
    backend.emit_all("repos:changed", &json!([]));
    project
}

pub fn update_project(backend: &Backend, project_id: &str, updates: &Value) -> Option<Value> {
    let standalone = backend.projects.all.change(|all| {
        let arr = all["standaloneProjects"].as_array_mut()?;
        let p = arr.iter_mut().find(|p| p["id"] == project_id)?;
        for (k, v) in updates.as_object().into_iter().flatten() {
            p[k] = v.clone();
        }
        p["updatedAt"] = json!(now());
        p["configUpdatedAt"] = json!(now());
        Some(p.clone())
    });
    if standalone.is_some() {
        backend.emit_all("repos:changed", &json!([]));
        return standalone;
    }
    let repo_id = project_id.strip_prefix("repo:").unwrap_or(project_id);
    let updated = backend.projects.change_repos(|repos| {
        let repo = repos.iter_mut().find(|r| r["id"] == repo_id)?;
        for (k, v) in updates.as_object().into_iter().flatten() {
            repo[k] = v.clone();
        }
        Some(project_from_repo(repo))
    });
    if updated.is_some() {
        backend.emit_all("repos:changed", &json!([]));
    }
    updated
}

pub fn delete_standalone_project(backend: &Backend, project_id: &str) -> Option<Value> {
    let removed = backend.projects.all.change(|all| {
        let arr = all["standaloneProjects"].as_array_mut()?;
        let pos = arr.iter().position(|p| p["id"] == project_id)?;
        Some(arr.remove(pos))
    });
    if removed.is_some() {
        backend.emit_all("repos:changed", &json!([]));
    }
    removed
}

// ---- Multi-repo status, commit, push, diff ----

pub fn probe_member_path(path_arg: &str, home: &Path) -> Value {
    let target = super::expand(path_arg, home);
    let resolved = std::fs::canonicalize(&target).unwrap_or(target);
    let display = resolved
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| resolved.to_string_lossy().into_owned());
    let dot = resolved.join(".git");
    let is_git = std::fs::symlink_metadata(&dot)
        .is_ok_and(|m| !m.file_type().is_symlink() && (m.is_dir() || m.is_file()));
    let mut out = json!({
        "path": resolved.to_string_lossy(),
        "displayName": display,
        "kind": if is_git { "git" } else { "folder" },
    });
    if is_git {
        if let Ok(url) = git(&resolved, ["config", "--get", "remote.origin.url"]) {
            if !url.is_empty() {
                out["gitRemoteIdentity"] = json!({
                    "canonicalKey": canonical_remote_key(&url),
                    "remoteName": "origin",
                    "remoteUrl": url,
                });
            }
        }
    }
    out
}

fn canonical_remote_key(url: &str) -> String {
    let s = url.trim().trim_end_matches('/').trim_end_matches(".git");
    if let Some((_, rest)) = s.split_once("://") {
        rest.rsplit_once('@')
            .map_or(rest, |(_, r)| r)
            .to_lowercase()
    } else if let Some((h, p)) = s.split_once(':') {
        format!("{}/{p}", h.rsplit_once('@').map_or(h, |(_, r)| r)).to_lowercase()
    } else {
        s.to_lowercase()
    }
}

pub fn multi_repo_status(backend: &Backend, args: &Value) -> Answer {
    let wt_id = args["worktreeId"].as_str();
    let member_filter = args["memberRootPath"].as_str();
    let meta = wt_id.map(|id| backend.projects.workspace_details(id));
    let workspace_root = meta
        .as_ref()
        .and_then(|m| m["taskFolderRoot"].as_str())
        .or_else(|| args["workspaceRoot"].as_str())
        .ok_or("Missing workspace root path.")?
        .to_owned();
    let root_path = PathBuf::from(&workspace_root);
    let mut targets: Vec<(PathBuf, String, String, Option<String>)> = Vec::new();
    let explicit = meta
        .as_ref()
        .and_then(|m| m["taskFolderMembers"].as_array().cloned())
        .or_else(|| args["explicitMembers"].as_array().cloned());

    if let Some(members) = explicit {
        for m in members {
            if m["kind"] != "git" {
                continue;
            }
            let Some(cp) = m["checkoutPath"].as_str() else {
                continue;
            };
            if member_filter.is_some_and(|f| f != cp) {
                continue;
            }
            let p = PathBuf::from(cp);
            let rel = p
                .strip_prefix(&root_path)
                .map(|r| {
                    let s = r.to_string_lossy().into_owned();
                    if s.is_empty() {
                        ".".into()
                    } else {
                        s
                    }
                })
                .unwrap_or_else(|_| cp.to_owned());
            let name = m["displayName"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    p.file_name()
                        .map_or_else(|| cp.to_owned(), |n| n.to_string_lossy().into_owned())
                });
            let mid = m["memberId"].as_str().map(str::to_owned);
            targets.push((p, rel, name, mid));
        }
    }
    if targets.is_empty() && member_filter.is_none() && args["discoverNested"] != false {
        let max_depth = args["maxDepth"].as_u64().unwrap_or(3).min(8) as usize;
        if root_path.join(".git").exists() {
            let name = root_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| workspace_root.clone());
            targets.push((root_path.clone(), ".".into(), name, None));
        } else {
            let scan = super::groups::scan_nested_repos(
                &root_path,
                max_depth,
                100,
                Some(8_000),
                None,
                |_| {},
            );
            for r in scan["repos"].as_array().into_iter().flatten() {
                if let Some(rp) = r["path"].as_str() {
                    let p = PathBuf::from(rp);
                    let rel = p
                        .strip_prefix(&root_path)
                        .map(|r| r.to_string_lossy().into_owned())
                        .unwrap_or_else(|_| rp.to_owned());
                    let name = r["displayName"].as_str().unwrap_or(&rel).to_owned();
                    targets.push((p, rel, name, None));
                }
            }
        }
    }

    let mut repositories = Vec::new();
    let mut total_changed = 0_usize;
    for (p, rel, name, mid) in targets {
        let repo_status = read_member_git_status(&p, &rel, &name, mid.as_deref());
        total_changed += repo_status["changes"].as_array().map_or(0, Vec::len);
        repositories.push(repo_status);
    }
    Ok(json!({
        "workspaceRoot": workspace_root,
        "repositories": repositories,
        "totalChangedFiles": total_changed,
        "scannedAt": now(),
    }))
}

fn read_member_git_status(root: &Path, rel: &str, name: &str, member_id: Option<&str>) -> Value {
    let mut row = json!({
        "rootPath": root.to_string_lossy(),
        "relativePath": rel,
        "displayName": name,
        "branch": Value::Null,
        "upstream": Value::Null,
        "ahead": 0,
        "behind": 0,
        "changes": [],
    });
    if let Some(mid) = member_id {
        row["memberId"] = json!(mid);
    }
    let out = match git_read(
        root,
        [
            "status",
            "--porcelain=v1",
            "-z",
            "--branch",
            "--untracked-files=all",
        ],
    ) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) => {
            row["error"] = json!(e.message);
            return row;
        }
    };
    let head_oid = git(root, ["rev-parse", "HEAD"]).ok();
    if let Some(oid) = &head_oid {
        row["headOid"] = json!(oid);
    }
    let mut changes = Vec::new();
    let mut entries = out.split('\0').peekable();
    while let Some(entry) = entries.next() {
        if entry.is_empty() {
            continue;
        }
        if let Some(header) = entry.strip_prefix("## ") {
            parse_branch_header(header, &mut row);
            continue;
        }
        if entry.len() < 4 {
            continue;
        }
        let xy = &entry[..2];
        let mut bytes = xy.bytes();
        let (x, y) = (bytes.next().unwrap_or(b' '), bytes.next().unwrap_or(b' '));
        let file = &entry[3..];
        let old_path = matches!(x, b'R' | b'C').then(|| entries.next().unwrap_or_default());
        let untracked = x == b'?' && y == b'?';
        let unmerged = matches!((x, y), (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D'));
        let staged = !untracked && x != b' ';
        let unstaged = !untracked && y != b' ';
        let mut item = json!({
            "path": file,
            "indexStatus": (x as char).to_string(),
            "worktreeStatus": (y as char).to_string(),
            "staged": staged,
            "unstaged": unstaged,
            "untracked": untracked,
        });
        if unmerged {
            item["unmerged"] = json!(true);
        }
        if let Some(old) = old_path.filter(|s| !s.is_empty()) {
            item["oldPath"] = json!(old);
        }
        changes.push(item);
    }
    let token = format!(
        "{}:{}:{}",
        head_oid.as_deref().unwrap_or("unborn"),
        row["branch"].as_str().unwrap_or("detached"),
        changes.len()
    );
    row["statusToken"] = json!(token);
    row["changes"] = Value::Array(changes);
    row
}

fn parse_branch_header(header: &str, row: &mut Value) {
    let header = header.strip_prefix("No commits yet on ").unwrap_or(header);
    if header.starts_with("HEAD (no branch)") {
        return;
    }
    let (branches, bracket) = match header.split_once(" [") {
        Some((b, rest)) => (b, Some(rest.trim_end_matches(']'))),
        None => (header, None),
    };
    let (local, up) = match branches.split_once("...") {
        Some((l, u)) => (l, Some(u)),
        None => (branches, None),
    };
    if !local.is_empty() {
        row["branch"] = json!(local);
    }
    if let Some(u) = up.filter(|s| !s.is_empty()) {
        row["upstream"] = json!(u);
    }
    if let Some(stats) = bracket {
        for part in stats.split(", ") {
            if let Some(n) = part
                .strip_prefix("ahead ")
                .and_then(|s| s.parse::<u64>().ok())
            {
                row["ahead"] = json!(n);
            } else if let Some(n) = part
                .strip_prefix("behind ")
                .and_then(|s| s.parse::<u64>().ok())
            {
                row["behind"] = json!(n);
            }
        }
    }
}

pub fn commit_companion_member(backend: &Backend, args: &Value) -> Answer {
    let msg = args["message"].as_str().unwrap_or_default().trim();
    if msg.is_empty() {
        return Err("Commit message is required".into());
    }
    let member_root = PathBuf::from(args["memberRootPath"].as_str().unwrap_or_default());
    if !member_root.is_dir() {
        return Err("Companion repository not found in this workspace".into());
    }
    let selected: Vec<String> = args["selectedPaths"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let committed_staged_only = if !selected.is_empty() {
        git_with_input(
            &member_root,
            [
                "--literal-pathspecs",
                "add",
                "--all",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ],
            selected.join("\0").as_bytes(),
        )?;
        false
    } else {
        let has_staged = !git_read(&member_root, ["diff", "--cached", "--name-only"])?.is_empty();
        if !has_staged && args["stageAllIfIndexEmpty"] != false {
            git(&member_root, ["add", "--all"])?;
            false
        } else {
            has_staged
        }
    };
    git_with_input(&member_root, ["commit", "--file=-"], msg.as_bytes())?;
    let hash = git(&member_root, ["rev-parse", "--short", "HEAD"])?;
    backend.git_changed(&member_root.to_string_lossy());
    Ok(json!({ "commitHash": hash, "committedStagedOnly": committed_staged_only }))
}

pub fn push_companion_member(backend: &Backend, args: &Value) -> Answer {
    let member_root = PathBuf::from(args["memberRootPath"].as_str().unwrap_or_default());
    if !member_root.is_dir() {
        return Err("Companion repository not found in this workspace".into());
    }
    let branch = git(&member_root, ["symbolic-ref", "--short", "-q", "HEAD"])
        .map_err(|_| "Cannot push from a detached HEAD.")?;
    let mut cmd = vec!["push".to_owned()];
    if args["forceWithLease"] == true || args["forceWithLease"].is_object() {
        cmd.push("--force-with-lease".into());
    }
    let has_up = git(
        &member_root,
        ["rev-parse", "--verify", "--quiet", "@{upstream}"],
    )
    .is_ok();
    let remote = args["pushTarget"]["remoteName"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| {
            git(&member_root, ["remote"])
                .ok()
                .and_then(|r| {
                    r.lines()
                        .find(|l| *l == "origin")
                        .or_else(|| r.lines().next())
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| "origin".into())
        });
    if let Some(target_branch) = args["pushTarget"]["branchName"].as_str() {
        cmd.extend([
            "--set-upstream".into(),
            remote.clone(),
            format!("HEAD:refs/heads/{target_branch}"),
        ]);
    } else if args["setUpstream"] == true || !has_up {
        cmd.extend(["--set-upstream".into(), remote.clone(), "HEAD".into()]);
    }
    git(&member_root, cmd)?;
    backend.git_changed(&member_root.to_string_lossy());
    Ok(json!({ "branch": branch, "remote": remote, "compareUrl": Value::Null }))
}

pub fn companion_file_diff(args: &Value) -> Answer {
    let member_root = PathBuf::from(args["memberRootPath"].as_str().unwrap_or_default());
    let file_path = args["filePath"]
        .as_str()
        .unwrap_or_default()
        .trim_start_matches("./");
    if file_path.is_empty()
        || Path::new(file_path).is_absolute()
        || file_path.starts_with(['/', '\\'])
        || file_path
            .split(['/', '\\'])
            .any(|s| s == ".." || s == ".git")
    {
        return Err("Invalid file path".into());
    }
    if args["untracked"] == true {
        let full = member_root.join(file_path);
        let text = std::fs::read_to_string(&full).unwrap_or_default();
        let lines: Vec<String> = text
            .trim_end_matches('\n')
            .lines()
            .map(|l| format!("+{l}"))
            .collect();
        return Ok(
            json!({ "diff": format!("--- /dev/null\n+++ b/{file_path}\n{}", lines.join("\n")) }),
        );
    }
    let staged = git_read(
        &member_root,
        ["diff", "--no-color", "--cached", "--", file_path],
    )
    .map(|b| String::from_utf8_lossy(&b).into_owned())
    .unwrap_or_default();
    let unstaged = git_read(&member_root, ["diff", "--no-color", "--", file_path])
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let diff = match (!staged.trim().is_empty(), !unstaged.trim().is_empty()) {
        (true, true) => format!(
            "=== Staged (will be committed) ===\n{}\n\n=== Unstaged (not in commit) ===\n{}",
            staged.trim_end(),
            unstaged.trim_end()
        ),
        (true, false) => staged,
        (false, _) => unstaged,
    };
    Ok(json!({ "diff": diff }))
}

// ---- IPC handlers ----

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let args = call.arg(0).clone();
    let own = backend.clone();
    match call.channel.as_str() {
        "projects:list" => Reply::ok(Value::Array(list_projects(backend))),
        "projects:create" => Reply::ok(create_standalone_project(backend, &args)),
        "projects:deleteStandalone" => {
            let pid = args["projectId"].as_str().unwrap_or_default();
            Reply::ok(delete_standalone_project(backend, pid).unwrap_or(Value::Null))
        }
        "projects:update" => {
            let pid = args["projectId"]
                .as_str()
                .or_else(|| args["repoId"].as_str())
                .unwrap_or_default();
            Reply::ok(update_project(backend, pid, &args["updates"]).unwrap_or(Value::Null))
        }
        "projects:probeMemberPath" => Reply::later(move || {
            Ok(probe_member_path(
                args["path"].as_str().unwrap_or_default(),
                &own.home,
            ))
        }),
        "projects:getMultiRepoStatus" => Reply::later(move || multi_repo_status(&own, &args)),
        "projects:commitCompanionMember" => {
            Reply::later(move || commit_companion_member(&own, &args))
        }
        "projects:pushCompanionMember" => Reply::later(move || push_companion_member(&own, &args)),
        "projects:getCompanionFileDiff" => Reply::later(move || companion_file_diff(&args)),
        "projects:listSecretBindings" => {
            let pid = args["projectId"].as_str().unwrap_or_default();
            Reply::ok(Value::Array(list_secret_bindings(backend, pid)))
        }
        "projects:setSecretBinding" => Reply::later(move || set_secret_binding(&own, &args)),
        "projects:deleteSecretBinding" => {
            let pid = args["projectId"].as_str().unwrap_or_default();
            let name = args["name"].as_str().unwrap_or_default();
            Reply::ok(json!(delete_secret_binding(backend, pid, name)))
        }
        "projects:checkSecretsReadiness" => Reply::ok(check_secrets_readiness(backend, &args)),
        "projectHostSetups:list" => Reply::ok(Value::Array(list_host_setups(backend))),
        "projectHostSetups:create" => Reply::later(move || create_host_setup(&own, &args)),
        "projectHostSetups:setupExistingFolder" => {
            Reply::later(move || setup_existing_folder(&own, &args))
        }
        "projectHostSetups:update" => Reply::later(move || update_host_setup(&own, &args)),
        "projectHostSetups:delete" => Reply::later(move || delete_host_setup(&own, &args)),
        _ => None,
    }
}
