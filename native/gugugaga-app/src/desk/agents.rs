//! Agents in terminals: what each is called and looks like, what it is doing, and how to start one.

use gugugaga_kit::element::*;
use gugugaga_kit::menu::{Art, Item};
use gugugaga_kit::theme::Theme;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::OnceLock;

use super::model::Tab;
use super::parts::*;
use super::Desk;
use crate::backend::{new_id, now};

/// What an agent is doing, the most urgent last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Work {
    Done,
    Working,
    Waiting,
}

/// An agent that says what it does. It is known by its pane, as `tab:leaf`.
#[derive(Clone, Debug, PartialEq)]
pub struct Agent {
    pub workspace: String,
    pub kind: String,
    /// What the backend's commands call it.
    pub handle: String,
    pub work: Work,
    pub failed: bool,
    /// It has started and was told nothing yet.
    pub fresh: bool,
    /// The user cut its last turn short, and so knows how that went.
    pub stopped: bool,
    /// When it began to do this.
    pub since: u64,
    /// What it was told last.
    pub prompt: String,
    /// Its last words, or what it wants to know.
    pub said: String,
    /// The user has looked since.
    pub seen: bool,
    /// What it calls the conversation it is in, and where it writes that down.
    pub session: Option<String>,
    pub transcript: Option<String>,
    pub model: Option<String>,
    pub tool_name: Option<String>,
    pub tool_input: Option<String>,
    pub interactive_prompt: Option<Value>,
}

/// The first line of a text, without the marks of Markdown.
fn line(text: &str) -> String {
    let marks = ['#', '>', '-', '*', '`', ' '];
    let mut lines = text.lines().map(|it| it.trim_start_matches(marks).trim());
    let first = lines.find(|it| !it.is_empty()).unwrap_or_default();
    first.replace("**", "").replace('`', "")
}

