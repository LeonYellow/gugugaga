//! Chats: conversations with an agent that the interface draws itself instead of a terminal.
//!
//! A chat is its journal and, while it is used, the agent's program behind a [`driver::Driver`]. The
//! program is started by the first message and may end at any time; the conversation goes on with the
//! next one. The names and shapes the interface expects are in `src/shared/agent-session`.

pub(crate) mod acp;
pub mod activity;
pub mod checkpoints;
mod claude;
mod codex;
pub mod driver;
pub(crate) use codex::generated_image;
pub(crate) use driver::image_ref;
pub mod goal;
mod helpers;
mod journal;
pub mod models;
pub mod overflow;
mod process;
pub mod rest;
mod rpc;
mod served;
mod servers;
mod session;
mod steer;

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::{runtime::Stream, wire, Answer, Backend, Document};
use crate::host::lock;
use session::Chat;

/// Synthetic workspace id for standalone ChatGPT/Claude-style global chats.
pub const GLOBAL_WORKSPACE: &str = "__global__";

pub struct Chats {
    /// What is known of each chat without opening its journal.
    about: Document,
    /// Live and cached model lists per agent.
    pub models: models::Catalog,
    folder: PathBuf,
    open: Mutex<HashMap<String, Arc<Chat>>>,
}

impl Chats {
    pub fn open(state: &Path) -> Self {
        served::settle(state);
        Self {
            about: Document::open(state, "chats", || json!({})),
            models: models::Catalog::open(state),
            folder: state.join("chats"),
            open: Mutex::default(),
        }
    }

    pub fn flush(&self) {
        self.about.flush();
        self.models.flush();
    }

    /// What to start Codex with outside of a chat, so that it knows the same models as in one.
    pub fn codex_arguments(folder: &str) -> Vec<String> {
        served::codex_arguments(Some(folder))
    }

    /// Ends every agent, as the app itself ends.
    pub fn stop(&self) {
        for chat in lock(&self.open).values() {
            chat.stop();
        }
    }

    /// Stops idle/warmed chat drivers and clears stale provider threads when a custom model
    /// provider is saved, edited, deleted, scanned, or bound/unbound, so the very next turn
    /// launches cleanly against the updated provider configuration.
    pub fn reset_agent_drivers(&self, agents: &[String], provider_id: Option<&str>) {
        let open_chats: Vec<Arc<Chat>> = lock(&self.open).values().cloned().collect();
        for chat in open_chats {
            let matches_agent = agents.iter().any(|ag| ag == &chat.agent());
            let matches_provider =
                provider_id.is_some_and(|pid| chat.active_provider_id().as_deref() == Some(pid));
            if matches_agent || matches_provider {
                chat.reset_provider_driver();
            }
        }
    }
    /// Ends the agents of a workspace that goes to sleep, and names their chats.
    pub fn sleep(&self, workspace: &str) -> Vec<String> {
        let all: Vec<_> = lock(&self.open)
            .iter()
            .map(|(id, chat)| (id.clone(), Arc::clone(chat)))
            .collect();
        all.into_iter()
            .filter(|(_, chat)| chat.workspace() == workspace && chat.halt())
            .map(|(id, _)| id)
            .collect()
    }

    fn find(&self, backend: &Backend, id: &str) -> Result<Arc<Chat>, String> {
        let mut open = lock(&self.open);
        if let Some(chat) = open.get(id) {
            return Ok(Arc::clone(chat));
        }
        let about = self.about.read()[id].clone();
        if about.is_null() {
            return Err("structured_agent_session_not_found".into());
        }
        let chat = Chat::open(backend, id, about, &self.folder);
        open.insert(id.to_owned(), Arc::clone(&chat));
        Ok(chat)
    }

    fn save(&self, id: &str, about: Value) {
        self.about.change(|all| all[id] = about);
    }

    /// The agent, the name and the workspace of a chat.
    pub fn about(&self, id: &str) -> Value {
        self.about.read()[id].clone()
    }

