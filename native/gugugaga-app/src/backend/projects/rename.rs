//! Automatic branch and title renaming from the first agent prompt, plus retired creature names.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use super::super::programs::git;
use super::super::{now, Backend, Call, Reply};
use super::textgen::{clean_generated_text, resolve_gen_params, run_agent_once};
use crate::host::lock;

const MAX_BRANCH_WORDS: usize = 4;

/// Core generated workspace creature names (lowercase) recognized for auto-rename & retirement.
const CREATURES: &[&str] = &[
    "nautilus",
    "seahorse",
    "starfish",
    "coral",
    "narwhal",
    "jellyfish",
    "octopus",
    "manta",
    "dolphin",
    "manatee",
    "cuttlefish",
    "anemone",
    "urchin",
    "triton",
    "nudibranch",
    "coelacanth",
    "oarfish",
    "beluga",
    "dugong",
    "porpoise",
    "stingray",
    "hammerhead",
    "wobbegong",
    "sawfish",
    "chimaera",
    "anglerfish",
    "viperfish",
    "dragonfish",
    "axolotl",
    "otter",
    "seadragon",
    "seahare",
    "squid",
    "argonaut",
    "sponge",
    "barnacle",
    "cowrie",
    "guitarfish",
    "lamprey",
    "isopod",
    "lionfish",
    "clownfish",
    "angelfish",
    "butterflyfish",
    "parrotfish",
    "pufferfish",
    "moonfish",
    "firefish",
    "unicornfish",
    "rainbowfish",
    "betta",
    "discus",
    "arowana",
    "koi",
    "piranha",
    "barracuda",
    "moray",
    "sunfish",
    "lanternfish",
    "archerfish",
    "mudskipper",
    "hatchetfish",
    "knifefish",
    "leaffish",
    "glassfish",
    "ropefish",
    "bichir",
    "tigerfish",
    "cardinalfish",
    "lungfish",
    "opah",
    "frogfish",
    "stonefish",
    "cutlassfish",
    "paddlefish",
    "arapaima",
    "mandarin",
    "blobfish",
    "thresher",
    "vaquita",
    "pipefish",
    "guppy",
    "tetra",
    "danio",
    "cichlid",
    "oscar",
    "gourami",
    "killifish",
    "rasbora",
    "pleco",
    "goldfish",
    "molly",
    "platy",
    "barb",
    "loach",
    "medaka",
    "pacu",
    "filefish",
    "boxfish",
    "cowfish",
    "surgeonfish",
    "damselfish",
    "wrasse",
    "goby",
    "blenny",
    "conger",
    "sculpin",
    "darter",
    "remora",
    "pilotfish",
    "trumpetfish",
    "cornetfish",
    "jawfish",
    "toadfish",
    "pearlfish",
    "driftfish",
    "lumpfish",
    "snailfish",
    "stickleback",
    "halfbeak",
    "snipefish",
    "pencilfish",
    "snakehead",
    "tripletail",
    "lookdown",
    "sweetlips",
    "squirrelfish",
    "soldierfish",
    "rabbitfish",
    "hawkfish",
    "bannerfish",
    "batfish",
    "chromis",
    "anthias",
    "fusilier",
    "sweeper",
    "emperor",
    "ponyfish",
    "kelpfish",
    "weever",
    "pearlside",
    "opaleye",
    "ballyhoo",
    "needlefish",
    "triggerfish",
    "gar",
    "tarpon",
    "sailfish",
    "conch",
    "walrus",
    "seal",
    "penguin",
    "hagfish",
    "gulper",
    "hydra",
    "krill",
    "salp",
    "tunicate",
    "crinoid",
    "polyp",
    "limpet",
    "whelk",
    "bowfin",
    "minnow",
    "gudgeon",
    "goldeye",
    "mooneye",
    "soapfish",
    "leatherjacket",
    "rudderfish",
    "sabrefish",
    "puffin",
    "albatross",
    "osprey",
    "pelican",
    "petrel",
    "gannet",
    "tern",
    "cormorant",
    "leatherback",
    "hawksbill",
    "loggerhead",
    "marlin",
    "bonefish",
    "permit",
    "trevally",
    "drum",
    "skate",
    "hermit",
    "fiddler",
    "kraken",
    "selkie",
    "leviathan",
    "wolffish",
    "horseshoe",
    "cachalot",
    "rorqual",
    "grampus",
    "humpback",
    "bowhead",
    "finback",
    "sealion",
    "pinniped",
    "cetacean",
    "mako",
    "dogfish",
    "tuna",
    "albacore",
    "bonito",
    "skipjack",
    "wahoo",
    "mackerel",
    "dorado",
    "mahimahi",
    "cod",
    "haddock",
    "pollock",
    "halibut",
    "flounder",
    "sole",
    "turbot",
    "herring",
    "sardine",
    "anchovy",
    "salmon",
    "trout",
    "steelhead",
    "chinook",
    "coho",
    "sockeye",
    "perch",
    "bass",
    "snapper",
    "grouper",
    "bream",
    "walleye",
    "amberjack",
    "mullet",
    "snook",
    "barramundi",
    "tilapia",
    "tang",
    "eel",
    "catfish",
    "monkfish",
    "rockfish",
    "sturgeon",
    "mussel",
    "clam",
    "oyster",
    "scallop",
    "abalone",
    "lobster",
    "crayfish",
    "shrimp",
    "prawn",
    "kelp",
    "mola",
    "proteus",
    "kelpie",
    "mermaid",
    "jiaolong",
];