impl Agent {
    /// The pane and the agent in it. None for one that has not said anything yet.
    pub fn read(value: &Value) -> Option<(String, Self)> {
        let text = |name: &str| value[name].as_str().unwrap_or_default();
        let work = match text("state") {
            "waiting" | "blocked" => Work::Waiting,
            "working" => Work::Working,
            "done" => Work::Done,
            _ => return None,
        };
        let tool = [text("toolName"), text("toolInput")];
        let tool = tool.iter().filter(|it| !it.is_empty()).copied();
        let tool = tool.collect::<Vec<_>>().join(": ");
        let question_raw = serde_json::from_str::<Value>(text("interactivePrompt")).ok();
        let question = question_raw
            .as_ref()
            .and_then(|v| v["questions"][0]["question"].as_str());
        let said = match work {
            Work::Waiting => question.map_or(tool, Into::into),
            Work::Working => tool,
            Work::Done => text("lastAssistantMessage").to_owned(),
        };
        let agent = Self {
            workspace: value["worktreeId"].as_str()?.to_owned(),
            kind: text("agentType").to_owned(),
            handle: text("terminalHandle").to_owned(),
            work,
            failed: value["mainAgent"]["outcome"] == "failure",
            fresh: value["sessionBoundary"] == true,
            stopped: work == Work::Done
                && (value["interrupted"] == true
                    || matches!(
                        value["mainAgent"]["outcome"].as_str(),
                        Some("cancellation" | "superseded")
                    )),
            since: value["stateStartedAt"].as_u64().unwrap_or(0),
            prompt: line(text("prompt")),
            said: line(&said),
            seen: false,
            session: value["providerSession"]["id"].as_str().map(Into::into),
            transcript: value["providerSession"]["transcriptPath"]
                .as_str()
                .map(Into::into),
            model: value["model"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(Into::into),
            tool_name: value["toolName"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(Into::into),
            tool_input: value["toolInput"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(Into::into),
            interactive_prompt: question_raw.filter(|v| v["questions"].is_array()),
        };
        Some((value["paneKey"].as_str()?.to_owned(), agent))
    }

    /// It waits for the user, or is done and they have not looked yet.
    pub fn is_news(&self) -> bool {
        match self.work {
            Work::Waiting => true,
            Work::Working => false,
            Work::Done => !self.seen && !self.fresh && !self.stopped,
        }
    }

    /// What it is about, in a few words.
    pub fn title(&self) -> String {
        if self.prompt.is_empty() {
            name(&self.kind)
        } else {
            self.prompt.clone()
        }
    }
}

/// One-shot launch modal: start an agent once with prompt, model, effort, permission, and surface
/// without overwriting user defaults.
pub struct LaunchOptionsModal {
    pub group: String,
    pub agent: String,
    pub prompt: String,
    pub runs: Runs,
}

/// How an agent begins.
#[derive(Default)]
pub struct Start<'a> {
    /// The first thing it is told.
    pub prompt: &'a str,
    /// A command that has to be done before, with its variables.
    pub after: Option<&'a (String, Value)>,
    /// Its tab comes before all others.
    pub first: bool,
    /// The conversation it goes on with.
    pub resume: Option<&'a str>,
    /// The conversation it forks in a new terminal copy (`claude --resume ... --fork-session`, `codex fork ...`).
    pub fork: Option<&'a str>,
    /// A command of ours that comes first, and more variables.
    pub before: Option<&'a str>,
    pub env: Value,
    pub runs: Runs,
    /// The quick command that starts it, which its tab is called by.
    pub label: Option<&'a str>,
    /// The workspace it belongs in, if that is not the current one.
    pub within: Option<&'a str>,
}

/// What an agent runs on, where that is not what the user usually wants of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Runs {
    pub model: Option<String>,
    pub effort: Option<String>,
    /// In a chat, or else in a terminal.
    pub in_chat: Option<bool>,
    /// Optional one-shot permission override (`ask`, `accept-edits`, `auto`, `full-access`).
    pub permission: Option<String>,
}

impl Runs {
    /// Adds the choices to a request. The usual effort was chosen for the usual model, so another model
    /// comes with one of its own, or with null, which leaves it to the agent.
    pub fn write(&self, request: &mut Value) {
        if let Some(model) = &self.model {
            request["model"] = json!(model);
        }
        if self.model.is_some() || self.effort.is_some() {
            request["effort"] = json!(self.effort);
        }
        if let Some(perm) = &self.permission {
            request["permissionMode"] = json!(perm);
        }
    }
}

// ---- what they are called and look like ----

pub fn name(kind: &str) -> String {
    static NAMES: OnceLock<HashMap<String, String>> = OnceLock::new();
    let names = NAMES.get_or_init(|| {
        let all = include_str!("../backend/defaults/agents.json");
        let all: Vec<Value> = serde_json::from_str(all).unwrap_or_default();
        let text = |it: &Value, name: &str| it[name].as_str().unwrap_or_default().to_owned();
        all.iter()
            .map(|it| (text(it, "id"), text(it, "name")))
            .collect()
    });
    let own = || {
        let mut letters = kind.chars();
        let first = letters
            .next()
            .map(|it| it.to_uppercase().to_string())
            .unwrap_or_default();
        first + letters.as_str()
    };
    names.get(kind).cloned().unwrap_or_else(own)
}

/// Whether a title says more of an agent's work than what it was told. Some only name themselves,
/// the folder they are in, or what they do at the moment.
pub fn says_more(title: &str, kind: &str, folder: Option<&str>) -> bool {
    const STATES: [&str; 5] = ["ready", "working", "thinking", "waiting", "action required"];
    let (title, name) = (title.to_lowercase(), name(kind).to_lowercase());
    title != name
        && title != format!("{name} code")
        && folder.is_none_or(|it| title != it.to_lowercase())
        && !STATES.iter().any(|it| title.starts_with(it))
}

macro_rules! own {
    ($name:literal) => {
        include_bytes!(concat!("art/", $name, ".svg")).as_slice()
    };
}
macro_rules! shared {
    ($name:literal) => {
        include_bytes!(concat!("art/agents/", $name, ".png")).as_slice()
    };
}

/// An agent's own picture, and whether that takes the colour of the text around it.
fn drawing(kind: &str) -> Option<(&'static [u8], bool)> {
    let plain = match kind {
        "codex" => own!("codex"),
        "pi" => own!("pi"),
        "omp" => own!("omp"),
        "aider" => own!("aider"),
        "copilot" => own!("copilot"),
        "grok" => own!("grok"),
        "opencode" | "opencode2" => own!("opencode"),
        _ => {
            let colored = match kind {
                "claude" => own!("claude"),
                "codebuddy" => shared!("codebuddy"),
                "openclaude" => shared!("openclaude"),
                "autohand" => shared!("autohand"),
                "ante" => shared!("ante"),
                "trae" => shared!("trae"),
                "mimo-code" => shared!("mimo-code"),
                "minimax-code" => shared!("minimax-code"),
                "prime-agent" => shared!("prime-agent"),
                "qoder" | "qoder-cn" => shared!("qoder"),
                "antigravity" => shared!("antigravity"),
                "goose" => shared!("goose"),
                "amp" => shared!("amp"),
                "kilo" => shared!("kilo"),
                "kiro" => shared!("kiro"),
                "crush" => shared!("crush"),
                "aug" => shared!("aug"),
                "cline" => shared!("cline"),
                "freebuff" => shared!("freebuff"),
                "codebuff" => shared!("codebuff"),
                "command-code" => shared!("command-code"),
                "continue" => shared!("continue"),
                "cursor" => shared!("cursor"),
                "droid" => shared!("droid"),
                "kimi" => shared!("kimi"),
                "mistral-vibe" => shared!("mistral-vibe"),
                "qwen-code" => shared!("qwen-code"),
                "rovo" => shared!("rovo"),
                "hermes" => shared!("hermes"),
                "openclaw" => shared!("openclaw"),
                "muse" => shared!("muse"),
                "dsh" => shared!("dsh"),
                "zcode" => shared!("zcode"),
                "devin" => shared!("devin"),
                "jcode" => shared!("jcode"),
                "reasonix" => shared!("reasonix"),
                _ => return None,
            };
            return Some((colored, false));
        }
    };
    Some((plain, true))
}

/// The same, as views and menus take it. Each picture is made ready once.
pub fn art(kind: &str) -> Option<Art> {
    thread_local! {
        static KNOWN: RefCell<HashMap<String, Option<Art>>> = RefCell::default();
    }
    KNOWN.with_borrow_mut(|known| {
        let made = known.entry(kind.to_owned()).or_insert_with(|| {
            let (data, plain) = drawing(kind)?;
            Some(Art {
                data: Rc::new(data.to_vec()),
                plain,
            })
        });
        made.clone()
    })
}

/// What an agent is recognized by.
pub fn sign(theme: &Theme, kind: &str, size: f64) -> Element {
    let Some(Art { data, plain }) = art(kind) else {
        return icon("sparkles", size, theme.muted_foreground);
    };
    let drawn = picture(kind, data, size);
    if plain {
        drawn.tint(theme.foreground)
    } else {
        drawn
    }
}

/// What it is doing, in one symbol.
pub fn state(theme: &Theme, agent: &Agent, size: f64) -> Element {
    match agent.work {
        Work::Waiting => icon("hand.raised.fill", size, theme.warning),
        Work::Working => spinner(size),
        Work::Done if agent.failed => icon("exclamationmark.circle", size, theme.destructive),
        Work::Done if agent.is_news() => icon("checkmark.circle.fill", size, theme.success),
        Work::Done if agent.fresh || agent.stopped => icon("circle", size, theme.muted_foreground),
        Work::Done => icon("checkmark", size, theme.muted_foreground),
    }
}

impl Desk {
    pub(super) fn hear_agent(&mut self, value: &Value) {
        let Some((pane, mut agent)) = Agent::read(value) else {
            self.agents
                .remove(value["paneKey"].as_str().unwrap_or_default());
            return;
        };
        let finished = self
            .agents
            .get(&pane)
            .is_some_and(|before| before.work == Work::Working && agent.work == Work::Done);
        agent.seen = match self.agents.get(&pane) {
            Some(before) if (before.work, before.since) == (agent.work, agent.since) => before.seen,
            _ => self.was_seen(&pane, &agent),
        };
        self.over.remove(&pane);
        for space in self.spaces.values_mut().flatten() {
            if space.id == agent.workspace {
                space.active_at = space.active_at.max(agent.since);
            }
        }
        self.agents.insert(pane, agent);
        if finished {
            self.recount_limits();
        }
    }

