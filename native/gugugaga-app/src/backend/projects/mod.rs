//! The user's projects and the workspaces in them.
//!
//! A project is a git repository or a plain folder. Every checkout git knows of is a workspace; what
//! the user adds to one (name, note, order, hooks, lineage) is kept here under the workspace's id.

mod base_sync;
mod cleanup;
mod cleanup_eval;
mod folder_workspaces;
mod fork;
mod groups;
mod hooks;
mod hooks_archive;
mod hooks_yaml;
mod host_setups;
pub mod icons;
pub mod losses;
mod multi_repo;
mod newcomers;
mod rename;
mod rpc;
mod space;
mod textgen;
mod textgen_parse;
mod worktrees;
mod worktrees_extra;

#[cfg(target_os = "macos")]
pub use hooks_yaml::sha256_hex;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
pub use textgen::{split_posix_shell_words, split_shell_words};

use super::programs::{git, git_command};
use super::{finish, new_id, now, Answer, Backend, Call, Document, Reply};

pub use rename::maybe_auto_rename_branch;
pub use rpc::{call, subscribe};

/// The checkout a repository began with.
pub fn main_checkout(folder: &Path) -> Option<PathBuf> {
    let all = worktrees::checkouts(folder).ok()?;
    Some(PathBuf::from(&all.first()?.path))
}

pub struct Projects {
    pub(crate) all: Document,
    pub(crate) home: PathBuf,
    pub(crate) epoch: String,
    sequence: AtomicU64,
    cloning: std::sync::Mutex<Option<u32>>,
    pub(crate) groups: groups::GroupState,
    pub(crate) rename: rename::RenameState,
    pub(crate) cleanup: cleanup::CleanupState,
    pub(crate) space: space::SpaceState,
    pub(crate) textgen: textgen::TextGen,
}

pub fn workspace_id(repo: &str, path: &str) -> String {
    format!("{repo}::{path}")
}

/// The interface's name for the computer a project is on.
pub(crate) fn host(repo: &Value) -> String {
    repo["connectionId"]
        .as_str()
        .map_or_else(|| "local".into(), |it| format!("ssh:{it}"))
}

/// Where a project is on this computer.
pub(crate) fn root(repo: &Value) -> PathBuf {
    PathBuf::from(repo["path"].as_str().unwrap_or_default())
}

/// The folder of a workspace id.
pub fn workspace_path(id: &str) -> Option<&str> {
    id.split_once("::").map(|(_, path)| path)
}

impl Projects {
    pub fn open(state: &Path, home: &Path) -> Self {
        let all = Document::open(state, "projects", || first_project(home));
        heal_default_home(&all, home);
        Self {
            all,
            home: home.to_owned(),
            epoch: new_id(),
            sequence: AtomicU64::new(1),
            cloning: std::sync::Mutex::default(),
            groups: groups::GroupState::default(),
            rename: rename::RenameState::default(),
            cleanup: cleanup::CleanupState::open(state),
            space: space::SpaceState::open(state),
            textgen: textgen::TextGen::default(),
        }
    }

    pub fn flush(&self) {
        self.all.flush();
        self.cleanup.flush();
        self.space.flush();
    }

