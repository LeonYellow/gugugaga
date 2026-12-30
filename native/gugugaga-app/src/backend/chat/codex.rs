//! Codex through its app server, the interface its own editor extensions use.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use super::super::{projects::split_posix_shell_words, shell::VERSION};
use super::driver::{approval, Driver, Hear, Message, Options, Said, Start};
use super::helpers;
use super::rpc::{Call, Rpc};
use super::{served, servers};
use crate::host::lock;

const PATIENCE: Duration = Duration::from_secs(40);
/// For a question it answers from memory.
const MOMENT: Duration = Duration::from_secs(10);

struct Codex {
    rpc: OnceLock<Rpc>,
    hear: Hear,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    thread: String,
    turn: Option<String>,
    options: Options,
    /// Approvals and questions it waits for: how to answer, and what was asked.
    asked: HashMap<String, (Value, String, Value)>,
    retrying: bool,
    /// The conversations of its helpers, and of these the ones that are at work.
    helpers: HashMap<String, bool>,
    /// The names of the MCP servers it got from us.
    servers: Vec<String>,
    /// The models it knows.
    models: Vec<String>,
    /// Whether the current turn produced a plan while in plan mode.
    planned: bool,
}

/// What it asks about, and what it can touch without asking.
fn permission(options: &Options) -> (&'static str, &'static str) {
    match options.permission() {
        "full-access" => ("never", "danger-full-access"),
        "plan" => ("on-request", "read-only"),
        "ask" => ("untrusted", "workspace-write"),
        _ => ("on-request", "workspace-write"),
    }
}

pub fn start(start: &Start) -> Result<Arc<dyn Driver>, String> {
    let mut command = start.program("codex");
    command.arg("app-server").current_dir(start.folder);
    // Whoever has a command or a home of their own for it knows best what it should list.
    if start.own.command.is_empty() && !start.own.env.contains_key("CODEX_HOME") {
        command.args(served::codex_arguments(Some(start.folder)));
    }
    let codex = Arc::new(Codex {
        rpc: OnceLock::new(),
        hear: Arc::clone(&start.hear),
        state: Mutex::new(State {
            options: start.options.clone(),
            ..State::default()
        }),
    });
    let own = Arc::clone(&codex);
    let rpc = Rpc::start(command, move |rpc, call| own.receive(rpc, call))?;
    let _ = codex.rpc.set(rpc.clone());
    // Left alone, it would wait for us for good.
    begin(&codex, &rpc, start).inspect_err(|_| rpc.give_up())?;
    Ok(codex)
}

/// Introduces us, and resumes or starts the conversation.
fn begin(codex: &Arc<Codex>, rpc: &Rpc, start: &Start) -> Result<(), String> {
    rpc.call(
        "initialize",
        json!({
            "clientInfo": { "name": "gugugaga", "title": "GuguGaga", "version": VERSION },
            "capabilities": { "experimentalApi": true },
        }),
        PATIENCE,
    )?;
    rpc.tell("initialized", json!({}));
    let (approvals, sandbox) = permission(start.options);
    let mut params = json!({
        "cwd": start.folder, "approvalPolicy": approvals, "sandbox": sandbox,
        "model": start.options.get("model"),
    });
    if !start.servers.is_empty() {
        params["config"] = servers::codex(start.servers);
        lock(&codex.state).servers = servers::names(start.servers);
    }
    let opened = match start.resume {
        Some(thread) => {
            params["threadId"] = json!(thread);
            params["excludeTurns"] = json!(true);
            rpc.call("thread/resume", params, PATIENCE)?
        }
        None => {
            if let Some(instructions) = start.instructions {
                params["developerInstructions"] = json!(instructions);
            }
            rpc.call("thread/start", params, PATIENCE)?
        }
    };
    let thread = opened["thread"]["id"]
        .as_str()
        .ok_or("Codex did not start a conversation")?;
    thread.clone_into(&mut lock(&codex.state).thread);
    (codex.hear)(Said::Session(thread.into()));
    if let Some(model) = opened["model"].as_str() {
        (codex.hear)(Said::Model(model.into()));
    }
    if let Some(effort) = opened["reasoningEffort"].as_str() {
        (codex.hear)(Said::Effort(effort.into()));
    }
    let own = Arc::clone(codex);
    rpc.ask(
        "model/list",
        json!({ "includeHidden": true }),
        move |answer| {
            let models = answer.unwrap_or_default();
            let models = models["data"].as_array().into_iter().flatten();
            let names = models.clone().filter_map(|it| it["model"].as_str());
            lock(&own.state).models = names.map(Into::into).collect();
            let shown = models.filter(|it| it["hidden"] != true);
            (own.hear)(Said::Models(shown.map(model).collect()));
        },
    );
    (codex.hear)(Said::Ready);
    Ok(())
}

