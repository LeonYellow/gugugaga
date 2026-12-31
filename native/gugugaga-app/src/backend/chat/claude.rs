//! Claude Code in its stream-json mode, the one its own SDK uses: every line a message, and control
//! requests both ways for permissions, models and interrupting.

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::super::new_id;
use super::driver::{approval, Driver, Hear, Message, Options, Said, Start};
use super::helpers;
use super::process::Process;
use super::servers;
use crate::host::lock;

/// How long it may take to say whether it has a conversation.
const PATIENCE: Duration = Duration::from_secs(30);
/// How long the first message waits for MCP servers, of which some are only just downloaded.
const CONNECTING: Duration = Duration::from_secs(20);

/// Whether it has the conversation it is to go on with. It ends at once when it does not, and answers
/// our greeting when it does.
enum Resuming {
    No,
    Unsure(Sender<Result<(), String>>),
    /// Nobody listens to it any more.
    Refused,
}

struct Claude {
    process: Mutex<Option<Process>>,
    resuming: Mutex<Resuming>,
    hear: Hear,
    /// Permissions and questions it waits for: its request, and what it wants to run.
    asked: Mutex<HashMap<String, Value>>,
    next: AtomicU64,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    session: String,
    /// The message being streamed per producer ("" for root, tool id for helpers).
    message: String,
    helper_messages: HashMap<String, String>,
    parts: HashMap<String, usize>,
    /// Set by our own interrupt, which Claude reports as an error.
    interrupted: bool,
    model: String,
    usage: Value,
    /// How many commands, watches and helpers it has in the background.
    tasks: usize,
    /// What it set itself to do at later times: again and again, and once.
    crons: usize,
    wakes: bool,
    retrying: bool,
    compacting: bool,
    thinking: Vec<usize>,
    /// The helpers by the names it has for them, each with the call it came from.
    helpers: HashMap<String, String>,
    /// It has answered our greeting, and it still connects to servers it got from us.
    greeted: bool,
    connects: bool,
}

fn permission(options: &Options) -> &'static str {
    match options.permission() {
        "plan" => "plan",
        "accept-edits" => "acceptEdits",
        "auto" => "auto",
        "full-access" => "bypassPermissions",
        _ => "default",
    }
}

pub fn start(start: &Start) -> Result<Arc<dyn Driver>, String> {
    let mut command = start.program("claude");
    let session = start.resume.map_or_else(new_id, Into::into);
    command.current_dir(start.folder).args([
        "--output-format",
        "stream-json",
        "--verbose",
        "--input-format",
        "stream-json",
        "--permission-prompt-tool=stdio",
        "--include-partial-messages",
        "--replay-user-messages",
        "--thinking-display",
        "summarized",
        // Only makes full access possible; the mode below decides.
        "--allow-dangerously-skip-permissions",
        &format!("--permission-mode={}", permission(start.options)),
    ]);
    command.arg(match start.resume {
        Some(session) => format!("--resume={session}"),
        None => format!("--session-id={session}"),
    });
    for (name, flag) in [("model", "--model"), ("effort", "--effort")] {
        if let Some(value) = start.options.get(name) {
            command.args([flag, value]);
        }
    }
    command.env("CLAUDE_CODE_ENTRYPOINT", "sdk-ts");
    // Without these it keeps no list of tasks, and tells little of helpers it waits for.
    for name in [
        "CLAUDE_CODE_ENABLE_TODO_TOOLS",
        "CLAUDE_CODE_FORWARD_SUBAGENT_TEXT",
    ] {
        if !start.own.env.contains_key(name) && std::env::var_os(name).is_none() {
            command.env(name, "1");
        }
    }
    let (sender, known) = channel();
    let claude = Arc::new(Claude {
        process: Mutex::default(),
        resuming: Mutex::new(match start.resume {
            Some(_) => Resuming::Unsure(sender),
            None => Resuming::No,
        }),
        hear: Arc::clone(&start.hear),
        asked: Mutex::default(),
        next: AtomicU64::new(1),
        state: Mutex::new(State {
            session: session.clone(),
            ..State::default()
        }),
    });
    let own = Arc::clone(&claude);
    let process = Process::start(command, move |message| match message {
        Some(message) => own.receive(&message),
        None => {
            let words = lock(&own.process).as_ref().map(Process::complaints);
            let words = words.filter(|it| !it.is_empty());
            if !own.refuse(words.as_deref()) {
                (own.hear)(Said::Gone(words));
            }
        }
    })?;
    *lock(&claude.process) = Some(process);
    (claude.hear)(Said::Session(session));
    let mut initialize = json!({ "subtype": "initialize" });
    if let Some(instructions) = start.instructions {
        initialize["appendSystemPrompt"] = json!(instructions);
        // They change between starts, and the newest count.
        initialize["systemPromptSnapshot"] = json!(false);
    }
    lock(&claude.state).connects = !start.servers.is_empty();
    claude.control("initialize", initialize);
    if !start.servers.is_empty() {
        let all = servers::claude(start.servers);
        claude.control(
            "servers",
            json!({ "subtype": "mcp_set_servers", "servers": all }),
        );
        let own = Arc::downgrade(&claude);
        std::thread::spawn(move || {
            std::thread::sleep(CONNECTING);
            if let Some(own) = own.upgrade() {
                own.connected();
            }
        });
    }
    if start.resume.is_some() {
        known.recv_timeout(PATIENCE).unwrap_or_else(|_| {
            // It is only slow, unless it refused just now.
            claude.agree();
            if claude.refuse(None) {
                return Err("Claude ended".into());
            }
            Ok(())
        })?;
    }
    Ok(claude)
}