    /// Creates a new chat tab right beside `previous_id` and dispatches a continued message into it.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_continuation(
        &self,
        backend: &Backend,
        previous_id: &str,
        workspace: &str,
        agent: &str,
        options: Value,
        new_title: &str,
        old_title: &str,
        pct: u64,
        message_id: &str,
        params: &Value,
        handoff_prompt: String,
    ) -> Result<String, String> {
        let id = super::new_id();
        let about = json!({
            "workspace": workspace,
            "agent": agent,
            "created": super::now(),
            "name": new_title,
            "named": false,
            "options": options,
        });
        self.save(&id, about);
        let chat = self.find(backend, &id)?;
        let previous_tab = format!("structured-agent-session-{previous_id}");
        let new_tab = format!("structured-agent-session-{id}");
        if backend.layout.tab(workspace, &previous_tab).is_some() {
            let command = json!({
                "type": "openAgentSessionTab",
                "workspace": workspace,
                "tabId": new_tab,
                "sessionId": id,
                "agent": agent,
                "afterTabId": previous_tab,
            });
            backend.layout.apply(backend, &command);
            super::tabs::focus_chat_tab(backend, workspace, &new_tab);
        }
        chat.publish_status();
        chat.accept_handoff(message_id, params, handoff_prompt, old_title, pct);
        Ok(id)
    }

    /// The state of a chat that is open.
    pub fn summary(&self, id: &str) -> Option<Value> {
        let chat = lock(&self.open).get(id).cloned()?;
        Some(chat.summary())
    }

    pub fn summaries(&self, backend: &Backend) -> Vec<Value> {
        let ids: Vec<String> = match self.about.read().as_object() {
            Some(all) => all.keys().cloned().collect(),
            None => Vec::new(),
        };
        let chats = ids.iter().filter_map(|id| self.find(backend, id).ok());
        chats.map(|chat| chat.summary()).collect()
    }
}

/// SHA-256 digest helper shared within `chat/`.
pub(crate) fn session_digest(text: &str) -> String {
    session::digest(text)
}

/// What the interface calls the place where a chat is shown, whichever tab that is.
pub fn pane_key(id: &str) -> String {
    let hash = session::digest(id);
    let leaf = [
        &hash[..8],
        &hash[8..12],
        &format!("4{}", &hash[13..16]),
        &format!("a{}", &hash[17..20]),
        &hash[20..32],
    ];
    format!("structured-agent-session-{id}:{}", leaf.join("-"))
}

fn catalogue() -> Vec<Value> {
    let mut all = vec![
        json!({ "agent": "claude", "capabilities": {
            "rewind": true, "compact": true, "compactInstructions": true, "mcpServers": false,
            "threadGoal": false, "contextUsage": true, "imagePrompts": true, "steering": "inject",
            "approvalEnforcement": "provider",
        } }),
        json!({ "agent": "codex", "capabilities": {
            "rewind": true, "compact": true, "mcpServers": false, "threadGoal": false,
            "contextUsage": true, "imagePrompts": true, "steering": "inject",
            "approvalEnforcement": "provider",
        } }),
    ];
    all.extend(acp::agents().map(|agent| {
        json!({ "agent": agent, "capabilities": {
            "rewind": true, "compact": false, "mcpServers": false, "threadGoal": false,
            "contextUsage": true, "imagePrompts": true, "steering": "queue",
            "approvalEnforcement": "gugugaga",
        } })
    }));
    all
}

fn is_installed(backend: &Backend, agent: &str) -> bool {
    let fallback = match agent {
        "claude" | "codex" => Some(agent),
        other => acp::command_of(other),
    };
    super::installed::is_agent_installed(backend, agent, fallback)
}

/// What an agent in a chat can be told it may do by itself.
pub fn permissions(agent: &str) -> Vec<&'static str> {
    let decides = match agent {
        "claude" | "codex" => true,
        other => acp::decides(other),
    };
    let mut ways = vec!["ask", "accept-edits", "auto", "full-access"];
    ways.retain(|it| match *it {
        "accept-edits" => agent != "codex",
        "auto" => decides,
        _ => true,
    });
    ways
}

/// What an agent may do without asking in a new chat.
pub fn permission(backend: &Backend, agent: &str) -> String {
    let own = backend.preferences.setting("agentPermissionOverrides");
    let general = backend.preferences.setting("agentPermissionDefault");
    let chosen = own[agent].as_str().or_else(|| general.as_str());
    chosen.unwrap_or("full-access").to_owned()
}

