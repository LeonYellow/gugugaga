//! What the agents in the terminals are doing: who works, who waits for the user, who is done.
//!
//! An agent that knows the Program Status Protocol says it in its terminal, which decides its state.
//! Claude and others also report through their own hooks (see [`crate::report`]). That adds what the
//! protocol has no words for, such as the prompt and the session, and stands in where it is unknown.

use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use super::layout::Place;
use super::{installed, new_id, now, terminals, Backend, Call, Document, Reply};
use crate::host::lock;

const LONGEST_TOOL: usize = 60;
const LONGEST_INPUT: usize = 160;
const LONGEST_TEXT: usize = 8000;
const LONGEST_QUESTION: usize = 16000;

pub struct Agents {
    rows: Mutex<HashMap<String, Row>>,
    /// Details a restart must not lose; what runs in the terminals outlasts the app.
    saved: Document,
    authority: String,
    revision: AtomicU64,
}

#[derive(Clone, Default)]
struct Row {
    workspace: String,
    /// Fields of the interface's `AgentStatusPayload`.
    status: Map<String, Value>,
    /// The agent prints its own state. Hooks then only add to it.
    speaks: bool,
    hook: bool,
    /// Its hooks tell of every step, and not only of the end of a turn.
    reports: bool,
    since: u64,
    heard: u64,
    began: Option<u64>,
    ended: Option<u64>,
    session: Value,
    facet: Value,
    launch: Value,
    /// Helpers its hooks told of.
    helpers: Vec<Value>,
}

impl Row {
    fn state(&self) -> &str {
        self.status
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

    fn set(&mut self, name: &str, value: impl Into<Value>) {
        self.status.insert(name.into(), value.into());
    }

    /// Moves to a state and keeps the clocks. `verdict` is how a finished turn went.
    fn turn(&mut self, state: &str, verdict: Option<&str>, boundary: bool) {
        let now = now();
        let before = (
            self.state().to_owned(),
            self.status.get("sessionBoundary").is_some(),
        );
        if before != (state.to_owned(), boundary) {
            self.since = now;
            match state {
                "done" if !boundary => self.ended = Some(now),
                "working" if before.0 == "done" || before.0.is_empty() => {
                    self.began = Some(now);
                    self.ended = None;
                }
                _ => {}
            }
        }
        if state != "waiting" {
            self.status.remove("interactivePrompt");
        }
        if state != "done" {
            self.status.remove("interrupted");
        }
        self.set("state", state);
        if boundary {
            self.set("sessionBoundary", true);
        } else {
            self.status.remove("sessionBoundary");
        }
        let mut main = json!({ "state": state, "stateStartedAt": self.since });
        if let Some(verdict) = verdict {
            main["outcome"] = json!(verdict);
        }
        self.set("mainAgent", main);
    }

    /// A new prompt: what the last turn showed is over.
    fn asked(&mut self, prompt: &str) {
        for name in [
            "toolName",
            "toolInput",
            "lastAssistantMessage",
            "interactivePrompt",
        ] {
            self.status.remove(name);
        }
        if !prompt.is_empty() {
            self.set("prompt", cut(prompt, LONGEST_TEXT));
        }
    }
}

fn cut(text: &str, longest: usize) -> String {
    let text = text.trim();
    match text.char_indices().nth(longest) {
        Some((end, _)) => text[..end].to_owned(),
        None => text.to_owned(),
    }
}

impl Agents {
    pub fn open(state: &Path) -> Self {
        Self {
            rows: Mutex::default(),
            saved: Document::open(state, "agents", || json!({})),
            authority: format!("main-agent-hooks:{}", new_id()),
            revision: AtomicU64::new(0),
        }
    }

    pub fn flush(&self) {
        self.saved.flush();
    }

