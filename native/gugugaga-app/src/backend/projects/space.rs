//! Workspace disk space analysis: measuring checkout sizes, reclaimable bytes, top-level breakdown,
//! cached results, paged reading, and cross-window state relay.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::super::runtime::Stream;
use super::super::{new_id, now, Backend, Call, Document, Reply};
use super::host;
use crate::host::lock;

const MAX_TOP_LEVEL_ITEMS: usize = 30;
const MAX_WALK_ENTRIES: usize = 200_000;
const PAGE_REPOS: usize = 100;
const PAGE_WORKTREES: usize = 150;

pub struct SpaceState {
    cached: Document,
    cancel: Mutex<Option<Arc<AtomicBool>>>,
    paged: Mutex<HashMap<String, Value>>,
}

impl SpaceState {
    pub fn open(state: &Path) -> Self {
        Self {
            cached: Document::open(state, "workspace-space", || Value::Null),
            cancel: Mutex::default(),
            paged: Mutex::default(),
        }
    }

    pub fn flush(&self) {
        self.cached.flush();
    }
}

/// Fast recursive directory size (hardlink-aware) for cleanup reports and disk usage.
pub fn quick_dir_bytes(dir: &Path) -> u64 {
    measure_directory(dir, None).map_or(0, |m| m.size_bytes)
}

struct DirMeasurement {
    size_bytes: u64,
    skipped_entries: u64,
    top_level_items: Vec<Value>,
    omitted_count: u64,
    omitted_bytes: u64,
}

fn measure_directory(
    root: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<DirMeasurement, &'static str> {
    let meta = match std::fs::symlink_metadata(root) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err("missing"),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err("permission-denied")
        }
        Err(_) => return Err("error"),
    };
    if !meta.is_dir() {
        return Err("missing");
    }
    let rd = match std::fs::read_dir(root) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err("permission-denied")
        }
        Err(_) => return Err("error"),
    };

    let mut seen_inodes: HashSet<(u64, u64)> = HashSet::new();
    let mut total_bytes = 0_u64;
    let mut skipped_entries = 0_u64;
    let mut walked = 0_usize;
    let mut top_items: Vec<(u64, Value)> = Vec::new();

    for entry in rd.flatten() {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err("cancelled");
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(m) = std::fs::symlink_metadata(&path) else {
            skipped_entries += 1;
            continue;
        };
        let (kind, bytes) = if m.file_type().is_symlink() {
            ("symlink", m.len())
        } else if m.is_file() {
            ("file", unique_file_bytes(&m, &mut seen_inodes))
        } else if m.is_dir() {
            let (dir_bytes, skip) = walk_subdir(&path, &mut seen_inodes, &mut walked, cancel)?;
            skipped_entries += skip;
            ("directory", dir_bytes)
        } else {
            ("other", 0)
        };
        total_bytes += bytes;
        top_items.push((
            bytes,
            json!({
                "name": name,
                "path": path.to_string_lossy(),
                "kind": kind,
                "sizeBytes": bytes,
            }),
        ));
    }

    top_items.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut omitted_count = 0_u64;
    let mut omitted_bytes = 0_u64;
    if top_items.len() > MAX_TOP_LEVEL_ITEMS {
        for (bytes, _) in top_items.drain(MAX_TOP_LEVEL_ITEMS..) {
            omitted_count += 1;
            omitted_bytes += bytes;
        }
    }
    let top_level_items = top_items.into_iter().map(|(_, v)| v).collect();
    Ok(DirMeasurement {
        size_bytes: total_bytes,
        skipped_entries,
        top_level_items,
        omitted_count,
        omitted_bytes,
    })
}

fn unique_file_bytes(meta: &std::fs::Metadata, seen: &mut HashSet<(u64, u64)>) -> u64 {
    #[cfg(unix)]
    {
        if meta.nlink() > 1 && meta.ino() != 0 && !seen.insert((meta.dev(), meta.ino())) {
            return 0;
        }
        let blocks_bytes = meta.blocks().saturating_mul(512);
        if blocks_bytes > 0 {
            blocks_bytes
        } else {
            meta.len()
        }
    }
    #[cfg(not(unix))]
    {
        let _ = seen;
        meta.len()
    }
}

