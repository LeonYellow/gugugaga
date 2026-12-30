//! Project setup and archive hooks: reading `gugugaga.yaml`, checking trust/approval, writing
//! runner scripts, running archive scripts before deletion, and `.gugugaga/issue-command`.

use serde_json::{json, Map, Value};
use std::collections::HashSet;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::super::document::write_whole;
use super::super::programs::{git, git_bytes};
use super::super::{new_id, wire, Answer, Backend, Call, Reply};
pub use super::hooks_archive::{
    read_issue_command, run_archive_hook_gate, unread_archive, without_shared, write_issue_command,
};
use super::hooks_yaml::{
    has_unrecognized_keys, hash_trust_content, inspect_setup_script_imports, parse_gugugaga_yaml,
};

pub(crate) fn owner_repo_root(owner: &Value, hooks_root: &Path) -> String {
    owner["path"]
        .as_str()
        .or_else(|| owner["parentPath"].as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| hooks_root.to_string_lossy().into_owned())
}

pub fn default_hook_settings() -> Value {
    json!({
        "mode": "auto",
        "setupRunPolicy": "run-by-default",
        "setupAgentStartupPolicy": "start-immediately",
        "scripts": { "setup": "", "archive": "" },
    })
}

pub fn load_hooks(root: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(root.join("gugugaga.yaml")).ok()?;
    parse_gugugaga_yaml(&text)
}

/// Reads `gugugaga.yaml` at the ref a create checks out, falling back to the working tree.
pub fn load_hooks_for_create_source(root: &Path, source: &Value) -> Option<Value> {
    let git_ref = source["baseBranch"]
        .as_str()
        .or_else(|| source["branchName"].as_str())
        .or_else(|| source["ref"].as_str())
        .filter(|s| !s.trim().is_empty())?;
    let spec = format!("{git_ref}:gugugaga.yaml");
    let bytes = git_bytes(root, ["show", &spec]).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    parse_gugugaga_yaml(&text)
}

pub fn scope_hooks_to_kind(is_folder: bool, hooks: Option<Value>) -> Option<Value> {
    let mut hooks = hooks?;
    if is_folder {
        if let Some(obj) = hooks.as_object_mut() {
            obj.remove("defaultTabs");
        }
    }
    Some(hooks)
}

pub fn inspect_hooks(root: &Path, is_folder: bool, create_source: Option<&Value>) -> Value {
    if let Some(source) = create_source.filter(|v| v.is_object()) {
        if let Some(hooks) =
            scope_hooks_to_kind(is_folder, load_hooks_for_create_source(root, source))
        {
            return json!({ "status": "ok", "hasHooks": true, "hooks": hooks, "mayNeedUpdate": false });
        }
    }
    let path = root.join("gugugaga.yaml");
    let Ok(content) = std::fs::read_to_string(&path) else {
        return json!({ "status": "ok", "hasHooks": false, "hooks": null, "mayNeedUpdate": false });
    };
    let hooks = scope_hooks_to_kind(is_folder, parse_gugugaga_yaml(&content));
    let may_need_update = hooks.is_none() && has_unrecognized_keys(&content);
    json!({
        "status": "ok",
        "hasHooks": true,
        "hooks": hooks,
        "mayNeedUpdate": may_need_update,
    })
}

pub fn command_source_policy(hook_settings: &Value, has_local: bool) -> &str {
    match hook_settings["commandSourcePolicy"].as_str() {
        Some(p @ ("local-only" | "run-both" | "shared-only")) => p,
        None if has_local => "local-only",
        _ => "shared-only",
    }
}

fn trim_non_empty(val: &Value) -> Option<&str> {
    val.as_str().map(str::trim).filter(|s| !s.is_empty())
}

pub fn effective_script(
    hook_settings: &Value,
    yaml_hooks: Option<&Value>,
    kind: &str,
) -> Option<String> {
    let local = trim_non_empty(&hook_settings["scripts"][kind]);
    let shared = yaml_hooks.and_then(|h| trim_non_empty(&h["scripts"][kind]));
    match command_source_policy(hook_settings, local.is_some()) {
        "local-only" => local.map(str::to_owned),
        "run-both" => match (shared, local) {
            (Some(s), Some(l)) => Some(format!("{s}\n{l}")),
            (Some(s), None) => Some(s.to_owned()),
            (None, Some(l)) => Some(l.to_owned()),
            (None, None) => None,
        },
        _ => shared.map(str::to_owned),
    }
}

