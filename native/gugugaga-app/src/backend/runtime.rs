//! Requests with a method name of their own, which the interface also sends to other machines, and
//! the streams it subscribes to.

use serde_json::{json, Value};
use std::sync::{Mutex, OnceLock};

use super::{new_id, wire, Answer, Backend, Call, Reply};
use crate::host::lock;

#[derive(Default)]
pub struct Runtime {
    id: OnceLock<String>,
    streams: Mutex<Vec<Stream>>,
}

/// Something a page follows. What is new for it is sent under its id.
#[derive(Clone)]
pub struct Stream {
    window: u32,
    id: String,
    pub method: String,
    pub params: Value,
}

impl Runtime {
    pub fn id(&self) -> &str {
        self.id.get_or_init(new_id)
    }

    /// Sends the next piece of every stream of `method`.
    pub fn publish(&self, backend: &Backend, method: &str, result: &Value) {
        self.publish_to(backend, |stream| stream.method == method, result);
    }

    pub fn publish_to(&self, backend: &Backend, wanted: impl Fn(&Stream) -> bool, result: &Value) {
        for stream in lock(&self.streams).iter().filter(|it| wanted(it)) {
            self.send(backend, stream, result);
        }
    }

    /// Sends a stream its first piece, and everything published for it from then on.
    pub fn begin(&self, backend: &Backend, stream: &Stream, piece: &Value) {
        self.send(backend, stream, piece);
        self.follow(stream);
    }

    pub fn follow(&self, stream: &Stream) {
        lock(&self.streams).push(stream.clone());
    }

    pub fn send(&self, backend: &Backend, stream: &Stream, result: &Value) {
        let piece = json!([{
            "id": stream.id,
            "ok": true,
            "result": result,
            "_meta": { "runtimeId": self.id() },
            "streaming": true,
        }]);
        let channel = format!("runtime:subscription:{}", stream.id);
        backend.emit(stream.window, &channel, &piece);
    }

    fn refuse(&self, backend: &Backend, stream: &Stream, message: &str) {
        let refusal = json!([{
            "id": stream.id,
            "ok": false,
            "error": { "code": "runtime_error", "message": message },
            "_meta": { "runtimeId": self.id() },
        }]);
        let channel = format!("runtime:subscription:{}", stream.id);
        backend.emit(stream.window, &channel, &refusal);
    }

    pub fn forget(&self, window: u32) {
        lock(&self.streams).retain(|stream| stream.window != window);
    }

    fn status(&self) -> Value {
        static STATUS: OnceLock<Value> = OnceLock::new();
        let status = STATUS.get_or_init(|| {
            serde_json::from_str(include_str!("defaults/runtime-status.json")).unwrap_or_default()
        });
        let mut status = status.clone();
        status["runtimeId"] = json!(self.id());
        status["hostPlatform"] = json!(crate::platform::PLATFORM);
        #[cfg(windows)]
        if let Ok(name) = std::env::var("COMPUTERNAME") {
            if !name.trim().is_empty() {
                status["machineName"] = json!(name.trim());
            }
        }
        status
    }
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let runtime = &backend.runtime;
    let request = call.arg(0);
    Reply::ok(match call.channel.as_str() {
        "runtime:getStatus" => runtime.status(),
        "runtime:syncWindowGraph" => {
            backend.tabs.shown(backend, &request["viewByWorkspace"]);
            let mut status = runtime.status();
            status["graphStatus"] = json!("ready");
            status
        }
        "runtime:call" => return run(backend, request),
        "runtime:subscribe" => {
            let stream = Stream {
                window: call.window,
                id: call.text("subscriptionId").to_owned(),
                method: call.text("method").to_owned(),
                params: request["params"].clone(),
            };
            let begun = match stream.method.as_str() {
                "layout.subscribe" => {
                    backend
                        .layout
                        .begin_stream(|piece| runtime.begin(backend, &stream, &piece));
                    Ok(())
                }
                "agentCliUpdate.subscribe" => {
                    runtime.begin(backend, &stream, &json!({ "agent": null }));
                    Ok(())
                }
                "accounts.antigravityLoginSubscribe" => {
                    runtime.begin(
                        backend,
                        &stream,
                        &json!({ "loginRevision": 0, "followId": new_id() }),
                    );
                    Ok(())
                }
                "accounts.antigravityChatSignInSubscribe" => {
                    runtime.begin(backend, &stream, &json!({ "revision": 0, "auth": { "signedIn": false, "account": null }, "flow": null }));
                    Ok(())
                }
                "mcpServers.problems" => {
                    runtime.begin(backend, &stream, &json!({ "problems": {} }));
                    Ok(())
                }
                "orchestration.workerApprovalsSubscribe" => {
                    runtime.begin(backend, &stream, &json!({ "type": "begin" }));
                    runtime.send(backend, &stream, &json!({ "type": "complete" }));
                    Ok(())
                }
                method => STREAMS
                    .iter()
                    .find_map(|begin| begin(backend, &stream))
                    .unwrap_or_else(|| {
                        eprintln!("[backend] no stream {method}");
                        Err(format!("{method} is not available yet"))
                    }),
            };
            if let Err(message) = begun {
                runtime.refuse(backend, &stream, &message);
            }
            json!({ "subscribed": true })
        }
        "runtime:unsubscribe" => {
            let id = call.text("subscriptionId");
            lock(&runtime.streams).retain(|stream| stream.id != id);
            return Reply::done();
        }
        _ => return None,
    })
}

