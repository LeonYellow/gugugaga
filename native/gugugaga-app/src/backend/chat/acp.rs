//! Agents that speak the Agent Client Protocol (<https://agentclientprotocol.com>): Antigravity,
//! OpenCode, Antigravity, Kimi, Grok and most of the others. One driver serves them all; what differs is
//! how each is started and what it calls its permission modes.

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use super::super::{new_id, shell::VERSION};
use super::claude::media_type;
use super::driver::{approval, Driver, Hear, Message, Options, Said, Start};
use super::helpers;
use super::rpc::{Call, Rpc};
use super::servers;
use crate::host::lock;

const PATIENCE: Duration = Duration::from_secs(60);

struct Program {
    agent: &'static str,
    /// The command and its arguments.
    line: &'static [&'static str],
    env: &'static [(&'static str, &'static str)],
    /// Its own names for asking about everything, for editing freely, for deciding itself, and for
    /// asking about nothing. Empty where it has none; then this driver answers for the user.
    modes: [&'static str; 4],
    /// Dialect-specific `(default_mode, plan_mode)` IDs when the agent exposes a mode switcher.
    interaction_modes: Option<(&'static str, &'static str)>,
}

const COPILOT_AGENT_MODE_ID: &str = "https://agentclientprotocol.com/protocol/session-modes#agent";
const COPILOT_PLAN_MODE_ID: &str = "https://agentclientprotocol.com/protocol/session-modes#plan";
const NONE: [&str; 4] = ["", "", "", ""];

/// Whether an agent can decide by itself what it has to ask about.
pub fn decides(agent: &str) -> bool {
    let program = PROGRAMS.iter().find(|it| it.agent == agent);
    program.is_some_and(|it| !it.modes[2].is_empty())
}

const PROGRAMS: [Program; 22] = [
    Program {
        agent: "antigravity",
        line: &["agy", "acp"],
        env: &[("AGY_CLI_DISABLE_AUTO_UPDATE", "true")],
        modes: ["default", "accept-edits", "auto", "default"],
        interaction_modes: Some(("default", "plan")),
    },
    Program {
        agent: "opencode",
        line: &["opencode", "acp"],
        env: &[
            ("OPENCODE_CLIENT", "acp"),
            ("OPENCODE_ENABLE_QUESTION_TOOL", "false"),
        ],
        modes: NONE,
        interaction_modes: Some(("build", "plan")),
    },
    Program {
        agent: "opencode2",
        line: &["opencode2", "acp"],
        env: &[
            ("OPENCODE_CLIENT", "acp"),
            ("OPENCODE_ENABLE_QUESTION_TOOL", "false"),
        ],
        modes: NONE,
        interaction_modes: Some(("build", "plan")),
    },
    Program {
        agent: "grok",
        line: &["grok", "agent", "stdio"],
        env: &[],
        modes: NONE,
        interaction_modes: None,
    },
    Program {
        agent: "copilot",
        line: &["copilot", "--acp"],
        env: &[],
        modes: ["off", "", "auto", "on"],
        interaction_modes: Some((COPILOT_AGENT_MODE_ID, COPILOT_PLAN_MODE_ID)),
    },
    Program {
        agent: "kimi",
        line: &["kimi", "acp"],
        env: &[("KIMI_CODE_NO_AUTO_UPDATE", "1")],
        modes: ["default", "", "yolo", "auto"],
        interaction_modes: None,
    },
    Program {
        agent: "cursor",
        line: &["cursor-agent", "--disable-auto-update", "acp"],
        env: &[],
        modes: NONE,
        interaction_modes: None,
    },
    Program {
        agent: "hermes",
        line: &["hermes", "acp"],
        env: &[],
        modes: ["ask", "workspace_session", "", "session"],
        interaction_modes: None,
    },
    Program {
        agent: "kiro",
        line: &[
            "kiro-cli",
            "acp",
            "--agent-engine",
            "v3",
            "--auth-method",
            "cli",
        ],
        env: &[],
        modes: NONE,
        interaction_modes: None,
    },
    Program {
        agent: "goose",
        line: &["goose", "acp"],
        env: &[],
        modes: ["approve", "", "smart_approve", "auto"],
        interaction_modes: None,
    },
    Program {
        agent: "aug",
        line: &["auggie", "--acp"],
        env: &[],
        modes: NONE,
        interaction_modes: None,
    },
    Program {
        agent: "kilo",
        line: &["kilo", "acp"],
        env: &[("KILO_ENABLE_QUESTION_TOOL", "false")],
        modes: NONE,
        interaction_modes: None,
    },
    Program {
        agent: "mimo-code",
        line: &["mimo", "acp"],
        env: &[("MIMOCODE_ENABLE_QUESTION_TOOL", "false")],
        modes: NONE,
        interaction_modes: None,
    },
    Program {
        agent: "droid",
        line: &["droid", "exec", "--output-format", "acp"],
        env: &[("DROID_DISABLE_AUTO_UPDATE", "true")],
        modes: ["normal", "", "auto-medium", "auto-high"],
        interaction_modes: None,
    },
    Program {
        agent: "qwen-code",
        line: &["qwen", "--acp"],
        env: &[],
        modes: ["default", "auto-edit", "auto", "yolo"],
        interaction_modes: None,
    },
    Program {
        agent: "cline",
        line: &["cline", "--acp"],
        env: &[("CLINE_SESSION_BACKEND_MODE", "local")],
        modes: NONE,
        interaction_modes: None,
    },
    Program {
        agent: "devin",
        line: &["devin", "acp", "--process-model", "in-process"],
        env: &[],
        modes: ["ask", "accept-edits", "smart", "bypass"],
        interaction_modes: None,
    },
    Program {
        agent: "codebuddy",
        line: &["codebuddy", "--acp"],
        env: &[],
        modes: ["", "", "", "fullAccess"],
        interaction_modes: None,
    },
    Program {
        agent: "muse",
        line: &["muse", "acp"],
        env: &[("MUSE_DISABLE_APPROVAL_JUDGE", "1")],
        modes: ["promptUnmatched", "", "", "allowAll"],
        interaction_modes: None,
    },
    Program {
        agent: "omp",
        line: &["omp", "acp"],
        env: &[("PI_NO_PTY", "1")],
        modes: NONE,
        interaction_modes: None,
    },
    Program {
        agent: "dsh",
        line: &["dsh", "--profile", "acp"],
        env: &[],
        modes: NONE,
        interaction_modes: None,
    },
    Program {
        agent: "qoder-cn",
        line: &["qoderclicn", "--acp"],
        env: &[],
        modes: NONE,
        interaction_modes: None,
    },
];

/// The command that has to be installed for an agent to chat this way.
pub fn command_of(agent: &str) -> Option<&'static str> {
    PROGRAMS
        .iter()
        .find(|it| it.agent == agent)
        .map(|it| it.line[0])
}

pub type LaunchSpec = (
    &'static [&'static str],
    &'static [(&'static str, &'static str)],
);

/// Command line and environment overrides used to spawn an ACP agent.
pub fn launch_spec(agent: &str) -> Option<LaunchSpec> {
    PROGRAMS
        .iter()
        .find(|it| it.agent == agent)
        .map(|it| (it.line, it.env))
}

pub fn agents() -> impl Iterator<Item = &'static str> {
    PROGRAMS.iter().map(|it| it.agent)
}

struct Acp {
    /// For what goes on after a call has returned.
    own: Weak<Self>,
    rpc: OnceLock<Rpc>,
    hear: Hear,
    program: &'static Program,
    state: Mutex<State>,
}

struct Writing {
    id: String,
    role: &'static str,
    step: String,
    helper: Option<String>,
    text: String,
}

struct PendingQuestion {
    ask_key: String,
    tool_call_id: String,
    raw_questions: Vec<Value>,
    /// True once the turn that called `ask_question` returned `end_turn` and the agent awaits the
    /// user's reply via the next `session/prompt`.
    awaiting_reply: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SteeringKind {
    #[default]
    None,
    /// Advertised via `initialize._meta.steering.supported == true` (Copilot 1.0.125+, OMP).
    Extension,
    /// CodeBuddy `session/steer` RPC with cancel fallback on older CLIs.
    SessionSteer,
    /// Antigravity concurrent `session/prompt` mid-turn steering.
    PromptSteers,
}

#[derive(Default)]
struct State {
    session: String,
    options: Options,
    /// What was said long ago is told again when a conversation is opened anew.
    replaying: bool,
    /// The text being written per producer ("" for root, sessionId for helper).
    writing: HashMap<String, Writing>,
    count: u64,
    /// Monotonic plan epoch incremented across turns so `sessionUpdate: "plan"` never rewrites
    /// an ancient item from an earlier turn (which pagination drops or older items mask).
    plan_seq: u64,
    /// Tells the texts and tools of this start from those of earlier ones, which are counted alike.
    start: String,
    /// Its selectors for the model and for permissions, by the name it knows them.
    selectors: HashMap<&'static str, String>,
    tools: HashMap<String, Value>,
    asked: HashMap<String, (Value, Value)>,
    began: Option<Instant>,
    /// Goes ahead of the first message: the protocol has no other place for it.
    instructions: Option<String>,
    resumes: bool,
    /// How mid-turn follow-ups are injected for this live ACP session.
    steering_kind: SteeringKind,
    /// Number of concurrent `session/prompt` RPC calls currently in flight.
    active_prompts: usize,
    /// Monotonic counter invalidating stale `_session/steering` `promptRequired` grace timers.
    steer_grace_gen: u64,
    /// The helpers that did something, each with the call it came from, and calls of which nothing
    /// was heard yet.
    helpers: HashMap<String, String>,
    called: VecDeque<String>,
    /// Last mode reported by the agent, and its initial non-plan mode for restoring `modes: NONE`.
    remote_mode: Option<String>,
    default_mode: Option<String>,
    /// Last mode sent by an in-flight `choose("mode", ...)` so rapid toggles compare against it.
    wanted_mode: Option<String>,
    /// In-flight mode writes so startup/own updates do not override the user's `interactionMode`.
    mode_writes: u64,
    /// Prompts waiting for an in-flight `mode` change or prompt fallback: `(optional client id, params)`.
    queued_prompts: VecDeque<(Option<String>, Value)>,
    /// Pending `ask_question` tool call presented as a clickable question card.
    pending_question: Option<PendingQuestion>,
    /// Tool call keys suppressed from the normal tool stream because they are shown as question cards.
    suppressed_tools: HashSet<String>,
    /// Last prompt message dispatched to `session/prompt`, plus whether it was already sent text-only.
    in_flight_prompt: Option<(Message, bool)>,
}

pub fn start(start: &Start) -> Result<Arc<dyn Driver>, String> {
    let program = PROGRAMS
        .iter()
        .find(|it| it.agent == start.agent)
        .ok_or_else(|| format!("{} has no chat of its own", start.agent))?;
    let mut command = start.program(program.line[0]);
    command
        .args(&program.line[1..])
        .envs(program.env.iter().copied())
        .current_dir(start.folder);
    open(program, command, start)
}

fn open(
    program: &'static Program,
    command: Command,
    start: &Start,
) -> Result<Arc<dyn Driver>, String> {
    let acp = Arc::new_cyclic(|own| Acp {
        own: own.clone(),
        rpc: OnceLock::new(),
        hear: Arc::clone(&start.hear),
        program,
        state: Mutex::new(State {
            options: start.options.clone(),
            start: new_id(),
            ..State::default()
        }),
    });
    let own = Arc::clone(&acp);
    let rpc = Rpc::start(command, move |rpc, call| own.receive(rpc, call))?;
    let _ = acp.rpc.set(rpc.clone());
    // Left alone, it would wait for us for good.
    begin(&acp, &rpc, start).inspect_err(|_| rpc.give_up())?;
    Ok(acp)
}

/// Introduces us, and resumes or starts the conversation.
fn begin(acp: &Acp, rpc: &Rpc, start: &Start) -> Result<(), String> {
    let about = rpc.call(
        "initialize",
        json!({
            "protocolVersion": 1,
            "clientCapabilities": { "fs": { "readTextFile": true, "writeTextFile": true }, "terminal": false },
            "clientInfo": { "name": "gugugaga", "title": "GuguGaga", "version": VERSION },
        }),
        PATIENCE,
    )?;
    let abilities = &about["agentCapabilities"];
    let ext_steer = about["_meta"]["steering"]["supported"] == true
        || abilities["_meta"]["steering"]["supported"] == true;
    let steering_kind = if ext_steer {
        SteeringKind::Extension
    } else if acp.program.agent == "antigravity" {
        SteeringKind::PromptSteers
    } else if acp.program.agent == "codebuddy" {
        SteeringKind::SessionSteer
    } else {
        SteeringKind::None
    };
    lock(&acp.state).steering_kind = steering_kind;
    let reaches_web = abilities["mcpCapabilities"]["http"] == true;
    let servers = servers::acp(start.servers, reaches_web);
    let place = json!({ "cwd": start.folder, "mcpServers": servers });
    let method = if abilities["sessionCapabilities"]["resume"].is_object() {
        Some("session/resume")
    } else if abilities["loadSession"] == true {
        Some("session/load")
    } else {
        None
    };
    lock(&acp.state).resumes = method.is_some();
    let mut again = None;
    if let (Some(session), Some(method)) = (start.resume, method) {
        let mut params = place.clone();
        params["sessionId"] = json!(session);
        lock(&acp.state).replaying = true;
        again = rpc
            .call(method, params, PATIENCE)
            .ok()
            .map(|answer| (session.to_owned(), answer));
        lock(&acp.state).replaying = false;
    }
    let (session, opened) = match again {
        Some(again) => again,
        None => {
            let opened = rpc.call("session/new", place, PATIENCE)?;
            let session = opened["sessionId"]
                .as_str()
                .ok_or("The agent did not start a conversation")?;
            lock(&acp.state).instructions = start.instructions.map(Into::into);
            (session.to_owned(), opened)
        }
    };
    lock(&acp.state).session.clone_from(&session);
    (acp.hear)(Said::Session(session));
    acp.offers(&opened, true);
    acp.apply_permission();
    if let Some(model) = start.options.get("model") {
        acp.choose("model", model);
    }
    if let Some(effort) = start.options.get("effort") {
        acp.choose("effort", effort);
    }
    (acp.hear)(Said::Ready);
    Ok(())
}

impl Acp {
    fn rpc(&self) -> &Rpc {
        // Set before anything can reach this driver.
        self.rpc
            .get_or_init(|| unreachable!("a driver without its program"))
    }

