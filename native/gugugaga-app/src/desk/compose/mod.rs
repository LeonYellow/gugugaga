//! A new workspace: what it is called, which agent begins in it, and with what.

mod agent;
mod making;
mod more;
pub mod start;

use gugugaga_kit::element::*;
use gugugaga_kit::menu::Item;
use serde_json::{json, Value};
use std::rc::Rc;

pub use self::making::Makings;
use self::more::Preset;
pub use self::start::Search;
use self::start::Sought;
use super::agents::{Runs, Start};
use super::model::{folder_project, Space};
use super::parts::*;
use super::settings::written;
use super::{Desk, Mode};
use crate::backend::{new_id, now};

/// How much of a script is shown before it runs.
const SCRIPT: usize = 14;

pub struct Draft {
    /// Or a group, for a workspace that is just a folder.
    project: String,
    /// Which folder that is, if not that of the group.
    folder: Option<String>,
    name: String,
    /// The first thing the agent is told.
    task: String,
    /// The branch or the commit it starts at if the user chose one, and where it does otherwise.
    base: Option<String>,
    usual_base: String,
    /// What a chosen branch is called here, and whether the workspace goes on with it instead of
    /// beginning one of its own.
    local: Option<String>,
    goes_on: bool,
    /// What its own branch is called, if not like the workspace.
    branch: String,
    note: String,
    /// Parts of the project it can be made of, and the one that was chosen.
    presets: Vec<Value>,
    preset: Option<usize>,
    writes_preset: Option<Preset>,
    /// What runs in a new workspace of the project, and what the user wants of that this time.
    setup: Value,
    runs_setup: Option<bool>,
    waits: Option<bool>,
    shows_setup: bool,
    agent: Option<String>,
    runs: Runs,
    /// The keyboard is in the task and not in the name.
    in_task: bool,
    /// It is made as soon as the commits of its pull request are here.
    busy: bool,
    error: Option<String>,
    /// The further choices are shown.
    more: bool,
    /// Another one is written after this.
    again: bool,
    /// The workspace it is made from, which it is shown below.
    parent: Option<String>,
}

impl Draft {
    fn is_for_pull(&self) -> bool {
        false
    }

    /// The branch it goes on with, instead of beginning one. A pull request brings its own.
    fn branch_to_go_on(&self) -> Option<&str> {
        let local = self.local.as_deref();
        local.filter(|_| self.goes_on && !self.is_for_pull())
    }

    /// The branch or the commit it begins at.
    fn beginning(&self) -> &str {
        self.base.as_deref().unwrap_or(&self.usual_base)
    }

    /// What it will be called, if that is known.
    fn shown_name(&self) -> Option<&str> {
        let local = self.branch_to_go_on();
        Some(self.name.trim()).filter(|it| !it.is_empty()).or(local)
    }

    /// Whether the setup runs. Nothing, if the project wants the user to say so.
    fn runs_the_setup(&self) -> Option<bool> {
        let usual = (self.setup["asks"] != true).then_some(self.setup["runs"] == true);
        self.runs_setup.or(usual)
    }

    fn waits_for_setup(&self) -> bool {
        self.waits.unwrap_or(self.setup["waits"] == true)
    }

    /// Where it is made, and the request for that.
    fn request(&self) -> (&'static str, Value) {
        let (name, note) = (self.name.trim(), self.note.trim());
        let note = Some(note).filter(|it| !it.is_empty());
        if let Some(group) = self.project.strip_prefix("group:") {
            let request = json!({
                "projectGroupId": group, "name": name, "folderPath": self.folder, "comment": note,
                "createdWithAgent": self.agent,
            });
            return ("folderWorkspaces:create", request);
        }
        let mut request = json!({ "repoId": self.project, "name": name });
        if let Some(base) = &self.base {
            request["baseBranch"] = json!(base);
        }
        let own = (!self.is_for_pull()).then_some(self.branch.trim());
        let own = own.unwrap_or_default();
        if let Some(local) = self.branch_to_go_on() {
            request["name"] = json!(self.shown_name());
            request["branchNameOverride"] = json!(local);
            request["branchIntent"] = json!("open-existing-v2");
        } else if !own.is_empty() {
            request["branchNameOverride"] = json!(own);
            request["branchIntent"] = json!("create-new");
        }
        if let Some(note) = note {
            request["comment"] = json!(note);
        }
        if let Some(agent) = &self.agent {
            request["createdWithAgent"] = json!(agent);
        }
        if let Some(runs) = self.runs_setup {
            request["setupDecision"] = json!(if runs { "run" } else { "skip" });
        }
        if let Some(parent) = &self.parent {
            request["parentWorkspace"] = json!(format!("worktree:{parent}"));
        }
        if let Some(preset) = self.preset.and_then(|it| self.presets.get(it)) {
            request["sparseCheckout"] = json!({
                "directories": preset["directories"], "presetId": preset["id"],
            });
        }
        ("worktrees:create", request)
    }
}