    /// Changes a pane's row and shows it. `change` returns false when there is nothing to show.
    fn change(&self, backend: &Backend, pane: &str, change: impl FnOnce(&mut Row) -> bool) {
        let mut rows = lock(&self.rows);
        let row = rows.entry(pane.to_owned()).or_default();
        let before = row.state().to_owned();
        let shows = change(row);
        if row.state().is_empty() {
            // Known by its launch or its session only, until it says something.
            return;
        }
        if !shows {
            return;
        }
        row.heard = now();
        let moved = before != row.state();
        let payload = self.payload(pane, row, moved);
        backend.emit_all("agentStatus:set", &json!([payload]));
        let kept = json!({
            "status": row.status, "session": row.session, "launch": row.launch, "since": row.since,
            "began": row.began, "ended": row.ended,
        });
        self.saved.change(|saved| saved[pane] = kept);
        let rename_args = (moved && row.state() == "working").then(|| {
            let prompt = row
                .status
                .get("prompt")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let assistant = row
                .status
                .get("lastAssistantMessage")
                .and_then(Value::as_str)
                .map(str::to_owned);
            (row.workspace.clone(), prompt, assistant)
        });
        drop(rows);
        if moved {
            super::steering::turned(backend, pane);
            super::attention::turned(backend, pane);
        }
        if let Some((ws, prompt, assistant)) = rename_args {
            super::projects::maybe_auto_rename_branch(backend, &ws, &prompt, assistant.as_deref());
        }
    }

    /// What the agent in a pane is doing, once it has said something.
    pub fn row(&self, pane: &str) -> Option<Value> {
        let rows = lock(&self.rows);
        let row = rows.get(pane).filter(|it| !it.state().is_empty())?;
        Some(self.payload(pane, row, false))
    }

    /// What is known of every pane with an agent.
    pub fn all(&self) -> Vec<Value> {
        let rows = lock(&self.rows);
        let known = rows
            .iter()
            .filter(|(_, row)| !row.state().is_empty() || row.launch["agent"].is_string());
        known
            .map(|(pane, row)| {
                let mut payload = self.payload(pane, row, false);
                if row.state().is_empty() {
                    payload["state"] = json!("starting");
                    payload["agentType"] = row.launch["agent"].clone();
                }
                payload
            })
            .collect()
    }

    /// The interface's `AgentStatusIpcPayload`.
    fn payload(&self, pane: &str, row: &Row, moved: bool) -> Value {
        let mut payload = Value::Object(row.status.clone());
        if payload["prompt"].is_null() {
            payload["prompt"] = json!("");
        }
        if !row.helpers.is_empty() && payload.get("subagents").is_none() {
            payload["subagents"] = json!(row.helpers);
        }
        let (tab, leaf) = pane.rsplit_once(':').unwrap_or((pane, ""));
        let place = Place {
            workspace: row.workspace.clone(),
            tab: tab.into(),
            leaf: leaf.into(),
        };
        payload["paneKey"] = json!(pane);
        payload["tabId"] = json!(tab);
        payload["worktreeId"] = json!(row.workspace);
        payload["terminalHandle"] = json!(terminals::handle(&place));
        payload["connectionId"] = Value::Null;
        payload["receivedAt"] = json!(row.heard);
        payload["evidenceObservedAt"] = json!(row.heard);
        payload["stateStartedAt"] = json!(row.since);
        for (name, value) in [("turnStartedAt", row.began), ("turnEndedAt", row.ended)] {
            if let Some(value) = value {
                payload[name] = json!(value);
            }
        }
        for (name, value) in [
            ("providerSession", &row.session),
            ("programStatus", &row.facet),
            ("launchConfig", &row.launch["launchConfig"]),
            ("launchToken", &row.launch["launchToken"]),
        ] {
            if !value.is_null() {
                payload[name] = value.clone();
            }
        }
        payload["observation"] = json!({
            "origin": if row.speaks { "osc" } else if row.hook { "hook" } else { "launch" },
            "authorityId": self.authority,
            "incarnation": 0,
            "revision": self.revision.fetch_add(1, Ordering::Relaxed) + 1,
            "observedAt": row.heard,
            "kind": if moved { "transition" } else { "snapshot" },
        });
        payload
    }

    /// Remembers how the interface started an agent, which is also how to start it again.
    pub fn launched(&self, place: &Place, params: &Value) {
        if params["launchAgent"].is_string() {
            let mut rows = lock(&self.rows);
            let row = rows.entry(place.key()).or_default();
            *row = Row {
                workspace: place.workspace.clone(),
                launch: json!({
                    "agent": params["launchAgent"],
                    "launchConfig": params["launchConfig"], "launchToken": params["launchToken"],
                    "prompt": params["prompt"],
                }),
                ..Row::default()
            };
        }
    }