/// The exact text covered by a setup trust approval: `scripts.setup` plus command-bearing `defaultTabs`.
pub fn setup_trust_content(yaml_hooks: Option<&Value>) -> String {
    let Some(yaml) = yaml_hooks else {
        return String::new();
    };
    let mut parts = Vec::new();
    if let Some(setup) = trim_non_empty(&yaml["scripts"]["setup"]) {
        parts.push(setup.to_owned());
    }
    for (idx, tab) in yaml["defaultTabs"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        if let Some(cmd) = trim_non_empty(&tab["command"]) {
            let label = trim_non_empty(&tab["title"])
                .map(|t| format!(" {t}"))
                .unwrap_or_default();
            parts.push(format!("# defaultTabs[{}]{label}\n{cmd}", idx + 1));
        }
    }
    parts.join("\n\n")
}

pub fn setup_config_for_owner(owner: &Value, yaml_hooks: Option<&Value>) -> Value {
    let hs = &owner["hookSettings"];
    let local = trim_non_empty(&hs["scripts"]["setup"]);
    let policy = command_source_policy(hs, local.is_some());
    if policy == "local-only" {
        return match local {
            Some(cmd) => json!({ "source": "local", "command": cmd, "kind": "setup" }),
            None => Value::Null,
        };
    }
    let yaml_setup = yaml_hooks
        .and_then(|h| trim_non_empty(&h["scripts"]["setup"]))
        .is_some();
    let has_tab_cmds = yaml_hooks
        .and_then(|h| h["defaultTabs"].as_array())
        .is_some_and(|tabs| tabs.iter().any(|t| trim_non_empty(&t["command"]).is_some()));
    let yaml_cmd = setup_trust_content(yaml_hooks);
    let kind = match (yaml_setup, has_tab_cmds) {
        (true, true) => "setup-and-default-tabs",
        (false, true) => "default-tabs",
        _ => "setup",
    };
    if policy == "run-both" {
        if let Some(loc) = local {
            return if !yaml_cmd.is_empty() {
                json!({ "source": "both", "command": format!("{yaml_cmd}\n\n{loc}"), "kind": kind })
            } else {
                json!({ "source": "local", "command": loc, "kind": "setup" })
            };
        }
    }
    if !yaml_cmd.is_empty() {
        json!({ "source": "yaml", "command": yaml_cmd, "kind": kind })
    } else {
        Value::Null
    }
}

pub fn setup_run_policy(owner: &Value) -> &str {
    owner["hookSettings"]["setupRunPolicy"]
        .as_str()
        .unwrap_or("run-by-default")
}

pub fn should_run_setup(owner: &Value, decision: Option<&str>) -> Result<bool, String> {
    match decision.unwrap_or("inherit") {
        "run" => Ok(true),
        "skip" => Ok(false),
        _ => match setup_run_policy(owner) {
            "ask" => Err("Setup decision required for this repository".into()),
            "run-by-default" => Ok(true),
            _ => Ok(false),
        },
    }
}

/// Checks persisted trust in UI state (`trustedGugugagaHooks`) for a repo or group key.
pub fn is_trusted_in_ui(trusted: &Value, owner_key: &str, kind: &str, content_hash: &str) -> bool {
    let entry = &trusted[owner_key];
    if entry["all"].is_object() {
        return true;
    }
    let kind_entry = &entry[kind];
    if kind_entry["contentHash"].as_str() == Some(content_hash) {
        return true;
    }
    kind_entry["previousContentHashes"]
        .as_array()
        .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(content_hash)))
}

pub fn collect_approved_hashes(args: &Value) -> Option<HashSet<String>> {
    let mut set = HashSet::new();
    let mut specified = false;
    if let Some(h) = args["approvedSetupHash"].as_str() {
        specified = true;
        if !h.is_empty() {
            set.insert(h.to_owned());
        }
    }
    if let Some(arr) = args["approvedSetupHashes"].as_array() {
        specified = true;
        for h in arr.iter().filter_map(Value::as_str) {
            if !h.is_empty() {
                set.insert(h.to_owned());
            }
        }
    }
    specified.then_some(set)
}

