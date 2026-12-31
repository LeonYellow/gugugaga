//! What git says about a folder: its branch, the files that changed, and what is under way.

use gugugaga_kit::theme::{Rgba, Theme};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::changes_page::change_key;
use crate::desk::home::Home;
use crate::desk::Desk;

/// Agents change files all the time. Git is asked again no sooner than this.
const PAUSE: Duration = Duration::from_millis(900);

/// What happened to a file. Of a folder with several, the last of these counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sign {
    Ignored,
    Untracked,
    Added,
    Renamed,
    Deleted,
    Modified,
    Conflict,
}

impl Sign {
    pub fn read(value: &Value) -> Self {
        if value["conflictStatus"] == "unresolved" {
            return Self::Conflict;
        }
        match value["status"].as_str() {
            Some("added" | "copied") => Self::Added,
            Some("deleted") => Self::Deleted,
            Some("renamed") => Self::Renamed,
            Some("untracked") => Self::Untracked,
            _ => Self::Modified,
        }
    }

    pub fn letter(self) -> &'static str {
        match self {
            Self::Ignored => "",
            Self::Untracked => "U",
            Self::Added => "A",
            Self::Renamed => "R",
            Self::Deleted => "D",
            Self::Modified => "M",
            Self::Conflict => "!",
        }
    }

    pub fn color(self, theme: &Theme) -> Rgba {
        match self {
            Self::Ignored => theme.git_ignored,
            Self::Untracked | Self::Added => theme.git_added,
            Self::Renamed => theme.git_renamed,
            Self::Deleted => theme.git_deleted,
            Self::Modified => theme.git_modified,
            Self::Conflict => theme.destructive,
        }
    }
}

/// The signs of files, and of the folders they are in.
#[derive(Default)]
pub struct Marks(HashMap<String, Sign>);

impl Marks {
    fn new(changes: &[Change]) -> Self {
        let mut all: HashMap<String, Sign> = HashMap::new();
        for change in changes {
            let mut put = |path: &str, sign: Sign| {
                let known = all.entry(path.to_owned()).or_insert(sign);
                *known = (*known).max(sign);
            };
            put(&change.path, change.sign);
            let within = match change.sign {
                Sign::Conflict => Sign::Conflict,
                Sign::Untracked | Sign::Added => Sign::Added,
                _ => Sign::Modified,
            };
            for (at, _) in change.path.match_indices('/') {
                put(&change.path[..at], within);
            }
        }
        Self(all)
    }