    /// What the program in a pane reported in its terminal; see `terminals::program`.
    pub fn program(&self, backend: &Backend, place: &Place, said: &Value) {
        if said["gone"] == true {
            let speaks = lock(&self.rows)
                .get(&place.key())
                .is_some_and(|row| row.speaks);
            if speaks {
                self.forget(backend, &place.key());
            }
            return;
        }
        let status = &said["status"];
        self.change(backend, &place.key(), |row| {
            row.workspace.clone_from(&place.workspace);
            let news = row.facet != said["facet"] || !status.is_null();
            row.facet = said["facet"].clone();
            let Some(status) = status.as_object() else {
                return news;
            };
            if status.get("agentType") != row.status.get("agentType") {
                // Another agent than the one these details are about.
                row.status.clear();
                row.session = Value::Null;
                row.helpers.clear();
            }
            row.speaks = true;
            let text = |name: &str| status.get(name).and_then(Value::as_str);
            let outcome = status["mainAgent"]["outcome"].as_str();
            row.turn(
                text("state").unwrap_or("done"),
                outcome,
                status.contains_key("sessionBoundary"),
            );
            for name in ["agentType", "mainAgent"] {
                if let Some(value) = status.get(name) {
                    row.set(name, value.clone());
                }
            }
            for name in ["subagents", "turnCompletedAt"] {
                match status.get(name) {
                    Some(value) => row.set(name, value.clone()),
                    None => {
                        row.status.remove(name);
                    }
                }
            }
            // Its own summary, unless a hook gave the real words.
            for name in ["toolInput", "lastAssistantMessage"] {
                let known = row.hook && row.status.contains_key(name);
                if let Some(value) = text(name).filter(|_| !known) {
                    row.set(name, cut(value, LONGEST_INPUT));
                }
            }
            true
        });
    }

    /// What the title of a terminal gives away, for agents that have no better way to say it: Codex
    /// only tells of the end of a turn, and many others tell nothing.
    pub fn seems(&self, backend: &Backend, place: &Place, terminal: &str, fact: &Value) {
        let state = match (fact["kind"].as_str(), fact["status"].as_str()) {
            (Some("agent-working"), _) => "working",
            (Some("agent-idle"), Some("permission")) => "waiting",
            (Some("agent-idle"), _) => "done",
            (Some("command-finished"), _) => {
                // The shell is back, however the agent ended.
                if lock(&self.rows).contains_key(&place.key()) {
                    self.forget(backend, &place.key());
                }
                return;
            }
            _ => return,
        };
        let row = lock(&self.rows).get(&place.key()).cloned();
        let row = row.unwrap_or_default();
        if row.speaks || row.reports {
            return;
        }
        let name = row.status.get("agentType").unwrap_or(&row.launch["agent"]);
        if let Some(agent) = name.as_str() {
            return self.seen(backend, place, agent, state);
        }
        // Somebody typed its command. This thread hears from all terminals, so it must not wait.
        let (own, place, terminal) = (backend.clone(), place.clone(), terminal.to_owned());
        std::thread::spawn(move || {
            let runs = own.terminals.foreground(&own, &terminal);
            if let Some(agent) = runs.and_then(|it| installed::agent_of(&it)) {
                own.agents.seen(&own, &place, &agent, state);
            }
        });
    }

    fn seen(&self, backend: &Backend, place: &Place, agent: &str, state: &str) {
        self.change(backend, &place.key(), |row| {
            row.workspace.clone_from(&place.workspace);
            row.set("agentType", agent);
            if state == "working" && row.state() != "waiting" {
                // What it is told now is only known for the first turn, if it began with one.
                let first = row.launch["prompt"].take();
                row.asked("");
                row.set("prompt", first.as_str().unwrap_or_default());
            }
            row.turn(state, (state == "done").then_some("success"), false);
            true
        });
    }

    /// Takes what an agent passed to `--report`.
    pub fn report(&self, backend: &Backend, message: &Value) {
        let pane = message["pane"].as_str().unwrap_or_default();
        let Some(place) = backend.layout.pane(pane) else {
            return;
        };
        let agent = message["agent"].as_str().unwrap_or_default();
        let event = &message["event"];
        let text = |names: &[&str]| names.iter().find_map(|name| event[name].as_str());
        let name = text(&["hook_event_name", "hookEventName", "type"]).unwrap_or_default();
        let name: String = name.chars().filter(|it| it.is_alphanumeric()).collect();
        let name = name.to_lowercase();
        if name == "sessionend" {
            // Clearing a conversation begins the next one at once.
            if event["reason"] != "clear" {
                self.forget(backend, pane);
            }
            return;
        }
        self.change(backend, pane, |row| {
            row.workspace.clone_from(&place.workspace);
            row.hook = true;
            row.reports |= name != "agentturncomplete";
            if row.status.get("agentType").is_none_or(|it| it != agent) {
                row.status.clear();
            }
            row.set("agentType", agent);
            follow(row, &name, event)
        });
    }

