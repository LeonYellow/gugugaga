//! Agent-written commit messages, pull request fields, branch names, model discovery, and fork sync.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::super::finish;
use super::super::programs::{command, find, git, git_read};
use super::super::{Backend, Call, Reply};
pub use super::fork::sync_fork;
use super::textgen_parse::agent_label;
pub use super::textgen_parse::{
    clean_generated_text, discover_models, format_commit_message, parse_pr_fields, strip_ansi,
};
use crate::host::lock;

const GENERATION_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_DIFF_CHARS: usize = 32_000;
const MAX_OUTPUT_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub struct TextGen {
    /// Active non-interactive runs keyed by `(lane, cwd)` so cancel kills the exact process.
    active: Mutex<HashMap<(String, String), ActiveRun>>,
}

struct ActiveRun {
    id: u64,
    pid: Option<u32>,
    canceled: Arc<AtomicBool>,
}

static NEXT_RUN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl TextGen {
    pub fn cancel(&self, lane: &str, cwd: &str) {
        let pid = {
            let runs = lock(&self.active);
            runs.get(&(lane.to_owned(), cwd.to_owned())).map(|r| {
                r.canceled.store(true, Ordering::SeqCst);
                r.pid
            })
        };
        if let Some(Some(pid)) = pid {
            crate::platform::kill_tree(pid, false);
        }
    }

    fn begin(&self, lane: &str, cwd: &str) -> (u64, Arc<AtomicBool>) {
        let key = (lane.to_owned(), cwd.to_owned());
        let id = NEXT_RUN.fetch_add(1, Ordering::Relaxed);
        let canceled = Arc::new(AtomicBool::new(false));
        let previous = lock(&self.active).insert(
            key,
            ActiveRun {
                id,
                pid: None,
                canceled: Arc::clone(&canceled),
            },
        );
        if let Some(prev) = previous {
            prev.canceled.store(true, Ordering::SeqCst);
            if let Some(pid) = prev.pid {
                crate::platform::kill_tree(pid, false);
            }
        }
        (id, canceled)
    }

    fn set_pid(&self, lane: &str, cwd: &str, id: u64, pid: u32) {
        let mut runs = lock(&self.active);
        if let Some(run) = runs
            .get_mut(&(lane.to_owned(), cwd.to_owned()))
            .filter(|r| r.id == id)
        {
            run.pid = Some(pid);
        }
    }

    fn finish(&self, lane: &str, cwd: &str, id: u64) {
        let mut runs = lock(&self.active);
        let key = (lane.to_owned(), cwd.to_owned());
        if runs.get(&key).is_some_and(|r| r.id == id) {
            runs.remove(&key);
        }
    }
}

// ---- Agent selection & CLI execution ----

pub struct GenParams {
    pub agent_id: String,
    pub model: String,
    pub thinking_level: Option<String>,
    pub custom_prompt: String,
    pub custom_command: String,
    pub command_override: Option<String>,
}

pub fn resolve_gen_params(
    backend: &Backend,
    args: &Value,
    repo: Option<&Value>,
    operation: &str,
) -> GenParams {
    let settings = backend.preferences.settings();
    let resolved = &args["sourceControlAiResolvedParams"];
    let sc = if args["sourceControlAi"].is_object() {
        &args["sourceControlAi"]
    } else if let Some(repo_sc) = repo
        .map(|r| &r["sourceControlAi"])
        .filter(|v| v.is_object())
    {
        repo_sc
    } else {
        &settings["sourceControlAi"]
    };
    let cm = &settings["commitMessageAi"];
    let agent_id = resolved["agentId"]
        .as_str()
        .or_else(|| sc["agentId"].as_str())
        .or_else(|| cm["agentId"].as_str())
        .or_else(|| {
            settings["defaultTuiAgent"]
                .as_str()
                .filter(|s| *s != "blank")
        })
        .unwrap_or("claude")
        .to_owned();
    let model = resolved["model"]
        .as_str()
        .or_else(|| sc["selectedModelByAgent"][&agent_id].as_str())
        .or_else(|| cm["selectedModelByAgent"][&agent_id].as_str())
        .unwrap_or_else(|| default_model_for(&agent_id))
        .to_owned();
    let thinking_level = resolved["thinkingLevel"]
        .as_str()
        .or_else(|| sc["selectedThinkingByModel"][&model].as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let custom_prompt = resolved["customPrompt"]
        .as_str()
        .or_else(|| sc["instructionsByOperation"][operation].as_str())
        .or_else(|| cm["customPrompt"].as_str())
        .unwrap_or_default()
        .to_owned();
    let custom_command = resolved["customAgentCommand"]
        .as_str()
        .or_else(|| sc["customAgentCommand"].as_str())
        .or_else(|| cm["customAgentCommand"].as_str())
        .unwrap_or_default()
        .to_owned();
    let command_override = resolved["agentCommandOverride"]
        .as_str()
        .or_else(|| args["agentCmdOverrides"][&agent_id].as_str())
        .or_else(|| settings["agentCmdOverrides"][&agent_id].as_str())
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);
    GenParams {
        agent_id,
        model,
        thinking_level,
        custom_prompt,
        custom_command,
        command_override,
    }
}