pub enum SetupTrustVerdict {
    Run,
    Mismatch {
        content_hash: String,
        script_content: String,
    },
    Unapproved {
        content_hash: String,
        script_content: String,
    },
}

/// Decides whether shared `gugugaga.yaml` setup commands are approved to run.
pub fn verify_setup_trust(
    owner: &Value,
    owner_trust_key: &str,
    yaml_hooks: Option<&Value>,
    approved: Option<&HashSet<String>>,
    trusted_ui: &Value,
) -> SetupTrustVerdict {
    let local = trim_non_empty(&owner["hookSettings"]["scripts"]["setup"]);
    if command_source_policy(&owner["hookSettings"], local.is_some()) == "local-only" {
        return SetupTrustVerdict::Run;
    }
    let content = setup_trust_content(yaml_hooks);
    if content.is_empty() {
        return SetupTrustVerdict::Run;
    }
    let hash = hash_trust_content(&content);
    if let Some(hashes) = approved {
        return if hashes.contains(&hash) {
            SetupTrustVerdict::Run
        } else {
            SetupTrustVerdict::Mismatch {
                content_hash: hash,
                script_content: content,
            }
        };
    }
    if is_trusted_in_ui(trusted_ui, owner_trust_key, "setup", &hash) {
        SetupTrustVerdict::Run
    } else {
        SetupTrustVerdict::Unapproved {
            content_hash: hash,
            script_content: content,
        }
    }
}

pub fn default_tabs_launch(
    owner: &Value,
    yaml_hooks: Option<&Value>,
    run_commands: bool,
    only_with_command: Option<bool>,
) -> Option<Value> {
    let tabs = yaml_hooks?.get("defaultTabs")?.as_array()?;
    let filtered: Vec<Value> = tabs
        .iter()
        .filter(|t| {
            let has_cmd = trim_non_empty(&t["command"]).is_some();
            only_with_command.is_none_or(|want| has_cmd == want)
        })
        .cloned()
        .collect();
    if filtered.is_empty() {
        return None;
    }
    let local = trim_non_empty(&owner["hookSettings"]["scripts"]["setup"]);
    let shared_ok = command_source_policy(&owner["hookSettings"], local.is_some()) != "local-only";
    let has_cmds = filtered
        .iter()
        .any(|t| trim_non_empty(&t["command"]).is_some());
    Some(json!({
        "tabs": filtered,
        "runCommands": run_commands && shared_ok && has_cmds,
    }))
}

pub fn setup_env_vars(
    repo_root: &str,
    workspace_path: &str,
    worktree_id: &str,
    display_name: Option<&str>,
    is_folder: bool,
) -> Map<String, Value> {
    let ws_name = display_name
        .filter(|_| is_folder)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            workspace_path
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(workspace_path)
        });
    let mut env = Map::new();
    for (k, v) in [
        ("GUGUGAGA_ROOT_PATH", repo_root),
        ("GUGUGAGA_WORKTREE_PATH", workspace_path),
        ("CONDUCTOR_ROOT_PATH", repo_root),
        ("CONDUCTOR_WORKSPACE_PATH", workspace_path),
        ("SUPERSET_ROOT_PATH", repo_root),
        ("SUPERSET_WORKSPACE_PATH", workspace_path),
        ("GHOSTX_ROOT_PATH", repo_root),
        ("GUGUGAGA_WORKSPACE_NAME", ws_name),
        ("CONDUCTOR_WORKSPACE_NAME", ws_name),
        ("SUPERSET_WORKSPACE_NAME", ws_name),
        ("GUGUGAGA_WORKSPACE_ID", worktree_id),
        ("GUGUGAGA_WORKTREE_ID", worktree_id),
        ("GUGUGAGA_GIT_CREDENTIAL_GUARD", "guard"),
    ] {
        env.insert(k.into(), json!(v));
    }
    env
}

pub fn build_posix_runner_script(script: &str) -> String {
    let normalized = script.replace("\r\n", "\n").replace('\r', "\n");
    let body = match normalized.strip_prefix("#!") {
        Some(rest) => rest.split_once('\n').map_or("", |(_, tail)| tail),
        None => normalized.as_str(),
    };
    format!("#!/usr/bin/env bash\nset -e\n{body}\n")
}