    /// Takes a row away, for a program that ended or a pane that closed.
    pub fn forget(&self, backend: &Backend, pane: &str) {
        let known = lock(&self.rows).remove(pane);
        self.saved.change(|saved| {
            if let Some(saved) = saved.as_object_mut() {
                saved.remove(pane);
            }
        });
        // One that never said what it does may still have given its tab a name.
        if known.is_some_and(|row| !row.state().is_empty() || row.launch["agent"].is_string()) {
            backend.emit_all("agentStatus:clear", &json!([{ "paneKey": pane }]));
        }
    }

    /// The agent that was in a pane when the app was last closed, and its conversation.
    pub fn left(&self, pane: &str) -> Option<Value> {
        let saved = self.saved.read();
        let (agent, session) = (&saved[pane]["status"]["agentType"], &saved[pane]["session"]);
        let known = agent.is_string() && session["id"].is_string();
        known.then(|| json!({ "agentType": agent, "providerSession": session }))
    }

    /// The panes whose terminals outlasted the last run, with what their programs last said.
    pub fn restore(&self, alive: &[(Place, Value)]) {
        let saved = self.saved.read().clone();
        let mut rows = lock(&self.rows);
        for (place, program) in alive {
            let kept = &saved[place.key()];
            if kept["status"]["state"].is_null() {
                continue;
            }
            let mut row = Row {
                workspace: place.workspace.clone(),
                status: kept["status"].as_object().cloned().unwrap_or_default(),
                speaks: !program["facet"].is_null(),
                since: kept["since"].as_u64().unwrap_or_else(now),
                began: kept["began"].as_u64(),
                ended: kept["ended"].as_u64(),
                session: kept["session"].clone(),
                launch: kept["launch"].clone(),
                facet: program["facet"].clone(),
                ..Row::default()
            };
            row.heard = row.since;
            if let Some(status) = program["status"].as_object() {
                row.status
                    .extend(status.clone().into_iter().filter(|it| it.0 != "prompt"));
            }
            rows.entry(place.key()).or_insert(row);
        }
        let alive: Vec<String> = alive.iter().map(|it| it.0.key()).collect();
        drop(rows);
        self.saved.change(|saved| {
            if let Some(saved) = saved.as_object_mut() {
                saved.retain(|pane, _| alive.contains(pane));
            }
        });
    }