fn walk_subdir(
    dir: &Path,
    seen: &mut HashSet<(u64, u64)>,
    walked: &mut usize,
    cancel: Option<&AtomicBool>,
) -> Result<(u64, u64), &'static str> {
    let mut bytes = 0_u64;
    let mut skipped = 0_u64;
    let mut stack: Vec<PathBuf> = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err("cancelled");
        }
        let Ok(rd) = std::fs::read_dir(&cur) else {
            skipped += 1;
            continue;
        };
        for entry in rd.flatten() {
            *walked += 1;
            if *walked > MAX_WALK_ENTRIES {
                skipped += 1;
                return Ok((bytes, skipped));
            }
            let path = entry.path();
            let Ok(m) = std::fs::symlink_metadata(&path) else {
                skipped += 1;
                continue;
            };
            if m.file_type().is_symlink() {
                continue;
            }
            if m.is_dir() {
                // Skip pnpm's virtual store clones when counting directory footprint.
                if entry.file_name() == ".pnpm" && cur.join(".modules.yaml").exists() {
                    continue;
                }
                stack.push(path);
            } else if m.is_file() {
                bytes += unique_file_bytes(&m, seen);
            }
        }
    }
    Ok((bytes, skipped))
}

pub fn analyze(backend: &Backend, scan_id: &str, mut on_progress: impl FnMut(&Value)) -> Value {
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut slot = lock(&backend.projects.space.cancel);
        if let Some(prev) = slot.replace(Arc::clone(&cancel)) {
            prev.store(true, Ordering::SeqCst);
        }
    }
    let started_at = now();
    let repos: Vec<Value> = backend
        .projects
        .repos()
        .into_iter()
        .filter(|r| !r["connectionId"].is_string())
        .collect();
    let mut repo_worktrees: Vec<(Value, Vec<Value>, Option<String>)> = Vec::new();
    let mut total_wt = 0_usize;
    for repo in &repos {
        match backend.projects.workspaces(repo) {
            Ok(wss) => {
                total_wt += wss.len();
                repo_worktrees.push((repo.clone(), wss, None));
            }
            Err(err) => {
                repo_worktrees.push((repo.clone(), Vec::new(), Some(err)));
            }
        }
    }

    let mut repo_summaries = Vec::new();
    let mut wt_rows = Vec::new();
    let (mut total_bytes, mut total_reclaimable) = (0_u64, 0_u64);
    let (mut scanned_wt, mut unavailable_wt, mut scanned_repos) = (0_usize, 0_usize, 0_usize);
    let total_repos = repo_worktrees.len();

    for (repo, wss, list_err) in repo_worktrees {
        if cancel.load(Ordering::Relaxed) {
            return json!({ "ok": false, "cancelled": true });
        }
        let repo_id = repo["id"].as_str().unwrap_or_default();
        let repo_name = repo["displayName"].as_str().unwrap_or_default();
        let repo_path = repo["path"].as_str().unwrap_or_default();
        let exec_host = host(&repo);
        let (mut r_total, mut r_reclaim) = (0_u64, 0_u64);
        let (mut r_scanned, mut r_unavail) = (0_usize, 0_usize);

        for ws in &wss {
            if cancel.load(Ordering::Relaxed) {
                return json!({ "ok": false, "cancelled": true });
            }
            let wt_id = ws["id"].as_str().unwrap_or_default();
            let wt_name = ws["displayName"].as_str().unwrap_or_default();
            let wt_path = ws["path"].as_str().unwrap_or_default();
            let is_main = ws["isMainWorktree"] == true;
            let can_delete = !is_main && ws["locked"] != true;
            let scanned_at = now();

            let row = match measure_directory(Path::new(wt_path), Some(&cancel)) {
                Ok(m) => {
                    let reclaim = if can_delete { m.size_bytes } else { 0 };
                    r_total += m.size_bytes;
                    r_reclaim += reclaim;
                    r_scanned += 1;
                    scanned_wt += 1;
                    json!({
                        "worktreeId": wt_id,
                        "repoId": repo_id,
                        "executionHostId": exec_host,
                        "repoDisplayName": repo_name,
                        "repoPath": repo_path,
                        "displayName": wt_name,
                        "path": wt_path,
                        "branch": ws["branch"],
                        "isMainWorktree": is_main,
                        "isRemote": false,
                        "isSparse": ws["isSparse"] == true,
                        "canDelete": can_delete,
                        "lastActivityAt": ws["lastActivityAt"].as_u64().unwrap_or(0),
                        "status": "ok",
                        "error": Value::Null,
                        "scannedAt": scanned_at,
                        "sizeBytes": m.size_bytes,
                        "reclaimableBytes": reclaim,
                        "skippedEntryCount": m.skipped_entries,
                        "topLevelItems": m.top_level_items,
                        "omittedTopLevelItemCount": m.omitted_count,
                        "omittedTopLevelSizeBytes": m.omitted_bytes,
                    })
                }
                Err("cancelled") => return json!({ "ok": false, "cancelled": true }),
                Err(status) => {
                    r_unavail += 1;
                    unavailable_wt += 1;
                    json!({
                        "worktreeId": wt_id,
                        "repoId": repo_id,
                        "executionHostId": exec_host,
                        "repoDisplayName": repo_name,
                        "repoPath": repo_path,
                        "displayName": wt_name,
                        "path": wt_path,
                        "branch": ws["branch"],
                        "isMainWorktree": is_main,
                        "isRemote": false,
                        "isSparse": ws["isSparse"] == true,
                        "canDelete": can_delete,
                        "lastActivityAt": ws["lastActivityAt"].as_u64().unwrap_or(0),
                        "status": status,
                        "error": format!("Could not read workspace directory ({status})."),
                        "scannedAt": scanned_at,
                        "sizeBytes": 0,
                        "reclaimableBytes": 0,
                        "skippedEntryCount": 0,
                        "topLevelItems": [],
                        "omittedTopLevelItemCount": 0,
                        "omittedTopLevelSizeBytes": 0,
                    })
                }
            };
            let measurement = json!({
                "worktreeId": wt_id,
                "executionHostId": exec_host,
                "status": row["status"],
                "sizeBytes": row["sizeBytes"],
            });
            wt_rows.push(row);
            on_progress(&json!({
                "scanId": scan_id,
                "state": "running",
                "startedAt": started_at,
                "updatedAt": now(),
                "totalRepoCount": total_repos,
                "scannedRepoCount": scanned_repos,
                "totalWorktreeCount": total_wt,
                "scannedWorktreeCount": scanned_wt + unavailable_wt,
                "currentRepoDisplayName": repo_name,
                "currentWorktreeDisplayName": wt_name,
                "completedMeasurements": [measurement],
            }));
        }
        scanned_repos += 1;
        total_bytes += r_total;
        total_reclaimable += r_reclaim;
        repo_summaries.push(json!({
            "repoId": repo_id,
            "executionHostId": exec_host,
            "displayName": repo_name,
            "path": repo_path,
            "isRemote": false,
            "worktreeCount": wss.len(),
            "scannedWorktreeCount": r_scanned,
            "unavailableWorktreeCount": r_unavail,
            "totalSizeBytes": r_total,
            "reclaimableBytes": r_reclaim,
            "error": list_err,
        }));
    }

    let analysis = json!({
        "scannedAt": now(),
        "totalSizeBytes": total_bytes,
        "reclaimableBytes": total_reclaimable,
        "worktreeCount": wt_rows.len(),
        "scannedWorktreeCount": scanned_wt,
        "unavailableWorktreeCount": unavailable_wt,
        "repos": repo_summaries,
        "worktrees": wt_rows,
    });
    backend
        .projects
        .space
        .cached
        .change(|c| *c = prune_for_cache(&analysis));
    json!({ "ok": true, "analysis": analysis })
}