impl Claude {
    /// It can go on with the conversation.
    fn agree(&self) {
        let mut resuming = lock(&self.resuming);
        if let Resuming::Unsure(waiting) = &*resuming {
            let _ = waiting.send(Ok(()));
            *resuming = Resuming::No;
        }
    }

    /// It cannot go on with the conversation. False when that is not what was asked of it.
    fn refuse(&self, why: Option<&str>) -> bool {
        let mut resuming = lock(&self.resuming);
        if let Resuming::Unsure(waiting) = &*resuming {
            let _ = waiting.send(Err(why.unwrap_or("Claude ended").into()));
            *resuming = Resuming::Refused;
        }
        matches!(*resuming, Resuming::Refused)
    }

    fn write(&self, message: &Value) {
        if let Some(process) = &*lock(&self.process) {
            process.send(message);
        }
    }

    /// Asks Claude for something. `kind` comes back with the answer.
    fn control(&self, kind: &str, request: Value) {
        let id = format!("{kind}-{}", self.next.fetch_add(1, Ordering::Relaxed));
        self.write(&json!({ "type": "control_request", "request_id": id, "request": request }));
    }

    fn receive(&self, message: &Value) {
        let hear = &self.hear;
        let helper = message["parent_tool_use_id"]
            .as_str()
            .map(ToOwned::to_owned);
        match message["type"].as_str().unwrap_or_default() {
            "control_response" => self.answered(&message["response"]),
            "control_request" => self.asks(message),
            "control_cancel_request" => {
                let id = message["request_id"].as_str().unwrap_or_default();
                if lock(&self.asked).remove(id).is_some() {
                    hear(Said::AskEnded(id.into()));
                }
            }
            "system" => match message["subtype"].as_str().unwrap_or_default() {
                "init" => {
                    if let Some(session) = message["session_id"].as_str() {
                        session.clone_into(&mut lock(&self.state).session);
                        hear(Said::Session(session.into()));
                    }
                    if let Some(model) = message["model"].as_str() {
                        model.clone_into(&mut lock(&self.state).model);
                        hear(Said::Model(model.into()));
                    }
                    if message["permissionMode"].as_str() == Some("plan") {
                        hear(Said::PlanMode(true));
                    }
                    lock(&self.state).wakes = false;
                    hear(Said::Began);
                }
                "compact_boundary" => {
                    let mut state = lock(&self.state);
                    state.usage = Value::Null;
                    state.compacting = false;
                    drop(state);
                    hear(Said::Activity(None));
                    hear(Said::Context(json!({
                        "used": { "kind": "unknown", "capturedAt": super::super::now() },
                    })));
                    hear(Said::Note("对话已压缩".into()));
                }
                "status" => {
                    let compacting = message["status"] == "compacting";
                    lock(&self.state).compacting = compacting;
                    let active =
                        compacting.then(|| super::activity::text(super::activity::COMPACTING));
                    hear(Said::Activity(active));
                }
                "background_tasks_changed" => {
                    lock(&self.state).tasks = message["tasks"].as_array().map_or(0, Vec::len);
                }
                "task_started" | "task_progress" | "task_updated" | "task_notification" => {
                    self.helper(message);
                }
                "api_retry" if helper.is_none() => {
                    lock(&self.state).retrying = true;
                    hear(Said::Activity(Some(super::activity::claude_retry(message))));
                }
                _ => {}
            },
            "stream_event" => self.stream(&message["event"], helper),
            "assistant" => self.assistant(&message["message"], helper),
            "user" => {
                if message["isReplay"] == true {
                    if let Some(id) = message["uuid"].as_str() {
                        hear(Said::Took(id.into()));
                    }
                    return;
                }
                for part in message["message"]["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    if part["type"] == "tool_result" {
                        hear(Said::ToolEnded {
                            id: tool(part["tool_use_id"].as_str().unwrap_or_default()),
                            output: Some(output(&part["content"])),
                            failed: part["is_error"] == true,
                        });
                    }
                }
            }
            // It comes with the answers, as often as something is new.
            "rate_limit_event" => hear(Said::Limits(message["rate_limit_info"].clone())),
            "result" => {
                let error = message["errors"][0].as_str();
                if !self.refuse(error.or_else(|| message["result"].as_str())) {
                    self.ended(message);
                }
            }
            _ => {}
        }
    }

    /// News of a helper. Commands in the background are told of the same way, and are none.
    fn helper(&self, message: &Value) {
        let kind = message["subtype"].as_str().unwrap_or_default();
        let name = message["task_id"].as_str().unwrap_or_default();
        let call = {
            let mut state = lock(&self.state);
            let known = state.helpers.get(name).cloned();
            let new = message["tool_use_id"].as_str();
            let new =
                new.filter(|_| kind == "task_started" && message["task_type"] == "local_agent");
            match (known, new) {
                (Some(known), _) => known,
                (None, Some(new)) => {
                    state.helpers.insert(name.to_owned(), new.to_owned());
                    new.to_owned()
                }
                (None, None) => return,
            }
        };
        let news = match kind {
            "task_started" => helpers::begins(&call),
            "task_progress" => json!({ "doing": message["description"] }),
            "task_notification" => {
                helpers::ends(message["status"].as_str(), message["summary"].as_str())
            }
            _ => match message["patch"]["status"].as_str() {
                Some("running" | "pending") | None => return,
                ended => helpers::ends(ended, None),
            },
        };
        (self.hear)(Said::Helper {
            call: tool(&call),
            news,
        });
    }

    fn answered(&self, response: &Value) {
        let kind = response["request_id"].as_str().unwrap_or_default();
        let value = &response["response"];
        if kind.starts_with("servers") {
            let all = value["errors"].as_object().into_iter().flatten();
            for (name, error) in all {
                (self.hear)(Said::Note(servers::failed(name, error)));
            }
            if response["subtype"] == "error" {
                (self.hear)(Said::Note(servers::failed("", &response["error"])));
            }
            return self.connected();
        }
        if !kind.starts_with("initialize") {
            return;
        }
        self.agree();
        if response["subtype"] == "error" {
            let error = response["error"]
                .as_str()
                .unwrap_or("Claude could not start");
            return (self.hear)(Said::Note(error.into()));
        }
        let commands = value["commands"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|it| {
                let mut command = json!({
                    "name": it["name"], "kind": "command", "kindUnspecified": true,
                    "description": it["description"],
                });
                if it["argumentHint"]
                    .as_str()
                    .is_some_and(|hint| !hint.is_empty())
                {
                    command["argumentHint"] = it["argumentHint"].clone();
                }
                command
            });
        (self.hear)(Said::Commands(commands.collect()));
        if value["account"].is_object() {
            (self.hear)(Said::Account(value["account"].clone()));
        }
        let offered = value["models"].as_array().cloned().unwrap_or_default();
        let standard = offered.iter().find(|it| it["value"] == "default");
        let standard = standard
            .map(|it| it["resolvedModel"].clone())
            .unwrap_or_default();
        let named: Vec<&Value> = offered
            .iter()
            .filter(|it| it["value"] != "default")
            .collect();
        let known = named.iter().any(|it| it["resolvedModel"] == standard);
        let models = offered.iter().filter(|it| it["value"] != "default" || !known).map(|it| {
            let efforts = it["supportedEffortLevels"].as_array().into_iter().flatten();
            json!({
                "id": it["value"],
                "label": it["displayName"],
                "description": it["description"],
                "resolvedModel": it["resolvedModel"],
                "isDefault": it["value"] == "default" || it["resolvedModel"] == standard,
                "efforts": efforts.map(|it| json!({ "value": it, "label": effort(it) })).collect::<Value>(),
                "supportsFastMode": it["supportsFastMode"] == true,
            })
        });
        let models: Vec<Value> = models.collect();
        if !models.is_empty() {
            (self.hear)(Said::Models(models));
        }
        let mut state = lock(&self.state);
        state.greeted = true;
        if !state.connects {
            drop(state);
            (self.hear)(Said::Ready);
        }
    }

    /// Its MCP servers are there, or it is not waited for them any longer.
    fn connected(&self) {
        let mut state = lock(&self.state);
        if std::mem::take(&mut state.connects) && state.greeted {
            drop(state);
            (self.hear)(Said::Ready);
        }
    }

    fn clear_retry(&self) {
        let mut state = lock(&self.state);
        if std::mem::take(&mut state.retrying) {
            drop(state);
            (self.hear)(Said::Activity(None));
        }
    }

    /// Text as it is written.
    fn stream(&self, event: &Value, helper: Option<String>) {
        if let Some(ref helper_id) = helper {
            match event["type"].as_str().unwrap_or_default() {
                "message_start" => {
                    if let Some(id) = event["message"]["id"].as_str() {
                        lock(&self.state)
                            .helper_messages
                            .insert(helper_id.clone(), id.to_owned());
                    }
                }
                "content_block_start" => {
                    let block = &event["content_block"];
                    if matches!(block["type"].as_str(), Some("tool_use" | "server_tool_use")) {
                        let id = block["id"].as_str().unwrap_or_default();
                        let name = block["name"].as_str().unwrap_or_default();
                        if !id.is_empty() && !name.is_empty() {
                            (self.hear)(Said::Tool {
                                id: tool(id),
                                name: name.into(),
                                input: json!({}),
                                helper,
                            });
                        }
                    }
                }
                "content_block_delta" => {
                    let delta = &event["delta"];
                    let (role, text) = match delta["type"].as_str() {
                        Some("text_delta") => ("assistant", &delta["text"]),
                        Some("thinking_delta") => ("reasoning", &delta["thinking"]),
                        _ => return,
                    };
                    let text = text.as_str().unwrap_or_default().to_owned();
                    let msg_id = lock(&self.state)
                        .helper_messages
                        .get(helper_id)
                        .cloned()
                        .unwrap_or_else(|| helper_id.clone());
                    let index = event["index"].as_u64().unwrap_or(0) as usize;
                    if !text.is_empty() {
                        (self.hear)(Said::Text {
                            id: self.block(&msg_id, index),
                            role,
                            text,
                            helper,
                        });
                    }
                }
                _ => {}
            }
            return;
        }
        match event["type"].as_str().unwrap_or_default() {
            "message_start" => {
                self.clear_retry();
                let id = event["message"]["id"].as_str().unwrap_or_default();
                let mut state = lock(&self.state);
                id.clone_into(&mut state.message);
                state.thinking.clear();
            }
            "content_block_start" => {
                self.clear_retry();
                let index = event["index"].as_u64().unwrap_or(0) as usize;
                let block = &event["content_block"];
                match block["type"].as_str() {
                    Some("thinking") => lock(&self.state).thinking.push(index),
                    Some("tool_use" | "server_tool_use") => {
                        let id = block["id"].as_str().unwrap_or_default();
                        let name = block["name"].as_str().unwrap_or_default();
                        if !id.is_empty() && !name.is_empty() {
                            (self.hear)(Said::Tool {
                                id: tool(id),
                                name: name.into(),
                                input: json!({}),
                                helper: None,
                            });
                        }
                    }
                    _ => {}
                }
            }
            "content_block_delta" => {
                self.clear_retry();
                let delta = &event["delta"];
                let (role, text) = match delta["type"].as_str() {
                    Some("text_delta") => ("assistant", &delta["text"]),
                    Some("thinking_delta") => ("reasoning", &delta["thinking"]),
                    _ => return,
                };
                let text = text.as_str().unwrap_or_default().to_owned();
                let id = self.block(
                    &lock(&self.state).message,
                    event["index"].as_u64().unwrap_or(0) as usize,
                );
                if !text.is_empty() {
                    (self.hear)(Said::Text {
                        id,
                        role,
                        text,
                        helper,
                    });
                }
            }
            "content_block_stop" => {
                let index = event["index"].as_u64().unwrap_or(0) as usize;
                let ended = {
                    let mut state = lock(&self.state);
                    if let Some(pos) = state.thinking.iter().position(|it| *it == index) {
                        state.thinking.swap_remove(pos);
                        Some(state.message.clone())
                    } else {
                        None
                    }
                };
                if let Some(msg) = ended {
                    (self.hear)(Said::ThoughtEnded(self.block(&msg, index)));
                }
            }
            _ => {}
        }
    }

    fn block(&self, message: &str, index: usize) -> String {
        format!("claude:{message}:{index}")
    }

    /// A finished part of an answer. Each message holds one, in the order they were streamed.
    fn assistant(&self, message: &Value, helper: Option<String>) {
        if helper.is_none() {
            self.clear_retry();
        }
        let id = message["id"].as_str().unwrap_or_default().to_owned();
        if helper.is_none() && message["usage"].is_object() {
            lock(&self.state).usage = message["usage"].clone();
        }
        for part in message["content"].as_array().into_iter().flatten() {
            let index = {
                let mut state = lock(&self.state);
                let count = state.parts.entry(id.clone()).or_default();
                *count += 1;
                *count - 1
            };
            let whole = |role: &'static str, text: &Value| Said::Whole {
                id: self.block(&id, index),
                role,
                text: text.as_str().unwrap_or_default().into(),
                helper: helper.clone(),
            };
            match part["type"].as_str().unwrap_or_default() {
                "text" => (self.hear)(whole("assistant", &part["text"])),
                "thinking" => (self.hear)(whole("reasoning", &part["thinking"])),
                "tool_use" | "server_tool_use" => {
                    let name = part["name"].as_str().unwrap_or_default();
                    {
                        let mut state = lock(&self.state);
                        match name {
                            "CronCreate" => state.crons += 1,
                            "CronDelete" => state.crons = state.crons.saturating_sub(1),
                            "ScheduleWakeup" => state.wakes = part["input"]["stop"] != true,
                            _ => {}
                        }
                    }
                    if helper.is_none() && name == "EnterPlanMode" {
                        (self.hear)(Said::PlanMode(true));
                    }
                    (self.hear)(Said::Tool {
                        id: tool(part["id"].as_str().unwrap_or_default()),
                        name: name.into(),
                        input: part["input"].clone(),
                        helper: helper.clone(),
                    });
                }
                _ => {}
            }
        }
    }

    fn asks(&self, message: &Value) {
        let id = message["request_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let request = &message["request"];
        if request["subtype"] != "can_use_tool" {
            // Unknown to us: say so, or Claude waits for ever.
            return self.write(&json!({
                "type": "control_response",
                "response": { "subtype": "error", "request_id": id, "error": "unsupported" },
            }));
        }
        let name = request["tool_name"].as_str().unwrap_or("Tool");
        let input = &request["input"];
        let is_plan = name == "ExitPlanMode";
        let item = if name == "AskUserQuestion" {
            questions(input)
        } else {
            let about = request["description"]
                .as_str()
                .or_else(|| request["decision_reason"].as_str());
            let mut options = json!([{ "id": "allow", "label": "Allow", "intent": "allow_once" }]);
            if let Some(options) = options.as_array_mut() {
                // Never offer "Allow for this session" on ExitPlanMode: approving a plan must not
                // add a session-scoped permission rule.
                if !is_plan
                    && request["permission_suggestions"]
                        .as_array()
                        .is_some_and(|it| !it.is_empty())
                {
                    options.push(json!({
                        "id": "allowForSession", "label": "Allow for this session",
                        "intent": "allow_always", "sessionOnly": true,
                    }));
                }
                options.push(json!({ "id": "deny", "label": "Deny", "intent": "reject_once" }));
            }
            let detail = serde_json::to_string_pretty(input).ok();
            let mut item = approval(format!("Allow {name}?"), name, about, detail, options);
            item["declineFeedback"] = json!(true);
            if is_plan {
                item["subject"] = read_plan_subject(input);
            }
            item
        };
        lock(&self.asked).insert(id.clone(), request.clone());
        (self.hear)(Said::Asks { id, item });
    }

    fn allow(&self, id: &str, answer: Value) {
        self.write(&json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": id, "response": answer },
        }));
    }

    fn ended(&self, result: &Value) {
        let (interrupted, usage, model) = {
            let mut state = lock(&self.state);
            state.parts.clear();
            state.helper_messages.clear();
            state.thinking.clear();
            state.retrying = false;
            state.compacting = false;
            (
                std::mem::take(&mut state.interrupted),
                state.usage.clone(),
                state.model.clone(),
            )
        };
        let window = result["modelUsage"][&model]["contextWindow"].as_u64();
        if usage.is_object() {
            let at = super::super::now();
            let number = |name: &str| usage[name].as_u64().unwrap_or(0);
            let mut context = json!({ "used": { "kind": "estimate", "capturedAt": at, "usage": {
                "inputTokens": number("input_tokens"),
                "cacheCreationInputTokens": number("cache_creation_input_tokens"),
                "cacheReadInputTokens": number("cache_read_input_tokens"),
                "outputTokens": number("output_tokens"),
            } } });
            if let Some(window) = window {
                context["window"] = json!({ "tokens": window, "capturedAt": at });
            }
            (self.hear)(Said::Context(context));
        }
        let failed = result["is_error"] == true || result["subtype"] != "success";
        let error = result["errors"][0]
            .as_str()
            .or_else(|| result["result"].as_str());
        (self.hear)(Said::Ended {
            outcome: match (interrupted, failed) {
                (true, _) => "cancellation",
                (false, true) => "failure",
                (false, false) => "success",
            },
            error: error.filter(|_| failed && !interrupted).map(Into::into),
            duration: result["duration_ms"].as_u64(),
        });
    }
}

