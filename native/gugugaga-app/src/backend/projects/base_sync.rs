//! Brings the local branch that others begin from up to the one it follows. It only ever goes forward,
//! so nothing that was committed there is lost.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use super::super::programs::git;
use super::super::Answer;
use super::worktrees::checkouts;

/// How far a local branch is behind the remote one, and whether it can simply go there.
pub fn status(folder: &Path) -> Value {
    let base = super::default_base(folder).unwrap_or_else(|| "main".into());
    let local = base.strip_prefix("origin/").unwrap_or(&base);
    let remote = format!("origin/{local}");
    let count = |range: String| {
        let counted = git(folder, ["rev-list", "--count", &range]).ok()?;
        counted.parse::<u64>().ok()
    };
    let behind = count(format!("{local}..{remote}")).unwrap_or(0);
    let ahead = count(format!("{remote}..{local}")).unwrap_or(0);
    json!({
        "localBranch": local, "remoteRef": remote, "behind": behind, "ahead": ahead,
        "canFastForward": behind > 0 && ahead == 0,
    })
}

/// Where a branch is checked out, if it is anywhere.
fn checkout_of(folder: &Path, branch: &str) -> Option<PathBuf> {
    let wanted = format!("refs/heads/{branch}");
    let all = checkouts(folder).ok()?;
    let found = all.into_iter().find(|it| it.branch == wanted)?;
    Some(PathBuf::from(found.path))
}

pub fn sync(folder: &Path, args: &Value) -> Answer {
    let branch = args["localBranch"].as_str().unwrap_or("main");
    let usual = format!("origin/{branch}");
    let remote = args["remoteRef"].as_str().unwrap_or(&usual);
    let name = remote.strip_prefix("origin/").unwrap_or(branch);
    let _ = git(folder, ["fetch", "--no-tags", "origin", name]);
    let before = git(folder, ["rev-parse", branch])?;
    match checkout_of(folder, branch) {
        Some(there) => git(&there, ["merge", "--ff-only", remote])?,
        // From this repository into itself, which refuses to go anywhere but forward.
        None => git(folder, ["fetch", ".", &format!("{remote}:{branch}")])?,
    };
    let after = git(folder, ["rev-parse", branch])?;
    Ok(json!({ "synced": true, "previousOid": before, "headOid": after }))
}

/// Takes a sync back. What is changed in the checkout and not committed stays as it is.
pub fn undo(folder: &Path, args: &Value) -> Answer {
    let branch = args["localBranch"].as_str().unwrap_or("main");
    let target = args["previousOid"].as_str().unwrap_or_default();
    // Something was committed on top since, and would be gone.
    if git(folder, ["merge-base", "--is-ancestor", target, branch]).is_err()
        || git(
            folder,
            [
                "merge-base",
                "--is-ancestor",
                branch,
                &format!("origin/{branch}"),
            ],
        )
        .is_err()
    {
        return Err(format!("{branch} has changed since then, so it stays."));
    }
    match checkout_of(folder, branch) {
        Some(there) => git(&there, ["reset", "--keep", target])?,
        None => git(folder, ["branch", "-f", branch, target])?,
    };
    Ok(json!({ "restored": true }))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Repo(PathBuf);

    impl Repo {
        fn new() -> Self {
            let id = super::super::super::new_id();
            let all = std::env::temp_dir().join(format!("gugugaga-test-{id}"));
            std::fs::create_dir_all(all.join("work")).unwrap();
            let repo = Self(all);
            repo.at("work", &["init", "-q", "-b", "main"]);
            repo.commit("work", "first");
            repo.at("", &["clone", "-q", "--bare", "work", "origin.git"]);
            repo.at("work", &["remote", "add", "origin", "../origin.git"]);
            repo.at("work", &["fetch", "-q", "origin"]);
            repo.at("", &["clone", "-q", "origin.git", "other"]);
            repo
        }

        fn at(&self, folder: &str, args: &[&str]) -> String {
            let who = [
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ];
            git(&self.0.join(folder), who.iter().chain(args).copied()).unwrap()
        }

        fn commit(&self, folder: &str, name: &str) {
            std::fs::write(self.0.join(folder).join(name), name).unwrap();
            self.at(folder, &["add", "-A"]);
            self.at(folder, &["commit", "-qm", name]);
        }

        fn work(&self) -> PathBuf {
            self.0.join("work")
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn goes_forward_whether_or_not_the_branch_is_checked_out() {
        for elsewhere in [false, true] {
            let repo = Repo::new();
            if elsewhere {
                repo.at("work", &["switch", "-q", "-c", "own"]);
            }
            repo.commit("other", "second");
            repo.at("other", &["push", "-q"]);
            repo.at("work", &["fetch", "-q", "origin"]);
            let found = status(&repo.work());
            assert_eq!(
                (found["behind"].as_u64(), &found["canFastForward"]),
                (Some(1), &json!(true))
            );
            let done = sync(&repo.work(), &found).unwrap();
            let main = repo.at("work", &["rev-parse", "main"]);
            assert_eq!(main, repo.at("other", &["rev-parse", "main"]));
            assert_eq!(repo.work().join("second").exists(), !elsewhere);
            let back = json!({ "localBranch": "main", "previousOid": done["previousOid"] });
            undo(&repo.work(), &back).unwrap();
            assert_eq!(repo.at("work", &["rev-parse", "main"]), done["previousOid"]);
        }
    }

    #[test]
    fn never_loses_commits_of_its_own() {
        let repo = Repo::new();
        repo.commit("other", "second");
        repo.at("other", &["push", "-q"]);
        repo.commit("work", "mine");
        repo.at("work", &["fetch", "-q", "origin"]);
        let mine = repo.at("work", &["rev-parse", "main"]);
        for elsewhere in [false, true] {
            if elsewhere {
                repo.at("work", &["switch", "-q", "-c", "own"]);
            }
            let found = status(&repo.work());
            assert_eq!(found["canFastForward"], false);
            assert!(sync(&repo.work(), &found).is_err());
            assert_eq!(repo.at("work", &["rev-parse", "main"]), mine);
        }
        // Nor does taking back something older.
        let first = repo.at("work", &["rev-parse", "main~1"]);
        let back = json!({ "localBranch": "main", "previousOid": first });
        assert!(undo(&repo.work(), &back).is_err());
        assert_eq!(repo.at("work", &["rev-parse", "main"]), mine);
    }
}
