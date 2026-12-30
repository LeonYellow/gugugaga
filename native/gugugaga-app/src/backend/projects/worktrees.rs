//! Worktree catalog, creation, removal, lineage, sleep/wake, sparse presets, and PR/MR start points.

use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

use super::super::programs::{git, git_bytes, git_with_input};
use super::super::{attention, new_id, now, wire, Answer, Backend, Call, Reply};
use super::hooks::{
    load_hooks, prepare_create_setup, run_archive_hook_gate, unread_archive, without_shared,
};
use super::losses::nested;
use super::rename::{
    creatures, is_auto_generated_creature_name, is_name_retired, retire_name, retired_names_for,
};
use super::worktrees_extra::record_lineage;
pub use super::worktrees_extra::{
    child_worktree_ids, list_lineage, list_sparse_presets, preview_nested_removal,
    remove_sparse_preset, resolve_review_base, resume_slept_pane, save_sparse_preset,
    sleep_workspaces, update_lineage,
};
use super::{default_base, expand, root, workspace_id, Projects};

/// How many folders of a project can be chosen from. Any other can be typed.
const FOLDERS: usize = 5000;

/// One checkout, as git lists it.
pub struct Checkout {
    pub path: String,
    pub head: String,
    pub branch: String,
    pub bare: bool,
    pub locked: bool,
    pub prunable: bool,
}

/// Lists git worktrees; the first is the main checkout.
pub fn checkouts(folder: &Path) -> Result<Vec<Checkout>, String> {
    let listing = git_bytes(folder, ["worktree", "list", "--porcelain", "-z"])?;
    Ok(parse_checkouts(&String::from_utf8_lossy(&listing)))
}

pub fn parse_checkouts(listing: &str) -> Vec<Checkout> {
    let mut all: Vec<Checkout> = Vec::new();
    for line in listing.split('\0') {
        let (field, value) = line.split_once(' ').unwrap_or((line, ""));
        if field == "worktree" {
            all.push(Checkout {
                path: value.to_owned(),
                head: String::new(),
                branch: String::new(),
                bare: false,
                locked: false,
                prunable: false,
            });
        } else if let Some(checkout) = all.last_mut() {
            match field {
                "HEAD" => value.clone_into(&mut checkout.head),
                "branch" => value.clone_into(&mut checkout.branch),
                "bare" => checkout.bare = true,
                "locked" => checkout.locked = true,
                "prunable" => checkout.prunable = true,
                _ => {}
            }
        }
    }
    all
}

pub fn user_name(folder: &Path) -> String {
    let cfg = |name: &str| git(folder, ["config", "--get", name]).unwrap_or_default();
    let login = cfg("github.user");
    let name = if login.is_empty() {
        cfg("user.email")
            .split('@')
            .next()
            .unwrap_or_default()
            .to_owned()
    } else {
        login
    };
    safe_name(name.rsplit('+').next().unwrap_or_default())
}

pub fn branch_prefix(backend: &Backend, folder: &Path) -> String {
    match backend.preferences.setting("branchPrefix").as_str() {
        Some("custom") => {
            let custom = backend.preferences.setting("branchPrefixCustom");
            custom
                .as_str()
                .unwrap_or_default()
                .trim_matches('/')
                .to_owned()
        }
        Some("none") => String::new(),
        _ => user_name(folder),
    }
}

/// Letters, digits, `.`, `_` and `-`; everything else becomes a single dash.
pub fn safe_name(name: &str) -> String {
    let mut safe = String::new();
    for character in name.trim().chars() {
        if character.is_alphanumeric() || matches!(character, '.' | '_') {
            safe.push(character);
        } else if !safe.ends_with('-') {
            safe.push('-');
        }
    }
    safe.trim_matches(['-', '.']).to_owned()
}

fn branch_exists(folder: &Path, branch: &str) -> bool {
    let name = format!("refs/heads/{branch}");
    git(folder, ["show-ref", "--verify", "--quiet", &name]).is_ok()
}

/// Whether a branch that is there already is where a new one would begin, and nobody has it checked out.
pub fn goes_on(folder: &Path, branch: &str, base: &str) -> bool {
    let commit = |name: &str| {
        let name = format!("{name}^{{commit}}");
        git(folder, ["rev-parse", "--verify", "--quiet", &name]).ok()
    };
    let own = format!("refs/heads/{branch}");
    let head = commit(&own);
    head.is_some()
        && head == commit(base)
        && checkouts(folder).is_ok_and(|all| all.iter().all(|it| it.branch != own))
}

/// The branch asked for by name, or with a number behind it when that is taken. A pull request keeps
/// its branch, which can be there from the last time.
pub fn numbered(name: &str, count: usize) -> String {
    match count {
        0 | 1 => name.to_owned(),
        count => format!("{name}-{count}"),
    }
}

fn link_shared_paths(from: &Path, to: &Path, paths: &[String]) {
    for rel in paths {
        let (source, target) = (from.join(rel), to.join(rel));
        if source.exists() && !target.exists() {
            if let Some(parent) = target.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = crate::platform::symlink(&source, &target);
        }
    }
}

