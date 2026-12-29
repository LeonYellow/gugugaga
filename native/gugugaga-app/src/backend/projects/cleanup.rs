//! Safe workspace cleanup: scanning, rule evaluation, preview, execution, run reports, and history disk usage.
//!
//! Safety invariant: an automated or rules-driven run removes ONLY what rules explicitly allow,
//! re-verifies Git cleanliness right before deletion, and NEVER removes uncommitted, unpushed,
//! pinned, active, running-terminal, live-agent, or unsaved-editor workspaces.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::super::runtime::Stream;
use super::super::{new_id, now, preferences, Backend, Call, Document, Reply};
pub use super::cleanup_eval::{
    evaluate_candidate, normalize_rules, read_git_cleanup_evidence, resolve_policy,
};
use super::cleanup_eval::{has_enabled_rule, DAY_MS};
use super::root;
use super::worktrees::{checkouts, remove_workspace};
use crate::host::lock;

const CLASSIFIER_VERSION: u64 = 2;
const ARCHIVED_IDLE_MS: u64 = 7 * DAY_MS;
const INACTIVE_IDLE_MS: u64 = 30 * DAY_MS;
const RUN_HISTORY_LIMIT: usize = 20;
const RUN_ROW_LIMIT: usize = 200;

pub struct CleanupState {
    runs: Document,
    cached_scan: Document,
    running: AtomicBool,
    active_scans: Mutex<HashMap<String, Arc<AtomicBool>>>,
    unsaved_editors: Mutex<HashMap<String, Vec<String>>>,
    old_chat_previews: Mutex<HashMap<String, Vec<PathBuf>>>,
}

impl CleanupState {
    pub fn open(state: &Path) -> Self {
        Self {
            runs: Document::open(state, "workspace-cleanup-runs", || json!([])),
            cached_scan: Document::open(state, "workspace-cleanup-scan", || Value::Null),
            running: AtomicBool::new(false),
            active_scans: Mutex::default(),
            unsaved_editors: Mutex::default(),
            old_chat_previews: Mutex::default(),
        }
    }

    pub fn flush(&self) {
        self.runs.flush();
        self.cached_scan.flush();
    }

    pub fn cached_scan_value(&self) -> Value {
        self.cached_scan.read().clone()
    }
}

// ---- Scanning workspaces ----

fn unsaved_worktrees(backend: &Backend) -> HashSet<String> {
    lock(&backend.projects.cleanup.unsaved_editors)
        .values()
        .flatten()
        .cloned()
        .collect()
}

fn fingerprint(branch: &str, head: &str, clean: Option<bool>, last_activity: u64) -> String {
    let bucket = last_activity / DAY_MS;
    let state = match clean {
        None => "unknown",
        Some(true) => "clean",
        Some(false) => "dirty",
    };
    format!("{CLASSIFIER_VERSION}|{branch}|{head}|{state}|{bucket}")
}

