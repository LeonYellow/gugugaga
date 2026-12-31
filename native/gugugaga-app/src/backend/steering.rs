//! Terminals and agents as other programs steer them: the `gugugaga` command, and agents that start
//! other agents. An agent that starts another hears when it is done.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::chat::Chats;
use super::launches::{self as recipe, Launch};
use super::layout::Place;
use super::{new_id, terminals, Answer, Backend, Call, Reply};
use crate::host::lock;

/// How long an agent may take to show that it reads what is typed.
const READY: Duration = Duration::from_secs(30);
/// The same when its workspace is set up first, which may fetch a lot.
const READY_AFTER_SETUP: Duration = Duration::from_secs(30 * 60);
/// Programs take pasted text apart from the Enter that follows only when there is a pause.
const PAUSE: Duration = Duration::from_millis(400);

#[derive(Default)]
pub struct Steering {
    /// Who wants to hear when the agent in a pane is done.
    listeners: Mutex<HashMap<String, String>>,
    /// Who wants to hear when a structured chat finishes its turn (`chat_id -> (caller_id, saw_working)`).
    chat_listeners: Mutex<HashMap<String, (String, bool)>>,
    /// What waits for an agent to finish its own turn.
    letters: Mutex<HashMap<String, Vec<String>>>,
}

struct Terminal {
    place: Place,
    id: String,
}

fn all(backend: &Backend) -> Vec<Terminal> {
    backend
        .layout
        .bound()
        .into_iter()
        .map(|(place, id)| Terminal { place, id })
        .collect()
}

/// A terminal by its handle, its pane, or its tab.
fn terminal(backend: &Backend, params: &Value) -> Result<Terminal, String> {
    let name = params["terminal"].as_str().unwrap_or_default();
    let found = all(backend).into_iter().find(|it| {
        terminals::handle(&it.place) == name
            || it.place.key() == name
            || it.place.tab == name
            || it.id == name
    });
    found.ok_or_else(|| {
        if name.is_empty() {
            "Name a terminal with --terminal <handle>. See terminal list.".into()
        } else {
            format!("terminal_not_found: No terminal {name}. See terminal list.")
        }
    })
}

/// The workspace of a call. Without one, that of the caller.
fn workspace(backend: &Backend, params: &Value) -> Result<String, String> {
    let selector = params["worktree"]
        .as_str()
        .ok_or("Name a workspace with --worktree <selector>.")?;
    let folder = selector.strip_prefix("id:").unwrap_or(selector);
    if folder.starts_with("folder:") && backend.workspace_folder(folder).is_some() {
        return Ok(folder.to_owned());
    }
    let workspace = backend.projects.named_workspace(selector)?;
    Ok(workspace["id"].as_str().unwrap_or_default().to_owned())
}

fn describe(backend: &Backend, terminal: &Terminal, running: &[Value], agents: &[Value]) -> Value {
    let about = running
        .iter()
        .find(|it| it["terminal"] == terminal.id.as_str())
        .cloned()
        .unwrap_or_default();
    let agent = agents
        .iter()
        .find(|it| it["paneKey"] == terminal.place.key())
        .cloned()
        .unwrap_or_default();
    let label = backend
        .layout
        .read()
        .get(&terminal.place.workspace)
        .and_then(|it| {
            it.tab(&terminal.place.tab)
                .and_then(|tab| tab.label().map(str::to_owned))
        });
    json!({
        "handle": terminals::handle(&terminal.place),
        "worktree": terminal.place.workspace,
        "tab": terminal.place.tab,
        "name": label,
        "title": about["title"],
        "folder": about["folder"],
        "agent": agent["agentType"],
        "state": agent["state"],
    })
}

fn list(backend: &Backend, params: &Value) -> Answer {
    let own = if params["worktree"].is_string() {
        Some(workspace(backend, params)?)
    } else {
        None
    };
    let (running, agents) = (backend.terminals.list(backend), backend.agents.all());
    let wanted = all(backend)
        .into_iter()
        .filter(|it| own.as_ref().is_none_or(|own| *own == it.place.workspace));
    Ok(
        json!({ "terminals": wanted.map(|it| describe(backend, &it, &running, &agents)).collect::<Vec<_>>() }),
    )
}

