//! What a chat needs of an agent's program, whichever protocol it speaks.

use serde_json::{json, Map, Value};
use std::process::Command;
use std::sync::Arc;

use super::super::programs;
use super::{acp, claude, codex};

/// Something the user wrote.
#[derive(Clone, Default)]
pub struct Message {
    pub id: String,
    pub text: String,
    /// Files of pictures.
    pub images: Vec<String>,
    /// True when dispatched while a turn is already running (mid-turn steering).
    pub steers: bool,
}

/// The user's choices for a chat, by the names the interface uses.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Options(pub Map<String, Value>);

impl Options {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .get(name)
            .and_then(Value::as_str)
            .filter(|it| !it.is_empty())
    }

    pub fn is_on(&self, name: &str) -> bool {
        self.get(name) == Some("true")
    }

    /// The names of what is chosen otherwise in `other`.
    pub fn changed(&self, other: &Self) -> Vec<String> {
        let mut names: Vec<String> = self.0.keys().chain(other.0.keys()).cloned().collect();
        names.sort();
        names.dedup();
        names.retain(|name| self.0.get(name) != other.0.get(name));
        names
    }

    /// How much the agent may do without asking.
    pub fn permission(&self) -> &str {
        if self.get("interactionMode") == Some("plan") {
            return "plan";
        }
        self.get("permissionMode").unwrap_or("full-access")
    }
}

/// How the user wants an agent's program to be run, wherever it is.
#[derive(Clone, Default)]
pub struct Own {
    /// Their command for it, in words. Empty when it is the usual one.
    pub command: Vec<String>,
    pub env: Map<String, Value>,
    /// Resolved custom model provider id (if any) used to launch this driver.
    pub provider_id: Option<String>,
    /// Extra `-c ...` arguments injected when Codex CLI runs against a custom model provider.
    pub codex_extra_args: Vec<String>,
    /// Structured JSON-RPC `config` override for Codex `thread/start` and `thread/resume`.
    pub codex_thread_config: Option<Value>,
}

pub struct Start<'a> {
    pub agent: &'a str,
    pub own: &'a Own,
    pub folder: &'a str,
    pub options: &'a Options,
    /// What it is told besides its own instructions.
    pub instructions: Option<&'a str>,
    /// MCP servers it gets besides its own; see [`super::servers`].
    pub servers: &'a [Value],
    /// The agent's own id of a conversation to go on with.
    pub resume: Option<&'a str>,
    pub hear: Hear,
}

impl Start<'_> {
    /// The agent's program, which is called `usual` unless the user has a command of their own.
    /// Re-probes PATH once if the resolved executable is missing on disk, and falls back from a
    /// stale custom command override to `usual` when `usual` is installed on this machine.
    pub fn program(&self, usual: &str) -> Command {
        let (program, args) = match self.own.command.split_first() {
            Some((first, rest)) => (first.as_str(), rest),
            None => (usual, [].as_slice()),
        };
        let mut command = programs::command(program);
        let found_on_disk = |cmd: &Command| {
            let prog = std::path::Path::new(cmd.get_program());
            programs::is_executable_file(prog)
        };
        if !found_on_disk(&command) {
            programs::read_again();
            command = programs::command(program);
            if !found_on_disk(&command) && program != usual {
                let fallback = programs::command(usual);
                if found_on_disk(&fallback) {
                    command = fallback;
                }
            }
        }
        command.args(args);
        let env = self.own.env.iter();
        command.envs(env.filter_map(|(name, value)| Some((name, value.as_str()?))));
        command
    }
}

pub type Hear = Arc<dyn Fn(Said) + Send + Sync>;