    /// Reads which models, thought levels, and modes a session has to choose from.
    fn offers(&self, opened: &Value, initial: bool) {
        let mut current = None;
        let mut effort_value = None;
        let mut mode_value = None;
        let mut saw_config_options = false;
        let mut saw_effort = false;
        for option in opened["configOptions"].as_array().into_iter().flatten() {
            saw_config_options = true;
            let id = option["id"].as_str().unwrap_or_default().to_owned();
            let kind = match option["category"].as_str() {
                Some("model") => "model",
                Some("thought_level") => {
                    saw_effort = true;
                    "effort"
                }
                Some("mode") => "mode",
                _ => continue,
            };
            lock(&self.state).selectors.insert(kind, id);
            match kind {
                "mode" => mode_value = option["currentValue"].as_str().map(ToOwned::to_owned),
                "model" => current = option["currentValue"].as_str().map(ToOwned::to_owned),
                "effort" => effort_value = option["currentValue"].as_str().map(ToOwned::to_owned),
                _ => {}
            }
        }
        if saw_config_options && !saw_effort {
            lock(&self.state).selectors.remove("effort");
            (self.hear)(Said::Effort(String::new()));
        }
        if mode_value.is_none() {
            mode_value = opened["modes"]["currentModeId"]
                .as_str()
                .map(ToOwned::to_owned);
        }
        if current.is_none() {
            current = opened["models"]["currentModelId"]
                .as_str()
                .map(ToOwned::to_owned);
        }
        let has_available_models = opened["models"]["availableModels"].is_array();
        if has_available_models || (initial && opened["models"].is_null()) {
            let models = super::models::parse_acp_session_models(opened);
            if !models.is_empty() {
                (self.hear)(Said::Models(models));
            }
        }
        if let Some(current) = current {
            (self.hear)(Said::Model(current));
        }
        if let Some(effort) = effort_value {
            (self.hear)(Said::Effort(effort));
        }
        if let Some(mode) = mode_value {
            self.observe_mode(&mode, initial);
        }
    }

    fn plan_mode_id(&self) -> &'static str {
        self.program
            .interaction_modes
            .map_or("plan", |(_, plan)| plan)
    }