#[allow(clippy::too_many_arguments)]
fn inspect_workspace_candidate(
    backend: &Backend,
    repo: &Value,
    ws: &Value,
    locked_by_git: bool,
    prunable: bool,
    scanned_at: u64,
    unsaved: &HashSet<String>,
    active_wt: Option<&str>,
) -> Value {
    let wt_id = ws["id"].as_str().unwrap_or_default();
    let repo_id = repo["id"].as_str().unwrap_or_default();
    let repo_name = repo["displayName"].as_str().unwrap_or_default();
    let display_name = ws["displayName"].as_str().unwrap_or_default();
    let branch = ws["branch"].as_str().unwrap_or_default();
    let head = ws["head"].as_str().unwrap_or_default();
    let path_str = ws["path"].as_str().unwrap_or_default();
    let last_activity = ws["lastActivityAt"]
        .as_u64()
        .max(ws["createdAt"].as_u64())
        .unwrap_or(0);

    let mut blockers: Vec<&str> = Vec::new();
    let mut reasons: Vec<&str> = Vec::new();
    if ws["isMainWorktree"] == true {
        blockers.push("main-worktree");
    }
    if repo["kind"] == "folder" {
        blockers.push("folder-repo");
    }
    if locked_by_git {
        blockers.push("locked-by-git");
    }
    if ws["isPinned"] == true {
        blockers.push("pinned");
    }
    if active_wt == Some(wt_id) {
        blockers.push("active-workspace");
    }
    if unsaved.contains(wt_id) {
        blockers.push("dirty-editor-buffer");
    }
    if backend.agents.all().iter().any(|a| {
        a["worktreeId"] == wt_id
            && matches!(
                a["state"].as_str(),
                Some("working" | "waiting" | "starting")
            )
    }) {
        blockers.push("live-agent");
    }
    let term_count = backend
        .layout
        .bound()
        .into_iter()
        .filter(|(p, id)| {
            if p.workspace != wt_id {
                return false;
            }
            if backend.terminals.runs_something(backend, id)
                && !blockers.contains(&"running-terminal")
            {
                blockers.push("running-terminal");
            }
            true
        })
        .count();

    if ws["isArchived"] == true && scanned_at.saturating_sub(last_activity) >= ARCHIVED_IDLE_MS {
        reasons.push("archived");
    }
    if scanned_at.saturating_sub(last_activity) >= INACTIVE_IDLE_MS {
        reasons.push("inactive");
    }

    let git_obj = if ws["isMainWorktree"] == true || repo["kind"] == "folder" {
        json!({ "clean": null, "upstreamAhead": null, "upstreamBehind": null, "checkedAt": null })
    } else {
        read_git_cleanup_evidence(repo, ws, prunable, &mut blockers, &mut reasons)
    };

    let clean_opt = git_obj["clean"].as_bool();
    let fp = fingerprint(branch, head, clean_opt, last_activity);
    let dismissals = backend.preferences.ui()["workspaceCleanup"]["dismissals"].clone();
    if dismissals.as_object().is_some_and(|m| {
        m.values()
            .any(|d| d["worktreeId"] == wt_id && d["fingerprint"] == fp.as_str())
    }) {
        blockers.push("dismissed");
    }

    json!({
        "worktreeId": wt_id,
        "repoId": repo_id,
        "repoName": repo_name,
        "connectionId": repo["connectionId"],
        "executionHostId": super::host(repo),
        "displayName": display_name,
        "branch": branch,
        "path": path_str,
        "reasons": reasons,
        "blockers": blockers,
        "lastActivityAt": last_activity,
        "createdAt": ws["createdAt"],
        "localContext": {
            "terminalTabCount": term_count,
            "cleanEditorTabCount": 0,
            "browserTabCount": 0,
            "diffCommentCount": ws["diffComments"].as_array().map_or(0, Vec::len),
            "newestDiffCommentAt": Value::Null,
        },
        "git": git_obj,
        "fingerprint": fp,
    })
}

