//! Codex through its app server, the interface its own editor extensions use.

use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock, Weak};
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
    own: Weak<Self>,
    rpc: OnceLock<Rpc>,
    hear: Hear,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    thread: String,
    turn: Option<String>,
    plan_seq: u64,
    options: Options,
    /// Options that were active when the running turn started; changes require a fresh `turn/start`.
    applied_options: Option<Options>,
    /// Model reported by Codex when the user has not explicitly pinned one.
    current_model: Option<String>,
    /// Approvals and questions it waits for: how to answer, and what was asked.
    asked: HashMap<String, (Value, String, Value)>,
    retrying: bool,
    compacting: bool,
    interrupting: bool,
    /// Steers that could not join the active turn (e.g. option change, compaction, or race) and will
    /// be dispatched via `turn/start` as soon as the active turn completes.
    deferred_starts: VecDeque<Message>,
    /// The conversations of its helpers, and of these the ones that are at work.
    helpers: HashMap<String, bool>,
    /// The names of the MCP servers it got from us.
    servers: Vec<String>,
    /// The models it knows.
    models: Vec<String>,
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
    // When Codex is bound to a custom provider from Settings -> Models, provider routing and auth
    // are injected via JSON-RPC `thread/start` / `thread/resume` `config` (avoiding Windows `.cmd`
    // quote mangling and stale `~/.codex/config.toml` conflicts). Only fall back to `served`
    // discovery when no custom provider is configured.
    if start.own.codex_thread_config.is_none() && !start.own.env.contains_key("CODEX_HOME") {
        command.args(served::codex_arguments_for(
            Some(start.folder),
            Some(start.own),
        ));
    }
    let codex = Arc::new_cyclic(|own| Codex {
        own: own.clone(),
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
    let mut config_map = serde_json::Map::new();
    if let Some(bound_cfg) = start
        .own
        .codex_thread_config
        .as_ref()
        .and_then(Value::as_object)
    {
        for (k, v) in bound_cfg {
            config_map.insert(k.clone(), v.clone());
        }
        params["modelProvider"] = json!("gugugaga_bound");
    }
    if !start.servers.is_empty() {
        if let Some(srv_cfg) = servers::codex(start.servers).as_object() {
            for (k, v) in srv_cfg {
                config_map.insert(k.clone(), v.clone());
            }
        }
        lock(&codex.state).servers = servers::names(start.servers);
    }
    if !config_map.is_empty() {
        params["config"] = Value::Object(config_map);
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
        lock(&codex.state).current_model = Some(model.into());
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
            let names = models["data"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|it| it["model"].as_str());
            lock(&own.state).models = names.map(Into::into).collect();
            (own.hear)(Said::Models(super::models::parse_codex_models(&models)));
        },
    );
    (codex.hear)(Said::Ready);
    Ok(())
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
                state.plan_seq += 1;
                state.retrying = false;
                state.interrupting = false;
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
            "item/agentMessage/delta" => {
                self.clear_retry_of(helper.as_deref());
                hear(Said::Text {
                    id: format!("codex:{}", text("itemId")),
                    role: "assistant",
                    text: text("delta"),
                    helper: helper.clone(),
                });
            }
            "item/plan/delta" => {
                self.clear_retry_of(helper.as_deref());
                if helper.is_none() {
                    hear(Said::Plan {
                        id: format!("codex-plan-doc:{}", text("itemId")),
                        text: text("delta"),
                        file_path: None,
                        done: false,
                    });
                } else {
                    hear(Said::Text {
                        id: format!("codex:{}", text("itemId")),
                        role: "assistant",
                        text: text("delta"),
                        helper: helper.clone(),
                    });
                }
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
                    lock(&self.state).compacting = true;
                    hear(Said::Activity(Some(super::activity::text(
                        super::activity::COMPACTING,
                    ))));
                }
                self.item(item, false, helper);
            }
            "item/completed" => {
                self.clear_retry_of(helper.as_deref());
                if item["type"] == "contextCompaction" && helper.is_none() {
                    lock(&self.state).compacting = false;
                    hear(Said::Activity(None));
                }
                self.item(item, true, helper);
            }
            "turn/plan/updated" => {
                let tid = text("turnId");
                let id = if tid.is_empty() {
                    let state = lock(&self.state);
                    match state.turn.as_deref().filter(|s| !s.is_empty()) {
                        Some(cur) => format!("codex-plan:{cur}"),
                        None => format!("codex-plan:seq-{}", state.plan_seq),
                    }
                } else {
                    format!("codex-plan:{tid}")
                };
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
                lock(&self.state).compacting = false;
                hear(Said::Activity(None));
                hear(Said::Note("对话已压缩".into()));
            }
            "model/rerouted" => {
                if let Some(model) = params["toModel"].as_str() {
                    lock(&self.state).current_model = Some(model.into());
                    hear(Said::Model(model.into()));
                }
            }
            "turn/completed" => {
                let (next_deferred, options) = {
                    let mut state = lock(&self.state);
                    state.turn = None;
                    state.retrying = false;
                    state.compacting = false;
                    state.interrupting = false;
                    state.applied_options = None;
                    let next = state.deferred_starts.pop_front();
                    (next, state.options.clone())
                };
                let turn = &params["turn"];
                let outcome = match turn["status"].as_str() {
                    Some("completed") => "success",
                    Some("interrupted") => "cancellation",
                    _ => "failure",
                };
                // Keep Plan Mode active until the user explicitly approves or exits Plan Mode.
                hear(Said::Ended {
                    outcome,
                    error: turn["error"]["message"].as_str().map(Into::into),
                    duration: turn["durationMs"].as_u64(),
                });
                if let Some(msg) = next_deferred {
                    if outcome != "cancellation" {
                        self.start_turn(&msg, &options);
                    }
                }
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
            "agentMessage" if done => {
                // request_user_input_async is an agent message, not a JSON-RPC request.
                // Its text is the fallback rendering of the same questions.
                if helper.is_none() {
                    if let Some(prompt) = async_prompt(item) {
                        return hear(Said::Asks { id, item: prompt });
                    }
                }
                let text = item["text"].as_str().unwrap_or_default();
                hear(Said::Whole {
                    id,
                    role: "assistant",
                    text: text.into(),
                    helper: helper.clone(),
                });
            }
            "plan" if done => {
                let text = item["text"].as_str().unwrap_or_default();
                if helper.is_none() {
                    if !text.trim().is_empty() {
                        hear(Said::Plan {
                            id: format!(
                                "codex-plan-doc:{}",
                                item["id"].as_str().unwrap_or_default()
                            ),
                            text: text.into(),
                            file_path: None,
                            done: true,
                        });
                    }
                } else {
                    hear(Said::Whole {
                        id,
                        role: "assistant",
                        text: text.into(),
                        helper: helper.clone(),
                    });
                }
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
                if done && !failed {
                    super::driver::output_images(
                        hear,
                        &id,
                        &item["result"]["content"],
                        helper.clone(),
                    );
                }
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
            "imageGeneration" if done && !failed => {
                if let Some(path) = generated_image(item) {
                    hear(Said::Pictures {
                        id: id.clone(),
                        paths: vec![path],
                        helper: helper.clone(),
                    });
                }
            }
            "dynamicToolCall" if done && !failed => {
                super::driver::output_images(hear, &id, &item["contentItems"], helper.clone());
            }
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

    fn start_turn(&self, message: &Message, options: &Options) {
        let (thread, current_model) = {
            let mut state = lock(&self.state);
            state.applied_options = Some(options.clone());
            state.interrupting = false;
            (state.thread.clone(), state.current_model.clone())
        };
        let params = build_turn_start_params(&thread, message, options, current_model.as_deref());
        let hear = Arc::clone(&self.hear);
        let id = message.id.clone();
        self.rpc()
            .ask("turn/start", params, move |answer| match answer {
                Ok(_) => hear(Said::Took(id)),
                Err(error) => hear(Said::Ended {
                    outcome: "failure",
                    error: Some(error),
                    duration: None,
                }),
            });
    }
}

fn turn_base_params(thread: &str, message: &Message) -> Value {
    let mut input: Vec<Value> = message
        .images
        .iter()
        .map(|file| json!({ "type": "localImage", "path": file }))
        .collect();
    input.push(json!({ "type": "text", "text": message.text, "text_elements": [] }));
    json!({ "threadId": thread, "input": input, "clientUserMessageId": message.id })
}

fn build_collaboration_mode(options: &Options, current_model: Option<&str>) -> Value {
    let mode = if options.get("interactionMode") == Some("plan") {
        "plan"
    } else {
        "default"
    };
    let model = options.get("model").or(current_model);
    let mut settings = json!({
        "reasoning_effort": options.get("effort"),
        "developer_instructions": Value::Null,
    });
    if let Some(m) = model.filter(|s| !s.is_empty()) {
        settings["model"] = json!(m);
    }
    json!({
        "mode": mode,
        "settings": settings,
    })
}

fn build_turn_start_params(
    thread: &str,
    message: &Message,
    options: &Options,
    current_model: Option<&str>,
) -> Value {
    let mut params = turn_base_params(thread, message);
    let (approvals, sandbox) = permission(options);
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
    params["collaborationMode"] = build_collaboration_mode(options, current_model);
    params
}

fn options_match_for_steer(applied: Option<&Options>, current: &Options) -> bool {
    let Some(applied) = applied else {
        return true;
    };
    ["model", "effort", "interactionMode", "permissionMode"]
        .iter()
        .all(|key| applied.get(key) == current.get(key))
}

pub(crate) fn generated_image(item: &Value) -> Option<String> {
    if let Some(path) = item["savedPath"]
        .as_str()
        .or_else(|| item["saved_path"].as_str())
        .filter(|p| !p.is_empty())
    {
        return Some(path.to_owned());
    }
    let data = item["result"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 44 << 20)?;
    if data.starts_with("data:image/") {
        return Some(data.to_owned());
    }
    Some(format!("data:image/png;base64,{data}"))
}

fn async_prompt(item: &Value) -> Option<Value> {
    let questions = item["questions"].as_array()?;
    let valid: Vec<_> = questions
        .iter()
        .filter(|q| {
            q["title"]
                .as_str()
                .or_else(|| q["question"].as_str())
                .is_some_and(|t| !t.trim().is_empty())
        })
        .cloned()
        .collect();
    if valid.is_empty() {
        return None;
    }
    let mut prompt = super::driver::prompt_questions(&valid);
    prompt["delivery"] = json!("async");
    Some(prompt)
}

fn questions(params: &Value) -> Value {
    let asked = params["questions"].as_array().into_iter().flatten();
    let questions: Vec<Value> = asked
        .map(|it| {
            let options = it["options"].as_array().into_iter().flatten().map(|option| {
                json!({ "id": option["label"], "label": option["label"], "description": option["description"] })
            });
            let mut question = json!({
                "id": it["id"], "question": it["question"], "header": it["header"], "multiSelect": it["multiSelect"] == true || it["is_multi_select"] == true,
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
        let (thread, turn, options, can_steer) = {
            let mut state = lock(&self.state);
            let turn = state.turn.clone();
            let can_steer = turn.is_some()
                && !state.interrupting
                && !state.compacting
                && options_match_for_steer(state.applied_options.as_ref(), &state.options);
            if turn.is_some() && !can_steer {
                state.deferred_starts.push_back(message.clone());
                return false;
            }
            (state.thread.clone(), turn, state.options.clone(), can_steer)
        };
        if let Some(turn) = turn.filter(|_| can_steer) {
            let mut params = turn_base_params(&thread, message);
            params["expectedTurnId"] = json!(turn);
            let hear = Arc::clone(&self.hear);
            let own = self.own.clone();
            let msg = message.clone();
            let id = message.id.clone();
            self.rpc()
                .ask("turn/steer", params, move |answer| match answer {
                    Ok(_) => hear(Said::Took(id)),
                    Err(_) => {
                        // Never fail the active turn if `turn/steer` raced with turn completion or
                        // hit `activeTurnNotSteerable`: fall back cleanly to `turn/start`.
                        if let Some(codex) = own.upgrade() {
                            let start_now = {
                                let mut state = lock(&codex.state);
                                if state.turn.is_none() {
                                    Some(state.options.clone())
                                } else {
                                    state.deferred_starts.push_back(msg.clone());
                                    None
                                }
                            };
                            if let Some(latest_options) = start_now {
                                codex.start_turn(&msg, &latest_options);
                            }
                        }
                    }
                });
            return false;
        }
        self.start_turn(message, &options);
        false
    }

    fn interrupt(&self) {
        let (thread, turn, asked) = {
            let mut state = lock(&self.state);
            state.interrupting = true;
            state.deferred_starts.clear();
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

    #[test]
    fn async_questions_use_the_question_card_without_echoing_the_fallback_message() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&events);
        let codex = Codex {
            own: Weak::new(),
            rpc: OnceLock::new(),
            hear: Arc::new(move |said| lock(&seen).push(said)),
            state: Mutex::default(),
        };
        let message = json!({"id":"async-1", "type":"agentMessage", "delivery":"async",
            "text":"Which?\n- (Recommended) A\n- B",
            "questions":[{"title":"Which?", "options":["(Recommended) A","B"]},
                {"title":"More?", "options":null},
                {"title":"Files", "multiSelect":true, "options":["One","Two"]}]});
        codex.item(&message, false, None);
        codex.item(&message, true, None);
        let events = lock(&events);
        let [Said::Asks { id, item }] = &events[..] else {
            panic!("expected one question card")
        };
        assert_eq!(id, "codex:async-1");
        assert_eq!(item["delivery"], "async");
        assert_eq!(item["question"], "Which?");
        assert_eq!(item["options"][0]["label"], "(Recommended) A");
        assert_eq!(item["questions"][1]["freeTextQuestionId"], "q1");
        assert_eq!(item["questions"][2]["multiSelect"], true);
        let reply = super::super::driver::format_question_reply(
            item["questions"].as_array().unwrap(),
            &[
                json!({"questionId":"q0","optionIds":["B"]}),
                json!({"questionId":"q1","other":"Ready"}),
                json!({"questionId":"q2","optionIds":["One","Two"]}),
            ],
        );
        assert_eq!(
            reply,
            "Which?\n- B\n\nMore?\n- Ready\n\nFiles\n- One\n- Two"
        );
        assert!(async_prompt(&json!({"questions":null})).is_none());
        assert!(async_prompt(&json!({"questions":[{"title":" "}]})).is_none());
    }

    #[test]
    fn keeps_saved_generated_images_and_image_blocks() {
        let path = generated_image(&json!({"savedPath":"/tmp/render 1.png","result":"fallback"}));
        assert_eq!(path.as_deref(), Some("/tmp/render 1.png"));
        assert_eq!(generated_image(&json!({"fileId":"only-id"})), None);
        assert_eq!(
            super::super::image_ref(
                &json!({"type":"image","data":"aGVsbG8=","mimeType":"image/jpeg"})
            )
            .as_deref(),
            Some("data:image/jpeg;base64,aGVsbG8=")
        );
        assert!(super::super::image_ref(&json!({"type":"text","path":"wrong.png"})).is_none());
    }

    /// As Codex 0.180 tells it.
    #[test]
    fn follows_the_conversations_of_helpers() {
        let heard: Arc<Mutex<Vec<Value>>> = Arc::default();
        let own = Arc::clone(&heard);
        let codex = Codex {
            own: Weak::new(),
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
    fn emits_plan_document_and_keeps_plan_mode_until_user_approves() {
        let heard: Arc<Mutex<Vec<Value>>> = Arc::default();
        let own = Arc::clone(&heard);
        let mut opts = Options::default();
        opts.0.insert("interactionMode".into(), json!("plan"));
        opts.0.insert("model".into(), json!("gpt-5.4"));
        opts.0.insert("effort".into(), json!("high"));

        // Verify turn/start sends collaborationMode = plan with model & reasoning_effort.
        let start_params = build_turn_start_params(
            "own",
            &Message {
                id: "m1".into(),
                text: "Design it".into(),
                images: Vec::new(),
                steers: false,
            },
            &opts,
            None,
        );
        assert_eq!(start_params["collaborationMode"]["mode"], "plan");
        assert_eq!(
            start_params["collaborationMode"]["settings"]["model"],
            "gpt-5.4"
        );
        assert_eq!(
            start_params["collaborationMode"]["settings"]["reasoning_effort"],
            "high"
        );
        assert!(start_params["collaborationMode"]["settings"]["developer_instructions"].is_null());

        let codex = Codex {
            own: Weak::new(),
            rpc: OnceLock::new(),
            hear: Arc::new(move |said| match said {
                Said::PlanMode(on) => lock(&own).push(json!(["plan_mode", on])),
                Said::Plan { id, text, done, .. } => {
                    lock(&own).push(json!(["plan", id, text, done]))
                }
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
            "item/plan/delta",
            &json!({ "threadId": "own", "itemId": "p1", "delta": "1. Do " }),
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
        // Must emit structured Plan items and MUST NOT auto-exit plan mode before approval!
        assert_eq!(
            *lock(&heard),
            [
                json!(["plan", "codex-plan-doc:p1", "1. Do ", false]),
                json!(["plan", "codex-plan-doc:p1", "1. Do X", true]),
                json!(["ended", "success"]),
            ]
        );
    }

    #[test]
    fn guards_steer_when_turn_options_change() {
        let mut a = Options::default();
        a.0.insert("model".into(), json!("gpt-5.4"));
        a.0.insert("interactionMode".into(), json!("default"));
        let mut b = a.clone();
        assert!(options_match_for_steer(Some(&a), &b));
        b.0.insert("interactionMode".into(), json!("plan"));
        assert!(!options_match_for_steer(Some(&a), &b));
    }
}
