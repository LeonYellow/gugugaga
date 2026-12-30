//! The page of agents: which one starts by itself, what they may do, and how each is started. Also
//! who writes commit messages.

use gugugaga_kit::element::*;
use gugugaga_kit::menu::Item;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::{changed, table::Said, written};
use crate::desk::agents::{art, name, sign};
use crate::desk::chat::effort_name;
use crate::desk::parts::*;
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

/// Popular chat agents surfaced first in "Add Agent Manually…" and quick-add pills.
const POPULAR_ADD: [&str; 8] = [
    "antigravity",
    "claude",
    "codex",
    "opencode",
    "kimi",
    "cursor",
    "qwen-code",
    "copilot",
];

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

/// Reads `A=1 B="two words"`.
fn read_env(text: &str) -> Map<String, Value> {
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
    let pairs = words.iter().filter_map(|it| it.split_once('='));
    let pairs = pairs.filter(|it| !it.0.is_empty());
    pairs
        .map(|(name, value)| (name.to_owned(), json!(value)))
        .collect()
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
                desk.all_agents_found(&found.unwrap_or_default(), None);
            });
        self.client
            .ask("preflight:agentPaths", vec![], |desk, paths| {
                desk.agent_paths_found(&paths.unwrap_or_default());
            });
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
                desk.all_agents_found(&found["agents"], found.get("paths"));
                desk.look_for_agents();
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

    fn all_agents_found(&mut self, found: &Value, paths: Option<&Value>) {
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
        // Promote manually-configured agent into the Installed section once detected.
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
            own.models.insert(agent.to_owned(), models);
            own.model_errors.remove(agent);
        } else {
            own.models.entry(agent.to_owned()).or_default();
            if let Some(err) = told["error"].as_str().filter(|s| !s.trim().is_empty()) {
                own.model_errors.insert(agent.to_owned(), err.to_owned());
            }
        }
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
        self.set_of_agent("agentLaunchChoices", agent, Some(own));
    }

    fn model_choices(&self, kind: &str) -> Element {
        let theme = &self.theme;
        let own = &self.settings["agentLaunchChoices"][kind];
        let text = |it: &Value| it.as_str().map(ToOwned::to_owned);
        let now = (text(&own["model"]), text(&own["options"]["effort"]));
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
        let top = row(controls).gap(8.0);
        if self.known_models(kind).is_empty() {
            if let Some(err) = self.model_error(kind) {
                let note = if self.chinese {
                    format!("获取模型失败：{err}")
                } else {
                    format!("Failed to list models: {err}")
                };
                return column([top, words(note, 11.0, theme.muted_foreground).lines(2)])
                    .gap(4.0)
                    .grow();
            }
        }
        top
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
        let Some(models) = self.settings_view.agents.models.get(kind) else {
            return vec![spinner(14.0)];
        };
        if once && models.is_empty() {
            return Vec::new();
        }
        let own = &self.settings["agentLaunchChoices"][kind];
        let usual = |it: &Value| it.as_str().filter(|_| once).map(ToOwned::to_owned);
        let usual_model = usual(&own["model"]);
        // What is usual for one model means nothing for another.
        let usual_effort = usual(&own["options"]["effort"]).filter(|_| model.is_none());
        let find = |id: &String| models.iter().find(|it| it["id"] == id.as_str());
        let label = |id: &String| find(id).map_or(id.clone(), |it| written(&it["label"]));
        let free = if once {
            self.say("默认", "Default")
        } else {
            self.say("由它自己定", "Up to It")
        };
        // What is saved for each choice, its name, and what it is good for.
        type Choices = Vec<(Option<String>, String, String)>;
        let choices = |all: Choices, name: &'static str, now: Option<String>| {
            let change = Rc::clone(change);
            menu(move |_| {
                let one = |(value, title, about): &(Option<String>, String, String)| -> Item {
                    let (change, own) = (Rc::clone(&change), value.clone());
                    let choose = item(title, move |desk| change(desk, name, own.clone()));
                    choose.about(about).checked(*value == now).into()
                };
                let mut items: Vec<Item> = all.iter().map(one).collect();
                if items.len() > 1 {
                    items.insert(1, Item::Line);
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
        let mut all = vec![none];
        all.extend(models.iter().map(|it| {
            let [id, label, about] = ["id", "label", "description"].map(|name| written(&it[name]));
            (Some(id), label, about)
        }));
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
            let label = |id: &String| effort_name(self, id);
            let none = first(usual_effort.as_ref().map(label));
            let shown = effort.as_ref().map_or(none.1.clone(), label);
            let mut all = vec![none];
            all.extend(efforts.iter().map(|it| {
                let id = written(&it["value"]);
                let title = effort_name(self, &id);
                (Some(id), title, String::new())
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
                choices(all, "effort", effort),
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
            Some(("variables", agent)) => {
                let env = Some(read_env(&text)).filter(|it| !it.is_empty());
                self.set_of_agent("agentDefaultEnv", agent, env.map(Value::Object));
                if self.has_models(agent) {
                    self.reload_models(agent);
                }
            }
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
        let first = self.settings["defaultTuiAgent"].as_str();
        let shown = match first {
            Some("blank") => self.say("不启动 Agent", "No Agent").to_owned(),
            Some(kind) => name(kind),
            None => self.say("自动选", "Automatic").to_owned(),
        };
        let items = menu(|desk| {
            let first = desk.settings["defaultTuiAgent"].as_str();
            let one = |title: &str, value: Value| -> Item {
                let checked = value.as_str() == first;
                let choose = item(title, move |desk| {
                    desk.change_settings(json!({ "defaultTuiAgent": value }));
                });
                choose.checked(checked).into()
            };
            let mut items = vec![
                one(desk.say("自动选", "Automatic"), Value::Null),
                one(desk.say("不启动 Agent", "No Agent"), json!("blank")),
                Item::Line,
            ];
            items.extend(desk.installed.iter().map(|it| one(&name(it), json!(it))));
            items
        });
        let title = self.say("默认 Agent", "Default Agent");
        let shown = words(shown, 12.5, theme.foreground).shrink();
        let first = chooser(theme, title, vec![shown], items);
        let about = self.say(
            "新建工作区和 ⌥⌘T 用它",
            "New workspaces and ⌥⌘T start this one",
        );
        let ways = self.say("它们能做什么", "What They May Do");
        let ways_about = self.say(
            "不问就能做的事。每个 Agent 可以在下面单独设",
            "Without asking you. Each agent can have a rule of its own below",
        );
        let general = vec![
            self.settings_row(title, about, vec![first]),
            self.settings_row(ways, ways_about, vec![self.permission_choice(ways, None)]),
        ];
        let mut parts = vec![self.settings_part("", general)];
        // Show detected agents PLUS any agent with a custom command override (even if currently
        // missing, so the user can see the warning and fix or clear the path).
        let mut shown_agents: Vec<String> = own.found.clone();
        if let Some(overrides) = self.settings["agentCmdOverrides"].as_object() {
            for (id, val) in overrides {
                if val.as_str().is_some_and(|s| !s.trim().is_empty()) && !shown_agents.contains(id)
                {
                    shown_agents.push(id.clone());
                }
            }
        }
        let mut rows = Vec::new();
        for kind in &shown_agents {
            rows.push(self.agent_row(kind));
            if own.open.as_ref() == Some(kind) {
                rows.push(self.agent_details(kind));
            }
        }
        if rows.is_empty() {
            let told = if own.known {
                self.say(
                    "还没有检测到已安装的 Agent，可点下方「手动添加」指定程序路径，或安装后重新检测",
                    "No agent detected yet. Use Add Manually below to point to a binary, or Look Again after installing",
                )
            } else {
                self.say("正在找…", "Looking…")
            };
            rows.push(self.settings_row(told, "", vec![]));
        }
        let title = self.say("已安装", "Installed");
        parts.push(self.settings_part(&format!("{title}  {}", own.found.len()), rows));

        let undetected: Vec<String> = everyone()
            .into_iter()
            .filter(|it| !shown_agents.contains(it))
            .collect();
        let again = if own.looking {
            spinner(14.0)
        } else {
            button(
                theme,
                self.say("重新检测", "Look Again"),
                Kind::Secondary,
                on(Self::load_all_agents_again),
            )
        };
        let add_list = undetected.clone();
        let add_menu = menu(move |_desk| {
            let mut items: Vec<Item> = Vec::new();
            let popular: Vec<&String> = POPULAR_ADD
                .iter()
                .filter_map(|p| add_list.iter().find(|it| it.as_str() == *p))
                .collect();
            let rest: Vec<&String> = add_list
                .iter()
                .filter(|it| !POPULAR_ADD.contains(&it.as_str()))
                .collect();
            let make = |id: &String| -> Item {
                let target = id.clone();
                let cmd = default_command(id);
                let title = format!("{}  ({cmd})", name(id));
                let act = item(title, move |desk| {
                    desk.finish_typing();
                    desk.settings_view.agents.manual_add = Some(target.clone());
                    desk.settings_view.agents.open = None;
                });
                act.art(art(id)).into()
            };
            items.extend(popular.into_iter().map(make));
            if !items.is_empty() && !rest.is_empty() {
                items.push(Item::Line);
            }
            items.extend(rest.into_iter().map(make));
            items
        });
        let add_btn = chooser(
            theme,
            self.say("手动添加 Agent", "Add Agent Manually"),
            vec![
                icon("plus", 11.5, theme.foreground),
                words(
                    self.say("手动添加…", "Add Manually…"),
                    12.5,
                    theme.foreground,
                ),
            ],
            add_menu,
        );
        let title = self.say(
            "未检测到或自定义路径？可手动添加或重新检测",
            "Missing an agent or using a custom path? Add manually or look again",
        );
        let about = self.say(
            "可手动选择任意 Agent 的可执行文件（如 agy、claude、codex、opencode）",
            "Select any agent's executable path manually (e.g. agy, claude, codex, opencode)",
        );
        let mut add_rows = vec![self.settings_row(title, about, vec![add_btn, again])];

        // Quick-add pills for popular undetected chat agents (1 click to configure path).
        let quick_missing: Vec<&str> = POPULAR_ADD
            .iter()
            .copied()
            .filter(|id| undetected.iter().any(|u| u == id))
            .collect();
        if !quick_missing.is_empty() {
            let mut pills = Vec::new();
            for id in quick_missing {
                let target = id.to_owned();
                let active = own.manual_add.as_deref() == Some(id);
                pills.push(
                    row([
                        icon(
                            "plus",
                            10.0,
                            if active {
                                theme.foreground
                            } else {
                                theme.muted_foreground
                            },
                        ),
                        sign(theme, id, 13.0),
                        words(name(id), 12.0, theme.foreground).medium(),
                    ])
                    .name(format!("quick add {}", name(id)))
                    .gap(5.0)
                    .height(28.0)
                    .pad_x(9.0)
                    .radius(7.0)
                    .border(if active { theme.primary } else { theme.border })
                    .background(if active {
                        theme.accent
                    } else {
                        theme.muted.alpha(0.45)
                    })
                    .hover(theme.accent)
                    .on_click(on(move |desk| {
                        desk.finish_typing();
                        let opening = desk.settings_view.agents.manual_add.as_deref()
                            != Some(target.as_str());
                        desk.settings_view.agents.manual_add = opening.then(|| target.clone());
                        if opening {
                            desk.settings_view.agents.open = None;
                        }
                    })),
                );
            }
            add_rows.push(row(pills).gap(6.0).wrap().pad(8.0, 14.0, 10.0, 14.0));
        }

        if let Some(kind) = own.manual_add.clone().filter(|k| !shown_agents.contains(k)) {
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
            add_rows.push(
                row([
                    sign(theme, &kind, 16.0),
                    words(hdr_text, 12.5, theme.foreground).medium().grow(),
                    close_btn,
                ])
                .gap(8.0)
                .pad(10.0, 14.0, 4.0, 14.0),
            );
            add_rows.push(self.agent_details(&kind));
        }

        parts.push(self.settings_part(self.say("更多 Agent", "More Agents"), add_rows));
        parts
    }

    fn agent_row(&self, kind: &str) -> Element {
        let theme = &self.theme;
        let title = name(kind);
        let off = self.settings["disabledTuiAgents"].as_array();
        let is_on = !off.is_some_and(|it| it.iter().any(|it| it == kind));
        let (own, toggled) = (kind.to_owned(), kind.to_owned());
        let turn = Switch {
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
        };
        let detected = self.settings_view.agents.found.iter().any(|it| it == kind);
        let detected_path = self
            .settings_view
            .agents
            .paths
            .get(kind)
            .map(|p| shorten_path(p, &self.backend.home))
            .unwrap_or_default();
        let custom_cmd = self.settings["agentCmdOverrides"][kind]
            .as_str()
            .unwrap_or_default();
        let (subtitle, subtitle_color) = if detected {
            let shown = if !detected_path.is_empty() {
                detected_path
            } else {
                custom_cmd.to_owned()
            };
            (shown, theme.muted_foreground)
        } else {
            (
                self.say(
                    "未找到程序（点此修改路径）",
                    "Program not found (click to fix)",
                )
                .to_owned(),
                theme.destructive,
            )
        };
        let is_open = self.settings_view.agents.open.as_deref() == Some(kind);
        let sign_of = if is_open {
            "chevron.down"
        } else {
            "chevron.right"
        };
        let unfold = on(move |desk: &mut Self| {
            desk.finish_typing();
            let open = &mut desk.settings_view.agents.open;
            *open = (open.as_ref() != Some(&own)).then(|| own.clone());
            if open.is_some() && desk.has_models(&own) {
                desk.load_models(&own);
            }
        });
        row([
            row([
                icon(sign_of, 10.0, theme.muted_foreground),
                sign(theme, kind, 17.0),
                words(&title, 13.0, theme.foreground).medium(),
                words(subtitle, 11.5, subtitle_color).mono().lines(1).grow(),
            ])
            .name(format!("agent settings {title}"))
            .gap(9.0)
            .height(44.0)
            .on_click(unfold)
            .grow(),
            switch(turn).name(format!("use {title}")),
        ])
        .gap(12.0)
        .pad_x(14.0)
    }

    fn agent_details(&self, kind: &str) -> Element {
        let theme = &self.theme;
        let title = self.say("能做什么", "What It May Do");
        let ways = self.permission_choice(title, Some(kind));
        let line_of = |title: &str, about: &str, control: Element| {
            row([
                column([
                    words(title, 12.5, theme.foreground),
                    words(about, 11.5, theme.muted_foreground).lines(2),
                ])
                .gap(2.0)
                .width(210.0),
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
        let browse_agent = kind.to_owned();
        let browse_btn = button(
            theme,
            self.say("选择程序…", "Browse…"),
            Kind::Secondary,
            on(move |desk| desk.pick_agent_program(&browse_agent)),
        );
        let cmd_status = match detected_path {
            Some(path) => {
                let short = shorten_path(&path, &self.backend.home);
                let msg = if self.chinese {
                    format!("已识别：{short}")
                } else {
                    format!("Detected: {short}")
                };
                words(msg, 11.0, theme.muted_foreground).mono().lines(2)
            }
            None => {
                let msg = if self.chinese {
                    format!("未找到可执行程序（默认命令 {default_cmd}），请填写完整路径或点「选择程序…」")
                } else {
                    format!("Executable not found (default: {default_cmd}). Enter its full path or click Browse…")
                };
                words(msg, 11.0, theme.destructive).lines(2)
            }
        };
        let cmd_control = column([
            row([
                text("command", title_of[0], command, &default_cmd),
                browse_btn,
            ])
            .gap(8.0),
            cmd_status,
        ])
        .gap(4.0)
        .grow();

        let is_detected = self.settings_view.agents.found.iter().any(|it| it == kind);
        let model = (is_detected && self.has_models(kind)).then(|| {
            line_of(
                self.say("模型", "Model"),
                self.say("新开的聊天和终端都用它", "For new chats and terminals"),
                self.model_choices(kind),
            )
        });
        let lines = [line_of(title, "", ways)].into_iter().chain(model);
        column(lines.chain([
            line_of(
                title_of[0],
                self.say(
                    "程序不在 PATH 里，或要指定路径时",
                    "When it is not in PATH, or to pick a custom binary",
                ),
                cmd_control,
            ),
            line_of(
                title_of[1],
                self.say(
                    "在终端里启动时带上；聊天有自己的选项",
                    "Given when it starts in a terminal. Chats have options of their own",
                ),
                text("arguments", title_of[1], arguments, "--model opus"),
            ),
            line_of(
                title_of[2],
                self.say("用空格隔开", "Separated by spaces"),
                text("variables", title_of[2], variables, "NAME=value"),
            ),
        ]))
        .gap(10.0)
        .pad(4.0, 14.0, 14.0, 40.0)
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
            let field = text(&format!("selectedModelByAgent.{agent}"), title, shown, hint);
            rows.push(self.settings_row(title, "", vec![field]));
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