/// A script that readies a workspace, as a command with its variables.
fn setup(made: &Value) -> Option<(String, Value)> {
    let script = made["runnerScriptPath"].as_str()?;
    let command = format!("bash '{}'", script.replace('\'', r"'\''"));
    Some((command, made["envVars"].clone()))
}

/// Shows a script that came with a repository. It runs only once the user has read it.
pub(super) fn script_dialog(
    title: &str,
    action: &str,
    asked: &Value,
    approve: impl Fn(&mut Desk) + 'static,
) -> Dialog {
    let mut dialog = Dialog::new(title, action, move |desk, _| {
        desk.close_dialog();
        approve(desk);
    });
    let script = asked["scriptContent"].as_str().unwrap_or_default();
    let mut shown: Vec<&str> = script.lines().take(SCRIPT).collect();
    if script.lines().count() > SCRIPT {
        shown.push("…");
    }
    dialog.script = Some(shown.join("\n"));
    dialog
}

impl Desk {
    /// Asks for a workspace in the project or group the user is in.
    pub fn new_workspace_here(&mut self) {
        let own = self.current_space().map(|it| it.project.clone());
        let mut git = self.shown_projects().filter(|it| !it.folder);
        let own = own.filter(|id| id.starts_with("group:") || git.clone().any(|it| it.id == *id));
        let project = own.or_else(|| git.next().map(|it| it.id.clone()));
        drop(git);
        match project {
            Some(project) => self.new_workspace(&project, ""),
            None => {
                let said = self.say("先添加一个 Git 项目", "Add a Git project first");
                self.complain(said);
            }
        }
    }

    /// Says what the agent in the workspace that is written is told first.
    pub fn set_first_task(&mut self, task: &str) {
        self.edit_draft(|it| task.clone_into(&mut it.task));
    }

    /// A workspace that goes on from the branch of another one.
    pub fn new_workspace_below(&mut self, project: &str, parent: &str) {
        let branch = self.space(parent).map(|it| it.branch.clone());
        self.new_workspace(project, "");
        if let Some(draft) = self.draft.as_mut() {
            draft.base = branch.filter(|it| !it.is_empty());
            draft.parent = Some(parent.to_owned());
        }
        self.learn_setup();
    }

    pub fn new_workspace(&mut self, project: &str, name: &str) {
        let blank = self.settings["defaultTuiAgent"] == "blank";
        let (pref_agent, pref_model) = self.preferred_global_model();
        let default_agent = if blank {
            None
        } else {
            self.default_agent().or_else(|| {
                self.installed
                    .iter()
                    .any(|it| it == &pref_agent)
                    .then_some(pref_agent.clone())
            })
        };
        let mut runs = Runs::default();
        if default_agent.as_deref() == Some(pref_agent.as_str()) {
            runs.model = pref_model;
        }
        self.uncover();
        self.draft = Some(Draft {
            project: project.to_owned(),
            folder: None,
            name: name.to_owned(),
            task: String::new(),
            base: None,
            usual_base: String::new(),
            local: None,
            goes_on: false,
            branch: String::new(),
            note: String::new(),
            presets: Vec::new(),
            preset: None,
            writes_preset: None,
            setup: Value::Null,
            runs_setup: None,
            waits: None,
            shows_setup: false,
            agent: default_agent,
            runs,
            in_task: false,
            busy: false,
            error: None,
            more: false,
            again: false,
            parent: None,
        });
        self.ready_draft();
        self.ready_agent();
    }