fn has_symlink_parent(root: &Path, target: &Path) -> bool {
    let mut cur = target.parent();
    while let Some(dir) = cur {
        if dir == root {
            break;
        }
        if let Ok(meta) = std::fs::symlink_metadata(dir) {
            if meta.file_type().is_symlink() {
                return true;
            }
        }
        cur = dir.parent();
    }
    false
}

/// Copies one regular file using macOS APFS copy-on-write (`clonefile`) when possible, falling back
/// to byte copy, while refusing symlinks or symlinked parent traversal.
fn clone_or_copy_file(source: &Path, target: &Path, target_root: &Path) -> Result<bool, String> {
    let Ok(meta) = std::fs::symlink_metadata(source) else {
        return Ok(false);
    };
    if !meta.file_type().is_file() {
        return Ok(false);
    }
    if has_symlink_parent(target_root, target) {
        return Err(format!(
            "Refusing to write through symlinked parent: {}",
            target.display()
        ));
    }
    if target.exists() {
        return Ok(false);
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        if has_symlink_parent(target_root, target) {
            return Err(format!(
                "Refusing to write through symlinked parent: {}",
                target.display()
            ));
        }
    }
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn clonefile(
                src: *const libc::c_char,
                dst: *const libc::c_char,
                flags: u32,
            ) -> libc::c_int;
        }
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        if let (Ok(c_src), Ok(c_dst)) = (
            CString::new(source.as_os_str().as_bytes()),
            CString::new(target.as_os_str().as_bytes()),
        ) {
            // SAFETY: `c_src` and `c_dst` are valid NUL-terminated C strings; flags=0 clones regular files.
            if unsafe { clonefile(c_src.as_ptr(), c_dst.as_ptr(), 0) } == 0 {
                return Ok(true);
            }
        }
    }
    std::fs::copy(source, target).map_err(|e| format!("{}: {e}", target.display()))?;
    Ok(true)
}

fn copy_included_files(from: &Path, to: &Path, paths: &[String]) -> usize {
    let mut copied = 0usize;
    for rel in paths {
        let (source, target) = (from.join(rel), to.join(rel));
        if clone_or_copy_file(&source, &target, to).unwrap_or(false) {
            copied += 1;
        }
    }
    copied
}

/// Copies git-ignored files declared in `.worktreeinclude` from `repo_root` into `place_path`.
fn copy_worktreeinclude(repo_root: &Path, place_path: &Path) -> Result<usize, String> {
    if !repo_root.join(".worktreeinclude").is_file() {
        return Ok(0);
    }
    let Ok(raw) = git_bytes(
        repo_root,
        [
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-from=.worktreeinclude",
            "-z",
        ],
    ) else {
        return Ok(0);
    };
    let mut copied = 0usize;
    for entry in raw.split(|&b| b == 0).filter(|s| !s.is_empty()).take(2000) {
        let rel = String::from_utf8_lossy(entry);
        let rel_path = Path::new(rel.as_ref());
        if rel_path.is_absolute()
            || rel_path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            continue;
        }
        if clone_or_copy_file(
            &repo_root.join(rel_path),
            &place_path.join(rel_path),
            place_path,
        )? {
            copied += 1;
        }
    }
    Ok(copied)
}

/// Carries staged, unstaged, and untracked non-ignored files from `from_checkout` into `to_checkout`
/// without mutating `from_checkout`.
fn carry_uncommitted_changes(from_checkout: &Path, to_checkout: &Path) -> Result<usize, String> {
    let staged = git_bytes(
        from_checkout,
        ["diff", "--cached", "--binary", "--full-index"],
    )?;
    if !staged.is_empty() {
        git_with_input(
            to_checkout,
            ["apply", "--index", "--whitespace=nowarn"],
            &staged,
        )
        .map_err(|e| format!("Failed to carry staged changes: {}", e.message))?;
    }
    let unstaged = git_bytes(from_checkout, ["diff", "--binary", "--full-index"])?;
    if !unstaged.is_empty() {
        git_with_input(to_checkout, ["apply", "--whitespace=nowarn"], &unstaged)
            .map_err(|e| format!("Failed to carry unstaged changes: {}", e.message))?;
    }
    let untracked = git_bytes(
        from_checkout,
        ["ls-files", "--others", "--exclude-standard", "-z"],
    )?;
    for entry in untracked
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .take(2000)
    {
        let rel = String::from_utf8_lossy(entry);
        let rel_path = Path::new(rel.as_ref());
        if rel_path.is_absolute()
            || rel_path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            continue;
        }
        let target = to_checkout.join(rel_path);
        if target.exists() {
            let _ = std::fs::remove_file(&target);
        }
        clone_or_copy_file(&from_checkout.join(rel_path), &target, to_checkout)?;
    }
    let status = git_bytes(to_checkout, ["status", "--porcelain", "-z"]).unwrap_or_default();
    let count = status.split(|&b| b == 0).filter(|s| s.len() >= 3).count();
    Ok(count)
}