/// Writes an executable runner script for the worktree or folder workspace and returns `WorktreeSetupLaunch`.
#[allow(clippy::too_many_arguments)]
pub fn create_setup_runner(
    owner: &Value,
    hooks_root: &Path,
    workspace_path: &Path,
    worktree_id: &str,
    display_name: Option<&str>,
    script: &str,
    yaml_hooks: Option<&Value>,
    is_folder: bool,
) -> Result<Value, String> {
    let runner_path = if is_folder {
        let safe_id: String = worktree_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let dir = hooks_root.join(".gugugaga/setup-runners");
        let _ = std::fs::create_dir_all(&dir);
        dir.join(format!("{safe_id}.sh"))
    } else {
        let git_path = git(
            workspace_path,
            ["rev-parse", "--git-path", "gugugaga/setup-runner.sh"],
        )
        .map(PathBuf::from)
        .unwrap_or_else(|_| workspace_path.join(".git/gugugaga/setup-runner.sh"));
        if git_path.is_absolute() {
            git_path
        } else {
            workspace_path.join(git_path)
        }
    };
    let text = build_posix_runner_script(script);
    write_whole(&runner_path, text.as_bytes())
        .map_err(|e| format!("Could not write setup runner: {e}"))?;
    #[cfg(unix)]
    let _ = std::fs::set_permissions(&runner_path, std::fs::Permissions::from_mode(0o755));

    let wait_policy = owner["hookSettings"]["setupAgentStartupPolicy"]
        .as_str()
        .or_else(|| yaml_hooks.and_then(|h| h["setupAgentStartupPolicy"].as_str()));
    let repo_root = owner_repo_root(owner, hooks_root);
    let env_vars = setup_env_vars(
        &repo_root,
        &workspace_path.to_string_lossy(),
        worktree_id,
        display_name,
        is_folder,
    );
    let mut launch = json!({
        "runnerScriptPath": runner_path.to_string_lossy(),
        "envVars": Value::Object(env_vars),
    });
    if is_folder && hooks_root != workspace_path {
        launch["cwd"] = json!(hooks_root.to_string_lossy());
    }
    if wait_policy == Some("wait-for-setup") {
        launch["waitForAgentStartup"] = json!(true);
    }
    Ok(launch)
}