/// The interface unwraps this envelope, so a refusal is a value and not a failed request.
fn envelope(backend: &Backend, answer: Answer) -> Value {
    let mut reply = json!({ "id": "desktop-ipc", "_meta": { "runtimeId": backend.runtime.id() } });
    match answer {
        Ok(result) => {
            reply["ok"] = json!(true);
            reply["result"] = result;
        }
        Err(message) => {
            reply["ok"] = json!(false);
            reply["error"] = json!({ "code": "runtime_error", "message": message });
        }
    }
    reply
}

type Methods = fn(&Backend, &str, &Value) -> Option<Answer>;
type Streams = fn(&Backend, &Stream) -> Option<Result<(), String>>;

/// The parts of the backend that have methods. Each answers only its own.
const METHODS: &[Methods] = &[
    super::tabs::call,
    super::chat::answer,
    super::history::call,
    super::steering::call,
    super::projects::call,
    super::methods::call,
];
const STREAMS: &[Streams] = &[
    super::tabs::subscribe,
    super::chat::subscribe,
    super::history::subscribe,
    super::projects::subscribe,
];

/// Methods that only read or change what is in memory, and are answered in the order asked.
const QUICK: [&str; 4] = [
    "layout.apply",
    "session.tabs.list",
    "session.tabs.listAll",
    "status.get",
];
/// Chats keep their own order, and must keep that of what the user sends.
const CHATS: &str = "agentSession.";

fn run(backend: &Backend, request: &Value) -> Option<Reply> {
    let method = request["method"].as_str().unwrap_or_default();
    let quick = QUICK.contains(&method)
        || method.starts_with(CHATS)
            && !matches!(
                method,
                "agentSession.createSupport"
                    | "agentSession.modelCatalog"
                    | "agentSession.previewRewind"
                    | "agentSession.rewind"
                    | "agentSession.fork"
            );
    if quick || backend.answers.runtime(method).is_some() {
        return Reply::ok(envelope(backend, call(backend, request)));
    }
    let (own, request) = (backend.clone(), request.clone());
    Reply::later(move || Ok(envelope(&own, call(&own, &request))))
}

/// Carries out a method for the interface or another program, and may take its time.
pub fn call(backend: &Backend, request: &Value) -> Answer {
    let method = request["method"].as_str().unwrap_or_default();
    let params = &request["params"];
    match method {
        "layout.apply" => {
            let (reply, effects) = backend.layout.apply(backend, &params["command"]);
            backend.terminals.carry_out(backend, effects);
            Ok(reply)
        }
        "terminal.create"
            if params["windowTabCreate"].is_object() || params["tabId"].is_string() =>
        {
            backend.terminals.create(backend, params)
        }
        "terminal.split" if params["pane"].is_object() => backend.terminals.split(backend, params),
        "worktree.teardownMissingTerminals" => {
            let repo = params["repo"]
                .as_str()
                .unwrap_or_default()
                .trim_start_matches("id:");
            let there = backend.projects.workspaces(&backend.projects.repo(repo)?)?;
            let known = params["worktreeIds"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let gone: Vec<_> = known
                .into_iter()
                .filter(|id| !there.iter().any(|it| it["id"] == *id))
                .collect();
            for id in gone.iter().filter_map(Value::as_str) {
                backend.terminals.abandon(backend, id);
            }
            Ok(json!({ "stoppedWorktreeIds": gone }))
        }
        "status.get" => Ok(backend.runtime.status()),
        _ => {
            if let Some(answer) = METHODS.iter().find_map(|it| it(backend, method, params)) {
                return answer;
            }
            match backend.answers.runtime(method) {
                Some(Value::Null) => Ok(wire::undefined()),
                Some(known) => Ok(known.clone()),
                None => {
                    eprintln!("[backend] no method {method}");
                    Err(format!("{method} is not available yet"))
                }
            }
        }
    }
}