fn default_model_for(agent: &str) -> &'static str {
    match agent {
        "claude" => "sonnet",
        "codex" => "gpt-5.4",
        _ => "default",
    }
}

fn build_agent_invocation(
    params: &GenParams,
    prompt: &str,
) -> Result<(String, Vec<String>, Option<String>), Value> {
    if params.agent_id == "custom" {
        let template = params.custom_command.trim();
        if template.is_empty() {
            return Err(json!({
                "success": false,
                "error": "Custom command is empty. Add one in Settings -> Git -> Source Control AI.",
                "errorCode": "sourceControlCustomCommandEmpty",
            }));
        }
        let tokens = split_shell_words(template);
        let Some((first, rest)) = tokens.split_first() else {
            return Err(json!({
                "success": false,
                "error": "Custom command is empty.",
                "errorCode": "sourceControlCustomCommandEmpty",
            }));
        };
        let mut uses_placeholder = false;
        let args: Vec<String> = rest
            .iter()
            .map(|tok| {
                if tok.contains("{prompt}") {
                    uses_placeholder = true;
                    tok.replace("{prompt}", prompt)
                } else {
                    tok.clone()
                }
            })
            .collect();
        let stdin = (!uses_placeholder).then(|| prompt.to_owned());
        return Ok((first.clone(), args, stdin));
    }

    let (default_bin, mut args): (&str, Vec<String>) = match params.agent_id.as_str() {
        "claude" => {
            let mut a = vec![
                "-p".into(),
                "--no-session-persistence".into(),
                "--output-format".into(),
                "text".into(),
            ];
            if !params.model.is_empty() && params.model != "default" {
                a.extend(["--model".into(), params.model.clone()]);
            }
            if let Some(level) = &params.thinking_level {
                a.extend(["--effort".into(), level.clone()]);
            }
            ("claude", a)
        }
        "codex" => {
            let mut a = vec![
                "exec".into(),
                "--ephemeral".into(),
                "--skip-git-repo-check".into(),
                "-s".into(),
                "read-only".into(),
            ];
            if !params.model.is_empty() && params.model != "default" {
                a.extend(["--model".into(), params.model.clone()]);
            }
            if let Some(level) = &params.thinking_level {
                a.extend(["-c".into(), format!("model_reasoning_effort={level}")]);
            }
            ("codex", a)
        }
        "opencode" | "opencode2" => {
            let mut a = vec!["run".into()];
            if !params.model.is_empty() && params.model != "default" {
                a.extend(["--model".into(), params.model.clone()]);
            }
            a.extend([
                "--agent".into(),
                "build".into(),
                "--format".into(),
                "json".into(),
            ]);
            if let Some(level) = &params.thinking_level {
                a.extend(["--variant".into(), level.clone()]);
            }
            (
                if params.agent_id == "opencode2" {
                    "opencode2"
                } else {
                    "opencode"
                },
                a,
            )
        }
        "pi" => {
            let mut a = vec![
                "--print".into(),
                "--no-session".into(),
                "--no-tools".into(),
                "--mode".into(),
                "text".into(),
            ];
            if !params.model.is_empty() && params.model != "default" {
                a.extend(["--model".into(), params.model.clone()]);
            }
            ("pi", a)
        }
        "omp" => {
            let mut a = vec![
                "--print".into(),
                "--no-session".into(),
                "--no-tools".into(),
                "--mode".into(),
                "text".into(),
            ];
            if !params.model.is_empty() && params.model != "default" {
                a.extend(["--model".into(), params.model.clone()]);
            }
            ("omp", a)
        }
        "antigravity" | "agy" => ("agy", vec!["-p".into()]),
        other => {
            return Err(json!({
                "success": false,
                "error": format!("Agent \"{other}\" does not support AI text generation."),
                "errorCode": "planAgentUnsupported",
                "errorParams": { "agent": other },
            }));
        }
    };

    let (bin, prefix) = match params.command_override.as_deref() {
        Some(override_cmd) => {
            let words = split_shell_words(override_cmd);
            if let Some((first, rest)) = words.split_first() {
                (first.clone(), rest.to_vec())
            } else {
                (default_bin.to_owned(), Vec::new())
            }
        }
        None => (default_bin.to_owned(), Vec::new()),
    };
    if !prefix.is_empty() {
        let mut combined = prefix;
        combined.append(&mut args);
        args = combined;
    }
    Ok((bin, args, Some(prompt.to_owned())))
}