    fn default_mode_id(&self) -> Option<&'static str> {
        self.program.interaction_modes.map(|(default, _)| default)
    }

    fn is_plan_mode_id(&self, mode: &str) -> bool {
        mode == self.plan_mode_id() || mode == "plan" || mode.ends_with("#plan")
    }

    fn observe_mode(&self, mode: &str, initial: bool) {
        let is_plan = self.is_plan_mode_id(mode);
        let emit = {
            let mut state = lock(&self.state);
            if !is_plan && state.default_mode.is_none() {
                state.default_mode = Some(mode.to_owned());
            }
            let prev = state.remote_mode.replace(mode.to_owned());
            if !initial && state.mode_writes == 0 {
                let was_plan = prev.as_deref().is_some_and(|p| self.is_plan_mode_id(p));
                if was_plan && !is_plan {
                    Some(false)
                } else if prev.is_some() && !was_plan && is_plan {
                    Some(true)
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(on) = emit {
            (self.hear)(Said::PlanMode(on));
        }
    }

    fn choose(&self, what: &'static str, value: &str) {
        let (session, selector) = {
            let mut state = lock(&self.state);
            if what == "mode" {
                state.mode_writes += 1;
                state.wanted_mode = Some(value.to_owned());
            }
            (state.session.clone(), state.selectors.get(what).cloned())
        };
        let (method, params) = match (selector, what) {
            (Some(id), _) => (
                "session/set_config_option",
                json!({ "sessionId": session, "configId": id, "value": value }),
            ),
            (None, "model") => (
                "session/set_model",
                json!({ "sessionId": session, "modelId": value }),
            ),
            (None, "mode") => (
                "session/set_mode",
                json!({ "sessionId": session, "modeId": value }),
            ),
            _ => {
                if what == "mode" {
                    let mut state = lock(&self.state);
                    state.mode_writes = state.mode_writes.saturating_sub(1);
                }
                return;
            }
        };
        let hear = Arc::clone(&self.hear);
        let own = self.own.clone();
        let is_mode = what == "mode";
        let sent = value.to_owned();
        let model_value = (what == "model").then(|| sent.clone());
        self.rpc().ask(method, params, move |answer| {
            let to_send: Vec<(Option<String>, Value)> = if is_mode {
                if let Some(acp) = own.upgrade() {
                    let mut state = lock(&acp.state);
                    state.mode_writes = state.mode_writes.saturating_sub(1);
                    if let Ok(ref body) = answer {
                        let reported = mode_from_config(body);
                        let confirmed = reported.unwrap_or(sent.as_str());
                        if !acp.is_plan_mode_id(confirmed) && state.default_mode.is_none() {
                            state.default_mode = Some(confirmed.to_owned());
                        }
                        state.remote_mode = Some(confirmed.to_owned());
                    }
                    if state.mode_writes == 0 {
                        state.wanted_mode = None;
                        state.queued_prompts.drain(..).collect()
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };
            let re_apply_effort = if !is_mode {
                if let (Ok(ref body), Some(acp)) = (&answer, own.upgrade()) {
                    if body["configOptions"].is_array() {
                        let re_apply = if model_value.is_some() {
                            let wanted = lock(&acp.state)
                                .options
                                .get("effort")
                                .map(ToOwned::to_owned);
                            wanted.and_then(|w| {
                                let tl = body["configOptions"]
                                    .as_array()?
                                    .iter()
                                    .find(|o| o["category"] == "thought_level")?;
                                let cur = tl["currentValue"].as_str().unwrap_or_default();
                                let allowed = tl["options"]
                                    .as_array()
                                    .into_iter()
                                    .flatten()
                                    .any(|o| o["value"] == w.as_str());
                                (allowed && cur != w).then_some(w)
                            })
                        } else {
                            None
                        };
                        if re_apply.is_some() {
                            // Refresh selectors right away without flashing the server's temporary
                            // reset effort before `acp.choose("effort", ...)` restores the user's tier.
                            let mut state = lock(&acp.state);
                            for option in body["configOptions"].as_array().into_iter().flatten() {
                                let id = option["id"].as_str().unwrap_or_default().to_owned();
                                let kind = match option["category"].as_str() {
                                    Some("model") => "model",
                                    Some("thought_level") => "effort",
                                    Some("mode") => "mode",
                                    _ => continue,
                                };
                                if !id.is_empty() {
                                    state.selectors.insert(kind, id);
                                }
                            }
                        } else {
                            acp.offers(body, false);
                        }
                        re_apply
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };
            match (answer, model_value) {
                (Ok(_), Some(model)) => hear(Said::Model(model)),
                (Err(error), Some(_)) => hear(Said::Note(error)),
                _ => {}
            }
            if let (Some(effort), Some(acp)) = (re_apply_effort, own.upgrade()) {
                acp.choose("effort", &effort);
            }
            if !to_send.is_empty() {
                if let Some(acp) = own.upgrade() {
                    for (took_id, params) in to_send {
                        if let Some(id) = took_id {
                            (acp.hear)(Said::Took(id));
                        }
                        acp.dispatch_prompt(params);
                    }
                }
            }
        });
    }

    fn dispatch_prompt(&self, params: Value) {
        if let Some(own) = self.own.upgrade() {
            lock(&own.state).active_prompts += 1;
            self.rpc()
                .ask("session/prompt", params, move |answer| own.ended(answer));
        }
    }

    fn apply_permission(&self) {
        let (permission, current, fallback, has_mode) = {
            let state = lock(&self.state);
            let current = if state.mode_writes > 0 {
                state.wanted_mode.clone()
            } else {
                state.remote_mode.clone()
            };
            let perm = state.options.permission().to_owned();
            (
                perm.clone(),
                current,
                state
                    .default_mode
                    .clone()
                    .or_else(|| self.default_mode_id().map(ToOwned::to_owned)),
                state.selectors.contains_key("mode")
                    || state.remote_mode.is_some()
                    || (perm == "plan" && self.program.interaction_modes.is_some()),
            )
        };
        if !has_mode {
            return;
        }
        let [ask, edits, auto, full] = self.program.modes;
        let plan_id = self.plan_mode_id();
        let mapped = match permission.as_str() {
            "full-access" => full,
            "auto" => auto,
            "accept-edits" => edits,
            "plan" => plan_id,
            _ => ask,
        };
        // Dialects with dedicated `interaction_modes` (e.g. Copilot uses a separate permission
        // config and URI-based interaction modes) restore their dialect default when leaving plan.
        let leaving_plan = current.as_deref().is_some_and(|m| self.is_plan_mode_id(m));
        let mode = if permission == "plan" {
            Some(plan_id.to_owned())
        } else if leaving_plan && self.program.interaction_modes.is_some() {
            if !mapped.is_empty() && self.program.agent == "antigravity" {
                Some(mapped.to_owned())
            } else {
                fallback
            }
        } else if !mapped.is_empty() {
            Some(mapped.to_owned())
        } else if leaving_plan {
            fallback
        } else {
            None
        };
        if let Some(mode) = mode.filter(|m| current.as_deref() != Some(m.as_str())) {
            self.choose("mode", &mode);
        }
    }

    /// Ends the text being written for one producer (or all when `producer` is None).
    fn finish_text(&self, producer: Option<&str>) {
        let finished: Vec<Writing> = {
            let mut state = lock(&self.state);
            match producer {
                Some(key) => state.writing.remove(key).into_iter().collect(),
                None => state.writing.drain().map(|(_, w)| w).collect(),
            }
        };
        for w in finished {
            (self.hear)(Said::Whole {
                id: w.id,
                role: w.role,
                text: w.text,
                helper: w.helper,
            });
        }
    }

    fn write_text(&self, role: &'static str, step: &str, text: &str, helper: Option<String>) {
        let key = helper.clone().unwrap_or_default();
        let changed = lock(&self.state).writing.get(&key).is_some_and(|w| {
            w.role != role || (!step.is_empty() && !w.step.is_empty() && w.step != step)
        });
        if changed {
            self.finish_text(Some(&key));
        }
        let id = {
            let mut state = lock(&self.state);
            if !state.writing.contains_key(&key) {
                state.count += 1;
                let id = format!("acp:{}:{}", state.start, state.count);
                state.writing.insert(
                    key.clone(),
                    Writing {
                        id,
                        role,
                        step: step.to_owned(),
                        helper: helper.clone(),
                        text: String::new(),
                    },
                );
            }
            state.writing.get_mut(&key).map(|w| {
                if w.step.is_empty() && !step.is_empty() {
                    w.step = step.to_owned();
                }
                w.text.push_str(text);
                w.id.clone()
            })
        };
        if let Some(id) = id {
            (self.hear)(Said::Text {
                id,
                role,
                text: text.into(),
                helper,
            });
        }
    }

    fn receive(&self, rpc: &Rpc, call: Call) {
        match call {
            Call::Gone(words) => {
                {
                    let mut state = lock(&self.state);
                    state.queued_prompts.clear();
                    state.mode_writes = 0;
                    state.active_prompts = 0;
                    state.wanted_mode = None;
                    state.pending_question = None;
                    state.suppressed_tools.clear();
                    state.in_flight_prompt = None;
                }
                self.finish_text(None);
                (self.hear)(Said::Gone(words));
            }
            Call::Notice { method, params } if method == "session/update" => {
                let incoming = params["sessionId"].as_str().unwrap_or_default();
                let (own, replaying) = {
                    let state = lock(&self.state);
                    (
                        state.session.is_empty()
                            || incoming.is_empty()
                            || incoming == state.session.as_str(),
                        state.replaying,
                    )
                };
                if !replaying {
                    let helper = (!own).then(|| incoming.to_owned());
                    self.update(&params["update"], helper);
                }
            }
            Call::Notice { .. } => {}
            Call::Request { id, method, params } => match method.as_str() {
                "session/request_permission" => self.permission(rpc, id, params),
                "fs/read_text_file" => match read(&params) {
                    Ok(text) => rpc.answer(&id, json!({ "content": text })),
                    Err(error) => rpc.refuse(&id, -32603, &error.to_string()),
                },
                "fs/write_text_file" => {
                    let file = params["path"].as_str().unwrap_or_default();
                    match std::fs::write(file, params["content"].as_str().unwrap_or_default()) {
                        Ok(()) => rpc.answer(&id, json!({})),
                        Err(error) => rpc.refuse(&id, -32603, &error.to_string()),
                    }
                }
                _ => rpc.refuse(&id, -32601, "unsupported"),
            },
        }
    }

    fn update(&self, update: &Value, helper: Option<String>) {
        let step = update["messageId"].as_str().unwrap_or_default();
        let producer = helper.as_deref().unwrap_or("");
        if let Some(helper) = &helper {
            self.meet(helper);
        }
        match update["sessionUpdate"].as_str().unwrap_or_default() {
            "agent_message_chunk" | "agent_message" => {
                if let Some(text) = chunk_text(update) {
                    if !text.is_empty() {
                        let suppress = helper.is_none()
                            && step.is_empty()
                            && lock(&self.state)
                                .pending_question
                                .as_ref()
                                .is_some_and(|pq| {
                                    is_fallback_question_dump(&text, &pq.raw_questions)
                                });
                        if !suppress {
                            self.write_text("assistant", step, &text, helper);
                        }
                    }
                }
            }
            "agent_thought_chunk" | "agent_thought" => {
                if let Some(text) = chunk_text(update) {
                    if !text.is_empty() {
                        self.write_text("reasoning", step, &text, helper);
                    }
                }
            }
            "plan" if helper.is_none() => {
                self.plan(&update["entries"]);
                if let Some(step) = plan_activity(update) {
                    (self.hear)(Said::Activity(Some(step)));
                }
            }
            "tool_call" | "tool_call_update" => {
                self.finish_text(Some(producer));
                self.tool(update, helper);
            }
            "available_commands_update" if helper.is_none() => {
                let all = update["availableCommands"].as_array().into_iter().flatten();
                (self.hear)(Said::Commands(
                    all.map(|it| {
                        let mut command = json!({ "name": it["name"], "kind": "command", "description": it["description"] });
                        if it["input"]["hint"].is_string() {
                            command["argumentHint"] = it["input"]["hint"].clone();
                        }
                        command
                    })
                    .collect(),
                ));
            }
            "current_mode_update" if helper.is_none() => {
                if let Some(mode) = update["currentModeId"].as_str() {
                    self.observe_mode(mode, false);
                }
            }
            "config_option_update" if helper.is_none() => self.offers(update, false),
            "usage_update" => {
                let at = super::super::now();
                if let (Some(used), Some(size)) = (update["used"].as_u64(), update["size"].as_u64())
                {
                    (self.hear)(Said::Context(json!({
                        "used": {
                            "kind": "report", "usedTokens": used, "windowTokens": size,
                            "percentage": (used * 100).checked_div(size), "categories": [], "capturedAt": at,
                        },
                        "window": { "tokens": size, "capturedAt": at },
                    })));
                }
            }
            _ => {}
        }
    }

    /// Keeps the whole plan, of which the activity tells only the current step.
    fn plan(&self, entries: &Value) {
        let id = {
            let state = lock(&self.state);
            format!("acp-plan:{}:{}", state.start, state.plan_seq)
        };
        (self.hear)(Said::Tool {
            id: id.clone(),
            name: "update_steps".into(),
            input: helpers::steps(entries),
            helper: None,
        });
        (self.hear)(Said::ToolEnded {
            id,
            output: None,
            failed: false,
        });
    }

    /// A helper did something for the first time. Nothing says which call it came from, but they begin
    /// in the order they are called.
    fn meet(&self, helper: &str) {
        let call = {
            let mut state = lock(&self.state);
            if state.helpers.contains_key(helper) {
                return;
            }
            let call = state.called.pop_front();
            let own = call
                .clone()
                .unwrap_or_else(|| format!("acp-helper:{helper}"));
            state.helpers.insert(helper.to_owned(), own.clone());
            if call.is_some() {
                own
            } else {
                drop(state);
                (self.hear)(Said::Tool {
                    id: own.clone(),
                    name: "Agent".into(),
                    input: json!({}),
                    helper: None,
                });
                (self.hear)(Said::ToolEnded {
                    id: own.clone(),
                    output: None,
                    failed: false,
                });
                own
            }
        };
        let news = helpers::begins(helper);
        (self.hear)(Said::Helper { call, news });
    }

    fn tool(&self, update: &Value, helper: Option<String>) {
        let raw_id = update["toolCallId"].as_str().unwrap_or_default().to_owned();
        let helper = helper.or_else(|| by_helper(&raw_id).map(Into::into));
        if let Some(helper) = &helper {
            self.meet(helper);
        }
        let key = match &helper {
            Some(h) => format!("{h}:{raw_id}"),
            None => raw_id.clone(),
        };
        let whole = {
            // An update holds only what changed.
            let mut state = lock(&self.state);
            let known = state.tools.entry(key.clone()).or_insert_with(|| json!({}));
            if let (Some(known), Some(update)) = (known.as_object_mut(), update.as_object()) {
                known.extend(update.clone().into_iter().filter(|it| !it.1.is_null()));
            }
            known.clone()
        };
        let is_root = helper.is_none();
        if is_root && is_ask_question_tool(&whole) {
            let ended = matches!(whole["status"].as_str(), Some("completed" | "failed"));
            enum Action {
                Suppress,
                Emit(String, Value),
                Normal,
            }
            let action = {
                let mut state = lock(&self.state);
                if state.suppressed_tools.contains(&key) {
                    if ended {
                        state.suppressed_tools.remove(&key);
                        if state
                            .pending_question
                            .as_ref()
                            .is_some_and(|pq| pq.tool_call_id == raw_id)
                        {
                            state.pending_question = None;
                        }
                    }
                    Action::Suppress
                } else if !ended {
                    if let Some((item, raw_questions)) = extract_questions(&whole) {
                        let ask_key = format!("acp-ask:{}:{}", state.start, raw_id);
                        state.suppressed_tools.insert(key.clone());
                        state.pending_question = Some(PendingQuestion {
                            ask_key: ask_key.clone(),
                            tool_call_id: raw_id.clone(),
                            raw_questions,
                            awaiting_reply: false,
                        });
                        Action::Emit(ask_key, item)
                    } else {
                        Action::Normal
                    }
                } else {
                    Action::Normal
                }
            };
            match action {
                Action::Suppress => return,
                Action::Emit(ask_key, item) => {
                    (self.hear)(Said::Asks { id: ask_key, item });
                    return;
                }
                Action::Normal => {}
            }
        }
        let (name, input) = describe(&whole);
        let id = format!("acp-tool:{}:{key}", lock(&self.state).start);
        let calls = name == "Agent" && is_root;
        let is_plan_tool =
            is_root && matches!(name.as_str(), "update_steps" | "TodoWrite" | "update_plan");
        (self.hear)(Said::Tool {
            id: id.clone(),
            name,
            input,
            helper,
        });
        if is_plan_tool {
            lock(&self.state).plan_seq += 1;
        }
        if calls {
            let mut state = lock(&self.state);
            let known = state.called.contains(&id) || state.helpers.values().any(|it| *it == id);
            if !known {
                state.called.push_back(id.clone());
            }
        }
        let ended = matches!(whole["status"].as_str(), Some("completed" | "failed"));
        let (plan_doc, exit_plan) = if is_root {
            let state = lock(&self.state);
            let plan_doc = if whole["status"] == "completed" && is_plan_artifact(&whole) {
                extract_plan_artifact(&whole).map(|(text, file_path)| {
                    (
                        format!("acp-plan-doc:{}:{key}", state.start),
                        text,
                        file_path,
                    )
                })
            } else {
                None
            };
            let exit_plan = is_exit_plan_tool(&whole)
                && whole["status"] == "completed"
                && state.options.permission() == "plan";
            (plan_doc, exit_plan)
        } else {
            (None, false)
        };
        if ended {
            let failed = whole["status"] == "failed";
            (self.hear)(Said::ToolEnded {
                id,
                output: printed(&whole),
                failed,
            });
        }
        if let Some((doc_id, text, file_path)) = plan_doc {
            (self.hear)(Said::Plan {
                id: doc_id,
                text,
                file_path,
                done: true,
            });
        }
        if exit_plan {
            (self.hear)(Said::PlanMode(false));
        }
    }

    fn permission(&self, rpc: &Rpc, id: Value, params: Value) {
        self.finish_text(None);
        let tool = &params["toolCall"];
        let choice = |kind: &str| {
            let options = params["options"].as_array().into_iter().flatten();
            let found = options.clone().find(|it| it["kind"] == kind);
            found
                .and_then(|it| it["optionId"].as_str())
                .map(ToOwned::to_owned)
        };
        let exit_plan = is_exit_plan_tool(tool);
        let interactive = exit_plan
            || tool["toolCallId"]
                .as_str()
                .is_some_and(|s| s.starts_with("interaction_"));
        let permission = lock(&self.state).options.permission().to_owned();
        let freely = !interactive
            && (permission == "full-access"
                || (permission == "accept-edits" && tool["kind"] == "edit"));
        if freely {
            if let Some(option) = choice("allow_once").or_else(|| choice("allow_always")) {
                let outcome = json!({ "outcome": "selected", "optionId": option });
                return rpc.answer(&id, json!({ "outcome": outcome }));
            }
        }
        let (name, input) = describe(tool);
        let options =
            params["options"].as_array().into_iter().flatten().map(
                |it| json!({ "id": it["optionId"], "label": it["name"], "intent": it["kind"] }),
            );
        let detail = serde_json::to_string_pretty(&input).ok();
        let mut item = approval(
            format!("Allow {name}?"),
            &name,
            tool["title"].as_str(),
            detail,
            options.collect(),
        );
        if exit_plan {
            item["subject"] = extract_plan_subject(tool, &input);
        }
        let key = id.to_string();
        lock(&self.state).asked.insert(key.clone(), (id, params));
        (self.hear)(Said::Asks { id: key, item });
    }

    fn ended(&self, answer: Result<Value, String>) {
        self.finish_text(None);
        // If the agent rejected media attachments because an earlier ask_question is still pending
        // (e.g. after resuming a session), transparently retry as text-only with image file paths.
        if let Err(ref error) = answer {
            if is_media_rejected_for_question(error) {
                let retry = {
                    let mut state = lock(&self.state);
                    let next = state
                        .in_flight_prompt
                        .take()
                        .filter(|(msg, already_text)| !already_text && !msg.images.is_empty());
                    if let Some((msg, _)) = next {
                        state.active_prompts = state.active_prompts.saturating_sub(1);
                        let text = append_image_paths_text(&msg.text, &msg.images);
                        let params = json!({
                            "sessionId": state.session,
                            "prompt": [{ "type": "text", "text": text }],
                        });
                        state.in_flight_prompt = Some((msg, true));
                        Some(params)
                    } else {
                        None
                    }
                };
                if let Some(params) = retry {
                    self.dispatch_prompt(params);
                    return;
                }
            }
        }
        let next_queued = {
            let mut state = lock(&self.state);
            state.active_prompts = state.active_prompts.saturating_sub(1);
            // Concurrent promptSteers (Antigravity) supersedes an earlier prompt without ending the turn.
            if state.active_prompts > 0 {
                return;
            }
            state.in_flight_prompt = None;
            let is_clean_end = answer.as_ref().is_ok_and(|it| {
                !matches!(
                    it["stopReason"].as_str(),
                    Some("cancelled" | "refusal" | "max_tokens" | "max_turn_requests")
                )
            });
            if is_clean_end {
                if let Some(pq) = state.pending_question.as_mut() {
                    pq.awaiting_reply = true;
                    return;
                }
            } else {
                let cancelled_ask = state.pending_question.take().map(|pq| pq.ask_key);
                if let Some(ask_key) = cancelled_ask {
                    drop(state);
                    (self.hear)(Said::AskEnded(ask_key));
                    state = lock(&self.state);
                }
            }
            if state.mode_writes == 0 && !state.queued_prompts.is_empty() {
                Some(state.queued_prompts.drain(..).collect::<Vec<_>>())
            } else {
                None
            }
        };
        if let Some(queued) = next_queued {
            for (took_id, params) in queued {
                if let Some(id) = took_id {
                    (self.hear)(Said::Took(id));
                }
                self.dispatch_prompt(params);
            }
            return;
        }
        let (began, helpers) = {
            let mut state = lock(&self.state);
            state.tools.clear();
            state.called.clear();
            state.plan_seq += 1;
            (state.began.take(), std::mem::take(&mut state.helpers))
        };
        // Nothing tells when they are done, but the agent does not end before they are.
        let stopped = answer
            .as_ref()
            .is_ok_and(|it| it["stopReason"] == "cancelled");
        for (_, call) in helpers {
            let news = helpers::ends(stopped.then_some("cancelled"), None);
            (self.hear)(Said::Helper { call, news });
        }
        let (outcome, error) = match &answer {
            Ok(answer) => match answer["stopReason"].as_str() {
                Some("cancelled") => ("cancellation", None),
                Some("refusal") => ("failure", Some("The model refused to answer.".to_owned())),
                Some("max_tokens" | "max_turn_requests") => {
                    ("failure", Some("The answer hit its limit.".to_owned()))
                }
                _ => ("success", None),
            },
            Err(error) => ("failure", Some(error.clone())),
        };
        (self.hear)(Said::Ended {
            outcome,
            error,
            duration: began.map(|it| it.elapsed().as_millis() as u64),
        });
    }
}

fn mode_from_config(body: &Value) -> Option<&str> {
    body["configOptions"]
        .as_array()?
        .iter()
        .find(|it| it["category"] == "mode")?["currentValue"]
        .as_str()
}

fn is_ask_question_tool(tool: &Value) -> bool {
    matches!(
        tool["name"].as_str(),
        Some("ask_question" | "AskUserQuestion")
    ) || matches!(
        tool["title"].as_str(),
        Some("Run ask_question" | "ask_question" | "AskUserQuestion")
    )
}

fn extract_questions(tool: &Value) -> Option<(Value, Vec<Value>)> {
    let raw = tool["rawInput"]["questions"]
        .as_array()
        .or_else(|| tool["args"]["questions"].as_array())?
        .clone();
    if raw.is_empty() {
        return None;
    }
    let questions: Vec<Value> = raw
        .iter()
        .enumerate()
        .map(|(index, it)| {
            let options: Vec<Value> = it["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|option| {
                    if let Some(label) = option.as_str() {
                        Some(json!({ "id": label, "label": label }))
                    } else if let Some(label) = option["label"].as_str() {
                        let id = option["id"].as_str().unwrap_or(label);
                        let mut shown = json!({ "id": id, "label": label });
                        for name in ["description", "preview"] {
                            if option[name].is_string() {
                                shown[name] = option[name].clone();
                            }
                        }
                        Some(shown)
                    } else {
                        None
                    }
                })
                .collect();
            let id = format!("q{index}");
            let mut q = json!({
                "id": id,
                "question": it["question"].as_str().unwrap_or_default(),
                "multiSelect": it["is_multi_select"] == true || it["multiSelect"] == true,
                "options": options,
                "freeTextQuestionId": id,
            });
            if it["header"].is_string() {
                q["header"] = it["header"].clone();
            }
            q
        })
        .collect();
    let first = questions.first().cloned().unwrap_or_default();
    let item = json!({
        "kind": "question",
        "question": first["question"].as_str().unwrap_or_default(),
        "options": if first["options"].is_array() { first["options"].clone() } else { json!([]) },
        "questions": questions,
        "freeTextQuestionId": "q0",
    });
    Some((item, raw))
}

fn is_fallback_question_dump(text: &str, raw_questions: &[Value]) -> bool {
    let Some(first_q) = raw_questions
        .first()
        .and_then(|q| q["question"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    text.contains(first_q) && (text.contains("- [1] ") || text.contains("[1] "))
}

fn is_media_rejected_for_question(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("media attachments can't answer")
        || (lower.contains("pending question") && lower.contains("reply in text"))
}

fn append_image_paths_text(text: &str, images: &[String]) -> String {
    if images.is_empty() {
        return text.to_owned();
    }
    let mut out = text.to_owned();
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    for (idx, path) in images.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&format!(
            "[Attached image file: {path} — inspect this image directly with read_file]"
        ));
    }
    out
}

fn format_question_reply(raw_questions: &[Value], answers: &[Value]) -> String {
    let mut sections = Vec::new();
    for (index, question) in raw_questions.iter().enumerate() {
        let qid = format!("q{index}");
        let qtext = question["question"].as_str().unwrap_or_default().trim();
        let Some(answer) = answers
            .iter()
            .find(|it| it["questionId"].as_str() == Some(qid.as_str()))
        else {
            continue;
        };
        let mut parts: Vec<&str> = answer["optionIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if let Some(other) = answer["other"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parts.push(other);
        }
        if parts.is_empty() {
            continue;
        }
        if qtext.is_empty() {
            sections.push(parts.join(", "));
        } else {
            sections.push(format!("{qtext}\n- {}", parts.join("\n- ")));
        }
    }
    if sections.is_empty() {
        "Skipped".to_owned()
    } else {
        sections.join("\n\n")
    }
}

fn is_exit_plan_tool(tool: &Value) -> bool {
    matches!(
        tool["name"].as_str(),
        Some("ExitPlanMode" | "exit_plan_mode")
    ) || matches!(
        tool["title"].as_str(),
        Some("ExitPlanMode" | "exit_plan_mode")
    ) || tool["_meta"]["codebuddy.ai/plan"].is_string()
        || tool["_meta"]["x.ai/tool"]["kind"].as_str() == Some("exit_plan")
        || tool["rawInput"]["variant"].as_str() == Some("ExitPlanMode")
}

fn extract_plan_subject(tool: &Value, input: &Value) -> Value {
    let file_path = tool["_meta"]["codebuddy.ai/planFilePath"]
        .as_str()
        .or_else(|| input["planFilePath"].as_str())
        .or_else(|| input["plan_file_path"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let inline = tool["_meta"]["codebuddy.ai/plan"]
        .as_str()
        .or_else(|| input["plan"].as_str())
        .or_else(|| input["planContent"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let text = match inline {
        Some(t) => t.to_owned(),
        None => file_path
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| tool["title"].as_str().map(ToOwned::to_owned))
            .unwrap_or_default(),
    };
    let mut subject = json!({ "kind": "plan", "text": text });
    if let Some(p) = file_path {
        subject["filePath"] = json!(p);
    }
    subject
}

fn extract_plan_artifact(tool: &Value) -> Option<(String, Option<String>)> {
    let file_path = [
        &tool["rawInput"]["Path"],
        &tool["args"]["Path"],
        &tool["locations"][0]["path"],
    ]
    .iter()
    .filter_map(|v| v.as_str())
    .map(str::trim)
    .find(|s| !s.is_empty())
    .map(ToOwned::to_owned);
    let inline = tool["rawInput"]["Content"]
        .as_str()
        .or_else(|| tool["args"]["Content"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let text = inline
        .or_else(|| {
            file_path
                .as_deref()
                .and_then(|p| std::fs::read_to_string(p).ok())
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default();
    if text.is_empty() && file_path.is_none() {
        return None;
    }
    Some((text, file_path))
}

fn is_plan_artifact(tool: &Value) -> bool {
    if !matches!(tool["name"].as_str(), Some("write_file" | "edit_file")) {
        return false;
    }
    if tool["args"]["ArtifactMetadata"]["RequestFeedback"] == true
        || tool["rawInput"]["ArtifactMetadata"]["RequestFeedback"] == true
    {
        return true;
    }
    [
        &tool["args"]["Path"],
        &tool["rawInput"]["Path"],
        &tool["locations"][0]["path"],
        &tool["title"],
    ]
    .iter()
    .filter_map(|v| v.as_str())
    .map(str::trim)
    .any(|p| p == "implementation_plan.md" || p.ends_with("/implementation_plan.md"))
}

/// The helper that a tool belongs to: Antigravity puts its name before that of the tool.
fn by_helper(tool: &str) -> Option<&str> {
    let (helper, rest) = tool.split_once(':')?;
    let is_name = helper.len() == 36
        && helper.split('-').count() == 5
        && helper.chars().all(|it| it == '-' || it.is_ascii_hexdigit());
    (is_name && !rest.is_empty()).then_some(helper)
}

fn chunk_text(update: &Value) -> Option<String> {
    let content = &update["content"];
    if let Some(text) = content["text"].as_str() {
        return Some(text.to_owned());
    }
    if let Some(text) = content.as_str().or_else(|| update["text"].as_str()) {
        return Some(text.to_owned());
    }
    if let Some(parts) = content.as_array() {
        let joined: String = parts
            .iter()
            .filter_map(|part| part["text"].as_str().or_else(|| part.as_str()))
            .collect();
        if !joined.is_empty() {
            return Some(joined);
        }
    }
    None
}

fn plan_activity(update: &Value) -> Option<Value> {
    let entries = update["entries"].as_array()?;
    let active = entries
        .iter()
        .find(|it| it["status"] == "in_progress")
        .or_else(|| entries.iter().find(|it| it["status"] == "pending"))?;
    let text = active["content"]
        .as_str()
        .or_else(|| active["title"].as_str())?
        .trim();
    (!text.is_empty()).then(|| super::activity::text(text))
}

fn read(params: &Value) -> std::io::Result<String> {
    let text = std::fs::read_to_string(params["path"].as_str().unwrap_or_default())?;
    let (first, count) = (params["line"].as_u64(), params["limit"].as_u64());
    if first.is_none() && count.is_none() {
        return Ok(text);
    }
    let lines = text
        .split_inclusive('\n')
        .skip(first.unwrap_or(1).saturating_sub(1) as usize);
    Ok(lines
        .take(count.map_or(usize::MAX, |it| it as usize))
        .collect())
}

/// The tool in the terms the interface draws best.
fn describe(tool: &Value) -> (String, Value) {
    let title = tool["title"].as_str().unwrap_or("Tool");
    let mut input = tool["rawInput"].clone();
    if !input.is_object() {
        input = json!({});
    }
    match tool["name"].as_str() {
        Some("ExitPlanMode" | "exit_plan_mode") => return ("ExitPlanMode".into(), input),
        Some("update_steps") => return ("update_steps".into(), input),
        Some("TodoWrite" | "todowrite" | "todo_write") => return ("TodoWrite".into(), input),
        Some("update_plan") => return ("update_plan".into(), input),
        Some("TaskCreate") => return ("TaskCreate".into(), input),
        Some("TaskUpdate") => return ("TaskUpdate".into(), input),
        Some("invoke_subagent") => {
            let about = json!({
                "description": input["Role"], "prompt": input["Prompt"], "subagent_type": input["TypeName"],
            });
            return ("Agent".into(), about);
        }
        _ => {}
    }
    let file = tool["locations"][0]["path"].as_str();
    let change = tool["content"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|it| it["type"] == "diff");
    let name = match tool["kind"].as_str().unwrap_or_default() {
        "execute" => {
            if !input["command"].is_string() {
                input["command"] = json!(title.trim_matches('`'));
            }
            "Bash"
        }
        "edit" | "delete" | "move" => "Edit",
        "read" => "Read",
        "search" => "Grep",
        "fetch" => "WebFetch",
        _ => title,
    };
    if let Some(change) = change {
        input["file_path"] = change["path"].clone();
        input["old_string"] = json!(change["oldText"].as_str().unwrap_or_default());
        input["new_string"] = change["newText"].clone();
    } else if matches!(name, "Edit" | "Read") && !input["file_path"].is_string() {
        input["file_path"] = json!(file.unwrap_or(title));
    }
    if name == "Grep" && !input["pattern"].is_string() {
        input["pattern"] = json!(title);
    }
    (name.to_owned(), input)
}

fn printed(tool: &Value) -> Option<String> {
    let parts = tool["content"].as_array().into_iter().flatten();
    let text: Vec<&str> = parts
        .filter_map(|it| it["content"]["text"].as_str())
        .collect();
    if !text.is_empty() {
        return Some(text.join("\n"));
    }
    let raw = &tool["rawOutput"];
    let named = ["output", "stdout", "text"]
        .iter()
        .find_map(|name| raw[name].as_str());
    named.or(raw.as_str()).map(Into::into)
}

impl Driver for Acp {
    fn send(&self, message: &Message) -> bool {
        enum Dispatch {
            Prompt(Value),
            ExtensionSteer {
                params: Value,
                msg_id: String,
                fallback_prompt: Value,
            },
            SessionSteer {
                params: Value,
                msg_id: String,
                fallback_prompt: Value,
            },
            Deferred,
        }
        let dispatch = {
            let mut state = lock(&self.state);
            let pending = state.pending_question.take();
            let answering_question = pending.is_some();
            let waiting_for_turn_end = pending.as_ref().is_some_and(|pq| !pq.awaiting_reply);
            if state.began.is_none() {
                state.began = Some(Instant::now());
            }
            let session = state.session.clone();
            let instructions = state.instructions.take();
            let about = instructions.map(|it| format!("<instructions>\n{it}\n</instructions>"));
            let body_text = if answering_question {
                append_image_paths_text(&message.text, &message.images)
            } else {
                message.text.clone()
            };
            let mut prompt: Vec<Value> = about
                .iter()
                .chain(std::iter::once(&body_text))
                .map(|it| json!({ "type": "text", "text": it }))
                .collect();
            if !answering_question {
                for file in &message.images {
                    if let Ok(bytes) = std::fs::read(file) {
                        prompt.push(json!({ "type": "image", "mimeType": media_type(file), "data": STANDARD.encode(bytes) }));
                    }
                }
            }
            let prompt_params = json!({ "sessionId": session, "prompt": prompt });
            let active_steer = message.steers && state.active_prompts > 0 && !answering_question;
            if active_steer {
                match state.steering_kind {
                    SteeringKind::Extension => Dispatch::ExtensionSteer {
                        params: prompt_params.clone(),
                        msg_id: message.id.clone(),
                        fallback_prompt: prompt_params,
                    },
                    SteeringKind::SessionSteer => {
                        let mut steer_params = prompt_params.clone();
                        steer_params["clientMessageId"] = json!(message.id);
                        Dispatch::SessionSteer {
                            params: steer_params,
                            msg_id: message.id.clone(),
                            fallback_prompt: prompt_params,
                        }
                    }
                    SteeringKind::PromptSteers => {
                        state.in_flight_prompt = Some((message.clone(), false));
                        Dispatch::Prompt(prompt_params)
                    }
                    SteeringKind::None => {
                        state
                            .queued_prompts
                            .push_back((Some(message.id.clone()), prompt_params));
                        Dispatch::Deferred
                    }
                }
            } else {
                state.plan_seq += 1;
                state.in_flight_prompt = Some((message.clone(), answering_question));
                if state.mode_writes > 0 || waiting_for_turn_end {
                    state.queued_prompts.push_back((None, prompt_params));
                    Dispatch::Deferred
                } else {
                    Dispatch::Prompt(prompt_params)
                }
            }
        };
        match dispatch {
            Dispatch::Prompt(params) => {
                self.dispatch_prompt(params);
                true
            }
            Dispatch::Deferred => true,
            Dispatch::ExtensionSteer {
                params,
                msg_id,
                fallback_prompt,
            } => {
                let own = self.own.clone();
                let hear = Arc::clone(&self.hear);
                self.rpc().ask("_session/steering", params, move |answer| {
                    let injected = answer
                        .as_ref()
                        .is_ok_and(|res| res["outcome"] == "injected" || res["steered"] == true);
                    if injected {
                        hear(Said::Took(msg_id));
                        return;
                    }
                    // `promptRequired` or transient error: wait up to 1.5s for the active
                    // turn to end naturally before cancelling, then dispatch as next prompt.
                    let Some(acp) = own.upgrade() else {
                        return;
                    };
                    let (run_now, grace_gen, session_id) = {
                        let mut state = lock(&acp.state);
                        if state.active_prompts == 0 {
                            (true, 0, state.session.clone())
                        } else {
                            state.steer_grace_gen += 1;
                            state
                                .queued_prompts
                                .push_back((Some(msg_id.clone()), fallback_prompt.clone()));
                            (false, state.steer_grace_gen, state.session.clone())
                        }
                    };
                    if run_now {
                        hear(Said::Took(msg_id));
                        acp.dispatch_prompt(fallback_prompt);
                    } else {
                        let weak = Arc::downgrade(&acp);
                        std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_millis(1500));
                            if let Some(acp) = weak.upgrade() {
                                let needs_cancel = {
                                    let state = lock(&acp.state);
                                    state.active_prompts > 0
                                        && state.steer_grace_gen == grace_gen
                                        && !state.queued_prompts.is_empty()
                                };
                                if needs_cancel {
                                    acp.rpc()
                                        .tell("session/cancel", json!({ "sessionId": session_id }));
                                }
                            }
                        });
                    }
                });
                false
            }
            Dispatch::SessionSteer {
                params,
                msg_id,
                fallback_prompt,
            } => {
                let own = self.own.clone();
                let hear = Arc::clone(&self.hear);
                self.rpc().ask("session/steer", params, move |answer| {
                    let injected = answer.as_ref().is_ok_and(|res| res["steered"] == true);
                    if injected {
                        hear(Said::Took(msg_id));
                        return;
                    }
                    let Some(acp) = own.upgrade() else {
                        return;
                    };
                    let (run_now, session_id) = {
                        let mut state = lock(&acp.state);
                        if state.active_prompts == 0 {
                            (true, state.session.clone())
                        } else {
                            state
                                .queued_prompts
                                .push_back((Some(msg_id.clone()), fallback_prompt.clone()));
                            (false, state.session.clone())
                        }
                    };
                    if run_now {
                        hear(Said::Took(msg_id));
                        acp.dispatch_prompt(fallback_prompt);
                    } else {
                        acp.rpc()
                            .tell("session/cancel", json!({ "sessionId": session_id }));
                    }
                });
                false
            }
        }
    }

    fn steers(&self) -> bool {
        lock(&self.state).steering_kind != SteeringKind::None
    }

    fn interrupt(&self) {
        let (session, asked, pending_ask, was_awaiting_reply, dropped, began) = {
            let mut state = lock(&self.state);
            let dropped = !std::mem::take(&mut state.queued_prompts).is_empty();
            let pending = state.pending_question.take();
            let was_awaiting_reply = pending.as_ref().is_some_and(|pq| pq.awaiting_reply);
            let pending_ask = pending.map(|pq| pq.ask_key);
            state.in_flight_prompt = None;
            let began = if dropped || was_awaiting_reply {
                state.began.take()
            } else {
                None
            };
            (
                state.session.clone(),
                std::mem::take(&mut state.asked),
                pending_ask,
                was_awaiting_reply,
                dropped,
                began,
            )
        };
        for (key, (id, _)) in asked {
            self.rpc()
                .answer(&id, json!({ "outcome": { "outcome": "cancelled" } }));
            (self.hear)(Said::AskEnded(key));
        }
        if let Some(key) = pending_ask {
            (self.hear)(Said::AskEnded(key));
        }
        self.rpc()
            .tell("session/cancel", json!({ "sessionId": session }));
        if dropped || was_awaiting_reply {
            (self.hear)(Said::Ended {
                outcome: "cancellation",
                error: None,
                duration: began.map(|it| it.elapsed().as_millis() as u64),
            });
        }
    }

    fn decide(&self, ask: &str, option: &str, _words: Option<&str>) {
        let Some((id, _)) = lock(&self.state).asked.remove(ask) else {
            return;
        };
        let outcome = json!({ "outcome": "selected", "optionId": option });
        self.rpc().answer(&id, json!({ "outcome": outcome }));
    }

    fn reply(&self, ask: &str, answers: &[Value]) {
        let dispatch = {
            let mut state = lock(&self.state);
            let matches = state
                .pending_question
                .as_ref()
                .is_some_and(|pq| pq.ask_key == ask);
            if !matches {
                return;
            }
            let Some(pq) = state.pending_question.take() else {
                return;
            };
            let text = format_question_reply(&pq.raw_questions, answers);
            let params = json!({
                "sessionId": state.session,
                "prompt": [{ "type": "text", "text": text }],
            });
            state.in_flight_prompt = Some((
                Message {
                    id: ask.to_owned(),
                    text,
                    images: Vec::new(),
                    steers: false,
                },
                true,
            ));
            if state.mode_writes > 0 || !pq.awaiting_reply {
                state.queued_prompts.push_back((None, params));
                None
            } else {
                Some(params)
            }
        };
        if let Some(params) = dispatch {
            self.dispatch_prompt(params);
        }
    }

    fn awaits_prompt_reply(&self) -> bool {
        lock(&self.state).pending_question.is_some()
    }

    fn set(&self, name: &str, options: &Options) -> bool {
        lock(&self.state).options = options.clone();
        match name {
            "model" => {
                if let Some(model) = options.get("model") {
                    self.choose("model", model);
                }
            }
            "effort" => {
                if let Some(effort) = options.get("effort") {
                    self.choose("effort", effort);
                }
            }
            "permissionMode" | "interactionMode" => self.apply_permission(),
            _ => return false,
        }
        true
    }

    fn resumes(&self) -> bool {
        lock(&self.state).resumes
    }

    fn stop(&self) {
        self.rpc().stop();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::driver::Own;
    use super::*;
    use std::sync::mpsc::channel;

    const AGENT: &str = r#"
while read -r line; do
  id=$(printf %s "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"initialize"'*) result='{"protocolVersion":1,"agentCapabilities":{}}' ;;
    *'"session/new"'*) result='{"sessionId":"s"}' ;;
    *'"session/prompt"'*)
      echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hi"}}}}'
      result='{"stopReason":"end_turn"}' ;;
    *) continue ;;
  esac
  echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$result}"
done"#;

    /// A chat sends while it is locked, and hearing anything needs that lock.
    #[test]
    fn sends_without_reporting_to_a_locked_chat() {
        let chat = Arc::new(Mutex::new(Vec::new()));
        let (sender, ended) = channel();
        let heard = Arc::clone(&chat);
        let options = Options::default();
        let mut command = Command::new("/bin/sh");
        command.args(["-c", AGENT]);
        let driver = open(
            &PROGRAMS[0],
            command,
            &Start {
                agent: "antigravity",
                own: &Own::default(),
                folder: "/",
                options: &options,
                instructions: None,
                servers: &[],
                resume: None,
                hear: Arc::new(move |said| {
                    let mut heard = lock(&heard);
                    match said {
                        Said::Text { text, .. } => heard.push(text),
                        Said::Ended { outcome, .. } => drop(sender.send(outcome)),
                        _ => {}
                    }
                }),
            },
        )
        .unwrap();
        let (sent, returned) = channel();
        let (held, own) = (Arc::clone(&chat), Arc::clone(&driver));
        std::thread::spawn(move || {
            let _chat = lock(&held);
            let taken = own.send(&Message {
                id: "m".into(),
                text: "hello".into(),
                images: Vec::new(),
                steers: false,
            });
            let _ = sent.send(taken);
        });
        let patience = Duration::from_secs(10);
        assert_eq!(returned.recv_timeout(patience), Ok(true));
        assert_eq!(ended.recv_timeout(patience), Ok("success"));
        assert_eq!(*lock(&chat), ["hi"]);
        driver.stop();
    }

    /// A chat keeps what is said under its id, so the same id twice would lose an answer.
    #[test]
    fn names_nothing_twice_when_started_again() {
        let options = Options::default();
        let say = || {
            let (sender, heard) = channel();
            let mut command = Command::new("/bin/sh");
            command.args(["-c", AGENT]);
            let start = Start {
                agent: "antigravity",
                own: &Own::default(),
                folder: "/",
                options: &options,
                instructions: None,
                servers: &[],
                resume: Some("s"),
                hear: Arc::new(move |said| {
                    if let Said::Text { id, .. } = said {
                        let _ = sender.send(id);
                    }
                }),
            };
            let driver = open(&PROGRAMS[0], command, &start).unwrap();
            driver.send(&Message::default());
            let id = heard.recv_timeout(Duration::from_secs(10)).unwrap();
            driver.stop();
            id
        };
        assert_ne!(say(), say());
    }

    /// One that asks to sign in first would otherwise stay behind with every attempt.
    #[test]
    fn a_failed_start_leaves_nothing_running() {
        const REFUSES: &str = r#"echo $$ > "$0"
while read -r line; do echo '{"jsonrpc":"2.0","id":1,"error":{"message":"Sign in first"}}'; done"#;
        let file = std::env::temp_dir().join(format!("gugugaga-test-{}", new_id()));
        let heard = Arc::new(Mutex::new(0));
        let count = Arc::clone(&heard);
        let options = Options::default();
        let mut command = Command::new("/bin/sh");
        command.args(["-c", REFUSES]).arg(&file);
        let start = Start {
            agent: "antigravity",
            own: &Own::default(),
            folder: "/",
            options: &options,
            instructions: None,
            servers: &[],
            resume: None,
            hear: Arc::new(move |_| *lock(&count) += 1),
        };
        let failed = open(&PROGRAMS[0], command, &start).err();
        assert_eq!(failed.as_deref(), Some("Sign in first"));
        let process: i32 = std::fs::read_to_string(&file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // SAFETY: the call takes two numbers, and signal 0 only asks whether it is there.
        let runs = || unsafe { libc::kill(process, 0) } == 0;
        let left = (0..500).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            !runs()
        });
        assert!(left, "it still runs");
        // That it ended is no second reason to show.
        assert_eq!(*lock(&heard), 0);
        std::fs::remove_file(file).unwrap();
    }

    /// As Antigravity 2 tells it: a helper works in the same session, under a name of its own.
    #[test]
    fn tells_apart_what_a_helper_does() {
        let heard: Arc<Mutex<Vec<Value>>> = Arc::default();
        let own = Arc::clone(&heard);
        let acp = Acp {
            own: Weak::new(),
            program: &PROGRAMS[0],
            rpc: OnceLock::new(),
            hear: Arc::new(move |said| {
                let told = match said {
                    Said::Tool {
                        id,
                        name,
                        input,
                        helper,
                    } => json!([id, name, input, helper]),
                    Said::Helper { call, news } => json!([call, news["id"], news["state"]]),
                    _ => return,
                };
                lock(&own).push(told);
            }),
            state: Mutex::default(),
        };
        let helper = "11e3722a-bc3b-44c5-840e-5c571b6af04a";
        let call = json!({
            "toolCallId": "call_1", "name": "invoke_subagent", "status": "completed", "kind": "other",
            "title": "Run invoke_subagent",
            "rawInput": { "Prompt": "Say hi", "Role": "Echo Runner", "TypeName": "self" },
        });
        acp.tool(&call, None);
        let deed = json!({
            "toolCallId": format!("{helper}:call_2"), "name": "run_command", "status": "pending",
            "kind": "execute", "title": "echo hi", "rawInput": {},
        });
        acp.tool(&deed, None);
        acp.ended(Ok(json!({ "stopReason": "end_turn" })));
        let about =
            json!({ "description": "Echo Runner", "prompt": "Say hi", "subagent_type": "self" });
        let all = lock(&heard);
        assert_eq!(all[0], json!(["acp-tool::call_1", "Agent", about, null]));
        assert_eq!(all[1], json!(["acp-tool::call_1", helper, "running"]));
        assert_eq!((&all[2][1], &all[2][3]), (&json!("Bash"), &json!(helper)));
        assert_eq!(all[3], json!(["acp-tool::call_1", null, "completed"]));
        assert_eq!(
            (all.len(), by_helper("call_1"), by_helper("a:b")),
            (4, None, None)
        );
    }

    #[test]
    fn extracts_acp_chunk_shapes_and_active_plan_step() {
        assert_eq!(
            chunk_text(&json!({ "content": { "type": "text", "text": "hello" } })),
            Some("hello".into())
        );
        assert_eq!(
            chunk_text(&json!({ "content": [{ "type": "text", "text": "a" }, { "text": "b" }] })),
            Some("ab".into())
        );
        assert_eq!(
            chunk_text(&json!({ "content": "plain" })),
            Some("plain".into())
        );
        assert_eq!(
            plan_activity(&json!({
                "entries": [
                    { "content": "Read config", "status": "completed" },
                    { "content": "Verify stream pipeline", "status": "in_progress" }
                ]
            })),
            Some(json!({ "text": "Verify stream pipeline" }))
        );
    }

    #[test]
    fn antigravity_maps_modes_and_restores_on_plan_exit() {
        assert!(decides("antigravity"));
        let log = std::env::temp_dir().join(format!("gugugaga-acp-mode-{}", new_id()));
        let script = r#"
while read -r line; do
  id=$(printf %s "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"initialize"'*) result='{"protocolVersion":1,"agentCapabilities":{}}' ;;
    *'"session/new"'*) result='{"sessionId":"s","configOptions":[{"id":"mode","category":"mode","currentValue":"default","options":[]}]}' ;;
    *'"session/set_config_option"'*)
      printf '%s\n' "$line" >> "$0"
      val=$(printf %s "$line" | sed 's/.*"value":"\([^"]*\)".*/\1/')
      result="{\"configOptions\":[{\"id\":\"mode\",\"category\":\"mode\",\"currentValue\":\"$val\",\"options\":[]}]}" ;;
    *) continue ;;
  esac
  echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$result}"
done"#;
        let mut opts = Options::default();
        opts.0.insert("permissionMode".into(), json!("full-access"));
        opts.0.insert("interactionMode".into(), json!("plan"));
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]).arg(&log);
        let driver = open(
            &PROGRAMS[0],
            command,
            &Start {
                agent: "antigravity",
                own: &Own::default(),
                folder: "/",
                options: &opts,
                instructions: None,
                servers: &[],
                resume: None,
                hear: Arc::new(|_| {}),
            },
        )
        .unwrap();
        let wait_lines = |n: usize| {
            for _ in 0..200 {
                let text = std::fs::read_to_string(&log).unwrap_or_default();
                let lines: Vec<String> = text.lines().map(ToOwned::to_owned).collect();
                if lines.len() >= n {
                    return lines;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("timed out waiting for {n} mode writes");
        };
        let vals = |lines: Vec<String>| -> Vec<String> {
            lines
                .into_iter()
                .map(|l| {
                    serde_json::from_str::<Value>(&l).unwrap()["params"]["value"]
                        .as_str()
                        .unwrap()
                        .to_owned()
                })
                .collect()
        };
        assert_eq!(vals(wait_lines(1)), ["plan"]);
        for (perm, inter) in [
            ("full-access", "default"),
            ("accept-edits", "default"),
            ("auto", "default"),
        ] {
            opts.0.insert("permissionMode".into(), json!(perm));
            opts.0.insert("interactionMode".into(), json!(inter));
            driver.set("interactionMode", &opts);
        }
        assert_eq!(
            vals(wait_lines(4)),
            ["plan", "default", "accept-edits", "auto"]
        );
        driver.stop();
        let _ = std::fs::remove_file(&log);

        // A `modes: NONE` agent (opencode) still restores its initial non-plan mode ("build").
        let oc_log = std::env::temp_dir().join(format!("gugugaga-acp-oc-{}", new_id()));
        let oc_script = r#"
while read -r line; do
  id=$(printf %s "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"initialize"'*) result='{"protocolVersion":1,"agentCapabilities":{}}' ;;
    *'"session/new"'*) result='{"sessionId":"s","configOptions":[{"id":"mode","category":"mode","currentValue":"build","options":[]}]}' ;;
    *'"session/set_config_option"'*)
      printf '%s\n' "$line" >> "$0"
      val=$(printf %s "$line" | sed 's/.*"value":"\([^"]*\)".*/\1/')
      result="{\"configOptions\":[{\"id\":\"mode\",\"category\":\"mode\",\"currentValue\":\"$val\",\"options\":[]}]}" ;;
    *) continue ;;
  esac
  echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$result}"
done"#;
        let opencode = PROGRAMS.iter().find(|it| it.agent == "opencode").unwrap();
        let mut oc_opts = Options::default();
        oc_opts
            .0
            .insert("permissionMode".into(), json!("full-access"));
        oc_opts.0.insert("interactionMode".into(), json!("plan"));
        let mut oc_cmd = Command::new("/bin/sh");
        oc_cmd.args(["-c", oc_script]).arg(&oc_log);
        let oc_driver = open(
            opencode,
            oc_cmd,
            &Start {
                agent: "opencode",
                own: &Own::default(),
                folder: "/",
                options: &oc_opts,
                instructions: None,
                servers: &[],
                resume: None,
                hear: Arc::new(|_| {}),
            },
        )
        .unwrap();
        let wait_oc = |n: usize| {
            for _ in 0..200 {
                let text = std::fs::read_to_string(&oc_log).unwrap_or_default();
                let lines: Vec<String> = text.lines().map(ToOwned::to_owned).collect();
                if lines.len() >= n {
                    return lines;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("timed out waiting for {n} opencode mode writes");
        };
        assert_eq!(vals(wait_oc(1)), ["plan"]);
        oc_opts.0.insert("interactionMode".into(), json!("default"));
        oc_driver.set("interactionMode", &oc_opts);
        assert_eq!(vals(wait_oc(2)), ["plan", "build"]);
        oc_driver.stop();
        let _ = std::fs::remove_file(&oc_log);
    }

    #[test]
    fn tracks_acp_mode_updates_without_clobbering_startup_plan() {
        let heard: Arc<Mutex<Vec<bool>>> = Arc::default();
        let own = Arc::clone(&heard);
        let acp = Acp {
            own: Weak::new(),
            program: &PROGRAMS[0],
            rpc: OnceLock::new(),
            hear: Arc::new(move |said| {
                if let Said::PlanMode(on) = said {
                    lock(&own).push(on);
                }
            }),
            state: Mutex::default(),
        };
        acp.offers(
            &json!({
                "configOptions": [{
                    "id": "mode", "category": "mode", "currentValue": "default", "options": []
                }]
            }),
            true,
        );
        assert!(lock(&heard).is_empty());

        // Transitioning during an in-flight write must not emit Said::PlanMode.
        lock(&acp.state).mode_writes = 1;
        acp.update(
            &json!({ "sessionUpdate": "current_mode_update", "currentModeId": "plan" }),
            None,
        );
        assert!(lock(&heard).is_empty());

        // Once writes settle, an agent-initiated switch out of plan emits PlanMode(false).
        lock(&acp.state).mode_writes = 0;
        acp.update(
            &json!({ "sessionUpdate": "current_mode_update", "currentModeId": "default" }),
            None,
        );
        assert_eq!(*lock(&heard), [false]);
    }

    #[test]
    fn emits_plan_document_for_antigravity_artifact_without_premature_exit_and_protects_interactive_asks(
    ) {
        let events: Arc<Mutex<Vec<Value>>> = Arc::default();
        let own = Arc::clone(&events);
        let mut opts = Options::default();
        opts.0.insert("permissionMode".into(), json!("full-access"));
        opts.0.insert("interactionMode".into(), json!("plan"));
        let acp = Acp {
            own: Weak::new(),
            program: &PROGRAMS[0],
            rpc: OnceLock::new(),
            hear: Arc::new(move |said| match said {
                Said::PlanMode(on) => lock(&own).push(json!(["plan_mode", on])),
                Said::Plan {
                    text,
                    file_path,
                    done,
                    ..
                } => lock(&own).push(json!(["plan", text, file_path, done])),
                Said::Ended { outcome, .. } => lock(&own).push(json!(["ended", outcome])),
                Said::Asks { item, .. } => lock(&own).push(json!(["ask", item])),
                _ => {}
            }),
            state: Mutex::new(State {
                options: opts.clone(),
                active_prompts: 1,
                ..State::default()
            }),
        };

        // 1. Artifact write + end_turn emits a structured Plan card and stays in Plan Mode until approved.
        acp.tool(
            &json!({
                "toolCallId": "c1",
                "name": "write_file",
                "status": "completed",
                "args": {
                    "Path": "/tmp/brain/implementation_plan.md",
                    "Content": "# Plan\n1. Step one",
                    "ArtifactMetadata": { "RequestFeedback": true }
                },
                "title": "File ../../brain/implementation_plan.md"
            }),
            None,
        );
        acp.ended(Ok(json!({ "stopReason": "end_turn" })));
        assert_eq!(
            *lock(&events),
            [
                json!([
                    "plan",
                    "# Plan\n1. Step one",
                    "/tmp/brain/implementation_plan.md",
                    true
                ]),
                json!(["ended", "success"]),
            ]
        );
        lock(&events).clear();

        // 2. Cancelled turn does NOT exit plan mode.
        lock(&acp.state).active_prompts = 1;
        acp.ended(Ok(json!({ "stopReason": "cancelled" })));
        assert_eq!(*lock(&events), [json!(["ended", "cancellation"])]);
        lock(&events).clear();

        // 3. Mid-turn exit_plan_mode tool completing (after approval) exits plan immediately.
        acp.tool(
            &json!({
                "toolCallId": "c3",
                "name": "exit_plan_mode",
                "status": "completed",
                "title": "exit_plan_mode"
            }),
            None,
        );
        assert_eq!(*lock(&events), [json!(["plan_mode", false])]);
        lock(&events).clear();

        // 4. Full-access must still surface interaction_ questions and exit_plan_mode approvals
        //    (including CodeBuddy `_meta["codebuddy.ai/plan"]` and Grok `_meta["x.ai/tool"]`).
        assert!(is_exit_plan_tool(
            &json!({ "_meta": { "codebuddy.ai/plan": "Step A" } })
        ));
        assert!(is_exit_plan_tool(
            &json!({ "_meta": { "x.ai/tool": { "kind": "exit_plan" } } })
        ));
        assert!(is_exit_plan_tool(
            &json!({ "rawInput": { "variant": "ExitPlanMode" } })
        ));
        let cb_subj = extract_plan_subject(
            &json!({ "_meta": { "codebuddy.ai/plan": "CB plan", "codebuddy.ai/planFilePath": "/tmp/p.md" } }),
            &json!({}),
        );
        assert_eq!(
            cb_subj,
            json!({ "kind": "plan", "text": "CB plan", "filePath": "/tmp/p.md" })
        );

        let mut full_opts = Options::default();
        full_opts
            .0
            .insert("permissionMode".into(), json!("full-access"));
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", AGENT]);
        let (ask_tx, ask_rx) = channel();
        let driver = open(
            &PROGRAMS[0],
            cmd,
            &Start {
                agent: "antigravity",
                own: &Own::default(),
                folder: "/",
                options: &full_opts,
                instructions: None,
                servers: &[],
                resume: None,
                hear: Arc::new(move |said| {
                    if let Said::Asks { item, .. } = said {
                        let _ = ask_tx.send(item);
                    }
                }),
            },
        )
        .unwrap();
        let mut full_state = State {
            options: full_opts,
            ..State::default()
        };
        full_state.session = "s".into();
        let rpc_ref = Rpc::start(
            {
                let mut c = Command::new("/bin/sh");
                c.args(["-c", "while read -r _; do :; done"]);
                c
            },
            |_, _| {},
        )
        .unwrap();
        let (tx2, rx2) = channel();
        let perm_acp = Acp {
            own: Weak::new(),
            program: &PROGRAMS[0],
            rpc: OnceLock::new(),
            hear: Arc::new(move |said| {
                if let Said::Asks { item, .. } = said {
                    let _ = tx2.send(item);
                }
            }),
            state: Mutex::new(full_state),
        };
        let _ = perm_acp.rpc.set(rpc_ref.clone());
        let options = json!([{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }, { "optionId": "deny", "name": "Deny", "kind": "reject_once" }]);
        perm_acp.permission(
            &rpc_ref,
            json!(10),
            json!({
                "toolCall": { "toolCallId": "interaction_1", "title": "Proceed?" },
                "options": options
            }),
        );
        perm_acp.permission(
            &rpc_ref,
            json!(11),
            json!({
                "toolCall": {
                    "toolCallId": "plan_1",
                    "name": "exit_plan_mode",
                    "title": "exit_plan_mode",
                    "rawInput": { "plan": "Step 1: edit" }
                },
                "options": options
            }),
        );
        let q = rx2.recv_timeout(Duration::from_secs(2)).unwrap();
        let p = rx2.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(q["title"], "Allow Proceed??");
        assert_eq!(p["toolName"], "ExitPlanMode");
        assert_eq!(
            p["subject"],
            json!({ "kind": "plan", "text": "Step 1: edit" })
        );
        assert!(ask_rx.try_recv().is_err());
        rpc_ref.stop();
        driver.stop();
    }

    #[test]
    fn copilot_extension_steering_injects_mid_turn() {
        let log = std::env::temp_dir().join(format!("gugugaga-acp-steer-{}", new_id()));
        let script = r#"
while read -r line; do
  id=$(printf %s "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"initialize"'*) result='{"protocolVersion":1,"_meta":{"steering":{"supported":true}},"agentCapabilities":{}}' ;;
    *'"session/new"'*) result='{"sessionId":"s"}' ;;
    *'"session/prompt"'*)
      printf 'prompt\n' >> "$0"
      # Wait until steering arrives before completing the turn
      ( sleep 0.25; echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}}" ) &
      continue ;;
    *'"_session/steering"'*)
      printf 'steer\n' >> "$0"
      result='{"outcome":"injected"}' ;;
    *) continue ;;
  esac
  echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$result}"
