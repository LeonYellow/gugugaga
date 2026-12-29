//! What in the terminals wants the user: an agent that is done or waits for them, and a bell. It
//! marks the workspace as unread, counts those in the Dock, and is told in a notification.
//!
//! The web interface decides all this in its page. The native one leaves it to the backend, which
//! goes on while no window is open.

use serde_json::{json, Value};
use std::time::Duration;

use super::layout::Place;
use super::{now, steering, Backend, MAIN};

/// An agent's last words come right after the news that it is done, and a question may be answered by
/// a rule before the user could see it.
const SETTLE: Duration = Duration::from_millis(600);

/// Whether an agent's turn that just ended or stopped is worth telling. Starting up is not, and
/// neither is a turn the user cut short.
fn is_news(status: &Value) -> bool {
    match status["state"].as_str() {
        Some("waiting" | "blocked") => true,
        Some("done") => {
            let outcome = status["mainAgent"]["outcome"].as_str();
            status["sessionBoundary"] != true
                && status["interrupted"] != true
                && !matches!(outcome, Some("cancellation" | "superseded"))
        }
        _ => false,
    }
}

/// The user has this workspace in front of them.
pub fn is_in_front(backend: &Backend, workspace: &str) -> bool {
    if !backend.shell.has_focus(MAIN) {
        return false;
    }
    backend
        .shell
        .is_viewing(workspace, None)
        .unwrap_or_else(|| backend.preferences.ui()["desk"]["workspace"] == workspace)
}

/// The user is currently looking at this specific pane or chat in this workspace.
pub fn is_in_front_of(backend: &Backend, workspace: &str, pane: &str) -> bool {
    if !backend.shell.has_focus(MAIN) {
        return false;
    }
    backend
        .shell
        .is_viewing(workspace, Some(pane))
        .unwrap_or_else(|| backend.preferences.ui()["desk"]["workspace"] == workspace)
}

/// A workspace that is just a folder in a group of projects.
fn folder_workspace(backend: &Backend, workspace: &str) -> Option<Value> {
    backend
        .projects
        .folder_workspace(workspace.strip_prefix("folder:")?)
}

/// The project's and the workspace's names, for a user who does not see the sidebar.
fn labels(backend: &Backend, workspace: &str) -> (Value, Value) {
    if let Some(folder) = folder_workspace(backend, workspace) {
        let group = folder["projectGroupId"].as_str().unwrap_or_default();
        let group = backend.projects.project_group(group).unwrap_or_default();
        return (group["name"].clone(), folder["name"].clone());
    }
    let known = backend
        .projects
        .named_workspace(&format!("id:{workspace}"))
        .unwrap_or_default();
    let project = backend
        .projects
        .repo(known["repoId"].as_str().unwrap_or_default())
        .unwrap_or_default();
    let mut name = known["displayName"].clone();
    if name.is_null() {
        let folder = backend.workspace_folder(workspace).unwrap_or_default();
        name = json!(folder.rsplit('/').next());
    }
    (project["displayName"].clone(), name)
}

/// The state of the agent in a pane is another one than before.
pub fn turned(backend: &Backend, pane: &str) {
    let Some(first) = backend.agents.row(pane) else {
        return;
    };
    let workspace = first["worktreeId"].as_str().unwrap_or_default().to_owned();
    if workspace.contains("::") {
        backend
            .projects
            .change_details(&workspace, &json!({ "lastActivityAt": now() }));
    } else if let Some(folder) = workspace.strip_prefix("folder:") {
        backend.projects.folder_used(folder);
    }
    if !is_news(&first) {
        return;
    }
    let (own, pane) = (backend.clone(), pane.to_owned());
    std::thread::spawn(move || {
        std::thread::sleep(SETTLE);
        // Its program may be over by now, which does not make the news any older.
        let status = own.agents.row(&pane).unwrap_or(first.clone());
        let same = |name: &str| status[name] == first[name];
        if !same("state") || !same("stateStartedAt") || own.layout.pane(&pane).is_none() {
            return;
        }
        let done = status["state"] == "done";
        if done && steering::is_helper(&own, &pane) {
            // The agent that started it hears of it.
            return;
        }
        if !is_in_front(&own, &workspace) {
            mark(&own, &workspace, true);
        }
        tell(&own, &workspace, Some(&pane), notice(&pane, &status));
    });
}

/// A chat has ended a turn, or asks for something. `summary` is what everyone is told of it.
pub fn chat_turned(backend: &Backend, summary: &Value) {
    if summary["turnOutcome"] == "cancellation" {
        return;
    }
    let (own, first) = (backend.clone(), summary.clone());
    std::thread::spawn(move || {
        std::thread::sleep(SETTLE);
        let id = first["sessionId"].as_str().unwrap_or_default();
        let workspace = first["workspaceId"].as_str().unwrap_or_default();
        // The user may have answered already, or gone on.
        let now = own.chats.summary(id).unwrap_or_default();
        let same = |name: &str| now[name] == first[name];
        let folder = workspace.strip_prefix("folder:");
        let waits = first["status"] == "attention";
        if !same("status") || !same("statusStartedAt") || !(waits || first["turnOutcome"] != "none")
        {
            return;
        }
        if workspace.contains("::") {
            let used = json!({ "lastActivityAt": super::now() });
            own.projects.change_details(workspace, &used);
        } else if let Some(folder) = folder {
            own.projects.folder_used(folder);
        }
        if !is_in_front(&own, workspace) {
            mark(&own, workspace, true);
        }
        let chat_key = super::chat_pane(id);
        let request = json!({
            "source": "agent-task-complete",
            "notificationId": format!("chat:{id}"),
            "paneKey": chat_key,
            "surface": "agent-session",
            "agentType": first["agent"],
            "agentState": if waits { "waiting" } else { "done" },
            "agentTurnOutcome": first["turnOutcome"],
            "agentLastAssistantMessage": if waits { &Value::Null } else { &first["lastAssistantMessage"] },
            "agentToolName": first["awaitsApproval"]["tool"],
            "agentToolInput": first["awaitsApproval"]["input"],
            "agentPendingPrompt": { "question": first["awaitsBlockingQuestion"]["text"] },
        });
        tell(&own, workspace, Some(&chat_key), request);
    });
}