pub fn scan(
    backend: &Backend,
    args: &Value,
    cancel: Option<&AtomicBool>,
    mut on_progress: impl FnMut(&Value),
) -> Value {
    let scanned_at = now();
    let scan_id = args["scanId"].as_str().unwrap_or_default().to_owned();
    let target_ids: Option<HashSet<String>> = if let Some(one) = args["worktreeId"].as_str() {
        Some([one.to_owned()].into_iter().collect())
    } else {
        args["worktreeIds"].as_array().map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
    };
    let include_all = args["includeAllWorkspaces"] == true || target_ids.is_some();
    let unsaved = unsaved_worktrees(backend);
    let active_wt = backend.preferences.ui()["lastActiveWorktreeId"]
        .as_str()
        .map(str::to_owned);

    let mut items: Vec<(Value, Value, bool, bool)> = Vec::new();
    let mut errors: Vec<Value> = Vec::new();
    // Nobody looks at projects on other machines, which whoever asked has to know.
    let mut left_out: Vec<Value> = Vec::new();
    for repo in backend.projects.repos() {
        if repo["connectionId"].is_string() {
            left_out.push(repo["displayName"].clone());
            continue;
        }
        let locked_map: HashMap<String, (bool, bool)> = if repo["kind"] == "folder" {
            HashMap::new()
        } else {
            checkouts(&root(&repo))
                .unwrap_or_default()
                .into_iter()
                .map(|c| (c.path, (c.locked, c.prunable)))
                .collect()
        };
        match backend.projects.workspaces(&repo) {
            Ok(wss) => {
                for ws in wss {
                    let wid = ws["id"].as_str().unwrap_or_default();
                    if let Some(targets) = &target_ids {
                        if !targets.contains(wid) {
                            continue;
                        }
                    }
                    let (locked, prunable) = locked_map
                        .get(ws["path"].as_str().unwrap_or_default())
                        .copied()
                        .unwrap_or((false, false));
                    items.push((repo.clone(), ws, locked, prunable));
                }
            }
            Err(err) => {
                errors.push(json!({
                    "repoId": repo["id"],
                    "repoName": repo["displayName"],
                    "message": err,
                    "executionHostId": "local",
                }));
            }
        }
    }

    let total = items.len();
    let mut candidates = Vec::new();
    for (idx, (repo, ws, locked, prunable)) in items.into_iter().enumerate() {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            break;
        }
        let cand = inspect_workspace_candidate(
            backend,
            &repo,
            &ws,
            locked,
            prunable,
            scanned_at,
            &unsaved,
            active_wt.as_deref(),
        );
        let has_reason = !cand["reasons"].as_array().is_none_or(Vec::is_empty);
        if include_all || has_reason {
            candidates.push(cand);
        }
        if !scan_id.is_empty() {
            on_progress(&json!({
                "scanId": scan_id,
                "scannedAt": scanned_at,
                "scannedWorktreeCount": idx + 1,
                "totalWorktreeCount": total,
                "candidates": candidates,
                "errors": errors,
                "candidateMode": "snapshot",
            }));
        }
    }
    let result = json!({
        "scannedAt": scanned_at, "candidates": candidates, "errors": errors, "leftOut": left_out,
    });
    if target_ids.is_none() {
        backend
            .projects
            .cleanup
            .cached_scan
            .change(|c| *c = result.clone());
    }
    result
}

// ---- Preview, RunNow, ApplyRules, Report ----

pub fn preview(backend: &Backend, params: &Value) -> Value {
    let evaluated_at = now();
    let global_rules = if params["rules"].is_object() {
        normalize_rules(&params["rules"])
    } else {
        normalize_rules(&backend.preferences.setting("workspaceCleanupPolicy"))
    };
    let repo_override = params["repoOverride"].as_object();
    let override_repo_id = repo_override
        .and_then(|o| o.get("repoId"))
        .and_then(Value::as_str);
    let override_policy = repo_override.and_then(|o| o.get("policy"));

    let scanned = scan(
        backend,
        &json!({ "includeAllWorkspaces": true }),
        None,
        |_| {},
    );
    let mut rows = Vec::new();
    for cand in scanned["candidates"].as_array().into_iter().flatten() {
        let rid = cand["repoId"].as_str().unwrap_or_default();
        if let Some(target_rid) = override_repo_id {
            if rid != target_rid {
                continue;
            }
        }
        let repo_pol = if override_repo_id == Some(rid) {
            override_policy.filter(|p| !p.is_null()).cloned()
        } else {
            backend.projects.repo(rid).ok().and_then(|r| {
                let p = &r["workspaceCleanupPolicy"];
                p.is_object().then(|| p.clone())
            })
        };
        let (source, rules) = resolve_policy(&global_rules, repo_pol.as_ref());
        let eval = evaluate_candidate(cand, source, &rules, evaluated_at);
        let mut row = json!({
            "worktreeId": cand["worktreeId"],
            "executionHostId": cand["executionHostId"],
            "repoId": cand["repoId"],
            "repoName": cand["repoName"],
            "displayName": cand["displayName"],
            "branch": cand["branch"],
            "path": cand["path"],
            "evaluation": eval,
        });
        if cand["git"]["atRiskLocalFiles"]["count"]
            .as_u64()
            .unwrap_or(0)
            > 0
        {
            row["ignoredFiles"] = cand["git"]["atRiskLocalFiles"].clone();
        }
        rows.push(row);
    }
    json!({ "evaluatedAt": evaluated_at, "rows": rows })
}