done"#;
        let copilot = PROGRAMS.iter().find(|it| it.agent == "copilot").unwrap();
        let (took_tx, took_rx) = channel();
        let (done_tx, done_rx) = channel();
        let options = Options::default();
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script]).arg(&log);
        let driver = open(
            copilot,
            cmd,
            &Start {
                agent: "copilot",
                own: &Own::default(),
                folder: "/",
                options: &options,
                instructions: None,
                servers: &[],
                resume: None,
                hear: Arc::new(move |said| match said {
                    Said::Took(id) => {
                        let _ = took_tx.send(id);
                    }
                    Said::Ended { outcome, .. } => {
                        let _ = done_tx.send(outcome);
                    }
                    _ => {}
                }),
            },
        )
        .unwrap();
        assert!(driver.steers());
        assert!(driver.send(&Message {
            id: "m1".into(),
            text: "work".into(),
            images: Vec::new(),
            steers: false,
        }));
        assert!(!driver.send(&Message {
            id: "m2".into(),
            text: "adjust".into(),
            images: Vec::new(),
            steers: true,
        }));
        assert_eq!(
            took_rx.recv_timeout(Duration::from_secs(3)),
            Ok("m2".into())
        );
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(3)), Ok("success"));
        let lines: Vec<String> = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(ToOwned::to_owned)
            .collect();
        assert_eq!(lines, ["prompt", "steer"]);
        driver.stop();
        let _ = std::fs::remove_file(&log);
    }

    #[test]
    fn defers_prompt_until_mode_write_finishes() {
        let log = std::env::temp_dir().join(format!("gugugaga-acp-defer-{}", new_id()));
        let script = r#"
while read -r line; do
  id=$(printf %s "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"initialize"'*) result='{"protocolVersion":1,"agentCapabilities":{}}' ;;
    *'"session/new"'*) result='{"sessionId":"s","configOptions":[{"id":"mode","category":"mode","currentValue":"default","options":[]}]}' ;;
    *'"session/set_config_option"'*)
      sleep 0.1
      printf 'mode_done\n' >> "$0"
      result='{"configOptions":[{"id":"mode","category":"mode","currentValue":"plan","options":[]}]}' ;;
    *'"session/prompt"'*)
      printf 'prompt_seen\n' >> "$0"
      result='{"stopReason":"end_turn"}' ;;
    *) continue ;;
  esac
  echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$result}"
