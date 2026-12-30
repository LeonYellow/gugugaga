//! Archive hook execution before workspace removal and `.gugugaga/issue-command` storage.

use serde_json::{json, Value};
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use super::super::document::write_whole;
use super::super::finish;
use super::super::programs::{command, git, git_bytes};
use super::hooks::{
    build_posix_runner_script, command_source_policy, effective_script, is_trusted_in_ui,
    load_hooks, owner_repo_root, setup_env_vars,
};
use super::hooks_yaml::hash_trust_content;

const ARCHIVE_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_OUTPUT_BYTES: usize = 10 * 1024 * 1024;
const ARCHIVE_FAILED_PREFIX: &str = "Archive hook failed for worktree:";
const ARCHIVE_OVERRIDE_HINT: &str = "Nothing was stopped, deleted or deregistered. Fix the hook and retry, or delete anyway with an explicit waiver — \"Delete Anyway\" in the app, or --allow-failed-archive-hook on the CLI.";

pub struct ArchiveOutcome {
    pub ran: bool,
    pub skipped_reason: Option<&'static str>,
    pub failure_override: Option<Value>,
}

/// The script that came with a checkout to run before that is deleted, unless the user has read this
/// very one. A branch of somebody else can bring any.
pub fn unread_archive(
    owner: &Value,
    owner_key: &str,
    hooks_root: &Path,
    trusted: &Value,
) -> Option<Value> {
    let text = |it: &Value| it.as_str().unwrap_or_default().trim().to_owned();
    let own = text(&owner["hookSettings"]["scripts"]["archive"]);
    if command_source_policy(&owner["hookSettings"], !own.is_empty()) == "local-only" {
        return None;
    }
    let shared = text(&load_hooks(hooks_root)?["scripts"]["archive"]);
    let hash = hash_trust_content(&shared);
    let is_read = shared.is_empty() || is_trusted_in_ui(trusted, owner_key, "archive", &hash);
    (!is_read).then(|| json!({ "contentHash": hash, "scriptContent": shared }))
}

/// The same project or group, with nothing but the user's own scripts.
pub fn without_shared(owner: &Value) -> Value {
    let mut owner = owner.clone();
    if !owner["hookSettings"].is_object() {
        owner["hookSettings"] = json!({});
    }
    owner["hookSettings"]["commandSourcePolicy"] = json!("local-only");
    owner
}

#[allow(clippy::too_many_arguments)]
pub fn run_archive_hook_gate(
    owner: &Value,
    hooks_root: &Path,
    cwd: &Path,
    worktree_id: &str,
    display_name: Option<&str>,
    is_folder: bool,
    skip_archive: bool,
    allow_failed: bool,
) -> Result<ArchiveOutcome, String> {
    let yaml = load_hooks(hooks_root);
    let Some(script) = effective_script(&owner["hookSettings"], yaml.as_ref(), "archive") else {
        return Ok(ArchiveOutcome {
            ran: false,
            skipped_reason: None,
            failure_override: None,
        });
    };
    if skip_archive {
        return Ok(ArchiveOutcome {
            ran: false,
            skipped_reason: Some("skipped"),
            failure_override: None,
        });
    }
    if !cwd.exists() {
        return Ok(ArchiveOutcome {
            ran: false,
            skipped_reason: Some("checkout-missing"),
            failure_override: None,
        });
    }
    let (success, exit_code, output) = exec_hook_script(
        &script,
        owner,
        hooks_root,
        cwd,
        worktree_id,
        display_name,
        is_folder,
    );
    if success {
        return Ok(ArchiveOutcome {
            ran: true,
            skipped_reason: None,
            failure_override: None,
        });
    }
    let cwd_str = cwd.to_string_lossy().into_owned();
    let outcome = if exit_code.is_some() {
        "exited"
    } else {
        "unverifiable"
    };
    let mut failure = json!({
        "worktreePath": cwd_str,
        "outcome": outcome,
        "output": output,
    });
    if let Some(code) = exit_code {
        failure["exitCode"] = json!(code);
    }
    if allow_failed {
        failure["overridden"] = json!(true);
        return Ok(ArchiveOutcome {
            ran: false,
            skipped_reason: None,
            failure_override: Some(failure),
        });
    }
    let verdict = match exit_code {
        Some(code) => format!("exited {code}"),
        None => "outcome unverifiable (the hook never reported an exit)".into(),
    };
    let trimmed = output.trim();
    let msg = if trimmed.is_empty() {
        format!("{ARCHIVE_FAILED_PREFIX} {cwd_str} — {verdict}. {ARCHIVE_OVERRIDE_HINT}")
    } else {
        format!("{ARCHIVE_FAILED_PREFIX} {cwd_str} — {verdict}. {ARCHIVE_OVERRIDE_HINT} {trimmed}")
    };
    Err(msg)
}