fn model(it: &Value) -> Value {
    let efforts = it["supportedReasoningEfforts"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|it| {
            let value = it["reasoningEffort"].as_str().unwrap_or_default();
            let mut label = value.to_owned();
            if let Some(first) = label.get_mut(..1) {
                first.make_ascii_uppercase();
            }
            json!({ "value": value, "label": label, "description": it["description"] })
        });
    json!({
        "id": it["model"],
        "label": it["displayName"],
        "description": it["description"],
        "isDefault": it["isDefault"],
        "defaultEffort": it["defaultReasoningEffort"],
        "efforts": efforts.collect::<Value>(),
    })
}

/// What stands in the journal for the call of a helper.
fn helper_id(thread: &str) -> String {
    format!("codex-helper:{thread}")
}

fn item_id(item: &Value) -> String {
    format!("codex:{}", item["id"].as_str().unwrap_or_default())
}

impl Codex {
    fn rpc(&self) -> &Rpc {
        // Set before anything can reach this driver.
        self.rpc
            .get_or_init(|| unreachable!("a driver without its program"))
    }

    fn receive(&self, rpc: &Rpc, call: Call) {
        match call {
            Call::Gone(words) => (self.hear)(Said::Gone(words)),
            Call::Notice { method, params } => self.notice(&method, &params),
            Call::Request { id, method, params } => self.asks(rpc, id, &method, params),
        }
    }

    fn clear_retry(&self) {
        let mut state = lock(&self.state);
        if std::mem::take(&mut state.retrying) {
            drop(state);
            (self.hear)(Said::Activity(None));
        }
    }

    /// Whatever a helper does says nothing about the agent itself.
    fn clear_retry_of(&self, helper: Option<&str>) {
        if helper.is_none() {
            self.clear_retry();
        }
    }

    fn helper_works(&self, helper: &str, news: Value) {
        let works = news["state"] == "running";
        lock(&self.state).helpers.insert(helper.to_owned(), works);
        (self.hear)(Said::Helper {
            call: helper_id(helper),
            news,
        });
    }

    /// The agent called a helper, or tells what became of one.
    fn helper(&self, thread: &str, about: Value, by: Option<String>, ended: Option<&str>) {
        let (is_new, is_own) = {
            let state = lock(&self.state);
            (!state.helpers.contains_key(thread), state.thread == thread)
        };
        // Helpers write to the agent as well, which makes it none of them.
        if is_own || (is_new && ended.is_some()) {
            return;
        }
        if is_new {
            let id = helper_id(thread);
            (self.hear)(Said::Tool {
                id: id.clone(),
                name: "Agent".into(),
                input: about,
                helper: by,
            });
            // It works on by itself.
            (self.hear)(Said::ToolEnded {
                id,
                output: None,
                failed: false,
            });
            self.helper_works(thread, helpers::begins(thread));
        }
        if ended.is_some() {
            self.helper_works(thread, helpers::ends(ended, None));
        }
    }

