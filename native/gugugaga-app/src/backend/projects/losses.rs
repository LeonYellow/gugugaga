//! What would be gone for good with a checkout, because it is nowhere else. Whatever cannot be looked
//! through counts as something that would be lost.

use serde_json::{json, Value};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::super::programs::{git, git_bytes};
use super::super::signature;
use super::worktrees::checkouts;

/// What tools make again by themselves.
const REMADE: [&str; 15] = [
    ".DS_Store",
    ".cache",
    ".gradle",
    ".next",
    ".gugugaga",
    ".turbo",
    ".venv",
    "__pycache__",
    "build",
    "coverage",
    "dist",
    "node_modules",
    "out",
    "target",
    "venv",
];
/// So many files are compared one by one, and their content up to this size.
const MOST: usize = 20_000;
const LARGE: u64 = 4 << 20;
/// How many are named.
const NAMED: usize = 5;

/// Other workspaces of the repository whose folders are within this one. They would go with it.
pub fn nested(folder: &Path) -> Vec<PathBuf> {
    let canon_folder = crate::platform::strip_unc(
        folder
            .canonicalize()
            .unwrap_or_else(|_| folder.to_path_buf()),
    );
    let all = checkouts(folder).unwrap_or_default().into_iter();
    all.filter_map(|it| {
        let raw = PathBuf::from(it.path);
        if !raw.exists() {
            return None;
        }
        let canon = crate::platform::strip_unc(raw.canonicalize().unwrap_or(raw));
        if canon == canon_folder {
            return None;
        }
        let rel = canon.strip_prefix(&canon_folder).ok()?;
        Some(folder.join(rel))
    })
    .collect()
}

/// Whether a file is the same in both places.
fn is_same(own: &Path, other: &Path) -> bool {
    let (Ok(a), Ok(b)) = (own.metadata(), other.metadata()) else {
        return false;
    };
    if a.len() != b.len() || !b.is_file() {
        return false;
    }
    if a.len() > LARGE {
        return a.modified().ok() == b.modified().ok();
    }
    matches!((std::fs::read(own), std::fs::read(other)), (Ok(a), Ok(b)) if a == b)
}

struct Search<'a> {
    folder: &'a Path,
    main: &'a Path,
    nested: &'a [PathBuf],
    found: Vec<String>,
    seen: usize,
}

impl Search<'_> {
    /// Looks at one path below the checkout. Folders that both have are compared file by file.
    fn look(&mut self, path: &str) {
        let own = self.folder.join(path);
        let name = path.rsplit('/').next().unwrap_or(path);
        // A link leads to something that stays, and other workspaces are told of by themselves.
        if REMADE.contains(&name) || own.is_symlink() || self.nested.contains(&own) {
            return;
        }
        self.seen += 1;
        if self.seen > MOST {
            return;
        }
        let other = self.main.join(path);
        if !own.is_dir() {
            if !is_same(&own, &other) {
                self.found.push(path.to_owned());
            }
            return;
        }
        let holds_nested = self.nested.iter().any(|it| it.starts_with(&own));
        // A repository of its own has a history nobody can compare.
        let is_whole = !other.is_dir() || own.join(".git").exists();
        if is_whole && !holds_nested {
            self.found.push(format!("{path}/"));
            return;
        }
        let Ok(entries) = std::fs::read_dir(&own) else {
            self.found.push(format!("{path}/"));
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            self.look(&format!("{path}/{name}"));
        }
    }
}

/// Files git ignores that the main checkout does not have, or not like this.
pub fn only_here(folder: &Path) -> Value {
    let listed = git(
        folder,
        [
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
        ],
    );
    let main = super::main_checkout(folder);
    let (Ok(listed), Some(main)) = (listed, main) else {
        return json!({ "count": 0, "samplePaths": [], "complete": false });
    };
    let nested = nested(folder);
    let mut search = Search {
        folder,
        main: &main,
        nested: &nested,
        found: Vec::new(),
        seen: 0,
    };
    for path in listed.split('\0').filter(|it| !it.is_empty()) {
        search.look(path.trim_end_matches('/'));
    }
    let mut all = search.found;
    let name = |it: &str| {
        let it = it.trim_end_matches('/');
        it.rsplit('/').next().unwrap_or(it).to_owned()
    };
    all.sort_by_key(|it| (!name(it).starts_with(".env"), it.clone()));
    let submodules = submodules(folder);
    let risky: Vec<&String> = submodules
        .iter()
        .filter(|it| holds_alone(&folder.join(it.as_str())))
        .collect();
    json!({
        "count": all.len(), "samplePaths": all.iter().take(NAMED).collect::<Vec<_>>(),
        "complete": search.seen <= MOST, "state": state_of(folder, &all),
        "submodules": submodules, "submodulesAtRisk": risky,
    })
}

/// Repositories within it that were fetched. Git deletes them only when it is told to.
fn submodules(folder: &Path) -> Vec<String> {
    let all = git(folder, ["submodule", "status", "--recursive"]).unwrap_or_default();
    let all = all.lines().filter(|it| !it.starts_with('-'));
    all.filter_map(|it| it.split_whitespace().nth(1).map(ToOwned::to_owned))
        .collect()
}

/// Whether a repository has commits that are on no server.
fn holds_alone(folder: &Path) -> bool {
    let count = git(
        folder,
        [
            "rev-list",
            "--count",
            "HEAD",
            "--branches",
            "--tags",
            "--not",
            "--remotes",
        ],
    );
    let is_stashed = git(folder, ["rev-parse", "--verify", "--quiet", "refs/stash"]).is_ok();
    is_stashed || count.map_or(true, |it| it.trim() != "0")
}