fn prune_for_cache(analysis: &Value) -> Value {
    let mut cached = analysis.clone();
    if let Some(wts) = cached["worktrees"].as_array_mut() {
        for wt in wts {
            wt["topLevelItems"] = json!([]);
        }
    }
    cached
}

pub fn cancel(backend: &Backend) -> bool {
    lock(&backend.projects.space.cancel)
        .as_ref()
        .is_some_and(|flag| !flag.swap(true, Ordering::SeqCst))
}

pub fn cached_analysis(backend: &Backend) -> Value {
    backend.projects.space.cached.read().clone()
}

pub fn analysis_page(backend: &Backend, params: &Value) -> Value {
    let repo_off = params["repoOffset"].as_u64().unwrap_or(0) as usize;
    let wt_off = params["worktreeOffset"].as_u64().unwrap_or(0) as usize;
    let (analysis_id, analysis) = match params["analysisId"].as_str() {
        Some(id) => match lock(&backend.projects.space.paged).get(id).cloned() {
            Some(a) => (id.to_owned(), a),
            None => return json!({ "empty": true }),
        },
        None => {
            let cached = cached_analysis(backend);
            if !cached.is_object() {
                return json!({ "empty": true });
            }
            let id = new_id();
            lock(&backend.projects.space.paged).insert(id.clone(), cached.clone());
            (id, cached)
        }
    };
    let repos = analysis["repos"].as_array().cloned().unwrap_or_default();
    let wts = analysis["worktrees"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let repo_slice: Vec<Value> = repos
        .iter()
        .skip(repo_off)
        .take(PAGE_REPOS)
        .cloned()
        .collect();
    let wt_slice: Vec<Value> = wts
        .iter()
        .skip(wt_off)
        .take(PAGE_WORKTREES)
        .cloned()
        .collect();
    let next_repo = repo_off + repo_slice.len();
    let next_wt = wt_off + wt_slice.len();
    let done = next_repo >= repos.len() && next_wt >= wts.len();
    if done {
        lock(&backend.projects.space.paged).remove(&analysis_id);
    }
    json!({
        "empty": false,
        "page": {
            "analysisId": analysis_id,
            "header": {
                "scannedAt": analysis["scannedAt"],
                "totalSizeBytes": analysis["totalSizeBytes"],
                "reclaimableBytes": analysis["reclaimableBytes"],
                "worktreeCount": analysis["worktreeCount"],
                "scannedWorktreeCount": analysis["scannedWorktreeCount"],
                "unavailableWorktreeCount": analysis["unavailableWorktreeCount"],
                "repoCount": repos.len(),
            },
            "repos": repo_slice,
            "worktrees": wt_slice,
            "nextRepoOffset": next_repo,
            "nextWorktreeOffset": next_wt,
            "done": done,
        },
    })
}

pub fn subscribe_analyze_stream(backend: &Backend, stream: &Stream) -> Result<(), String> {
    let own = backend.clone();
    let stream = stream.clone();
    std::thread::spawn(move || {
        let scan_id = stream.params["scanId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map_or_else(new_id, str::to_owned);
        let result = analyze(&own, &scan_id, |progress| {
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
    let own = backend.clone();
    match call.channel.as_str() {
        "workspaceSpace:analyze" => Reply::later(move || {
            let scan_id = new_id();
            Ok(analyze(&own, &scan_id, |progress| {
                own.emit_all("workspaceSpace:progress", &json!([progress]));
            }))
        }),
        "workspaceSpace:getCachedAnalysis" => Reply::ok(cached_analysis(backend)),
        "workspaceSpace:cancel" => Reply::ok(json!(cancel(backend))),
        "workspaceSpace:openWindow" => {
            backend.emit_all("workspaceSpace:windowStateRequested", &json!([]));
            Reply::done()
        }
        "workspaceSpace:publishWindowState" => {
            backend.emit_others(
                call.window,
                "workspaceSpace:windowState",
                &json!([call.arg(0)]),
            );
            Reply::done()
        }
        "workspaceSpace:requestWindowState" => {
            backend.emit_others(
                call.window,
                "workspaceSpace:windowStateRequested",
                &json!([]),
            );
            Reply::done()
        }
        "workspaceSpace:revealWorktree" => {
            backend.emit_all(
                "workspaceSpace:revealWorktree",
                &json!([call.arg(0), call.arg(1), call.arg(2)]),
            );
            Reply::done()
        }
        "workspaceSpace:requestWorktreeRefresh" => {
            backend.emit_all("workspaceSpace:worktreeRefreshRequested", &json!([]));
            Reply::done()
        }
        "workspaceSpace:requestIssueRefresh" => {
            backend.emit_all(
                "workspaceSpace:issueRefreshRequested",
                &json!([call.arg(0), call.arg(1)]),
            );
            Reply::done()
        }
        "workspaceSpace:publishWindowAnalysis" => {
            backend.emit_others(
                call.window,
                "workspaceSpace:windowAnalysis",
                &json!([call.arg(0)]),
            );
            Reply::done()
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_directory_sizes_and_top_level_items() {
        let dir = std::env::temp_dir().join(format!("gugugaga-test-space-{}", new_id()));
        std::fs::create_dir_all(dir.join("big")).unwrap();
        std::fs::write(dir.join("big/data.bin"), vec![1_u8; 8192]).unwrap();
        std::fs::write(dir.join("small.txt"), "hello").unwrap();

        let m = measure_directory(&dir, None).unwrap();
        assert!(m.size_bytes >= 8192);
        assert_eq!(m.top_level_items.len(), 2);
        assert_eq!(m.top_level_items[0]["name"], "big");
        assert_eq!(m.top_level_items[0]["kind"], "directory");
        assert_eq!(m.top_level_items[1]["name"], "small.txt");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