    fn notice(&self, method: &str, params: &Value) {
        let hear = &self.hear;
        // Helpers have conversations of their own.
        let helper = {
            let state = lock(&self.state);
            let thread = params["threadId"].as_str();
            match thread.filter(|it| !state.thread.is_empty() && *it != state.thread) {
                Some(thread) if state.helpers.contains_key(thread) => Some(thread.to_owned()),
                Some(_) => return,
                None => None,
            }
        };
        if let Some(helper) = &helper {
            match method {
                "turn/started" => return self.helper_works(helper, helpers::begins(helper)),
                "turn/completed" => {
                    let turn = &params["turn"];
                    let mut said = turn["items"].as_array().into_iter().flatten();
                    let said = said.rfind(|it| it["type"] == "agentMessage");
                    let report = said.and_then(|it| it["text"].as_str());
                    let news = helpers::ends(turn["status"].as_str(), report);
                    return self.helper_works(helper, news);
                }
                "item/started" | "item/completed" => {}
                _ if method.starts_with("item/") => {}
                _ => return,
            }
        }
        let text = |name: &str| params[name].as_str().unwrap_or_default().to_owned();
        let item = &params["item"];
        match method {
            "turn/started" => {
                let mut state = lock(&self.state);
                state.turn = params["turn"]["id"].as_str().map(Into::into);
                state.retrying = false;
                state.planned = false;
                drop(state);
                hear(Said::Began);
            }
            "error" => {
                if let Some(retry) = super::activity::codex_retry(params) {
                    lock(&self.state).retrying = true;
                    hear(Said::Activity(Some(retry)));
                }
            }
            // Its own ones are its own business.
            "mcpServer/startupStatus/updated"
                if params["status"] == "failed"
                    && lock(&self.state).servers.contains(&text("name")) =>
            {
                hear(Said::Note(servers::failed(&text("name"), &params["error"])));
            }
            "mcpServer/startupStatus/updated" => {
                if params["status"] == "starting" && !lock(&self.state).retrying {
                    if let Some(name) = params["name"].as_str().filter(|s| !s.is_empty()) {
                        hear(Said::Activity(Some(super::activity::text(format!(
                            "正在启动 MCP 服务 ({name})…"
                        )))));
                    }
                }
            }
            "item/agentMessage/delta" | "item/plan/delta" => {
                self.clear_retry_of(helper.as_deref());
                hear(Said::Text {
                    id: format!("codex:{}", text("itemId")),
                    role: "assistant",
                    text: text("delta"),
                    helper: helper.clone(),
                });
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                self.clear_retry_of(helper.as_deref());
                hear(Said::Text {
                    id: format!("codex:{}", text("itemId")),
                    role: "reasoning",
                    text: text("delta"),
                    helper: helper.clone(),
                });
            }
            "item/reasoning/summaryPartAdded" if params["summaryIndex"].as_u64() > Some(0) => {
                self.clear_retry_of(helper.as_deref());
                hear(Said::Text {
                    id: format!("codex:{}", text("itemId")),
                    role: "reasoning",
                    text: "\n\n".into(),
                    helper: helper.clone(),
                });
            }
            "item/commandExecution/outputDelta" => {
                self.clear_retry_of(helper.as_deref());
                hear(Said::ToolPrints {
                    id: format!("codex:{}", text("itemId")),
                    text: text("delta"),
                });
            }
            "item/started" => {
                self.clear_retry_of(helper.as_deref());
                if item["type"] == "contextCompaction" && helper.is_none() {
                    hear(Said::Activity(Some(super::activity::text(
                        super::activity::COMPACTING,
                    ))));
                }
                self.item(item, false, helper);
            }
            "item/completed" => {
                self.clear_retry_of(helper.as_deref());
                if item["type"] == "contextCompaction" && helper.is_none() {
                    hear(Said::Activity(None));
                }
                self.item(item, true, helper);
            }
            "turn/plan/updated" => {
                let id = format!("codex-plan:{}", text("turnId"));
                let input = json!({ "plan": params["plan"], "explanation": params["explanation"] });
                hear(Said::Tool {
                    id: id.clone(),
                    name: "update_plan".into(),
                    input,
                    helper: None,
                });
                hear(Said::ToolEnded {
                    id,
                    output: None,
                    failed: false,
                });
            }
            "serverRequest/resolved" => {
                let id = params["requestId"].to_string();
                if lock(&self.state).asked.remove(&id).is_some() {
                    hear(Said::AskEnded(id));
                }
            }
            "thread/tokenUsage/updated" => {
                let usage = &params["tokenUsage"];
                let at = super::super::now();
                let last = |name: &str| usage["last"][name].as_u64().unwrap_or(0);
                let mut context = json!({ "used": { "kind": "estimate", "capturedAt": at, "usage": {
                    "inputTokens": last("inputTokens").saturating_sub(last("cachedInputTokens")),
                    "cacheCreationInputTokens": 0,
                    "cacheReadInputTokens": last("cachedInputTokens"),
                    "outputTokens": last("outputTokens"),
                } } });
                if let Some(window) = usage["modelContextWindow"].as_u64() {
                    context["window"] = json!({ "tokens": window, "capturedAt": at });
                }
                hear(Said::Context(context));
            }
            "account/rateLimits/updated" => {
                let limits = &params["rateLimits"];
                let own = limits["limitId"].as_str().is_none_or(|id| id == "codex");
                if limits.is_object() && own {
                    hear(Said::Limits(limits.clone()));
                }
            }
            "thread/compacted" => {
                hear(Said::Activity(None));
                hear(Said::Note("对话已压缩".into()));
            }
            "model/rerouted" => {
                if let Some(model) = params["toModel"].as_str() {
                    hear(Said::Model(model.into()));
                }
            }
            "turn/completed" => {
                let mut state = lock(&self.state);
                state.turn = None;
                state.retrying = false;
                let exit_plan =
                    std::mem::take(&mut state.planned) && state.options.permission() == "plan";
                drop(state);
                let turn = &params["turn"];
                let outcome = match turn["status"].as_str() {
                    Some("completed") => "success",
                    Some("interrupted") => "cancellation",
                    _ => "failure",
                };
                if exit_plan && outcome == "success" {
                    hear(Said::PlanMode(false));
                }
                hear(Said::Ended {
                    outcome,
                    error: turn["error"]["message"].as_str().map(Into::into),
                    duration: turn["durationMs"].as_u64(),
                });
            }
            _ => {}
        }
    }

