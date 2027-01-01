//! Past agent sessions, full-text transcript search, token/cost usage analytics and rate limits.

mod actions;
mod index;
mod limits;
mod model;
mod parse_antigravity;
mod parse_claude;
mod parse_codex;
mod parse_other;
mod pricing;
mod readings;
mod search;
mod sqlite;
mod time;
mod transcript;
mod usage;

use serde_json::{json, Value};
use std::path::Path;

use super::{runtime::Stream, wire, Answer, Backend, Call, Document, Reply};

pub use time::parse_iso_ms;
pub use transcript::seed_resumed_chat;

pub struct History {
    pub(super) index: index::Index,
    pub(super) usage_prefs: Document,
    pub(super) limits: limits::Limits,
    pub(super) watchers: transcript::Watchers,
}

impl History {
    pub fn open(state: &Path, home: &Path) -> Self {
        Self {
            index: index::Index::open(state, home),
            usage_prefs: Document::open(state, "usage-prefs", usage::default_prefs),
            limits: limits::Limits::open(state),
            watchers: transcript::Watchers::default(),
        }
    }

    /// Claude told of its plan with an answer in a chat.
    pub fn heard_claude(backend: &Backend, info: &Value) {
        limits::heard_claude(backend, info);
    }

    /// Codex told of its limits during a chat.
    pub fn heard_codex(backend: &Backend, info: &Value) {
        limits::heard_codex(backend, info);
    }

    /// The kind of account Claude is signed in with, as it says when it starts.
    pub fn claude_account(&self, account: &Value) {
        self.limits.readings.claude_account(account);
    }

    pub fn flush(&self) {
        self.index.flush();
        self.usage_prefs.flush();
        self.limits.readings.flush();
    }

    pub fn evict(&self, file_path: &str) {
        self.index.evict(file_path);
    }
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let channel = call.channel.as_str();

    // Usage provider channels (`claudeUsage:*`, `codexUsage:*`, `openCodeUsage:*`, `museUsage:*`).
    if let Some((prefix, action)) = channel.split_once(':') {
        if let Some(provider) = usage::Provider::from_prefix(prefix) {
            let own = backend.clone();
            let action = action.to_owned();
            let params = call.arg(0).clone();
            return Reply::later(move || {
                usage::handle_provider(
                    &own,
                    &own.history.index,
                    &own.history.usage_prefs,
                    provider,
                    &action,
                    &params,
                )
            });
        }
    }

    // Blocking disk/RPC channels run off the router thread.
    let own = backend.clone();
    let arg0 = call.arg(0).clone();
    let arg1 = call.arg(1).clone();
    match channel {
        "aiVault:listSessions" => Reply::later(move || Ok(own.history.index.list_sessions(&arg0))),
        "aiVault:listSubagentSessions" => Reply::later(move || Ok(actions::list_subagents(&arg0))),
        "aiVault:prepareSessionResume" => {
            Reply::later(move || Ok(actions::prepare_resume(&own.history.index, &own, &arg0)))
        }
        "aiVault:prepareSessionHandoff" => {
            Reply::later(move || Ok(actions::prepare_handoff(&own.data, &arg0)))
        }
        "aiVault:deleteSession" => {
            Reply::later(move || Ok(actions::delete_session(&own.history.index, &arg0)))
        }
        "aiVault:searchSessions" => {
            Reply::later(move || Ok(search::search_sessions(&own, &own.history.index, &arg0)))
        }
        "aiVault:setSearchEnabled" => Reply::later(move || {
            let enabled = arg1.as_bool().unwrap_or(true);
            let _ = own.request(
                "settings:set",
                json!({ "aiVaultSearch": { "enabled": enabled, "historyDays": null } }),
            );
            Ok(search::search_status(&own, &own.history.index))
        }),
        "aiVault:clearSearchIndex" => Reply::later(move || {
            own.history.index.clear();
            Ok(wire::undefined())
        }),
        "nativeChat:readSession" => {
            Reply::later(move || Ok(transcript::read_session(&own.history.index, &arg0)))
        }
        "rateLimits:get" => Reply::later(move || {
            limits::ask_antigravity(&own, false);
            Ok(own
                .history
                .limits
                .get(&own.history.index, &own.history.usage_prefs))
        }),
        "rateLimits:refresh" => Reply::later(move || {
            limits::ask_antigravity(&own, true);
            Ok(limits::refresh_and_emit(&own, true))
        }),
        "rateLimits:refreshOnOwnerReturn" => Reply::later(move || {
            limits::ask_antigravity(&own, false);
            let _ = limits::refresh_and_emit(&own, false);
            Ok(wire::undefined())
        }),
        _ => None,
    }
}

pub fn call(backend: &Backend, method: &str, params: &Value) -> Option<Answer> {
    if method != "nativeChat.unsubscribe" {
        return None;
    }
    backend
        .history
        .watchers
        .stop(params["subscriptionId"].as_str().unwrap_or_default());
    Some(Ok(wire::undefined()))
}

pub fn subscribe(backend: &Backend, stream: &Stream) -> Option<Result<(), String>> {
    if stream.method != "nativeChat.subscribe" {
        return None;
    }
    transcript::subscribe_stream(backend, stream);
    Some(Ok(()))
}