    /// What a chat does, which is told in words of its own.
    pub(super) fn hear_chat_agent(&mut self, pane: &str, summary: &Value) {
        let text = |name: &str| summary[name].as_str().unwrap_or_default().to_owned();
        let work = match summary["status"].as_str() {
            Some("attention") => Work::Waiting,
            Some("working") => Work::Working,
            Some("idle") => Work::Done,
            _ => {
                self.agents.remove(pane);
                return;
            }
        };
        let tool = [text("toolName"), text("toolInput")];
        let tool = tool.iter().filter(|it| !it.is_empty()).cloned();
        let tool = tool.collect::<Vec<_>>().join(": ");
        let approval = &summary["awaitsApproval"];
        let question = summary["awaitsBlockingQuestion"]["text"].as_str();
        let said = match work {
            Work::Waiting => match question {
                Some(question) => question.to_owned(),
                None => format!(
                    "{}: {}",
                    approval["tool"].as_str().unwrap_or_default(),
                    approval["input"].as_str().unwrap_or_default()
                ),
            },
            Work::Working => tool,
            Work::Done => text("lastAssistantMessage"),
        };
        let since = summary["statusStartedAt"].as_u64().unwrap_or(0);
        let before = self.agents.get(pane);
        let same = before.filter(|it| (it.work, it.since) == (work, since));
        let seen = same.map(|it| it.seen).or(self.seen.has(pane, since));
        let agent = Agent {
            workspace: text("workspaceId"),
            kind: text("agent"),
            handle: text("sessionId"),
            work,
            failed: summary["turnOutcome"] == "failure",
            fresh: false,
            stopped: summary["turnOutcome"] == "cancellation",
            since,
            prompt: line(&text("latestPrompt")),
            said: line(&said),
            seen: seen.unwrap_or(false),
            session: summary["providerSession"]["id"].as_str().map(Into::into),
            transcript: None,
            model: summary["model"].as_str().map(Into::into),
            tool_name: None,
            tool_input: None,
            interactive_prompt: None,
        };
        for space in self.spaces.values_mut().flatten() {
            if space.id == agent.workspace {
                space.active_at = space.active_at.max(since);
            }
        }
        let finished = before.is_some_and(|it| it.work == Work::Working && work == Work::Done);
        self.agents.insert(pane.to_owned(), agent);
        if finished {
            self.recount_limits();
        }
    }

    /// The program in a pane ended, or its pane closed.
    pub(super) fn agent_gone(&mut self, pane: &str) {
        self.agents.remove(pane);
        self.over.insert(pane.to_owned());
    }

    /// The agents of a workspace, in the order of its tabs.
    pub fn agents_in(&self, workspace: &str) -> Vec<(&String, &Agent)> {
        let room = self.rooms.get(workspace);
        // Chats outlast their tabs, but only what is open is shown.
        let is_open = |pane: &str| {
            let tab = pane.rsplit_once(':').map_or(pane, |it| it.0);
            !pane.starts_with("structured-") || room.is_some_and(|it| it.tabs.contains_key(tab))
        };
        let mut all: Vec<_> = self
            .agents
            .iter()
            .filter(|(pane, it)| it.workspace == workspace && is_open(pane))
            .collect();
        let tabs: Vec<&String> = room
            .iter()
            .flat_map(|it| it.groups.iter().flat_map(|group| &group.1))
            .collect();
        all.sort_by_key(|(pane, _)| {
            let tab = pane.rsplit_once(':').map_or(pane.as_str(), |it| it.0);
            (tabs.iter().position(|it| *it == tab), (*pane).clone())
        });
        all
    }