    fn item(&self, item: &Value, done: bool, helper: Option<String>) {
        let hear = &self.hear;
        let id = item_id(item);
        let failed = matches!(item["status"].as_str(), Some("failed" | "declined"));
        let tool = |name: &str, input: Value, output: Option<String>| {
            if !done {
                return hear(Said::Tool {
                    id: id.clone(),
                    name: name.into(),
                    input,
                    helper: helper.clone(),
                });
            }
            // One that ended at once was never announced.
            hear(Said::Tool {
                id: id.clone(),
                name: name.into(),
                input,
                helper: helper.clone(),
            });
            hear(Said::ToolEnded {
                id: id.clone(),
                output,
                failed,
            });
        };
        match item["type"].as_str().unwrap_or_default() {
            "agentMessage" | "plan" if done => {
                let text = item["text"].as_str().unwrap_or_default();
                if helper.is_none() && item["type"] == "plan" && !text.trim().is_empty() {
                    lock(&self.state).planned = true;
                }
                hear(Said::Whole {
                    id,
                    role: "assistant",
                    text: text.into(),
                    helper: helper.clone(),
                });
            }
            "reasoning" => {
                if !done {
                    return hear(Said::Text {
                        id,
                        role: "reasoning",
                        text: String::new(),
                        helper: helper.clone(),
                    });
                }
                let summary_parts = item["summary"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|it| it.as_str().or_else(|| it["text"].as_str()));
                let mut text = summary_parts.collect::<Vec<_>>().join("\n\n");
                if text.is_empty() {
                    let content_parts = item["content"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|it| it.as_str().or_else(|| it["text"].as_str()));
                    text = content_parts.collect::<Vec<_>>().join("\n\n");
                }
                if text.is_empty() {
                    if let Some(raw) = item["text"].as_str() {
                        text = raw.to_owned();
                    }
                }
                if !text.is_empty() {
                    hear(Said::Whole {
                        id,
                        role: "reasoning",
                        text,
                        helper: helper.clone(),
                    });
                } else {
                    hear(Said::ThoughtEnded(id));
                }
            }
            "commandExecution" => tool(
                "Bash",
                json!({ "command": unwrapped(&item["command"]), "cwd": item["cwd"] }),
                item["aggregatedOutput"].as_str().map(Into::into),
            ),
            "fileChange" => {
                let changes = item["changes"].as_array().cloned().unwrap_or_default();
                let patches = changes
                    .iter()
                    .map(|it| it["diff"].as_str().unwrap_or_default());
                let files: Vec<&Value> = changes.iter().map(|it| &it["path"]).collect();
                let mut input = json!({ "changes": changes });
                if let [file] = files[..] {
                    input["file_path"] = file.clone();
                }
                tool("Edit", input, Some(patches.collect::<Vec<_>>().join("\n")));
            }
            "mcpToolCall" => {
                let name = |part: &str| item[part].as_str().unwrap_or_default().to_owned();
                let error = item["error"]["message"].as_str().map(Into::into);
                let parts = item["result"]["content"].as_array().into_iter().flatten();
                let text: Vec<&str> = parts.filter_map(|it| it["text"].as_str()).collect();
                let output = error.or_else(|| (!text.is_empty()).then(|| text.join("\n")));
                tool(
                    &format!("mcp__{}__{}", name("server"), name("tool")),
                    item["arguments"].clone(),
                    output,
                );
            }
            "webSearch" => tool("WebSearch", json!({ "query": item["query"] }), None),
            "imageView" => tool("Read", json!({ "file_path": item["path"] }), None),
            "subAgentActivity" => {
                let Some(thread) = item["agentThreadId"].as_str() else {
                    return;
                };
                // The last part of its path says what it is there for.
                let path = item["agentPath"].as_str().unwrap_or_default();
                let title = path
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .replace('_', " ");
                let about = json!({ "description": title, "model": item["model"] });
                let ended = item["kind"].as_str().filter(|it| {
                    // Its own conversation tells how it went, and this only that it is over.
                    *it == "interrupted"
                });
                self.helper(thread, about, helper, ended);
            }
            // Older ones call helpers this way. Waiting for them shows by itself.
            "collabAgentToolCall" if item["tool"] == "spawnAgent" => {
                let prompt = item["prompt"].as_str().unwrap_or_default();
                let title = prompt.trim().lines().next().unwrap_or_default();
                let about = json!({
                    "description": title, "prompt": prompt, "model": item["model"],
                });
                let threads = item["receiverThreadIds"].as_array().into_iter().flatten();
                for thread in threads.filter_map(Value::as_str) {
                    self.helper(thread, about.clone(), helper.clone(), None);
                }
            }
            _ => {}
        }
    }