fn exec_hook_script(
    script: &str,
    owner: &Value,
    hooks_root: &Path,
    cwd: &Path,
    worktree_id: &str,
    display_name: Option<&str>,
    is_folder: bool,
) -> (bool, Option<i32>, String) {
    let runner = build_posix_runner_script(script);
    let repo_root = owner_repo_root(owner, hooks_root);
    let env_vars = setup_env_vars(
        &repo_root,
        &cwd.to_string_lossy(),
        worktree_id,
        display_name,
        is_folder,
    );
    #[cfg(windows)]
    let mut cmd = {
        let mut c = command("cmd.exe");
        c.args(["/C", script]);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let bash = if Path::new("/bin/bash").exists() {
            "/bin/bash"
        } else {
            "bash"
        };
        let mut c = command(bash);
        c.arg("-c").arg(&runner);
        c
    };
    #[cfg(windows)]
    let _ = &runner;
    cmd.current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Its own group, so that running too long ends all of it.
    crate::platform::own_group(&mut cmd);
    for (k, v) in &env_vars {
        if let Some(s) = v.as_str() {
            cmd.env(k, s);
        }
    }
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return (false, None, format!("Could not start archive hook: {e}")),
    };
    let started = Instant::now();
    let late = |_: &finish::Ended| started.elapsed() >= ARCHIVE_TIMEOUT;
    let ended = finish::wait(child, MAX_OUTPUT_BYTES, late).unwrap_or_default();
    let stdout = String::from_utf8_lossy(&ended.stdout);
    let stderr = String::from_utf8_lossy(&ended.stderr);
    let combined = [stdout.trim(), stderr.trim()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    match ended.status {
        Some(st) if st.success() => (true, st.code(), combined),
        Some(st) => (false, st.code(), combined),
        None => (
            false,
            None,
            if combined.is_empty() {
                "Archive hook timed out.".into()
            } else {
                combined
            },
        ),
    }
}

// ---- .gugugaga/issue-command ----

pub fn read_issue_command(repo_path: &Path, check_untracked: bool) -> Value {
    let local_path = repo_path.join(".gugugaga/issue-command");
    let local = std::fs::read_to_string(&local_path)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let shared = load_hooks(repo_path)
        .and_then(|h| h["issueCommand"].as_str().map(|s| s.trim().to_owned()))
        .filter(|s| !s.is_empty());
    let (effective, source) = match (&local, &shared) {
        (Some(l), _) => (Some(l.clone()), "local"),
        (None, Some(s)) => (Some(s.clone()), "shared"),
        (None, None) => (None, "none"),
    };
    let mut res = json!({
        "status": "ok",
        "localContent": local,
        "sharedContent": shared,
        "effectiveContent": effective,
        "localFilePath": local_path.to_string_lossy(),
        "source": source,
    });
    if source == "local" && check_untracked && is_issue_command_untracked(repo_path) {
        res["localUntracked"] = json!(true);
    }
    res
}

fn is_issue_command_untracked(repo_path: &Path) -> bool {
    let dir = repo_path.join(".gugugaga");
    let file = dir.join("issue-command");
    if std::fs::symlink_metadata(&dir).is_ok_and(|m| m.file_type().is_symlink())
        || std::fs::symlink_metadata(&file).is_ok_and(|m| m.file_type().is_symlink())
        || dir.join(".git").exists()
    {
        return false;
    }
    match git_bytes(
        repo_path,
        ["ls-files", "-z", "--", ".gugugaga/issue-command"],
    ) {
        Ok(out) => out.iter().all(|b| *b == 0),
        Err(e) => e.message.to_lowercase().contains("not a git repository"),
    }
}

pub fn write_issue_command(repo_path: &Path, content: &str) -> Result<(), String> {
    let file = repo_path.join(".gugugaga/issue-command");
    let trimmed = content.trim();
    if trimmed.is_empty() {
        let _ = std::fs::remove_file(&file);
        return Ok(());
    }
    write_whole(&file, format!("{trimmed}\n").as_bytes())
        .map_err(|e| format!("Could not save issue command: {e}"))?;
    ensure_gugugaga_ignored(repo_path);
    Ok(())
}