/// `known` says what the user was told of files that are only in a workspace, by its id. Anything else
/// there keeps it.
pub fn run_now(
    backend: &Backend,
    trigger: &str,
    only_ids: Option<&HashSet<String>>,
    known: &Value,
) -> Value {
    let cleanup = &backend.projects.cleanup;
    if cleanup.running.swap(true, Ordering::SeqCst) {
        return json!({
            "id": new_id(),
            "trigger": trigger,
            "startedAt": now(),
            "finishedAt": now(),
            "counts": { "removed": 0, "archived": 0, "kept": 0, "failed": 0 },
            "freedBytes": 0,
            "rows": [],
            "error": "A cleanup run is already in progress.",
        });
    }
    let started_at = now();
    let global_rules = normalize_rules(&backend.preferences.setting("workspaceCleanupPolicy"));
    let previewed = preview(backend, &json!({ "rules": global_rules }));
    let mut rows = Vec::new();
    let (mut removed, mut archived, mut kept, mut failed) = (0_u64, 0_u64, 0_u64, 0_u64);
    let mut freed_bytes = 0_u64;
    let mut scripts_not_run = 0_u64;

    for prow in previewed["rows"].as_array().into_iter().flatten() {
        let wid = prow["worktreeId"].as_str().unwrap_or_default();
        if let Some(only) = only_ids {
            if !only.contains(wid) {
                continue;
            }
        }
        let eval = &prow["evaluation"];
        let mut row = json!({
            "worktreeId": prow["worktreeId"],
            "executionHostId": prow["executionHostId"],
            "repoId": prow["repoId"],
            "repoName": prow["repoName"],
            "displayName": prow["displayName"],
            "branch": prow["branch"],
            "path": prow["path"],
        });
        if eval["action"] == "keep" {
            let cause = eval["cause"].as_str().unwrap_or("no-rule-matched");
            if matches!(cause, "not-removable" | "project-off" | "rules-off") {
                continue;
            }
            kept += 1;
            row["outcome"] = json!("kept");
            row["keepCause"] = json!(cause);
            if !eval["reason"].is_null() {
                row["reason"] = eval["reason"].clone();
            }
            if !eval["waiting"].is_null() {
                row["waiting"] = eval["waiting"].clone();
            }
            rows.push(row);
            continue;
        }
        // Mandatory re-check right before removal so fresh edits/commits are NEVER lost.
        let recheck = scan(backend, &json!({ "worktreeId": wid }), None, |_| {});
        let Some(fresh_cand) = recheck["candidates"].as_array().and_then(|a| a.first()) else {
            kept += 1;
            row["outcome"] = json!("kept");
            row["keepCause"] = json!("git-unknown");
            row["keptOnRecheck"] = json!(true);
            rows.push(row);
            continue;
        };
        let rid = prow["repoId"].as_str().unwrap_or_default();
        let repo_pol = backend.projects.repo(rid).ok().and_then(|r| {
            let p = &r["workspaceCleanupPolicy"];
            p.is_object().then(|| p.clone())
        });
        let (source, rules) = resolve_policy(&global_rules, repo_pol.as_ref());
        let mut reeval = evaluate_candidate(fresh_cand, source, &rules, now());
        let alone = &fresh_cand["git"]["atRiskLocalFiles"];
        let is_told = known[wid].is_string() && known[wid] == alone["state"];
        if reeval["action"] == "delete" && alone["count"].as_u64().unwrap_or(0) > 0 && !is_told {
            reeval = json!({ "action": "keep", "cause": "ignored-files" });
        }
        if reeval["action"] != "delete" {
            kept += 1;
            row["outcome"] = json!("kept");
            row["keepCause"] = reeval["cause"].clone();
            row["keptOnRecheck"] = json!(true);
            rows.push(row);
            continue;
        }

        let size =
            super::space::quick_dir_bytes(Path::new(prow["path"].as_str().unwrap_or_default()));
        row["reason"] = reeval["reason"].clone();
        row["sizeBytes"] = json!(size);
        match remove_workspace(
            &backend.projects,
            backend,
            &json!({ "worktreeId": wid, "force": false }),
        ) {
            Ok(res) => {
                removed += 1;
                freed_bytes += size;
                scripts_not_run += u64::from(res["archiveHookSkipped"]["reason"] == "unread");
                row["outcome"] = json!("removed");
                if let Some(b) = res["preservedBranch"]["branchName"].as_str() {
                    row["branchKept"] = json!(b);
                }
            }
            Err(err) => {
                failed += 1;
                row["outcome"] = json!("failed");
                row["error"] = json!(err);
            }
        }
        rows.push(row);
    }

    rows.truncate(RUN_ROW_LIMIT);
    let run = json!({
        "id": new_id(),
        "trigger": trigger,
        "startedAt": started_at,
        "finishedAt": now(),
        "counts": { "removed": removed, "archived": archived, "kept": kept, "failed": failed },
        "freedBytes": freed_bytes,
        "scriptsNotRun": scripts_not_run,
        "rows": rows,
    });
    let _ = &mut archived;
    cleanup.runs.change(|all| {
        if !all.is_array() {
            *all = json!([]);
        }
        if let Some(arr) = all.as_array_mut() {
            arr.insert(0, run.clone());
            arr.truncate(RUN_HISTORY_LIMIT);
        }
    });
    cleanup.running.store(false, Ordering::SeqCst);
    let mut summary = run.clone();
    if let Some(obj) = summary.as_object_mut() {
        obj.remove("rows");
    }
    backend.emit_all("workspaceCleanup:runFinished", &json!([summary]));
    run
}

