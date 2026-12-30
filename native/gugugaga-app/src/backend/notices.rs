//! Tells the user about agents that wait for them or are done, unless they are looking anyway.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::{new_id, Backend, Call, Reply};
use crate::host::lock;

/// Bursts about one workspace are one piece of news.
const QUIET: Duration = Duration::from_secs(5);
const LONGEST_TITLE: usize = 80;
const LONGEST_BODY: usize = 180;

#[derive(Default)]
pub struct Notices {
    recent: Mutex<HashMap<String, Instant>>,
    /// What each notification on screen was about.
    shown: Mutex<HashMap<String, Value>>,
}

fn line(value: &Value, longest: usize) -> String {
    let words: Vec<_> = value
        .as_str()
        .unwrap_or_default()
        .split_whitespace()
        .collect();
    let text = words.join(" ");
    match text.char_indices().nth(longest) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text,
    }
}

/// Drops the marks of Markdown, which a notification would show as they are.
fn plain(value: &Value) -> String {
    let text = value.as_str().unwrap_or_default();
    let lines = text
        .lines()
        .filter(|line| !line.trim_start().starts_with("```"));
    let clean: Vec<String> = lines
        .map(|line| {
            let line = line
                .trim_start()
                .trim_start_matches(['#', '>', '-', '*'])
                .trim_start();
            line.replace("**", "").replace("__", "").replace('`', "")
        })
        .collect();
    clean.join(" ")
}

fn texts(request: &Value, chinese: bool) -> (String, String) {
    let word = |zh: &str, en: &str| if chinese { zh } else { en }.to_owned();
    let workspace = line(&request["worktreeLabel"], LONGEST_TITLE);
    let repo = line(&request["repoLabel"], LONGEST_TITLE);
    let title = line(&request["terminalTitle"], LONGEST_TITLE);
    let place = match (repo.is_empty(), workspace.is_empty()) {
        (false, false) => format!("{repo} / {workspace}"),
        (false, true) => repo.clone(),
        (true, false) => workspace.clone(),
        (true, true) => word("工作区", "workspace"),
    };
    match request["source"].as_str() {
        Some("terminal-bell") => {
            let body = if title.is_empty() {
                word("需要你看一下", "Attention requested")
            } else {
                title
            };
            return (
                if chinese {
                    format!("{place} 响铃")
                } else {
                    format!("Bell in {place}")
                },
                body,
            );
        }
        Some("test") => {
            let body = word("这是一条测试通知。", "This is a test notification.");
            return (
                word("GuguGaga 通知已开启", "GuguGaga notifications are on"),
                body,
            );
        }
        _ => {}
    }
    let agent = match request["agentType"].as_str().unwrap_or_default() {
        "" => word("代理", "Agent"),
        name => {
            let mut letters = name.chars();
            let first = letters
                .next()
                .map(|it| it.to_uppercase().to_string())
                .unwrap_or_default();
            first + letters.as_str()
        }
    };
    let status = match (
        request["agentState"].as_str(),
        request["agentTurnOutcome"].as_str(),
    ) {
        (Some("blocked" | "waiting"), _) => word("在等你", "needs input"),
        (Some("working"), _) => word("工作中", "working"),
        (_, Some("failure" | "interruption")) => word("出错了", "failed"),
        (_, Some("cancellation" | "superseded" | "unconfirmed")) => word("已停止", "stopped"),
        _ => word("做完了", "finished"),
    };
    let question = plain(&request["agentPendingPrompt"]["question"]);
    let said = plain(&request["agentLastAssistantMessage"]);
    let (tool, input) = (
        line(&request["agentToolName"], 60),
        &request["agentToolInput"],
    );
    let input = line(input, LONGEST_BODY);
    let body = [question, said]
        .into_iter()
        .find(|it| !it.is_empty())
        .unwrap_or_else(|| match (tool.is_empty(), input.is_empty()) {
            (false, false) => format!("{tool}: {input}"),
            (false, true) => tool,
            (true, false) => input,
            (true, true) => format!("{agent} {status}"),
        });
    (
        format!("{place} - {agent} {status}"),
        line(&json!(body), LONGEST_BODY),
    )
}

fn dispatch(backend: &Backend, request: Value) -> Value {
    let refused = |reason: &str| json!({ "delivered": false, "reason": reason });
    let settings = backend.preferences.setting("notifications");
    let source = request["source"].as_str().unwrap_or_default();
    let asks = matches!(request["agentState"].as_str(), Some("blocked" | "waiting"));
    let wanted = match source {
        "test" => true,
        "terminal-bell" => settings["terminalBell"] == true,
        _ if asks => settings["agentNeedsInput"] != false,
        _ => settings["agentTaskComplete"] != false,
    };
    if settings["enabled"] == false {
        return refused("disabled");
    }
    if !wanted {
        return refused("source-disabled");
    }
    let looking = request["isActiveWorktree"] == true && backend.shell.is_focused();
    if looking && settings["suppressWhenFocused"] != false {
        return refused("suppressed-focus");
    }
    if source != "test" {
        // An agent that waits is news of its own beside whatever else happens there.
        let key = |name: &str| request[name].as_str().unwrap_or_default().to_owned();
        let own = if asks { key("paneKey") } else { String::new() };
        let key = format!("{}|{own}", key("worktreeId"));
        let mut recent = lock(&backend.notices.recent);
        recent.retain(|_, at| at.elapsed() < QUIET);
        if recent.insert(key, Instant::now()).is_some() {
            return refused("cooldown");
        }
    }
    let (title, body) = texts(&request, super::shell::chinese(backend));
    let id = request["notificationId"]
        .as_str()
        .map_or_else(new_id, Into::into);
    if backend.background {
        // Nobody is there to see it, but tests can ask what it would have said.
        lock(&backend.notices.shown).insert(id, request);
        return refused("not-supported");
    }
    if backend.ask_shell(json!({ "op": "banner.status" })) == "denied" {
        return refused("blocked-by-system");
    }
    let sound = settings["customSoundId"].as_str().unwrap_or("system") == "system";
    lock(&backend.notices.shown).insert(id.clone(), request);
    let shown = backend.ask_shell(json!({
        "op": "banner.show", "notice": id, "title": title, "body": body, "sound": sound,
    }));
    if shown == "shown" {
        json!({ "delivered": true })
    } else {
        refused("not-supported")
    }
}