fn new_folder(projects: &Projects, backend: &Backend, repo: &Value, name: &str) -> PathBuf {
    if repo["connectionId"].is_string() {
        let r = root(repo);
        let own = r.file_name().unwrap_or_default().to_os_string();
        return r
            .with_file_name(".gugugaga-workspaces")
            .join(own)
            .join(name);
    }
    let folder = PathBuf::from(repo["path"].as_str().unwrap_or_default());
    if let Some(base) = repo["worktreeBasePath"]
        .as_str()
        .filter(|it| !it.is_empty())
    {
        return folder.join(expand(base, &projects.home)).join(name);
    }
    let setting = backend.preferences.setting("workspaceDir");
    let base = expand(
        setting.as_str().unwrap_or("~/gugugaga/workspaces"),
        &projects.home,
    );
    if backend.preferences.setting("nestWorkspaces") == false {
        return base.join(name);
    }
    base.join(folder.file_name().unwrap_or_default()).join(name)
}

/// A workspace git has made that is not ready yet. Unless it becomes so, it goes again with this value:
/// its folder, its branch if that was made for it, and what was noted of it.
struct Half<'a> {
    projects: &'a Projects,
    repo_root: &'a Path,
    id: String,
    place: String,
    branch: Option<String>,
    is_whole: bool,
}

impl Drop for Half<'_> {
    fn drop(&mut self) {
        if self.is_whole {
            return;
        }
        let gone = ["worktree", "remove", "--force", self.place.as_str()];
        let gone = git(self.repo_root, gone).is_ok();
        if let Some(branch) = self.branch.as_ref().filter(|_| gone) {
            let _ = git(self.repo_root, ["branch", "-D", branch.as_str()]);
        }
        self.projects.forget_workspace(&self.id);
    }
}