pub fn run_agent_once(
    backend: &Backend,
    lane: &str,
    cwd: &Path,
    params: &GenParams,
    prompt: &str,
) -> Result<(String, String), Value> {
    let cwd_str = cwd.to_string_lossy().into_owned();
    let label = if params.agent_id == "custom" {
        params
            .custom_command
            .split_whitespace()
            .next()
            .unwrap_or("Custom")
            .to_owned()
    } else {
        agent_label(&params.agent_id).to_owned()
    };
    let (bin, mut args, stdin_data) = build_agent_invocation(params, prompt)?;
    if bin == "codex"
        || Path::new(&bin)
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("codex"))
    {
        // A model its provider serves is only known to it when it is told so.
        let more = super::super::chat::Chats::codex_arguments(&cwd_str);
        args.splice(1..1, more);
    }
    let bin_path = if bin.contains(['/', '\\']) || bin.starts_with('~') {
        super::expand(&bin, &backend.home)
    } else {
        match find(&bin) {
            Some(found) => found,
            None => {
                return Err(json!({
                    "success": false,
                    "error": format!("{bin} not found on PATH. Install {label} to use AI text generation."),
                    "errorCode": "agentBinaryNotFound",
                    "errorParams": { "binary": bin, "label": label },
                }));
            }
        }
    };

    let (run_id, canceled) = backend.projects.textgen.begin(lane, &cwd_str);
    let mut cmd = command(&bin_path.to_string_lossy());
    cmd.args(&args)
        .current_dir(cwd)
        .stdin(if stdin_data.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::platform::own_group(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            backend.projects.textgen.finish(lane, &cwd_str, run_id);
            return Err(json!({
                "success": false,
                "error": format!("{label} could not be started: {e}"),
                "errorCode": "agentCouldNotStart",
                "errorParams": { "label": label },
            }));
        }
    };
    let pid = child.id();
    backend
        .projects
        .textgen
        .set_pid(lane, &cwd_str, run_id, pid);

    if let (Some(mut stdin), Some(data)) = (child.stdin.take(), stdin_data) {
        std::thread::spawn(move || {
            let _ = stdin.write_all(data.as_bytes());
        });
    }
    let started = Instant::now();
    let mut timed_out = false;
    let ended = finish::wait(child, MAX_OUTPUT_BYTES, |_| {
        timed_out = started.elapsed() >= GENERATION_TIMEOUT;
        timed_out || canceled.load(Ordering::SeqCst)
    });
    backend.projects.textgen.finish(lane, &cwd_str, run_id);

    let ended = ended.unwrap_or_default();
    let stdout = String::from_utf8_lossy(&ended.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&ended.stderr).into_owned();

    if canceled.load(Ordering::SeqCst) {
        return Err(json!({ "success": false, "canceled": true, "error": "Generation canceled." }));
    }
    if ended.status.is_none() && timed_out {
        return Err(json!({
            "success": false,
            "error": format!("Generation timed out after {}s.", GENERATION_TIMEOUT.as_secs()),
            "errorCode": "timedOut",
            "errorParams": { "seconds": GENERATION_TIMEOUT.as_secs() },
        }));
    }
    match ended.status {
        Some(st) if st.success() => {
            let text = if matches!(params.agent_id.as_str(), "opencode" | "opencode2") {
                extract_opencode_json_text(&stdout).unwrap_or(stdout)
            } else {
                stdout
            };
            Ok((text, label))
        }
        Some(st) => {
            let code = st.code().unwrap_or(1);
            let detail = strip_ansi(if !stderr.trim().is_empty() {
                &stderr
            } else {
                &stdout
            });
            let detail = detail.trim();
            let mut err = json!({
                "success": false,
                "error": if detail.is_empty() {
                    format!("{label} CLI command failed with code {code}.")
                } else {
                    format!("{label} CLI command failed with code {code}: {}", truncate_chars(detail, 240))
                },
                "errorCode": if detail.is_empty() { "cliFailed" } else { "cliFailedWithDetail" },
                "errorParams": { "label": label, "exitCode": code },
            });
            if !detail.is_empty() {
                err["errorDetail"] = json!(truncate_chars(detail, 240));
            }
            Err(err)
        }
        None => Err(json!({
            "success": false,
            "error": format!("{label} CLI command was terminated before exiting."),
            "errorCode": "cliTerminated",
            "errorParams": { "label": label },
        })),
    }
}