/// Evaluates setup hooks for a newly created workspace and builds the fields to merge into the reply.
#[allow(clippy::too_many_arguments)]
pub fn prepare_create_setup(
    backend: &Backend,
    owner: &Value,
    owner_trust_key: &str,
    hooks_root: &Path,
    workspace_path: &Path,
    worktree_id: &str,
    display_name: Option<&str>,
    args: &Value,
    is_folder: bool,
) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
    let yaml_hooks = scope_hooks_to_kind(is_folder, load_hooks(hooks_root));
    let requested = args["setupDecision"].as_str().unwrap_or("inherit");
    let startup_policy = owner["hookSettings"]["setupAgentStartupPolicy"]
        .as_str()
        .or_else(|| {
            yaml_hooks
                .as_ref()
                .and_then(|h| h["setupAgentStartupPolicy"].as_str())
        })
        .unwrap_or("start-immediately");
    let setup_script = effective_script(&owner["hookSettings"], yaml_hooks.as_ref(), "setup");
    let has_tab_cmds = yaml_hooks
        .as_ref()
        .and_then(|h| h["defaultTabs"].as_array())
        .is_some_and(|tabs| tabs.iter().any(|t| trim_non_empty(&t["command"]).is_some()));
    let hook_found = setup_script.is_some() || has_tab_cmds;

    if !hook_found {
        if let Some(tabs) = default_tabs_launch(owner, yaml_hooks.as_ref(), false, None) {
            out.insert("defaultTabs".into(), tabs);
        }
        out.insert(
            "setupReceipt".into(),
            json!({
                "requested": requested,
                "hookFound": false,
                "startupPolicy": startup_policy,
                "state": "not_configured",
            }),
        );
        return Ok(out);
    }

    let will_run = should_run_setup(owner, args["setupDecision"].as_str())?;
    if !will_run {
        if let Some(tabs) = default_tabs_launch(owner, yaml_hooks.as_ref(), false, None) {
            out.insert("defaultTabs".into(), tabs);
        }
        out.insert(
            "setupReceipt".into(),
            json!({
                "requested": requested,
                "hookFound": true,
                "startupPolicy": startup_policy,
                "state": "skipped",
            }),
        );
        return Ok(out);
    }

    let approved = collect_approved_hashes(args);
    let trusted_ui = backend.preferences.ui()["trustedGugugagaHooks"].clone();
    match verify_setup_trust(
        owner,
        owner_trust_key,
        yaml_hooks.as_ref(),
        approved.as_ref(),
        &trusted_ui,
    ) {
        SetupTrustVerdict::Mismatch {
            content_hash,
            script_content,
        } => {
            out.insert(
                "setupTrustMismatch".into(),
                json!({ "contentHash": content_hash, "scriptContent": script_content }),
            );
            if let Some(tabs) = default_tabs_launch(owner, yaml_hooks.as_ref(), false, Some(false))
            {
                out.insert("defaultTabs".into(), tabs);
            }
            out.insert(
                "setupReceipt".into(),
                json!({
                    "requested": requested,
                    "hookFound": true,
                    "startupPolicy": startup_policy,
                    "state": "skipped",
                }),
            );
            return Ok(out);
        }
        SetupTrustVerdict::Unapproved {
            content_hash,
            script_content,
        } => {
            out.insert(
                "setupTrustMismatch".into(),
                json!({ "contentHash": content_hash, "scriptContent": script_content }),
            );
            if let Some(tabs) = default_tabs_launch(owner, yaml_hooks.as_ref(), false, Some(false))
            {
                out.insert("defaultTabs".into(), tabs);
            }
            out.insert(
                "setupReceipt".into(),
                json!({
                    "requested": requested,
                    "hookFound": true,
                    "startupPolicy": startup_policy,
                    "state": "skipped",
                    "unapprovedSharedSetupSkipped": true,
                }),
            );
            return Ok(out);
        }
        SetupTrustVerdict::Run => {}
    }

    if let Some(script) = setup_script {
        let launch = create_setup_runner(
            owner,
            hooks_root,
            workspace_path,
            worktree_id,
            display_name,
            &script,
            yaml_hooks.as_ref(),
            is_folder,
        )?;
        out.insert("setup".into(), launch);
    }
    if let Some(tabs) = default_tabs_launch(owner, yaml_hooks.as_ref(), true, None) {
        out.insert("defaultTabs".into(), tabs);
    }
    out.insert(
        "setupReceipt".into(),
        json!({
            "requested": requested,
            "hookFound": true,
            "startupPolicy": startup_policy,
            "state": "running",
        }),
    );
    Ok(out)
}

/// Runs approved setup and command-bearing defaultTabs in visible terminal tabs of an existing workspace.
pub fn run_approved_setup(backend: &Backend, worktree_id: &str, approved_hash: &str) -> Answer {
    let (owner, trust_key, hooks_root, ws_path, display_name, is_folder) =
        resolve_setup_target(backend, worktree_id)?;
    let yaml_hooks = scope_hooks_to_kind(is_folder, load_hooks(&hooks_root));
    let mut approved = HashSet::new();
    approved.insert(approved_hash.to_owned());
    let empty_ui = json!({});
    if let SetupTrustVerdict::Mismatch {
        content_hash,
        script_content,
    } = verify_setup_trust(
        &owner,
        &trust_key,
        yaml_hooks.as_ref(),
        Some(&approved),
        &empty_ui,
    ) {
        return Ok(json!({
            "status": "mismatch",
            "setupTrustMismatch": { "contentHash": content_hash, "scriptContent": script_content },
        }));
    }
    let setup_script = effective_script(&owner["hookSettings"], yaml_hooks.as_ref(), "setup");
    let cmd_tabs = default_tabs_launch(&owner, yaml_hooks.as_ref(), true, Some(true));
    if setup_script.is_none() && cmd_tabs.is_none() {
        return Ok(json!({ "status": "not_configured" }));
    }
    if let Some(script) = setup_script {
        let launch = create_setup_runner(
            &owner,
            &hooks_root,
            &ws_path,
            worktree_id,
            display_name.as_deref(),
            &script,
            yaml_hooks.as_ref(),
            is_folder,
        )?;
        let runner = launch["runnerScriptPath"].as_str().unwrap_or_default();
        let escaped = runner.replace('\'', "'\\''");
        let cmd = format!("bash '{escaped}'");
        let tab_id = format!("tab-{}", new_id());
        let leaf_id = format!("leaf-{}", new_id());
        backend.terminals.create(
            backend,
            &json!({
                "worktree": worktree_id,
                "tabId": tab_id,
                "leafId": leaf_id,
                "title": if backend.speaks_chinese() { "安装" } else { "Setup" },
                "command": cmd,
                "env": launch["envVars"],
            }),
        )?;
    }
    if let Some(tabs) = cmd_tabs.and_then(|t| t["tabs"].as_array().cloned()) {
        for tab in tabs {
            if let Some(cmd) = trim_non_empty(&tab["command"]) {
                let tab_id = format!("tab-{}", new_id());
                let leaf_id = format!("leaf-{}", new_id());
                let title = tab["title"].as_str().unwrap_or("Terminal");
                let _ = backend.terminals.create(
                    backend,
                    &json!({
                        "worktree": worktree_id,
                        "tabId": tab_id,
                        "leafId": leaf_id,
                        "title": title,
                        "command": cmd,
                    }),
                );
            }
        }
    }
    Ok(json!({ "status": "started" }))
}