#[derive(Default)]
pub struct RenameState {
    next_attempt: AtomicU64,
    /// Worktree id -> currently running attempt id.
    running: Mutex<HashMap<String, u64>>,
    /// `(worktree_id, attempt_id)` -> finished result for `waitBranchAutoRenameAttempt`.
    finished: Mutex<HashMap<(String, u64), Value>>,
    /// Memory-only last failure output per worktree.
    failure_output: Mutex<HashMap<String, String>>,
    /// Already settled worktrees in this process so we do not loop retries automatically.
    settled: Mutex<HashSet<String>>,
    /// Cached first prompt observed from agent hooks for manual retry.
    first_prompt: Mutex<HashMap<String, (String, Option<String>)>>,
    changed: Condvar,
}

/// Names for workspaces whose user gave them none, each time from another one on.
pub fn creatures() -> impl Iterator<Item = &'static str> {
    let first = now() as usize % CREATURES.len();
    CREATURES[first..]
        .iter()
        .chain(&CREATURES[..first])
        .copied()
}

pub fn is_auto_generated_creature_name(branch_leaf: &str) -> bool {
    let norm = branch_leaf.trim().to_lowercase();
    if norm.is_empty() {
        return false;
    }
    let base = match norm.rsplit_once('-') {
        Some((head, tail)) if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) => head,
        _ => norm.as_str(),
    };
    CREATURES.contains(&base)
}

pub fn sanitize_branch_slug(raw: &str, configured_prefix: Option<&str>) -> String {
    let mut slug = to_kebab_slug(raw);
    if let Some(prefix) = configured_prefix.filter(|p| !p.is_empty()) {
        let p = to_kebab_slug(prefix);
        if !p.is_empty() {
            if slug == p {
                return String::new();
            }
            if let Some(rest) = slug.strip_prefix(&format!("{p}-")) {
                slug = rest.to_owned();
            }
        }
    }
    slug.split('-')
        .filter(|s| !s.is_empty())
        .take(MAX_BRANCH_WORDS)
        .collect::<Vec<_>>()
        .join("-")
}