done"#;
        let mut opts = Options::default();
        opts.0.insert("permissionMode".into(), json!("full-access"));
        opts.0.insert("interactionMode".into(), json!("plan"));
        let (done_tx, done_rx) = channel();
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script]).arg(&log);
        let driver = open(
            &PROGRAMS[0],
            cmd,
            &Start {
                agent: "antigravity",
                own: &Own::default(),
                folder: "/",
                options: &opts,
                instructions: None,
                servers: &[],
                resume: None,
                hear: Arc::new(move |said| {
                    if let Said::Ended { outcome, .. } = said {
                        let _ = done_tx.send(outcome);
                    }
                }),
            },
        )
        .unwrap();
        assert!(driver.send(&Message {
            id: "m1".into(),
            text: "hi".into(),
            images: Vec::new(),
            steers: false,
        }));
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(5)), Ok("success"));
        let lines: Vec<String> = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(ToOwned::to_owned)
            .collect();
        assert_eq!(lines, ["mode_done", "prompt_seen"]);
        driver.stop();
        let _ = std::fs::remove_file(&log);
    }

    #[test]
    fn asks_question_suppresses_fallback_and_replies_via_prompt() {
        let log = std::env::temp_dir().join(format!("gugugaga-acp-ask-{}", new_id()));
        let script = r#"
turn=0
while read -r line; do
  id=$(printf %s "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"initialize"'*) result='{"protocolVersion":1,"agentCapabilities":{}}' ;;
    *'"session/new"'*) result='{"sessionId":"s"}' ;;
    *'"session/prompt"'*)
      turn=$((turn + 1))
      printf '%s\n' "$line" >> "$0"
      if [ "$turn" = "1" ]; then
        echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Please confirm:"},"messageId":"step-1"}}}'
        echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"tool_call","toolCallId":"call_q1","name":"ask_question","status":"in_progress","kind":"other","title":"Run ask_question","rawInput":{"questions":[{"question":"Pick color?","options":["(Recommended) Red","Blue"],"is_multi_select":false},{"question":"Extras?","options":["A","B"],"is_multi_select":true}]}}}}'
        echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"tool_call_update","toolCallId":"call_q1","name":"ask_question","status":"pending","kind":"other","title":"Run ask_question","rawInput":{"questions":[{"question":"Pick color?","options":["(Recommended) Red","Blue"],"is_multi_select":false},{"question":"Extras?","options":["A","B"],"is_multi_select":true}]}}}}'
        echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"\nPick color?\n- [1] (Recommended) Red\n- [2] Blue\n"}}}}'
        result='{"stopReason":"end_turn"}'
      else
        echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"tool_call_update","toolCallId":"call_q1","name":"ask_question","status":"in_progress","kind":"other","title":"Run ask_question"}}}'
        echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"tool_call_update","toolCallId":"call_q1","name":"ask_question","status":"completed","kind":"other","title":"Run ask_question"}}}'
        echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Confirmed Red!"},"messageId":"step-2"}}}'
        result='{"stopReason":"end_turn"}'
      fi ;;
    *) continue ;;
  esac
  echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$result}"