pub fn create(projects: &Projects, backend: &Backend, window: u32, args: &Value) -> Answer {
    let repo = projects.repo(args["repoId"].as_str().unwrap_or_default())?;
    let repo_id = repo["id"].as_str().unwrap_or_default();
    let repo_root = root(&repo);
    let given = args["name"].as_str().unwrap_or_default().trim();
    let generated = given.is_empty() || args["nameWasGenerated"] == true;
    let mut wanted = safe_name(given);
    if wanted.is_empty() && !given.is_empty() {
        return Err("Enter a workspace name.".into());
    }
    let carry_from = args["carryChangesFrom"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_dir());
    let base = match args["baseBranch"].as_str() {
        Some(base) if !base.is_empty() => base.to_owned(),
        _ if carry_from.is_some() => carry_from
            .as_deref()
            .and_then(|dir| git(dir, ["rev-parse", "--verify", "HEAD"]).ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "HEAD".into()),
        _ => repo["worktreeBaseRef"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| default_base(&repo_root))
            .unwrap_or_else(|| "HEAD".into()),
    };
    let intent = args["branchIntent"].as_str().unwrap_or_default();
    let exact = intent == "create-exact";
    let prefix = branch_prefix(backend, &repo_root);
    let chosen = args["branchNameOverride"].as_str();
    let chosen = chosen.filter(|it| !it.is_empty());
    if let Some(branch) = chosen {
        // Whoever opened a pull request named it, and git must not take that for an option.
        if branch.starts_with('-')
            || git(&repo_root, ["check-ref-format", "--branch", branch]).is_err()
        {
            return Err(format!("'{branch}' is not a name a branch can have."));
        }
    }
    let existing = matches!(intent, "open-existing" | "open-existing-v2")
        || (!exact
            && intent != "create-new"
            && chosen.is_some_and(|it| goes_on(&repo_root, it, &base)));
    let branch_for = |name: &str, count: usize| match chosen {
        Some(branch) if existing => branch.to_owned(),
        Some(branch) => numbered(branch, count),
        None if prefix.is_empty() => name.to_owned(),
        None => format!("{prefix}/{name}"),
    };
    let retired = retired_names_for(backend, repo_id);
    let taken = |name: &str, count: usize| {
        new_folder(projects, backend, &repo, name).exists()
            || (!existing && branch_exists(&repo_root, &branch_for(name, count)))
            || (generated && is_name_retired(&retired, name))
    };
    if wanted.is_empty() {
        let name = creatures().find(|it| !taken(it, 1));
        name.unwrap_or("workspace").clone_into(&mut wanted);
    }
    let count = if exact {
        if taken(&wanted, 1) {
            return Err(format!("Branch or workspace '{wanted}' already exists."));
        }
        1
    } else {
        let free = (1..1000).find(|count| !taken(&numbered(&wanted, *count), *count));
        free.ok_or_else(|| format!("There are too many workspaces called '{wanted}'."))?
    };
    let name = numbered(&wanted, count);
    let (branch, folder) = (
        branch_for(&name, count),
        new_folder(projects, backend, &repo, &name),
    );
    let progress = json!([{
        "creationId": args["creationId"],
        "phase": "creating",
        "worktreeId": workspace_id(repo_id, &folder.to_string_lossy()),
    }]);
    backend.emit(window, "createWorktree:progress", &progress);
    if let Some(parent) = folder.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let place = folder.to_string_lossy().into_owned();
    let sparse_dirs: Vec<String> = args["sparseCheckout"]["directories"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    let mut cmd = vec!["worktree", "add"];
    if !sparse_dirs.is_empty() {
        cmd.push("--no-checkout");
    }
    if existing {
        cmd.extend([place.as_str(), branch.as_str()]);
    } else {
        cmd.extend([
            "--no-track",
            "-b",
            branch.as_str(),
            place.as_str(),
            base.as_str(),
        ]);
    }
    git(&repo_root, cmd)?;
    let place_path = std::fs::canonicalize(&folder).unwrap_or(folder);
    // Whatever goes wrong from here on, nothing stays behind that would be in the way next time.
    let mut half = Half {
        projects,
        repo_root: &repo_root,
        id: workspace_id(repo_id, &place_path.to_string_lossy()),
        place: place_path.to_string_lossy().into_owned(),
        branch: (!existing).then(|| branch.clone()),
        is_whole: false,
    };
    if !sparse_dirs.is_empty() {
        git(&place_path, ["sparse-checkout", "init", "--cone"])?;
        let mut set_args = vec!["sparse-checkout", "set"];
        set_args.extend(sparse_dirs.iter().map(String::as_str));
        git(&place_path, set_args)?;
        git(&place_path, ["checkout"])?;
    }
    let place_str = place_path.to_string_lossy().into_owned();

    // Link shared directories & copy untracked includes from repo settings, gugugaga.yaml, and .worktreeinclude.
    let mut copied_includes = 0usize;
    let mut carried_changes = 0usize;
    {
        let mut shared: Vec<String> = repo["symlinkPaths"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let mut includes: Vec<String> = Vec::new();
        if let Some(yaml) = load_hooks(&place_path) {
            for s in yaml["worktree"]["sharedDirectories"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                if !shared.iter().any(|x| x == s) {
                    shared.push(s.to_owned());
                }
            }
            for s in yaml["worktree"]["include"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                includes.push(s.to_owned());
            }
        }
        link_shared_paths(&repo_root, &place_path, &shared);
        copied_includes += copy_included_files(&repo_root, &place_path, &includes);
        copied_includes += copy_worktreeinclude(&repo_root, &place_path)?;
        if let Some(src_dir) = &carry_from {
            carried_changes = carry_uncommitted_changes(src_dir, &place_path)?;
        }
    }

    let id = workspace_id(repo_id, &place_str);
    let instance_id = new_id();
    let stamp = now();
    let mut details = json!({
        "instanceId": instance_id,
        "createdAt": stamp,
        "sortOrder": stamp,
        "lastActivityAt": stamp,
        "baseRef": base,
        "creatorProvenance": { "kind": "host" },
    });
    let label = args["displayName"].as_str().filter(|it| !it.is_empty());
    details["displayName"] = json!(label.unwrap_or(&name));
    if !sparse_dirs.is_empty() {
        details["isSparse"] = json!(true);
        details["sparseDirectories"] = json!(sparse_dirs);
        if let Some(pid) = args["sparseCheckout"]["presetId"].as_str() {
            details["sparsePresetId"] = json!(pid);
        }
    }
    if args["cliProvenance"].is_object() {
        details["cliProvenance"] = args["cliProvenance"].clone();
    }
    for field in [
        "comment",
        "createdWithAgent",
        "pendingFirstAgentMessageRename",
        "linkedIssue",
        "linkedPR",
        "linkedLinearIssue",
        "linkedWorkItem",
        "linkedItems",
        "linkedTaskSourceContext",
        "workspaceStatus",
        "manualOrder",
        "pushTarget",
        "compareBaseRef",
        "automationProvenance",
    ] {
        if let Some(value) = args.get(field) {
            details[field] = value.clone();
        }
    }
    projects.change_details(&id, &details);

    if generated || is_auto_generated_creature_name(&name) {
        retire_name(backend, repo_id, &name);
    }

    // Record lineage when created under a parent workspace.
    let (lineage_rec, ws_lineage_rec) = if let Some(parent_key) = args["parentWorkspace"].as_str() {
        record_lineage(projects, &id, &instance_id, parent_key, stamp)
    } else {
        (Value::Null, Value::Null)
    };

    // Evaluate setup hooks (trust check + runner script creation + defaultTabs).
    let setup_extra = prepare_create_setup(
        backend,
        &repo,
        repo_id,
        &place_path,
        &place_path,
        &id,
        details["displayName"].as_str(),
        args,
        repo["kind"] == "folder",
    )?;

    let created = projects
        .workspaces(&repo)?
        .into_iter()
        .find(|workspace| workspace["id"] == id.as_str())
        .ok_or("The new workspace is not listed by git")?;
    half.is_whole = true;
    backend.emit_all("worktrees:changed", &json!([{ "repoId": repo_id }]));

    let mut reply = json!({
        "worktree": created,
        "catalogVersion": projects.version(),
        "ownerWindowKey": "main",
        "branchCreated": !existing,
        "copiedIncludeFiles": copied_includes,
        "carriedChanges": carried_changes,
        "lineage": lineage_rec,
        "workspaceLineage": ws_lineage_rec,
    });
    if let Some(obj) = reply.as_object_mut() {
        obj.extend(setup_extra);
    }

    // If caller supplied an explicit startup command, launch the terminal (and setup tab if any).
    if let Some(startup_cmd) = args["startup"]["command"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
    {
        let tab_id = format!("tab-{}", new_id());
        let leaf_id = format!("leaf-{}", new_id());
        let mut term_params = json!({
            "worktree": id,
            "tabId": tab_id,
            "leafId": leaf_id,
            "command": startup_cmd,
            "env": args["startup"]["env"],
        });
        for k in ["launchConfig", "launchAgent", "launchToken"] {
            if !args["startup"][k].is_null() {
                term_params[k] = args["startup"][k].clone();
            }
        }
        if let Ok(made) = backend.terminals.create(backend, &term_params) {
            reply["startupTerminal"] = json!({
                "spawned": true,
                "handle": made["terminal"]["handle"],
                "tabId": made["terminal"]["tabId"],
                "paneKey": made["terminal"]["paneKey"],
                "ptyId": made["terminal"]["ptyId"],
                "surface": "background",
            });
        }
    }
    Ok(reply)
}

pub fn remove_workspace(projects: &Projects, backend: &Backend, args: &Value) -> Answer {
    let id = args["worktreeId"].as_str().unwrap_or_default();
    let (repo_id, path) = id.split_once("::").ok_or("Unknown workspace")?;
    let repo = projects.repo(repo_id)?;
    let repo_root = root(&repo);
    let listed = checkouts(&repo_root)?;
    let checkout = listed.iter().skip(1).find(|it| it.path == path);
    let mut result = json!({});

    // Git takes whatever is in the folder along, also other workspaces with work of their own.
    if repo["connectionId"].is_null() {
        let approved = args["approvedNestedWorktrees"].as_array();
        let approved: Vec<&str> = approved
            .into_iter()
            .flatten()
            .filter_map(|it| it["path"].as_str())
            .collect();
        let within = nested(Path::new(path)).into_iter();
        let mut others = within.filter(|it| !approved.iter().any(|own| it == Path::new(own)));
        if let Some(other) = others.next() {
            let other = other.to_string_lossy();
            return Err(format!("There is another workspace inside: {other}"));
        }
    }

    // Run archive hook BEFORE stopping PTYs or removing the checkout.
    if repo["kind"] != "folder" && repo["connectionId"].is_null() {
        let skip = args["skipArchive"] == true || args["runHooks"] == false;
        let allow_failed = args["allowFailedArchiveHook"] == true;
        let wt_path = Path::new(path);
        let hooks_root = if wt_path.exists() {
            wt_path
        } else {
            &repo_root
        };
        let details = projects.workspace_details(id);
        let trusted = &backend.preferences.ui()["trustedGugugagaHooks"];
        let unread = unread_archive(&repo, repo_id, hooks_root, trusted);
        let unread = unread.filter(|it| it["contentHash"] != args["approvedArchiveHash"]);
        let runs = unread.as_ref().map(|_| without_shared(&repo));
        let outcome = run_archive_hook_gate(
            runs.as_ref().unwrap_or(&repo),
            hooks_root,
            wt_path,
            id,
            details["displayName"].as_str(),
            false,
            skip,
            allow_failed,
        )?;
        if outcome.ran {
            result["archiveHookRan"] = json!(true);
        }
        if let Some(ov) = outcome.failure_override {
            result["archiveHookOverride"] = ov;
        }
        if let Some(reason) = outcome.skipped_reason {
            result["archiveHookSkipped"] = json!({ "reason": reason });
        } else if unread.is_some() {
            result["archiveHookSkipped"] = json!({ "reason": "unread" });
        }
    }

    // Remove approved nested checkouts first (deepest path first).
    let mut nested_preserved = Vec::new();
    if let Some(approved_nested) = args["approvedNestedWorktrees"].as_array() {
        let mut nested: Vec<Value> = approved_nested.clone();
        nested.sort_by_key(|v| std::cmp::Reverse(v["path"].as_str().map_or(0, str::len)));
        for item in nested {
            let np = item["path"].as_str().unwrap_or_default();
            if np.is_empty() || np == path {
                continue;
            }
            if Path::new(np).exists() {
                let mut cmd = vec!["worktree", "remove"];
                if args["force"] == true {
                    cmd.push("--force");
                }
                cmd.push(np);
                // Its changes would otherwise go with the folder around it.
                git(&repo_root, cmd)?;
            }
            let nb = item["branch"]
                .as_str()
                .unwrap_or_default()
                .trim_start_matches("refs/heads/");
            if !nb.is_empty() && git(&repo_root, ["branch", "-d", nb]).is_err() {
                nested_preserved.push(json!({
                    "worktreeId": workspace_id(repo_id, np),
                    "branchName": nb,
                    "head": item["head"],
                }));
            }
        }
    }
    if !nested_preserved.is_empty() {
        result["nestedPreservedBranches"] = Value::Array(nested_preserved);
    }

    let mut branch_deleted = false;
    let mut branch_outcome = "not-found";
    if let Some(checkout) = checkout {
        let leaf = checkout.path.rsplit('/').next().unwrap_or_default();
        if is_auto_generated_creature_name(leaf) {
            retire_name(backend, repo_id, leaf);
        }
        if repo["connectionId"].is_string() || Path::new(path).exists() {
            let mut command = vec!["worktree", "remove"];
            if args["force"] == true {
                command.push("--force");
            }
            command.push(path);
            git(&repo_root, command)?;
        } else {
            // Only this one. Others may be missing because their disk is not connected.
            git(&repo_root, ["worktree", "remove", "--force", path])?;
        }
        let branch = checkout.branch.trim_start_matches("refs/heads/");
        if branch.is_empty() {
            branch_outcome = "detached";
        } else if args["deleteBranch"] == false {
            branch_outcome = "skipped";
        } else if git(&repo_root, ["branch", "-d", branch]).is_ok() {
            branch_deleted = true;
            branch_outcome = "deleted";
        } else {
            branch_outcome = "preserved";
            result["preservedBranch"] = json!({ "branchName": branch, "head": checkout.head });
        }
    }
    result["branchDeleted"] = json!(branch_deleted);
    result["branchDeleteOutcome"] = json!(branch_outcome);

    projects.forget_workspace(id);
    backend.terminals.abandon(backend, id);
    projects.bump_sequence();
    result["catalogVersion"] = projects.version();
    backend.emit_all("worktrees:changed", &json!([{ "repoId": repo_id }]));
    attention::count(backend);
    Ok(result)
}

// ---- IPC handlers ----

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let projects = &backend.projects;
    let args = call.arg(0).clone();
    let window = call.window;
    let own = backend.clone();
    let repo_id = args["repoId"].as_str().unwrap_or_default().to_owned();
    match call.channel.as_str() {
        "worktrees:listDetected" => Reply::later(move || {
            let repo = own.projects.repo(&repo_id)?;
            let authority = json!({ "kind": "local", "executionHostId": "local" });
            let listed = own.projects.workspaces(&repo);
            let mut result = json!({
                "repoId": repo_id,
                "repoKind": repo["kind"],
                "authoritative": listed.is_ok(),
                "source": "git",
                "catalogVersion": own.projects.version(),
                "workspaceMetadata": { "epoch": own.projects.epoch, "seq": own.projects.seq() },
            });
            match listed {
                Ok(workspaces) => result["worktrees"] = workspaces.into(),
                Err(error) => {
                    result["worktrees"] = json!([]);
                    result["unavailableReason"] = error.into();
                }
            }
            if args["providerRequestId"].is_null() {
                return Ok(result);
            }
            Ok(json!({
                "status": if result["authoritative"] == true { "complete" } else { "non-authoritative" },
                "providerRequestId": args["providerRequestId"],
                "repoId": repo_id,
                "authority": authority,
                "result": result,
            }))
        }),
        "worktrees:listKnownLocal" => {
            let ids = args["repoIds"].as_array().cloned().unwrap_or_default();
            let out: Vec<Value> = ids
                .iter()
                .filter_map(Value::as_str)
                .filter_map(|id| projects.repo(id).ok())
                .map(|repo| {
                    let rid = repo["id"].as_str().unwrap_or_default();
                    json!({
                        "repoId": rid,
                        "repoKind": repo["kind"],
                        "authoritative": false,
                        "source": "metadata-fallback",
                        "worktrees": projects.known_workspaces(&repo),
                    })
                })
                .collect();
            Reply::ok(Value::Array(out))
        }
        "worktrees:listKnownForExecutionHost" => {
            let execution_host = args["executionHostId"].as_str().unwrap_or("ssh:");
            let Some(target) = execution_host
                .strip_prefix("ssh:")
                .filter(|it| !it.is_empty())
            else {
                return Reply::ok(
                    json!({ "status": "rejected", "repoId": repo_id, "executionHostId": execution_host }),
                );
            };
            let Ok(repo) = projects.repo(&repo_id) else {
                return Reply::ok(
                    json!({ "status": "rejected", "repoId": repo_id, "executionHostId": execution_host }),
                );
            };
            if repo["connectionId"].as_str() != Some(target) {
                return Reply::ok(
                    json!({ "status": "rejected", "repoId": repo_id, "executionHostId": execution_host }),
                );
            }
            Reply::ok(json!({
                "status": "complete",
                "repoId": repo_id,
                "executionHostId": execution_host,
                "result": {
                    "repoId": repo_id,
                    "repoKind": repo["kind"],
                    "authoritative": false,
                    "source": "metadata-fallback",
                    "worktrees": projects.known_workspaces(&repo),
                },
            }))
        }
        "worktrees:forgetRemovedForExecutionHost" => {
            let ids = args["worktreeIds"].as_array().cloned().unwrap_or_default();
            let prefix = format!("{repo_id}::");
            let mut forgotten = Vec::new();
            projects.all.change(|all| {
                if let Some(workspaces) = all["workspaces"].as_object_mut() {
                    for id in ids.iter().filter_map(Value::as_str) {
                        if id.starts_with(&prefix) && workspaces.remove(id).is_some() {
                            forgotten.push(id.to_owned());
                        }
                    }
                }
            });
            Reply::ok(json!({ "forgottenWorktreeIds": forgotten }))
        }
        "worktrees:listLineage" => Reply::ok(list_lineage(projects)),
        "worktrees:updateLineage" => Reply::ok(update_lineage(projects, backend, &args)),
        "worktrees:listRetiredNames" => Reply::ok(retired_names_for(backend, &repo_id)),
        "worktrees:prefetchCreateBase" => Reply::later(move || {
            if let Ok(repo) = own.projects.repo(&repo_id) {
                if repo["kind"] != "folder" {
                    let _ = git(&root(&repo), ["fetch", "--no-tags", "--prune"]);
                }
            }
            Ok(wire::undefined())
        }),
        "worktrees:cancelListDetected" | "worktrees:scanStartingWslDistro" => Reply::done(),
        "worktrees:previewNestedRemoval" => Reply::later(move || {
            preview_nested_removal(
                &own.projects,
                args["worktreeId"].as_str().unwrap_or_default(),
            )
        }),
        "worktrees:resolvePrBase" => {
            Reply::later(move || resolve_review_base(&own.projects, &args, false))
        }
        "worktrees:resolveMrBase" => {
            Reply::later(move || resolve_review_base(&own.projects, &args, true))
        }
        "worktrees:sleep" => Reply::later(move || Ok(Value::Array(sleep_workspaces(&own, &args)))),
        "worktrees:sleepReopened" => Reply::done(),
        "worktrees:resumeSleptPane" => {
            Reply::later(move || Ok(json!(resume_slept_pane(&own, &args))))
        }
        "worktrees:retireStrandedSleepRecord" => {
            let pane = args["paneKey"].as_str().unwrap_or_default();
            if let Some(place) = backend.layout.pane(pane) {
                backend
                    .layout
                    .change_leaf(backend, &place, |leaf| leaf.resume = None);
            }
            Reply::done()
        }
        "worktrees:create" => Reply::later(move || create(&own.projects, &own, window, &args)),
        "worktrees:adoptProvisionedRoot" => {
            Reply::later(move || Err("Provisioned roots require a remote host runtime.".into()))
        }
        "worktrees:remove" => Reply::later(move || remove_workspace(&own.projects, &own, &args)),
        "worktrees:forgetLocal" => {
            let id = args["worktreeId"].as_str().unwrap_or_default();
            projects.change_details(id, &json!({ "createdAt": null, "imported": false }));
            let repo = id.split_once("::").map_or("", |it| it.0);
            backend.emit_all("worktrees:changed", &json!([{ "repoId": repo }]));
            Reply::ok(json!({}))
        }
        "worktrees:forceDeletePreservedBranch" => Reply::later(move || {
            let id = args["worktreeId"].as_str().unwrap_or_default();
            let repo_id = id.split_once("::").map_or("", |it| it.0);
            let folder = own.projects.folder(repo_id)?;
            git(
                &folder,
                [
                    "branch",
                    "-D",
                    args["branchName"].as_str().unwrap_or_default(),
                ],
            )?;
            Ok(json!({ "deleted": true }))
        }),
        "worktrees:updateMeta" => {
            let id = args["worktreeId"].as_str().unwrap_or_default().to_owned();
            let updates = &args["updates"];
            let mut clean = Map::new();
            for (k, v) in updates.as_object().into_iter().flatten() {
                if !matches!(k.as_str(), "diffCommentsBase" | "linkedItemsBase") {
                    clean.insert(k.clone(), v.clone());
                }
            }
            let unread_changed = clean.get("isUnread").and_then(Value::as_bool);
            let quiet = ["isUnread", "lastActivityAt", "sortOrder"];
            let is_shown = clean.keys().any(|it| !quiet.contains(&it.as_str()));
            projects.change_details(&id, &Value::Object(clean));
            if is_shown {
                // Whoever changed it knows.
                let repo = id.split_once("::").map_or("", |it| it.0);
                let changed = json!([{ "repoId": repo }]);
                backend.emit_others(window, "worktrees:changed", &changed);
            }
            if let Some(unread) = unread_changed {
                backend.emit_all(
                    "worktrees:unreadChanged",
                    &json!([{ "worktreeId": id, "isUnread": unread }]),
                );
                attention::marked(backend, &id, unread);
            }
            Reply::later(move || {
                let repo_id = id.split_once("::").map_or("", |it| it.0);
                let repo = own.projects.repo(repo_id)?;
                let found = own
                    .projects
                    .workspaces(&repo)?
                    .into_iter()
                    .find(|workspace| workspace["id"] == id.as_str());
                Ok(found.unwrap_or_default())
            })
        }
        "worktrees:persistSortOrder" => {
            let ids = args["orderedIds"].as_array().cloned().unwrap_or_default();
            for (place, id) in ids.iter().rev().enumerate() {
                let order = json!({ "sortOrder": place + 1, "manualOrder": place + 1 });
                projects.change_details(id.as_str().unwrap_or_default(), &order);
            }
            Reply::done()
        }
        "sparsePresets:list" => Reply::ok(Value::Array(list_sparse_presets(projects, &repo_id))),
        "sparsePresets:folders" => Reply::later(move || {
            let folder = own.projects.folder(&repo_id)?;
            let all = git_bytes(
                &folder,
                ["ls-tree", "-r", "-d", "--name-only", "-z", "HEAD"],
            )?;
            let all = String::from_utf8_lossy(&all);
            let all = all.split('\0').filter(|it| !it.is_empty());
            Ok(all.take(FOLDERS).collect())
        }),
        "sparsePresets:save" => {
            Reply::later(move || save_sparse_preset(&own.projects, &own, &args))
        }
        "sparsePresets:remove" => {
            let pid = args["presetId"].as_str().unwrap_or_default().to_owned();
            Reply::later(move || {
                remove_sparse_preset(&own.projects, &own, &repo_id, &pid)?;
                Ok(wire::undefined())
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    #[test]
    fn copies_worktreeinclude_and_carries_uncommitted_changes_safely() {
        let root = std::env::temp_dir().join(format!("gugugaga-wt-carry-{}", new_id()));
        let src = root.join("src");
        let dst = root.join("dst");
        fs::create_dir_all(&src).unwrap();
        let run_git = |dir: &Path, args: &[&str]| {
            let out = Command::new("git")
                .current_dir(dir)
                .args(args)
                .env("GIT_AUTHOR_NAME", "Tester")
                .env("GIT_AUTHOR_EMAIL", "t@example.com")
                .env("GIT_COMMITTER_NAME", "Tester")
                .env("GIT_COMMITTER_EMAIL", "t@example.com")
                .output()
                .unwrap();
            assert!(out.status.success(), "{:?}: {:?}", args, out);
        };
        run_git(&src, &["init", "-b", "main"]);
        run_git(&src, &["config", "core.autocrlf", "false"]);
        fs::write(src.join(".gitignore"), ".env*\nsecret.key\n").unwrap();
        fs::write(src.join(".worktreeinclude"), ".env*\n").unwrap();
        fs::write(src.join("tracked.txt"), "base\n").unwrap();
        run_git(&src, &["add", "-A"]);
        run_git(&src, &["commit", "-m", "init"]);

        run_git(
            &src,
            &[
                "worktree",
                "add",
                "-b",
                "fork-branch",
                &dst.to_string_lossy(),
                "HEAD",
            ],
        );

        // Ignored files: .env.local matches .worktreeinclude; secret.key does not.
        fs::write(src.join(".env.local"), "API_URL=http://localhost:3000\n").unwrap();
        fs::write(src.join("secret.key"), "do-not-copy\n").unwrap();

        // Staged edit + further unstaged edit on tracked.txt, plus staged new file and untracked file.
        fs::write(src.join("tracked.txt"), "staged-line\n").unwrap();
        fs::write(src.join("staged_new.txt"), "from-index\n").unwrap();
        run_git(&src, &["add", "tracked.txt", "staged_new.txt"]);
        fs::write(src.join("tracked.txt"), "staged-line\nunstaged-more\n").unwrap();
        fs::write(src.join("untracked.txt"), "fresh-note\n").unwrap();

        let copied = copy_worktreeinclude(&src, &dst).unwrap();
        assert_eq!(copied, 1);
        assert_eq!(
            fs::read_to_string(dst.join(".env.local")).unwrap(),
            "API_URL=http://localhost:3000\n"
        );
        assert!(!dst.join("secret.key").exists());

        let carried = carry_uncommitted_changes(&src, &dst).unwrap();
        assert_eq!(carried, 3);
        assert_eq!(
            fs::read_to_string(dst.join("tracked.txt")).unwrap(),
            "staged-line\nunstaged-more\n"
        );
        assert_eq!(
            fs::read_to_string(dst.join("staged_new.txt")).unwrap(),
            "from-index\n"
        );
        assert_eq!(
            fs::read_to_string(dst.join("untracked.txt")).unwrap(),
            "fresh-note\n"
        );
        // Verify staged vs unstaged split was preserved in dst!
        let dst_cached = git_bytes(&dst, ["diff", "--cached", "--name-only"]).unwrap();
        let cached_str = String::from_utf8_lossy(&dst_cached);
        assert!(cached_str.contains("tracked.txt") && cached_str.contains("staged_new.txt"));

        let _ = fs::remove_dir_all(&root);
    }
}