/// Types text as if pasted, and then Enter if asked.
fn type_in(backend: &Backend, id: &str, text: &str, enter: bool) {
    let pastes = backend
        .terminals
        .look(backend, id, 1)
        .is_ok_and(|it| it["takesPastes"] == true);
    if !text.is_empty() {
        let text = text.replace("\r\n", "\n").replace('\n', "\r");
        let marked = pastes && (text.contains('\r') || text.len() > 1);
        let text = if marked {
            format!("\x1b[200~{text}\x1b[201~")
        } else {
            text
        };
        backend.terminals.write(backend, id, &text);
    }
    if enter {
        if !text.is_empty() {
            std::thread::sleep(PAUSE);
        }
        backend.terminals.write(backend, id, "\r");
    }
}

/// Waits until a program has stopped drawing and takes pasted text.
fn is_ready(backend: &Backend, id: &str, limit: Duration) -> bool {
    let start = Instant::now();
    let mut last = (0, Instant::now());
    while start.elapsed() < limit {
        let Ok(now) = backend.terminals.look(backend, id, 1) else {
            return false;
        };
        let sequence = now["sequence"].as_u64().unwrap_or(0);
        if sequence != last.0 {
            last = (sequence, Instant::now());
        } else if now["takesPastes"] == true && last.1.elapsed() > Duration::from_millis(1200) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// Opens a terminal tab, with an agent in it if one is given. Whoever asks may say which names the
/// tab and its pane get, and in which group it goes.
fn open(
    backend: &Backend,
    workspace: &str,
    params: &Value,
    agent: Option<(&str, &Launch)>,
) -> Result<Terminal, String> {
    let named = |name: &str| params[name].as_str().map_or_else(new_id, Into::into);
    let mut tab = json!({
        "type": "createTerminalTab", "workspace": workspace, "title": params["title"],
        "tabId": named("tabId"), "leafId": named("leafId"),
    });
    for name in ["groupId", "index", "quickCommandLabel"] {
        if let Some(value) = params.get(name) {
            tab[name] = value.clone();
        }
    }
    let mut request = json!({ "command": params["command"], "env": params["env"] });
    if let Some((agent, launch)) = agent {
        tab["creation"] = json!({ "launchAgent": agent });
        let env = {
            let mut env = launch.env.clone();
            env.extend(params["env"].as_object().cloned().unwrap_or_default());
            env
        };
        let mut command = with_models(backend, workspace, &launch.command);
        // Something that has to be done first, such as setting the workspace up.
        if let Some(first) = params["after"].as_str() {
            command = format!("{first} && {command}");
        }
        request = json!({
            "command": command, "env": env,
            "launchAgent": agent, "launchConfig": launch.config, "launchToken": new_id(),
            "prompt": params["prompt"],
        });
    }
    request["windowTabCreate"] = tab;
    let made = backend.terminals.create(backend, &request)?;
    let text = |name: &str| {
        made["terminal"][name]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    let place = backend
        .layout
        .pane(&text("paneKey"))
        .ok_or("The terminal did not open")?;
    if params["focus"] == true {
        show(backend, &place);
    }
    Ok(Terminal {
        place,
        id: text("ptyId"),
    })
}

fn show(backend: &Backend, place: &Place) {
    let focus = json!([{
        "tabId": place.tab, "worktreeId": place.workspace, "leafId": place.leaf, "paneKey": place.key(),
        "userInitiated": true,
    }]);
    backend.emit_all(
        "ui:activateWorktree",
        &json!([{ "worktreeId": place.workspace }]),
    );
    backend.emit_all("ui:focusTerminal", &focus);
}

fn wait(backend: &Backend, params: &Value) -> Answer {
    let limit = Duration::from_millis(
        params["timeoutMs"]
            .as_u64()
            .unwrap_or(60_000)
            .min(3_600_000),
    );
    let start = Instant::now();
    let target = terminal(backend, params)?;
    let reached =
        |met: bool| json!({ "reached": met, "terminal": terminals::handle(&target.place) });
    let what = params["for"].as_str().unwrap_or("tui-idle");
    loop {
        let agent = backend
            .agents
            .all()
            .into_iter()
            .find(|it| it["paneKey"] == target.place.key());
        let met = match what {
            "exit" => !all(backend).iter().any(|it| it.id == target.id),
            "text" => {
                let wanted = params["text"].as_str().unwrap_or_default();
                let seen = backend.terminals.look(backend, &target.id, 500)?;
                seen["text"].as_str().is_some_and(|it| it.contains(wanted))
            }
            _ => match &agent {
                Some(agent) => agent["state"] != "working" && agent["state"] != "starting",
                None => is_ready(backend, &target.id, Duration::from_secs(2)),
            },
        };
        if met || start.elapsed() > limit {
            let mut done = reached(met);
            if let Some(agent) = agent {
                done["state"] = agent["state"].clone();
                done["said"] = agent["lastAssistantMessage"].clone();
            }
            return Ok(done);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn with_terminal(backend: &Backend, action: &str, params: &Value) -> Option<Answer> {
    let text = params["text"].as_str().unwrap_or_default();
    let work = || -> Answer {
        match action {
            "list" => list(backend, params),
            "create" => {
                let own = workspace(backend, params)?;
                let made = open(backend, &own, params, None)?;
                Ok(json!({ "handle": terminals::handle(&made.place), "worktree": own }))
            }
            _ => {
                let target = terminal(backend, params)?;
                let done = json!({ "handle": terminals::handle(&target.place) });
                match action {
                    "show" => {
                        let running = backend.terminals.list(backend);
                        Ok(describe(backend, &target, &running, &backend.agents.all()))
                    }
                    "read" => {
                        let lines = if params["screen"] == true {
                            0
                        } else {
                            params["lines"].as_u64().unwrap_or(200)
                        };
                        let mut seen =
                            backend
                                .terminals
                                .look(backend, &target.id, lines as usize)?;
                        seen["handle"] = done["handle"].clone();
                        Ok(seen)
                    }
                    "send" => {
                        if params["interrupt"] == true {
                            backend.terminals.write(backend, &target.id, "\x03");
                            std::thread::sleep(PAUSE);
                        }
                        type_in(backend, &target.id, text, params["enter"] == true);
                        Ok(done)
                    }
                    "wait" => wait(backend, params),
                    "split" => {
                        let split = backend.terminals.split(backend, &json!({
                            "pane": { "worktreeId": target.place.workspace, "tabId": target.place.tab, "leafId": target.place.leaf },
                            "newLeafId": new_id(), "direction": params["direction"].as_str().unwrap_or("vertical"),
                            "command": params["command"],
                        }))?;
                        Ok(json!({ "handle": split["split"]["handle"] }))
                    }
                    "rename" | "close" => {
                        let command = if action == "close" {
                            json!({ "type": "closePane", "workspace": target.place.workspace, "tabId": target.place.tab, "leafId": target.place.leaf })
                        } else {
                            json!({ "type": "setTabProps", "workspace": target.place.workspace, "tabId": target.place.tab, "props": { "customLabel": params["title"] } })
                        };
                        let (reply, effects) = backend.layout.apply(backend, &command);
                        backend.terminals.carry_out(backend, effects);
                        if reply["ok"] == true {
                            Ok(done)
                        } else {
                            Err(reply["code"].as_str().unwrap_or("refused").into())
                        }
                    }
                    _ => {
                        show(backend, &target.place);
                        Ok(done)
                    }
                }
            }
        }
    };
    let known = [
        "list", "create", "show", "read", "send", "wait", "split", "rename", "close", "focus",
    ];
    known.contains(&action).then(work)
}

/// An agent in a terminal, or a chat, as one line of a list.
fn agents(backend: &Backend, own: Option<&str>) -> Vec<Value> {
    let in_terminals = backend.agents.all().into_iter().map(|it| json!({
        "id": it["terminalHandle"], "kind": "terminal", "agent": it["agentType"], "state": it["state"],
        "worktree": it["worktreeId"], "prompt": it["prompt"], "said": it["lastAssistantMessage"],
        "tool": it["toolName"],
    }));
    let chats = backend.chats.overview(backend);
    in_terminals
        .chain(chats)
        .filter(|it| own.is_none_or(|own| it["worktree"] == own))
        .collect()
}

fn agent(backend: &Backend, id: &str) -> Result<Value, String> {
    let found = agents(backend, None).into_iter().find(|it| it["id"] == id);
    found.ok_or_else(|| format!("agent_not_found: No agent {id}. See agent list."))
}

/// How to start an agent the way the user set it up.
fn plan(
    backend: &Backend,
    agent: &str,
    params: &Value,
    prompt: Option<&str>,
) -> Result<Launch, String> {
    let model = params["model"].as_str();
    if !recipe::is_known(agent) {
        return Err(format!("There is no agent {agent}. See agent installed."));
    }
    if model.is_some() && !recipe::takes_model(agent) {
        return Err(format!("{agent} cannot be told which model to use."));
    }
    let mut setup = json!({ "resume": params["resume"], "fork": params["fork"] });
    if let Some(model) = model {
        setup["launchPreferences"]["model"] = json!(model);
    }
    // Null leaves it to the agent, whatever the user usually wants.
    if let Some(effort) = params.get("effort") {
        setup["launchPreferences"]["options"] = json!({ "effort": effort });
    }
    if let Some(perm) = params["permission"]
        .as_str()
        .or_else(|| params["permissionMode"].as_str())
    {
        setup["launchPreferences"]["permissionMode"] = json!(perm);
    }
    let settings = backend.preferences.settings();
    let prompt = prompt.unwrap_or_default();
    let mut launched = recipe::launch(&settings, agent, &setup, prompt);
    for (k, v) in backend
        .model_providers
        .env_for_agent_model(backend, agent, model)
    {
        launched.env.entry(k).or_insert(json!(v));
    }
    Ok(launched)
}

fn quote_shell_arg(arg: &str) -> String {
    let plain = !arg.is_empty()
        && arg.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':' | '=' | '+')
        });
    if plain {
        return arg.to_owned();
    }
    #[cfg(windows)]
    {
        format!("\"{}\"", arg.replace('"', "\\\""))
    }
    #[cfg(not(windows))]
    {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

/// Codex on this computer, as the user starts it usually, is told of the models its provider has
/// besides those in its own list. A command of the user's own is left as it is.
fn with_models(backend: &Backend, workspace: &str, command: &str) -> String {
    let rest = command.strip_prefix("codex");
    let Some(rest) = rest.filter(|it| it.is_empty() || it.starts_with(' ')) else {
        return command.to_owned();
    };
    let bound_args = backend.model_providers.codex_args_for(backend);
    let more = if !bound_args.is_empty() {
        bound_args
    } else {
        let folder = backend.workspace_folder(workspace).unwrap_or_default();
        Chats::codex_arguments(&folder)
    };
    let words: Vec<String> = more.iter().map(|it| quote_shell_arg(it)).collect();
    if words.is_empty() {
        return command.to_owned();
    }
    format!("codex {}{rest}", words.join(" "))
}

/// How to start the agent that was in a pane when its terminal ended, in the same conversation.
pub fn again(backend: &Backend, place: &Place, record: &Value) -> Option<terminals::Launch> {
    let (agent, session) = (record["agentType"].as_str()?, &record["providerSession"]);
    let id = session["id"].as_str()?;
    recipe::resuming(agent, id)?;
    let plan = plan(backend, agent, &json!({ "resume": id }), None).ok()?;
    let launched =
        json!({ "launchAgent": agent, "launchConfig": plan.config, "launchToken": new_id() });
    backend.agents.launched(place, &launched);
    // Agents look for conversations by the folder they were held in.
    let folder = session["cwd"].as_str().filter(|it| Path::new(it).is_dir());
    let is_far = backend.projects.connection(&place.workspace).is_some();
    let command = if is_far {
        plan.command
    } else {
        with_models(backend, &place.workspace, &plan.command)
    };
    Some(terminals::Launch {
        command: Some(command),
        env: plan.env,
        folder: folder.map(Into::into),
    })
}

/// Starts an agent, in a workspace that is there or in a new one.
fn start(backend: &Backend, params: &Value) -> Answer {
    let agent = match params["agent"].as_str() {
        Some(agent) => agent.to_owned(),
        None => {
            let own = backend.preferences.setting("defaultTuiAgent");
            own.as_str()
                .filter(|it| *it != "blank")
                .unwrap_or("claude")
                .to_owned()
        }
    };
    let prompt = params["prompt"].as_str().map(str::trim);
    let prompt = prompt.filter(|it| !it.is_empty());
    let plan = plan(backend, &agent, params, prompt)?;
    let wants_global = params["surface"] == "chat"
        && params["name"].is_null()
        && params["worktree"].as_str().is_none_or(|w| {
            let trimmed = w.trim();
            trimmed.is_empty()
                || trimmed == super::chat::GLOBAL_WORKSPACE
                || trimmed == format!("id:{}", super::chat::GLOBAL_WORKSPACE)
        });
    if wants_global {
        if let Some(prompt) = prompt {
            return backend
                .chats
                .begin(backend, &agent, super::chat::GLOBAL_WORKSPACE, prompt);
        }
    }
    let mut workspace = workspace(backend, params)?;
    if let Some(name) = params["name"].as_str() {
        let repo = workspace.split_once("::").map_or("", |it| it.0);
        let made = backend.request("worktrees:create", json!({
            "repoId": repo, "name": name, "baseBranch": params["baseBranch"], "displayName": params["title"],
            "cliProvenance": params["byCommand"],
        }))?;
        let id = made["worktree"]["id"]
            .as_str()
            .ok_or("The workspace could not be made")?;
        id.clone_into(&mut workspace);
        backend.emit_all("repos:changed", &json!([]));
    }
    if let (Some(prompt), true) = (prompt, params["surface"] == "chat") {
        return backend.chats.begin(backend, &agent, &workspace, prompt);
    }
    let made = open(backend, &workspace, params, Some((&agent, &plan)))?;
    let handle = terminals::handle(&made.place);
    if let Some(caller) = params["reportTo"].as_str() {
        lock(&backend.steering.listeners).insert(made.place.key(), caller.to_owned());
    }
    if let Some(prompt) = prompt.filter(|_| plan.typed) {
        let limit = if params["after"].is_string() {
            READY_AFTER_SETUP
        } else {
            READY
        };
        if !is_ready(backend, &made.id, limit) {
            return Err(format!("{agent} did not become ready, so it was not given the prompt. It is in terminal {handle}."));
        }
        type_in(backend, &made.id, prompt, true);
    }
    Ok(json!({ "id": handle, "agent": agent, "worktree": workspace }))
}

/// Gives an agent something to do now, or as soon as it has finished what it does.
fn tell(backend: &Backend, id: &str, text: &str) -> Answer {
    tell_with_origin(backend, id, text, None)
}

fn tell_with_origin(backend: &Backend, id: &str, text: &str, from_chat: Option<&str>) -> Answer {
    let agent = agent(backend, id)?;
    if agent["kind"] == "chat" {
        return backend.chats.tell_from(backend, id, text, from_chat);
    }
    let target = terminal(backend, &json!({ "terminal": id }))?;
    if agent["state"] == "done" {
        type_in(backend, &target.id, text, true);
        return Ok(json!({ "id": id, "delivered": true }));
    }
    lock(&backend.steering.letters)
        .entry(target.place.key())
        .or_default()
        .push(text.to_owned());
    Ok(
        json!({ "id": id, "delivered": false, "note": "It is working; it gets this when its turn ends." }),
    )
}

/// Registers `caller` to receive an automatic completion/attention letter when `chat_id` settles.
pub fn watch_chat(backend: &Backend, chat_id: &str, caller: &str, started_working: bool) {
    lock(&backend.steering.chat_listeners)
        .insert(chat_id.to_owned(), (caller.to_owned(), started_working));
}

/// Notifies any registered caller when a structured chat finishes a turn or pauses for user input.
pub fn chat_status_changed(backend: &Backend, chat_id: &str, summary: &Value) {
    let status = summary["status"].as_str();
    let report = {
        let mut map = lock(&backend.steering.chat_listeners);
        let Some(entry) = map.get_mut(chat_id) else {
            return;
        };
        if status == Some("working") {
            entry.1 = true;
            return;
        }
        if !entry.1 {
            return;
        }
        entry.1 = false;
        let caller = entry.0.clone();
        let said = summary["lastAssistantMessage"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let what = if status == Some("attention") {
            "waits for an answer"
        } else {
            "finished its turn"
        };
        Some((caller, what, said))
    };
    let Some((caller, what, said)) = report else {
        return;
    };
    let id = chat_id.to_owned();
    let own = backend.clone();
    std::thread::spawn(move || {
        let letter = format!("[GuguGaga] The chat {id} you started {what}.\n{said}");
        if let Err(error) = tell_with_origin(&own, &caller, &letter, Some(&id)) {
            eprintln!("[steering] {caller} was not told: {error}");
        }
    });
}

/// Whether another agent started the one in this pane and hears from it.
pub fn is_helper(backend: &Backend, pane: &str) -> bool {
    lock(&backend.steering.listeners).contains_key(pane)
}

/// An agent began or ended a turn: what waited for that can go out.
pub fn turned(backend: &Backend, pane: &str) {
    let steering = &backend.steering;
    let state = |pane: &str| {
        let row = backend
            .agents
            .all()
            .into_iter()
            .find(|it| it["paneKey"] == pane)?;
        Some((row["state"].as_str().unwrap_or_default().to_owned(), row))
    };
    let Some((now, row)) = state(pane) else {
        return;
    };
    if now == "working" || now == "starting" {
        return;
    }
    if now == "done" {
        let letters = lock(&steering.letters).remove(pane);
        if let (Some(letters), Some(place)) = (letters, backend.layout.pane(pane)) {
            let id = backend
                .layout
                .leaf(&place)
                .and_then(|it| it.pty)
                .unwrap_or_default();
            let own = backend.clone();
            std::thread::spawn(move || type_in(&own, &id, &letters.join("\n\n"), true));
        }
    }
    if row["turnStartedAt"].is_null() {
        // It has only just started, and nobody gave it anything to do yet.
        return;
    }
    let Some(caller) = lock(&steering.listeners).get(pane).cloned() else {
        return;
    };
    let said = row["lastAssistantMessage"].as_str().unwrap_or_default();
    let what = if now == "done" {
        "finished its turn"
    } else {
        "waits for an answer"
    };
    let id = row["terminalHandle"].as_str().unwrap_or_default();
    let letter = format!("[GuguGaga] The agent {id} you started {what}.\n{said}");
    let own = backend.clone();
    std::thread::spawn(move || {
        if let Err(error) = tell(&own, &caller, &letter) {
            eprintln!("[steering] {caller} was not told: {error}");
        }
    });
}

fn with_agent(backend: &Backend, action: &str, params: &Value) -> Option<Answer> {
    let id = params["id"].as_str().unwrap_or_default();
    let work = || -> Answer {
        match action {
            "list" => {
                let own = if params["worktree"].is_string() {
                    Some(workspace(backend, params)?)
                } else {
                    None
                };
                Ok(json!({ "agents": agents(backend, own.as_deref()) }))
            }
            "installed" => {
                let all = backend.request("preflight:detectAgents", Value::Null)?;
                Ok(
                    json!({ "agents": all, "default": backend.preferences.setting("defaultTuiAgent") }),
                )
            }
            "launch" => start(backend, params),
            "transcript" => {
                backend
                    .chats
                    .transcript(backend, id, params["limit"].as_u64().unwrap_or(80))
            }
            "answer" => backend.chats.respond(backend, id, params),
            "interrupt" => {
                if agent(backend, id)?["kind"] == "chat" {
                    return backend.chats.interrupt(backend, id);
                }
                let target = terminal(backend, &json!({ "terminal": id }))?;
                backend.terminals.write(backend, &target.id, "\x1b");
                Ok(json!({ "id": id }))
            }
            "show" => agent(backend, id),
            "send" => tell_with_origin(
                backend,
                id,
                params["text"].as_str().unwrap_or_default(),
                params["fromChat"].as_str(),
            ),
            "wait" => {
                if let Some(many) = params["ids"].as_str().filter(|s| !s.trim().is_empty()) {
                    let ids: Vec<String> = many
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .collect();
                    let limit_ms = params["timeoutMs"].as_u64().unwrap_or(600_000);
                    let any = params["any"] == true;
                    let start = Instant::now();
                    loop {
                        let all_now = agents(backend, None);
                        let snaps: Vec<Value> = ids
                            .iter()
                            .map(|tid| {
                                let found = all_now.iter().find(|a| a["id"] == tid.as_str());
                                let st =
                                    found.and_then(|a| a["state"].as_str()).unwrap_or("unknown");
                                let reached = st != "working" && st != "starting";
                                json!({
                                    "id": tid,
                                    "reached": reached,
                                    "state": st,
                                    "said": found.map(|a| &a["said"]).unwrap_or(&Value::Null),
                                })
                            })
                            .collect();
                        let done = if any {
                            snaps.iter().any(|s| s["reached"] == true)
                        } else {
                            snaps.iter().all(|s| s["reached"] == true)
                        };
                        if done || start.elapsed() >= Duration::from_millis(limit_ms) {
                            return Ok(json!({ "reached": done, "agents": snaps }));
                        }
                        std::thread::sleep(Duration::from_millis(200));
                    }
                }
                let about = agent(backend, id)?;
                if about["kind"] == "chat" {
                    return backend.chats.wait(
                        backend,
                        id,
                        params["timeoutMs"].as_u64().unwrap_or(600_000),
                    );
                }
                let mut wait_for = params.clone();
                wait_for["terminal"] = json!(id);
                wait_for["timeoutMs"] = json!(params["timeoutMs"].as_u64().unwrap_or(600_000));
                wait(backend, &wait_for)
            }
            _ => {
                let target = terminal(backend, &json!({ "terminal": id }))?;
                backend.terminals.stop(backend, &target.id);
                Ok(json!({ "id": id, "stopped": true }))
            }
        }
    };
    let known = [
        "list",
        "installed",
        "launch",
        "transcript",
        "answer",
        "interrupt",
        "show",
        "send",
        "wait",
        "stop",
    ];
    known.contains(&action).then(work)
}

/// The list of terminals in the settings, from which they can be ended.
pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let own = backend.clone();
    let args = call.arg(0).clone();
    match call.channel.as_str() {
        "pty:management:listSessions" => Reply::later(move || {
            let places = own.layout.bound();
            let sessions = own.terminals.list(&own).into_iter().map(|it| {
                let place = places.iter().find(|(_, id)| it["terminal"] == id.as_str()).map(|it| &it.0);
                json!({
                    "sessionId": it["terminal"], "incarnationId": it["incarnation"], "state": "running",
                    "shellState": "unsupported", "isAlive": true, "terminalHandle": place.map(terminals::handle),
                    "paneKey": place.map(Place::key), "wslDistro": null, "pid": it["process"], "cwd": it["folder"],
                    "cols": it["cols"], "rows": it["rows"], "createdAt": 0, "emulatorState": "resident",
                    "agentSessionOwners": [], "protocolVersion": crate::terminals::VERSION,
                })
            });
            Ok(
                json!({ "sessions": sessions.collect::<Vec<_>>(), "degraded": false, "olderHosts": [] }),
            )
        }),
        "pty:management:killOne" => {
            backend
                .terminals
                .stop(backend, args["sessionId"].as_str().unwrap_or_default());
            Reply::ok(json!({ "success": true }))
        }
        "pty:management:killAll" => Reply::later(move || {
            let all = own.terminals.list(&own);
            for terminal in &all {
                own.terminals
                    .stop(&own, terminal["terminal"].as_str().unwrap_or_default());
            }
            Ok(json!({ "killedCount": all.len(), "remainingCount": 0 }))
        }),
        _ => None,
    }
}

pub fn call(backend: &Backend, method: &str, params: &Value) -> Option<Answer> {
    match method.split_once('.')? {
        ("terminal", action) => with_terminal(backend, action, params),
        ("agent", action) => with_agent(backend, action, params),
        ("chat", action) => backend.chats.cli_call(backend, action, params),
        _ => None,
    }
}
