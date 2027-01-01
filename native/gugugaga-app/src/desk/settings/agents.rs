//! The page of agents: which one starts by itself, what they may do, and how each is started. Also
//! who writes commit messages.

use gugugaga_kit::element::*;
use gugugaga_kit::menu::Item;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::models::bind_agent_label;
use super::{changed, table::Page, table::Said, written};
use crate::backend::now;
use crate::desk::agents::{art, name, sign};
use crate::desk::chat::effort_name;
use crate::desk::parts::*;
use crate::desk::sidebar::left as time_left;
use crate::desk::Desk;

/// Changes the choice of a `model` or an `effort`. None leaves it open.
pub type ChangeModel = dyn Fn(&mut Desk, &'static str, Option<String>);

/// What the choosers for a model are for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    /// The usual model of an agent, where no choice leaves it to the agent.
    Usual,
    /// Something that takes the usual one without a choice.
    Once,
    /// The same, where each stands next to its name.
    Titled,
}

#[derive(Default)]
pub struct AgentsState {
    /// Those on this computer, whether they are switched on or not.
    found: Vec<String>,
    /// Resolved executable path per detected agent (`preflight:agentPaths`).
    paths: HashMap<String, String>,
    /// Detected CLI version string per agent (`preflight:agentVersions`).
    versions: HashMap<String, String>,
    /// Per-agent override/fallback diagnostics (`preflight:agentDiagnostics`).
    diagnostics: HashMap<String, Value>,
    /// Active `~/.codex/config.toml` provider summary (`preflight:codexConfig`).
    codex_config: Value,
    /// Inline parse error for `agentDefaultEnv` drafts (e.g. unclosed quote).
    env_errors: HashMap<String, &'static str>,
    known: bool,
    looking: bool,
    /// The one whose own settings are shown.
    open: Option<String>,
    /// An undetected agent the user chose to manually configure/add.
    manual_add: Option<String>,
    /// The models each one has, as far as it was asked, and when that was.
    models: HashMap<String, Vec<Value>>,
    /// Last model-discovery failure message per agent, cleared on success.
    model_errors: HashMap<String, String>,
    /// Agents currently being probed after an explicit refresh.
    relisting: HashSet<String>,
    asked: HashMap<String, Instant>,
}

/// After this long an agent is asked again which models it has: there may be new ones.
const AGAIN: Duration = Duration::from_secs(5 * 60);

const WAYS: [(&str, Said); 4] = [
    ("ask", ("每次都问", "Ask First")),
    ("accept-edits", ("改文件不问", "Edit Without Asking")),
    ("auto", ("自动判断", "Decide by Itself")),
    (
        "full-access",
        ("完全访问，什么都不问", "Full Access, Never Ask"),
    ),
];

/// Agents that can write a text without a terminal.
const WRITERS: [&str; 6] = ["claude", "codex", "opencode", "antigravity", "pi", "omp"];

/// Core 10 agents always shown in the main table (in default frequency order, 1:1 with reference).
const CORE_AGENTS: [&str; 10] = [
    "claude",
    "codex",
    "antigravity",
    "opencode",
    "kimi",
    "dsh",
    "pi",
    "qwen-code",
    "zcode",
    "grok",
];

/// Recommended CLI install commands for the one-click "安装" button on undetected agents.
fn install_command_for(kind: &str) -> Option<&'static str> {
    match kind {
        "claude" => Some("npm install -g @anthropic-ai/claude-code"),
        "codex" => Some("npm install -g @openai/codex"),
        "opencode" => Some("curl -fsSL https://opencode.ai/install | bash"),
        "kimi" => Some("uv tool install kimi-cli"),
        "qwen-code" => Some("npm install -g @qwen-code/qwen-code"),
        "copilot" => Some("npm install -g @github/copilot"),
        "grok" => Some("npm install -g @xai/grok-cli"),
        "pi" => Some("npm install -g @mariozechner/pi-coding-agent"),
        _ => None,
    }
}

fn missing_agent_description(kind: &str) -> Option<&'static str> {
    match kind {
        "kimi" => Some("月之暗面官方编码 Agent，原生运行 Kimi K 系列模型"),
        "dsh" => Some("DeepSeek 官方 Agent Harness，支持思考模式"),
        "pi" => Some("极简、可自我扩展的终端 Agent，运行你登记的模型"),
        "qwen-code" => Some("通义千问开源编码 Agent，为 Qwen Coder 系列模型调优"),
        "copilot" => Some("GitHub Copilot CLI，使用你的 GitHub 账号登录"),
        "cursor" => Some("Cursor 的终端编码 Agent，可使用 Cursor 模型"),
        "zcode" => Some("ZCode CLI 智能体，支持 GLM 与自定义模型服务商"),
        "grok" => Some("xAI 官方编码智能体，支持计划模式与并行子代理"),
        _ => None,
    }
}

/// Compact permission badge shown in the subtitle line (`v2.1.358 · Bypass`).
fn subtitle_permission_tag(mode: &str) -> Option<&'static str> {
    match mode {
        "full-access" => Some("Bypass"),
        "accept-edits" => Some("Accept Edits"),
        "auto" => Some("Auto"),
        "ask" => Some("Ask"),
        _ => None,
    }
}

/// All agents the app knows, in the order it lists them.
fn everyone() -> Vec<String> {
    let all = include_str!("../../backend/defaults/agents.json");
    let all: Vec<Value> = serde_json::from_str(all).unwrap_or_default();
    all.iter().map(|it| written(&it["id"])).collect()
}

/// Primary CLI executable name expected for `kind` from `agents.json` (e.g. `agy` for `antigravity`).
fn default_command(kind: &str) -> String {
    let all = include_str!("../../backend/defaults/agents.json");
    let all: Vec<Value> = serde_json::from_str(all).unwrap_or_default();
    all.iter()
        .find(|it| it["id"] == kind)
        .and_then(|it| it["commands"][0].as_str())
        .unwrap_or(kind)
        .to_owned()
}

/// Replaces the user's home prefix with `~` for compact path display.
fn shorten_path(raw: &str, home: &std::path::Path) -> String {
    let home_s = home.to_string_lossy();
    if !home_s.is_empty() && raw.starts_with(home_s.as_ref()) {
        let rest = &raw[home_s.len()..];
        if rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\') {
            return format!("~{rest}");
        }
    }
    raw.to_owned()
}

/// Reads `A=1 B="two words"`, reporting an error if a quote was left unclosed.
fn read_env_checked(text: &str) -> Result<Map<String, Value>, &'static str> {
    let mut words: Vec<String> = vec![String::new()];
    let mut quote = None;
    for letter in text.chars() {
        match quote {
            Some(end) if letter == end => quote = None,
            None if matches!(letter, '"' | '\'') => quote = Some(letter),
            None if letter.is_whitespace() => words.push(String::new()),
            _ => words.last_mut().unwrap_or(&mut String::new()).push(letter),
        }
    }
    if quote.is_some() {
        return Err("unclosed-quote");
    }
    let pairs = words.iter().filter_map(|it| it.split_once('='));
    let pairs = pairs.filter(|it| !it.0.is_empty());
    Ok(pairs
        .map(|(name, value)| (name.to_owned(), json!(value)))
        .collect())
}

#[cfg(test)]
fn read_env(text: &str) -> Map<String, Value> {
    read_env_checked(text).unwrap_or_default()
}

/// Canonical display rank for reasoning effort levels (low -> max), matching reference UI order.
fn effort_rank(id: &str) -> u8 {
    match id.to_ascii_lowercase().as_str() {
        "none" | "off" => 0,
        "minimal" | "min" => 1,
        "low" => 2,
        "medium" | "med" => 3,
        "high" => 4,
        "xhigh" | "extra-high" | "extra_high" => 5,
        "max" | "maximum" => 6,
        "ultra" => 7,
        "persistent" => 8,
        "default" => 9,
        _ => 10,
    }
}

fn write_env(env: &Value) -> String {
    let all = env.as_object().into_iter().flatten().map(|(name, value)| {
        let value = written(value);
        if value.contains(char::is_whitespace) {
            format!("{name}=\"{value}\"")
        } else {
            format!("{name}={value}")
        }
    });
    all.collect::<Vec<_>>().join(" ")
}

