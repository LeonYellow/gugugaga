//! Pure workspace cleanup policy, candidate evaluation, and Git evidence inspection.
//!
//! Safety invariant: every rule evaluation fails closed on missing or unreadable Git state
//! and protects uncommitted, unpushed, pinned, active, running-terminal, live-agent, and
//! unsaved-editor workspaces.

use serde_json::{json, Value};
use std::path::Path;

use super::super::now;
use super::super::programs::{git, git_read};
use super::losses::{nested, only_here};
use super::{default_base, root};

pub(crate) const DAY_MS: u64 = 24 * 60 * 60 * 1000;
const RULE_GRACE_MS: u64 = 60 * 60 * 1000;

pub fn default_rules() -> Value {
    json!({
        "botWorkspaces": { "enabled": true },
        "merged": { "enabled": false },
        "unchanged": { "enabled": false, "afterDays": 1 },
        "inactive": { "enabled": false, "afterDays": 30, "action": "delete" },
        "automationRuns": { "enabled": false },
        "orchestrationWorkers": { "enabled": false },
        "keepWhen": "uncommitted",
    })
}

pub fn normalize_rules(raw: &Value) -> Value {
    let mut rules = default_rules();
    if let Some(obj) = raw.as_object() {
        for key in [
            "botWorkspaces",
            "merged",
            "automationRuns",
            "orchestrationWorkers",
        ] {
            if let Some(en) = obj.get(key).and_then(|v| v["enabled"].as_bool()) {
                rules[key]["enabled"] = json!(en);
            }
        }
        if let Some(u) = obj.get("unchanged") {
            if let Some(en) = u["enabled"].as_bool() {
                rules["unchanged"]["enabled"] = json!(en);
            }
            if let Some(days) = u["afterDays"].as_u64() {
                rules["unchanged"]["afterDays"] = json!(days.clamp(1, 3650));
            }
        }
        if let Some(i) = obj.get("inactive") {
            if let Some(en) = i["enabled"].as_bool() {
                rules["inactive"]["enabled"] = json!(en);
            }
            if let Some(days) = i["afterDays"].as_u64() {
                rules["inactive"]["afterDays"] = json!(days.clamp(1, 3650));
            }
            if matches!(i["action"].as_str(), Some("delete" | "archive")) {
                rules["inactive"]["action"] = i["action"].clone();
            }
        }
        if matches!(
            obj.get("keepWhen").and_then(Value::as_str),
            Some("uncommitted" | "any-local-files")
        ) {
            rules["keepWhen"] = obj["keepWhen"].clone();
        }
    }
    rules
}

pub(crate) fn has_enabled_rule(rules: &Value) -> bool {
    [
        "botWorkspaces",
        "merged",
        "unchanged",
        "inactive",
        "automationRuns",
        "orchestrationWorkers",
    ]
    .iter()
    .any(|k| rules[k]["enabled"] == true)
}

pub fn resolve_policy(global_rules: &Value, repo_policy: Option<&Value>) -> (&'static str, Value) {
    if let Some(p) = repo_policy.filter(|v| v.is_object()) {
        match p["mode"].as_str() {
            Some("off") => return ("project-off", normalize_rules(&json!({}))),
            Some("custom") => return ("project-custom", normalize_rules(&p["rules"])),
            _ => {}
        }
    }
    ("global", normalize_rules(global_rules))
}