    /// Looks up what a new workspace of the chosen project can be made of, and lets git learn of new
    /// commits while the user still writes.
    fn ready_draft(&mut self) {
        let Some(draft) = self.draft.as_mut() else {
            return;
        };
        (draft.presets, draft.preset, draft.writes_preset) = (Vec::new(), None, None);
        draft.base = None;
        (draft.local, draft.goes_on) = (None, false);
        (draft.setup, draft.runs_setup, draft.waits) = (Value::Null, None, None);
        let project = draft.project.clone();
        let own = self.projects.iter().find(|it| it.id == project);
        let own = own.and_then(|it| it.base.clone());
        draft.usual_base = own.unwrap_or_default();
        if project.starts_with("group:") {
            return;
        }
        self.client
            .tell("worktrees:prefetchCreateBase", json!({ "repoId": project }));
        self.learn(&project, "sparsePresets:list", |draft, told| {
            draft.presets = told.as_array().cloned().unwrap_or_default();
        });
        let (own, request) = (project.clone(), json!({ "repoId": project }));
        let usual = "repos:getBaseRefDefault";
        self.client.ask(usual, vec![request], move |desk, told| {
            let draft = desk.draft_mut().filter(|it| it.project == own);
            if let (Some(draft), Ok(told)) = (draft, told) {
                if draft.usual_base.is_empty() {
                    draft.usual_base = written(&told["defaultBaseRef"]);
                }
                desk.learn_setup();
            }
        });
    }

    /// Finds out what would run in it. That depends on the commit it begins at.
    fn learn_setup(&mut self) {
        let Some(draft) = self.draft_mut() else {
            return;
        };
        let (project, base) = (draft.project.clone(), draft.beginning().to_owned());
        let mut all = self.projects.iter();
        // Nothing is run on other hosts.
        if !all.any(|it| it.id == project && it.host.is_none() && !it.folder) {
            return;
        }
        let request = json!({ "repoId": project, "createSource": { "baseBranch": base } });
        self.client
            .ask("hooks:setup", vec![request], move |desk, told| {
                let is_it = |it: &&mut Draft| it.project == project && it.beginning() == base;
                if let Some(draft) = desk.draft_mut().filter(is_it) {
                    draft.setup = told.unwrap_or_default();
                }
            });
    }

    /// Asks something about the project of the new workspace.
    fn learn(&self, project: &str, channel: &str, hear: fn(&mut Draft, Value)) {
        let project = project.to_owned();
        let request = json!({ "repoId": project });
        self.client.ask(channel, vec![request], move |desk, told| {
            let draft = desk.draft_mut().filter(|it| it.project == project);
            if let (Some(draft), Ok(told)) = (draft, told) {
                hear(draft, told);
            }
        });
    }

    /// The workspace that is written, also while the palette looks for something for it.
    fn draft_mut(&mut self) -> Option<&mut Draft> {
        let searched = self.palette.as_mut().and_then(|it| it.search_mut());
        searched.map(|it| &mut it.draft).or(self.draft.as_mut())
    }

    /// Changes what is written so far, if it is still there.
    fn edit_draft(&mut self, change: impl FnOnce(&mut Draft)) {
        if let Some(draft) = self.draft.as_mut().filter(|it| !it.busy) {
            change(draft);
        }
    }