impl Desk {
    pub(in crate::desk) fn known_models(&self, agent: &str) -> &[Value] {
        self.settings_view
            .agents
            .models
            .get(agent)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub(in crate::desk) fn all_known_models(&self) -> &HashMap<String, Vec<Value>> {
        &self.settings_view.agents.models
    }

    pub(in crate::desk) fn model_error(&self, agent: &str) -> Option<&str> {
        self.settings_view
            .agents
            .model_errors
            .get(agent)
            .map(String::as_str)
    }

    pub(in crate::desk) fn clear_model_error(&mut self, agent: &str) {
        self.settings_view.agents.model_errors.remove(agent);
    }

    pub(super) fn load_all_agents(&mut self) {
        self.settings_view.agents.looking = true;
        let request = json!({ "enabledOnly": false });
        self.client
            .ask("preflight:detectAgents", vec![request], |desk, found| {
                desk.all_agents_found(&found.unwrap_or_default(), None, None, None, None);
            });
        self.client
            .ask("preflight:agentPaths", vec![], |desk, paths| {
                desk.agent_paths_found(&paths.unwrap_or_default());
            });
        self.client
            .ask("preflight:agentDiagnostics", vec![], |desk, diag| {
                desk.agent_diagnostics_found(&diag.unwrap_or_default());
            });
        self.client
            .ask("preflight:agentVersions", vec![], |desk, vers| {
                desk.agent_versions_found(&vers.unwrap_or_default());
            });
        self.client
            .ask("preflight:codexConfig", vec![], |desk, cfg| {
                desk.settings_view.agents.codex_config = cfg.unwrap_or_default();
            });
    }

    /// Expands `agent` inside Settings -> Agents (or opens its manual configuration card if undetected).
    pub(super) fn expand_agent_setting(&mut self, agent: &str) {
        let own = &mut self.settings_view.agents;
        let in_table = CORE_AGENTS.contains(&agent)
            || own.found.iter().any(|it| it == agent)
            || self.settings["agentCmdOverrides"][agent]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty());
        if in_table {
            own.open = Some(agent.to_owned());
            own.manual_add = None;
        } else {
            own.manual_add = Some(agent.to_owned());
            own.open = None;
        }
        if self.has_models(agent) {
            self.load_models(agent);
        }
    }

    /// Re-probes PATH and agent executables immediately (callable from Chat error recovery too).
    pub(in crate::desk) fn refresh_agents_now(&mut self) {
        self.load_all_agents_again();
    }

    /// The same after the user installed one, which can change where programs are looked for.
    fn load_all_agents_again(&mut self) {
        self.settings_view.agents.looking = true;
        self.settings_view.agents.asked.clear();
        self.settings_view.agents.model_errors.clear();
        let request = json!({ "enabledOnly": false });
        self.client
            .ask("preflight:refreshAgents", vec![request], |desk, found| {
                let found = found.unwrap_or_default();
                desk.all_agents_found(
                    &found["agents"],
                    found.get("paths"),
                    found.get("diagnostics"),
                    found.get("versions"),
                    found.get("codexConfig"),
                );
                desk.look_for_agents();
                desk.recount_limits();
            });
    }

    fn agent_paths_found(&mut self, paths: &Value) {
        let Some(obj) = paths.as_object() else {
            return;
        };
        let own = &mut self.settings_view.agents;
        own.paths.clear();
        for (k, v) in obj {
            if let Some(p) = v.as_str().filter(|s| !s.is_empty()) {
                own.paths.insert(k.clone(), p.to_owned());
            }
        }
    }

    fn agent_diagnostics_found(&mut self, diag: &Value) {
        let Some(obj) = diag.as_object() else {
            return;
        };
        let own = &mut self.settings_view.agents;
        own.diagnostics.clear();
        for (k, v) in obj {
            own.diagnostics.insert(k.clone(), v.clone());
        }
    }

    fn agent_versions_found(&mut self, vers: &Value) {
        let Some(obj) = vers.as_object() else {
            return;
        };
        let own = &mut self.settings_view.agents;
        own.versions.clear();
        for (k, v) in obj {
            if let Some(ver) = v.as_str().filter(|s| !s.is_empty()) {
                own.versions.insert(k.clone(), ver.to_owned());
            }
        }
    }

    fn all_agents_found(
        &mut self,
        found: &Value,
        paths: Option<&Value>,
        diagnostics: Option<&Value>,
        versions: Option<&Value>,
        codex_config: Option<&Value>,
    ) {
        let found = found.as_array().into_iter().flatten();
        let list: Vec<String> = found.map(written).collect();
        let own = &mut self.settings_view.agents;
        own.found.clone_from(&list);
        if let Some(paths) = paths {
            if let Some(obj) = paths.as_object() {
                own.paths.clear();
                for (k, v) in obj {
                    if let Some(p) = v.as_str().filter(|s| !s.is_empty()) {
                        own.paths.insert(k.clone(), p.to_owned());
                    }
                }
            }
        }
        if let Some(diag) = diagnostics {
            if let Some(obj) = diag.as_object() {
                own.diagnostics.clear();
                for (k, v) in obj {
                    own.diagnostics.insert(k.clone(), v.clone());
                }
            }
        }
        if let Some(vers) = versions {
            if let Some(obj) = vers.as_object() {
                own.versions.clear();
                for (k, v) in obj {
                    if let Some(ver) = v.as_str().filter(|s| !s.is_empty()) {
                        own.versions.insert(k.clone(), ver.to_owned());
                    }
                }
            }
        }
        if let Some(cfg) = codex_config {
            own.codex_config = cfg.clone();
        }
        // Promote manually-configured agent into the main table once detected.
        if let Some(added) = own.manual_add.clone() {
            if own.found.contains(&added) {
                own.manual_add = None;
                own.open = Some(added);
            }
        }
        (own.known, own.looking) = (true, false);
        for agent in list {
            self.need_models(&agent);
        }
    }