    pub fn repos(&self) -> Vec<Value> {
        self.all.read()["repos"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    pub fn repo(&self, id: &str) -> Result<Value, String> {
        self.repos()
            .into_iter()
            .find(|repo| repo["id"] == id)
            .ok_or_else(|| format!("Repo not found: {id}"))
    }

    /// Whether a workspace is a plain folder without git.
    pub fn is_folder(&self, workspace: &str) -> bool {
        if workspace.starts_with("folder:") {
            return true;
        }
        let repo = workspace
            .split_once("::")
            .and_then(|it| self.repo(it.0).ok());
        repo.is_some_and(|repo| repo["kind"] == "folder")
    }

    /// The other computer a workspace is on, if it is on one.
    pub fn connection(&self, workspace: &str) -> Option<String> {
        let repo = self.repo(workspace.split_once("::")?.0).ok()?;
        repo["connectionId"].as_str().map(Into::into)
    }

    /// The project a checkout belongs to.
    pub fn repo_at(&self, folder: &str) -> Option<String> {
        let all = self.all.read();
        let mut repos = all["repos"].as_array().into_iter().flatten();
        let own = repos.find(|repo| repo["path"] == folder);
        let own = own.and_then(|repo| repo["id"].as_str().map(Into::into));
        own.or_else(|| {
            let workspaces = all["workspaces"].as_object()?;
            let mut ids = workspaces.keys().filter_map(|id| id.split_once("::"));
            ids.find(|(_, path)| *path == folder)
                .map(|(repo, _)| repo.to_owned())
        })
    }

    pub(crate) fn folder(&self, id: &str) -> Result<PathBuf, String> {
        Ok(root(&self.repo(id)?))
    }

    pub(crate) fn seq(&self) -> u64 {
        self.sequence.load(Ordering::Relaxed)
    }

    pub(crate) fn bump_sequence(&self) {
        self.sequence.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn version(&self) -> Value {
        json!({ "epoch": self.epoch, "sequence": self.seq() })
    }

    pub(crate) fn workspace_details(&self, id: &str) -> Value {
        self.all.read()["workspaces"][id].clone()
    }

    /// How many workspaces have news the user has not seen.
    pub fn unread(&self) -> usize {
        let all = self.all.read();
        let details = all["workspaces"].as_object().into_iter().flatten();
        let folders = all["folderWorkspaces"].as_array().into_iter().flatten();
        details
            .map(|it| it.1)
            .chain(folders)
            .filter(|it| it["isUnread"] == true && it["isArchived"] != true)
            .count()
    }

    pub(crate) fn folder_workspace(&self, id: &str) -> Option<Value> {
        self.all.read()["folderWorkspaces"]
            .as_array()?
            .iter()
            .find(|fw| fw["id"] == id)
            .cloned()
    }

    pub(crate) fn project_group(&self, id: &str) -> Option<Value> {
        self.all.read()["groups"]
            .as_array()?
            .iter()
            .find(|g| g["id"] == id)
            .cloned()
    }

    /// Something happened in a folder workspace, which only matters for the order they come in.
    pub(crate) fn folder_used(&self, id: &str) {
        self.all.change(|all| {
            let mut folders = all["folderWorkspaces"].as_array_mut()?.iter_mut();
            folders.find(|it| it["id"] == id)?["lastActivityAt"] = json!(now());
            Some(())
        });
    }

    pub(crate) fn update_folder_workspace(
        &self,
        backend: &Backend,
        id: &str,
        updates: &Value,
    ) -> Option<Value> {
        groups::update_folder_workspace(backend, id, updates)
    }

    pub(crate) fn change_details(&self, id: &str, updates: &Value) {
        self.all.change(|all| {
            let details = &mut all["workspaces"][id];
            if !details.is_object() {
                *details = json!({});
            }
            for (name, value) in updates.as_object().into_iter().flatten() {
                details[name] = value.clone();
            }
        });
        self.bump_sequence();
    }

    /// A workspace as the interface shows it: what git says, and what the user added.
    fn describe(&self, repo: &Value, checkout: &worktrees::Checkout, main: bool) -> Value {
        let repo_id = repo["id"].as_str().unwrap_or_default();
        let id = workspace_id(repo_id, &checkout.path);
        let mut details = self.workspace_details(&id);
        if details["instanceId"].is_null() {
            self.change_details(
                &id,
                &json!({ "instanceId": new_id(), "sortOrder": now(), "lastActivityAt": now() }),
            );
            details = self.workspace_details(&id);
        }
        let short = checkout.branch.trim_start_matches("refs/heads/");
        let name = if repo["kind"] == "folder" {
            "My Workspace"
        } else if !short.is_empty() {
            short
        } else {
            checkout.path.rsplit(['/', '\\']).next().unwrap_or_default()
        };
        let ours = main || details["createdAt"].is_number() || details["imported"] == true;
        let all_guard = self.all.read();
        let lin = all_guard["lineage"]
            .get(&id)
            .cloned()
            .unwrap_or(Value::Null);
        let wlin = all_guard["workspaceLineage"]
            .get(format!("worktree:{id}"))
            .cloned()
            .unwrap_or(Value::Null);
        let parent_id = lin["parentWorktreeId"].clone();
        drop(all_guard);
        let children = worktrees::child_worktree_ids(self, &id);

        let mut workspace = json!({
            "id": id,
            "repoId": repo_id,
            "projectId": format!("repo:{repo_id}"),
            "hostId": host(repo),
            "projectHostSetupId": repo_id,
            "path": checkout.path,
            "head": checkout.head,
            "branch": checkout.branch,
            "isBare": checkout.bare,
            "locked": checkout.locked,
            "prunable": checkout.prunable,
            "isMainWorktree": main,
            "displayName": name,
            "comment": "",
            "linkedIssue": null,
            "linkedPR": null,
            "linkedLinearIssue": null,
            "linkedWorkItem": null,
            "linkedTaskSourceContext": null,
            "isArchived": false,
            "isUnread": false,
            "isPinned": false,
            "workspaceStatus": "in-progress",
            "ownership": if main { "unknown-legacy" } else if ours { "gugugaga-managed" } else { "external" },
            "selectedCheckout": main,
            "visible": ours || repo["externalWorktreeVisibility"] == "show",
            "parentWorktreeId": parent_id,
            "childWorktreeIds": children,
            "lineage": lin,
            "workspaceLineage": wlin,
        });
        for (field, value) in details.as_object().into_iter().flatten() {
            workspace[field] = value.clone();
        }
        workspace
    }

    pub fn workspaces(&self, repo: &Value) -> Result<Vec<Value>, String> {
        let folder = repo["path"].as_str().unwrap_or_default();
        let checkouts = if repo["kind"] == "folder" {
            vec![worktrees::Checkout {
                path: folder.to_owned(),
                head: String::new(),
                branch: String::new(),
                bare: false,
                locked: false,
                prunable: false,
            }]
        } else {
            worktrees::checkouts(&root(repo))?
        };
        Ok(checkouts
            .iter()
            .enumerate()
            .map(|(index, checkout)| self.describe(repo, checkout, index == 0))
            .collect())
    }

    /// Every workspace of every project.
    pub fn all_workspaces(&self) -> Vec<Value> {
        self.repos()
            .iter()
            .flat_map(|repo| self.workspaces(repo).unwrap_or_default())
            .collect()
    }

    /// Cached workspaces of a project from persisted metadata without running git.
    pub(crate) fn known_workspaces(&self, repo: &Value) -> Vec<Value> {
        let repo_id = repo["id"].as_str().unwrap_or_default();
        let main_path = repo["path"].as_str().unwrap_or_default();
        let mut checkouts = vec![worktrees::Checkout {
            path: main_path.to_owned(),
            head: String::new(),
            branch: String::new(),
            bare: false,
            locked: false,
            prunable: false,
        }];
        let prefix = format!("{repo_id}::");
        if let Some(workspaces) = self.all.read()["workspaces"].as_object() {
            for id in workspaces.keys() {
                if let Some(path) = id.strip_prefix(&prefix) {
                    if path != main_path {
                        checkouts.push(worktrees::Checkout {
                            path: path.to_owned(),
                            head: String::new(),
                            branch: String::new(),
                            bare: false,
                            locked: false,
                            prunable: false,
                        });
                    }
                }
            }
        }
        checkouts
            .iter()
            .enumerate()
            .map(|(index, checkout)| self.describe(repo, checkout, index == 0))
            .collect()
    }

    /// The project other programs name by `id:…`, `path:…`, `name:…` or just one of these.
    pub fn named_repo(&self, selector: &str) -> Result<Value, String> {
        let (kind, name) = selector
            .split_once(':')
            .filter(|it| ["id", "path", "name"].contains(&it.0))
            .unwrap_or(("", selector));
        let resolved = canonical_selector_path(name, &self.home);
        let matches_path = |repo: &Value| {
            repo["path"]
                .as_str()
                .is_some_and(|stored| same_path(stored, name, resolved.as_deref()))
        };
        let wanted = |repo: &Value| match kind {
            "id" => repo["id"] == name,
            "path" => matches_path(repo),
            "name" => repo["displayName"] == name,
            _ => repo["id"] == name || matches_path(repo) || repo["displayName"] == name,
        };
        self.repos()
            .into_iter()
            .find(wanted)
            .ok_or_else(|| format!("repo_not_found: {selector}"))
    }

    /// The workspace other programs name by `id:…`, `path:…`, `branch:…`, `name:…` or just one of these.
    pub fn named_workspace(&self, selector: &str) -> Result<Value, String> {
        const KINDS: [&str; 6] = ["id", "path", "branch", "name", "displayName", "issue"];
        let (kind, name) = selector
            .split_once(':')
            .filter(|it| KINDS.contains(&it.0))
            .unwrap_or(("", selector));
        if let Some((repo, path)) = name.split_once("::").filter(|_| matches!(kind, "" | "id")) {
            let resolved = canonical_selector_path(path, &self.home);
            let all = self.workspaces(&self.repo(repo)?)?;
            let found = all.into_iter().find(|it| {
                it["path"]
                    .as_str()
                    .is_some_and(|stored| same_path(stored, path, resolved.as_deref()))
            });
            return found.ok_or_else(|| format!("worktree_not_found: {selector}"));
        }
        let resolved = canonical_selector_path(name, &self.home);
        let branch = |it: &Value| {
            it["branch"]
                .as_str()
                .unwrap_or_default()
                .trim_start_matches("refs/heads/")
                == name
        };
        let wanted = |it: &Value| match kind {
            "id" => it["id"] == name,
            "path" => it["path"]
                .as_str()
                .is_some_and(|stored| within_path(stored, name, resolved.as_deref())),
            "branch" => branch(it),
            "name" | "displayName" => it["displayName"] == name,
            "issue" => it["linkedIssue"] == name,
            _ => {
                it["displayName"] == name
                    || it["path"]
                        .as_str()
                        .is_some_and(|stored| same_path(stored, name, resolved.as_deref()))
                    || branch(it)
            }
        };
        let mut found: Vec<Value> = self.all_workspaces().into_iter().filter(wanted).collect();
        found.sort_by_key(|it| std::cmp::Reverse(it["path"].as_str().map_or(0, str::len)));
        found
            .into_iter()
            .next()
            .ok_or_else(|| format!("worktree_not_found: {selector}"))
    }

    pub(crate) fn change_repos<T>(&self, change: impl FnOnce(&mut Vec<Value>) -> T) -> T {
        self.all.change(|all| {
            if !all["repos"].is_array() {
                all["repos"] = json!([]);
            }
            match &mut all["repos"] {
                Value::Array(repos) => change(repos),
                _ => change(&mut Vec::new()),
            }
        })
    }

    /// Drops what was noted of a workspace that is gone.
    pub(crate) fn forget_workspace(&self, id: &str) {
        self.all.change(|all| {
            if let Some(workspaces) = all["workspaces"].as_object_mut() {
                workspaces.remove(id);
            }
            if let Some(lineage) = all["lineage"].as_object_mut() {
                lineage.remove(id);
            }
            if let Some(lineage) = all["workspaceLineage"].as_object_mut() {
                lineage.remove(&format!("worktree:{id}"));
            }
        });
    }

    /// Remote SSH hosts are not included in this build.
    pub(crate) fn add_remote(&self, _args: &Value) -> Answer {
        Err("Remote SSH projects are not supported in GuguGaga.".into())
    }

    pub(crate) fn add(&self, requested: &str, kind: Option<&str>) -> Answer {
        let folder = std::fs::canonicalize(expand(requested, &self.home))
            .map_err(|_| format!("Folder not found: {requested}"))?;
        let top = git(&folder, ["rev-parse", "--show-toplevel"]).ok();
        let (path, kind) = match top {
            Some(top) if kind != Some("folder") => (PathBuf::from(top), "git"),
            _ if kind == Some("folder") => (folder, "folder"),
            _ => return Err(format!("Not a valid git repository: {requested}")),
        };
        let path = path.to_string_lossy().into_owned();
        if let Some(known) = self
            .repos()
            .into_iter()
            .find(|repo| repo["path"] == path.as_str())
        {
            return Ok(json!({ "repo": known, "alreadyExists": true }));
        }
        let name = path.rsplit('/').next().unwrap_or(&path);
        let mut repo = json!({
            "id": new_id(),
            "path": path,
            "displayName": name,
            "badgeColor": "#737373",
            "addedAt": now(),
            "kind": kind,
            "externalWorktreeVisibilityLegacy": false,
            "projectHostSetupMethod": "imported-existing-folder",
        });
        if kind == "git" {
            repo["gitUsername"] = json!(worktrees::user_name(Path::new(&path)));
        }
        if let Some(icon) = icons::detect(Path::new(&path)) {
            repo["repoIcon"] = icon;
        }
        self.change_repos(|repos| repos.push(repo.clone()));
        Ok(json!({ "repo": repo }))
    }
}

/// Heals the built-in local `Home` folder project when its stored path does not exist on this
/// machine (e.g. after syncing/migrating `projects.json` from another user's `/Users/<other>/...`
/// or deleting `~/gugugaga/projects/Home`), recreating it under `home/gugugaga/projects/Home` and
/// migrating its workspace metadata keys so neither the right sidebar nor chats hit `ENOENT`.
fn heal_default_home(all: &Document, home: &Path) {
    let target = home.join("gugugaga/projects/Home");
    let target_str = target.to_string_lossy().into_owned();
    let needs_heal = {
        let doc = all.read();
        doc["repos"].as_array().is_some_and(|repos| {
            repos.iter().any(|repo| {
                repo["connectionId"].is_null()
                    && repo["kind"] == "folder"
                    && repo["displayName"] == "Home"
                    && repo["path"]
                        .as_str()
                        .is_some_and(|p| !Path::new(p).is_dir())
            })
        })
    };
    if !needs_heal {
        return;
    }
    let _ = std::fs::create_dir_all(&target);
    all.change(|doc| {
        let mut migrated: Vec<(String, String)> = Vec::new();
        if let Some(repos) = doc["repos"].as_array_mut() {
            for repo in repos.iter_mut() {
                if repo["connectionId"].is_null()
                    && repo["kind"] == "folder"
                    && repo["displayName"] == "Home"
                {
                    let old_path = repo["path"].as_str().unwrap_or_default().to_owned();
                    if !old_path.is_empty() && !Path::new(&old_path).is_dir() {
                        if let Some(id) = repo["id"].as_str() {
                            if old_path != target_str {
                                migrated.push((
                                    workspace_id(id, &old_path),
                                    workspace_id(id, &target_str),
                                ));
                            }
                        }
                        repo["path"] = json!(target_str);
                    }
                }
            }
        }
        for (old_ws, new_ws) in migrated {
            for map_key in ["workspaces", "lineage"] {
                if let Some(map) = doc[map_key].as_object_mut() {
                    if let Some(val) = map.remove(&old_ws) {
                        map.entry(new_ws.clone()).or_insert(val);
                    }
                }
            }
            if let Some(map) = doc["workspaceLineage"].as_object_mut() {
                let old_k = format!("worktree:{old_ws}");
                let new_k = format!("worktree:{new_ws}");
                if let Some(val) = map.remove(&old_k) {
                    map.entry(new_k).or_insert(val);
                }
            }
        }
    });
}

/// A first folder to work in, so the app never opens to nothing.
fn first_project(home: &Path) -> Value {
    let folder = home.join("gugugaga/projects/Home");
    let _ = std::fs::create_dir_all(&folder);
    json!({
        "installationId": new_id(),
        "repos": [{
            "id": new_id(),
            "path": folder,
            "displayName": "Home",
            "badgeColor": "#737373",
            "addedAt": now(),
            "kind": "folder",
            "repoIcon": { "type": "lucide", "name": "House" },
        }],
        "groups": [],
        "folderWorkspaces": [],
        "standaloneProjects": [],
        "hostSetups": [],
        "workspaces": {},
        "lineage": {},
        "workspaceLineage": {},
        "retiredNames": {},
        "sparsePresets": {},
        "secretBindings": {},
    })
}

pub fn expand(path: &str, home: &Path) -> PathBuf {
    if path == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = path.strip_prefix("~/") {
        return home.join(rest.trim_start_matches(['/', '\\']));
    }
    if let Some(rest) = path.strip_prefix("~\\") {
        let trimmed = rest.trim_start_matches(['/', '\\']);
        #[cfg(not(windows))]
        {
            return home.join(trimmed.replace('\\', "/"));
        }
        #[cfg(windows)]
        {
            return home.join(trimmed);
        }
    }
    path.into()
}

pub fn default_base(folder: &Path) -> Option<String> {
    if let Ok(remote) = git(
        folder,
        ["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    ) {
        return Some(remote);
    }
    ["origin/main", "origin/master", "main", "master"]
        .into_iter()
        .find(|name| {
            git(
                folder,
                [
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("{name}^{{commit}}"),
                ],
            )
            .is_ok()
        })
        .map(Into::into)
        .or_else(|| git(folder, ["symbolic-ref", "--short", "HEAD"]).ok())
}

fn search_branches(folder: &Path, query: &str, limit: usize) -> Vec<Value> {
    let listing = git(
        folder,
        [
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname)",
            "refs/heads",
            "refs/remotes",
        ],
    )
    .unwrap_or_default();
    let query = query.to_lowercase();
    listing
        .lines()
        .filter(|name| !name.ends_with("/HEAD"))
        .filter_map(|name| {
            let local = name.strip_prefix("refs/heads/");
            let shown = local.or_else(|| name.strip_prefix("refs/remotes/"))?;
            let branch = local.or_else(|| shown.split_once('/').map(|it| it.1))?;
            shown
                .to_lowercase()
                .contains(&query)
                .then(|| json!({ "refName": shown, "localBranchName": branch }))
        })
        .take(limit)
        .collect()
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    hooks::answer(backend, call)
        .or_else(|| icons::answer(backend, call))
        .or_else(|| groups::answer(backend, call))
        .or_else(|| multi_repo::answer(backend, call))
        .or_else(|| rename::answer(backend, call))
        .or_else(|| worktrees::answer(backend, call))
        .or_else(|| cleanup::answer(backend, call))
        .or_else(|| space::answer(backend, call))
        .or_else(|| textgen::answer(backend, call))
        .or_else(|| answer_repos(backend, call))
}

fn answer_repos(backend: &Backend, call: &Call) -> Option<Reply> {
    let projects = &backend.projects;
    let args = call.arg(0).clone();
    let window = call.window;
    let changed = |backend: &Backend| backend.emit_all("repos:changed", &json!([]));
    let own = backend.clone();
    let repo_id = args["repoId"].as_str().unwrap_or_default().to_owned();
    Reply::ok(match call.channel.as_str() {
        "repos:list" => {
            let mut repos = projects.repos();
            for repo in &mut repos {
                if repo["hookSettings"].is_null() {
                    repo["hookSettings"] = hooks::default_hook_settings();
                }
            }
            repos.into()
        }
        "repos:listHostCatalogSnapshots" => json!({}),
        "repos:listWslMoved" => json!([]),
        "repos:isGitAvailable" => {
            return Reply::later(|| Ok(json!(super::programs::find("git").is_some())))
        }
        "repos:getDefaultCreateProjectParent" => json!(projects.home.join("gugugaga/projects")),
        "repos:add" => {
            return Reply::later(move || {
                let path = args["path"].as_str().unwrap_or_default();
                match own.projects.add(path, args["kind"].as_str()) {
                    Ok(mut added) => {
                        if let Some(name) = args["displayName"]
                            .as_str()
                            .filter(|s| !s.trim().is_empty())
                        {
                            let id = added["repo"]["id"].as_str().unwrap_or_default().to_owned();
                            if let Some(updated) = own.projects.change_repos(|repos| {
                                let r = repos.iter_mut().find(|r| r["id"] == id.as_str())?;
                                r["displayName"] = json!(name.trim());
                                Some(r.clone())
                            }) {
                                added["repo"] = updated;
                            }
                        }
                        changed(&own);
                        Ok(added)
                    }
                    Err(error) => Ok(json!({ "error": error })),
                }
            })
        }
        "repos:addRemote" => {
            return Reply::later(move || {
                let added = own.projects.add_remote(&args)?;
                changed(&own);
                Ok(added)
            })
        }
        "repos:create" => {
            return Reply::later(move || {
                let added = newcomers::create(&own, &args)?;
                changed(&own);
                Ok(added)
            })
        }
        "repos:clone" => return Reply::later(move || clone(&own, window, &args)),
        "repos:checkCloneTarget" => {
            return Reply::later(move || Ok(newcomers::check_clone_target(&own.home, &args)));
        }
        "repos:cloneAbort" => {
            if let Some(pid) = *crate::host::lock(&projects.cloning) {
                crate::platform::kill_tree(pid, false);
            }
            return Reply::done();
        }
        "repos:removeForHost" | "repos:remove" => {
            projects.change_repos(|repos| repos.retain(|repo| repo["id"] != repo_id.as_str()));
            changed(backend);
            return Reply::done();
        }
        "repos:reorder" | "repos:reorderForHost" => {
            let order: Vec<&str> = ["orderedIds", "repoIds"]
                .iter()
                .find_map(|field| args[*field].as_array())
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let place = |repo: &Value| {
                let id = repo["id"].as_str().unwrap_or_default();
                order.iter().position(|it| *it == id).unwrap_or(usize::MAX)
            };
            projects.change_repos(|repos| repos.sort_by_key(place));
            changed(backend);
            json!({ "status": "applied" })
        }
        "repos:update" => {
            let id = repo_id.strip_prefix("repo:").unwrap_or(&repo_id).to_owned();
            let updated = projects.change_repos(|repos| {
                let repo = repos.iter_mut().find(|repo| repo["id"] == id.as_str())?;
                for (field, value) in args["updates"].as_object().into_iter().flatten() {
                    if !matches!(
                        field.as_str(),
                        "importedExternalWorktreePathsBase" | "forgottenWorktreePathsRestore"
                    ) {
                        repo[field] = value.clone();
                    }
                }
                Some(repo.clone())
            });
            changed(backend);
            updated.unwrap_or_default()
        }
        "repos:pickFolder" | "repos:pickDirectory" | "repos:pickFolders" => {
            let many = call.channel == "repos:pickFolders";
            return Reply::later(move || {
                let mut properties = vec!["openDirectory", "createDirectory"];
                if many {
                    properties.push("multiSelections");
                }
                let chosen = own.ask_shell(
                    json!({ "op": "dialog.open", "win": window, "properties": properties }),
                );
                let folders = chosen["filePaths"].as_array().cloned().unwrap_or_default();
                Ok(if many {
                    Value::Array(folders)
                } else {
                    folders.into_iter().next().unwrap_or_default()
                })
            });
        }
        "repos:getBaseRefDefault" => {
            return Reply::later(move || {
                let folder = own.projects.folder(&repo_id)?;
                let remotes = git(&folder, ["remote"]).unwrap_or_default();
                Ok(json!({
                    "defaultBaseRef": default_base(&folder),
                    "remoteCount": remotes.lines().count(),
                }))
            })
        }
        channel @ ("repos:searchBaseRefs" | "repos:searchBaseRefDetails") => {
            let names_only = channel == "repos:searchBaseRefs";
            return Reply::later(move || {
                let folder = own.projects.folder(&repo_id)?;
                let limit = args["limit"].as_u64().unwrap_or(50) as usize;
                let query = args["query"].as_str().unwrap_or_default();
                let found = search_branches(&folder, query, limit).into_iter();
                Ok(if names_only {
                    found.map(|it| it["refName"].clone()).collect()
                } else {
                    found.collect()
                })
            });
        }
        "ephemeralVm:resumeWorkspace" => json!({ "ok": true, "runtime": null }),
        _ => return None,
    })
}

fn clone(backend: &Backend, window: u32, args: &Value) -> Answer {
    let url = args["url"].as_str().unwrap_or_default();
    let folder = expand(
        args["destination"].as_str().unwrap_or_default(),
        &backend.home,
    );
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let mut cmd_args = vec!["clone", "--progress", "--", url];
    let custom_name = args["folderName"].as_str().filter(|s| !s.trim().is_empty());
    if custom_name.is_some_and(|it| it.contains(['/', '\\']) || it.starts_with(['.', '-'])) {
        return Err("The folder name cannot contain slashes, or begin with a dot or a dash".into());
    }
    if let Some(n) = custom_name {
        cmd_args.push(n);
    }
    let child = git_command(&folder, cmd_args, false)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
    *crate::host::lock(&backend.projects.cloning) = Some(child.id());
    let (mut said, mut seen) = (String::new(), 0);
    let mut hear = |all: &[u8]| {
        let ends = |it: &u8| matches!(it, b'\r' | b'\n');
        while let Some(length) = all[seen..].iter().position(ends) {
            let text = String::from_utf8_lossy(&all[seen..seen + length]);
            seen += length + 1;
            if let Some((phase, percent)) = progress(&text) {
                let update = json!([{ "phase": phase, "percent": percent }]);
                backend.emit(window, "repos:clone-progress", &update);
            } else if !text.is_empty() {
                said.push_str(&text);
                said.push('\n');
            }
        }
    };
    let ended = finish::wait(child, usize::MAX, |heard| {
        hear(&heard.stderr);
        false
    });
    *crate::host::lock(&backend.projects.cloning) = None;
    let ended = ended.map_err(|error| error.to_string())?;
    hear(&ended.stderr);
    if !ended.status.is_some_and(|it| it.success()) {
        return Err(said.trim().to_owned());
    }
    let name = custom_name.unwrap_or_else(|| newcomers::folder_for(url));
    let added = backend
        .projects
        .add(&folder.join(name).to_string_lossy(), None)?;
    backend.emit_all("repos:changed", &json!([]));
    Ok(added["repo"].clone())
}

/// Canonicalizes path-like selectors (`/…`, `~/…`, `./…`) so symlinks such as `/tmp` -> `/private/tmp` match stored canonical paths.
fn canonical_selector_path(text: &str, home: &Path) -> Option<PathBuf> {
    if !Path::new(text).is_absolute()
        && !text.starts_with('/')
        && !text.starts_with('~')
        && !text.starts_with('.')
    {
        return None;
    }
    let expanded = expand(text, home);
    Some(std::fs::canonicalize(&expanded).unwrap_or(expanded))
}

fn same_path(stored: &str, raw: &str, resolved: Option<&Path>) -> bool {
    stored == raw
        || resolved.is_some_and(|want| {
            Path::new(stored) == want || std::fs::canonicalize(stored).ok().as_deref() == Some(want)
        })
}

fn within_path(stored: &str, raw: &str, resolved: Option<&Path>) -> bool {
    Path::new(raw).starts_with(stored)
        || resolved.is_some_and(|want| {
            want.starts_with(stored)
                || std::fs::canonicalize(stored)
                    .ok()
                    .is_some_and(|base| want.starts_with(base))
        })
}

/// `Receiving objects:  42% (1/2)` is a phase and how far it is.
fn progress(line: &str) -> Option<(&str, u64)> {
    let (phase, rest) = line.split_once(':')?;
    let percent = rest.trim_start().split_once('%')?.0.parse().ok()?;
    Some((phase.trim_start_matches("remote: "), percent))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_repos_and_workspaces_through_symlinked_paths() {
        let root = std::env::temp_dir().join(format!("gugugaga-proj-sym-{}", new_id()));
        let real_dir = root.join("real/demo-repo");
        let link_parent = root.join("linked");
        std::fs::create_dir_all(&real_dir).unwrap();
        crate::platform::symlink(&root.join("real"), &link_parent).unwrap();
        let via_link = link_parent.join("demo-repo");

        let projects = Projects::open(&root.join("state"), &root);
        let added = projects
            .add(&real_dir.to_string_lossy(), Some("folder"))
            .unwrap();
        let repo_id = added["repo"]["id"].as_str().unwrap().to_owned();

        let found_repo = projects.named_repo(&via_link.to_string_lossy()).unwrap();
        assert_eq!(found_repo["id"], repo_id);
        let found_prefixed = projects
            .named_repo(&format!("path:{}", via_link.display()))
            .unwrap();
        assert_eq!(found_prefixed["id"], repo_id);

        let sub = via_link.join("nested");
        std::fs::create_dir_all(&sub).unwrap();
        let found_ws = projects
            .named_workspace(&format!("path:{}", sub.display()))
            .unwrap();
        assert_eq!(found_ws["repoId"], repo_id);

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn reads_gits_worktree_list() {
        let listing = "worktree /a\0HEAD 1\0branch refs/heads/main\0\0worktree /b c\0HEAD 2\0detached\0locked\0\0";
        let all = worktrees::parse_checkouts(listing);
        assert_eq!(all.len(), 2);
        assert_eq!(
            (all[0].path.as_str(), all[0].branch.as_str(), all[0].locked),
            ("/a", "refs/heads/main", false)
        );
        assert_eq!(
            (all[1].path.as_str(), all[1].branch.as_str(), all[1].locked),
            ("/b c", "", true)
        );
    }

    #[test]
    fn goes_on_with_a_branch_only_where_it_would_begin() {
        let root = std::env::temp_dir().join(format!("gugugaga-goes-on-{}", new_id()));
        std::fs::create_dir_all(&root).unwrap();
        let run = |args: &[&str]| {
            let who = ["-c", "user.name=a", "-c", "user.email=a@localhost"];
            git(&root, who.iter().chain(args)).unwrap();
        };
        run(&["init", "-q", "-b", "main"]);
        run(&["commit", "-q", "--allow-empty", "-m", "first"]);
        run(&["branch", "pull"]);
        assert!(worktrees::goes_on(&root, "pull", "main"));
        assert!(!worktrees::goes_on(&root, "missing", "main"));
        // Checked out already.
        assert!(!worktrees::goes_on(&root, "main", "pull"));
        run(&["commit", "-q", "--allow-empty", "-m", "second"]);
        assert!(!worktrees::goes_on(&root, "pull", "main"));
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(worktrees::numbered("pull", 1), "pull");
        assert_eq!(worktrees::numbered("pull", 3), "pull-3");
    }

    #[test]
    fn makes_names_git_accepts() {
        assert_eq!(worktrees::safe_name(" Fix the  login! "), "Fix-the-login");
        assert_eq!(worktrees::safe_name("修复 登录"), "修复-登录");
        assert_eq!(worktrees::safe_name("../.."), "");
    }

    #[test]
    fn reads_clone_progress() {
        assert_eq!(
            progress("Receiving objects:  42% (1/2)"),
            Some(("Receiving objects", 42))
        );
        assert_eq!(progress("Cloning into 'x'..."), None);
    }

    #[test]
    fn expands_tilde_with_forward_and_back_slashes() {
        let home = Path::new("/Users/tester");
        assert_eq!(expand("~", home), PathBuf::from("/Users/tester"));
        assert_eq!(expand("~/", home), PathBuf::from("/Users/tester"));
        assert_eq!(
            expand("~/.local/bin/agy", home),
            home.join(".local/bin/agy")
        );
        assert_eq!(
            expand(r"~\AppData\Local\agy\bin\agy.exe", home),
            home.join("AppData")
                .join("Local")
                .join("agy")
                .join("bin")
                .join("agy.exe")
        );
        assert_eq!(expand("~other/bin", home), PathBuf::from("~other/bin"));
    }

    #[test]
    fn heals_migrated_home_project_path_from_another_machine() {
        let root = std::env::temp_dir().join(format!("gugugaga-heal-home-{}", new_id()));
        let state = root.join("state");
        std::fs::create_dir_all(&state).unwrap();
        let old_path = "/Users/nonexistent_other_user_12345/gugugaga/projects/Home";
        let old_ws = workspace_id("home-repo", old_path);
        std::fs::write(
            state.join("projects.json"),
            json!({
                "repos": [{
                    "id": "home-repo",
                    "path": old_path,
                    "displayName": "Home",
                    "kind": "folder",
                }],
                "workspaces": {
                    old_ws.clone(): { "instanceId": "inst-1", "displayName": "My Workspace" }
                },
                "lineage": {},
                "workspaceLineage": {}
            })
            .to_string(),
        )
        .unwrap();

        let projects = Projects::open(&state, &root);
        let expected = root.join("gugugaga/projects/Home");
        assert!(expected.is_dir(), "healed Home directory should be created");
        let repo = projects.repo("home-repo").unwrap();
        assert_eq!(repo["path"], expected.to_string_lossy().as_ref());
        let new_ws = workspace_id("home-repo", &expected.to_string_lossy());
        assert_eq!(projects.workspace_details(&new_ws)["instanceId"], "inst-1");
        assert!(projects.workspace_details(&old_ws).is_null());

        let _ = std::fs::remove_dir_all(&root);
    }
}