/// Pure rule evaluator. Enforces every safety protection before ever returning `action: "delete"`.
pub fn evaluate_candidate(candidate: &Value, source: &str, rules: &Value, now_ms: u64) -> Value {
    let blockers: Vec<&str> = candidate["blockers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let has_blocker = |b: &str| blockers.contains(&b);
    if has_blocker("main-worktree") || has_blocker("folder-repo") {
        return json!({ "action": "keep", "cause": "not-removable" });
    }
    if source == "project-off" {
        return json!({ "action": "keep", "cause": "project-off" });
    }
    if !has_enabled_rule(rules) {
        return json!({ "action": "keep", "cause": "rules-off" });
    }
    if has_blocker("pinned") {
        return json!({ "action": "keep", "cause": "pinned" });
    }

    let reasons: Vec<&str> = candidate["reasons"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let last_activity = candidate["lastActivityAt"].as_u64().unwrap_or(now_ms);
    let elapsed_ms = now_ms.saturating_sub(last_activity);

    let mut matched: Option<&str> = None;
    let mut waiting: Option<(u64, u64)> = None;
    if rules["botWorkspaces"]["enabled"] == true && reasons.contains(&"bot-workspace") {
        matched = Some("bot-workspace");
    } else if rules["merged"]["enabled"] == true && reasons.contains(&"merged") {
        matched = Some("merged");
    } else if rules["automationRuns"]["enabled"] == true && reasons.contains(&"automation-run") {
        matched = Some("automation-run");
    } else if rules["orchestrationWorkers"]["enabled"] == true
        && reasons.contains(&"orchestration-worker")
    {
        matched = Some("orchestration-worker");
    } else {
        if rules["unchanged"]["enabled"] == true && reasons.contains(&"unchanged") {
            let after = rules["unchanged"]["afterDays"].as_u64().unwrap_or(1);
            if elapsed_ms >= after.saturating_mul(DAY_MS) {
                matched = Some("unchanged");
            } else {
                waiting = Some((elapsed_ms / DAY_MS, after));
            }
        }
        if matched.is_none() && rules["inactive"]["enabled"] == true {
            let after = rules["inactive"]["afterDays"].as_u64().unwrap_or(30);
            if elapsed_ms >= after.saturating_mul(DAY_MS) {
                matched = Some("inactive");
            } else {
                let elapsed_days = elapsed_ms / DAY_MS;
                let rem = after.saturating_sub(elapsed_days);
                if waiting.is_none_or(|(we, wa)| rem < wa.saturating_sub(we)) {
                    waiting = Some((elapsed_days, after));
                }
            }
        }
    }

    let Some(reason) = matched else {
        return match waiting {
            Some((e, a)) => json!({
                "action": "keep",
                "cause": "waiting",
                "waiting": { "elapsedDays": e, "afterDays": a },
            }),
            None => json!({ "action": "keep", "cause": "no-rule-matched" }),
        };
    };

    if elapsed_ms < RULE_GRACE_MS {
        return json!({ "action": "keep", "cause": "recently-active", "reason": reason });
    }

    const PROTECTIONS: &[(&str, &str)] = &[
        ("locked-by-git", "locked-by-git"),
        ("nested-workspaces", "nested-workspaces"),
        ("active-workspace", "active-workspace"),
        ("live-agent", "agent-running"),
        ("bot-work-active", "bot-work-active"),
        ("bot-workspace-shared", "bot-workspace-shared"),
        ("bot-storage-unverified", "bot-storage-unverified"),
        ("open-pr", "open-pr"),
        ("running-terminal", "terminal-running"),
        ("terminal-liveness-unknown", "terminal-unknown"),
        ("dirty-editor-buffer", "unsaved-editor-changes"),
        ("dirty-files", "uncommitted-changes"),
        ("unpushed-commits", "unpushed-commits"),
        ("unpushed-submodules", "unpushed-commits"),
        ("ignored-files", "ignored-files"),
        ("unknown-base", "git-unknown"),
        ("git-status-error", "git-unknown"),
        ("ssh-disconnected", "git-unknown"),
        ("wsl-stopped", "git-unknown"),
    ];
    let keep_any_local = rules["keepWhen"] == "any-local-files";
    for &(blocker, cause) in PROTECTIONS {
        if blocker == "ignored-files" && !keep_any_local {
            continue;
        }
        if has_blocker(blocker) {
            return json!({ "action": "keep", "cause": cause, "reason": reason });
        }
    }
    // Fail closed: never delete unless fresh Git proof confirms clean working tree.
    let git_info = &candidate["git"];
    if git_info["checkedAt"].is_null() || git_info["clean"].is_null() {
        return json!({ "action": "keep", "cause": "git-unknown", "reason": reason });
    }
    if git_info["clean"] != true {
        return json!({ "action": "keep", "cause": "uncommitted-changes", "reason": reason });
    }
    if reason == "inactive" && rules["inactive"]["action"] == "archive" {
        return json!({ "action": "keep", "cause": "archive-unavailable", "reason": reason });
    }
    json!({ "action": "delete", "reason": reason })
}

/// Whether a folder is on a disk that is not connected now.
fn is_unplugged(folder: &Path) -> bool {
    let mut parts = folder.components().skip(1);
    let is_disk = parts.next().is_some_and(|it| it.as_os_str() == "Volumes");
    let name = parts.next().filter(|_| is_disk);
    name.is_some_and(|it| !Path::new("/Volumes").join(it).exists())
}

/// Inspects Git cleanliness, merge status, unpushed commits, and ignored files. Fails closed on error.
pub fn read_git_cleanup_evidence(
    repo: &Value,
    ws: &Value,
    prunable: bool,
    blockers: &mut Vec<&'static str>,
    reasons: &mut Vec<&'static str>,
) -> Value {
    let wt_path = Path::new(ws["path"].as_str().unwrap_or_default());
    let repo_root = root(repo);
    let checked_at = now();
    if !wt_path.exists() && is_unplugged(wt_path) {
        // It is all still there, on a disk that is not.
        blockers.push("git-status-error");
        return json!({
            "clean": null, "upstreamAhead": null, "upstreamBehind": null, "checkedAt": null,
            "isAway": true,
        });
    }
    if prunable && !wt_path.exists() {
        return json!({
            "clean": true,
            "upstreamAhead": null,
            "upstreamBehind": null,
            "checkedAt": checked_at,
            "dirtyFileCount": 0,
            "missingCheckout": true,
        });
    }
    let Ok(status_bytes) = git_read(
        wt_path,
        ["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    ) else {
        blockers.push("git-status-error");
        return json!({
            "clean": null,
            "upstreamAhead": null,
            "upstreamBehind": null,
            "checkedAt": null,
        });
    };
    let status_text = String::from_utf8_lossy(&status_bytes);
    let dirty_count = status_text.split('\0').filter(|s| !s.is_empty()).count();
    let clean = dirty_count == 0;
    if !clean {
        blockers.push("dirty-files");
    }

    // What nobody could look through counts as something that would be lost.
    let at_risk = only_here(wt_path);
    if at_risk["count"].as_u64().unwrap_or(0) > 0 || at_risk["complete"] != true {
        blockers.push("ignored-files");
    }
    let submodules = at_risk["submodulesAtRisk"].as_array();
    if submodules.is_some_and(|it| !it.is_empty()) {
        blockers.push("unpushed-submodules");
    }
    let within = nested(wt_path);
    if !within.is_empty() {
        blockers.push("nested-workspaces");
    }

    let (up_ahead, up_behind) = match git(
        wt_path,
        ["rev-list", "--left-right", "--count", "HEAD...@{upstream}"],
    ) {
        Ok(out) => {
            let mut n = out
                .split_whitespace()
                .map(|s| s.parse::<u64>().unwrap_or(0));
            (n.next(), n.next())
        }
        Err(_) => (None, None),
    };

    let branch_short = ws["branch"]
        .as_str()
        .unwrap_or_default()
        .trim_start_matches("refs/heads/");
    let base_ref = ws["baseRef"]
        .as_str()
        .filter(|s| !s.is_empty() && *s != branch_short)
        .or_else(|| {
            repo["worktreeBaseRef"]
                .as_str()
                .filter(|s| !s.is_empty() && *s != branch_short)
        })
        .map(str::to_owned)
        .or_else(|| default_base(&repo_root));
    let merge = base_ref.as_deref().and_then(|b| {
        let base_oid = git(
            &repo_root,
            [
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{b}^{{commit}}"),
            ],
        )
        .ok()?;
        let head_oid = git(
            wt_path,
            ["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
        )
        .ok()?;
        let ahead = git(
            wt_path,
            ["rev-list", "--count", &format!("{base_oid}..{head_oid}")],
        )
        .ok()?
        .parse::<u64>()
        .ok()?;
        let landed = ahead == 0
            || git(
                wt_path,
                ["merge-base", "--is-ancestor", &head_oid, &base_oid],
            )
            .is_ok()
            || git(wt_path, ["cherry", &base_oid, &head_oid])
                .ok()
                .is_some_and(|out| {
                    let lines: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
                    !lines.is_empty() && lines.iter().all(|l| l.starts_with('-'))
                });
        Some(json!({ "headInDefaultBranch": landed, "aheadOfDefault": ahead }))
    });

    let landed = merge
        .as_ref()
        .is_some_and(|m| m["headInDefaultBranch"] == true);
    if let Some(m) = &merge {
        if m["headInDefaultBranch"] == true && m["aheadOfDefault"].as_u64().unwrap_or(0) > 0 {
            reasons.push("merged");
        } else if m["aheadOfDefault"] == 0 {
            reasons.push("unchanged");
        }
    }

    // Safety check: any commit not reachable from base or any remote ref blocks deletion.
    if !landed {
        if up_ahead.is_some_and(|a| a > 0) {
            blockers.push("unpushed-commits");
        } else {
            let unpushed = git(
                wt_path,
                ["rev-list", "--count", "HEAD", "--not", "--remotes"],
            )
            .ok()
            .and_then(|s| s.parse::<u64>().ok());
            match unpushed {
                None => blockers.push("unknown-base"),
                Some(n) if n > 0 => blockers.push("unpushed-commits"),
                Some(_) => {}
            }
        }
    }

    let mut out = json!({
        "clean": clean,
        "upstreamAhead": up_ahead,
        "upstreamBehind": up_behind,
        "checkedAt": checked_at,
        "dirtyFileCount": dirty_count,
        "atRiskLocalFiles": at_risk,
        "nested": within,
    });
    if let Some(m) = merge {
        out["merge"] = m;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::super::new_id;
    use super::*;

    fn clean_merged_candidate(now_ms: u64) -> Value {
        json!({
            "worktreeId": "r1::/tmp/w",
            "reasons": ["merged"],
            "blockers": [],
            "lastActivityAt": now_ms - 5 * DAY_MS,
            "git": { "clean": true, "checkedAt": now_ms },
        })
    }

    #[test]
    fn cleanup_never_deletes_uncommitted_unpushed_pinned_or_unknown_work() {
        let now_ms = 1_750_000_000_000_u64;
        let rules = normalize_rules(&json!({
            "merged": { "enabled": true },
            "inactive": { "enabled": true, "afterDays": 7 },
        }));

        // Clean + merged + old enough -> eligible for delete.
        let ok = evaluate_candidate(&clean_merged_candidate(now_ms), "global", &rules, now_ms);
        assert_eq!(ok["action"], "delete");
        assert_eq!(ok["reason"], "merged");

        // Uncommitted changes -> MUST keep.
        let mut dirty = clean_merged_candidate(now_ms);
        dirty["blockers"] = json!(["dirty-files"]);
        dirty["git"]["clean"] = json!(false);
        let ev = evaluate_candidate(&dirty, "global", &rules, now_ms);
        assert_eq!(
            (ev["action"].as_str(), ev["cause"].as_str()),
            (Some("keep"), Some("uncommitted-changes"))
        );

        // Unpushed commits -> MUST keep.
        let mut unpushed = clean_merged_candidate(now_ms);
        unpushed["blockers"] = json!(["unpushed-commits"]);
        let ev = evaluate_candidate(&unpushed, "global", &rules, now_ms);
        assert_eq!(
            (ev["action"].as_str(), ev["cause"].as_str()),
            (Some("keep"), Some("unpushed-commits"))
        );

        // Unchecked git state -> MUST fail closed and keep.
        let mut unknown = clean_merged_candidate(now_ms);
        unknown["git"] = json!({ "clean": null, "checkedAt": null });
        let ev = evaluate_candidate(&unknown, "global", &rules, now_ms);
        assert_eq!(
            (ev["action"].as_str(), ev["cause"].as_str()),
            (Some("keep"), Some("git-unknown"))
        );

        // Pinned, main-worktree, live-agent, running-terminal, unsaved editor -> MUST keep.
        for (blocker, cause) in [
            ("pinned", "pinned"),
            ("main-worktree", "not-removable"),
            ("live-agent", "agent-running"),
            ("running-terminal", "terminal-running"),
            ("dirty-editor-buffer", "unsaved-editor-changes"),
        ] {
            let mut c = clean_merged_candidate(now_ms);
            c["blockers"] = json!([blocker]);
            let ev = evaluate_candidate(&c, "global", &rules, now_ms);
            assert_eq!(
                (ev["action"].as_str(), ev["cause"].as_str()),
                (Some("keep"), Some(cause))
            );
        }

        // Ignored files protected when keepWhen == "any-local-files".
        let mut ignored = clean_merged_candidate(now_ms);
        ignored["blockers"] = json!(["ignored-files"]);
        assert_eq!(
            evaluate_candidate(&ignored, "global", &rules, now_ms)["action"],
            "delete"
        );
        let strict = normalize_rules(
            &json!({ "merged": { "enabled": true }, "keepWhen": "any-local-files" }),
        );
        assert_eq!(
            evaluate_candidate(&ignored, "global", &strict, now_ms)["cause"],
            "ignored-files"
        );
    }

    #[test]
    fn real_git_evidence_detects_dirty_and_unpushed_commits() {
        let base = std::env::temp_dir().join(format!("gugugaga-test-clean-{}", new_id()));
        let main = base.join("repo");
        let wt = base.join("wt");
        std::fs::create_dir_all(&main).unwrap();
        git(&main, ["init", "-q", "-b", "main"]).unwrap();
        git(&main, ["config", "user.name", "t"]).unwrap();
        git(&main, ["config", "user.email", "t@t"]).unwrap();
        std::fs::write(main.join("a.txt"), "1\n").unwrap();
        git(&main, ["add", "."]).unwrap();
        git(&main, ["commit", "-q", "-m", "init"]).unwrap();
        git(
            &main,
            [
                "worktree",
                "add",
                "-q",
                "-b",
                "feat",
                &wt.to_string_lossy(),
                "main",
            ],
        )
        .unwrap();

        let repo = json!({ "id": "r1", "path": main, "kind": "git" });
        let ws = json!({
            "id": format!("r1::{}", wt.display()),
            "path": wt,
            "branch": "refs/heads/feat",
            "baseRef": "main",
        });

        let (mut b, mut r) = (Vec::new(), Vec::new());
        let ev = read_git_cleanup_evidence(&repo, &ws, false, &mut b, &mut r);
        assert_eq!(ev["clean"], true);
        assert!(b.is_empty());
        assert!(r.contains(&"unchanged"));

        std::fs::write(wt.join("b.txt"), "2\n").unwrap();
        git(&wt, ["add", "."]).unwrap();
        git(&wt, ["commit", "-q", "-m", "local work"]).unwrap();
        let (mut b, mut r) = (Vec::new(), Vec::new());
        let ev = read_git_cleanup_evidence(&repo, &ws, false, &mut b, &mut r);
        assert_eq!(ev["clean"], true);
        assert!(b.contains(&"unpushed-commits"));

        // What a build makes again is no loss, and a file with passwords is.
        std::fs::write(main.join(".git/info/exclude"), "target/\n.env\n").unwrap();
        std::fs::create_dir_all(wt.join("target")).unwrap();
        std::fs::write(wt.join("target/x.o"), "x").unwrap();
        let evidence = |wanted: bool| {
            let (mut b, mut r) = (Vec::new(), Vec::new());
            let ev = read_git_cleanup_evidence(&repo, &ws, false, &mut b, &mut r);
            assert_eq!(b.contains(&"ignored-files"), wanted, "{ev}");
        };
        evidence(false);
        std::fs::write(wt.join(".env"), "KEY=1").unwrap();
        evidence(true);

        std::fs::write(wt.join("b.txt"), "edited\n").unwrap();
        let (mut b, mut r) = (Vec::new(), Vec::new());
        let ev = read_git_cleanup_evidence(&repo, &ws, false, &mut b, &mut r);
        assert_eq!(ev["clean"], false);
        assert!(b.contains(&"dirty-files"));
        let _ = std::fs::remove_dir_all(&base);
    }
}