type SetupTarget = (Value, String, PathBuf, PathBuf, Option<String>, bool);

fn resolve_setup_target(backend: &Backend, worktree_id: &str) -> Result<SetupTarget, String> {
    if let Some(folder_id) = worktree_id.strip_prefix("folder:") {
        let fw = backend
            .projects
            .folder_workspace(folder_id)
            .ok_or_else(|| format!("Folder workspace not found: {folder_id}"))?;
        let gid = fw["projectGroupId"].as_str().unwrap_or_default();
        let group = backend
            .projects
            .project_group(gid)
            .ok_or_else(|| format!("Project group not found: {gid}"))?;
        let hooks_root = PathBuf::from(
            group["parentPath"]
                .as_str()
                .or_else(|| fw["folderPath"].as_str())
                .unwrap_or_default(),
        );
        let ws_path = PathBuf::from(fw["folderPath"].as_str().unwrap_or_default());
        let trust_key = format!("group:{gid}");
        let name = fw["name"].as_str().map(str::to_owned);
        return Ok((group, trust_key, hooks_root, ws_path, name, true));
    }
    let (repo_id, path) = worktree_id
        .split_once("::")
        .ok_or_else(|| format!("Unknown workspace: {worktree_id}"))?;
    let repo = backend.projects.repo(repo_id)?;
    let is_folder = repo["kind"] == "folder";
    let ws_path = PathBuf::from(path);
    let details = backend.projects.workspace_details(worktree_id);
    let name = details["displayName"].as_str().map(str::to_owned);
    Ok((
        repo,
        repo_id.to_owned(),
        ws_path.clone(),
        ws_path,
        name,
        is_folder,
    ))
}

/// What new workspaces of a project begin with: whether there is a setup, whether it runs unless
/// somebody says otherwise, and its commands if the user has not read these yet.
fn setup_of(backend: &Backend, repo_id: &str, source: &Value) -> Answer {
    let repo = backend.projects.repo(repo_id)?;
    let root = PathBuf::from(repo["path"].as_str().unwrap_or_default());
    // A workspace gets the file of the commit it begins at, whatever the project's own folder has.
    let base = source["baseBranch"].as_str().unwrap_or_default();
    let commit = format!("{base}^{{commit}}");
    let is_known = !base.is_empty()
        && !base.starts_with('-')
        && git(&root, ["rev-parse", "--verify", "--quiet", &commit]).is_ok();
    let hooks = if is_known {
        load_hooks_for_create_source(&root, source)
    } else {
        load_hooks_for_create_source(&root, source).or_else(|| load_hooks(&root))
    };
    let hooks = scope_hooks_to_kind(repo["kind"] == "folder", hooks);
    let trusted = &backend.preferences.ui()["trustedGugugagaHooks"];
    let verdict = verify_setup_trust(&repo, repo_id, hooks.as_ref(), None, trusted);
    let unread = match verdict {
        SetupTrustVerdict::Run => Value::Null,
        SetupTrustVerdict::Mismatch {
            content_hash,
            script_content,
        }
        | SetupTrustVerdict::Unapproved {
            content_hash,
            script_content,
        } => json!({ "contentHash": content_hash, "scriptContent": script_content }),
    };
    let tabs = default_tabs_launch(&repo, hooks.as_ref(), true, Some(true));
    let script = effective_script(&repo["hookSettings"], hooks.as_ref(), "setup");
    let runs = tabs.is_some_and(|it| it["runCommands"] == true);
    let waits = repo["hookSettings"]["setupAgentStartupPolicy"] == "wait-for-setup";
    let mut told = json!({
        "exists": script.is_some() || runs, "runs": should_run_setup(&repo, None).unwrap_or(false),
        "asks": setup_run_policy(&repo) == "ask", "waits": waits, "unread": unread,
    });
    let what = setup_config_for_owner(&repo, hooks.as_ref());
    for name in ["kind", "source", "command"] {
        told[name] = what[name].clone();
    }
    Ok(told)
}