    /// Opens a native file picker to select an executable binary for `agent`, saving it to
    /// `agentCmdOverrides` and immediately re-detecting agents and probing its models.
    fn pick_agent_program(&mut self, agent: &str) {
        let own = agent.to_owned();
        let start = self
            .settings_view
            .agents
            .paths
            .get(agent)
            .cloned()
            .or_else(|| {
                self.settings["agentCmdOverrides"][agent]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.trim_matches('"').to_owned())
            })
            .unwrap_or_else(|| self.backend.home.to_string_lossy().into_owned());
        self.client.ask(
            "shell:pickProgram",
            vec![json!({ "defaultPath": start })],
            move |desk, chosen| {
                let Some(path) = chosen.ok().and_then(|v| {
                    v.as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                }) else {
                    return;
                };
                let formatted = if path.contains(char::is_whitespace) {
                    format!("\"{path}\"")
                } else {
                    path
                };
                let key = format!("command:{own}");
                desk.settings_view.typed.remove(&key);
                if desk.settings_view.agents.manual_add.as_deref() == Some(own.as_str()) {
                    desk.settings_view.agents.manual_add = None;
                    desk.settings_view.agents.open = Some(own.clone());
                }
                desk.set_of_agent("agentCmdOverrides", &own, Some(json!(formatted)));
                desk.load_all_agents();
                if desk.has_models(&own) {
                    desk.reload_models(&own);
                }
            },
        );
    }

    /// Sets or takes away what one agent has of its own in a setting of all.
    fn set_of_agent(&mut self, key: &str, agent: &str, value: Option<Value>) {
        let mut all = self.settings[key].as_object().cloned().unwrap_or_default();
        match value {
            Some(value) => all.insert(agent.to_owned(), value),
            None => all.shift_remove(agent),
        };
        self.change_settings(json!({ key: all }));
    }

    pub(in crate::desk) fn has_models(&self, agent: &str) -> bool {
        matches!(agent, "claude" | "codex")
            || crate::backend::chat::acp::command_of(agent).is_some()
    }

    /// Learns which models an agent has, unless that was found out a moment ago.
    pub(in crate::desk) fn need_models(&mut self, agent: &str) {
        let asked = self.settings_view.agents.asked.get(agent);
        if self.has_models(agent) && asked.is_none_or(|it| it.elapsed() > AGAIN) {
            self.load_models(agent);
        }
    }

    /// Asks an agent which models it has. It can take some seconds until it answers.
    fn load_models(&mut self, agent: &str) {
        self.fetch_models(agent, false);
    }

    /// Forces a fresh live probe of an agent's models, bypassing cached listings.
    pub(in crate::desk) fn reload_models(&mut self, agent: &str) {
        self.fetch_models(agent, true);
    }

    fn fetch_models(&mut self, agent: &str, relist: bool) {
        let own = agent.to_owned();
        self.settings_view
            .agents
            .asked
            .insert(own.clone(), Instant::now());
        if relist {
            self.settings_view.agents.relisting.insert(own.clone());
            self.settings_view.agents.model_errors.remove(&own);
        }
        let request = json!({ "agent": agent, "waitForListing": true, "relist": relist });
        let list = "agentSession.modelCatalog";
        self.client.call(list, request, move |desk, told| {
            desk.settings_view.agents.relisting.remove(&own);
            desk.models_told(&own, &told.unwrap_or_default());
        });
    }

    /// An agent told which models it has. Without an answer the ones known before stay.
    pub(in crate::desk) fn models_told(&mut self, agent: &str, told: &Value) {
        let models = told["models"].as_array().cloned().unwrap_or_default();
        let own = &mut self.settings_view.agents;
        if !models.is_empty() {
            own.models.insert(agent.to_owned(), models.clone());
            own.model_errors.remove(agent);
            // Keep open chats of this provider in sync with freshly probed catalogs/efforts.
            for chat in self.chats.values_mut() {
                if chat.agent == agent && chat.options.is_object() {
                    chat.options["models"] = json!(models);
                    chat.options["modelsKnown"] = json!(true);
                }
            }
        } else {
            own.models.entry(agent.to_owned()).or_default();
            if let Some(err) = told["error"].as_str().filter(|s| !s.trim().is_empty()) {
                own.model_errors.insert(agent.to_owned(), err.to_owned());
            }
        }
    }

    /// Sets whether one agent opens in Chat or Terminal, dropping the per-agent override when it
    /// matches `agentDefaultSurface`.
    fn set_agent_opens_as(&mut self, agent: &str, chat: bool) {
        let default_is_chat = self.settings["agentDefaultSurface"] == "chat";
        let value = (chat != default_is_chat).then(|| json!(chat));
        self.set_of_agent("nativeChatProviders", agent, value);
    }

    /// Chooses the model an agent starts with, or how hard it thinks.
    fn start_with(&mut self, agent: &str, name: &str, value: Option<String>) {
        let mut own = self.settings["agentLaunchChoices"][agent].clone();
        if !own.is_object() {
            own = json!({});
        }
        let place = if name == "model" {
            // Another one may know other ways to think.
            own["options"] = json!({});
            &mut own
        } else {
            &mut own["options"]
        };
        if !place.is_object() {
            *place = json!({});
        }
        place[name] = json!(value);
        if let (None, Some(place)) = (value, place.as_object_mut()) {
            place.shift_remove(name);
        }
        let empty = own["model"].is_null()
            && own["options"]
                .as_object()
                .is_none_or(|opts| opts.is_empty());
        self.set_of_agent("agentLaunchChoices", agent, (!empty).then_some(own));
    }

    fn model_choices(&self, kind: &str) -> Element {
        let theme = &self.theme;
        let own = &self.settings["agentLaunchChoices"][kind];
        let text = |it: &Value| {
            it.as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        };
        let saved_model = text(&own["model"]);
        let saved_effort = text(&own["options"]["effort"]);
        let now = (saved_model.clone(), saved_effort.clone());
        let agent = kind.to_owned();
        let change: Rc<ChangeModel> =
            Rc::new(move |desk, name, value| desk.start_with(&agent, name, value));
        let mut controls = self.model_choosers(kind, now, Offer::Usual, &change);
        let relisting = self.settings_view.agents.relisting.contains(kind);
        let refresh = if relisting {
            row([spinner(12.0)]).size(26.0, 26.0).justify(Align::Center)
        } else {
            let ag = kind.to_owned();
            symbol(
                theme,
                "arrow.clockwise",
                self.say("重新获取模型列表", "Refresh model list"),
                on(move |desk: &mut Self| desk.reload_models(&ag)),
            )
            .size(26.0, 26.0)
        };
        controls.push(refresh);
        if saved_model.is_some() || saved_effort.is_some() {
            let reset_agent = kind.to_owned();
            controls.push(button(
                theme,
                self.say("重置", "Reset"),
                Kind::Quiet,
                on(move |desk| {
                    desk.settings_view
                        .typed
                        .remove(&format!("custom_model:{reset_agent}"));
                    desk.set_of_agent("agentLaunchChoices", &reset_agent, None);
                }),
            ));
        }
        let top = row(controls).gap(8.0).wrap();
        // Custom model ID override field so custom third-party providers / unlisted models
        // (e.g. `GPT-6.3-Astra`) can always be pinned or cleared even if CLI probing fails.
        let key = format!("custom_model:{kind}");
        let typed = self.settings_view.typed.get(&key).cloned();
        let field_val = typed.unwrap_or_else(|| saved_model.clone().unwrap_or_default());
        let custom_hint = self.say(
            "自定义模型 ID（留空跟随上方选择）",
            "Custom model ID (leave empty to use selector above)",
        );
        let custom_field = boxed(
            theme,
            self.late_field(&key, &field_val, custom_hint)
                .name(format!("custom model {}", name(kind))),
        )
        .grow();
        let mut lines = vec![top, row([custom_field]).gap(8.0)];
        if self.known_models(kind).is_empty() {
            if let Some(err) = self.model_error(kind) {
                let note = if self.chinese {
                    format!("获取模型失败（仍可在上方手动填写模型 ID）：{err}")
                } else {
                    format!("Failed to list models (you can still enter a model ID above): {err}")
                };
                lines.push(words(note, 11.0, theme.muted_foreground).lines(2));
            }
        }
        column(lines).gap(6.0).grow()
    }

    /// Choosers for the model of an agent and for how hard it thinks, with what is chosen now.
    pub(in crate::desk) fn model_choosers(
        &self,
        kind: &str,
        (model, effort): (Option<String>, Option<String>),
        offer: Offer,
        change: &Rc<ChangeModel>,
    ) -> Vec<Element> {
        let theme = &self.theme;
        let once = offer != Offer::Usual;
        let models_slice = self
            .settings_view
            .agents
            .models
            .get(kind)
            .map(Vec::as_slice);
        let Some(models) = models_slice else {
            return if once {
                vec![spinner(14.0)]
            } else if let Some(ref pinned) = model {
                vec![words(pinned, 12.5, theme.foreground).mono()]
            } else {
                vec![spinner(14.0)]
            };
        };
        if once && models.is_empty() {
            return Vec::new();
        }
        let own = &self.settings["agentLaunchChoices"][kind];
        let usual = |it: &Value| it.as_str().filter(|_| once).map(ToOwned::to_owned);
        let usual_model = usual(&own["model"]);
        // What is usual for one model means nothing for another.
        let usual_effort = usual(&own["options"]["effort"]).filter(|_| model.is_none());
        let find = |id: &String| crate::backend::chat::models::find_model(models, id);
        let label = |id: &String| find(id).map_or(id.clone(), |it| written(&it["label"]));
        let free = if once {
            self.say("默认", "Default")
        } else {
            self.say("由它自己定", "Up to It")
        };
        // What is saved for each choice, its name, and what it is good for.
        type Choices = Vec<Option<(Option<String>, String, String)>>;
        let choices = |all: Choices, name: &'static str, now: Option<String>| {
            let change = Rc::clone(change);
            menu(move |_| {
                let mut items: Vec<Item> = Vec::new();
                for entry in &all {
                    match entry {
                        None => items.push(Item::Line),
                        Some((value, title, about)) => {
                            let (change, own) = (Rc::clone(&change), value.clone());
                            let choose = item(title, move |desk| change(desk, name, own.clone()));
                            items.push(choose.about(about).checked(*value == now).into());
                        }
                    }
                }
                items
            })
        };
        // The first choice is none, and says what that comes down to.
        let first = |usual: Option<String>| -> (Option<String>, String, String) {
            match usual {
                Some(usual) => (None, usual, free.into()),
                None => (None, free.into(), String::new()),
            }
        };
        let none = first(usual_model.as_ref().map(label));
        let shown = model.as_ref().map_or(none.1.clone(), label);
        let (primary, legacy) = crate::desk::chat::models::partition_models(kind, models);
        let mut all: Choices = vec![Some(none)];
        if !primary.is_empty() || !legacy.is_empty() {
            all.push(None);
        }
        let to_choice = |it: &Value| {
            let [id, label, about] = ["id", "label", "description"].map(|name| written(&it[name]));
            Some((Some(id), label, about))
        };
        all.extend(primary.iter().copied().map(to_choice));
        if !legacy.is_empty() {
            if !primary.is_empty() {
                all.push(None);
            }
            all.extend(legacy.iter().copied().map(to_choice));
        }
        // Preserve any saved unlisted/custom model ID so the menu always reflects the active pin.
        if let Some(ref pinned) = model {
            if find(pinned).is_none() {
                all.push(None);
                all.push(Some((
                    Some(pinned.clone()),
                    pinned.clone(),
                    self.say("自定义模型", "Custom model").into(),
                )));
            }
        }
        let title = format!("{} {}", self.say("模型", "Model"), name(kind));
        let mut shown = vec![words(shown, 12.5, theme.foreground).shrink()];
        if once {
            let sign = icon("cpu", 12.0, theme.muted_foreground);
            shown.insert(0, sign);
        }
        let mut parts = vec![chooser(
            theme,
            &title,
            shown,
            choices(all, "model", model.clone()),
        )];
        let known = match model.as_ref().or(usual_model.as_ref()) {
            Some(id) => find(id),
            None => models.iter().find(|it| it["isDefault"] == true),
        };
        let efforts = known.and_then(|it| it["efforts"].as_array());
        if let Some(efforts) = efforts.filter(|it| !it.is_empty()) {
            let mut sorted: Vec<String> = efforts.iter().map(|it| written(&it["value"])).collect();
            sorted.sort_by_key(|id| effort_rank(id));
            let label = |id: &String| effort_name(self, id);
            let valid_usual = usual_effort.filter(|u| sorted.iter().any(|s| s == u));
            let valid_effort = effort.filter(|e| sorted.iter().any(|s| s == e));
            let none = first(valid_usual.as_ref().map(label));
            let shown = valid_effort.as_ref().map_or(none.1.clone(), label);
            let mut all: Choices = vec![Some(none)];
            if !sorted.is_empty() {
                all.push(None);
            }
            all.extend(sorted.into_iter().map(|id| {
                let title = effort_name(self, &id);
                Some((Some(id), title, String::new()))
            }));
            let title = self.say("推理强度", "Effort");
            let mut shown = vec![words(shown, 12.5, theme.foreground).shrink()];
            if offer != Offer::Titled {
                shown.insert(0, words(title, 12.5, theme.muted_foreground));
            }
            let title = format!("{title} {}", name(kind));
            parts.push(chooser(
                theme,
                &title,
                shown,
                choices(all, "effort", valid_effort),
            ));
        }
        parts
    }

    /// Saves a text that belongs to no setting of the table.
    pub(super) fn finish_other_text(&mut self, key: &str, text: String) {
        let text = text.trim().to_owned();
        let some = (!text.is_empty()).then(|| json!(text));
        match key.split_once(':') {
            Some(("project", key)) => self.finish_project_text(key, &text),
            Some(("custom_model", agent)) => {
                self.start_with(agent, "model", (!text.is_empty()).then_some(text));
            }
            Some(("command", agent)) => {
                if some.is_some() && self.settings_view.agents.manual_add.as_deref() == Some(agent)
                {
                    self.settings_view.agents.manual_add = None;
                    self.settings_view.agents.open = Some(agent.to_owned());
                }
                self.set_of_agent("agentCmdOverrides", agent, some);
                self.load_all_agents();
                if self.has_models(agent) {
                    self.reload_models(agent);
                }
            }
            Some(("arguments", agent)) => self.set_of_agent("agentDefaultArgs", agent, some),
            Some(("variables", agent)) => match read_env_checked(&text) {
                Ok(parsed) => {
                    self.settings_view.agents.env_errors.remove(agent);
                    let env = (!parsed.is_empty()).then_some(Value::Object(parsed));
                    self.set_of_agent("agentDefaultEnv", agent, env);
                    if self.has_models(agent) {
                        self.reload_models(agent);
                    }
                }
                Err(reason) => {
                    self.settings_view
                        .agents
                        .env_errors
                        .insert(agent.to_owned(), reason);
                }
            },
            Some(("writer", part)) => {
                let key = format!("sourceControlAi.{part}");
                // No model means the usual one, but an empty text would be asked for.
                let none = if part.starts_with("selectedModel") {
                    Value::Null
                } else {
                    json!("")
                };
                let updates = changed(&self.settings, &key, some.unwrap_or(none));
                self.change_settings(updates);
            }
            _ => {}
        }
    }

    pub(super) fn permission_choice(&self, title: &str, agent: Option<&str>) -> Element {
        let general = written(&self.settings["agentPermissionDefault"]);
        let own = agent.map(|it| written(&self.settings["agentPermissionOverrides"][it]));
        let chosen = own.clone().unwrap_or(general);
        let as_all = self.say("和其他的一样", "Same as the Others");
        let known = WAYS.iter().find(|it| it.0 == chosen);
        let shown = known.map_or(as_all, |it| self.say(it.1 .0, it.1 .1));
        let shown = words(shown, 12.5, self.theme.foreground).shrink();
        let agent = agent.map(ToOwned::to_owned);
        let items = menu(move |desk| {
            let mut items: Vec<Item> = Vec::new();
            if let Some(own) = agent.clone() {
                let as_all = desk.say("和其他的一样", "Same as the Others");
                let choose = item(as_all, move |desk| {
                    desk.set_of_agent("agentPermissionOverrides", &own, None);
                });
                items.extend([choose.checked(chosen.is_empty()).into(), Item::Line]);
            }
            items.extend(WAYS.iter().map(|(id, title)| {
                let agent = agent.clone();
                let choose = item(desk.say(title.0, title.1), move |desk| match &agent {
                    Some(own) => {
                        desk.set_of_agent("agentPermissionOverrides", own, Some(json!(id)));
                    }
                    None => desk.change_settings(json!({ "agentPermissionDefault": id })),
                });
                choose.checked(*id == chosen).into()
            }));
            items
        });
        chooser(&self.theme, title, vec![shown], items)
    }

    pub(super) fn agent_parts(&self) -> Vec<Element> {
        let theme = &self.theme;
        let own = &self.settings_view.agents;

        // ---- Card 1: 新会话 (New Sessions) — 1:1 matching reference ----
        let first = self.settings["defaultTuiAgent"].as_str();
        let effective_default = first
            .filter(|s| *s != "blank")
            .map(ToOwned::to_owned)
            .or_else(|| self.default_agent());
        let mut default_shown: Vec<Element> = Vec::new();
        match first {
            Some("blank") => {
                default_shown.push(
                    words(self.say("不启动智能体", "No Agent"), 12.5, theme.foreground).shrink(),
                );
            }
            Some(kind) => {
                default_shown.push(sign(theme, kind, 15.0));
                default_shown.push(words(bind_agent_label(kind), 12.5, theme.foreground).shrink());
            }
            None => {
                if let Some(ref auto_id) = effective_default {
                    default_shown.push(sign(theme, auto_id, 15.0));
                    let lbl = if self.chinese {
                        format!("{}（自动）", bind_agent_label(auto_id))
                    } else {
                        format!("{} (Auto)", bind_agent_label(auto_id))
                    };
                    default_shown.push(words(lbl, 12.5, theme.foreground).shrink());
                } else {
                    default_shown.push(
                        words(self.say("自动选", "Automatic"), 12.5, theme.foreground).shrink(),
                    );
                }
            }
        }
        let default_menu = menu(|desk| {
            let first = desk.settings["defaultTuiAgent"].as_str();
            let one = |title: &str, value: Value, icon_id: Option<&str>| -> Item {
                let checked = if value.is_null() {
                    first.is_none()
                } else {
                    value.as_str() == first
                };
                let mut choose = item(title, move |desk| {
                    desk.change_settings(json!({ "defaultTuiAgent": value }));
                })
                .checked(checked);
                if let Some(id) = icon_id {
                    choose = choose.art(art(id));
                }
                choose.into()
            };
            let mut items = vec![
                one(desk.say("自动选", "Automatic"), Value::Null, None),
                one(desk.say("不启动智能体", "No Agent"), json!("blank"), None),
                Item::Line,
            ];
            items.extend(
                desk.installed
                    .iter()
                    .map(|it| one(&bind_agent_label(it), json!(it), Some(it))),
            );
            items
        });
        let default_title = self.say("默认智能体", "Default Agent");
        let default_picker = chooser(theme, default_title, default_shown, default_menu);

        let abort_mismatch_on = self.settings["abortTurnOnModelMismatch"] == true;
        let abort_mismatch_switch = switch(Switch {
            on: abort_mismatch_on,
            enabled: true,
            changed: Some(hears(|desk: &mut Self, on: bool| {
                desk.set_setting("abortTurnOnModelMismatch", json!(on));
            })),
        })
        .name("abort turn on model mismatch");

        let new_session_rows = vec![
            self.settings_row(
                default_title,
                self.say(
                    "新会话默认使用的智能体",
                    "Agent used by default for new sessions",
                ),
                vec![default_picker],
            ),
            self.settings_row(
                self.say("模型被替换时中断本轮", "Abort Turn on Model Substitution"),
                self.say(
                    "回答用的模型不是你选的就中断",
                    "Interrupt the turn if the model used differs from what you selected",
                ),
                vec![abort_mismatch_switch],
            ),
        ];
        let mut parts =
            vec![self.settings_part(self.say("新会话", "New Sessions"), new_session_rows)];

        // ---- Card 2: 智能体 N 个 — 5-column table matching reference 1:1 ----
        let mut roster: Vec<String> = CORE_AGENTS.iter().map(|s| (*s).to_owned()).collect();
        for id in &own.found {
            if !roster.contains(id) {
                roster.push(id.clone());
            }
        }
        if let Some(overrides) = self.settings["agentCmdOverrides"].as_object() {
            for (id, val) in overrides {
                if val.as_str().is_some_and(|s| !s.trim().is_empty()) && !roster.contains(id) {
                    roster.push(id.clone());
                }
            }
        }
        let sort_mode = self.settings["agentListSort"]
            .as_str()
            .unwrap_or("frequent");
        match sort_mode {
            "name" => {
                roster.sort_by_key(|id| bind_agent_label(id).to_lowercase());
            }
            "installed" => {
                roster.sort_by_key(|id| {
                    let det = own.found.iter().any(|f| f == id);
                    (!det, bind_agent_label(id).to_lowercase())
                });
            }
            _ => {
                // "frequent": installed core agents first in frequent order, then undetected.
                roster.sort_by_key(|id| {
                    let det = own.found.iter().any(|f| f == id);
                    let core_idx = CORE_AGENTS
                        .iter()
                        .position(|c| *c == id.as_str())
                        .unwrap_or(99);
                    (!det, core_idx)
                });
            }
        }

        let sort_label = match sort_mode {
            "name" => self.say("按名称 ↑↓", "Name ↑↓"),
            "installed" => self.say("已安装优先 ↑↓", "Installed ↑↓"),
            _ => self.say("常用优先 ↑↓", "Most Used ↑↓"),
        };
        let next_sort = match sort_mode {
            "frequent" => "name",
            "name" => "installed",
            _ => "frequent",
        };
        let table_header = row([
            row([
                row([words(sort_label, 11.5, theme.muted_foreground).medium()])
                    .name("agent sort order")
                    .height(24.0)
                    .pad_x(4.0)
                    .radius(5.0)
                    .hover(theme.accent)
                    .on_click(on(move |desk| {
                        desk.set_setting("agentListSort", json!(next_sort));
                    })),
            ])
            .grow(),
            words(
                self.say("我的额度", "My Quota"),
                11.5,
                theme.muted_foreground,
            )
            .medium()
            .width(132.0),
            words(self.say("使用情况", "Usage"), 11.5, theme.muted_foreground)
                .medium()
                .width(184.0),
            row([words(self.say("菜单", "Menu"), 11.5, theme.muted_foreground).medium()])
                .width(64.0)
                .justify(Align::Center),
            row([]).width(20.0),
        ])
        .gap(10.0)
        .height(34.0)
        .pad_x(14.0);

        let mut rows = vec![table_header];
        for kind in &roster {
            let is_default = effective_default.as_deref() == Some(kind.as_str());
            rows.push(self.agent_row(kind, is_default));
            if own.open.as_ref() == Some(kind) {
                rows.push(self.agent_details(kind));
            }
        }

        let header_refresh = if own.looking {
            row([
                spinner(12.0),
                words(
                    self.say("检测中…", "Detecting…"),
                    12.0,
                    theme.muted_foreground,
                ),
            ])
            .gap(6.0)
            .height(28.0)
            .pad_x(10.0)
            .radius(7.0)
            .border(theme.border)
        } else {
            row([
                icon("arrow.clockwise", 11.5, theme.foreground),
                words(self.say("重新检测", "Refresh"), 12.0, theme.foreground).medium(),
            ])
            .name("重新检测")
            .gap(5.0)
            .height(28.0)
            .pad_x(10.0)
            .radius(7.0)
            .background(theme.card)
            .border(theme.border)
            .hover(theme.accent)
            .on_click(on(Self::load_all_agents_again))
        };
        let list_title = if self.chinese {
            format!("智能体  {} 个", roster.len())
        } else {
            format!("Agents  {}", roster.len())
        };
        parts.push(self.settings_part_with_action(&list_title, Some(header_refresh), rows));

        // ---- Card 3: 更多智能体 (Remaining 30+ catalog agents & global defaults) ----
        let undetected: Vec<String> = everyone()
            .into_iter()
            .filter(|it| !roster.contains(it))
            .collect();
        let add_list = undetected.clone();
        let add_menu = menu(move |_desk| {
            add_list
                .iter()
                .map(|id| {
                    let target = id.clone();
                    let cmd = default_command(id);
                    let title = format!("{}  ({cmd})", name(id));
                    let act = item(title, move |desk| {
                        desk.finish_typing();
                        desk.settings_view.agents.manual_add = Some(target.clone());
                        desk.settings_view.agents.open = None;
                    });
                    act.art(art(id)).into()
                })
                .collect()
        });
        let add_btn = chooser(
            theme,
            self.say("手动添加智能体", "Add Agent Manually"),
            vec![
                icon("plus", 11.5, theme.foreground),
                words(
                    self.say("添加其他智能体…", "Add Other Agent…"),
                    12.5,
                    theme.foreground,
                ),
            ],
            add_menu,
        );
        let ways = self.say("默认权限", "Default Permissions");
        let surface_title = self.say("默认打开方式", "Default Surface");
        let surface_val = written(&self.settings["agentDefaultSurface"]);
        let surface_choice = self.choice(
            surface_title,
            vec![
                ("chat", self.say("聊天", "Chat")),
                ("terminal", self.say("终端", "Terminal")),
            ],
            &surface_val,
            |desk, chosen| desk.set_setting("agentDefaultSurface", json!(chosen)),
        );
        let mut extra_rows = vec![
            self.settings_row(
                ways,
                self.say(
                    "新智能体的默认授权级别，点上方每行右侧 > 可单独覆盖",
                    "Default permission level for agents; click > on any row above to override",
                ),
                vec![self.permission_choice(ways, None)],
            ),
            self.settings_row(
                surface_title,
                self.say(
                    "新打开的智能体默认使用聊天界面还是终端",
                    "Open new agents as a chat or in a terminal by default",
                ),
                vec![surface_choice],
            ),
            self.settings_row(
                self.say("更多智能体或自定义路径", "More Agents & Custom Paths"),
                self.say(
                    "可从列表添加其余智能体并指定本地可执行文件路径",
                    "Add any other supported agent and point it to a custom executable",
                ),
                vec![add_btn],
            ),
        ];

        if let Some(kind) = own.manual_add.clone().filter(|k| !roster.contains(k)) {
            let cmd = default_command(&kind);
            let hdr_text = if self.chinese {
                format!("手动配置 {}（默认命令：{cmd}）", name(&kind))
            } else {
                format!(
                    "Configure {} manually (default command: {cmd})",
                    name(&kind)
                )
            };
            let close_btn = symbol(
                theme,
                "xmark",
                self.say("关闭", "Close"),
                on(|desk| {
                    desk.finish_typing();
                    desk.settings_view.agents.manual_add = None;
                }),
            )
            .size(22.0, 22.0);
            extra_rows.push(
                row([
                    sign(theme, &kind, 16.0),
                    words(hdr_text, 12.5, theme.foreground).medium().grow(),
                    close_btn,
                ])
                .gap(8.0)
                .pad(10.0, 14.0, 4.0, 14.0),
            );
            extra_rows.push(self.agent_details(&kind));
        }
        parts.push(self.settings_part(self.say("更多设置", "More Options"), extra_rows));
        parts
    }

    fn quota_source_chooser(&self, kind: &str) -> Element {
        let theme = &self.theme;
        if !crate::backend::model_providers::BINDABLE_AGENTS.contains(&kind) {
            return row([
                icon("person", 12.0, theme.muted_foreground),
                words(
                    self.say("个人账号", "Personal"),
                    12.0,
                    theme.muted_foreground,
                )
                .lines(1)
                .shrink(),
            ])
            .gap(6.0)
            .height(28.0)
            .pad_x(8.0)
            .width(132.0);
        }
        let bound_name = self.settings_view.models.bound_provider_name(kind);
        let (sym, label, is_custom) = match bound_name {
            Some(pname) => ("square.stack.3d.up", pname.to_owned(), true),
            None => ("person", self.say("个人账号", "Personal").to_owned(), false),
        };
        let ag = kind.to_owned();
        let items = menu(move |desk| {
            let current_pid = desk.settings_view.models.bindings.get(&ag).cloned();
            let mut out: Vec<Item> = Vec::new();
            let ag0 = ag.clone();
            out.push(
                item(desk.say("个人账号", "Personal Account"), move |desk| {
                    desk.bind_agent_to_provider(&ag0, None)
                })
                .checked(current_pid.is_none())
                .into(),
            );
            let providers = desk.settings_view.models.providers.clone();
            if !providers.is_empty() {
                out.push(Item::Line);
                for p in providers {
                    let pid = p["id"].as_str().unwrap_or_default().to_owned();
                    let pname = p["name"].as_str().unwrap_or_default().to_owned();
                    let proto = if p["protocol"] == "anthropic" {
                        desk.say("Anthropic 原生", "Anthropic")
                    } else {
                        desk.say("OpenAI 兼容", "OpenAI")
                    };
                    let checked = current_pid.as_deref() == Some(pid.as_str());
                    let ag_p = ag.clone();
                    let pid_c = pid.clone();
                    out.push(
                        item(pname, move |desk| {
                            desk.bind_agent_to_provider(&ag_p, Some(&pid_c));
                        })
                        .about(proto)
                        .checked(checked)
                        .into(),
                    );
                }
            }
            out.push(Item::Line);
            out.push(
                item(
                    desk.say("前往「模型」管理接口…", "Manage Model Providers…"),
                    |desk| desk.open_settings(Page::Models),
                )
                .into(),
            );
            out
        });
        let fg = if is_custom {
            theme.info
        } else {
            theme.foreground
        };
        chooser(
            theme,
            &format!("quota source {kind}"),
            vec![
                icon(sym, 12.0, fg),
                words(label, 12.0, fg).lines(1).shrink(),
            ],
            items,
        )
        .width(132.0)
    }

    fn usage_meter_cell(&self, kind: &str) -> Element {
        let theme = &self.theme;
        if let Some(pname) = self.settings_view.models.bound_provider_name(kind) {
            return words(
                if self.chinese {
                    format!("接入：{pname}")
                } else {
                    format!("Via {pname}")
                },
                11.5,
                theme.info,
            )
            .lines(1)
            .width(184.0);
        }
        let supports_limits = matches!(kind, "claude" | "codex" | "antigravity");
        if !supports_limits {
            return words(
                self.say("暂无读数", "No readings"),
                11.5,
                theme.muted_foreground,
            )
            .width(184.0);
        }
        let entry = &self.settings_view.usage.limits[kind];
        let shows_left = self.status_bar.shows_left();
        let now_ms = now();
        let meter_row = |tag: &str, win: &Value| -> Element {
            let used = win["usedPercent"].as_f64().unwrap_or(0.0).clamp(0.0, 100.0);
            let shown_pct = if shows_left {
                (100.0 - used).clamp(0.0, 100.0)
            } else {
                used
            };
            let fill = (shown_pct / 100.0).clamp(0.0, 1.0);
            let bar_color = if used >= 90.0 {
                theme.destructive
            } else if used >= 75.0 {
                theme.warning
            } else {
                theme.muted_foreground
            };
            let bar = if shown_pct <= 0.0 {
                row([])
                    .width(60.0)
                    .height(5.0)
                    .radius(2.5)
                    .background(theme.muted)
            } else {
                let f = fill.max(0.04);
                row([
                    row([])
                        .height(5.0)
                        .radius(2.5)
                        .background(bar_color)
                        .share(f),
                    row([]).height(5.0).share((1.0 - f).max(0.001)),
                ])
                .width(60.0)
                .height(5.0)
                .radius(2.5)
                .background(theme.muted)
            };
            let reset_txt = win["resetsAt"]
                .as_u64()
                .filter(|at| *at > now_ms)
                .map(|at| time_left(false, now_ms, at))
                .unwrap_or_else(|| "–".into());
            row([
                words(tag, 11.0, theme.muted_foreground)
                    .lines(1)
                    .width(24.0),
                bar,
                words(format!("{shown_pct:.0}%"), 11.0, theme.foreground)
                    .medium()
                    .width(30.0),
                words(reset_txt, 10.5, theme.muted_foreground)
                    .mono()
                    .lines(1)
                    .width(48.0),
            ])
            .gap(6.0)
        };
        let mut lines = Vec::new();
        if kind == "antigravity" {
            if let Some(buckets) = entry["buckets"].as_array().filter(|b| !b.is_empty()) {
                for bucket in buckets.iter().take(2) {
                    if bucket["usedPercent"].as_f64().is_some() {
                        let tag = match bucket["window"].as_str().unwrap_or("") {
                            "5h" | "session" => "5h",
                            "7d" | "weekly" => "7d",
                            _ => bucket["group"].as_str().unwrap_or("pool"),
                        };
                        lines.push(meter_row(tag, bucket));
                    }
                }
            }
        }
        if lines.is_empty() {
            if entry["session"]["usedPercent"].as_f64().is_some() {
                lines.push(meter_row("5h", &entry["session"]));
            }
            if entry["weekly"]["usedPercent"].as_f64().is_some() {
                lines.push(meter_row("7d", &entry["weekly"]));
            }
        }
        if lines.is_empty() {
            return words(
                self.say("读不到", "Unavailable"),
                11.5,
                theme.muted_foreground,
            )
            .width(184.0);
        }
        column(lines).gap(3.0).width(184.0)
    }

    fn agent_row(&self, kind: &str, is_default: bool) -> Element {
        let theme = &self.theme;
        let title = bind_agent_label(kind);
        let detected = self.settings_view.agents.found.iter().any(|it| it == kind);
        let diag = self.settings_view.agents.diagnostics.get(kind);
        let override_missing = diag.is_some_and(|d| d["overrideMissing"] == true);
        let using_fallback = diag.is_some_and(|d| d["fallback"] == true);

        let off = self.settings["disabledTuiAgents"].as_array();
        let is_on = !off.is_some_and(|it| it.iter().any(|it| it == kind));
        let toggled = kind.to_owned();
        let menu_switch = switch(Switch {
            on: is_on,
            enabled: true,
            changed: Some(hears(move |desk: &mut Self, on: bool| {
                let off = desk.settings["disabledTuiAgents"].as_array();
                let mut off: Vec<String> = off.into_iter().flatten().map(written).collect();
                off.retain(|it| *it != toggled);
                if !on {
                    off.push(toggled.clone());
                }
                desk.change_settings(json!({ "disabledTuiAgents": off }));
            })),
        })
        .name(format!("use {title}"));

        // Subtitle: `v2.1.358 · Bypass` / `v1.6.6 · 已登录` / `v1.19.6` / path fallback.
        let version = self
            .settings_view
            .agents
            .versions
            .get(kind)
            .cloned()
            .unwrap_or_default();
        let effective_perm = {
            let own_p = written(&self.settings["agentPermissionOverrides"][kind]);
            if own_p.is_empty() {
                written(&self.settings["agentPermissionDefault"])
            } else {
                own_p
            }
        };
        let mut sub_parts: Vec<String> = Vec::new();
        if !version.is_empty() {
            sub_parts.push(version);
        }
        if detected {
            if kind == "antigravity" && self.settings_view.usage.limits["antigravity"].is_object() {
                sub_parts.push(self.say("已登录", "Signed in").to_owned());
            } else if matches!(kind, "claude" | "codex") {
                if let Some(tag) = subtitle_permission_tag(&effective_perm) {
                    sub_parts.push(tag.to_owned());
                }
            }
            if sub_parts.is_empty() {
                if let Some(path) = self.settings_view.agents.paths.get(kind) {
                    sub_parts.push(shorten_path(path, &self.backend.home));
                }
            }
        }
        let subtitle = sub_parts.join(" · ");
        let subtitle = if subtitle.is_empty() && !detected {
            missing_agent_description(kind)
                .unwrap_or_default()
                .to_owned()
        } else {
            subtitle
        };

        let mut title_line = vec![words(&title, 13.5, theme.foreground).semibold()];
        if is_default && detected {
            title_line.push(
                row([words(self.say("默认", "Default"), 10.5, theme.muted_foreground).medium()])
                    .height(19.0)
                    .pad_x(6.0)
                    .radius(5.0)
                    .background(theme.muted)
                    .border(theme.border),
            );
        }
        if !detected {
            title_line.push(
                row([words(
                    self.say("未找到", "Not found"),
                    10.5,
                    theme.muted_foreground,
                )
                .medium()])
                .height(19.0)
                .pad_x(6.0)
                .radius(5.0)
                .background(theme.muted)
                .border(theme.border),
            );
        } else if using_fallback {
            title_line.push(
                row([words(self.say("路径已回退", "Fallback"), 10.5, theme.warning).medium()])
                    .height(19.0)
                    .pad_x(6.0)
                    .radius(5.0)
                    .background(theme.warning.alpha(0.14))
                    .border(theme.warning.alpha(0.4)),
            );
        } else if override_missing {
            title_line.push(
                row([words(self.say("路径无效", "Invalid"), 10.5, theme.destructive).medium()])
                    .height(19.0)
                    .pad_x(6.0)
                    .radius(5.0)
                    .background(theme.destructive.alpha(0.12))
                    .border(theme.destructive.alpha(0.4)),
            );
        }

        let icon_box = row([sign(theme, kind, 18.0)])
            .size(34.0, 34.0)
            .justify(Align::Center)
            .radius(8.0)
            .background(theme.background)
            .border(theme.border);

        let name_col = if subtitle.is_empty() {
            column([row(title_line).gap(6.0)]).grow()
        } else {
            column([
                row(title_line).gap(6.0),
                words(
                    subtitle,
                    11.5,
                    if using_fallback {
                        theme.warning
                    } else {
                        theme.muted_foreground
                    },
                )
                .mono()
                .lines(1),
            ])
            .gap(2.0)
            .grow()
        };

        let is_open = self.settings_view.agents.open.as_deref() == Some(kind);
        let chevron = if is_open {
            "chevron.down"
        } else {
            "chevron.right"
        };
        let own = kind.to_owned();
        let unfold = on(move |desk: &mut Self| {
            desk.finish_typing();
            let open = &mut desk.settings_view.agents.open;
            *open = (open.as_ref() != Some(&own)).then(|| own.clone());
            if open.is_some() && desk.has_models(&own) {
                desk.load_models(&own);
            }
        });

        let left_cell = row([icon_box, name_col])
            .name(format!("agent settings {}", name(kind)))
            .gap(10.0)
            .on_click(unfold.clone())
            .grow();

        let (quota_cell, usage_cell, menu_cell) = if detected {
            (
                self.quota_source_chooser(kind),
                self.usage_meter_cell(kind),
                row([menu_switch]).width(64.0).justify(Align::Center),
            )
        } else {
            let install_agent = kind.to_owned();
            let install_command = install_command_for(kind).map(str::to_owned);
            let install_btn =
                row([words(self.say("安装", "Install"), 12.0, theme.primary_foreground).medium()])
                    .name(format!("install {title}"))
                    .height(26.0)
                    .pad_x(12.0)
                    .radius(6.0)
                    .background(theme.info)
                    .hover(theme.info.alpha(0.85))
                    .on_click(on(move |desk| {
                        desk.finish_typing();
                        if let Some(command) = install_command.as_deref() {
                            gugugaga_kit::clipboard::write(command);
                            let message = desk.say(
                        "安装命令已复制，请在终端运行后重新检测",
                        "Install command copied. Run it in a terminal, then refresh detection",
                    );
                            desk.tell(message.into(), None);
                        }
                        desk.settings_view.agents.open = Some(install_agent.clone());
                    }));
            (
                row([]).width(132.0),
                row([]).width(184.0),
                row([install_btn]).width(64.0).justify(Align::Center),
            )
        };

        let chevron_btn = row([icon(chevron, 11.0, theme.muted_foreground)])
            .size(20.0, 28.0)
            .justify(Align::Center)
            .radius(5.0)
            .hover(theme.accent)
            .on_click(unfold);

        row([left_cell, quota_cell, usage_cell, menu_cell, chevron_btn])
            .gap(10.0)
            .pad(10.0, 14.0, 10.0, 14.0)
    }

    fn agent_details(&self, kind: &str) -> Element {
        let theme = &self.theme;
        let detected = self.settings_view.agents.found.iter().any(|it| it == kind);
        let title = self.say("权限模式", "Permission Mode");
        let ways = self.permission_choice(title, Some(kind));
        let line_of = |title: &str, about: &str, control: Element| {
            row([
                column([
                    words(title, 12.5, theme.foreground),
                    words(about, 11.5, theme.muted_foreground).lines(2),
                ])
                .gap(2.0)
                .width(215.0),
                control,
            ])
            .gap(12.0)
        };
        let text = |what: &str, title: &'static str, shown: String, hint: &str| {
            let key = format!("{what}:{kind}");
            let typed_text = self.settings_view.typed.get(&key).cloned();
            let shown = typed_text.unwrap_or(shown);
            let field = self.late_field(&key, &shown, hint);
            boxed(theme, field.name(format!("{title} {}", name(kind)))).grow()
        };
        let settings = &self.settings;
        let title_of = [
            self.say("命令", "Command"),
            self.say("参数", "Arguments"),
            self.say("环境变量", "Variables"),
        ];
        let command = written(&settings["agentCmdOverrides"][kind]);
        let arguments = written(&settings["agentDefaultArgs"][kind]);
        let variables = write_env(&settings["agentDefaultEnv"][kind]);
        let default_cmd = default_command(kind);
        let detected_path = self.settings_view.agents.paths.get(kind).cloned();
        let diag = self.settings_view.agents.diagnostics.get(kind);
        let override_missing = diag.is_some_and(|d| d["overrideMissing"] == true);
        let using_fallback = diag.is_some_and(|d| d["fallback"] == true);
        let is_desktop_app = diag.is_some_and(|d| d["source"] == "desktop-app");
        let browse_agent = kind.to_owned();
        let browse_btn = button(
            theme,
            self.say("选择程序…", "Browse…"),
            Kind::Secondary,
            on(move |desk| desk.pick_agent_program(&browse_agent)),
        );
        let mut cmd_row_items = vec![
            text("command", title_of[0], command.clone(), &default_cmd),
            browse_btn,
        ];
        if !command.is_empty() && !using_fallback {
            let reset_agent = kind.to_owned();
            cmd_row_items.push(button(
                theme,
                self.say("重置", "Reset"),
                Kind::Quiet,
                on(move |desk| {
                    desk.settings_view
                        .typed
                        .remove(&format!("command:{reset_agent}"));
                    desk.set_of_agent("agentCmdOverrides", &reset_agent, None);
                    desk.load_all_agents();
                    if desk.has_models(&reset_agent) {
                        desk.reload_models(&reset_agent);
                    }
                }),
            ));
        }
        let cmd_status = if using_fallback {
            let fallback_short = detected_path
                .as_deref()
                .map(|p| shorten_path(p, &self.backend.home))
                .unwrap_or_default();
            let msg = if self.chinese {
                format!("自定义路径在本机不存在，已自动回退至：{fallback_short}")
            } else {
                format!(
                    "Custom path not found on this machine; using auto-detected: {fallback_short}"
                )
            };
            let clear_agent = kind.to_owned();
            row([
                words(msg, 11.0, theme.warning).lines(2).grow(),
                button(
                    theme,
                    self.say("清除无效路径", "Clear Stale Path"),
                    Kind::Secondary,
                    on(move |desk| {
                        desk.settings_view
                            .typed
                            .remove(&format!("command:{clear_agent}"));
                        desk.set_of_agent("agentCmdOverrides", &clear_agent, None);
                        desk.load_all_agents();
                        if desk.has_models(&clear_agent) {
                            desk.reload_models(&clear_agent);
                        }
                    }),
                ),
            ])
            .gap(8.0)
        } else {
            match detected_path {
                Some(path) => {
                    let short = shorten_path(&path, &self.backend.home);
                    let msg = if is_desktop_app {
                        if self.chinese {
                            format!("已识别（桌面应用内置）：{short}")
                        } else {
                            format!("Detected (Desktop App): {short}")
                        }
                    } else if self.chinese {
                        format!("已识别：{short}")
                    } else {
                        format!("Detected: {short}")
                    };
                    words(msg, 11.0, theme.muted_foreground).mono().lines(2)
                }
                None => {
                    let msg = if override_missing {
                        if self.chinese {
                            format!(
                                "自定义路径无效且未自动检测到 {default_cmd}，请修改路径或点「选择程序…」"
                            )
                        } else {
                            format!(
                                "Custom path not found and {default_cmd} was not auto-detected. Update the path or click Browse…"
                            )
                        }
                    } else if self.chinese {
                        format!(
                            "未找到可执行程序（默认命令 {default_cmd}），请填写完整路径或点「选择程序…」"
                        )
                    } else {
                        format!(
                            "Executable not found (default: {default_cmd}). Enter its full path or click Browse…"
                        )
                    };
                    words(msg, 11.0, theme.destructive).lines(2)
                }
            }
        };
        let cmd_control = column([row(cmd_row_items).gap(6.0), cmd_status])
            .gap(5.0)
            .grow();

        let mut args_row_items = vec![text(
            "arguments",
            title_of[1],
            arguments.clone(),
            "--model opus",
        )];
        if !arguments.is_empty() {
            let reset_agent = kind.to_owned();
            args_row_items.push(button(
                theme,
                self.say("重置", "Reset"),
                Kind::Quiet,
                on(move |desk| {
                    desk.settings_view
                        .typed
                        .remove(&format!("arguments:{reset_agent}"));
                    desk.set_of_agent("agentDefaultArgs", &reset_agent, None);
                }),
            ));
        }

        let mut env_row_items = vec![text(
            "variables",
            title_of[2],
            variables.clone(),
            "NAME=value",
        )];
        if !variables.is_empty() {
            let reset_agent = kind.to_owned();
            env_row_items.push(button(
                theme,
                self.say("重置", "Reset"),
                Kind::Quiet,
                on(move |desk| {
                    desk.settings_view
                        .typed
                        .remove(&format!("variables:{reset_agent}"));
                    desk.settings_view.agents.env_errors.remove(&reset_agent);
                    desk.set_of_agent("agentDefaultEnv", &reset_agent, None);
                    if desk.has_models(&reset_agent) {
                        desk.reload_models(&reset_agent);
                    }
                }),
            ));
        }
        let env_control = if self.settings_view.agents.env_errors.contains_key(kind) {
            column([
                row(env_row_items).gap(6.0),
                words(
                    self.say(
                        "请闭合引号后再保存环境变量",
                        "Close the quote to save environment variables",
                    ),
                    11.0,
                    theme.destructive,
                ),
            ])
            .gap(4.0)
            .grow()
        } else {
            row(env_row_items).gap(6.0).grow()
        };

        let mut rows_out: Vec<Element> = Vec::new();
        if !detected {
            if let Some(cmd_line) = install_command_for(kind) {
                let cmd_copy = cmd_line.to_owned();
                let copy_btn = button(
                    theme,
                    self.say("复制安装命令", "Copy Command"),
                    Kind::Secondary,
                    on(move |desk| {
                        gugugaga_kit::clipboard::write(&cmd_copy);
                        let msg = desk.say(
                            "已复制安装命令，请在终端运行后点「重新检测」",
                            "Install command copied; run it in a terminal then click Refresh",
                        );
                        desk.tell(msg.into(), None);
                    }),
                );
                rows_out.push(line_of(
                    self.say("安装命令", "Install CLI"),
                    self.say(
                        "安装完成后点上方「重新检测」，或直接在下方选择已有程序",
                        "Click Refresh above after installing, or browse for an existing binary below",
                    ),
                    row([
                        words(cmd_line, 11.5, theme.foreground)
                            .mono()
                            .pad(6.0, 10.0, 6.0, 10.0)
                            .radius(6.0)
                            .background(theme.muted)
                            .grow(),
                        copy_btn,
                    ])
                    .gap(8.0)
                    .grow(),
                ));
            }
        }
        if self.chatting.contains(kind) {
            let prefers_chat = self.prefers_chat(kind);
            let seg = |is_chat: bool, label: &str| {
                let active = prefers_chat == is_chat;
                let ag = kind.to_owned();
                let fg = if active {
                    theme.foreground
                } else {
                    theme.muted_foreground
                };
                row([words(label, 12.0, fg).medium()])
                    .name(format!("{} surface {}", name(kind), label))
                    .height(24.0)
                    .pad_x(10.0)
                    .radius(5.0)
                    .background(if active {
                        theme.card
                    } else {
                        theme.muted.alpha(0.0)
                    })
                    .on_click(on(move |desk| desk.set_agent_opens_as(&ag, is_chat)))
            };
            let surface_ctrl = row([
                seg(true, self.say("聊天", "Chat")),
                seg(false, self.say("终端", "CLI")),
            ])
            .gap(2.0)
            .pad(2.0, 2.0, 2.0, 2.0)
            .radius(7.0)
            .background(theme.muted)
            .border(theme.border);
            rows_out.push(line_of(
                self.say("打开方式", "Open As"),
                self.say(
                    "控制此智能体默认在聊天界面还是终端中打开",
                    "Whether this agent opens as a chat or in a terminal by default",
                ),
                row([surface_ctrl]).grow(),
            ));
        }
        if self.has_models(kind) {
            rows_out.push(line_of(
                self.say("模型", "Model"),
                self.say("新开的聊天和终端都用它", "For new chats and terminals"),
                self.model_choices(kind),
            ));
        }
        rows_out.push(line_of(title, "", ways));
        rows_out.push(line_of(
            title_of[0],
            self.say(
                "程序不在 PATH 里，或要指定路径时",
                "When it is not in PATH, or to pick a custom binary",
            ),
            cmd_control,
        ));
        rows_out.push(line_of(
            title_of[1],
            self.say(
                "在终端里启动时带上；聊天有自己的选项",
                "Given when it starts in a terminal. Chats have options of their own",
            ),
            row(args_row_items).gap(6.0).grow(),
        ));
        rows_out.push(line_of(
            title_of[2],
            self.say("用空格隔开", "Separated by spaces"),
            env_control,
        ));
        // For Codex, surface the active `config.toml` custom provider summary + 1-click open.
        if kind == "codex" {
            let cfg = &self.settings_view.agents.codex_config;
            let cfg_path = cfg["configPath"].as_str().unwrap_or_default().to_owned();
            if !cfg_path.is_empty() {
                let exists = cfg["exists"] == true;
                let provider = cfg["provider"].as_str().unwrap_or_default();
                let base_url = cfg["baseUrl"].as_str().unwrap_or_default();
                let cfg_model = cfg["model"].as_str().unwrap_or_default();
                let short_cfg = shorten_path(&cfg_path, &self.backend.home);
                let summary = if !exists {
                    if self.chinese {
                        format!("未创建配置文件（{short_cfg}）")
                    } else {
                        format!("Config file not created yet ({short_cfg})")
                    }
                } else if !provider.is_empty() {
                    let mut s = provider.to_owned();
                    if !base_url.is_empty() {
                        s.push_str(&format!(" · {base_url}"));
                    }
                    if !cfg_model.is_empty() {
                        s.push_str(&format!(" · {cfg_model}"));
                    }
                    s
                } else if !cfg_model.is_empty() {
                    format!("{short_cfg} · {cfg_model}")
                } else {
                    short_cfg
                };
                let open_path = cfg_path.clone();
                let open_btn = button(
                    theme,
                    self.say("打开 config.toml", "Open config.toml"),
                    Kind::Secondary,
                    on(move |desk| {
                        desk.client
                            .tell("shell:openPath", json!({ "path": open_path }));
                    }),
                );
                let mut cfg_items = vec![words(summary, 11.5, theme.muted_foreground)
                    .mono()
                    .lines(2)
                    .grow()];
                if exists {
                    cfg_items.push(open_btn);
                }
                rows_out.push(line_of(
                    self.say("Codex 配置", "Codex Config"),
                    self.say(
                        "自定义服务商与模型列表来自此文件",
                        "Custom providers and model catalog are read here",
                    ),
                    row(cfg_items).gap(8.0).grow(),
                ));
            }
        }
        column(rows_out)
            .gap(10.0)
            .pad(10.0, 14.0, 14.0, 56.0)
            .background(theme.muted.alpha(0.28))
    }

    // ---- who writes commit messages ----

    /// The agent that writes commit messages and the like, if the user chose one for that.
    pub(super) fn writer_parts(&self) -> Vec<Element> {
        let theme = &self.theme;
        let own = &self.settings["sourceControlAi"];
        let chosen = own["agentId"].as_str().map(ToOwned::to_owned);
        let usual = self.say("默认 Agent", "Default Agent");
        let custom = self.say("自己的命令", "A Command of Your Own");
        let shown = match chosen.as_deref() {
            None => usual.to_owned(),
            Some("custom") => custom.to_owned(),
            Some(kind) => name(kind),
        };
        let current = chosen.clone();
        let items = menu(move |desk| {
            let one = |title: &str, id: Option<String>| {
                let checked = id == current;
                let choose = item(title, move |desk| {
                    let updates = changed(&desk.settings, "sourceControlAi.agentId", json!(id));
                    desk.change_settings(updates);
                });
                choose.checked(checked)
            };
            let mut items: Vec<Item> = vec![one(usual, None).into(), Item::Line];
            let found = desk.settings_view.agents.found.iter();
            let found = found.filter(|it| WRITERS.contains(&it.as_str()));
            items.extend(found.map(|it| {
                let one = one(&name(it), Some(it.clone()));
                one.art(art(it)).into()
            }));
            items.extend([Item::Line, one(custom, Some("custom".into())).into()]);
            items
        });
        let title = self.say("由谁来写", "Written By");
        let shown = words(shown, 12.5, theme.foreground).shrink();
        let who = chooser(theme, title, vec![shown], items);
        let about = self.say(
            "提交说明、PR 标题和说明、分支名",
            "Commit messages, titles and texts of pull requests, branch names",
        );
        let mut rows = vec![self.settings_row(title, about, vec![who])];
        let text = |part: &str, name: &str, shown: String, hint: &str| {
            let key = format!("writer:{part}");
            let typed_text = self.settings_view.typed.get(&key).cloned();
            let shown = typed_text.unwrap_or(shown);
            boxed(
                theme,
                self.late_field(&key, &shown, hint).name(name.to_owned()),
            )
            .width(300.0)
        };
        if chosen.as_deref() == Some("custom") {
            let title = self.say("命令", "Command");
            let about = self.say(
                "{prompt} 会换成要写什么；没有它就从标准输入给",
                "{prompt} stands for what to write. Without it that comes on standard input",
            );
            let shown = written(&own["customAgentCommand"]);
            let field = text("customAgentCommand", title, shown, "my-writer {prompt}");
            rows.push(self.settings_row(title, about, vec![field]));
        } else {
            let agent = chosen.or_else(|| self.default_agent()).unwrap_or_default();
            let title = self.say("模型", "Model");
            let shown = written(&own["selectedModelByAgent"][&agent]);
            let hint = self.say("留空就用便宜快速的那个", "Empty means a fast and cheap one");
            let field = text(
                &format!("selectedModelByAgent.{agent}"),
                title,
                shown.clone(),
                hint,
            );
            let mut controls = Vec::new();
            let known = self.known_models(&agent);
            if !known.is_empty() {
                let agent_for_menu = agent.clone();
                let current_val = shown.clone();
                let models_owned = known.to_vec();
                let pick_label = if current_val.is_empty() {
                    self.say("选模型", "Pick model").to_owned()
                } else {
                    models_owned
                        .iter()
                        .find(|m| m["id"] == current_val.as_str())
                        .and_then(|m| m["label"].as_str())
                        .unwrap_or(&current_val)
                        .to_owned()
                };
                let picker_menu = menu(move |desk| {
                    let ag = agent_for_menu.clone();
                    let cur = current_val.clone();
                    let mut items: Vec<Item> = vec![item(
                        desk.say("默认（快速便宜）", "Default (fast & cheap)"),
                        {
                            let ag = ag.clone();
                            move |desk| {
                                desk.settings_view
                                    .typed
                                    .remove(&format!("writer:selectedModelByAgent.{ag}"));
                                let updates = changed(
                                    &desk.settings,
                                    &format!("sourceControlAi.selectedModelByAgent.{ag}"),
                                    Value::Null,
                                );
                                desk.change_settings(updates);
                            }
                        },
                    )
                    .checked(cur.is_empty())
                    .into()];
                    items.push(Item::Line);
                    for m in &models_owned {
                        let id = written(&m["id"]);
                        let label = written(&m["label"]);
                        let ag = ag.clone();
                        let picked = id.clone();
                        items.push(
                            item(label, move |desk| {
                                desk.settings_view
                                    .typed
                                    .remove(&format!("writer:selectedModelByAgent.{ag}"));
                                let updates = changed(
                                    &desk.settings,
                                    &format!("sourceControlAi.selectedModelByAgent.{ag}"),
                                    json!(picked),
                                );
                                desk.change_settings(updates);
                            })
                            .checked(cur == id)
                            .into(),
                        );
                    }
                    items
                });
                controls.push(chooser(
                    theme,
                    title,
                    vec![words(pick_label, 12.5, theme.foreground).shrink()],
                    picker_menu,
                ));
            }
            controls.push(field);
            rows.push(self.settings_row(title, "", controls));
        }
        for (part, zh, en) in [
            (
                "commitMessage",
                "对提交说明的要求",
                "Wishes for Commit Messages",
            ),
            (
                "pullRequest",
                "对 PR 说明的要求",
                "Wishes for Pull Requests",
            ),
        ] {
            let title = self.say(zh, en);
            let shown = written(&own["instructionsByOperation"][part]);
            let hint = self.say("例如：用中文，一句话", "Such as: one short sentence");
            let field = text(
                &format!("instructionsByOperation.{part}"),
                title,
                shown,
                hint,
            );
            rows.push(self.settings_row(title, "", vec![field]));
        }
        vec![self.settings_part(self.say("AI 代写", "Written by AI"), rows)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_variables() {
        let env = read_env("A=1  B=\"two words\" C='x y' nothing =x D=");
        assert_eq!(
            Value::Object(env.clone()),
            json!({ "A": "1", "B": "two words", "C": "x y", "D": "" })
        );
        assert_eq!(
            write_env(&Value::Object(env)),
            "A=1 B=\"two words\" C=\"x y\" D="
        );
        assert_eq!(read_env_checked("A=\"unclosed"), Err("unclosed-quote"));
        assert!(effort_rank("low") < effort_rank("medium"));
        assert!(effort_rank("medium") < effort_rank("high"));
        assert!(effort_rank("high") < effort_rank("xhigh"));
        assert!(effort_rank("xhigh") < effort_rank("max"));
    }

    #[test]
    fn writers_are_agents() {
        let all = everyone();
        assert!(WRITERS.iter().all(|it| all.iter().any(|own| own == it)));
    }

    #[test]
    fn acp_agents_support_dynamic_model_discovery() {
        for id in [
            "antigravity",
            "opencode",
            "kimi",
            "cursor",
            "copilot",
            "mimo-code",
            "qwen-code",
        ] {
            assert!(
                crate::backend::chat::acp::command_of(id).is_some(),
                "{id} should be discoverable"
            );
        }
    }
}