fn extract_opencode_json_text(raw: &str) -> Option<String> {
    let mut parts = Vec::new();
    for line in raw.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if let Some(t) = v["part"]["text"].as_str().or_else(|| v["text"].as_str()) {
            parts.push(t.to_owned());
        }
    }
    (!parts.is_empty()).then(|| parts.join(""))
}

// ---- Commit message & PR fields generation ----

/// All that is not committed yet, for whoever stages everything together with the commit: which files
/// it is, and what changed in them. Of new files only the beginning is given.
fn everything(folder: &std::path::Path) -> (String, String) {
    let read = |args: &[&str]| {
        let bytes = git_read(folder, args.iter().copied()).unwrap_or_default();
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let mut summary = read(&["diff", "HEAD", "--stat"]);
    let mut patch = read(&["diff", "HEAD", "--no-color"]);
    let new = read(&["ls-files", "--others", "--exclude-standard", "-z"]);
    for path in new.split('\0').filter(|it| !it.is_empty()).take(60) {
        summary.push_str(&format!(" {path} (new)\n"));
        let bytes = std::fs::read(folder.join(path)).unwrap_or_default();
        if patch.len() < MAX_DIFF_CHARS && bytes.len() < 200_000 && !bytes.contains(&0) {
            let text = String::from_utf8_lossy(&bytes);
            let lines = text.lines().take(60).map(|it| format!("+{it}\n"));
            patch.push_str(&format!("--- /dev/null\n+++ b/{path}\n"));
            patch.extend(lines);
        }
    }
    (
        summary.trim().to_owned(),
        truncate_chars(&patch, MAX_DIFF_CHARS),
    )
}

fn generate_commit_message(backend: &Backend, args: &Value) -> Value {
    let folder = PathBuf::from(args["worktreePath"].as_str().unwrap_or_default());
    let mut summary = match git_read(&folder, ["diff", "--cached", "--stat"]) {
        Ok(b) => String::from_utf8_lossy(&b).trim().to_owned(),
        Err(_) => {
            return json!({
                "success": false,
                "error": "Failed to read staged changes.",
                "errorCode": "stagedChangesReadFailed",
            });
        }
    };
    let mut patch = String::new();
    if summary.is_empty() && args["whenNothingIsStaged"] == "all" {
        (summary, patch) = everything(&folder);
    }
    if summary.is_empty() {
        return json!({
            "success": false,
            "error": "No staged changes to summarize.",
            "errorCode": "noStagedChanges",
        });
    }
    if patch.is_empty() {
        patch = git_read(&folder, ["diff", "--cached", "--no-color"])
            .map(|b| truncate_chars(&String::from_utf8_lossy(&b), MAX_DIFF_CHARS))
            .unwrap_or_default();
    }
    let branch = git(&folder, ["symbolic-ref", "--short", "-q", "HEAD"]).ok();
    let repo = args["repoId"]
        .as_str()
        .and_then(|id| backend.projects.repo(id).ok());
    let params = resolve_gen_params(backend, args, repo.as_ref(), "commitMessage");
    let mut prompt = format!(
        "You are generating a single git commit message.\n\
Return only the commit message text. Do not include a preamble, quotes, or code fences.\n\n\
Rules:\n\
- First line: imperative mood, <= 72 chars, no trailing period.\n\
- Optional body: blank line, then short wrapped bullet points or prose explaining WHY.\n\
- Use only the staged changes below as context.\n\n\
Branch: {}\n\n\
Staged files:\n{}\n\n\
Staged patch:\n```diff\n{}\n```",
        branch.as_deref().unwrap_or("(detached)"),
        truncate_chars(&summary, 6_000),
        if patch.trim().is_empty() {
            "(diff omitted)"
        } else {
            &patch
        }
    );
    if !params.custom_prompt.trim().is_empty() {
        prompt.push_str("\n\nAdditional user prompt:\n");
        prompt.push_str(&truncate_chars(params.custom_prompt.trim(), 4_000));
    }
    match run_agent_once(backend, "commit-message", &folder, &params, &prompt) {
        Ok((raw, label)) => {
            let cleaned = clean_generated_text(&raw);
            if cleaned.is_empty() {
                return json!({
                    "success": false,
                    "error": format!("{label} returned an empty message."),
                    "errorCode": "emptyCommitMessage",
                    "errorParams": { "label": label },
                });
            }
            json!({ "success": true, "message": format_commit_message(&cleaned), "agentLabel": label })
        }
        Err(failure) => failure,
    }
}

fn generate_pr_fields(backend: &Backend, args: &Value) -> Value {
    let folder = PathBuf::from(args["worktreePath"].as_str().unwrap_or_default());
    let base = args["base"].as_str().unwrap_or("main");
    let current_title = args["title"].as_str().unwrap_or_default();
    let current_body = args["body"].as_str().unwrap_or_default();
    let current_draft = args["draft"] == true;
    let branch = git(&folder, ["symbolic-ref", "--short", "-q", "HEAD"]).ok();
    let range = format!("{base}...HEAD");
    let commits = git(&folder, ["log", "--oneline", &format!("{base}..HEAD")]).unwrap_or_default();
    let change_summary = git_read(&folder, ["diff", "--stat", &range])
        .map(|b| String::from_utf8_lossy(&b).trim().to_owned())
        .unwrap_or_default();
    let patch = git_read(&folder, ["diff", "--no-color", &range])
        .map(|b| truncate_chars(&String::from_utf8_lossy(&b), MAX_DIFF_CHARS))
        .unwrap_or_default();
    if commits.is_empty() && change_summary.is_empty() {
        return json!({
            "success": false,
            "error": "No branch changes to summarize.",
            "errorCode": "noBranchChanges",
        });
    }
    let repo = args["repoId"]
        .as_str()
        .and_then(|id| backend.projects.repo(id).ok());
    let params = resolve_gen_params(backend, args, repo.as_ref(), "pullRequest");
    let mut prompt = format!(
        "You are generating pull request details.\n\
Return ONLY compact JSON with this exact shape:\n\
{{\"base\":\"branch-name\",\"title\":\"short title\",\"body\":\"markdown description\",\"draft\":false}}\n\n\
Head branch: {}\nCurrent base: {base}\nCurrent title: {}\nCurrent description: {}\nCurrent draft: {current_draft}\n\n\
Commits:\n{}\n\nChanged files:\n{}\n\nPatch:\n```diff\n{}\n```",
        branch.as_deref().unwrap_or("(detached)"),
        if current_title.is_empty() { "(empty)" } else { current_title },
        if current_body.is_empty() { "(empty)" } else { current_body },
        truncate_chars(&commits, 8_000),
        truncate_chars(&change_summary, 8_000),
        patch,
    );
    if !params.custom_prompt.trim().is_empty() {
        prompt.push_str("\n\nAdditional user prompt:\n");
        prompt.push_str(&truncate_chars(params.custom_prompt.trim(), 4_000));
    }
    match run_agent_once(backend, "pull-request-fields", &folder, &params, &prompt) {
        Ok((raw, label)) => {
            match parse_pr_fields(&raw, base, current_title, current_body, current_draft) {
                Ok(fields) => json!({ "success": true, "fields": fields, "agentLabel": label }),
                Err(err) => json!({
                    "success": false,
                    "error": err,
                    "errorCode": "pullRequestDetailsUnparseable",
                }),
            }
        }
        Err(failure) => failure,
    }
}

// ---- IPC handlers ----

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let args = call.arg(0).clone();
    let own = backend.clone();
    match call.channel.as_str() {
        "git:generateCommitMessage" => {
            Reply::later(move || Ok(generate_commit_message(&own, &args)))
        }
        "git:cancelGenerateCommitMessage" => {
            backend.projects.textgen.cancel(
                "commit-message",
                args["worktreePath"].as_str().unwrap_or_default(),
            );
            Reply::done()
        }
        "git:generatePullRequestFields" => {
            Reply::later(move || Ok(generate_pr_fields(&own, &args)))
        }
        "git:cancelGeneratePullRequestFields" => {
            backend.projects.textgen.cancel(
                "pull-request-fields",
                args["worktreePath"].as_str().unwrap_or_default(),
            );
            Reply::done()
        }
        "git:discoverCommitMessageModels" => {
            let agent = args["agentId"].as_str().unwrap_or("claude").to_owned();
            let force = args["forceRefresh"] == true || args["relist"] == true;
            Reply::later(move || {
                if let Some(live) = own.chats.models.discover_sync(&own, &agent, force) {
                    let converted: Vec<Value> = live
                        .iter()
                        .filter_map(|m| {
                            let id = m["id"].as_str()?;
                            let label = m["label"].as_str().unwrap_or(id);
                            let efforts: Vec<Value> = m["efforts"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|e| {
                                    let ev = e["value"].as_str()?;
                                    let el = e["label"].as_str().unwrap_or(ev);
                                    Some(json!({ "id": ev, "label": el }))
                                })
                                .collect();
                            let mut row = json!({ "id": id, "label": label });
                            if m["isDefault"] == true {
                                row["isDefault"] = json!(true);
                            }
                            if !efforts.is_empty() {
                                row["thinkingLevels"] = Value::Array(efforts);
                            }
                            if let Some(def) = m["defaultEffort"].as_str() {
                                row["defaultThinkingLevel"] = json!(def);
                            }
                            Some(row)
                        })
                        .collect();
                    if !converted.is_empty() {
                        let default_id = converted
                            .iter()
                            .find(|m| m["isDefault"] == true)
                            .or_else(|| converted.first())
                            .and_then(|m| m["id"].as_str())
                            .unwrap_or("default")
                            .to_owned();
                        let mut fallback = discover_models(&agent);
                        let label = fallback["capability"]["label"]
                            .as_str()
                            .unwrap_or(&agent)
                            .to_owned();
                        fallback = json!({
                            "success": true,
                            "capability": {
                                "id": agent,
                                "label": label,
                                "modelSource": "dynamic",
                                "models": converted,
                                "defaultModelId": default_id,
                            },
                            "models": converted,
                            "defaultModelId": default_id,
                            "catalogOrigin": "probe",
                        });
                        return Ok(fallback);
                    }
                }
                Ok(discover_models(&agent))
            })
        }
        "git:syncFork" => Reply::later(move || {
            let folder = PathBuf::from(args["worktreePath"].as_str().unwrap_or_default());
            let res = sync_fork(&folder, &args)?;
            if res["status"] == "synced" {
                own.git_changed(&folder.to_string_lossy());
            }
            Ok(res)
        }),
        _ => None,
    }
}