    /// The most urgent agent of a tab.
    pub fn agent_of(&self, tab: &Tab) -> Option<&Agent> {
        let panes = tab.pane_keys().into_iter();
        panes
            .filter_map(|pane| self.agents.get(&pane))
            .max_by_key(|it| (it.is_news(), it.work))
    }

    /// What a pane shows of itself: what its agent does, or which one it is, or that a bell rang.
    /// `started` is the agent its tab was opened for.
    pub(super) fn pane_sign(
        &self,
        pane: &str,
        started: Option<&str>,
        size: f64,
    ) -> Option<Element> {
        let theme = &self.theme;
        let agent = self.agents.get(pane);
        if let Some(agent) = agent.filter(|it| it.work == Work::Working || it.is_news()) {
            return Some(state(theme, agent, size));
        }
        if self.rang.contains(pane) {
            return Some(icon("bell.fill", size, theme.warning));
        }
        // Some agents never say what they do, but this is how the tab came to be.
        let kind = agent.map(|it| it.kind.as_str()).or(started)?;
        Some(sign(theme, kind, size))
    }

    /// The agent a tab was opened for, until it has ended.
    pub(super) fn started<'a>(&self, tab: &'a Tab) -> Option<&'a str> {
        let pane = format!("{}:{}", tab.id, tab.first_pane()?);
        tab.started().filter(|_| !self.over.contains(&pane))
    }

    /// The symbol of a tab: that of the pane which wants the user most.
    pub(super) fn tab_sign(&self, tab: &Tab, size: f64, plain: &str) -> Element {
        if tab.kind == "editor" {
            return self.icons.file(&self.theme, &tab.entity, size - 1.0);
        }
        let panes = tab.pane_keys().into_iter();
        let urgent = panes.max_by_key(|pane| {
            let agent = self.agents.get(pane);
            let work = agent.map(|it| (it.is_news(), it.work));
            (work, self.rang.contains(pane))
        });
        urgent
            .and_then(|pane| {
                let of_chat = tab.agent.as_deref().filter(|_| tab.kind == "agent-session");
                self.pane_sign(&pane, of_chat.or(self.started(tab)), size)
            })
            .unwrap_or_else(|| icon(plain, size, self.theme.muted_foreground))
    }

    /// Takes the marks off everything the user has in front of them.
    pub(super) fn look_around(&mut self) {
        // Before any of this was kept, only the workspace remembered whether something was seen.
        let spaces = self.spaces.values().flatten().filter(|it| it.unread);
        let unread: Vec<&String> = spaces.map(|it| &it.id).collect();
        for (pane, agent) in &mut self.agents {
            let is_known = !self.seen.is_first || self.seen.has(pane, agent.since).is_some();
            if agent.since < self.opened && !is_known {
                agent.seen = !unread.contains(&&agent.workspace);
            }
        }
        // Nobody looks at an unattended run, but tests want to see the marks go.
        if !self.backend.background && !self.window.is_key() {
            return;
        }
        let mut panes = self.panes_in_sight();
        for pane in &panes {
            self.rang.remove(pane);
        }
        // What was marked as unread stays that way until the user comes back to it.
        panes.retain(|pane| {
            let agent = self.agents.get(pane);
            agent.is_some_and(|it| !self.seen.awaits(pane, it.since))
        });
        self.read_panes(&panes);
    }

    /// What can be done with an agent, and with the workspace it is in.
    fn agent_menu(&self, pane: &str) -> Vec<Item> {
        let Some(agent) = self.agents.get(pane) else {
            return Vec::new();
        };
        let (own, place) = (pane.to_owned(), agent.workspace.clone());
        let open = item(self.say("打开", "Open"), move |desk| {
            desk.go_to_pane(&place, &own);
        });
        let (panes, is_news) = (vec![pane.to_owned()], agent.is_news());
        let title = if is_news {
            self.say("标为已读", "Mark as Read")
        } else {
            self.say("标为未读", "Mark as Unread")
        };
        let mark = item(title, move |desk| {
            if is_news {
                desk.mark_read(&panes);
            } else {
                desk.mark_unread(&panes);
            }
        });
        let working = agent.work != Work::Done;
        let handle = agent.handle.clone();
        let stop = item(self.say("中断", "Interrupt"), move |desk| {
            let request = json!({ "id": handle });
            desk.client.call("agent.interrupt", request, |desk, done| {
                if let Err(error) = done {
                    desk.complain(error);
                }
            });
        });
        let mut items: Vec<Item> = vec![
            open.symbol("arrow.right.circle").into(),
            mark.symbol("circle.badge").enabled(!working).into(),
            stop.symbol("stop.circle").enabled(working).into(),
        ];
        let tab = pane.rsplit_once(':').map(|it| it.0.to_owned());
        let tab = tab.unwrap_or_default();
        let chat = self.rooms.get(&agent.workspace);
        let chat = chat.and_then(|it| it.tabs.get(&tab));
        let chat = chat.filter(|it| it.kind == "agent-session");
        let chat = chat.map(|it| it.entity.clone());
        if let Some(chat) = chat.clone() {
            let title = self.say("在终端里接着聊", "Continue in a Terminal");
            let go_on = item(title, move |desk| desk.continue_chat_in_terminal(&chat));
            items.push(go_on.symbol("terminal").into());
        }
        items.push(Item::Line);
        let session = agent.session.clone();
        let is_known = session.is_some();
        let copy = item(
            self.say("复制会话编号", "Copy Session ID"),
            move |_| {
                gugugaga_kit::clipboard::write(session.as_deref().unwrap_or_default());
            },
        );
        items.push(copy.symbol("doc.on.doc").enabled(is_known).into());
        // `gugugaga` commands and other agents find it by these.
        let kind = if chat.is_some() { "chat" } else { "terminal" };
        let last = match &chat {
            Some(chat) => format!("gugugagaSessionId: {chat}"),
            None => format!("terminalTabId: {tab}"),
        };
        let told = format!("gugugagaTabId: {tab}\ntabKind: {kind}\n{last}");
        let copy = item(
            self.say("复制标签页编号", "Copy Tab ID"),
            move |_| {
                gugugaga_kit::clipboard::write(&told);
            },
        );
        items.push(copy.into());
        items.push(Item::Line);
        if let Some(space) = self.space(&agent.workspace) {
            items.push(Item::Group {
                title: self.say("工作区", "Workspace").into(),
                items: self.space_menu(space),
            });
        }
        let place = agent.workspace.clone();
        let close = item(self.say("关闭标签", "Close Tab"), move |desk| {
            desk.close_tabs_of(&place, std::slice::from_ref(&tab));
        });
        items.push(close.symbol("xmark").into());
        items
    }

    /// One agent below its workspace in the sidebar, this far further in than usual.
    pub(super) fn agent_line(&self, pane: &str, agent: &Agent, inset: f64) -> Element {
        let theme = &self.theme;
        let color = if agent.is_news() {
            theme.foreground
        } else {
            theme.muted_foreground
        };
        let mut text = vec![span(agent.title()).color(color)];
        if !agent.said.is_empty() {
            text.push(span(format!("  {}", agent.said)).color(theme.muted_foreground));
        }
        let (own, chosen) = (pane.to_owned(), agent.workspace.clone());
        let menu_pane = pane.to_owned();
        row([row([
            state(theme, agent, 11.0),
            sign(theme, &agent.kind, 13.0),
            spans(text, 12.0, color).grow(),
            words(
                super::sidebar::ago(self.chinese, agent.since, now()),
                11.0,
                theme.muted_foreground,
            ),
        ])
        .name(format!("agent {}", agent.title()))
        .grow()
        .gap(6.0)
        .height(26.0)
        .pad(0.0, 12.0, 0.0, 20.0 + inset)
        .radius(7.0)
        .hover(theme.sidebar_accent)
        .on_click(on(move |desk| desk.go_to_pane(&chosen, &own)))
        .on_menu(menu(move |desk| desk.agent_menu(&menu_pane)))])
        .pad(0.0, 8.0, 0.0, 8.0)
    }

    // ---- starting them ----

    /// Finds out which agents there are to start.
    pub(super) fn look_for_agents(&mut self) {
        self.agents_looking = true;
        let request = json!({ "enabledOnly": true });
        self.client
            .ask("preflight:detectAgents", vec![request], |desk, found| {
                desk.agents_found(&found.unwrap_or_default());
            });
    }

    /// The same after the user installed one, which can change where programs are looked for.
    pub(super) fn look_for_agents_again(&mut self) {
        self.agents_looking = true;
        let request = json!({ "enabledOnly": true });
        self.client
            .ask("preflight:refreshAgents", vec![request], |desk, found| {
                desk.agents_found(&found.unwrap_or_default()["agents"]);
                if desk.installed.is_empty() {
                    let said = desk.say("还是没有找到 Agent", "Still no agent found");
                    desk.complain(said);
                }
            });
    }

    fn agents_found(&mut self, found: &Value) {
        let found = found.as_array().into_iter().flatten();
        self.installed = found.filter_map(|it| it.as_str().map(Into::into)).collect();
        self.agents_known = true;
        self.agents_looking = false;
        // The one to start without asking comes first.
        if let Some(first) = self.default_agent() {
            self.installed.sort_by_key(|it| *it != first);
        }
        // If a brand-new blank global chat was seeded before detection finished (falling back to
        // an uninstalled default like `codex`), immediately rebind it to a real installed agent.
        self.rebind_uninstalled_blank_chat();
    }

    /// The agent the user chose to start with, or else the first there is.
    pub fn default_agent(&self) -> Option<String> {
        let chosen = self.settings["defaultTuiAgent"].as_str();
        let chosen = chosen.filter(|id| self.installed.iter().any(|it| it == id));
        chosen
            .map(Into::into)
            .or_else(|| self.installed.first().cloned())
    }

    pub(super) fn start_default_agent(&mut self) {
        match self.default_agent() {
            Some(agent) => self.open_agent(&agent, Start::default()),
            None => {
                let said = self.say(
                    "没有找到已安装的 Agent，先装一个，例如 Claude Code 或 Codex。",
                    "No agent is installed. Install one first, such as Claude Code or Codex.",
                );
                self.complain(said);
            }
        }
    }

    /// Whether an agent opens as a chat unless the user says otherwise.
    /// Accepts both boolean (`true`/`false`) and string (`"chat"`/`"terminal"`) overrides in
    /// `nativeChatProviders`.
    pub(super) fn prefers_chat(&self, agent: &str) -> bool {
        if !self.chatting.contains(agent) {
            return false;
        }
        match &self.settings["nativeChatProviders"][agent] {
            Value::Bool(on) => *on,
            Value::String(s) if s == "chat" => true,
            Value::String(s) if s == "terminal" => false,
            _ => self.settings["agentDefaultSurface"] == "chat",
        }
    }

    /// Whether an agent opens as a chat, as was chosen for this one or for all.
    pub(super) fn opens_chat(&self, agent: &str, runs: &Runs) -> bool {
        match runs.in_chat {
            Some(in_chat) => in_chat && self.chatting.contains(agent),
            None => self.prefers_chat(agent),
        }
    }

    /// Opens an agent the way the user likes: in a chat, or in a terminal.
    pub(super) fn open_agent(&mut self, agent: &str, with: Start) {
        if self.opens_chat(agent, &with.runs) {
            let place = with.within.map(ToOwned::to_owned);
            let index = with.first.then_some(0);
            if let Some(place) = place.or_else(|| self.workspace.clone()) {
                self.new_chat_in(&place, agent, with.prompt, index, &with.runs);
            }
        } else {
            self.start_agent(agent, with);
        }
    }

    /// Starts an agent in a terminal, in a new tab.
    pub fn start_agent(&mut self, agent: &str, with: Start) {
        let own = with.within.map(ToOwned::to_owned);
        let Some(workspace) = own.or_else(|| self.workspace.clone()) else {
            return;
        };
        let tab = new_id();
        let mut params = json!({
            "agent": agent, "worktree": format!("id:{workspace}"),
            "tabId": tab, "leafId": new_id(), "prompt": with.prompt,
        });
        if let Some(group) = self.current_group(&workspace) {
            params["groupId"] = json!(group);
        }
        if let Some((command, env)) = with.after {
            params["after"] = json!(command);
            params["env"] = env.clone();
        }
        if let Some(command) = with.before {
            params["after"] = json!(command);
        }
        if with.env.is_object() {
            params["env"] = with.env;
        }
        if with.first {
            params["index"] = json!(0);
        }
        if let Some(label) = with.label {
            params["quickCommandLabel"] = json!(label);
        }
        with.runs.write(&mut params);
        params["resume"] = json!(with.resume);
        params["fork"] = json!(with.fork);
        if self.workspace.as_ref() == Some(&workspace) {
            self.wanted = Some(tab);
        }
        let name = name(agent);
        self.client
            .call("agent.launch", params, move |desk, started| {
                if let Err(error) = started {
                    let said = desk.say("没有启动成功", "did not start");
                    desk.complain(format!("{name} {said}: {error}"));
                }
            });
    }

    pub(super) fn open_launch_options(&mut self, agent: &str, group: String) {
        self.need_models(agent);
        self.uncover();
        self.launch_modal = Some(LaunchOptionsModal {
            group,
            agent: agent.to_owned(),
            prompt: String::new(),
            runs: Runs::default(),
        });
    }

    fn submit_launch_options(&mut self, in_chat: bool) {
        let Some(modal) = self.launch_modal.take() else {
            return;
        };
        if !modal.group.is_empty() {
            self.focus_group(&modal.group);
        }
        let mut runs = modal.runs;
        runs.in_chat = Some(in_chat);
        self.open_agent(
            &modal.agent,
            Start {
                prompt: modal.prompt.trim(),
                runs,
                ..Default::default()
            },
        );
    }

    pub(super) fn launch_options_layer(&self) -> Option<Element> {
        let modal = self.launch_modal.as_ref()?;
        let theme = &self.theme;
        let agent = &modal.agent;
        let label = name(agent);
        let title = if self.chinese {
            format!("带设置启动 {label}")
        } else {
            format!("Start {label} with Options")
        };
        let hint = if self.chinese {
            format!("想让 {label} 做什么？（留空直接启动）")
        } else {
            format!("What should {label} do? (leave blank to just start)")
        };
        let mut prompt = typed(theme, &modal.prompt, &hint);
        prompt.multiline = true;
        prompt.focused = true;
        prompt.changed = Some(hears(|desk: &mut Self, text| {
            if let Some(m) = desk.launch_modal.as_mut() {
                m.prompt = text;
            }
        }));
        let prefers_chat = self.prefers_chat(agent);
        let can_chat = self.chatting.contains(agent);
        prompt.key = Some(Rc::new(move |key| match key {
            Key::Escape => {
                super::enter(Desk::uncover);
                true
            }
            Key::Enter {
                command: true,
                shift: false,
                option: false,
            } => {
                let target = if can_chat { !prefers_chat } else { false };
                super::enter(move |desk| desk.submit_launch_options(target));
                true
            }
            _ => false,
        }));

        let mut choosers: Vec<Element> = Vec::new();
        if self.has_models(agent) {
            let now = (modal.runs.model.clone(), modal.runs.effort.clone());
            let change: Rc<super::settings::ChangeModel> = Rc::new(|desk, key, val| {
                if let Some(m) = desk.launch_modal.as_mut() {
                    match key {
                        "model" => (m.runs.model, m.runs.effort) = (val, None),
                        _ => m.runs.effort = val,
                    }
                }
            });
            choosers.extend(self.model_choosers(agent, now, super::settings::Offer::Once, &change));
        }
        choosers.push(self.permission_picker(
            "launch permission",
            (agent, prefers_chat),
            modal.runs.permission.as_deref(),
            |desk, mode| {
                if let Some(m) = desk.launch_modal.as_mut() {
                    m.runs.permission = mode.map(ToOwned::to_owned);
                }
            },
        ));

        let mut foot = vec![
            space(),
            button(
                theme,
                self.say("取消", "Cancel"),
                Kind::Quiet,
                on(Desk::uncover),
            ),
        ];
        if can_chat {
            let term_kind = if prefers_chat {
                Kind::Secondary
            } else {
                Kind::Primary
            };
            let chat_kind = if prefers_chat {
                Kind::Primary
            } else {
                Kind::Secondary
            };
            foot.push(button(
                theme,
                self.say("启动终端", "Launch terminal"),
                term_kind,
                on(|desk| desk.submit_launch_options(false)),
            ));
            foot.push(button(
                theme,
                self.say("启动聊天", "Launch chat"),
                chat_kind,
                on(|desk| desk.submit_launch_options(true)),
            ));
        } else {
            foot.push(button(
                theme,
                self.say("启动终端", "Launch terminal"),
                Kind::Primary,
                on(|desk| desk.submit_launch_options(false)),
            ));
        }

        let panel = column([
            row([
                sign(theme, agent, 16.0),
                words(title, 15.0, theme.foreground).semibold().grow(),
                symbol(theme, "xmark", self.say("关闭", "Close"), on(Desk::uncover)),
            ])
            .gap(8.0),
            words(
                self.say(
                    "仅用于此次会话，不会更改你的默认设置。",
                    "Used once for this session; your defaults stay unchanged.",
                ),
                12.0,
                theme.muted_foreground,
            ),
            boxed(
                theme,
                field(prompt)
                    .name("launch prompt")
                    .min_height(68.0)
                    .max_height(160.0),
            ),
            row(choosers).gap(8.0).wrap(),
            row(foot).gap(8.0).pad(4.0, 0.0, 0.0, 0.0),
        ])
        .name("launch options dialog")
        .gap(10.0)
        .width(460.0)
        .padding(18.0);
        Some(floating(theme, "launch options modal", panel))
    }

    /// What can be opened in a new tab of a group.
    pub(super) fn new_tab_menu(&self, group: &str) -> Rc<dyn Fn() -> Vec<Item>> {
        let group = group.to_owned();
        menu(move |desk| {
            // For the next time it is opened.
            super::enter(Desk::look_for_agents);
            let g_search = group.clone();
            let search = item(
                desk.say(
                    "搜索标签页、文件、网址和智能体…",
                    "Search tabs, files, URLs, agents…",
                ),
                move |desk| desk.open_new_tab_search(g_search.clone()),
            )
            .symbol("magnifyingglass");
            let here_session = group.clone();
            let new_session = item(desk.say("新建会话", "New Session"), move |desk| {
                if let Some(ws) = desk.workspace.clone() {
                    desk.new_workspace_session(&ws, Some(&here_session));
                }
            })
            .symbol("square.and.pencil")
            .shortcut(desk.keymap.of("tab.newSession"));
            let here = group.clone();
            let terminal = item(desk.say("新建终端", "New Terminal"), move |desk| {
                desk.focus_group(&here);
                desk.new_terminal();
            });
            let terminal = terminal.symbol("terminal");
            let here_md = group.clone();
            let new_md = item(desk.say("新建 Markdown", "New Markdown"), move |desk| {
                desk.focus_group(&here_md);
                desk.new_markdown();
            })
            .symbol("doc.text")
            .shortcut(desk.keymap.of("tab.newMarkdown"));
            let here_omd = group.clone();
            let open_md = item(
                desk.say("打开 Markdown…", "Open Markdown…"),
                move |desk| {
                    desk.focus_group(&here_omd);
                    desk.open_markdown_files();
                },
            )
            .symbol("folder")
            .shortcut(desk.keymap.of("tab.openMarkdown"));
            let mut items: Vec<Item> = vec![
                search.into(),
                Item::Line,
                new_session.into(),
                terminal.shortcut(desk.keymap.of("tab.newTerminal")).into(),
                new_md.into(),
                open_md.into(),
                Item::Line,
            ];
            if desk.installed.is_empty() {
                let title = desk.say("没有找到 Agent，重新检测", "No Agent Found, Look Again");
                let again = item(title, Desk::look_for_agents_again);
                items.push(again.symbol("arrow.clockwise").into());
                items.push(Item::Line);
                items.push(
                    item(
                        desk.say("添加快捷命令…", "Add Quick Command…"),
                        Desk::open_new_quick_command,
                    )
                    .symbol("bolt")
                    .into(),
                );
                items.push(
                    item(desk.say("智能体设置…", "Agent Settings…"), |desk| {
                        desk.open_settings(super::settings::Page::Agents);
                    })
                    .symbol("gearshape")
                    .into(),
                );
                return items;
            }
            let first = desk.default_agent();
            // The way the user likes comes first, the other one in a menu of its own.
            let (mut usual, mut other, mut with_opts) = (Vec::new(), Vec::new(), Vec::new());
            for kind in &desk.installed {
                let chats = desk.prefers_chat(kind);
                let open = |as_chat: bool| {
                    let (own, here) = (kind.clone(), group.clone());
                    let open = item(name(kind), move |desk| {
                        desk.focus_group(&here);
                        if as_chat {
                            desk.new_chat(&own, "", None);
                        } else {
                            desk.start_agent(&own, Start::default());
                        }
                    });
                    open.art(art(kind))
                };
                let shortcut = if first.as_ref() == Some(kind) {
                    desk.keymap.of("tab.newAgent")
                } else {
                    desk.keymap.of(&format!("tab.newAgent.{kind}"))
                };
                usual.push(open(chats).shortcut(shortcut).into());
                if desk.chatting.contains(kind) {
                    other.push(open(!chats).into());
                }
                let (k_opt, g_opt) = (kind.clone(), group.clone());
                with_opts.push(
                    item(name(kind), move |desk| {
                        desk.open_launch_options(&k_opt, g_opt.clone());
                    })
                    .art(art(kind))
                    .into(),
                );
            }
            items.extend(usual);
            items.push(Item::Line);
            items.push(Item::Group {
                title: desk.say("带设置启动…", "Start with Options…").into(),
                items: with_opts,
            });
            let is_chat = desk.settings["agentDefaultSurface"] == "chat";
            if !other.is_empty() {
                let title = if is_chat {
                    desk.say("在终端中打开", "Open in a Terminal")
                } else {
                    desk.say("用聊天打开", "Open as a Chat")
                };
                items.push(Item::Group {
                    title: title.into(),
                    items: other,
                });
            }
            items.push(desk.default_menu(first.as_deref(), is_chat));
            items.push(Item::Line);
            items.push(
                item(
                    desk.say("添加快捷命令…", "Add Quick Command…"),
                    Desk::open_new_quick_command,
                )
                .symbol("bolt")
                .into(),
            );
            items.push(
                item(desk.say("智能体设置…", "Agent Settings…"), |desk| {
                    desk.open_settings(super::settings::Page::Agents);
                })
                .symbol("gearshape")
                .into(),
            );
            items
        })
    }

    /// Chooses which agent a new tab and new workspaces open, and how.
    fn default_menu(&self, first: Option<&str>, is_chat: bool) -> Item {
        let agents = self.installed.iter().map(|kind| {
            let own = kind.clone();
            let choose = item(name(kind), move |desk| {
                desk.change_settings(json!({ "defaultTuiAgent": own }));
                desk.look_for_agents();
            });
            let choose = choose.art(art(kind));
            choose.checked(first == Some(kind.as_str())).into()
        });
        let mut items: Vec<Item> = agents.collect();
        items.push(Item::Heading(self.say("打开方式", "Opens in").into()));
        for (surface, sign, title) in [
            ("chat", "bubble.left", self.say("聊天", "A Chat")),
            ("terminal", "terminal", self.say("终端", "A Terminal")),
        ] {
            let choose = item(title, move |desk| {
                desk.change_settings(json!({ "agentDefaultSurface": surface }));
            });
            let is_it = is_chat == (surface == "chat");
            items.push(choose.symbol(sign).checked(is_it).into());
        }
        Item::Group {
            title: self.say("默认 Agent", "Default Agent").into(),
            items,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_an_agent_does() {
        let mut said = json!({
            "paneKey": "t:l", "worktreeId": "p::/w", "agentType": "claude", "state": "waiting",
            "prompt": "\n# 修一下**登录**\n再跑测试", "toolName": "Bash", "toolInput": "npm test",
            "lastAssistantMessage": "- 好了", "stateStartedAt": 5,
        });
        let (pane, agent) = Agent::read(&said).unwrap();
        assert_eq!((pane.as_str(), agent.work), ("t:l", Work::Waiting));
        assert_eq!(
            (agent.title().as_str(), agent.said.as_str()),
            ("修一下登录", "Bash: npm test")
        );
        said["interactivePrompt"] = json!("{\"questions\":[{\"question\":\"哪个库？\"}]}");
        assert_eq!(Agent::read(&said).unwrap().1.said, "哪个库？");
        said["state"] = json!("done");
        assert_eq!(Agent::read(&said).unwrap().1.said, "好了");
        said["state"] = json!("starting");
        assert_eq!(Agent::read(&said), None);
    }

    #[test]
    fn knows_every_agent_there_is() {
        let all = include_str!("../backend/defaults/agents.json");
        let all: Vec<Value> = serde_json::from_str(all).unwrap();
        for agent in &all {
            let id = agent["id"].as_str().unwrap();
            assert!(drawing(id).is_some(), "{id} has no picture");
            assert_eq!(name(id), agent["name"]);
        }
        assert_eq!(name("newcomer"), "Newcomer");
    }

    #[test]
    fn asks_for_a_model_without_the_effort_of_another() {
        let asked = |model: Option<&str>, effort: Option<&str>| {
            let runs = Runs {
                model: model.map(Into::into),
                effort: effort.map(Into::into),
                in_chat: None,
                permission: None,
            };
            let mut request = json!({});
            runs.write(&mut request);
            request
        };
        assert_eq!(asked(None, None), json!({}));
        assert_eq!(asked(None, Some("low")), json!({ "effort": "low" }));
        let model = json!({ "model": "m", "effort": null });
        assert_eq!(asked(Some("m"), None), model);
    }

    #[test]
    fn tells_a_topic_from_a_state() {
        let says = |title: &str| says_more(title, "claude", Some("demo"));
        assert!(says("修登录") && says("Demo of the login"));
        assert!(!says("Claude Code") && !says("claude") && !says("demo"));
        assert!(!says("Working… (demo)") && !says("Action Required (demo)"));
    }
}