pub fn apply_rules(backend: &Backend, params: &Value) -> Value {
    let incoming = normalize_rules(&params["rules"]);
    preferences::change_settings(
        backend,
        &json!({ "workspaceCleanupPolicy": incoming }),
        None,
    );
    let ids: HashSet<String> = params["worktreeIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    if ids.is_empty() {
        return json!({ "status": "done", "deleted": 0, "freedBytes": 0, "kept": 0 });
    }
    let run = run_now(backend, "settings", Some(&ids), &params["knownLocalFiles"]);
    let mut out = json!({
        "status": "done",
        "deleted": run["counts"]["removed"].as_u64().unwrap_or(0),
        "freedBytes": run["freedBytes"].as_u64().unwrap_or(0),
        "kept": run["counts"]["kept"].as_u64().unwrap_or(0),
        "scriptsNotRun": run["scriptsNotRun"],
    });
    if let Some(err) = run["error"].as_str() {
        out["error"] = json!(err);
    }
    out
}

pub fn report(backend: &Backend) -> Value {
    let cleanup = &backend.projects.cleanup;
    let runs = cleanup.runs.read().as_array().cloned().unwrap_or_default();
    let rules = normalize_rules(&backend.preferences.setting("workspaceCleanupPolicy"));
    let next_run_at = has_enabled_rule(&rules).then(|| now() + 3_600_000);
    json!({
        "runs": runs,
        "running": cleanup.running.load(Ordering::Relaxed),
        "nextRunAt": next_run_at,
    })
}

pub fn report_unsaved_editors(backend: &Backend, reporter_id: &str, ids: &[String]) -> Value {
    let mut map = lock(&backend.projects.cleanup.unsaved_editors);
    if ids.is_empty() {
        map.remove(reporter_id);
    } else {
        map.insert(reporter_id.to_owned(), ids.to_vec());
    }
    json!({ "recorded": true })
}

pub fn chat_history_disk_usage(backend: &Backend) -> Value {
    let dir = backend.data.join("state/chats");
    let bytes = if dir.is_dir() {
        super::space::quick_dir_bytes(&dir)
    } else {
        0
    };
    json!({ "bytes": bytes })
}

pub fn codex_history_disk_usage(backend: &Backend) -> Value {
    let dir = backend.home.join(".codex/sessions");
    let (bytes, rollouts) = if dir.is_dir() {
        count_dir_files(&dir)
    } else {
        (0, 0)
    };
    json!({ "bytes": bytes, "rollouts": rollouts, "complete": true })
}

fn count_dir_files(dir: &Path) -> (u64, u64) {
    let (mut bytes, mut count) = (0_u64, 0_u64);
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for entry in rd.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                bytes += meta.len();
                count += 1;
            }
        }
    }
    (bytes, count)
}

pub fn preview_old_chats(backend: &Backend) -> Value {
    let preview_id = new_id();
    lock(&backend.projects.cleanup.old_chat_previews).insert(preview_id.clone(), Vec::new());
    json!({ "previewId": preview_id, "count": 0, "bytes": 0 })
}