done"#;
        let events: Arc<Mutex<Vec<Value>>> = Arc::default();
        let own_events = Arc::clone(&events);
        let (ask_tx, ask_rx) = channel();
        let (done_tx, done_rx) = channel();
        let options = Options::default();
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script]).arg(&log);
        let driver = open(
            &PROGRAMS[0],
            cmd,
            &Start {
                agent: "antigravity",
                own: &Own::default(),
                folder: "/",
                options: &options,
                instructions: None,
                servers: &[],
                resume: None,
                hear: Arc::new(move |said| match said {
                    Said::Asks { id, item } => {
                        lock(&own_events).push(json!(["ask", id, item]));
                        let _ = ask_tx.send(id);
                    }
                    Said::Tool { name, .. } => lock(&own_events).push(json!(["tool", name])),
                    Said::Whole { text, .. } => lock(&own_events).push(json!(["whole", text])),
                    Said::Ended { outcome, .. } => {
                        lock(&own_events).push(json!(["ended", outcome]));
                        let _ = done_tx.send(outcome);
                    }
                    _ => {}
                }),
            },
        )
        .unwrap();
        driver.send(&Message {
            id: "m1".into(),
            text: "ask me".into(),
            images: Vec::new(),
            steers: false,
        });
        let ask_key = ask_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        // Wait briefly for turn 1's end_turn to settle; Said::Ended must NOT fire yet.
        std::thread::sleep(Duration::from_millis(120));
        assert!(driver.awaits_prompt_reply());
        assert!(done_rx.try_recv().is_err());

        driver.reply(
            &ask_key,
            &[
                json!({ "questionId": "q0", "optionIds": ["(Recommended) Red"] }),
                json!({ "questionId": "q1", "optionIds": ["A", "B"], "other": "C" }),
            ],
        );
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(5)), Ok("success"));
        assert!(!driver.awaits_prompt_reply());

        let recorded = lock(&events);
        // Exactly one ask card, zero noisy Run ask_question tools, fallback bullet dump suppressed.
        let asks: Vec<&Value> = recorded.iter().filter(|e| e[0] == "ask").collect();
        assert_eq!(asks.len(), 1);
        assert_eq!(asks[0][2]["kind"], "question");
        assert_eq!(asks[0][2]["questions"].as_array().unwrap().len(), 2);
        assert_eq!(asks[0][2]["questions"][1]["multiSelect"], true);
        assert!(!recorded.iter().any(|e| e[0] == "tool"));
        let wholes: Vec<&str> = recorded
            .iter()
            .filter(|e| e[0] == "whole")
            .filter_map(|e| e[1].as_str())
            .collect();
        assert_eq!(wholes, ["Please confirm:", "Confirmed Red!"]);

        let prompts: Vec<Value> = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(prompts.len(), 2);
        let reply_text = prompts[1]["params"]["prompt"][0]["text"].as_str().unwrap();
        assert!(reply_text.contains("Pick color?"));
        assert!(reply_text.contains("(Recommended) Red"));
        assert!(reply_text.contains("Extras?"));
        assert!(reply_text.contains("A"));
        assert!(reply_text.contains("C"));
        driver.stop();
        let _ = std::fs::remove_file(&log);
    }

    #[test]
    fn answers_pending_question_with_images_as_text_paths_and_retries_media_rejection() {
        let log = std::env::temp_dir().join(format!("gugugaga-acp-img-{}", new_id()));
        let img = std::env::temp_dir().join(format!("gugugaga-acp-shot-{}.png", new_id()));
        std::fs::write(&img, b"\x89PNG\r\n\x1a\n").unwrap();
        let script = r#"
while read -r line; do
  id=$(printf %s "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"initialize"'*) result='{"protocolVersion":1,"agentCapabilities":{}}' ;;
    *'"session/new"'*) result='{"sessionId":"s"}' ;;
    *'"session/prompt"'*)
      printf '%s\n' "$line" >> "$0"
      case "$line" in
        *'"type":"image"'*)
          echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"error\":{\"code\":-32602,\"message\":\"Media attachments can't answer the agent's pending question; reply in text\"}}"
          continue ;;
        *)
          echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Read image path!"},"messageId":"step-1"}}}'
          result='{"stopReason":"end_turn"}' ;;
      esac ;;
    *) continue ;;
  esac
  echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$result}"