/// Takes away what was said of a workspace, now that the user has seen it.
pub fn settle(backend: &Backend, workspace: &str) {
    let mut gone = Vec::new();
    lock(&backend.notices.shown).retain(|id, about| {
        let stays = about["worktreeId"] != workspace;
        if !stays {
            gone.push(id.clone());
        }
        stays
    });
    if !gone.is_empty() && !backend.background {
        backend.tell_shell(json!({ "op": "banner.remove", "ids": gone }));
    }
}

/// The user clicked a notification: go to what it was about.
pub fn chosen(backend: &Backend, id: &str) {
    let Some(request) = lock(&backend.notices.shown).remove(id) else {
        return super::shell::come_forward(backend);
    };
    super::shell::come_forward(backend);
    let Some(workspace) = request["worktreeId"].as_str() else {
        return;
    };
    backend.emit_all("ui:dismissWorkspaceOverlays", &json!([]));
    let repo = workspace.split_once("::").map(|it| it.0);
    let activate = json!([{ "repoId": repo, "worktreeId": workspace }]);
    backend.emit_all("ui:activateWorktree", &activate);
    let pane = request["paneKey"].as_str().unwrap_or_default();
    if let Some((tab, leaf)) = pane.rsplit_once(':') {
        if request["surface"] == "agent-session" {
            let focus = json!([{ "tabId": tab, "worktreeId": workspace, "paneKey": pane, "userInitiated": true }]);
            backend.emit_all("ui:focusEditorTab", &focus);
        } else {
            let focus = json!([{
                "tabId": tab, "worktreeId": workspace, "leafId": leaf, "ackPaneKeyOnSuccess": pane,
                "flashFocusedPane": true, "scrollToBottomIfOutputSinceLastView": true,
            }]);
            backend.emit_all("ui:focusTerminal", &focus);
        }
    }
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let own = backend.clone();
    let request = call.arg(0).clone();
    match call.channel.as_str() {
        "notifications:dispatch" => Reply::later(move || Ok(dispatch(&own, request))),
        "notifications:shown" => {
            let chinese = super::shell::chinese(backend);
            let shown = lock(&backend.notices.shown);
            let shown = shown.iter().map(|(id, about)| {
                let (title, body) = texts(about, chinese);
                json!({ "id": id, "title": title, "body": body, "worktreeId": about["worktreeId"] })
            });
            Reply::ok(shown.collect())
        }
        "notifications:dismiss" => {
            let ids = request["ids"]
                .as_array()
                .or_else(|| request.as_array())
                .cloned();
            let ids = ids.unwrap_or_else(|| vec![request["notificationId"].clone()]);
            lock(&backend.notices.shown).retain(|id, _| !ids.iter().any(|it| it == id));
            backend.tell_shell(json!({ "op": "banner.remove", "ids": ids }));
            Reply::done()
        }
        "notifications:getPermissionStatus" => Reply::later(move || {
            let status = own.ask_shell(json!({ "op": "banner.status" }));
            let supported = status != "unsupported";
            Ok(json!({
                "supported": supported,
                "platform": crate::platform::PLATFORM,
                "requested": supported && status != "not-determined",
                "authorizationStatus": status,
            }))
        }),
        "notifications:probeDelivery" => Reply::ok(json!({ "delivered": true })),
        "notifications:openSystemSettings" => Reply::later(|| {
            let page = if cfg!(windows) {
                "ms-settings:notifications"
            } else {
                "x-apple.systempreferences:com.apple.Notifications-Settings.extension"
            };
            super::shell::open(&[page])?;
            Ok(json!(true))
        }),
        "notifications:getDesktopAwayState" => Reply::ok(json!(false)),
        "notifications:acknowledgeAttention" | "notifications:structuredChatClosed" => {
            Reply::done()
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_happened() {
        let request = json!({
            "source": "agent-task-complete", "agentType": "claude", "agentState": "done",
            "agentTurnOutcome": "success", "repoLabel": "demo", "worktreeLabel": "main",
            "agentLastAssistantMessage": "## 好了\n\n- **测试** `都过`\n```\ncode\n```",
        });
        let (title, body) = texts(&request, true);
        assert_eq!(title, "demo / main - Claude 做完了");
        assert_eq!(body, "好了 测试 都过 code");
        let request = json!({
            "source": "agent-task-complete", "agentType": "codex", "agentState": "waiting",
            "worktreeLabel": "main", "agentToolName": "Bash", "agentToolInput": "rm -r x",
        });
        assert_eq!(
            texts(&request, false),
            ("main - Codex needs input".into(), "Bash: rm -r x".into())
        );
    }
}