// ---- IPC handlers ----

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let args = call.arg(0).clone();
    let own = backend.clone();
    match call.channel.as_str() {
        "hooks:check" => Reply::later(move || {
            let repo_id = args["repoId"].as_str().unwrap_or_default();
            let Ok(repo) = own.projects.repo(repo_id) else {
                let status = if args["hostId"].is_string() {
                    "error"
                } else {
                    "ok"
                };
                return Ok(
                    json!({ "status": status, "hasHooks": false, "hooks": null, "mayNeedUpdate": false }),
                );
            };
            let root = PathBuf::from(repo["path"].as_str().unwrap_or_default());
            let create_source = (args["background"] != true && args["createSource"].is_object())
                .then_some(&args["createSource"]);
            Ok(inspect_hooks(
                &root,
                repo["kind"] == "folder",
                create_source,
            ))
        }),
        // What a workspace wants to run before it is deleted, if the user has not read that.
        "hooks:lastScript" => Reply::later(move || {
            let id = args["worktreeId"].as_str().unwrap_or_default();
            let (repo_id, path) = id.split_once("::").ok_or("Unknown workspace")?;
            let repo = own.projects.repo(repo_id)?;
            if repo["connectionId"].is_string() {
                return Ok(Value::Null);
            }
            let trusted = &own.preferences.ui()["trustedGugugagaHooks"];
            Ok(json!(unread_archive(
                &repo,
                repo_id,
                Path::new(path),
                trusted
            )))
        }),
        "hooks:setup" => Reply::later(move || {
            let repo_id = args["repoId"].as_str().unwrap_or_default();
            setup_of(&own, repo_id, &args["createSource"])
        }),
        "hooks:inspectSetupScriptImports" => Reply::later(move || {
            let repo_id = args["repoId"].as_str().unwrap_or_default();
            let Ok(repo) = own.projects.repo(repo_id) else {
                return Ok(json!([]));
            };
            if repo["kind"] == "folder" {
                return Ok(json!([]));
            }
            Ok(Value::Array(inspect_setup_script_imports(Path::new(
                repo["path"].as_str().unwrap_or_default(),
            ))))
        }),
        "hooks:readIssueCommand" => Reply::later(move || {
            let repo_id = args["repoId"].as_str().unwrap_or_default();
            let Ok(repo) = own.projects.repo(repo_id) else {
                return Ok(json!({
                    "status": "ok", "localContent": null, "sharedContent": null,
                    "effectiveContent": null, "localFilePath": "", "source": "none",
                }));
            };
            if repo["kind"] == "folder" {
                return Ok(json!({
                    "status": "ok", "localContent": null, "sharedContent": null,
                    "effectiveContent": null, "localFilePath": "", "source": "none",
                }));
            }
            let root = PathBuf::from(repo["path"].as_str().unwrap_or_default());
            Ok(read_issue_command(&root, args["wakeWslDistro"] == true))
        }),
        "hooks:writeIssueCommand" => Reply::later(move || {
            let repo_id = args["repoId"].as_str().unwrap_or_default();
            let Ok(repo) = own.projects.repo(repo_id) else {
                return Ok(wire::undefined());
            };
            if repo["kind"] == "folder" {
                return Ok(wire::undefined());
            }
            let root = PathBuf::from(repo["path"].as_str().unwrap_or_default());
            write_issue_command(&root, args["content"].as_str().unwrap_or_default())?;
            Ok(wire::undefined())
        }),
        "worktrees:runApprovedSetup" => Reply::later(move || {
            let id = args["worktreeId"].as_str().unwrap_or_default();
            let hash = args["approvedSetupHash"].as_str().unwrap_or_default();
            run_approved_setup(&own, id, hash)
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gugugaga_yaml_with_scripts_tabs_and_worktree_defaults() {
        let yaml = r##"
scripts:
  setup: |
    npm install
    echo ready
  archive: echo bye
setupAgentStartupPolicy: wait-for-setup
issueCommand: "claude 'Fix {{issue}}'"
defaultTabs:
  - title: Dev
    color: "#3b82f6"
    command: npm run dev
  - title: Shell
commands:
  - name: test
    command: npm test
    port: 3000
secrets:
  - API_KEY
  - name: DB_URL
    required: true
    stage: runtime
worktree:
  sharedDirectories:
    - node_modules
    - ../escape
  include:
    - .env.local
"##;
        let parsed = parse_gugugaga_yaml(yaml).unwrap();
        assert_eq!(parsed["scripts"]["setup"], "npm install\necho ready");
        assert_eq!(parsed["scripts"]["archive"], "echo bye");
        assert_eq!(parsed["setupAgentStartupPolicy"], "wait-for-setup");
        assert_eq!(parsed["issueCommand"], "claude 'Fix {{issue}}'");
        assert_eq!(parsed["defaultTabs"].as_array().unwrap().len(), 2);
        assert_eq!(parsed["commands"][0]["port"], 3000);
        assert_eq!(parsed["secrets"].as_array().unwrap().len(), 2);
        assert_eq!(
            parsed["worktree"]["sharedDirectories"],
            json!(["node_modules"])
        );
        assert_eq!(parsed["worktree"]["include"], json!([".env.local"]));
        assert!(!has_unrecognized_keys(yaml));
        assert!(has_unrecognized_keys("futureFeature: 1\n"));
    }

    #[test]
    fn sha256_and_trust_approval_gate_repo_scripts() {
        assert_eq!(
            super::super::hooks_yaml::sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            super::super::hooks_yaml::sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hash_trust_content("  echo hi\n"),
            "56a79f3b115448072387c2480044bfa2cf8f90e4f5fddd8c943b4e051b81f80b"
        );
        let yaml = parse_gugugaga_yaml("scripts:\n  setup: echo hi\n").unwrap();
        let owner = json!({ "id": "r1", "hookSettings": default_hook_settings() });
        let content = setup_trust_content(Some(&yaml));
        let good = hash_trust_content(&content);

        // No approval & no UI trust -> unapproved.
        assert!(matches!(
            verify_setup_trust(&owner, "r1", Some(&yaml), None, &json!({})),
            SetupTrustVerdict::Unapproved { .. }
        ));
        // Wrong hash -> mismatch.
        let wrong: HashSet<String> = ["deadbeef".into()].into_iter().collect();
        assert!(matches!(
            verify_setup_trust(&owner, "r1", Some(&yaml), Some(&wrong), &json!({})),
            SetupTrustVerdict::Mismatch { .. }
        ));
        // Matching hash -> runs.
        let ok: HashSet<String> = [good.clone()].into_iter().collect();
        assert!(matches!(
            verify_setup_trust(&owner, "r1", Some(&yaml), Some(&ok), &json!({})),
            SetupTrustVerdict::Run
        ));
        // Persisted UI trust -> runs without explicit hash.
        let ui = json!({ "r1": { "setup": { "contentHash": good, "approvedAt": 1 } } });
        assert!(matches!(
            verify_setup_trust(&owner, "r1", Some(&yaml), None, &ui),
            SetupTrustVerdict::Run
        ));
        // Local-only policy skips shared yaml trust gate.
        let local_owner = json!({
            "id": "r1",
            "hookSettings": {
                "commandSourcePolicy": "local-only",
                "scripts": { "setup": "echo local", "archive": "" },
            },
        });
        assert!(matches!(
            verify_setup_trust(&local_owner, "r1", Some(&yaml), Some(&wrong), &json!({})),
            SetupTrustVerdict::Run
        ));
    }
}