fn create(backend: &Backend, params: &Value) -> Answer {
    let chats = &backend.chats;
    let id = params["envelope"]["sessionId"].as_str().unwrap_or_default();
    let agent = params["agent"].as_str().unwrap_or_default();
    if id.is_empty() || agent.is_empty() {
        return Err("invalid_params".into());
    }
    if chats.about.read()[id].is_null() {
        let workspace = params["worktree"]
            .as_str()
            .or_else(|| params["location"]["workspaceId"].as_str());
        let workspace = workspace.unwrap_or_default().trim_start_matches("id:");
        let mut options = params["options"].as_object().cloned().unwrap_or_default();
        options
            .entry("permissionMode")
            .or_insert_with(|| json!(permission(backend, agent)));
        // What the user chose for all of its kind, unless this one is to be otherwise.
        let settings = backend.preferences.settings();
        let usual = super::launches::chat_options(&settings, agent, &Value::Null);
        for (name, value) in usual.as_object().into_iter().flatten() {
            options.entry(name).or_insert_with(|| value.clone());
        }
        // Null stands for a choice that is left to the agent.
        options.retain(|_, value| !value.is_null());
        let mut about = json!({
            "workspace": workspace, "agent": agent, "created": super::now(), "options": options,
        });
        if let Some(cw) = params["contextWorkspace"]
            .as_str()
            .filter(|s| !s.is_empty())
        {
            about["contextWorkspace"] = json!(cw);
        }
        if let Some(cf) = params["contextFolder"].as_str().filter(|s| !s.is_empty()) {
            about["contextFolder"] = json!(cf);
        }
        if let Some(forked) = params["forkedFrom"].as_str().filter(|s| !s.is_empty()) {
            about["forkedFrom"] = json!(forked);
        }
        if let Some(name) = params["name"]
            .as_str()
            .or_else(|| params["title"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            about["name"] = json!(name);
            about["named"] = json!(params["named"] != false);
        }
        if params["resumeFrom"].is_object() {
            super::history::seed_resumed_chat(
                backend,
                &chats.folder,
                id,
                agent,
                &mut about,
                &params["resumeFrom"],
            );
        }
        chats.save(id, about);
    }
    let chat = chats.find(backend, id)?;
    // The interface opens the tab itself; other callers leave that to us.
    let tab = format!("structured-agent-session-{id}");
    if chat.workspace() != GLOBAL_WORKSPACE
        && backend.layout.tab(&chat.workspace(), &tab).is_none()
        && params["surfaceTab"] != false
    {
        let command = json!({
            "type": "openAgentSessionTab", "workspace": chat.workspace(), "tabId": tab,
            "sessionId": id, "agent": agent,
        });
        backend.layout.apply(backend, &command);
    }
    let mut value = json!({
        "sessionId": id,
        "fence": chat.fence(),
        "page": chat.page("tail", &Value::Null, None),
        "unconfirmedClientMessageIds": [],
        "tabId": tab,
    });
    chat.publish_status();
    let first = &params["firstMessage"];
    if first.is_object() {
        let mut message = first.clone();
        message["envelope"] = json!({ "clientOperationId": first["clientMessageId"] });
        value["firstMessage"] = chat.send(&message)?["submission"].clone();
    } else {
        chat.warm();
    }
    Ok(chat.did(value))
}

/// Starts to follow a chat, or the list of them.
pub fn subscribe(backend: &Backend, stream: &Stream) -> Option<Result<(), String>> {
    stream
        .method
        .starts_with("agentSession.")
        .then(|| begin(backend, stream))
}

fn begin(backend: &Backend, stream: &Stream) -> Result<(), String> {
    match stream.method.as_str() {
        "agentSession.subscribe" => {
            let id = stream.params["sessionId"].as_str().unwrap_or_default();
            backend.chats.find(backend, id)?.follow(stream);
        }
        "agentSession.subscribeStatus" => {
            let sessions = backend.chats.summaries(backend);
            let names = sessions.iter().map(|it| {
                json!({
                    "sessionId": it["sessionId"], "conversationName": it["conversationName"],
                    "agent": it["agent"], "forkedFrom": it["forkedFrom"],
                })
            });
            let piece = json!({
                "type": "snapshot", "namingActiveSessionIds": [],
                "conversationNames": names.collect::<Value>(), "sessions": sessions,
            });
            backend.runtime.begin(backend, stream, &piece);
        }
        "agentSession.subscribeTurnCompletions" => backend.runtime.follow(stream),
        _ => return Err("structured_agent_session_unsupported".into()),
    }
    Ok(())
}

pub fn answer(backend: &Backend, method: &str, params: &Value) -> Option<Answer> {
    let method = method.strip_prefix("agentSession.")?;
    Some(call(backend, method, params))
}

fn call(backend: &Backend, method: &str, params: &Value) -> Answer {
    let chats = &backend.chats;
    match method {
        "agents" => return Ok(json!({ "agents": catalogue() })),
        "createSupport" => {
            let agent = params["agent"].as_str().unwrap_or_default();
            return Ok(if is_installed(backend, agent) {
                json!({ "supported": true, "seedOptions": { "permissionMode": permission(backend, agent) } })
            } else {
                json!({ "supported": false, "reason": "programMissing" })
            });
        }
        "modelCatalog" => {
            return Ok(chats.models.read(backend, params));
        }
        "allModels" => {
            let relist = params["relist"] == true || params["forceRefresh"] == true;
            let mut entries = Vec::new();
            for item in catalogue() {
                let agent = item["agent"].as_str().unwrap_or_default();
                if agent.is_empty() || !is_installed(backend, agent) {
                    continue;
                }
                let catalog = chats.models.read(
                    backend,
                    &json!({
                        "agent": agent,
                        "waitForListing": false,
                        "relist": relist,
                    }),
                );
                let mut entry = json!({
                    "agent": agent,
                    "models": catalog["models"].as_array().cloned().unwrap_or_default(),
                    "listingInProgress": catalog["listingInProgress"] == true,
                });
                if let Some(err) = catalog["error"].as_str().filter(|s| !s.is_empty()) {
                    entry["error"] = json!(err);
                }
                entries.push(entry);
            }
            return Ok(json!({ "agents": entries }));
        }
        "create" | "ensure" => return create(backend, params),
        "fork" => return chats.fork_chat(backend, params),
        "restartLaunchSettled" => return Ok(json!({ "sessions": [] })),
        "restartResumable" | "restartResumableDismiss" => {
            return Ok(json!({ "sessions": [], "failed": [] }));
        }
        "hold" => {
            // Somebody looks at it, and will likely write.
            let id = params["sessionId"].as_str().unwrap_or_default();
            if let Ok(chat) = chats.find(backend, id) {
                chat.warm();
            }
            return Ok(json!({ "held": true }));
        }
        "release" => return Ok(json!({ "released": true })),
        "acknowledgeAttention" => return Ok(json!({ "acknowledged": true })),
        "liveTextShown" | "unsubscribe" | "reveal" => return Ok(wire::undefined()),
        "sleepWorkspace" => {
            let workspace = params["workspaceId"].as_str().unwrap_or_default();
            return Ok(json!({ "stoppedSessionIds": chats.sleep(workspace) }));
        }
        _ => {}
    }
    let id = params["sessionId"]
        .as_str()
        .or_else(|| params["envelope"]["sessionId"].as_str());
    let id = id.unwrap_or_default();
    let chat = chats.find(backend, id)?;
    match method {
        "send" => chat.send(params).map(|value| chat.did(value)),
        "cancel" => {
            let value = chat.cancel(params);
            Ok(chat.did(value))
        }
        "respondToApproval" => {
            let option = params["optionId"].as_str().unwrap_or_default();
            let words = params["feedback"].as_str();
            chat.decide(params["itemId"].as_str().unwrap_or_default(), option, words)
                .map(|value| chat.did(value))
        }
        "respondToQuestion" => {
            let answers = params["answers"].as_array().cloned().unwrap_or_default();
            chat.reply(params["itemId"].as_str().unwrap_or_default(), &answers)
                .map(|value| chat.did(value))
        }
        "setOption" => {
            let (key, value) = (params["key"].as_str(), params["value"].as_str());
            let changed = chat.set_option(key.unwrap_or_default(), value.unwrap_or_default());
            Ok(chat.did(changed))
        }
        "switchModel" => {
            let agent = params["agent"].as_str().unwrap_or_default();
            let model = params["model"].as_str();
            let effort = params["effort"].as_str();
            chat.switch_model(agent, model, effort)
                .map(|value| chat.did(value))
        }
        "setContext" => {
            let ws = params["workspaceId"].as_str();
            let folder = params["folderPath"].as_str();
            chat.set_context(ws, folder).map(|value| chat.did(value))
        }
        "moveToWorkspace" => {
            let ws = params["workspaceId"].as_str().unwrap_or_default();
            chat.move_to_workspace(ws).map(|value| chat.did(value))
        }
        "setGoal" => chat.set_goal(params).map(|value| chat.did(value)),
        "stopGoal" => chat.stop_goal().map(|value| chat.did(value)),
        "previewRewind" => chat.preview_rewind(params),
        "rewind" => chat.rewind(params).map(|value| chat.did(value)),
        "rerun" => chat.rerun(params).map(|value| chat.did(value)),
        "btw" => chat.btw(params),
        "setTargetSelection" => Ok(chat.did(json!({ "stagedTargetSelection": null }))),
        "options" => {
            let agent = chat.agent();
            let offered = chats
                .models
                .read(backend, &json!({ "agent": agent, "waitForListing": false }));
            Ok(chat.options(&offered))
        }
        "commands" => Ok(chat.commands()),
        "history" => Ok(json!({ "ok": true, "page": chat.page(
            params["direction"].as_str().unwrap_or("tail"),
            &params["cursor"],
            params["limit"].as_u64(),
        ) })),
        "currentRequests" => Ok(chat.current_requests()),
        "item" => chat.item(params["itemId"].as_str().unwrap_or_default()),
        "conversationOutline" => Ok(chat.outline()),
        "find" => Ok(chat.find(params)),
        "rename" => {
            chat.rename(params["name"].as_str().or_else(|| params["title"].as_str()));
            Ok(json!({ "renamed": true }))
        }
        "conversationCommand" => {
            let instructions = params["instructions"].as_str().unwrap_or_default();
            chat.command(params["command"].as_str().unwrap_or_default(), instructions)
                .map(|value| chat.did(value))
        }
        "queuedMessageDelete"
        | "queuedMessageSend"
        | "queuedMessageUpdate"
        | "queuedMessageMove"
        | "queuedMessagesResume"
        | "queuedMessagesSendAll"
        | "queuedMessageEditHold" => chat.queue(method, params).map(|value| chat.did(value)),
        "close" => {
            chat.stop();
            lock(&chats.open).remove(id);
            Ok(json!({ "closed": true }))
        }
        "delete" => {
            let purge_native = params["purgeNative"] == true;
            let provider_sid = chats.about.read()[id]["providerSession"]["id"]
                .as_str()
                .map(ToOwned::to_owned);
            chat.stop();
            chat.remove_files();
            if purge_native {
                if let Some(psid) = provider_sid.as_deref().filter(|s| !s.is_empty()) {
                    purge_native_session_transcript(backend, psid);
                }
            }
            lock(&chats.open).remove(id);
            chats.about.change(|all| {
                if let Some(all) = all.as_object_mut() {
                    all.remove(id);
                }
            });
            let removed = json!({ "type": "removed", "sessionIds": [id] });
            backend
                .runtime
                .publish(backend, "agentSession.subscribeStatus", &removed);
            Ok(json!({ "deleted": true, "purgedNative": purge_native }))
        }
        "handoffStatus" => Ok(json!({ "status": "none" })),
        "accountUsage" => Ok(Value::Null),
        "signInEnv" => Ok(json!({ "env": {} })),
        "mcp" => Ok(json!({ "servers": [] })),
        "continuationContext" => Ok(chat.continuation_context()),
        _ => Err(format!("agentSession.{method} is not available yet")),
    }
}

/// Safely removes matching Claude/Codex native `.jsonl` transcript files (and Claude's companion
/// folder) when deep-deleting a session, respecting `CODEX_HOME` and evicting them from the index.
fn purge_native_session_transcript(backend: &Backend, provider_sid: &str) {
    if provider_sid.is_empty()
        || provider_sid.contains('/')
        || provider_sid.contains('\\')
        || provider_sid.contains("..")
    {
        return;
    }
    let home = &backend.home;
    if home.as_os_str().is_empty() {
        return;
    }
    let mut roots = vec![home.join(".claude/projects"), home.join(".codex/sessions")];
    if let Some(custom_codex) = super::installed::custom_codex_home(home, None) {
        let sess = custom_codex.join("sessions");
        if !roots.contains(&sess) {
            roots.push(sess);
        }
    }
    let target_jsonl = format!("{provider_sid}.jsonl");
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        let is_claude = root.ends_with(".claude/projects");
        let mut stack = vec![root];
        let mut visited = 0usize;
        while let Some(dir) = stack.pop() {
            visited += 1;
            if visited > 512 {
                break;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for ent in entries.flatten() {
                let p = ent.path();
                if p.is_dir() {
                    stack.push(p);
                } else if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                    if name == target_jsonl
                        || (name.ends_with(".jsonl") && name.contains(provider_sid))
                    {
                        if std::fs::remove_file(&p).is_ok() {
                            backend.history.evict(&p.to_string_lossy());
                        }
                        if is_claude {
                            if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                                let comp = dir.join(stem);
                                if comp.is_dir()
                                    && !std::fs::symlink_metadata(&comp)
                                        .is_ok_and(|m| m.file_type().is_symlink())
                                {
                                    let _ = std::fs::remove_dir_all(&comp);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