fn truncate_chars(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((idx, _)) => text[..idx].to_owned(),
        None => text.to_owned(),
    }
}

pub fn split_command_words(input: &str, windows: bool) -> Vec<String> {
    if windows {
        let mut rest = input.trim_start();
        if let Some(after_amp) = rest.strip_prefix('&') {
            let trimmed = after_amp.trim_start();
            if trimmed.starts_with(['"', '\'', '~'])
                || trimmed.contains(['\\', '/'])
                || trimmed.as_bytes().get(1).is_some_and(|&b| b == b':')
            {
                rest = trimmed;
            }
        }
        let mut words = Vec::new();
        let mut current = String::new();
        let (mut single, mut double) = (false, false);
        let mut chars = rest.chars().peekable();
        while let Some(ch) = chars.next() {
            if single {
                if ch == '\'' {
                    if chars.peek() == Some(&'\'') {
                        current.push(chars.next().unwrap_or('\''));
                    } else {
                        single = false;
                    }
                } else {
                    current.push(ch);
                }
                continue;
            }
            if double {
                if ch == '\\' && chars.peek() == Some(&'"') {
                    current.push(chars.next().unwrap_or('"'));
                } else if ch == '"' {
                    if chars.peek() == Some(&'"') {
                        current.push(chars.next().unwrap_or('"'));
                    } else {
                        double = false;
                    }
                } else {
                    current.push(ch);
                }
                continue;
            }
            match ch {
                '\'' => single = true,
                '"' => double = true,
                c if c.is_whitespace() => {
                    if !current.is_empty() {
                        words.push(std::mem::take(&mut current));
                    }
                }
                c => current.push(c),
            }
        }
        if !current.is_empty() {
            words.push(current);
        }
        return words;
    }

    let mut words = Vec::new();
    let mut current = String::new();
    let (mut single, mut double, mut escaped) = (false, false, false);
    for ch in input.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        match ch {
            '\\' if !single => escaped = true,
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            c if c.is_whitespace() && !single && !double => {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

pub fn split_shell_words(input: &str) -> Vec<String> {
    split_command_words(input, cfg!(windows))
}

pub fn split_posix_shell_words(input: &str) -> Vec<String> {
    split_command_words(input, false)
}

#[cfg(test)]
mod tests {
    use super::split_command_words;

    #[test]
    fn splits_windows_command_words_preserving_backslashes_and_ps_call_operator() {
        assert_eq!(
            split_command_words(
                r#""C:\Program Files\Antigravity\resources\app\bin\agy.exe" --acp"#,
                true
            ),
            vec![
                r"C:\Program Files\Antigravity\resources\app\bin\agy.exe",
                "--acp"
            ]
        );
        assert_eq!(
            split_command_words(
                r#"& "C:\Program Files\OpenAI\Codex\bin\codex.exe" --model o3"#,
                true
            ),
            vec![
                r"C:\Program Files\OpenAI\Codex\bin\codex.exe",
                "--model",
                "o3"
            ]
        );
        assert_eq!(
            split_command_words(
                r"C:\Users\Demo\.local\bin\claude.cmd --dangerously-skip-permissions",
                true
            ),
            vec![
                r"C:\Users\Demo\.local\bin\claude.cmd",
                "--dangerously-skip-permissions"
            ]
        );
        assert_eq!(
            split_command_words(r"'D:\nodejs\node_global\qwen.cmd' --help", true),
            vec![r"D:\nodejs\node_global\qwen.cmd", "--help"]
        );
        assert_eq!(
            split_command_words(r#"cmd /c "say \"hi\"""#, true),
            vec!["cmd", "/c", r#"say "hi""#]
        );
    }

    #[test]
    fn splits_posix_shell_words_with_escapes() {
        assert_eq!(
            split_command_words(r#"/Applications/My\ Tools/agy --flag "a b""#, false),
            vec!["/Applications/My Tools/agy", "--flag", "a b"]
        );
    }
}
