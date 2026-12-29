//! Fork synchronization (`git:syncFork`): fast-forwarding `origin`'s default branch to `upstream`.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;

use super::super::programs::git;
use super::super::Answer;

fn normalize_remote_key(url: &str) -> Option<(String, String)> {
    let s = url.trim().trim_end_matches('/');
    let s = s
        .strip_suffix(".git")
        .or_else(|| s.strip_suffix(".GIT"))
        .unwrap_or(s);
    let (host, tail) = if let Some((_, rest)) = s.split_once("://") {
        let rest = rest.rsplit_once('@').map_or(rest, |(_, r)| r);
        rest.split_once('/')?
    } else {
        let (h, p) = s.split_once(':')?;
        (h.rsplit_once('@').map_or(h, |(_, r)| r), p)
    };
    let host = host.to_lowercase();
    let host = host.split(':').next().unwrap_or(&host).to_owned();
    let tail = tail.trim_start_matches('/').to_lowercase();
    (!host.is_empty() && !tail.is_empty()).then_some((host, tail))
}

pub fn sync_fork(folder: &Path, args: &Value) -> Answer {
    let origin = "origin";
    let upstream = "upstream";
    let base =
        |status: &str, reason: Option<&str>, branch: Option<&str>, ahead: u64, behind: u64| {
            let mut r = json!({
                "status": status,
                "originRemote": origin,
                "upstreamRemote": upstream,
                "ahead": ahead,
                "behind": behind,
            });
            if let Some(reason) = reason {
                r["reason"] = json!(reason);
            }
            if let Some(branch) = branch {
                r["branchName"] = json!(branch);
            }
            Ok(r)
        };
    let remotes_out = git(folder, ["remote", "-v"])?;
    let mut urls: HashMap<String, String> = HashMap::new();
    for line in remotes_out.lines() {
        let Some((name, rest)) = line.split_once('\t') else {
            continue;
        };
        let url = rest.split_whitespace().next().unwrap_or_default();
        if rest.contains("(fetch)") || !urls.contains_key(name) {
            urls.insert(name.trim().to_owned(), url.to_owned());
        }
    }
    if !urls.contains_key(origin) {
        return base("blocked", Some("missing-origin"), None, 0, 0);
    }
    if !urls.contains_key(upstream) {
        return base("blocked", Some("missing-upstream"), None, 0, 0);
    }
    if let Some(expected) = args["expectedUpstream"].as_object() {
        let owner = expected
            .get("owner")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let repo = expected
            .get("repo")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if owner.is_empty() || repo.is_empty() {
            return Err("Invalid expected upstream.".into());
        }
        let want_tail = format!("{owner}/{repo}").to_lowercase();
        let want_host = expected
            .get("host")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("github.com")
            .to_lowercase();
        let up_key = urls.get(upstream).and_then(|u| normalize_remote_key(u));
        let orig_key = urls.get(origin).and_then(|u| normalize_remote_key(u));
        let matches = up_key.is_some_and(|(h, t)| {
            t == want_tail && (h == want_host || orig_key.as_ref().is_some_and(|(oh, _)| *oh == h))
        });
        if !matches {
            return base("blocked", Some("upstream-mismatch"), None, 0, 0);
        }
    }

    let Some(branch) = resolve_remote_default_branch(folder, upstream) else {
        return base(
            "blocked",
            Some("missing-upstream-default-branch"),
            None,
            0,
            0,
        );
    };
    git(
        folder,
        ["check-ref-format", &format!("refs/heads/{branch}")],
    )?;

    let fetch_one = |remote: &str| {
        let spec = format!("+refs/heads/{branch}:refs/remotes/{remote}/{branch}");
        git(
            folder,
            ["fetch", "--no-tags", "--prune", "--", remote, &spec],
        )
        .is_ok()
    };
    if !fetch_one(upstream) {
        return base(
            "blocked",
            Some("missing-upstream-default-branch"),
            Some(&branch),
            0,
            0,
        );
    }
    if !fetch_one(origin) {
        return base(
            "blocked",
            Some("missing-origin-branch"),
            Some(&branch),
            0,
            0,
        );
    }
    let resolve = |r: &str| {
        git(
            folder,
            [
                "rev-parse",
                "--verify",
                &format!("refs/remotes/{r}/{branch}^{{commit}}"),
            ],
        )
        .ok()
    };
    let Some(up_oid) = resolve(upstream) else {
        return base(
            "blocked",
            Some("missing-upstream-default-branch"),
            Some(&branch),
            0,
            0,
        );
    };
    let Some(orig_oid) = resolve(origin) else {
        return base(
            "blocked",
            Some("missing-origin-branch"),
            Some(&branch),
            0,
            0,
        );
    };
    let (ahead, behind) = if orig_oid == up_oid {
        (0, 0)
    } else {
        let range = format!("{orig_oid}...{up_oid}");
        let out = git(folder, ["rev-list", "--left-right", "--count", &range])?;
        let mut nums = out
            .split_whitespace()
            .map(|n| n.parse::<u64>().unwrap_or(0));
        (nums.next().unwrap_or(0), nums.next().unwrap_or(0))
    };
    if ahead > 0 {
        return base("blocked", Some("diverged"), Some(&branch), ahead, behind);
    }
    if behind == 0 {
        return base("up-to-date", None, Some(&branch), 0, 0);
    }
    git(
        folder,
        [
            "push",
            "--",
            origin,
            &format!("{up_oid}:refs/heads/{branch}"),
        ],
    )?;
    let _ = fetch_one(origin);
    base("synced", None, Some(&branch), ahead, behind)
}