    /// Why the workspace cannot be made as it is written.
    fn what_is_missing(&self, draft: &Draft) -> Option<&'static str> {
        if self.group_of_draft(draft).is_some_and(|it| it.1.is_none()) {
            return Some(self.say("先选一个文件夹", "Choose a folder first"));
        }
        if draft.writes_preset.is_some() {
            return Some(self.say(
                "先保存选好的文件夹，或者去掉它们",
                "Save the folders that were chosen first, or leave them",
            ));
        }
        let is_open = draft.setup["exists"] == true && draft.runs_the_setup().is_none();
        is_open.then(|| {
            self.say(
                "先选要不要运行安装脚本",
                "Say first whether the setup script runs",
            )
        })
    }

    pub(super) fn create_workspace(&mut self) {
        let Some(draft) = self.draft.as_ref().filter(|it| !it.busy) else {
            return;
        };
        let missing = self.what_is_missing(draft);
        if let Some(space) = self.branch_holder(draft).map(|it| it.id.clone()) {
            self.uncover();
            return self.go_to(&space);
        }
        let Some(draft) = self.draft.as_mut() else {
            return;
        };
        draft.error = missing.map(Into::into);
        if missing.is_some() {
            return;
        }
        let Some(draft) = self.draft.take() else {
            return;
        };
        self.uncover();
        if self.is_being_made(&draft) {
            return;
        }
        let next = draft.again.then(|| {
            (
                draft.project.clone(),
                draft.agent.clone(),
                draft.runs.clone(),
            )
        });
        self.begin_making(draft, next.is_none());
        if let Some((project, agent, runs)) = next {
            self.new_workspace(&project, "");
            self.edit_draft(|it| {
                (it.agent, it.runs, it.again, it.more) = (agent, runs, true, true)
            });
        }
    }

    /// Starts everything that belongs in a workspace that is there now, and goes there if the user
    /// waits for it. If they do so on another page, that stays.
    fn workspace_made(&mut self, made: &Value, draft: &Draft, (is_wanted, is_seen): (bool, bool)) {
        let space = Space::read(&made["worktree"]);
        let Some(space) = space.or_else(|| Space::of_folder(&made["folderWorkspace"])) else {
            return self.makings.leave();
        };
        let (id, project, name) = (space.id.clone(), space.project.clone(), space.name.clone());
        let known = self.spaces.entry(project.clone()).or_default();
        if !known.iter().any(|it| it.id == id) {
            known.push(space);
        }
        if is_wanted {
            let mode = self.mode;
            self.enter_workspace(&id);
            self.mode = mode;
        }
        let is_seen =
            is_seen || self.workspace.as_ref() == Some(&id) && self.mode == Mode::Workspace;
        let script = setup(&made["setup"]);
        let waits = made["setup"]["waitForAgentStartup"] == true;
        let waits = draft.waits.unwrap_or(waits);
        let tabs = made["defaultTabs"]["tabs"].as_array().cloned();
        let tabs = tabs.unwrap_or_default();
        let runs = made["defaultTabs"]["runCommands"] == true;
        for tab in &tabs {
            let command = tab["command"].as_str().filter(|_| runs);
            self.open_first(&id, tab["title"].as_str(), command, &Value::Null);
        }
        // A chat has nothing that could go before it, so it does not wait.
        let agent = draft.agent.as_ref();
        let in_chat = agent.is_some_and(|it| self.opens_chat(it, &draft.runs));
        let (waits, alone) = (waits && !in_chat, agent.is_none());
        match agent {
            Some(agent) => self.open_agent(
                agent,
                Start {
                    prompt: draft.task.trim(),
                    after: script.as_ref().filter(|_| waits),
                    first: true,
                    runs: draft.runs.clone(),
                    within: Some(&id),
                    ..Start::default()
                },
            ),
            None if tabs.is_empty() && self.workspace.as_ref() == Some(&id) => self.new_terminal(),
            None => {}
        }
        if let Some((command, env)) = script.filter(|_| !waits || alone) {
            let title = self.say("安装", "Setup");
            self.open_first(&id, Some(title), Some(&command), &env);
        }
        self.load_spaces(&project);
        let unread = &made["setupTrustMismatch"];
        // Whatever somebody writes in a dialog meanwhile stays there.
        let is_free = is_seen && !self.is_covered();
        if is_free && unread.is_object() {
            return self.ask_about_setup(&id, &project, unread);
        }
        if is_seen && !unread.is_object() {
            return;
        }
        let (said, act) = match (unread.is_object(), self.chinese) {
            (false, true) => (format!("工作区“{name}”建好了"), "去看看"),
            (false, false) => (format!("The workspace “{name}” is ready"), "Go There"),
            (true, true) => (
                format!("工作区“{name}”建好了，它的安装脚本你还没看过，没有运行"),
                "看脚本…",
            ),
            (true, false) => (
                format!("The workspace “{name}” is ready. Its setup script was not run, as you have not read it"),
                "Read It…",
            ),
        };
        let unread = unread.clone();
        let go = on(move |desk: &mut Self| {
            desk.go_to(&id);
            if unread.is_object() {
                desk.ask_about_setup(&id, &project, &unread);
            }
        });
        self.tell(said, Some((act.into(), go)));
    }

    /// Opens a terminal in a workspace without going to it.
    fn open_first(&self, workspace: &str, title: Option<&str>, command: Option<&str>, env: &Value) {
        let params = json!({
            "windowTab": true, "command": command, "env": env,
            "windowTabCreate": {
                "type": "createTerminalTab", "workspace": workspace, "title": title,
                "tabId": new_id(), "leafId": new_id(),
            },
        });
        self.client.call("terminal.create", params, |desk, made| {
            if let Err(error) = made {
                desk.complain(error);
            }
        });
    }

    fn ask_about_setup(&mut self, workspace: &str, project: &str, asked: &Value) {
        let (id, project) = (workspace.to_owned(), project.to_owned());
        let hash = asked["contentHash"].clone();
        let title = self.say(
            "运行这个项目自带的安装脚本？",
            "Run the setup script that comes with this project?",
        );
        let run = self.say("运行", "Run");
        let dialog = script_dialog(title, run, asked, move |desk| {
            desk.trust_setup(&project, &hash);
            let request = json!({ "worktreeId": id, "approvedSetupHash": hash });
            desk.client
                .ask("worktrees:runApprovedSetup", vec![request], |desk, done| {
                    if let Err(error) = done {
                        desk.complain(error);
                    }
                });
        });
        self.open_dialog(dialog);
    }

    /// Remembers that the user has read this script, so that it is not asked about again.
    pub(super) fn trust_setup(&self, project: &str, hash: &Value) {
        self.trust_script(project, "setup", hash);
    }

    /// The same for any of the scripts that come with a project.
    pub(super) fn trust_script(&self, project: &str, kind: &'static str, hash: &Value) {
        let read = json!({ "contentHash": hash, "approvedAt": now() });
        let project = project.to_owned();
        self.client.ask("ui:get", vec![], move |desk, ui| {
            let mut trusted = ui.unwrap_or_default()["trustedGugugagaHooks"].take();
            if !trusted.is_object() {
                trusted = json!({});
            }
            trusted[&project][kind] = read;
            desk.client
                .tell("ui:set", json!({ "trustedGugugagaHooks": trusted }));
        });
    }

    fn choose_folder(&mut self) {
        self.client
            .ask("shell:pickDirectory", vec![], |desk, chosen| {
                let chosen = chosen.unwrap_or_default();
                if let Some(path) = chosen.as_str() {
                    desk.edit_draft(|it| (it.folder, it.error) = (Some(path.to_owned()), None));
                }
            });
    }

    // ---- what it looks like ----

    /// The group a workspace is made in, and the folder it will be.
    fn group_of_draft(&self, draft: &Draft) -> Option<(String, Option<String>)> {
        let id = draft.project.strip_prefix("group:")?;
        let group = self.groups.iter().find(|it| it.id == id)?;
        let folder = draft.folder.clone().or_else(|| group.path.clone());
        Some((group.name.clone(), folder))
    }

    fn folder_line(&self, folder: Option<&String>) -> Element {
        let theme = &self.theme;
        let home = self.backend.home.to_string_lossy();
        let shown = folder.map(|it| match it.strip_prefix(home.as_ref()) {
            Some(rest) => format!("~{rest}"),
            None => it.clone(),
        });
        let color = if shown.is_some() {
            theme.foreground
        } else {
            theme.muted_foreground
        };
        let none = || self.say("还没有选文件夹", "No folder chosen yet").into();
        let line = row([
            icon("folder", 13.0, theme.muted_foreground),
            words(shown.unwrap_or_else(none), 12.5, color).grow(),
            button(
                theme,
                self.say("选择…", "Choose…"),
                Kind::Secondary,
                on(Self::choose_folder),
            ),
        ]);
        line.gap(8.0).pad(0.0, 0.0, 0.0, 10.0)
    }

    pub(super) fn draft_layer(&self) -> Option<Element> {
        let (theme, draft) = (&self.theme, self.draft.as_ref()?);
        let group = self.group_of_draft(draft);
        let project = self.projects.iter().find(|it| it.id == draft.project);
        let project = group
            .as_ref()
            .map(|it| it.0.clone())
            .or_else(|| project.map(|it| it.name.clone()))
            .unwrap_or_default();
        let sign = if group.is_some() {
            icon("folder", 13.0, theme.muted_foreground)
        } else {
            self.mark(&draft.project, 16.0)
        };
        let head = row([
            words(
                self.say("新建工作区", "New workspace"),
                15.0,
                theme.foreground,
            )
            .semibold()
            .grow(),
            chooser(
                theme,
                "project of the new workspace",
                vec![sign, words(project, 12.5, theme.foreground).shrink()],
                self.project_choices(),
            ),
        ])
        .gap(10.0);

        let hint = if group.is_some() {
            self.say("名称。可以不填", "Name. Optional")
        } else {
            self.say(
                "名称，也是分支名。可以不填",
                "Name, and that of its branch. Optional",
            )
        };
        let mut name = typed(theme, &draft.name, hint);
        name.focused = !draft.in_task;
        name.enabled = !draft.busy;
        name.changed = Some(hears(|desk, text| desk.edit_draft(|it| it.name = text)));
        name.key = Some(Rc::new(|key| draft_key(key, NAME)));
        let mut parts = vec![head];
        let parent = draft.parent.as_ref().filter(|_| !draft.more);
        let parent = parent.and_then(|it| self.space(it));
        parts.extend(parent.map(|it| {
            let said = self.say("上级工作区：", "Below ");
            row([
                icon("arrow.turn.down.right", 11.0, theme.muted_foreground),
                words(format!("{said}{}", it.name), 12.5, theme.muted_foreground).grow(),
            ])
            .name("parent of the new workspace")
            .gap(6.0)
        }));
        parts.push(boxed(theme, field(name).name(NAME)));
        if let Some((_, folder)) = &group {
            parts.push(self.folder_line(folder.as_ref()));
        }
        parts.extend(self.start_line(draft));
        parts.extend(self.branch_choice(draft));
        parts.extend(self.preset_editor(draft));

        if draft.agent.is_some() {
            let hint = self.say(
                "要它做什么？会作为第一条消息发出。可以不填",
                "What should it do? This is its first message. Optional",
            );
            let mut task = typed(theme, &draft.task, hint);
            task.multiline = true;
            task.focused = draft.in_task;
            task.enabled = !draft.busy;
            task.changed = Some(hears(|desk, text| desk.edit_draft(|it| it.task = text)));
            task.key = Some(Rc::new(|key| draft_key(key, TASK)));
            let task = field(task).name(TASK).min_height(72.0).max_height(220.0);
            parts.push(boxed(theme, task));
        }
        parts.push(self.agent_choices(draft));
        parts.extend(self.setup_part(draft));
        if draft.more {
            parts.push(self.more_part(draft));
        }
        if let Some(error) = &draft.error {
            parts.push(words(error, 12.5, theme.destructive).lines(6));
        }

        let more = if draft.more {
            self.say("收起选项", "Fewer Options")
        } else {
            self.say("更多选项", "More Options")
        };
        let turn = on(|desk: &mut Self| desk.edit_draft(|it| it.more = !it.more));
        let mut foot = vec![button(theme, more, Kind::Quiet, turn), space()];
        if draft.busy {
            let said = self.say("正在取这个 PR 的提交…", "Fetching its commits…");
            foot.extend([words(said, 12.0, theme.muted_foreground), spinner(16.0)]);
        }
        foot.push(button(
            theme,
            self.say("取消", "Cancel"),
            Kind::Quiet,
            on(Self::uncover),
        ));
        let action = if self.branch_holder(draft).is_some() {
            self.say("打开它", "Open It")
        } else {
            self.say("新建", "Create")
        };
        let create = button(theme, action, Kind::Primary, on(Self::create_workspace));
        foot.push(create.opacity(if draft.busy { 0.5 } else { 1.0 }));
        parts.push(row(foot).gap(8.0));
        let panel = column(parts).width(520.0).gap(12.0).padding(16.0);
        Some(floating(theme, "new workspace", panel))
    }

    /// Where it starts: at which branch, for which issue or pull request, and with which files.
    fn start_line(&self, draft: &Draft) -> Option<Element> {
        if draft.project.starts_with("group:") {
            return None;
        }
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let mut parts = Vec::new();
        // A pull request brings commits of its own.
        if !draft.is_for_pull() {
            let base = draft.base.as_ref().unwrap_or(&draft.usual_base);
            let base = if base.is_empty() {
                words(self.say("默认分支", "Default Branch"), 12.5, quiet)
            } else {
                words(base, 12.5, theme.foreground)
            };
            let shown = vec![icon("arrow.triangle.branch", 12.0, quiet), base.shrink()];
            let look = on(|desk| desk.look_for_start(Sought::Branch));
            let hint = self.say(
                "从哪个分支或提交开始",
                "Which branch or commit it starts at",
            );
            parts.push(picker(theme, "start of the new workspace", shown, look).hint(hint));
        }
        parts.push(space());
        if self.is_partable(draft) && !draft.presets.is_empty() {
            parts.push(self.preset_chooser(draft));
        }
        Some(row(parts).gap(8.0))
    }

    /// Repositories for a branch of its own, and groups for one of their folders.
    fn project_choices(&self) -> Rc<dyn Fn() -> Vec<Item>> {
        menu(|desk| {
            let chosen = desk.draft.as_ref().map(|it| it.project.clone());
            let one = |id: String, name: &str, sign: &str| -> Item {
                let is_chosen = chosen.as_ref() == Some(&id);
                let choose = item(name, move |desk| {
                    desk.edit_draft(|it| {
                        it.project.clone_from(&id);
                        (it.folder, it.parent) = (None, None);
                    });
                    desk.ready_draft();
                });
                choose.symbol(sign).checked(is_chosen).into()
            };
            let git = desk.projects.iter().filter(|it| {
                let is_chosen = chosen.as_ref() == Some(&it.id);
                !it.folder && (it.hidden.is_none() || is_chosen)
            });
            let mut items: Vec<Item> = git
                .map(|it| one(it.id.clone(), &it.name, "shippingbox"))
                .collect();
            if !desk.groups.is_empty() {
                let title = desk.say("分组里的文件夹", "A Folder of a Group");
                items.push(Item::Heading(title.into()));
            }
            let groups = desk.groups.iter();
            items.extend(groups.map(|it| one(folder_project(&it.id), &it.name, "folder")));
            items
        })
    }
}