/// What an agent's program reported.
pub enum Said {
    /// Its own id for the conversation.
    Session(String),
    /// It is ready for messages.
    Ready,
    /// Commands that start with a slash.
    Commands(Vec<Value>),
    /// The models on offer, as the interface's `AgentSessionModelOption`.
    Models(Vec<Value>),
    /// The model that answers now.
    Model(String),
    /// The account it is signed in with, and how much of its plan is used up, in its own words.
    Account(Value),
    Limits(Value),
    /// How hard it thinks when the user did not choose, by the agent's own settings.
    Effort(String),
    /// The agent entered (`true`) or left (`false`) plan mode.
    PlanMode(bool),
    /// It began to work, on a message or by itself.
    Began,
    /// It took in a message.
    Took(String),
    /// More text: an answer (`assistant`) or thoughts (`reasoning`).
    Text {
        id: String,
        role: &'static str,
        text: String,
        helper: Option<String>,
    },
    /// The whole text of a message that is finished.
    Whole {
        id: String,
        role: &'static str,
        text: String,
        helper: Option<String>,
    },
    /// A streamed reasoning block finished before the whole reply ended.
    ThoughtEnded(String),
    /// Live provider activity during the current turn, such as retries or compaction.
    Activity(Option<Value>),
    Tool {
        id: String,
        name: String,
        input: Value,
        helper: Option<String>,
    },
    /// News of the helper that a tool called; see [`super::helpers`].
    Helper {
        call: String,
        news: Value,
    },
    /// Output of a tool that goes on.
    ToolPrints {
        id: String,
        text: String,
    },
    ToolEnded {
        id: String,
        output: Option<String>,
        failed: bool,
    },
    /// Waits for the user. `item` is an approval or a question without its resolution.
    Asks {
        id: String,
        item: Value,
    },
    /// Nobody needs to answer any more.
    AskEnded(String),
    /// The interface's `AgentSessionContextUsage`.
    Context(Value),
    /// A structured plan document (streamed delta when `done == false`, or complete when `done == true`).
    Plan {
        id: String,
        text: String,
        file_path: Option<String>,
        done: bool,
    },
    /// A line in the chat that nobody wrote.
    Note(String),
    Ended {
        outcome: &'static str,
        error: Option<String>,
        duration: Option<u64>,
    },
    /// The program is gone.
    Gone(Option<String>),
}

pub trait Driver: Send + Sync {
    /// Passes on a message. One that works already takes it in as it goes, if [`Self::steers`].
    ///
    /// The chat is locked meanwhile, so nothing may be reported before this returns. True when the
    /// agent will not confirm by itself that it took the message in.
    fn send(&self, message: &Message) -> bool;
    fn interrupt(&self);
    /// Answers an approval with one of its options, and a refusal with the user's words.
    fn decide(&self, ask: &str, option: &str, words: Option<&str>);
    /// Answers questions: for each its id, the chosen options and free text.
    fn reply(&self, ask: &str, answers: &[Value]);
    /// Applies a changed choice. False when only a new start can.
    fn set(&self, name: &str, options: &Options) -> bool;
    /// Makes room in the conversation. False when it cannot.
    fn compact(&self, _instructions: &str) -> bool {
        false
    }
    fn steers(&self) -> bool {
        false
    }
    /// Whether the driver is waiting for a follow-up `send` to answer an active question
    /// (for example Antigravity ACP `ask_question`, where the turn paused and the next prompt answers it).
    fn awaits_prompt_reply(&self) -> bool {
        false
    }
    /// Whether it goes on with something by itself, which would end with the program. It may have to
    /// be asked, so the chat must not be locked meanwhile.
    fn busy(&self) -> bool {
        false
    }
    /// Whether a new start can go on with its conversation.
    fn resumes(&self) -> bool {
        true
    }
    fn stop(&self);
}

/// Whether an agent would not start because it does not have the conversation to go on with. It keeps
/// none without a message, and throws old ones away.
pub fn is_forgotten(error: &str) -> bool {
    error.contains("No conversation found") || error.contains("no rollout found")
}

pub fn start(start: &Start) -> Result<Arc<dyn Driver>, String> {
    match start.agent {
        "claude" => claude::start(start),
        "codex" => codex::start(start),
        _ => acp::start(start),
    }
}

/// An approval, as the interface shows it.
pub fn approval(
    title: String,
    tool: &str,
    about: Option<&str>,
    detail: Option<String>,
    options: Value,
) -> Value {
    let mut item = json!({
        "kind": "approval", "title": title, "toolName": tool, "detail": detail, "options": options,
    });
    if let Some(about) = about {
        item["description"] = json!(about);
    }
    item
}