    fn asks(&self, rpc: &Rpc, id: Value, method: &str, params: Value) {
        let options = json!([
            { "id": "accept", "label": "Allow", "intent": "allow_once" },
            { "id": "acceptForSession", "label": "Allow for this session", "intent": "allow_always", "sessionOnly": true },
            { "id": "decline", "label": "Deny", "intent": "reject_once" },
        ]);
        let reason = params["reason"].as_str();
        let item = match method {
            "item/commandExecution/requestApproval" => {
                let command = unwrapped(&params["command"]);
                let mut item = approval("Allow Bash?".into(), "Bash", reason, None, options);
                item["detail"] = json!(json!({ "command": command }).to_string());
                item
            }
            "item/fileChange/requestApproval" => approval(
                "Allow Edit?".into(),
                "Edit",
                reason,
                params["grantRoot"].as_str().map(Into::into),
                options,
            ),
            "item/permissions/requestApproval" => {
                let detail = serde_json::to_string_pretty(&params["permissions"]).ok();
                approval(
                    "Allow more access?".into(),
                    "Permissions",
                    reason,
                    detail,
                    options,
                )
            }
            "item/tool/requestUserInput" => questions(&params),
            _ => return rpc.refuse(&id, -32601, "unsupported"),
        };
        let key = id.to_string();
        lock(&self.state)
            .asked
            .insert(key.clone(), (id, method.into(), params));
        (self.hear)(Said::Asks { id: key, item });
    }