fn tool(id: &str) -> String {
    format!("claude-tool:{id}")
}

fn effort(level: &Value) -> &'static str {
    match level.as_str().unwrap_or_default() {
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra high",
        "max" => "Max",
        _ => "Other",
    }
}

/// What a tool printed. Pictures are only named.
fn output(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.into();
    }
    let parts = content
        .as_array()
        .into_iter()
        .flatten()
        .map(|part| match part["type"].as_str() {
            Some("text") => part["text"].as_str().unwrap_or_default().to_owned(),
            Some(kind) => format!("[{kind}]"),
            None => String::new(),
        });
    parts.collect::<Vec<_>>().join("\n")
}

fn questions(input: &Value) -> Value {
    let asked = input["questions"].as_array().cloned().unwrap_or_default();
    let questions: Vec<Value> = asked
        .iter()
        .enumerate()
        .map(|(index, it)| {
            let options = it["options"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|option| {
                    let mut shown = json!({ "id": option["label"], "label": option["label"] });
                    for name in ["description", "preview"] {
                        if option[name].is_string() {
                            shown[name] = option[name].clone();
                        }
                    }
                    shown
                });
            let id = format!("q{index}");
            json!({
                "id": id,
                "question": it["question"],
                "header": it["header"],
                "multiSelect": it["multiSelect"] == true,
                "options": options.collect::<Value>(),
                "freeTextQuestionId": id,
            })
        })
        .collect();
    let first = questions.first().cloned().unwrap_or_default();
    json!({
        "kind": "question",
        "question": first["question"].as_str().unwrap_or_default(),
        "options": if first["options"].is_array() { first["options"].clone() } else { json!([]) },
        "questions": questions,
        "freeTextQuestionId": "q0",
    })
}