    pub fn of(&self, path: &str) -> Option<Sign> {
        self.0.get(path).copied()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Area {
    Staged,
    Unstaged,
    Untracked,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub path: String,
    /// What it was called before.
    pub old: Option<String>,
    pub area: Area,
    pub sign: Sign,
    pub added: Option<u64>,
    pub removed: Option<u64>,
    /// Who did what to it, when both sides did something: `both_modified` and the like.
    pub conflict: Option<String>,
    /// It is a repository of its own within this one.
    pub is_repo: bool,
}

impl Change {
    pub fn read(value: &Value) -> Option<Self> {
        let text = |name: &str| value[name].as_str().map(ToOwned::to_owned);
        Some(Self {
            path: text("path")?,
            old: text("oldPath"),
            area: match value["area"].as_str() {
                Some("staged") => Area::Staged,
                Some("untracked") => Area::Untracked,
                _ => Area::Unstaged,
            },
            sign: Sign::read(value),
            added: value["added"].as_u64(),
            removed: value["removed"].as_u64(),
            conflict: text("conflictKind"),
            is_repo: value["submodule"].is_object(),
        })
    }
}

#[derive(Default)]
pub struct Repo {
    /// It was asked at least once.
    pub known: bool,
    pub changes: Rc<Vec<Change>>,
    pub marks: Rc<Marks>,
    /// A merge, a rebase, a cherry-pick or a revert that is not finished.
    pub operation: Option<String>,
    pub head: Option<String>,
    /// None when no branch is checked out.
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u64,
    pub behind: u64,
    pub refused: Option<String>,
    /// There are more changes than were told.
    pub total: usize,
    asking: bool,
    /// Something happened since git was asked last.
    again: bool,
    waiting: bool,
    asked: Option<Instant>,
}

impl Repo {
    pub fn read(&mut self, value: &Value) {
        let text = |value: &Value| value.as_str().map(ToOwned::to_owned);
        self.known = true;
        self.refused = text(&value["readError"]);
        if self.refused.is_some() {
            return;
        }
        let entries = value["entries"].as_array().into_iter().flatten();
        let mut changes: Vec<Change> = entries.filter_map(Change::read).collect();
        changes.sort_by_cached_key(|it| (it.path.to_lowercase(), it.path.clone()));
        if *self.changes != changes {
            self.marks = Rc::new(Marks::new(&changes));
            self.changes = Rc::new(changes);
        }
        let operation = text(&value["conflictOperation"]);
        self.operation = operation.filter(|it| it != "unknown");
        self.head = text(&value["head"]);
        let branch = text(&value["branch"]);
        self.branch = branch.map(|it| it.trim_start_matches("refs/heads/").to_owned());
        let upstream = &value["upstreamStatus"];
        self.upstream = text(&upstream["upstreamName"]);
        self.ahead = upstream["ahead"].as_u64().unwrap_or(0);
        self.behind = upstream["behind"].as_u64().unwrap_or(0);
        let total = value["statusLength"].as_u64();
        self.total = total.map_or(self.changes.len(), |it| it as usize);
    }

    pub fn in_area(&self, area: Area) -> impl Iterator<Item = &Change> {
        let fits = move |it: &&Change| it.area == area && it.conflict.is_none();
        self.changes.iter().filter(fits)
    }

    pub fn conflicts(&self) -> impl Iterator<Item = &Change> {
        self.changes.iter().filter(|it| it.conflict.is_some())
    }

    /// How many files changed, each counted once.
    pub fn count(&self) -> usize {
        let mut paths: Vec<&str> = self.changes.iter().map(|it| it.path.as_str()).collect();
        paths.dedup();
        paths.len()
    }
}

impl Desk {
    pub(in crate::desk) fn repo(&self, home: &Home) -> Option<&Repo> {
        self.side.repos.get(&home.folder)
    }

    pub(in crate::desk) fn marks_of(&self, home: &Home) -> Rc<Marks> {
        self.repo(home)
            .map(|it| Rc::clone(&it.marks))
            .unwrap_or_default()
    }

    /// The repository the panel is about. A folder with several shows one of them.
    pub(in crate::desk) fn repo_home(&self, home: &Home) -> Option<Home> {
        let chosen = self.side.repo_in.get(&home.workspace);
        if home.git && chosen.is_none() {
            return Some(home.clone());
        }
        let within = self.homes_within(home);
        let found = within.iter().find(|it| Some(&it.folder) == chosen);
        found.or(within.first()).cloned()
    }

    /// Asks git for the first time, as soon as somebody wants to know.
    pub(in crate::desk) fn follow_repo(&mut self, home: &Home) {
        if home.git && !self.side.repos.contains_key(&home.folder) {
            self.side.repos.insert(home.folder.clone(), Repo::default());
            self.look_at_repo(home);
        }
    }

    /// Asks git again, but not all the time.
    pub(in crate::desk) fn look_at_repo(&mut self, home: &Home) {
        let Some(repo) = self.side.repos.get_mut(&home.folder) else {
            return;
        };
        if repo.asking || repo.waiting {
            repo.again |= repo.asking;
            return;
        }
        let home = home.clone();
        let since = repo.asked.map_or(PAUSE, |it| it.elapsed());
        if since < PAUSE {
            repo.waiting = true;
            return self.later(PAUSE - since, move |desk| {
                if let Some(repo) = desk.side.repos.get_mut(&home.folder) {
                    repo.waiting = false;
                    desk.look_at_repo(&home);
                }
            });
        }
        (repo.asking, repo.again) = (true, false);
        repo.asked = Some(Instant::now());
        let request = home.of_git(json!({}));
        self.client
            .ask("git:status", vec![request], move |desk, told| {
                let Some(repo) = desk.side.repos.get_mut(&home.folder) else {
                    return;
                };
                repo.asking = false;
                let before = (
                    Rc::clone(&repo.changes),
                    repo.head.clone(),
                    repo.branch.clone(),
                );
                match told {
                    Ok(told) => repo.read(&told),
                    Err(error) => (repo.known, repo.refused) = (true, Some(error)),
                }
                let is_new = !Rc::ptr_eq(&before.0, &repo.changes);
                let has_moved = before.1 != repo.head || before.2 != repo.branch;
                let again = repo.again;
                desk.repo_changed(&home, is_new, has_moved);
                if again {
                    desk.look_at_repo(&home);
                }
            });
    }

    /// Looks at once, after something the user did.
    pub(in crate::desk) fn look_at_repo_now(&mut self, home: &Home) {
        if let Some(repo) = self.side.repos.get_mut(&home.folder) {
            repo.asked = None;
        }
        self.look_at_repo(home);
    }

    pub(super) fn look_at_repo_again(&mut self) {
        if let Some(home) = self.effective_home().and_then(|it| self.repo_home(&it)) {
            self.look_at_repo_now(&home);
        }
    }

    /// Whatever else is shown of a repository follows.
    fn repo_changed(&mut self, home: &Home, is_new: bool, has_moved: bool) {
        if is_new {
            let changes = self.repo(home).map(|it| Rc::clone(&it.changes));
            let known: Vec<String> = changes
                .iter()
                .flat_map(|it| it.iter().map(change_key))
                .collect();
            if let Some(work) = self.side.work.get_mut(&home.folder) {
                work.picks.retain(|it| known.iter().any(|key| key == it));
            }
        }
        if is_new && home.host.is_some() {
            self.read_far_documents();
            if let Some(tree) = self.side.trees.get_mut(&home.workspace) {
                tree.doubt_all();
            }
        }
        if is_new || has_moved {
            self.compare_documents(home, has_moved);
        }
        if has_moved {
            self.changes_moved(home);
        }
    }

    /// Git's own state changed: something was committed, staged, fetched or checked out.
    pub(in crate::desk) fn hear_git(&mut self, news: &Value) {
        let mut touched = Vec::new();
        for change in news.as_array().into_iter().flatten() {
            let folders = change["worktreePaths"].as_array().into_iter().flatten();
            touched.extend(folders.filter_map(|it| it.as_str().map(ToOwned::to_owned)));
        }
        let homes: Vec<Home> = self.known_homes();
        for home in homes.iter().filter(|it| touched.contains(&it.folder)) {
            self.look_at_repo(home);
        }
        let spaces = self.spaces.values().flatten();
        let touched = spaces.filter(|it| touched.contains(&it.path));
        let projects: Vec<String> = touched.map(|it| it.project.clone()).collect();
        self.graphs_again(&projects);
    }

    /// The folders of all workspaces git was asked about.
    fn known_homes(&self) -> Vec<Home> {
        let spaces = self.spaces.values().flatten();
        let known = spaces.filter(|it| self.side.repos.contains_key(&it.path));
        known.filter_map(|it| self.home_of(&it.id)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status() -> Value {
        json!({
            "entries": [
                { "path": "src/b.rs", "status": "modified", "area": "unstaged", "added": 2, "removed": 1 },
                { "path": "src/b.rs", "status": "modified", "area": "staged" },
                { "path": "docs/new.md", "status": "untracked", "area": "untracked" },
                { "path": "lib/x.rs", "status": "modified", "area": "unstaged",
                    "conflictKind": "both_modified", "conflictStatus": "unresolved" },
                { "path": "lib/old.rs", "status": "deleted", "area": "unstaged" },
            ],
            "conflictOperation": "merge", "head": "abc", "branch": "refs/heads/a/b",
            "upstreamStatus": { "hasUpstream": true, "upstreamName": "origin/a/b", "ahead": 2, "behind": 1 },
        })
    }

    #[test]
    fn reads_what_git_says() {
        let mut repo = Repo::default();
        repo.read(&status());
        assert_eq!(repo.branch.as_deref(), Some("a/b"));
        assert_eq!((repo.ahead, repo.behind, repo.count()), (2, 1, 4));
        assert_eq!(repo.operation.as_deref(), Some("merge"));
        assert_eq!(repo.in_area(Area::Unstaged).count(), 2);
        assert_eq!(repo.conflicts().count(), 1);
        let marks = |path: &str| repo.marks.of(path);
        assert_eq!(marks("src"), Some(Sign::Modified));
        assert_eq!(marks("docs"), Some(Sign::Added));
        // What needs somebody counts more than the rest of a folder.
        assert_eq!(marks("lib"), Some(Sign::Conflict));
        assert_eq!(
            (marks("lib/old.rs"), marks("other")),
            (Some(Sign::Deleted), None)
        );
        let changes = Rc::clone(&repo.changes);
        repo.read(&status());
        assert!(Rc::ptr_eq(&changes, &repo.changes));
        // What was known stays when git cannot be asked.
        repo.read(&json!({ "entries": [], "readError": "locked" }));
        assert_eq!(
            (repo.changes.len(), repo.refused.as_deref()),
            (5, Some("locked"))
        );
    }
}