    fn turn_params(&self, message: &Message) -> Value {
        let state = lock(&self.state);
        let mut input: Vec<Value> = message
            .images
            .iter()
            .map(|file| json!({ "type": "localImage", "path": file }))
            .collect();
        input.push(json!({ "type": "text", "text": message.text, "text_elements": [] }));
        json!({ "threadId": state.thread, "input": input, "clientUserMessageId": message.id })
    }
}

fn questions(params: &Value) -> Value {
    let asked = params["questions"].as_array().into_iter().flatten();
    let questions: Vec<Value> = asked
        .map(|it| {
            let options = it["options"].as_array().into_iter().flatten().map(|option| {
                json!({ "id": option["label"], "label": option["label"], "description": option["description"] })
            });
            let mut question = json!({
                "id": it["id"], "question": it["question"], "header": it["header"], "multiSelect": false,
                "options": options.collect::<Value>(),
            });
            if it["isOther"] == true || it["options"].is_null() {
                question["freeTextQuestionId"] = it["id"].clone();
            }
            question
        })
        .collect();
    let first = questions.first().cloned().unwrap_or_default();
    json!({
        "kind": "question", "question": first["question"].as_str().unwrap_or_default(),
        "options": if first["options"].is_array() { first["options"].clone() } else { json!([]) },
        "questions": questions,
    })
}

impl Driver for Codex {
    fn send(&self, message: &Message) -> bool {
        let mut params = self.turn_params(message);
        let hear = Arc::clone(&self.hear);
        let id = message.id.clone();
        let (turn, options) = {
            let state = lock(&self.state);
            (state.turn.clone(), state.options.clone())
        };
        let took = move |answer: Result<Value, String>| match answer {
            Ok(_) => hear(Said::Took(id)),
            Err(error) => hear(Said::Ended {
                outcome: "failure",
                error: Some(error),
                duration: None,
            }),
        };
        if let Some(turn) = turn {
            params["expectedTurnId"] = json!(turn);
            self.rpc().ask("turn/steer", params, took);
            return false;
        }
        let (approvals, sandbox) = permission(&options);
        params["approvalPolicy"] = json!(approvals);
        params["sandboxPolicy"] = match sandbox {
            "danger-full-access" => json!({ "type": "dangerFullAccess" }),
            "read-only" => json!({ "type": "readOnly", "networkAccess": false }),
            _ => json!({
                "type": "workspaceWrite", "writableRoots": [], "networkAccess": false,
                "excludeTmpdirEnvVar": false, "excludeSlashTmp": false,
            }),
        };
        for name in ["model", "effort"] {
            if let Some(value) = options.get(name) {
                params[name] = json!(value);
            }
        }
        self.rpc().ask("turn/start", params, took);
        false
    }

    fn interrupt(&self) {
        let (thread, turn, asked) = {
            let mut state = lock(&self.state);
            (
                state.thread.clone(),
                state.turn.clone(),
                std::mem::take(&mut state.asked),
            )
        };
        for (key, (id, method, _)) in asked {
            if method == "item/tool/requestUserInput" {
                self.rpc().answer(&id, json!({ "answers": {} }));
            } else {
                self.rpc().answer(&id, json!({ "decision": "cancel" }));
            }
            (self.hear)(Said::AskEnded(key));
        }
        if let Some(turn) = turn {
            let params = json!({ "threadId": thread, "turnId": turn });
            self.rpc().ask("turn/interrupt", params, |_| {});
        }
    }