fn resolve_remote_default_branch(folder: &Path, remote: &str) -> Option<String> {
    if let Ok(out) = git(folder, ["ls-remote", "--symref", "--", remote, "HEAD"]) {
        for line in out.lines() {
            if let Some(rest) = line.trim().strip_prefix("ref:") {
                if let Some(branch) = rest.trim().strip_prefix("refs/heads/") {
                    if let Some(name) = branch.split_whitespace().next() {
                        return Some(name.to_owned());
                    }
                }
            }
        }
    }
    ["main", "master"].into_iter().find_map(|b| {
        git(
            folder,
            [
                "rev-parse",
                "--verify",
                &format!("refs/remotes/{remote}/{b}^{{commit}}"),
            ],
        )
        .ok()
        .map(|_| b.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syncs_fork_fast_forward_and_blocks_diverged() {
        let base = std::env::temp_dir().join(format!(
            "gugugaga-test-fork-{}",
            super::super::super::new_id()
        ));
        let up = base.join("upstream.git");
        let orig = base.join("origin.git");
        let work = base.join("work");
        std::fs::create_dir_all(&base).unwrap();
        git(
            &base,
            ["init", "--bare", "-q", "-b", "main", &up.to_string_lossy()],
        )
        .unwrap();
        git(
            &base,
            [
                "clone",
                "-q",
                &up.to_string_lossy(),
                &work.to_string_lossy(),
            ],
        )
        .unwrap();
        git(&work, ["config", "user.name", "t"]).unwrap();
        git(&work, ["config", "user.email", "t@t"]).unwrap();
        std::fs::write(work.join("a.txt"), "1\n").unwrap();
        git(&work, ["add", "."]).unwrap();
        git(&work, ["commit", "-q", "-m", "init"]).unwrap();
        git(&work, ["push", "-q", "origin", "main"]).unwrap();
        git(
            &base,
            [
                "clone",
                "--bare",
                "-q",
                &up.to_string_lossy(),
                &orig.to_string_lossy(),
            ],
        )
        .unwrap();
        git(&work, ["remote", "rename", "origin", "upstream"]).unwrap();
        git(&work, ["remote", "add", "origin", &orig.to_string_lossy()]).unwrap();

        assert_eq!(
            sync_fork(&work, &json!({})).unwrap()["status"],
            "up-to-date"
        );
        std::fs::write(work.join("a.txt"), "2\n").unwrap();
        git(&work, ["commit", "-q", "-am", "upstream advance"]).unwrap();
        git(&work, ["push", "-q", "upstream", "main"]).unwrap();
        let synced = sync_fork(&work, &json!({})).unwrap();
        assert_eq!(synced["status"], "synced");
        assert_eq!(synced["behind"], 1);

        // Diverged origin -> must be blocked and never force-pushed.
        std::fs::write(work.join("a.txt"), "3-origin\n").unwrap();
        git(&work, ["commit", "-q", "-am", "origin-only"]).unwrap();
        git(&work, ["push", "-q", "origin", "main"]).unwrap();
        let blocked = sync_fork(&work, &json!({})).unwrap();
        assert_eq!(blocked["status"], "blocked");
        assert_eq!(blocked["reason"], "diverged");
        assert_eq!(blocked["ahead"], 1);
        let _ = std::fs::remove_dir_all(&base);
    }
}