/// The fields of the form, in the order Tab goes through them.
const NAME: &str = "workspace name";
const TASK: &str = "task";
const FIELDS: [&str; 4] = [
    NAME,
    TASK,
    "branch of the new workspace",
    "note of the new workspace",
];

fn draft_key(key: Key, own: &'static str) -> bool {
    match key {
        // Where there are several lines it begins a new one; there ⌘↩ is what creates.
        Key::Enter { .. } if own != TASK && own != FIELDS[3] => {
            super::enter(Desk::create_workspace);
        }
        Key::Escape => super::enter(Desk::uncover),
        Key::Tab | Key::BackTab => super::enter(move |desk| {
            let at = FIELDS.iter().position(|it| *it == own).unwrap_or(0);
            let count = FIELDS.len();
            // Not all of them are always there.
            for by in 1..count {
                let next = if key == Key::Tab {
                    at + by
                } else {
                    at + count - by
                };
                if desk.tree.focus(FIELDS[next % count]) {
                    break;
                }
            }
        }),
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_a_command_of_a_setup_script() {
        let made = json!({ "runnerScriptPath": "/a b/it's.sh", "envVars": { "A": "1" } });
        let (command, env) = setup(&made).unwrap();
        assert_eq!(command, r"bash '/a b/it'\''s.sh'");
        assert_eq!(env["A"], "1");
        assert!(setup(&Value::Null).is_none());
    }
}