/// The request [`super::notices`] makes its words from.
fn notice(pane: &str, status: &Value) -> Value {
    let question = status["interactivePrompt"]
        .as_str()
        .and_then(|it| serde_json::from_str::<Value>(it).ok())
        .and_then(|it| it["questions"][0]["question"].as_str().map(str::to_owned));
    json!({
        "source": "agent-task-complete",
        "notificationId": format!("agent:{pane}"),
        "paneKey": pane,
        "agentType": status["agentType"],
        "agentState": status["state"],
        "agentTurnOutcome": status["mainAgent"]["outcome"],
        "agentLastAssistantMessage": status["lastAssistantMessage"],
        "agentToolName": status["toolName"],
        "agentToolInput": status["toolInput"],
        "agentPendingPrompt": { "question": question },
    })
}

/// A bell in a terminal. Agents that say what they do have said it already.
pub fn rang(backend: &Backend, place: &Place, terminal: &str) {
    if backend.agents.row(&place.key()).is_some() {
        return;
    }
    let (own, place, terminal) = (backend.clone(), place.clone(), terminal.to_owned());
    std::thread::spawn(move || {
        let shown = own.terminals.look(&own, &terminal, 0).unwrap_or_default();
        let key = place.key();
        let request = json!({
            "source": "terminal-bell",
            "notificationId": format!("bell:{key}"),
            "paneKey": key,
            "terminalTitle": shown["title"],
        });
        tell(&own, &place.workspace, Some(&key), request);
    });
}

fn tell(backend: &Backend, workspace: &str, pane: Option<&str>, mut request: Value) {
    if backend.preferences.ui()["notificationsMutedByWorktree"][workspace] == true {
        return;
    }
    let (project, name) = labels(backend, workspace);
    request["worktreeId"] = json!(workspace);
    request["repoLabel"] = project;
    request["worktreeLabel"] = name;
    let active = match pane {
        Some(pane) => is_in_front_of(backend, workspace, pane),
        None => is_in_front(backend, workspace),
    };
    request["isActiveWorktree"] = json!(active);
    let answer = backend.request("notifications:dispatch", request);
    if answer.is_ok_and(|it| it["reason"] == "blocked-by-system") {
        backend.emit(MAIN, "notifications:blocked", &json!([]));
    }
}

fn mark(backend: &Backend, workspace: &str, unread: bool) {
    if let Some(folder) = folder_workspace(backend, workspace) {
        if folder["isUnread"] != unread {
            let updates = json!({ "isUnread": unread });
            let id = folder["id"].as_str().unwrap_or_default();
            backend
                .projects
                .update_folder_workspace(backend, id, &updates);
        }
        return;
    }
    // The homes of bots keep no such mark.
    if !workspace.contains("::")
        || backend.projects.workspace_details(workspace)["isUnread"] == unread
    {
        return;
    }
    let request = json!({ "worktreeId": workspace, "updates": { "isUnread": unread } });
    let _ = backend.request("worktrees:updateMeta", request);
}

/// A workspace was marked as read or unread, by whomever.
pub fn marked(backend: &Backend, workspace: &str, unread: bool) {
    if !unread {
        super::notices::settle(backend, workspace);
    }
    count(backend);
}

/// The window came to the front, with a workspace in it.
pub fn came_back(backend: &Backend) {
    let own = backend.clone();
    std::thread::spawn(move || {
        let workspace = own.preferences.ui()["desk"]["workspace"].clone();
        if let Some(workspace) = workspace.as_str() {
            mark(&own, workspace, false);
        }
    });
}

/// Says in the Dock how many workspaces are unread, if the user wants that.
pub fn count(backend: &Backend) {
    let wanted = backend.preferences.setting("notifications")["dockUnreadBadge"] == true;
    let count = if wanted { backend.projects.unread() } else { 0 };
    let _ = backend.request("app:setUnreadDockBadgeCount", json!(count));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_what_is_news() {
        let done = |more: Value| {
            let mut status = json!({ "state": "done", "mainAgent": { "outcome": "success" } });
            status
                .as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            is_news(&status)
        };
        assert!(done(json!({})));
        assert!(done(json!({ "mainAgent": { "outcome": "failure" } })));
        assert!(!done(json!({ "sessionBoundary": true })));
        assert!(!done(json!({ "interrupted": true })));
        assert!(!done(json!({ "mainAgent": { "outcome": "cancellation" } })));
        assert!(is_news(&json!({ "state": "waiting" })));
        assert!(!is_news(&json!({ "state": "working" })));
    }

    #[test]
    fn takes_the_question_out_of_a_prompt() {
        let status = json!({
            "state": "waiting", "agentType": "claude",
            "interactivePrompt": "{\"questions\":[{\"question\":\"用哪个数据库？\"}]}",
        });
        let notice = notice("t:l", &status);
        assert_eq!(notice["agentPendingPrompt"]["question"], "用哪个数据库？");
        assert_eq!(notice["notificationId"], "agent:t:l");
    }
}
