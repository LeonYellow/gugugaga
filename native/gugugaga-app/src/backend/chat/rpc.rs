//! JSON-RPC over a program's standard input and output, asked and answered in both directions.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use super::process::Process;
use crate::host::lock;

type Then = Box<dyn FnOnce(Result<Value, String>) + Send>;

/// What the program says by itself: something to know, or a question with an id to answer.
pub enum Call {
    Notice {
        method: String,
        params: Value,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Gone(Option<String>),
}

#[derive(Clone)]
pub struct Rpc(Arc<Inner>);

struct Inner {
    process: OnceLock<Process>,
    waiting: Mutex<HashMap<u64, Then>>,
    next: AtomicU64,
    /// Nobody wants to hear how it ends.
    given_up: AtomicBool,
}

impl Rpc {
    pub fn start(
        command: Command,
        hear: impl Fn(&Rpc, Call) + Send + 'static,
    ) -> Result<Self, String> {
        let rpc = Self(Arc::new(Inner {
            process: OnceLock::new(),
            waiting: Mutex::default(),
            next: AtomicU64::new(1),
            given_up: AtomicBool::new(false),
        }));
        let own = rpc.clone();
        let process = Process::start(command, move |message| match message {
            Some(message) => own.receive(message, &hear),
            None => {
                let waiting: Vec<_> = lock(&own.0.waiting).drain().collect();
                for (_, then) in waiting {
                    then(Err("The agent ended".into()));
                }
                if own.0.given_up.load(Ordering::Acquire) {
                    return;
                }
                let words = own.0.process.get().map(Process::complaints);
                hear(&own, Call::Gone(words.filter(|it| !it.is_empty())));
            }
        })?;
        let _ = rpc.0.process.set(process);
        Ok(rpc)
    }

    fn receive(&self, mut message: Value, hear: &impl Fn(&Rpc, Call)) {
        let method = message["method"].as_str().map(ToOwned::to_owned);
        let params = message["params"].take();
        match (method, message.get("id")) {
            (Some(method), Some(id)) => hear(
                self,
                Call::Request {
                    id: id.clone(),
                    method,
                    params,
                },
            ),
            (Some(method), None) => hear(self, Call::Notice { method, params }),
            (None, Some(id)) => {
                let then = id.as_u64().and_then(|id| lock(&self.0.waiting).remove(&id));
                if let Some(then) = then {
                    then(match message["error"]["message"].as_str() {
                        Some(error) => Err(error.into()),
                        None if message["error"].is_object() => Err(message["error"].to_string()),
                        None => Ok(message["result"].take()),
                    });
                }
            }
            (None, None) => {}
        }
    }

    fn write(&self, message: &Value) {
        if let Some(process) = self.0.process.get() {
            process.send(message);
        }
    }

    /// Asks without waiting. `then` runs on the thread that reads the program's output.
    pub fn ask(
        &self,
        method: &str,
        params: Value,
        then: impl FnOnce(Result<Value, String>) + Send + 'static,
    ) {
        let id = self.0.next.fetch_add(1, Ordering::Relaxed);
        lock(&self.0.waiting).insert(id, Box::new(then));
        self.write(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
    }

    /// Asks and waits. Never call it from `hear`, which is what reads the answer.
    pub fn call(&self, method: &str, params: Value, patience: Duration) -> Result<Value, String> {
        let (sender, answer) = channel();
        self.ask(method, params, move |result| {
            let _ = sender.send(result);
        });
        answer
            .recv_timeout(patience)
            .map_err(|_| format!("The agent did not answer {method} in time"))?
    }

    pub fn tell(&self, method: &str, params: Value) {
        self.write(&json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    pub fn answer(&self, id: &Value, result: Value) {
        self.write(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    pub fn refuse(&self, id: &Value, code: i32, message: &str) {
        let error = json!({ "code": code, "message": message });
        self.write(&json!({ "jsonrpc": "2.0", "id": id, "error": error }));
    }

    /// Ends a program that could not be used. Whoever started it knows the reason already.
    pub fn give_up(&self) {
        self.0.given_up.store(true, Ordering::Release);
        self.stop();
    }

    pub fn stop(&self) {
        if let Some(process) = self.0.process.get() {
            process.stop();
        }
    }
}