    fn decide(&self, ask: &str, option: &str, _words: Option<&str>) {
        let Some((id, method, params)) = lock(&self.state).asked.remove(ask) else {
            return;
        };
        if method != "item/permissions/requestApproval" {
            return self.rpc().answer(&id, json!({ "decision": option }));
        }
        let granted = if option == "decline" {
            json!({})
        } else {
            params["permissions"].clone()
        };
        let scope = if option == "acceptForSession" {
            "session"
        } else {
            "turn"
        };
        self.rpc()
            .answer(&id, json!({ "permissions": granted, "scope": scope }));
    }

    fn reply(&self, ask: &str, answers: &[Value]) {
        let Some((id, _, _)) = lock(&self.state).asked.remove(ask) else {
            return;
        };
        let mut given = json!({});
        for answer in answers {
            let chosen = answer["optionIds"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str);
            let words: Vec<&str> = chosen.chain(answer["other"].as_str()).collect();
            given[answer["questionId"].as_str().unwrap_or_default()] = json!({ "answers": words });
        }
        self.rpc().answer(&id, json!({ "answers": given }));
    }

    fn set(&self, name: &str, options: &Options) -> bool {
        // Each turn is started with the choices in force.
        let mut state = lock(&self.state);
        state.options = options.clone();
        let model = options.get("model").filter(|_| name == "model");
        // One its provider came up with after this program was started is unknown to it.
        let knows = model
            .is_none_or(|it| state.models.is_empty() || state.models.iter().any(|own| own == it));
        drop(state);
        if let Some(model) = model {
            (self.hear)(Said::Model(model.into()));
        }
        knows
    }

    fn compact(&self, _instructions: &str) -> bool {
        let thread = lock(&self.state).thread.clone();
        let hear = Arc::clone(&self.hear);
        self.rpc().ask(
            "thread/compact/start",
            json!({ "threadId": thread }),
            move |answer| {
                if let Err(error) = answer {
                    hear(Said::Ended {
                        outcome: "failure",
                        error: Some(error),
                        duration: None,
                    });
                }
            },
        );
        true
    }

    fn steers(&self) -> bool {
        true
    }

    fn busy(&self) -> bool {
        let thread = {
            let state = lock(&self.state);
            if state.helpers.values().any(|works| *works) {
                return true;
            }
            state.thread.clone()
        };
        let one = json!({ "threadId": thread, "limit": 1 });
        match self
            .rpc()
            .call("thread/backgroundTerminals/list", one, MOMENT)
        {
            Ok(list) => list["data"].as_array().is_some_and(|it| !it.is_empty()),
            // An older one does not know the question. One that is slow is asked again later.
            Err(error) => error.ends_with("in time"),
        }
    }

    fn stop(&self) {
        self.rpc().stop();
    }
}