fn to_kebab_slug(text: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in text.chars() {
        let folded = fold_latin(ch);
        if folded.is_ascii_alphanumeric() {
            out.push(folded.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_matches('-').to_owned()
}

fn fold_latin(c: char) -> char {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' => 'a',
        'è' | 'é' | 'ê' | 'ë' | 'È' | 'É' | 'Ê' | 'Ë' => 'e',
        'ì' | 'í' | 'î' | 'ï' | 'Ì' | 'Í' | 'Î' | 'Ï' => 'i',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' => 'o',
        'ù' | 'ú' | 'û' | 'ü' | 'Ù' | 'Ú' | 'Û' | 'Ü' => 'u',
        'ñ' | 'Ñ' => 'n',
        'ç' | 'Ç' => 'c',
        other => other,
    }
}

pub fn humanize_branch_slug(slug: &str) -> String {
    let joined: Vec<&str> = slug.split('-').filter(|s| !s.is_empty()).collect();
    if joined.is_empty() {
        return String::new();
    }
    let words = joined.join(" ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

/// Called from `agents.rs` when an agent transitions to `working` with a prompt.
pub fn maybe_auto_rename_branch(
    backend: &Backend,
    worktree_id: &str,
    prompt: &str,
    assistant: Option<&str>,
) {
    let prompt = prompt.trim();
    if prompt.is_empty() || worktree_id.is_empty() {
        return;
    }
    if backend.preferences.setting("autoRenameBranchFromWork") != true {
        return;
    }
    let state = &backend.projects.rename;
    lock(&state.first_prompt)
        .entry(worktree_id.to_owned())
        .or_insert_with(|| (prompt.to_owned(), assistant.map(str::to_owned)));
    if lock(&state.settled).contains(worktree_id) || lock(&state.running).contains_key(worktree_id)
    {
        return;
    }
    let own = backend.clone();
    let wt_id = worktree_id.to_owned();
    let p = prompt.to_owned();
    let a = assistant.map(str::to_owned);
    std::thread::spawn(move || {
        let _ = run_attempt(&own, &wt_id, Some((p, a)), false);
    });
}

fn run_attempt(
    backend: &Backend,
    worktree_id: &str,
    explicit_prompt: Option<(String, Option<String>)>,
    is_manual_retry: bool,
) -> Value {
    let state = &backend.projects.rename;
    let attempt_id = {
        let mut running = lock(&state.running);
        if let Some(&existing) = running.get(worktree_id) {
            return json!({
                "attemptId": existing,
                "outcome": { "kind": "nothing-yet" },
                "finishedAt": now(),
            });
        }
        let id = state.next_attempt.fetch_add(1, Ordering::Relaxed) + 1;
        running.insert(worktree_id.to_owned(), id);
        id
    };
    backend.emit_all(
        "worktrees:branchAutoRenameAttempt",
        &json!([{
            "executionHostId": "local",
            "worktreeId": worktree_id,
            "attemptId": attempt_id,
            "phase": "started",
        }]),
    );
    let (outcome, settles) = execute_rename(backend, worktree_id, explicit_prompt, is_manual_retry);
    let finished_at = now();
    let result = json!({
        "attemptId": attempt_id,
        "outcome": outcome,
        "finishedAt": finished_at,
    });
    if settles {
        lock(&state.settled).insert(worktree_id.to_owned());
    }
    {
        let mut running = lock(&state.running);
        if running.get(worktree_id) == Some(&attempt_id) {
            running.remove(worktree_id);
        }
    }
    lock(&state.finished).insert((worktree_id.to_owned(), attempt_id), result.clone());
    state.changed.notify_all();
    backend.emit_all(
        "worktrees:branchAutoRenameAttempt",
        &json!([{
            "executionHostId": "local",
            "worktreeId": worktree_id,
            "attemptId": attempt_id,
            "phase": "finished",
            "outcome": result["outcome"],
            "finishedAt": finished_at,
        }]),
    );
    result
}

fn execute_rename(
    backend: &Backend,
    worktree_id: &str,
    explicit_prompt: Option<(String, Option<String>)>,
    is_manual_retry: bool,
) -> (Value, bool) {
    let stop = |reason: &str, clear_pending: bool| -> (Value, bool) {
        if clear_pending {
            backend.projects.change_details(
                worktree_id,
                &json!({ "pendingFirstAgentMessageRename": false, "firstAgentMessageRenameError": null }),
            );
        }
        (json!({ "kind": "ineligible", "reason": reason }), true)
    };
    if let Some(fw_id) = worktree_id.strip_prefix("folder:") {
        return rename_folder_title(backend, fw_id, explicit_prompt);
    }
    let Some((repo_id, wt_path)) = worktree_id.split_once("::") else {
        return stop("unavailable", false);
    };
    let Ok(repo) = backend.projects.repo(repo_id) else {
        return stop("unavailable", false);
    };
    if repo["kind"] == "folder" {
        return stop("unavailable", true);
    }
    let details = backend.projects.workspace_details(worktree_id);
    if !is_manual_retry && details["pendingFirstAgentMessageRename"] == false {
        return stop("name-chosen", false);
    }
    let folder = PathBuf::from(wt_path);
    let Ok(current_branch) = git(&folder, ["symbolic-ref", "--short", "-q", "HEAD"]) else {
        return (
            json!({ "kind": "deferred", "reason": "interrupted" }),
            false,
        );
    };
    let leaf = current_branch.rsplit('/').next().unwrap_or(&current_branch);
    if !is_auto_generated_creature_name(leaf) {
        return stop("branch-renamed", true);
    }
    // Never rename a branch that already tracks an upstream remote branch.
    if git(&folder, ["rev-parse", "--verify", "--quiet", "@{upstream}"]).is_ok() {
        return stop("branch-pushed", true);
    }

    let (prompt_text, assistant, from_changes) = match explicit_prompt.or_else(|| {
        lock(&backend.projects.rename.first_prompt)
            .get(worktree_id)
            .cloned()
    }) {
        Some((p, a)) if !p.trim().is_empty() => (p, a, false),
        _ => match branch_changes_context(&folder) {
            Some(ctx) => (ctx, None, true),
            None => return stop("first-message-unavailable", false),
        },
    };
    let params = resolve_gen_params(backend, &json!({}), Some(&repo), "branchName");
    let mut ai_prompt = String::new();
    if !params.custom_prompt.trim().is_empty() {
        ai_prompt.push_str(params.custom_prompt.trim());
        ai_prompt.push_str("\n\n");
    }
    ai_prompt.push_str(if from_changes {
        "Generate a short git branch name that summarizes the code changes described below.\nOutput ONLY the branch name on a single line, nothing else.\n\nChanges so far:\n"
    } else {
        "Generate a short git branch name that summarizes the coding task described below.\nOutput ONLY the branch name on a single line, nothing else.\n\nUser request:\n"
    });
    ai_prompt.push_str(prompt_text.trim());
    if let Some(a) = assistant.as_deref().filter(|s| !s.trim().is_empty()) {
        ai_prompt.push_str("\n\nAgent's initial response:\n");
        ai_prompt.push_str(a.trim());
    }

    let raw = match run_agent_once(backend, "branch-name", &folder, &params, &ai_prompt) {
        Ok((out, _)) => out,
        Err(err) => {
            let msg = err["error"]
                .as_str()
                .unwrap_or("Branch rename failed.")
                .to_owned();
            lock(&backend.projects.rename.failure_output)
                .insert(worktree_id.to_owned(), msg.clone());
            backend
                .projects
                .change_details(worktree_id, &json!({ "firstAgentMessageRenameError": msg }));
            return (json!({ "kind": "failed" }), false);
        }
    };
    let repo_root = PathBuf::from(repo["path"].as_str().unwrap_or_default());
    let prefix = super::worktrees::branch_prefix(backend, &repo_root);
    let cleaned = clean_generated_text(&raw);
    let first_line = cleaned.lines().next().unwrap_or_default();
    let slug = sanitize_branch_slug(first_line, (!prefix.is_empty()).then_some(prefix.as_str()));
    if slug.is_empty() {
        return stop("no-distinct-name", true);
    }
    let base_branch = if prefix.is_empty() {
        slug.clone()
    } else {
        format!("{prefix}/{slug}")
    };
    let new_branch = (1_u32..100)
        .map(|n| {
            if n == 1 {
                base_branch.clone()
            } else {
                format!("{base_branch}-{n}")
            }
        })
        .find(|cand| {
            *cand == current_branch
                || git(
                    &repo_root,
                    [
                        "show-ref",
                        "--verify",
                        "--quiet",
                        &format!("refs/heads/{cand}"),
                    ],
                )
                .is_err()
        })
        .unwrap_or(base_branch);
    if new_branch == current_branch {
        return stop("no-distinct-name", true);
    }
    // Re-check branch did not switch during AI generation.
    if git(&folder, ["symbolic-ref", "--short", "-q", "HEAD"])
        .ok()
        .as_deref()
        != Some(current_branch.as_str())
    {
        return (
            json!({ "kind": "deferred", "reason": "branch-changed" }),
            false,
        );
    }
    if let Err(e) = git(&folder, ["branch", "-m", &current_branch, &new_branch]) {
        lock(&backend.projects.rename.failure_output)
            .insert(worktree_id.to_owned(), e.message.clone());
        backend.projects.change_details(
            worktree_id,
            &json!({ "firstAgentMessageRenameError": e.message }),
        );
        return (json!({ "kind": "failed" }), false);
    }
    let new_leaf = new_branch.rsplit('/').next().unwrap_or(&new_branch);
    let mut updates = json!({
        "pendingFirstAgentMessageRename": false,
        "firstAgentMessageRenameError": null,
    });
    let current_name = details["displayName"].as_str().unwrap_or_default();
    if current_name.is_empty() || is_auto_generated_creature_name(current_name) {
        updates["displayName"] = json!(humanize_branch_slug(new_leaf));
    }
    backend.projects.change_details(worktree_id, &updates);
    lock(&backend.projects.rename.failure_output).remove(worktree_id);
    backend.emit_all("worktrees:changed", &json!([{ "repoId": repo_id }]));
    (json!({ "kind": "renamed" }), true)
}

fn rename_folder_title(
    backend: &Backend,
    folder_id: &str,
    explicit_prompt: Option<(String, Option<String>)>,
) -> (Value, bool) {
    let Some(fw) = backend.projects.folder_workspace(folder_id) else {
        return (
            json!({ "kind": "ineligible", "reason": "unavailable" }),
            true,
        );
    };
    let key = format!("folder:{folder_id}");
    let Some((prompt_text, _)) = explicit_prompt.or_else(|| {
        lock(&backend.projects.rename.first_prompt)
            .get(&key)
            .cloned()
    }) else {
        return (
            json!({ "kind": "ineligible", "reason": "first-message-unavailable" }),
            true,
        );
    };
    let folder = PathBuf::from(fw["folderPath"].as_str().unwrap_or_default());
    let params = resolve_gen_params(backend, &json!({}), None, "branchName");
    let ai_prompt = format!(
        "Generate a short 2 to 4 word workspace title for this task. Output ONLY the title on one line.\n\nUser request:\n{}",
        prompt_text.trim()
    );
    let Ok((raw, _)) = run_agent_once(backend, "branch-name", &folder, &params, &ai_prompt) else {
        return (json!({ "kind": "failed" }), false);
    };
    let slug = sanitize_branch_slug(
        clean_generated_text(&raw)
            .lines()
            .next()
            .unwrap_or_default(),
        None,
    );
    let title = humanize_branch_slug(&slug);
    if title.is_empty() {
        return (
            json!({ "kind": "ineligible", "reason": "no-distinct-name" }),
            true,
        );
    }
    let _ = backend.projects.update_folder_workspace(
        backend,
        folder_id,
        &json!({
            "name": title,
            "pendingFirstAgentMessageRename": false,
            "firstAgentMessageRenameError": null,
        }),
    );
    (json!({ "kind": "renamed" }), true)
}

fn branch_changes_context(folder: &Path) -> Option<String> {
    let mut sections = Vec::new();
    if let Ok(stat) = git(folder, ["diff", "--stat"]) {
        if !stat.is_empty() {
            sections.push(format!("Changed files:\n{stat}"));
        }
    }
    if let Ok(staged) = git(folder, ["diff", "--cached", "--stat"]) {
        if !staged.is_empty() {
            sections.push(format!("Staged changes:\n{staged}"));
        }
    }
    if let Ok(untracked) = git(folder, ["ls-files", "--others", "--exclude-standard"]) {
        if !untracked.is_empty() {
            sections.push(format!("New files:\n{untracked}"));
        }
    }
    (!sections.is_empty()).then(|| sections.join("\n\n"))
}

// ---- Retired names registry ----

pub fn retire_name(backend: &Backend, repo_id: &str, name: &str) {
    let norm = name.trim().to_lowercase();
    if norm.is_empty() {
        return;
    }
    backend.projects.all.change(|all| {
        if !all["retiredNames"].is_object() {
            all["retiredNames"] = json!({});
        }
        let reg = &mut all["retiredNames"][repo_id];
        if !reg.is_object() {
            *reg = json!({ "exhaustedTiers": 0, "names": [] });
        }
        let arr = reg["names"].as_array_mut();
        if let Some(names) = arr {
            if !names.iter().any(|v| v.as_str() == Some(norm.as_str())) {
                names.push(json!(norm));
            }
        }
    });
}

pub fn retired_names_for(backend: &Backend, repo_id: &str) -> Value {
    let reg = backend.projects.all.read()["retiredNames"][repo_id].clone();
    if reg.is_object() {
        reg
    } else {
        json!({ "exhaustedTiers": 0, "names": [] })
    }
}

pub fn is_name_retired(registry: &Value, name: &str) -> bool {
    let norm = name.trim().to_lowercase();
    if registry["names"]
        .as_array()
        .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(norm.as_str())))
    {
        return true;
    }
    let exhausted = registry["exhaustedTiers"].as_u64().unwrap_or(0);
    if exhausted == 0 {
        return false;
    }
    if CREATURES.contains(&norm.as_str()) {
        return true;
    }
    if let Some((base, suffix)) = norm.rsplit_once('-') {
        if CREATURES.contains(&base) {
            if let Ok(tier) = suffix.parse::<u64>() {
                return tier >= 2 && tier <= exhausted;
            }
        }
    }
    false
}

// ---- IPC & RPC helpers ----

pub fn retry_availability(backend: &Backend, worktree_id: &str) -> Value {
    let running = lock(&backend.projects.rename.running)
        .get(worktree_id)
        .copied();
    let available = if let Some(fid) = worktree_id.strip_prefix("folder:") {
        backend.projects.folder_workspace(fid).is_some()
    } else if let Some((repo_id, wt_path)) = worktree_id.split_once("::") {
        backend
            .projects
            .repo(repo_id)
            .is_ok_and(|r| r["kind"] != "folder")
            && Path::new(wt_path).exists()
    } else {
        false
    };
    json!({ "available": available, "runningAttemptId": running })
}

pub fn retry_now(backend: &Backend, worktree_id: &str) -> Value {
    lock(&backend.projects.rename.settled).remove(worktree_id);
    run_attempt(backend, worktree_id, None, true)
}

pub fn dismiss(backend: &Backend, worktree_id: &str) -> Value {
    lock(&backend.projects.rename.settled).insert(worktree_id.to_owned());
    lock(&backend.projects.rename.failure_output).remove(worktree_id);
    if let Some(fid) = worktree_id.strip_prefix("folder:") {
        let updated = backend.projects.update_folder_workspace(
            backend,
            fid,
            &json!({ "pendingFirstAgentMessageRename": false, "firstAgentMessageRenameError": null }),
        );
        return json!({ "dismissed": updated.is_some() });
    }
    let exists = backend.projects.workspace_details(worktree_id).is_object()
        || worktree_id
            .split_once("::")
            .is_some_and(|(_, p)| Path::new(p).exists());
    if exists {
        backend.projects.change_details(
            worktree_id,
            &json!({ "pendingFirstAgentMessageRename": false, "firstAgentMessageRenameError": null }),
        );
        if let Some((repo_id, _)) = worktree_id.split_once("::") {
            backend.emit_all("worktrees:changed", &json!([{ "repoId": repo_id }]));
        }
    }
    json!({ "dismissed": exists })
}

pub fn wait_attempt(backend: &Backend, worktree_id: &str, attempt_id: u64) -> Value {
    let state = &backend.projects.rename;
    let key = (worktree_id.to_owned(), attempt_id);
    if let Some(done) = lock(&state.finished).get(&key).cloned() {
        return done;
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(65);
    let mut running = lock(&state.running);
    while running.get(worktree_id) == Some(&attempt_id) {
        let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) else {
            break;
        };
        running = state
            .changed
            .wait_timeout(running, left)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .0;
    }
    drop(running);
    lock(&state.finished)
        .get(&key)
        .cloned()
        .unwrap_or(Value::Null)
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let args = call.arg(0).clone();
    let own = backend.clone();
    let id = args["worktreeId"].as_str().unwrap_or_default().to_owned();
    match call.channel.as_str() {
        "worktrees:getBranchRenameFailureOutput" => {
            let out = lock(&backend.projects.rename.failure_output)
                .get(&id)
                .cloned();
            Reply::ok(out.map_or(Value::Null, Value::String))
        }
        "worktrees:getBranchAutoRenameRetryAvailability" => {
            Reply::ok(retry_availability(backend, &id))
        }
        "worktrees:retryBranchAutoRename" => Reply::later(move || Ok(retry_now(&own, &id))),
        "worktrees:dismissBranchAutoRename" => Reply::ok(dismiss(backend, &id)),
        "worktrees:waitBranchAutoRenameAttempt" => {
            let attempt = args["attemptId"].as_u64().unwrap_or(0);
            Reply::later(move || Ok(wait_attempt(&own, &id, attempt)))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_creatures_and_sanitizes_branch_slugs() {
        assert!(is_auto_generated_creature_name("Nautilus"));
        assert!(is_auto_generated_creature_name("seahorse-2"));
        assert!(!is_auto_generated_creature_name("fix-login"));

        assert_eq!(
            sanitize_branch_slug("Fix Café Login Flow Now Please!", None),
            "fix-cafe-login-flow"
        );
        assert_eq!(
            sanitize_branch_slug("alice/fix-login-bug", Some("alice")),
            "fix-login-bug"
        );
        assert_eq!(sanitize_branch_slug("alice", Some("alice")), "");
        assert_eq!(humanize_branch_slug("fix-login-bug"), "Fix login bug");
    }

    #[test]
    fn respects_retired_names_and_exhausted_tiers() {
        let reg = json!({ "exhaustedTiers": 2, "names": ["custom-one"] });
        assert!(is_name_retired(&reg, "custom-one"));
        assert!(is_name_retired(&reg, "nautilus"));
        assert!(is_name_retired(&reg, "nautilus-2"));
        assert!(!is_name_retired(&reg, "nautilus-3"));
        assert!(!is_name_retired(&reg, "feature-x"));
    }
}