done"#;
        let (done_tx, done_rx) = channel();
        let options = Options::default();
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script]).arg(&log);
        let driver = open(
            &PROGRAMS[0],
            cmd,
            &Start {
                agent: "antigravity",
                own: &Own::default(),
                folder: "/",
                options: &options,
                instructions: None,
                servers: &[],
                resume: None,
                hear: Arc::new(move |said| {
                    if let Said::Ended { outcome, error, .. } = said {
                        let _ = done_tx.send((outcome, error));
                    }
                }),
            },
        )
        .unwrap();
        let img_str = img.to_string_lossy().into_owned();
        // Reactive retry: no local pending_question, first attempt includes image block, rejected,
        // driver automatically retries as text-only with image file path.
        driver.send(&Message {
            id: "m1".into(),
            text: "look at this".into(),
            images: vec![img_str.clone()],
            steers: false,
        });
        assert_eq!(
            done_rx.recv_timeout(Duration::from_secs(5)),
            Ok(("success", None))
        );
        let prompts: Vec<Value> = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(prompts.len(), 2);
        assert_eq!(prompts[0]["params"]["prompt"][1]["type"], "image");
        let retried = prompts[1]["params"]["prompt"].as_array().unwrap();
        assert_eq!(retried.len(), 1);
        assert_eq!(retried[0]["type"], "text");
        let retried_text = retried[0]["text"].as_str().unwrap();
        assert!(retried_text.contains("look at this"));
        assert!(retried_text.contains(&img_str));
        driver.stop();
        let _ = std::fs::remove_file(&log);
        let _ = std::fs::remove_file(&img);
    }

    #[test]
    fn proactive_text_only_with_image_path_when_answering_pending_question() {
        let log = std::env::temp_dir().join(format!("gugugaga-acp-proactive-{}", new_id()));
        let img = std::env::temp_dir().join(format!("gugugaga-acp-proactive-{}.png", new_id()));
        std::fs::write(&img, b"\x89PNG\r\n\x1a\n").unwrap();
        let script = r#"
turn=0
while read -r line; do
  id=$(printf %s "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"initialize"'*) result='{"protocolVersion":1,"agentCapabilities":{}}' ;;
    *'"session/new"'*) result='{"sessionId":"s"}' ;;
    *'"session/prompt"'*)
      turn=$((turn + 1))
      printf '%s\n' "$line" >> "$0"
      if [ "$turn" = "1" ]; then
        echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"tool_call","toolCallId":"call_p1","name":"ask_question","status":"pending","kind":"other","title":"Run ask_question","rawInput":{"questions":[{"question":"Which?","options":["A","B"]}]}}}}'
        result='{"stopReason":"end_turn"}'
      else
        case "$line" in
          *'"type":"image"'*)
            echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"error\":{\"code\":-32602,\"message\":\"Media attachments can't answer the agent's pending question; reply in text\"}}"
            continue ;;
          *)
            result='{"stopReason":"end_turn"}' ;;
        esac
      fi ;;
    *) continue ;;
  esac
  echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$result}"
