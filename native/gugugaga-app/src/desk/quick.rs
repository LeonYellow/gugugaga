//! User-configured quick commands (`terminalQuickCommands`): one-click terminal commands or agent prompts.

use gugugaga_kit::element::*;
use gugugaga_kit::menu::Item;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::rc::Rc;

use super::agents::{self, Start};
use super::palette::Goal;
use super::parts::*;
use super::settings::Page;
use super::Desk;
use crate::backend::new_id;

const MAX_LABEL: usize = 80;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuickScope {
    Global,
    Repo(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuickBody {
    Terminal { command: String, append_enter: bool },
    Agent { agent: String, prompt: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickCommand {
    pub id: String,
    pub label: String,
    pub scope: QuickScope,
    pub body: QuickBody,
}

impl QuickCommand {
    pub fn read(value: &Value) -> Option<Self> {
        let id = value["id"].as_str()?.trim();
        let label = value["label"].as_str()?.trim();
        if id.is_empty() || label.is_empty() {
            return None;
        }
        let scope = match value["scope"]["type"].as_str() {
            Some("repo") => match value["scope"]["repoId"].as_str().map(str::trim) {
                Some(repo) if !repo.is_empty() => QuickScope::Repo(repo.to_owned()),
                _ => QuickScope::Global,
            },
            _ => QuickScope::Global,
        };
        let body = match value["action"].as_str() {
            Some("agent-prompt") => {
                let agent = value["agent"].as_str()?.trim();
                let prompt = value["prompt"].as_str().unwrap_or_default();
                if agent.is_empty() || prompt.trim().is_empty() {
                    return None;
                }
                QuickBody::Agent {
                    agent: agent.to_owned(),
                    prompt: prompt.to_owned(),
                }
            }
            _ => {
                let command = value["command"].as_str().unwrap_or_default();
                if command.trim().is_empty() {
                    return None;
                }
                QuickBody::Terminal {
                    command: command.to_owned(),
                    append_enter: value["appendEnter"].as_bool().unwrap_or(true),
                }
            }
        };
        Some(Self {
            id: id.to_owned(),
            label: label.chars().take(MAX_LABEL).collect(),
            scope,
            body,
        })
    }

    pub fn write(&self) -> Value {
        let scope = match &self.scope {
            QuickScope::Global => json!({ "type": "global" }),
            QuickScope::Repo(repo_id) => json!({ "type": "repo", "repoId": repo_id }),
        };
        match &self.body {
            QuickBody::Terminal {
                command,
                append_enter,
            } => json!({
                "id": self.id,
                "label": self.label,
                "action": "terminal-command",
                "command": command,
                "appendEnter": append_enter,
                "scope": scope,
            }),
            QuickBody::Agent { agent, prompt } => json!({
                "id": self.id,
                "label": self.label,
                "action": "agent-prompt",
                "agent": agent,
                "prompt": prompt,
                "scope": scope,
            }),
        }
    }
}

/// The commands with one of them changed, added or taken out. Those that cannot be read here stay
/// as they are.
fn replaced(all: &[Value], id: &str, new: Option<&QuickCommand>) -> Vec<Value> {
    let is_it = |it: &Value| it["id"].as_str().map(str::trim) == Some(id);
    let known = all.iter().any(is_it);
    let kept = all.iter().filter_map(|it| match new {
        _ if !is_it(it) => Some(it.clone()),
        new => new.map(QuickCommand::write),
    });
    let added = new.filter(|_| !known).map(QuickCommand::write);
    kept.chain(added).collect()
}

/// Flattens a multi-line terminal command into one shell line separated by `; `.
pub fn flatten_command(raw: &str) -> String {
    raw.split(['\r', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("; ")
}

#[derive(Clone, Debug)]
struct QuickDraft {
    editing_id: Option<String>,
    label: String,
    is_agent: bool,
    command: String,
    append_enter: bool,
    agent: String,
    prompt: String,
    /// `None` for global scope, `Some(repo_id)` for project scope.
    repo_id: Option<String>,
    /// The keyboard is in the command or the prompt and not in the label.
    in_body: bool,
    error: Option<String>,
}

pub struct QuickState {
    recent_by_group: HashMap<String, String>,
    draft: Option<QuickDraft>,
    scope_filter: String,
    search: String,
}

impl Default for QuickState {
    fn default() -> Self {
        Self {
            recent_by_group: HashMap::new(),
            draft: None,
            scope_filter: "all".into(),
            search: String::new(),
        }
    }
}

impl QuickState {
    pub fn has_modal(&self) -> bool {
        self.draft.is_some()
    }

    pub fn close_modal(&mut self) {
        self.draft = None;
    }
}

impl Desk {
    pub(super) fn all_quick_commands(&self) -> Vec<QuickCommand> {
        self.settings["terminalQuickCommands"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(QuickCommand::read)
            .collect()
    }

    fn current_project_id(&self) -> Option<String> {
        self.current_space()
            .map(|s| s.project.clone())
            .filter(|id| !id.starts_with("group:"))
    }

    /// Project commands first, then global commands.
    pub(super) fn scoped_quick_commands(&self) -> (Vec<QuickCommand>, Vec<QuickCommand>) {
        let project = self.current_project_id();
        let (mut repo, mut global) = (Vec::new(), Vec::new());
        for cmd in self.all_quick_commands() {
            match &cmd.scope {
                QuickScope::Repo(id) if project.as_deref() == Some(id.as_str()) => repo.push(cmd),
                QuickScope::Global => global.push(cmd),
                _ => {}
            }
        }
        (repo, global)
    }

    pub(super) fn visible_quick_commands(&self) -> Vec<QuickCommand> {
        let (mut repo, global) = self.scoped_quick_commands();
        repo.extend(global);
        repo
    }

    fn save_quick_command(&mut self, id: &str, new: Option<&QuickCommand>) {
        let all = self.settings["terminalQuickCommands"].as_array();
        let all = replaced(all.map_or(&[], Vec::as_slice), id, new);
        self.change_settings(json!({ "terminalQuickCommands": all }));
    }

    fn default_quick_agent(&self) -> String {
        self.default_agent()
            .or_else(|| self.installed.first().cloned())
            .unwrap_or_else(|| "claude".into())
    }

    pub(super) fn open_new_quick_command(&mut self) {
        let repo_id = self.current_project_id();
        let agent = self.default_quick_agent();
        self.uncover();
        self.quick.draft = Some(QuickDraft {
            editing_id: None,
            label: String::new(),
            is_agent: false,
            command: String::new(),
            append_enter: true,
            agent,
            prompt: String::new(),
            repo_id,
            in_body: false,
            error: None,
        });
    }

    fn open_edit_quick_command(&mut self, cmd: QuickCommand) {
        let fallback_agent = self.default_quick_agent();
        let (is_agent, command, append_enter, agent, prompt) = match cmd.body {
            QuickBody::Terminal {
                command,
                append_enter,
            } => (false, command, append_enter, fallback_agent, String::new()),
            QuickBody::Agent { agent, prompt } => (true, String::new(), true, agent, prompt),
        };
        let repo_id = match cmd.scope {
            QuickScope::Global => None,
            QuickScope::Repo(id) => Some(id),
        };
        self.uncover();
        self.quick.draft = Some(QuickDraft {
            editing_id: Some(cmd.id),
            label: cmd.label,
            is_agent,
            command,
            append_enter,
            agent,
            prompt,
            repo_id,
            in_body: false,
            error: None,
        });
    }

    pub(super) fn submit_quick_draft(&mut self) {
        let empty_label = self.say("请填写命令名称", "Enter a command label");
        let empty_body = self.say("请填写命令或提示词内容", "Enter a command or prompt");
        let Some(draft) = self.quick.draft.clone() else {
            return;
        };
        let label: String = draft.label.trim().chars().take(MAX_LABEL).collect();
        if label.is_empty() {
            if let Some(d) = self.quick.draft.as_mut() {
                (d.error, d.in_body) = (Some(empty_label.into()), false);
            }
            return;
        }
        let body = if draft.is_agent {
            let prompt = draft.prompt.trim().to_owned();
            if prompt.is_empty() {
                if let Some(d) = self.quick.draft.as_mut() {
                    (d.error, d.in_body) = (Some(empty_body.into()), true);
                }
                return;
            }
            QuickBody::Agent {
                agent: draft.agent,
                prompt,
            }
        } else {
            let command = draft.command.trim().to_owned();
            if command.is_empty() {
                if let Some(d) = self.quick.draft.as_mut() {
                    (d.error, d.in_body) = (Some(empty_body.into()), true);
                }
                return;
            }
            QuickBody::Terminal {
                command,
                append_enter: draft.append_enter,
            }
        };
        let scope = match draft.repo_id {
            Some(id) if !id.is_empty() => QuickScope::Repo(id),
            _ => QuickScope::Global,
        };
        let id = draft.editing_id.unwrap_or_else(new_id);
        let command = QuickCommand {
            id: id.clone(),
            label,
            scope,
            body,
        };
        self.save_quick_command(&id, Some(&command));
        self.quick.draft = None;
    }

    pub(super) fn open_quick_commands_menu(&mut self) {
        if self.visible_quick_commands().is_empty() {
            self.open_new_quick_command();
        } else {
            self.open_palette_quick();
        }
    }

    pub(super) fn run_quick_in_new_tab(&mut self, group: Option<String>, cmd: QuickCommand) {
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        let target_group = group.or_else(|| self.current_group(&workspace));
        if let Some(ref g) = target_group {
            self.quick.recent_by_group.insert(g.clone(), cmd.id.clone());
            self.focus_group(g);
        }
        match cmd.body {
            QuickBody::Terminal { command, .. } => {
                let flattened = flatten_command(&command);
                let (tab, leaf) = (new_id(), new_id());
                let create = json!({
                    "type": "createTerminalTab",
                    "workspace": workspace,
                    "tabId": tab,
                    "leafId": leaf,
                    "groupId": target_group,
                    "quickCommandLabel": cmd.label,
                });
                self.wanted = Some(tab.clone());
                let params = json!({
                    "worktree": format!("id:{workspace}"),
                    "windowTab": true,
                    "command": flattened,
                    "tabId": tab,
                    "leafId": leaf,
                    "windowTabCreate": create,
                });
                self.client.call("terminal.create", params, |desk, made| {
                    if let Err(error) = made {
                        desk.complain(error);
                    }
                });
            }
            QuickBody::Agent { agent, prompt } => {
                self.open_agent(
                    &agent,
                    Start {
                        prompt: &prompt,
                        label: Some(&cmd.label),
                        ..Start::default()
                    },
                );
            }
        }
    }

    pub(super) fn run_quick_in_pane(&mut self, leaf: &str, cmd: QuickCommand) {
        match cmd.body {
            QuickBody::Terminal {
                command,
                append_enter,
            } => {
                let flattened = flatten_command(&command);
                self.run_in_terminal(leaf, &flattened, append_enter);
            }
            QuickBody::Agent { .. } => {
                self.run_quick_in_new_tab(None, cmd);
            }
        }
    }

    fn recent_quick_for_group(&self, group: &str) -> Option<QuickCommand> {
        let all = self.visible_quick_commands();
        if all.is_empty() {
            return None;
        }
        if let Some(id) = self.quick.recent_by_group.get(group) {
            if let Some(found) = all.iter().find(|it| &it.id == id) {
                return Some(found.clone());
            }
        }
        all.into_iter().next()
    }

    pub(super) fn quick_tab_bar_button(&self, group: &str) -> Option<Element> {
        let first = self.recent_quick_for_group(group)?;
        let theme = &self.theme;
        let run_group = group.to_owned();
        let run_cmd = first.clone();
        let label = first.label.clone();
        let tip = if self.chinese {
            format!("运行快捷命令：{label}")
        } else {
            format!("Run quick command: {label}")
        };
        let run = row([
            icon("play.fill", 9.0, theme.foreground),
            words(&label, 11.5, theme.foreground).lines(1),
        ])
        .name("quick-run")
        .hint(tip)
        .gap(5.0)
        .height(22.0)
        .max_width(136.0)
        .pad(0.0, 6.0, 0.0, 8.0)
        .hover(theme.accent)
        .on_click(on(move |desk| {
            desk.run_quick_in_new_tab(Some(run_group.clone()), run_cmd.clone());
        }));
        let menu_group = group.to_owned();
        let drop = row([icon("chevron.down", 9.0, theme.muted_foreground)])
            .name("quick-menu")
            .hint(self.say("选择快捷命令", "Choose quick command"))
            .justify(Align::Center)
            .size(20.0, 22.0)
            .hover(theme.accent)
            .opens(menu(move |desk| desk.quick_tab_menu(&menu_group)));
        Some(
            row([run, upright_line(theme.border), drop])
                .height(22.0)
                .radius(6.0)
                .clip()
                .border(theme.border),
        )
    }

    fn quick_menu_item(
        &self,
        cmd: QuickCommand,
        group: Option<String>,
        leaf: Option<String>,
    ) -> Item {
        let (symbol, about) = match &cmd.body {
            QuickBody::Terminal {
                command,
                append_enter,
            } => {
                let preview = flatten_command(command);
                let about = if leaf.is_some() && !*append_enter {
                    format!("{} · {preview}", self.say("插入", "Insert"))
                } else {
                    preview
                };
                ("terminal", about)
            }
            QuickBody::Agent { agent, prompt } => {
                let who = agents::name(agent);
                let first = prompt.lines().next().unwrap_or_default().trim();
                ("sparkles", format!("{who} · {first}"))
            }
        };
        let label = cmd.label.clone();
        item(label, move |desk| match &leaf {
            Some(leaf) => desk.run_quick_in_pane(leaf, cmd.clone()),
            None => desk.run_quick_in_new_tab(group.clone(), cmd.clone()),
        })
        .symbol(symbol)
        .about(about)
        .into()
    }

    fn quick_tab_menu(&self, group: &str) -> Vec<Item> {
        self.build_quick_menu(Some(group.to_owned()), None)
    }

    pub(super) fn quick_pane_menu(&self, leaf: &str) -> Vec<Item> {
        self.build_quick_menu(None, Some(leaf.to_owned()))
    }

    fn build_quick_menu(&self, group: Option<String>, leaf: Option<String>) -> Vec<Item> {
        let (repo, global) = self.scoped_quick_commands();
        let mut items = Vec::new();
        if !repo.is_empty() {
            items.push(Item::Heading(self.say("当前项目", "This Project").into()));
            for cmd in repo {
                items.push(self.quick_menu_item(cmd, group.clone(), leaf.clone()));
            }
        }
        if !global.is_empty() {
            if !items.is_empty() {
                items.push(Item::Line);
            }
            items.push(Item::Heading(self.say("全局", "Global").into()));
            for cmd in global {
                items.push(self.quick_menu_item(cmd, group.clone(), leaf.clone()));
            }
        }
        if !items.is_empty() {
            items.push(Item::Line);
        }
        items.push(
            item(
                self.say("添加快捷命令…", "Add Quick Command…"),
                Desk::open_new_quick_command,
            )
            .symbol("plus")
            .into(),
        );
        items.push(
            item(
                self.say("管理快捷命令…", "Manage Quick Commands…"),
                |desk| desk.open_settings(Page::Quick),
            )
            .symbol("slider.horizontal.3")
            .into(),
        );
        items
    }

    pub(super) fn quick_goals(&self) -> Vec<Goal> {
        let theme = &self.theme;
        self.visible_quick_commands()
            .into_iter()
            .map(|cmd| {
                let (sign, detail, words) = match &cmd.body {
                    QuickBody::Terminal { command, .. } => {
                        let flat = flatten_command(command);
                        (
                            icon("play.circle", 14.0, theme.muted_foreground),
                            flat.clone(),
                            format!("quick terminal {flat}"),
                        )
                    }
                    QuickBody::Agent { agent, prompt } => (
                        agents::sign(theme, agent, 14.0),
                        prompt.lines().next().unwrap_or_default().to_owned(),
                        format!("quick agent {} {prompt}", agents::name(agent)),
                    ),
                };
                let tail = match &cmd.scope {
                    QuickScope::Global => self.say("全局", "Global"),
                    QuickScope::Repo(_) => self.say("项目", "Project"),
                }
                .into();
                let key = format!("quick-{}", cmd.id);
                let title = cmd.label.clone();
                Goal {
                    key,
                    sign,
                    title,
                    detail,
                    words,
                    tail,
                    go: Rc::new(move |desk| desk.run_quick_in_new_tab(None, cmd.clone())),
                }
            })
            .collect()
    }

    // ---- settings panel ----

    pub(super) fn quick_settings_part(&self) -> Element {
        let theme = &self.theme;
        let all = self.all_quick_commands();
        let filter = self.quick.scope_filter.as_str();
        let query = self.quick.search.trim().to_lowercase();
        let filtered: Vec<QuickCommand> = all
            .into_iter()
            .filter(|cmd| match filter {
                "global" => matches!(cmd.scope, QuickScope::Global),
                "all" => true,
                repo => matches!(&cmd.scope, QuickScope::Repo(id) if id == repo),
            })
            .filter(|cmd| {
                if query.is_empty() {
                    return true;
                }
                let body = match &cmd.body {
                    QuickBody::Terminal { command, .. } => command.as_str(),
                    QuickBody::Agent { prompt, .. } => prompt.as_str(),
                };
                cmd.label.to_lowercase().contains(&query) || body.to_lowercase().contains(&query)
            })
            .collect();
        let scope_label = match filter {
            "all" => self.say("全部作用域", "All Scopes").to_owned(),
            "global" => self.say("仅全局", "Global Only").to_owned(),
            id => self
                .projects
                .iter()
                .find(|p| p.id == id)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| id.to_owned()),
        };
        let scope_chooser = chooser(
            theme,
            "quick-scope-filter",
            vec![words(scope_label, 12.5, theme.foreground).shrink()],
            menu(|desk| {
                let mut items = vec![
                    item(desk.say("全部作用域", "All Scopes"), |desk| {
                        desk.quick.scope_filter = "all".into();
                    })
                    .checked(desk.quick.scope_filter == "all")
                    .into(),
                    item(desk.say("仅全局", "Global Only"), |desk| {
                        desk.quick.scope_filter = "global".into();
                    })
                    .checked(desk.quick.scope_filter == "global")
                    .into(),
                ];
                let git_projects: Vec<_> = desk.projects.iter().filter(|p| !p.folder).collect();
                if !git_projects.is_empty() {
                    items.push(Item::Line);
                    for p in git_projects {
                        let id = p.id.clone();
                        items.push(
                            item(p.name.clone(), move |desk| {
                                desk.quick.scope_filter = id.clone();
                            })
                            .checked(desk.quick.scope_filter == p.id)
                            .into(),
                        );
                    }
                }
                items
            }),
        );
        let mut search = typed(
            theme,
            &self.quick.search,
            self.say("筛选快捷命令", "Filter commands"),
        );
        search.changed = Some(hears(|desk, text| desk.quick.search = text));
        let add = button(
            theme,
            self.say("添加命令", "Add Command"),
            Kind::Primary,
            on(Desk::open_new_quick_command),
        );
        let toolbar = row([scope_chooser, boxed(theme, field(search)).grow(), add])
            .gap(8.0)
            .pad(10.0, 14.0, 10.0, 14.0);
        let mut rows = vec![toolbar];
        if filtered.is_empty() {
            rows.push(self.settings_row(
                self.say("还没有快捷命令", "No quick commands yet"),
                self.say(
                    "添加后可从标签栏、终端右键菜单或命令面板一键运行。",
                    "Add commands to run them in one click from the tab bar, terminal menu, or palette.",
                ),
                vec![],
            ));
        } else {
            for cmd in filtered {
                let badge = match &cmd.body {
                    QuickBody::Terminal { append_enter, .. } => if *append_enter {
                        self.say("终端 · 回车", "Terminal · Run")
                    } else {
                        self.say("终端 · 插入", "Terminal · Insert")
                    }
                    .to_owned(),
                    QuickBody::Agent { agent, .. } => format!("Agent · {}", agents::name(agent)),
                };
                let scope_tag = match &cmd.scope {
                    QuickScope::Global => self.say("全局", "Global").to_owned(),
                    QuickScope::Repo(id) => self
                        .projects
                        .iter()
                        .find(|p| &p.id == id)
                        .map(|p| p.name.clone())
                        .unwrap_or_else(|| self.say("项目", "Project").to_owned()),
                };
                let preview = match &cmd.body {
                    QuickBody::Terminal { command, .. } => flatten_command(command),
                    QuickBody::Agent { prompt, .. } => {
                        prompt.lines().next().unwrap_or_default().to_owned()
                    }
                };
                let about = format!("{badge} · {scope_tag}\n{preview}");
                let copy_text = match &cmd.body {
                    QuickBody::Terminal { command, .. } => command.clone(),
                    QuickBody::Agent { prompt, .. } => prompt.clone(),
                };
                let edit_cmd = cmd.clone();
                let del_id = cmd.id.clone();
                let controls = vec![
                    symbol(
                        theme,
                        "doc.on.doc",
                        self.say("复制内容", "Copy"),
                        on(move |_| gugugaga_kit::clipboard::write(&copy_text)),
                    ),
                    symbol(
                        theme,
                        "pencil",
                        self.say("编辑", "Edit"),
                        on(move |desk| desk.open_edit_quick_command(edit_cmd.clone())),
                    ),
                    symbol(
                        theme,
                        "trash",
                        self.say("删除", "Delete"),
                        on(move |desk| desk.save_quick_command(&del_id, None)),
                    ),
                ];
                rows.push(self.settings_row(&cmd.label, &about, controls));
            }
        }
        self.settings_part("", rows)
    }

    // ---- add / edit modal ----

    pub(super) fn quick_modal_layer(&self) -> Option<Element> {
        let draft = self.quick.draft.as_ref()?;
        let theme = &self.theme;
        let heading = if draft.editing_id.is_some() {
            self.say("编辑快捷命令", "Edit Quick Command")
        } else {
            self.say("添加快捷命令", "Add Quick Command")
        };
        let mut label_field = typed(
            theme,
            &draft.label,
            self.say("命令名称（例如：运行测试）", "Label (e.g. Run tests)"),
        );
        label_field.focused = !draft.in_body;
        label_field.key = Some(Rc::new(|key| quick_key(key, false)));
        label_field.changed = Some(hears(|desk, text: String| {
            if let Some(d) = desk.quick.draft.as_mut() {
                d.label = text.chars().take(MAX_LABEL).collect();
                d.error = None;
            }
        }));
        let mode_pill = |active: bool, title: &'static str, is_agent: bool| {
            row([words(
                title,
                12.5,
                if active {
                    theme.primary_foreground
                } else {
                    theme.foreground
                },
            )
            .medium()])
            .name(title)
            .justify(Align::Center)
            .height(28.0)
            .pad_x(12.0)
            .radius(7.0)
            .background(if active {
                theme.primary
            } else {
                theme.secondary
            })
            .on_click(on(move |desk| {
                if let Some(d) = desk.quick.draft.as_mut() {
                    (d.is_agent, d.error) = (is_agent, None);
                    d.in_body = !d.label.is_empty();
                }
            }))
        };
        let scope_text = match &draft.repo_id {
            None => self
                .say("全局（所有项目可用）", "Global (all projects)")
                .to_owned(),
            Some(id) => self
                .projects
                .iter()
                .find(|p| &p.id == id)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| id.clone()),
        };
        let scope_picker = chooser(
            theme,
            "quick-draft-scope",
            vec![words(scope_text, 12.5, theme.foreground).shrink()],
            menu(|desk| {
                let current = desk.quick.draft.as_ref().and_then(|d| d.repo_id.clone());
                let mut items = vec![item(
                    desk.say("全局（所有项目可用）", "Global (all projects)"),
                    |desk| {
                        if let Some(d) = desk.quick.draft.as_mut() {
                            d.repo_id = None;
                        }
                    },
                )
                .checked(current.is_none())
                .into()];
                let git_projects: Vec<_> = desk.projects.iter().filter(|p| !p.folder).collect();
                if !git_projects.is_empty() {
                    items.push(Item::Line);
                    for p in git_projects {
                        let id = p.id.clone();
                        let checked = current.as_deref() == Some(p.id.as_str());
                        items.push(
                            item(p.name.clone(), move |desk| {
                                if let Some(d) = desk.quick.draft.as_mut() {
                                    d.repo_id = Some(id.clone());
                                }
                            })
                            .checked(checked)
                            .into(),
                        );
                    }
                }
                items
            }),
        );
        let mut parts = vec![
            words(heading, 15.0, theme.foreground).semibold(),
            boxed(theme, field(label_field).name("quick-draft-label")),
            row([
                mode_pill(!draft.is_agent, self.say("终端命令", "Terminal"), false),
                mode_pill(
                    draft.is_agent,
                    self.say("Agent 提示词", "Agent Prompt"),
                    true,
                ),
                space(),
                scope_picker,
            ])
            .gap(8.0),
        ];
        if draft.is_agent {
            let agent_picker = chooser(
                theme,
                "quick-draft-agent",
                vec![
                    agents::sign(theme, &draft.agent, 13.0),
                    words(agents::name(&draft.agent), 12.5, theme.foreground).shrink(),
                ],
                menu(|desk| {
                    let current = desk
                        .quick
                        .draft
                        .as_ref()
                        .map(|d| d.agent.clone())
                        .unwrap_or_default();
                    let mut choices = desk.installed.clone();
                    if choices.is_empty() {
                        choices = vec!["claude".into(), "codex".into()];
                    }
                    choices
                        .into_iter()
                        .map(|kind| {
                            let pick = kind.clone();
                            item(agents::name(&kind), move |desk| {
                                if let Some(d) = desk.quick.draft.as_mut() {
                                    d.agent = pick.clone();
                                }
                            })
                            .art(agents::art(&kind))
                            .checked(current == kind)
                            .into()
                        })
                        .collect()
                }),
            );
            let mut prompt = typed(
                theme,
                &draft.prompt,
                self.say("给 Agent 的提示词…", "Prompt for the agent…"),
            );
            prompt.multiline = true;
            prompt.focused = draft.in_body;
            prompt.key = Some(Rc::new(|key| quick_key(key, true)));
            prompt.changed = Some(hears(|desk, text| {
                if let Some(d) = desk.quick.draft.as_mut() {
                    d.prompt = text;
                    d.error = None;
                }
            }));
            parts.push(
                row([
                    words(
                        self.say("运行 Agent", "Agent"),
                        12.5,
                        theme.muted_foreground,
                    ),
                    agent_picker,
                    space(),
                ])
                .gap(8.0),
            );
            parts.push(
                boxed(theme, field(prompt).name("quick-draft-prompt"))
                    .height(92.0)
                    .align(Align::Start),
            );
        } else {
            let mut cmd = typed(
                theme,
                &draft.command,
                self.say(
                    "输入命令（多行将自动用 ; 合并）",
                    "Command (multi-line joins with ;)",
                ),
            );
            cmd.mono = true;
            cmd.multiline = true;
            cmd.focused = draft.in_body;
            cmd.key = Some(Rc::new(|key| quick_key(key, true)));
            cmd.changed = Some(hears(|desk, text| {
                if let Some(d) = desk.quick.draft.as_mut() {
                    d.command = text;
                    d.error = None;
                }
            }));
            parts.push(
                boxed(theme, field(cmd).name("quick-draft-command"))
                    .height(92.0)
                    .align(Align::Start),
            );
            let check = row([
                icon(
                    if draft.append_enter {
                        "checkmark.square.fill"
                    } else {
                        "square"
                    },
                    14.0,
                    if draft.append_enter {
                        theme.primary
                    } else {
                        theme.muted_foreground
                    },
                ),
                words(
                    self.say(
                        "在终端右键菜单运行时自动回车执行（否则仅插入）",
                        "Press Enter automatically when run from terminal menu (otherwise insert only)",
                    ),
                    12.0,
                    theme.muted_foreground,
                ),
            ])
            .gap(6.0)
            .on_click(on(|desk| {
                if let Some(d) = desk.quick.draft.as_mut() {
                    d.append_enter = !d.append_enter;
                }
            }));
            parts.push(check);
        }
        if let Some(error) = &draft.error {
            parts.push(words(error, 12.5, theme.destructive).lines(3));
        }
        parts.push(
            row([
                space(),
                button(
                    theme,
                    self.say("取消", "Cancel"),
                    Kind::Quiet,
                    on(Desk::uncover),
                ),
                button(
                    theme,
                    self.say("保存", "Save"),
                    Kind::Primary,
                    on(Desk::submit_quick_draft),
                ),
            ])
            .gap(8.0),
        );
        let panel = column(parts).width(460.0).gap(12.0).padding(18.0);
        Some(floating(theme, "quick-modal", panel))
    }
}

/// In the command and the prompt Return begins a new line; there ⌘↩ saves.
fn quick_key(key: Key, in_body: bool) -> bool {
    match key {
        Key::Enter { .. } if !in_body => {
            super::enter(Desk::submit_quick_draft);
        }
        Key::Tab | Key::BackTab => super::enter(move |desk| {
            if let Some(draft) = desk.quick.draft.as_mut() {
                draft.in_body = !in_body;
            }
        }),
        Key::Escape => super::enter(Desk::uncover),
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flattens_multiline_commands_and_roundtrips_json() {
        assert_eq!(
            flatten_command("  cd web  \r\n\n  pnpm test \n"),
            "cd web; pnpm test"
        );
        assert_eq!(flatten_command("echo hi"), "echo hi");
        assert_eq!(flatten_command("   \n\r\n  "), "");

        let cmd = QuickCommand {
            id: "q1".into(),
            label: "Test".into(),
            scope: QuickScope::Repo("repo-1".into()),
            body: QuickBody::Terminal {
                command: "cd app\npnpm test".into(),
                append_enter: false,
            },
        };
        let encoded = cmd.write();
        assert_eq!(QuickCommand::read(&encoded), Some(cmd));

        let agent_cmd = QuickCommand {
            id: "q2".into(),
            label: "Review".into(),
            scope: QuickScope::Global,
            body: QuickBody::Agent {
                agent: "codex".into(),
                prompt: "Check diff".into(),
            },
        };
        let encoded = agent_cmd.write();
        assert_eq!(QuickCommand::read(&encoded), Some(agent_cmd));
    }
    #[test]
    fn changes_one_command_and_loses_none() {
        let unfinished = json!({ "id": "new", "label": "", "command": "ls", "later": 1 });
        let all = [
            json!({ "id": "a", "label": "A", "command": "a" }),
            unfinished.clone(),
        ];
        let mut command = QuickCommand::read(&all[0]).unwrap();
        command.label = "B".into();
        let changed = replaced(&all, "a", Some(&command));
        assert_eq!(changed[0]["label"], "B");
        assert_eq!(changed[1], unfinished);
        assert_eq!(
            replaced(&changed, "a", None),
            std::slice::from_ref(&unfinished)
        );
        command.id = "c".into();
        let added = replaced(&all, "c", Some(&command));
        assert_eq!((added.len(), &added[1]), (3, &unfinished));
    }
}