fn read_plan_subject(input: &Value) -> Value {
    let file_path = input["planFilePath"]
        .as_str()
        .or_else(|| input["plan_file_path"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let inline_plan = input["plan"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let text = match inline_plan {
        Some(text) => text.to_owned(),
        None => file_path
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|s| s.trim().to_owned())
            .unwrap_or_default(),
    };
    let mut subject = json!({ "kind": "plan", "text": text });
    if let Some(path) = file_path {
        subject["filePath"] = json!(path);
    }
    subject
}

fn build_user_frame(session: &str, message: &Message, compacting: bool) -> Value {
    let mut content = Vec::new();
    for file in &message.images {
        if let Ok(bytes) = std::fs::read(file) {
            content.push(json!({ "type": "image", "source": {
                "type": "base64", "media_type": media_type(file), "data": STANDARD.encode(bytes),
            } }));
        }
    }
    content.push(json!({ "type": "text", "text": message.text }));
    let mut frame = json!({
        "type": "user",
        "uuid": message.id,
        "message": { "role": "user", "content": content },
        "parent_tool_use_id": null,
        "session_id": session,
    });
    if message.steers {
        frame["priority"] = json!(if compacting { "next" } else { "now" });
    }
    frame
}

fn build_approval_answer(request: &Value, option: &str, words: Option<&str>) -> Value {
    let is_plan = request["tool_name"].as_str() == Some("ExitPlanMode");
    if option == "deny" {
        let trimmed = words.map(str::trim).filter(|s| !s.is_empty());
        let msg = match (is_plan, trimmed) {
            (true, Some(fb)) => format!("The user asked you to keep planning and said:\n{fb}"),
            (true, None) => {
                "The user asked you to keep planning. Revise the plan and call ExitPlanMode again."
                    .to_owned()
            }
            (false, Some(fb)) => format!("The user denied this action and said:\n{fb}"),
            (false, None) => "The user does not want this. Ask them what to do instead.".to_owned(),
        };
        json!({ "behavior": "deny", "message": msg })
    } else {
        let mut answer = json!({ "behavior": "allow", "updatedInput": request["input"] });
        if option == "allowForSession" && !is_plan {
            let mut rules = request["permission_suggestions"].clone();
            for rule in rules.as_array_mut().into_iter().flatten() {
                rule["destination"] = json!("session");
            }
            answer["updatedPermissions"] = rules;
        }
        answer
    }
}

impl Driver for Claude {
    fn send(&self, message: &Message) -> bool {
        let (session, compacting) = {
            let state = lock(&self.state);
            (state.session.clone(), state.compacting)
        };
        let frame = build_user_frame(&session, message, compacting);
        self.write(&frame);
        false
    }

    fn interrupt(&self) {
        lock(&self.state).interrupted = true;
        for (id, _) in lock(&self.asked).drain() {
            self.allow(
                &id,
                json!({ "behavior": "deny", "message": "Stopped by the user", "interrupt": true }),
            );
            (self.hear)(Said::AskEnded(id));
        }
        self.control("interrupt", json!({ "subtype": "interrupt" }));
    }

    fn decide(&self, ask: &str, option: &str, words: Option<&str>) {
        let Some(request) = lock(&self.asked).remove(ask) else {
            return;
        };
        let answer = build_approval_answer(&request, option, words);
        self.allow(ask, answer);
    }

    fn reply(&self, ask: &str, answers: &[Value]) {
        let Some(request) = lock(&self.asked).remove(ask) else {
            return;
        };
        let mut input = request["input"].clone();
        let asked = input["questions"].as_array().cloned().unwrap_or_default();
        let mut given = json!({});
        for answer in answers {
            let index = answer["questionId"]
                .as_str()
                .and_then(|id| id.strip_prefix('q')?.parse::<usize>().ok());
            let Some(question) = index.and_then(|index| asked.get(index)) else {
                continue;
            };
            let chosen = answer["optionIds"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str);
            let words: Vec<&str> = chosen.chain(answer["other"].as_str()).collect();
            given[question["question"].as_str().unwrap_or_default()] = json!(words.join(", "));
        }
        input["answers"] = given;
        self.allow(ask, json!({ "behavior": "allow", "updatedInput": input }));
    }

    fn set(&self, name: &str, options: &Options) -> bool {
        match name {
            "model" => {
                let model = options.get("model");
                self.control("model", json!({ "subtype": "set_model", "model": model }));
            }
            "permissionMode" | "interactionMode" => {
                let mode = permission(options);
                self.control(
                    "mode",
                    json!({ "subtype": "set_permission_mode", "mode": mode }),
                );
            }
            "effort" => {
                let settings = json!({ "effortLevel": options.get("effort") });
                self.control(
                    "effort",
                    json!({ "subtype": "apply_flag_settings", "settings": settings }),
                );
            }
            "fastMode" => {
                let settings = json!({ "fastMode": options.is_on("fastMode") });
                self.control(
                    "fast",
                    json!({ "subtype": "apply_flag_settings", "settings": settings }),
                );
            }
            _ => return false,
        }
        true
    }

    fn compact(&self, instructions: &str) -> bool {
        let text = format!("/compact {instructions}");
        self.send(&Message {
            id: new_id(),
            text: text.trim().into(),
            images: Vec::new(),
            steers: false,
        });
        true
    }

    fn steers(&self) -> bool {
        true
    }

    fn busy(&self) -> bool {
        let state = lock(&self.state);
        state.tasks > 0 || state.crons > 0 || state.wakes
    }

    fn stop(&self) {
        if let Some(process) = &*lock(&self.process) {
            process.stop();
        }
    }
}

pub fn media_type(file: &str) -> &'static str {
    match file
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => "image/png",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_questions() {
        let item = questions(&json!({ "questions": [
            { "question": "A?", "header": "H", "options": [{ "label": "x", "description": "d" }] },
            { "question": "B?", "multiSelect": true, "options": [] },
        ] }));
        assert_eq!(
            (&item["question"], &item["options"][0]["id"]),
            (&json!("A?"), &json!("x"))
        );
        assert_eq!(
            (
                &item["questions"][1]["id"],
                &item["questions"][1]["multiSelect"]
            ),
            (&json!("q1"), &json!(true))
        );
    }

    #[test]
    fn maps_permissions() {
        let mode = |pairs: &[(&str, &str)]| {
            let map = pairs
                .iter()
                .map(|(name, value)| ((*name).to_owned(), json!(value)));
            permission(&Options(map.collect()))
        };
        assert_eq!(mode(&[]), "bypassPermissions");
        assert_eq!(mode(&[("permissionMode", "ask")]), "default");
        assert_eq!(
            mode(&[("permissionMode", "ask"), ("interactionMode", "plan")]),
            "plan"
        );
    }

    /// As Claude Code 2.1.358 tells it.
    #[test]
    fn follows_helpers_and_no_other_tasks() {
        let heard: Arc<Mutex<Vec<Value>>> = Arc::default();
        let own = Arc::clone(&heard);
        let claude = Claude {
            process: Mutex::default(),
            resuming: Mutex::new(Resuming::No),
            hear: Arc::new(move |said| {
                if let Said::Helper { call, news } = said {
                    lock(&own).push(json!([call, news["state"], news["doing"], news["report"]]));
                }
            }),
            asked: Mutex::default(),
            next: AtomicU64::new(1),
            state: Mutex::default(),
        };
        let tell = |more: Value| {
            let mut message = json!({ "type": "system", "task_id": "a" });
            if let (Some(message), Some(more)) = (message.as_object_mut(), more.as_object()) {
                message.extend(more.clone());
            }
            claude.receive(&message);
        };
        tell(
            json!({ "subtype": "task_started", "task_type": "local_bash", "task_id": "b", "tool_use_id": "u" }),
        );
        tell(json!({ "subtype": "task_notification", "task_id": "b", "status": "completed" }));
        tell(json!({ "subtype": "task_started", "task_type": "local_agent", "tool_use_id": "t" }));
        tell(
            json!({ "subtype": "task_progress", "description": "Running ls", "tool_use_id": "t" }),
        );
        tell(json!({ "subtype": "task_updated", "patch": { "status": "completed" } }));
        tell(
            json!({ "subtype": "task_notification", "status": "completed", "summary": "Nothing there." }),
        );
        let news = |state: Value, doing: Value, report: Value| {
            json!(["claude-tool:t", state, doing, report])
        };
        assert_eq!(
            *lock(&heard),
            [
                news(json!("running"), Value::Null, Value::Null),
                news(Value::Null, json!("Running ls"), Value::Null),
                news(json!("completed"), Value::Null, Value::Null),
                news(json!("completed"), Value::Null, json!("Nothing there.")),
            ]
        );
    }

    #[test]
    fn surfaces_retries_early_tools_and_resets_compacted_usage() {
        let events: Arc<Mutex<Vec<String>>> = Arc::default();
        let seen = Arc::clone(&events);
        let claude = Claude {
            process: Mutex::default(),
            resuming: Mutex::new(Resuming::No),
            hear: Arc::new(move |said| {
                let tag = match said {
                    Said::Activity(Some(act)) => {
                        if let Some(kind) = act["retry"]["kind"].as_str() {
                            format!("retry:{kind}")
                        } else {
                            format!("act:{}", act["text"].as_str().unwrap_or_default())
                        }
                    }
                    Said::Activity(None) => "act:clear".into(),
                    Said::Text { role, .. } => format!("text:{role}"),
                    Said::ThoughtEnded(id) => format!("thought_end:{id}"),
                    Said::Tool { id, name, .. } => format!("tool:{name}:{id}"),
                    Said::Context(ctx) => {
                        format!("ctx:{}", ctx["used"]["kind"].as_str().unwrap_or_default())
                    }
                    Said::Note(note) => format!("note:{note}"),
                    Said::Ended { outcome, .. } => format!("end:{outcome}"),
                    _ => return,
                };
                lock(&seen).push(tag);
            }),
            asked: Mutex::default(),
            next: AtomicU64::new(1),
            state: Mutex::default(),
        };

        claude.receive(&json!({
            "type": "system",
            "subtype": "api_retry",
            "error_status": 429,
            "attempt": 1,
            "max_retries": 5,
            "retry_delay_ms": 5000,
        }));
        claude.receive(&json!({
            "type": "stream_event",
            "event": { "type": "message_start", "message": { "id": "m1" } },
        }));
        claude.receive(&json!({
            "type": "stream_event",
            "event": { "type": "content_block_start", "index": 0, "content_block": { "type": "thinking" } },
        }));
        claude.receive(&json!({
            "type": "stream_event",
            "event": { "type": "content_block_delta", "index": 0, "delta": { "type": "thinking_delta", "thinking": "hmm" } },
        }));
        claude.receive(&json!({
            "type": "stream_event",
            "event": { "type": "content_block_stop", "index": 0 },
        }));
        claude.receive(&json!({
            "type": "stream_event",
            "event": {
                "type": "content_block_start",
                "index": 1,
                "content_block": { "type": "tool_use", "id": "t1", "name": "Edit" },
            },
        }));
        claude.receive(&json!({
            "type": "assistant",
            "message": {
                "id": "m1",
                "usage": { "input_tokens": 150_000, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0, "output_tokens": 500 },
                "content": [],
            },
        }));
        claude.receive(&json!({ "type": "system", "subtype": "compact_boundary" }));
        claude.receive(&json!({ "type": "result", "subtype": "success", "is_error": false }));

        assert_eq!(
            *lock(&events),
            vec![
                "retry:rate_limited",
                "act:clear",
                "text:reasoning",
                "thought_end:claude:m1:0",
                "tool:Edit:claude-tool:t1",
                "act:clear",
                "ctx:unknown",
                "note:对话已压缩",
                "end:success",
            ]
        );
    }

    #[test]
    fn handles_plan_mode_exit_plan_file_and_steer_priority() {
        // 1. Steer priority ("now" normally, "next" while compacting, absent when not steering).
        let base_msg = Message {
            id: "u1".into(),
            text: "hi".into(),
            images: Vec::new(),
            steers: false,
        };
        assert!(build_user_frame("s1", &base_msg, false)["priority"].is_null());
        let steer_msg = Message {
            steers: true,
            ..base_msg
        };
        assert_eq!(build_user_frame("s1", &steer_msg, false)["priority"], "now");
        assert_eq!(build_user_frame("s1", &steer_msg, true)["priority"], "next");

        // 2. ExitPlanMode reads planFilePath when inline `plan` is empty, omits updatedPermissions,
        //    and uses plan-specific keep-planning feedback copy.
        let tmp = std::env::temp_dir().join(format!("gugugaga-plan-test-{}.md", new_id()));
        std::fs::write(&tmp, "# Implementation Plan\n1. Fix it").unwrap();
        let subj = read_plan_subject(&json!({ "planFilePath": tmp.to_string_lossy() }));
        assert_eq!(subj["kind"], "plan");
        assert_eq!(subj["text"], "# Implementation Plan\n1. Fix it");
        assert_eq!(subj["filePath"], tmp.to_string_lossy().as_ref());
        let _ = std::fs::remove_file(&tmp);

        let exit_req = json!({
            "tool_name": "ExitPlanMode",
            "input": { "plan": "Step 1" },
            "permission_suggestions": [{ "type": "addRules" }]
        });
        let allow = build_approval_answer(&exit_req, "allowForSession", None);
        assert_eq!(allow["behavior"], "allow");
        assert!(allow["updatedPermissions"].is_null());

        let deny_plain = build_approval_answer(&exit_req, "deny", None);
        assert_eq!(
            deny_plain["message"],
            "The user asked you to keep planning. Revise the plan and call ExitPlanMode again."
        );
        let deny_fb = build_approval_answer(&exit_req, "deny", Some("Change step 2"));
        assert_eq!(
            deny_fb["message"],
            "The user asked you to keep planning and said:\nChange step 2"
        );

        // 3. EnterPlanMode tool & system/init permissionMode=plan emit PlanMode(true).
        let plan_events: Arc<Mutex<Vec<bool>>> = Arc::default();
        let own = Arc::clone(&plan_events);
        let claude = Claude {
            process: Mutex::default(),
            resuming: Mutex::new(Resuming::No),
            hear: Arc::new(move |said| {
                if let Said::PlanMode(on) = said {
                    lock(&own).push(on);
                }
            }),
            asked: Mutex::default(),
            next: AtomicU64::new(1),
            state: Mutex::default(),
        };
        claude.receive(&json!({
            "type": "system",
            "subtype": "init",
            "session_id": "s1",
            "permissionMode": "plan"
        }));
        claude.receive(&json!({
            "type": "assistant",
            "message": {
                "id": "m2",
                "content": [{ "type": "tool_use", "id": "t9", "name": "EnterPlanMode", "input": {} }]
            }
        }));
        assert_eq!(*lock(&plan_events), vec![true, true]);
    }
}