pub fn delete_old_chats(backend: &Backend, preview_id: &str) -> Value {
    lock(&backend.projects.cleanup.old_chat_previews).remove(preview_id);
    json!({ "deleted": 0, "failed": 0, "freedBytes": 0 })
}

pub fn subscribe_scan_stream(backend: &Backend, stream: &Stream) -> Result<(), String> {
    let own = backend.clone();
    let stream = stream.clone();
    std::thread::spawn(move || {
        let mut args = stream.params.clone();
        if args["scanId"].is_null() {
            args["scanId"] = json!(new_id());
        }
        let result = scan(&own, &args, None, |progress| {
            own.runtime.send(
                &own,
                &stream,
                &json!({ "kind": "progress", "progress": progress }),
            );
        });
        own.runtime.send(
            &own,
            &stream,
            &json!({ "kind": "result", "result": result }),
        );
    });
    Ok(())
}

// ---- IPC handlers ----

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let args = call.arg(0).clone();
    let own = backend.clone();
    match call.channel.as_str() {
        "workspaceCleanup:scan" => Reply::later(move || {
            let scan_id = args["scanId"].as_str().unwrap_or_default().to_owned();
            let cancel = Arc::new(AtomicBool::new(false));
            if !scan_id.is_empty() {
                lock(&own.projects.cleanup.active_scans)
                    .insert(scan_id.clone(), Arc::clone(&cancel));
            }
            let res = scan(&own, &args, Some(&cancel), |progress| {
                own.emit_all("workspaceCleanup:scanProgress", &json!([progress]));
            });
            if !scan_id.is_empty() {
                lock(&own.projects.cleanup.active_scans).remove(&scan_id);
            }
            Ok(res)
        }),
        "workspaceCleanup:cancelScan" => {
            let scan_id = args
                .as_str()
                .or_else(|| args["scanId"].as_str())
                .unwrap_or_default();
            let cancelled = lock(&backend.projects.cleanup.active_scans)
                .get(scan_id)
                .map(|c| {
                    c.store(true, Ordering::SeqCst);
                    true
                })
                .unwrap_or(false);
            Reply::ok(json!(cancelled))
        }
        "workspaceCleanup:getCachedScan" => {
            Reply::ok(backend.projects.cleanup.cached_scan.read().clone())
        }
        "workspaceCleanup:dismiss" => {
            let mut ui = backend.preferences.ui();
            if !ui["workspaceCleanup"]["dismissals"].is_object() {
                ui["workspaceCleanup"] = json!({ "dismissals": {} });
            }
            if let Some(map) = ui["workspaceCleanup"]["dismissals"].as_object_mut() {
                for key in args["restoredDismissalKeys"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    map.remove(key);
                }
                for wid in args["removedWorktreeIds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    map.retain(|_, v| v["worktreeId"] != wid);
                }
                for d in args["dismissals"].as_array().into_iter().flatten() {
                    if let Some(wid) = d["worktreeId"].as_str() {
                        let key = format!(
                            "{}::{wid}",
                            d["executionHostId"].as_str().unwrap_or("local")
                        );
                        map.insert(key, d.clone());
                    }
                }
            }
            backend
                .preferences
                .change_ui(&json!({ "workspaceCleanup": ui["workspaceCleanup"] }));
            Reply::done()
        }
        "workspaceCleanup:clearDismissals" => {
            backend
                .preferences
                .change_ui(&json!({ "workspaceCleanup": { "dismissals": {} } }));
            Reply::done()
        }
        "workspaceCleanup:beginRemovalSnapshotPruneBatch"
        | "workspaceCleanup:finishRemovalSnapshotPruneBatch" => Reply::done(),
        "workspaceCleanup:recordRemovalSnapshotPrune" => {
            let wid = args["worktreeId"].as_str().unwrap_or_default();
            backend.projects.cleanup.cached_scan.change(|cached| {
                if let Some(arr) = cached["candidates"].as_array_mut() {
                    arr.retain(|c| c["worktreeId"] != wid);
                }
            });
            Reply::done()
        }
        _ => None,
    }
}