    /// The agent in a pane and the conversation it holds, for whoever shows or resumes it.
    pub fn session(&self, pane: &str) -> Option<(String, Value)> {
        let rows = lock(&self.rows);
        let row = rows.get(pane)?;
        let agent = row.status.get("agentType")?.as_str()?.to_owned();
        Some((agent, row.session.clone()))
    }
}

/// Applies one hook event. False when it changes nothing worth showing.
fn follow(row: &mut Row, name: &str, event: &Value) -> bool {
    let text = |names: &[&str]| {
        let found = names.iter().find_map(|name| event[name].as_str());
        found.filter(|it| !it.is_empty())
    };
    // What a helper does is not the agent's own turn.
    let helper = text(&["agent_id"]);
    if helper.is_none() {
        if let Some(id) = text(&["session_id", "sessionId", "thread-id", "conversation_id"]) {
            let mut session = json!({ "key": "session_id", "id": id });
            for (field, names) in [
                ("transcriptPath", ["transcript_path", "transcriptPath"]),
                ("cwd", ["cwd", "cwd"]),
                ("permissionMode", ["permission_mode", "permissionMode"]),
            ] {
                if let Some(value) = text(&names) {
                    session[field] = json!(value);
                }
            }
            row.session = session;
        }
    }
    let state = |row: &mut Row, state: &str, verdict: Option<&str>, boundary: bool| {
        if !row.speaks || row.state().is_empty() {
            row.turn(state, verdict, boundary);
        }
    };
    let tool = |row: &mut Row| {
        if let Some(tool) = text(&["tool_name", "toolName"]) {
            row.set("toolName", cut(tool, LONGEST_TOOL));
            match input(&event["tool_input"]) {
                Some(input) => row.set("toolInput", cut(&input, LONGEST_INPUT)),
                None => {
                    row.status.remove("toolInput");
                }
            }
        }
    };
    match name {
        "sessionstart" => {
            if event["source"] == "compact" {
                return false;
            }
            row.asked("");
            row.status.remove("prompt");
            row.helpers.clear();
            state(row, "done", None, true);
            if event["source"] == "resume" {
                row.set("hasEarlierTurns", true);
            }
            if let Some(model) = text(&["model"]) {
                row.set("model", model);
            }
        }
        "userpromptsubmit" | "beforeagent" | "beforesubmitprompt" => {
            row.asked(text(&["prompt"]).unwrap_or_default());
            state(row, "working", None, false);
        }
        "subagentstart" => {
            let id = helper.unwrap_or_default();
            row.helpers.retain(|it| it["id"] != id);
            let mut helper = json!({ "id": cut(id, 64), "state": "working", "startedAt": now() });
            if let Some(kind) = text(&["agent_type"]) {
                helper["agentType"] = json!(kind);
            }
            row.helpers.push(helper);
        }
        "subagentstop" => row
            .helpers
            .retain(|it| it["id"] != helper.unwrap_or_default()),
        "pretooluse" | "beforetool" | "permissionrequest" | "elicitation" => {
            let question = text(&["tool_name"]).is_some_and(|it| it == "AskUserQuestion");
            let asks = question || matches!(name, "permissionrequest" | "elicitation");
            if helper.is_some() && !asks {
                return false;
            }
            tool(row);
            if question {
                row.set(
                    "interactivePrompt",
                    cut(&event["tool_input"].to_string(), LONGEST_QUESTION),
                );
            }
            state(row, if asks { "waiting" } else { "working" }, None, false);
        }
        "posttooluse" | "posttoolusefailure" | "aftertool" | "posttoolbatch"
        | "elicitationresult" => {
            if helper.is_some() {
                return false;
            }
            tool(row);
            row.status.remove("interactivePrompt");
            state(row, "working", None, false);
        }
        "stop" | "afteragent" | "stopfailure" | "agentturncomplete" => {
            if let Some(last) = event["input-messages"]
                .as_array()
                .and_then(|all| all.last())
            {
                row.asked(last.as_str().unwrap_or_default());
            }
            if let Some(said) = text(&[
                "last_assistant_message",
                "last-assistant-message",
                "prompt_response",
            ]) {
                row.set("lastAssistantMessage", cut(said, LONGEST_TEXT));
            }
            row.status.remove("toolName");
            row.status.remove("toolInput");
            let failed = name == "stopfailure";
            state(
                row,
                "done",
                Some(if failed { "failure" } else { "success" }),
                false,
            );
            if let Some(error) = text(&["error"]).filter(|_| failed) {
                if let Some(main) = row.status.get_mut("mainAgent") {
                    main["outcome"] = json!("failure");
                    main["failure"] = json!({ "error": error });
                }
            }
        }
        "postcompact" if event["trigger"] == "manual" => state(row, "done", None, true),
        _ => return false,
    }
    true
}

/// The part of a tool's input worth one line.
fn input(input: &Value) -> Option<String> {
    if let Some(questions) = input["questions"].as_array() {
        let all: Vec<_> = questions
            .iter()
            .filter_map(|it| it["question"].as_str())
            .collect();
        return Some(all.join(", "));
    }
    let names = [
        "command",
        "cmd",
        "file_path",
        "notebook_path",
        "pattern",
        "url",
        "query",
        "description",
        "skill",
        "path",
        "name",
        "prompt",
    ];
    let first = names.iter().find_map(|name| input[name].as_str());
    first.or(input.as_str()).map(|it| it.replace('\n', " "))
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let agents = &backend.agents;
    let first = call.arg(0);
    let pane = first
        .as_str()
        .or_else(|| first["paneKey"].as_str())
        .unwrap_or_default()
        .to_owned();
    Reply::ok(match call.channel.as_str() {
        "agentStatus:getSnapshot" => {
            let rows = lock(&agents.rows);
            let known = rows.iter().filter(|it| !it.1.state().is_empty());
            known
                .map(|(pane, row)| agents.payload(pane, row, false))
                .collect()
        }
        "agentStatus:drop" => {
            // The interface has put it away already.
            lock(&agents.rows).remove(&pane);
            return Reply::done();
        }
        "agentStatus:dropByTabPrefix" => {
            lock(&agents.rows).retain(|key, _| !key.starts_with(&format!("{pane}:")));
            return Reply::done();
        }
        "agentStatus:reconcileEndedProcess" | "agentStatus:retirePaneAuthority" => {
            agents.forget(backend, &pane);
            return Reply::done();
        }
        "agentStatus:transferPaneAuthority" => {
            let to = call.text("toPaneKey").to_owned();
            let mut rows = lock(&agents.rows);
            if let Some(row) = rows.remove(call.text("fromPaneKey")) {
                rows.insert(to, row);
            }
            return Reply::done();
        }
        // An agent interrupted at the keyboard may never say so itself.
        "agentStatus:inferInterrupt" => {
            let mut inferred = false;
            agents.change(backend, &pane, |row| {
                inferred = !row.speaks && matches!(row.state(), "working" | "waiting");
                if inferred {
                    row.turn("done", Some("cancellation"), false);
                    row.set("interrupted", true);
                }
                inferred
            });
            json!(inferred)
        }
        "agentStatus:inferQuestionAnswered" => {
            let mut inferred = false;
            agents.change(backend, &pane, |row| {
                inferred = !row.speaks && row.state() == "waiting";
                if inferred {
                    row.turn("working", None, false);
                }
                inferred
            });
            json!(inferred)
        }
        "agentStatus:hasVerifiableAgentProcess" => {
            let own = backend.clone();
            return Reply::later(move || {
                let place = own.layout.pane(&pane);
                let id = place.and_then(|place| own.layout.leaf(&place)?.pty);
                Ok(json!(
                    id.is_some_and(|id| own.terminals.runs_something(&own, &id))
                ))
            });
        }
        "agentStatus:listVerdicts" | "agentStatus:restorePaneAuthority" => return Reply::done(),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(row: &mut Row, event: Value) -> bool {
        let name = event["hook_event_name"].as_str().unwrap().to_lowercase();
        follow(row, &name, &event)
    }

    #[test]
    fn follows_the_hooks_of_a_turn() {
        let mut row = Row::default();
        told(
            &mut row,
            json!({ "hook_event_name": "SessionStart", "session_id": "s1", "transcript_path": "/t" }),
        );
        assert_eq!(
            (row.state(), &row.session["transcriptPath"]),
            ("done", &json!("/t"))
        );
        told(
            &mut row,
            json!({ "hook_event_name": "UserPromptSubmit", "prompt": "修一下\n测试 " }),
        );
        assert_eq!(
            (row.state(), &row.status["prompt"]),
            ("working", &json!("修一下\n测试"))
        );
        assert!(row.began.is_some() && !row.status.contains_key("sessionBoundary"));
        told(
            &mut row,
            json!({ "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": { "command": "ls\n-l", "description": "x" } }),
        );
        assert_eq!(
            (&row.status["toolName"], &row.status["toolInput"]),
            (&json!("Bash"), &json!("ls -l"))
        );
        // A helper's tools are its own business.
        assert!(!told(
            &mut row,
            json!({ "hook_event_name": "PreToolUse", "agent_id": "a", "tool_name": "Read" })
        ));
        told(
            &mut row,
            json!({ "hook_event_name": "PreToolUse", "tool_name": "AskUserQuestion", "tool_input": { "questions": [{ "question": "A?" }] } }),
        );
        assert_eq!(
            (row.state(), &row.status["toolInput"]),
            ("waiting", &json!("A?"))
        );
        told(
            &mut row,
            json!({ "hook_event_name": "PostToolUse", "tool_name": "AskUserQuestion" }),
        );
        assert!(!row.status.contains_key("interactivePrompt"));
        told(
            &mut row,
            json!({ "hook_event_name": "Stop", "last_assistant_message": "好了" }),
        );
        assert_eq!(
            (row.state(), &row.status["mainAgent"]["outcome"]),
            ("done", &json!("success"))
        );
        assert_eq!(row.status["lastAssistantMessage"], "好了");
    }

    #[test]
    fn hooks_do_not_overrule_what_the_agent_says_itself() {
        let mut row = Row {
            speaks: true,
            ..Row::default()
        };
        row.turn("waiting", None, false);
        told(
            &mut row,
            json!({ "hook_event_name": "PostToolUse", "tool_name": "Read", "tool_input": { "file_path": "/a" } }),
        );
        assert_eq!(
            (row.state(), &row.status["toolInput"]),
            ("waiting", &json!("/a"))
        );
    }
}