done"#;
        let (ask_tx, ask_rx) = channel();
        let (done_tx, done_rx) = channel();
        let options = Options::default();
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script]).arg(&log);
        let driver = open(
            &PROGRAMS[0],
            cmd,
            &Start {
                agent: "antigravity",
                own: &Own::default(),
                folder: "/",
                options: &options,
                instructions: None,
                servers: &[],
                resume: None,
                hear: Arc::new(move |said| match said {
                    Said::Asks { id, .. } => drop(ask_tx.send(id)),
                    Said::Ended { outcome, error, .. } => drop(done_tx.send((outcome, error))),
                    _ => {}
                }),
            },
        )
        .unwrap();
        driver.send(&Message {
            id: "m1".into(),
            text: "start".into(),
            images: Vec::new(),
            steers: false,
        });
        let _ = ask_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        std::thread::sleep(Duration::from_millis(120));
        assert!(driver.awaits_prompt_reply());
        let img_str = img.to_string_lossy().into_owned();
        driver.send(&Message {
            id: "m2".into(),
            text: "choose A and check screenshot".into(),
            images: vec![img_str.clone()],
            steers: false,
        });
        assert_eq!(
            done_rx.recv_timeout(Duration::from_secs(5)),
            Ok(("success", None))
        );
        let prompts: Vec<Value> = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        // Only 2 prompts total (no failed retry needed!) and prompt 2 has text-only with image path.
        assert_eq!(prompts.len(), 2);
        let blocks = prompts[1]["params"]["prompt"].as_array().unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["type"], "text");
        let text = blocks[0]["text"].as_str().unwrap();
        assert!(text.contains("choose A and check screenshot"));
        assert!(text.contains(&img_str));
        driver.stop();
        let _ = std::fs::remove_file(&log);
        let _ = std::fs::remove_file(&img);
    }

    #[test]
    fn interrupting_waiting_ask_question_ends_immediately() {
        let script = r#"
while read -r line; do
  id=$(printf %s "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"initialize"'*) result='{"protocolVersion":1,"agentCapabilities":{}}' ;;
    *'"session/new"'*) result='{"sessionId":"s"}' ;;
    *'"session/prompt"'*)
      echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"tool_call","toolCallId":"call_q2","name":"ask_question","status":"pending","kind":"other","title":"Run ask_question","rawInput":{"questions":[{"question":"Continue?","options":["Yes","No"]}]}}}}'
      result='{"stopReason":"end_turn"}' ;;
    *) continue ;;
  esac
  echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$result}"
done"#;
        let (ask_tx, ask_rx) = channel();
        let (ask_end_tx, ask_end_rx) = channel();
        let (done_tx, done_rx) = channel();
        let options = Options::default();
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script]);
        let driver = open(
            &PROGRAMS[0],
            cmd,
            &Start {
                agent: "antigravity",
                own: &Own::default(),
                folder: "/",
                options: &options,
                instructions: None,
                servers: &[],
                resume: None,
                hear: Arc::new(move |said| match said {
                    Said::Asks { id, .. } => drop(ask_tx.send(id)),
                    Said::AskEnded(id) => drop(ask_end_tx.send(id)),
                    Said::Ended { outcome, .. } => drop(done_tx.send(outcome)),
                    _ => {}
                }),
            },
        )
        .unwrap();
        driver.send(&Message {
            id: "m1".into(),
            text: "go".into(),
            images: Vec::new(),
            steers: false,
        });
        let ask_key = ask_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        std::thread::sleep(Duration::from_millis(120));
        assert!(driver.awaits_prompt_reply());
        driver.interrupt();
        assert_eq!(ask_end_rx.recv_timeout(Duration::from_secs(2)), Ok(ask_key));
        assert_eq!(
            done_rx.recv_timeout(Duration::from_secs(2)),
            Ok("cancellation")
        );
        assert!(!driver.awaits_prompt_reply());
        driver.stop();
    }

    #[test]
    fn acp_plan_uses_distinct_item_ids_across_turns_and_normalizes_todo_tools() {
        let events = Arc::new(Mutex::new(Vec::<Value>::new()));
        let own = Arc::clone(&events);
        let acp = Acp {
            own: Weak::new(),
            rpc: OnceLock::new(),
            hear: Arc::new(move |said| {
                if let Said::Tool { id, name, .. } = said {
                    lock(&own).push(json!([id, name]));
                }
            }),
            program: &PROGRAMS[0],
            state: Mutex::new(State {
                start: "s1".into(),
                ..State::default()
            }),
        };
        // Turn 1: two `plan` updates share one turn-scoped ID.
        acp.update(
            &json!({ "sessionUpdate": "plan", "entries": [{ "content": "A", "status": "in_progress" }] }),
            None,
        );
        acp.update(
            &json!({ "sessionUpdate": "plan", "entries": [{ "content": "A", "status": "completed" }] }),
            None,
        );
        // Turn 1 ends -> plan_seq bumps so Turn 2 creates a brand-new item ID at the tail.
        acp.ended(Ok(json!({ "stopReason": "end_turn" })));
        acp.update(
            &json!({ "sessionUpdate": "plan", "entries": [{ "content": "B", "status": "in_progress" }] }),
            None,
        );
        let got = lock(&events).clone();
        assert_eq!(got.len(), 3);
        assert_eq!(got[0], json!(["acp-plan:s1:0", "update_steps"]));
        assert_eq!(got[1], json!(["acp-plan:s1:0", "update_steps"]));
        assert_eq!(got[2], json!(["acp-plan:s1:1", "update_steps"]));

        // ACP `describe()` normalizes todo/plan tool aliases regardless of display title.
        let (todo_name, _) = describe(&json!({
            "name": "todowrite",
            "title": "Run todowrite",
            "rawInput": { "todos": [] }
        }));
        assert_eq!(todo_name, "TodoWrite");
    }
}