/// The command itself, without the shell that Codex hands it to.
fn unwrapped(command: &Value) -> String {
    let command = command.as_str().unwrap_or_default();
    let words = split_posix_shell_words(command);
    let is_shell = |it: &str| matches!(it.rsplit('/').next(), Some("zsh" | "bash" | "sh"));
    match words.as_slice() {
        [shell, how, inner] if is_shell(shell) && matches!(how.as_str(), "-lc" | "-c") => {
            inner.clone()
        }
        _ => command.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As Codex 0.180 tells it.
    #[test]
    fn follows_the_conversations_of_helpers() {
        let heard: Arc<Mutex<Vec<Value>>> = Arc::default();
        let own = Arc::clone(&heard);
        let codex = Codex {
            rpc: OnceLock::new(),
            hear: Arc::new(move |said| {
                let told = match said {
                    Said::Tool {
                        id, name, helper, ..
                    } => json!([id, name, helper]),
                    Said::Whole { text, helper, .. } => json!([text, helper]),
                    Said::Helper { news, .. } => json!([news["state"], news["report"]]),
                    Said::Began | Said::Ended { .. } => json!("turn"),
                    _ => return,
                };
                lock(&own).push(told);
            }),
            state: Mutex::new(State {
                thread: "own".into(),
                ..State::default()
            }),
        };
        let item = |thread: &str, item: Value| {
            codex.notice(
                "item/completed",
                &json!({ "threadId": thread, "item": item }),
            );
        };
        let said = json!({ "type": "agentMessage", "id": "m", "text": "Hi." });
        // Nobody told of this one.
        item("other", said.clone());
        item(
            "own",
            json!({
                "type": "subAgentActivity", "kind": "started", "agentThreadId": "h",
                "agentPath": "/root/say_hi", "model": "m",
            }),
        );
        codex.notice(
            "turn/started",
            &json!({ "threadId": "h", "turn": { "id": "t" } }),
        );
        item(
            "h",
            json!({ "type": "commandExecution", "id": "c", "command": "ls", "status": "completed" }),
        );
        item(
            "h",
            json!({
                "type": "subAgentActivity", "kind": "interacted", "agentThreadId": "own",
                "agentPath": "/root",
            }),
        );
        item("h", said.clone());
        codex.notice(
            "thread/tokenUsage/updated",
            &json!({ "threadId": "h", "tokenUsage": {} }),
        );
        codex.notice(
            "turn/completed",
            &json!({ "threadId": "h", "turn": { "status": "completed", "items": [said] } }),
        );
        item(
            "own",
            json!({ "type": "subAgentActivity", "kind": "completed", "agentThreadId": "h" }),
        );
        assert_eq!(
            *lock(&heard),
            [
                json!(["codex-helper:h", "Agent", null]),
                json!(["running", null]),
                json!(["running", null]),
                json!(["codex:c", "Bash", "h"]),
                json!(["Hi.", "h"]),
                json!(["completed", "Hi."]),
            ]
        );
    }

    #[test]
    fn shows_the_command_and_not_its_shell() {
        let shown = |command: &str| unwrapped(&json!(command));
        assert_eq!(
            shown(r#"/bin/zsh -lc "sed -n '1,20p' README.md""#),
            "sed -n '1,20p' README.md"
        );
        assert_eq!(
            shown("/bin/bash -lc 'echo \"a b\" | wc'"),
            "echo \"a b\" | wc"
        );
        assert_eq!(shown(r#"zsh -c "grep \"x\" \$HOME""#), r#"grep "x" $HOME"#);
        assert_eq!(shown("git -c 'a b' status"), "git -c 'a b' status");
        assert_eq!(shown("ls"), "ls");
    }

    #[test]
    fn exits_plan_mode_when_plan_item_completes() {
        let heard: Arc<Mutex<Vec<Value>>> = Arc::default();
        let own = Arc::clone(&heard);
        let mut opts = Options::default();
        opts.0.insert("interactionMode".into(), json!("plan"));
        let codex = Codex {
            rpc: OnceLock::new(),
            hear: Arc::new(move |said| match said {
                Said::PlanMode(on) => lock(&own).push(json!(["plan_mode", on])),
                Said::Ended { outcome, .. } => lock(&own).push(json!(["ended", outcome])),
                _ => {}
            }),
            state: Mutex::new(State {
                thread: "own".into(),
                options: opts,
                ..State::default()
            }),
        };
        codex.notice(
            "turn/started",
            &json!({ "threadId": "own", "turn": { "id": "t1" } }),
        );
        codex.notice(
            "item/completed",
            &json!({
                "threadId": "own",
                "item": { "type": "plan", "id": "p1", "text": "1. Do X" }
            }),
        );
        codex.notice(
            "turn/completed",
            &json!({ "threadId": "own", "turn": { "status": "completed" } }),
        );
        assert_eq!(
            *lock(&heard),
            [json!(["plan_mode", false]), json!(["ended", "success"])]
        );
        lock(&heard).clear();

        codex.notice(
            "turn/started",
            &json!({ "threadId": "own", "turn": { "id": "t2" } }),
        );
        codex.notice(
            "item/completed",
            &json!({
                "threadId": "own",
                "item": { "type": "plan", "id": "p2", "text": "2. Do Y" }
            }),
        );
        codex.notice(
            "turn/completed",
            &json!({ "threadId": "own", "turn": { "status": "interrupted" } }),
        );
        assert_eq!(*lock(&heard), [json!(["ended", "cancellation"])]);
    }
}