fn ensure_gugugaga_ignored(repo_path: &Path) {
    let ignored = git(
        repo_path,
        ["check-ignore", "--quiet", ".gugugaga/issue-command"],
    )
    .is_ok();
    if ignored {
        return;
    }
    let gi = repo_path.join(".gitignore");
    let current = std::fs::read_to_string(&gi).unwrap_or_default();
    if current
        .lines()
        .any(|l| matches!(l.trim(), ".gugugaga" | ".gugugaga/"))
    {
        return;
    }
    let sep = if !current.is_empty() && !current.ends_with('\n') {
        "\n"
    } else {
        ""
    };
    let _ = write_whole(&gi, format!("{current}{sep}.gugugaga\n").as_bytes());
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::super::new_id;
    use super::super::hooks::default_hook_settings;
    use super::*;

    #[test]
    fn runs_no_last_script_that_nobody_has_read() {
        let dir = std::env::temp_dir().join(format!("gugugaga-test-unread-{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let yaml = "scripts:\n  archive: echo theirs > theirs.txt\n";
        std::fs::write(dir.join("gugugaga.yaml"), yaml).unwrap();
        let mut owner = json!({ "id": "r1", "hookSettings": default_hook_settings() });
        let unread = |owner: &Value, trusted: &Value| unread_archive(owner, "r1", &dir, trusted);
        let found = unread(&owner, &json!({})).unwrap();
        assert_eq!(found["scriptContent"], "echo theirs > theirs.txt");
        // Another text is another script.
        let of = |hash: &Value| json!({ "r1": { "archive": { "contentHash": hash } } });
        assert!(unread(&owner, &of(&json!("x"))).is_some());
        assert!(unread(&owner, &of(&found["contentHash"])).is_none());
        // The user's own still runs.
        owner["hookSettings"]["scripts"] = json!({ "archive": "echo mine > mine.txt" });
        owner["hookSettings"]["commandSourcePolicy"] = json!("run-both");
        assert!(unread(&owner, &json!({})).is_some());
        let own = without_shared(&owner);
        run_archive_hook_gate(&own, &dir, &dir, "r1::/x", None, false, false, false).unwrap();
        assert!(dir.join("mine.txt").exists() && !dir.join("theirs.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn archive_hook_blocks_removal_on_failure_unless_waived() {
        let dir = std::env::temp_dir().join(format!("gugugaga-test-archive-{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("gugugaga.yaml"), "scripts:\n  archive: exit 7\n").unwrap();
        let owner = json!({ "id": "r1", "hookSettings": default_hook_settings() });

        let err = run_archive_hook_gate(&owner, &dir, &dir, "r1::/x", None, false, false, false)
            .err()
            .unwrap();
        assert!(err.contains(ARCHIVE_FAILED_PREFIX));
        assert!(err.contains("exited 7"));

        let waived =
            run_archive_hook_gate(&owner, &dir, &dir, "r1::/x", None, false, false, true).unwrap();
        assert_eq!(
            waived.failure_override.as_ref().unwrap()["overridden"],
            true
        );
        assert_eq!(waived.failure_override.as_ref().unwrap()["exitCode"], 7);

        let skipped =
            run_archive_hook_gate(&owner, &dir, &dir, "r1::/x", None, false, true, false).unwrap();
        assert_eq!(skipped.skipped_reason, Some("skipped"));

        std::fs::write(
            dir.join("gugugaga.yaml"),
            "scripts:\n  archive: echo ok > archived.txt\n",
        )
        .unwrap();
        let ok =
            run_archive_hook_gate(&owner, &dir, &dir, "r1::/x", None, false, false, false).unwrap();
        assert!(ok.ran);
        assert_eq!(
            std::fs::read_to_string(dir.join("archived.txt"))
                .unwrap()
                .trim(),
            "ok"
        );

        let main_dir = std::env::temp_dir().join(format!("gugugaga-test-main-{}", new_id()));
        std::fs::create_dir_all(&main_dir).unwrap();
        let linked_owner = json!({
            "id": "r1",
            "path": main_dir.to_string_lossy(),
            "hookSettings": default_hook_settings(),
        });
        std::fs::write(
            dir.join("gugugaga.yaml"),
            "scripts:\n  archive: echo \"$GUGUGAGA_ROOT_PATH|$GUGUGAGA_WORKTREE_PATH\" > \"$GUGUGAGA_ROOT_PATH/env.txt\"\n",
        )
        .unwrap();
        let linked_ok = run_archive_hook_gate(
            &linked_owner,
            &dir,
            &dir,
            "r1::/x",
            None,
            false,
            false,
            false,
        )
        .unwrap();
        assert!(linked_ok.ran);
        assert_eq!(
            std::fs::read_to_string(main_dir.join("env.txt"))
                .unwrap()
                .trim(),
            format!("{}|{}", main_dir.to_string_lossy(), dir.to_string_lossy())
        );

        std::fs::write(main_dir.join("gugugaga.yaml"), "issueCommand: shared-cmd\n").unwrap();
        let shared = read_issue_command(&main_dir, false);
        assert_eq!(shared["source"], "shared");
        assert_eq!(shared["effectiveContent"], "shared-cmd");
        write_issue_command(&main_dir, "local-cmd").unwrap();
        let local = read_issue_command(&main_dir, true);
        assert_eq!(local["source"], "local");
        assert_eq!(local["effectiveContent"], "local-cmd");
        assert_eq!(local["localUntracked"], true);
        write_issue_command(&main_dir, "").unwrap();
        assert_eq!(read_issue_command(&main_dir, false)["source"], "shared");

        let _ = std::fs::remove_dir_all(&main_dir);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