/// Changes whenever something is written or committed that would be lost.
fn state_of(folder: &Path, alone: &[String]) -> Value {
    let mut state = git(folder, ["rev-parse", "HEAD"]).unwrap_or_default();
    let changed = git_bytes(
        folder,
        ["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    );
    let changed = changed.unwrap_or_default();
    let changed = String::from_utf8_lossy(&changed).into_owned();
    let paths = changed.split('\0').map(|it| it.get(3..).unwrap_or(it));
    for path in paths.chain(alone.iter().map(String::as_str)) {
        let about = folder.join(path).metadata().ok();
        let when = about.as_ref().and_then(|it| it.modified().ok());
        let when = when.and_then(|it| it.duration_since(UNIX_EPOCH).ok());
        let size = about.map(|it| it.len());
        let _ = write!(state, "\n{path} {size:?} {when:?}");
    }
    json!(signature(&(state + &changed)))
}

#[cfg(test)]
mod tests {
    use super::super::super::new_id;
    use super::*;

    struct Repo(PathBuf);

    impl Repo {
        fn new() -> Self {
            let folder = std::env::temp_dir().join(format!("gugugaga-test-{}", new_id()));
            std::fs::create_dir_all(folder.join("main")).unwrap();
            let repo = Self(crate::platform::strip_unc(folder.canonicalize().unwrap()));
            repo.git("main", &["init", "-q", "-b", "main"]);
            repo.git("main", &["config", "user.name", "t"]);
            repo.git("main", &["config", "user.email", "t@t"]);
            repo.write("main/.gitignore", ".env*\ntarget/\ndata/\n.claude/\n");
            repo.git("main", &["add", "."]);
            repo.git("main", &["commit", "-q", "-m", "first"]);
            repo.git("main", &["worktree", "add", "-q", "../own"]);
            repo
        }

        fn git(&self, at: &str, args: &[&str]) {
            git(&self.0.join(at), args).unwrap();
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        fn alone(&self) -> Value {
            only_here(&self.0.join("own"))
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn finds_what_only_one_checkout_has() {
        let repo = Repo::new();
        for (path, text) in [
            ("main/.env", "A=1"),
            ("own/.env", "A=1"),
            ("main/.env.test", "B=1"),
            ("own/.env.test", "B=2"),
            ("own/.env.local", "C=1"),
            // Both have the folder, but not the same files.
            ("main/data/old.csv", "1"),
            ("own/data/old.csv", "1"),
            ("own/data/results.csv", "2"),
            // What was built can be built again.
            ("own/target/a.o", "x"),
        ] {
            repo.write(path, text);
        }
        let found = repo.alone();
        assert_eq!(
            found["samplePaths"],
            json!([".env.local", ".env.test", "data/results.csv"])
        );
        assert_eq!(
            (&found["count"], &found["complete"]),
            (&json!(3), &json!(true))
        );
    }

    #[test]
    fn notices_every_change() {
        let repo = Repo::new();
        repo.write("own/a.txt", "one");
        let mut states = vec![repo.alone()["state"].clone()];
        assert_eq!(repo.alone()["state"], states[0]);
        // As many files as before, but another one.
        std::fs::remove_file(repo.0.join("own/a.txt")).unwrap();
        repo.write("own/b.txt", "one");
        states.push(repo.alone()["state"].clone());
        repo.write("own/b.txt", "more");
        states.push(repo.alone()["state"].clone());
        repo.write("own/data/x", "1");
        states.push(repo.alone()["state"].clone());
        repo.git("own", &["add", "."]);
        repo.git("own", &["commit", "-q", "-m", "b"]);
        states.push(repo.alone()["state"].clone());
        for (at, state) in states.iter().enumerate() {
            assert!(!states[..at].contains(state), "{at}");
        }
    }

    #[test]
    fn tells_of_workspaces_and_repositories_within() {
        let repo = Repo::new();
        repo.write("main/.claude/x", "1");
        repo.write("own/.claude/x", "1");
        repo.git("own", &["worktree", "add", "-q", ".claude/worktrees/in"]);
        repo.write("own/.claude/worktrees/in/new.txt", "x");
        let within = repo.0.join("own/.claude/worktrees/in");
        assert_eq!(nested(&repo.0.join("own")), [within]);
        assert_eq!(repo.alone()["count"], 0);
        // One that git knows nothing of is a loss like any other.
        repo.write("main/data/y", "1");
        repo.write("own/data/other/.git/HEAD", "ref");
        assert_eq!(repo.alone()["samplePaths"], json!(["data/other/"]));
    }

    #[test]
    fn knows_commits_of_submodules_that_are_on_no_server() {
        let repo = Repo::new();
        repo.git("main", &["clone", "-q", "--bare", ".", "../server.git"]);
        let from = repo.0.join("server.git").to_string_lossy().into_owned();
        let allow = "protocol.file.allow=always";
        repo.git(
            "own",
            &["-c", allow, "submodule", "add", "-q", &from, "lib"],
        );
        repo.git("own", &["commit", "-q", "-m", "lib"]);
        let found = repo.alone();
        assert_eq!(found["submodules"], json!(["lib"]));
        assert_eq!(found["submodulesAtRisk"], json!([]));
        repo.git("own/lib", &["config", "user.name", "t"]);
        repo.git("own/lib", &["config", "user.email", "t@t"]);
        repo.git("own/lib", &["commit", "-q", "--allow-empty", "-m", "own"]);
        assert_eq!(repo.alone()["submodulesAtRisk"], json!(["lib"]));
    }
}
