//! What else can be said of a new workspace: whether it goes on with a branch or begins one, which
//! workspace it belongs below, a note, which folders it has, and whether its setup runs.

use gugugaga_kit::element::*;
use gugugaga_kit::menu::Item;
use serde_json::{json, Value};
use std::rc::Rc;

use super::super::model::Space;
use super::super::parts::*;
use super::super::pick::{Choice, Pick, Sign};
use super::super::settings::written;
use super::super::Desk;
use super::{draft_key, Draft};

/// How wide what stands before a field is.
const LABEL: f64 = 74.0;
/// The most room the commands of a setup take.
const COMMANDS: f64 = 150.0;

/// Folders that are to be kept under a name, to choose them again.
pub struct Preset {
    name: String,
    folders: Vec<String>,
}

/// A name for some folders: the last part of the first one.
fn name_for(folders: &[String]) -> String {
    let first = folders.first().map_or("", String::as_str);
    first.rsplit('/').next().unwrap_or_default().to_owned()
}

impl Desk {
    /// The workspace that has the branch already.
    pub(super) fn branch_holder(&self, draft: &Draft) -> Option<&Space> {
        let branch = draft.branch_to_go_on()?;
        let mut all = self.spaces.get(&draft.project)?.iter();
        all.find(|it| it.branch == *branch)
    }

    /// Whether it begins a branch at the one that was chosen, or goes on with that.
    pub(super) fn branch_choice(&self, draft: &Draft) -> Option<Element> {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        draft.local.as_ref().filter(|_| !draft.is_for_pull())?;
        let ways = [
            (false, self.say("从它开新分支", "New Branch from It")),
            (true, self.say("接着用它", "Go On with It")),
        ];
        let title = self.say("分支怎么用", "How the branch is used");
        let choose = self.segments(title, &ways, draft.goes_on, |desk, goes_on| {
            desk.edit_draft(|it| it.goes_on = goes_on);
        });
        let holder = self.branch_holder(draft);
        let said = match (holder, draft.goes_on, self.chinese) {
            (Some(it), _, true) => format!("工作区“{}”正在用它", it.name),
            (Some(it), _, false) => format!("The workspace “{}” has it", it.name),
            (None, true, true) => "新提交会加到这个分支上".into(),
            (None, true, false) => "New commits go on this branch".into(),
            (None, false, true) => "它本身不会变".into(),
            (None, false, false) => "It stays as it is".into(),
        };
        Some(row([choose, words(said, 12.0, quiet).grow()]).gap(10.0))
    }

    // ---- the setup ----

    pub(super) fn setup_part(&self, draft: &Draft) -> Option<Element> {
        let setup = &draft.setup;
        if setup["exists"] != true {
            return None;
        }
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let title = match setup["kind"].as_str() {
            Some("default-tabs") => self.say("运行标签页的命令", "Run the Commands of Its Tabs"),
            Some("setup-and-default-tabs") => {
                self.say("运行安装脚本和标签页的命令", "Run the Setup and Its Tabs")
            }
            _ => self.say("运行安装脚本", "Run the Setup Script"),
        };
        let from = match setup["source"].as_str() {
            Some("yaml") => "gugugaga.yaml",
            Some("both") => self.say("gugugaga.yaml 和项目设置", "gugugaga.yaml and settings"),
            _ => self.say("项目设置", "Settings"),
        };
        let look = if draft.shows_setup {
            self.say("收起命令", "Hide Commands")
        } else {
            self.say("看看命令", "Show Commands")
        };
        let turn = on(|desk: &mut Self| {
            desk.edit_draft(|it| it.shows_setup = !it.shows_setup);
        });
        let runs = draft.runs_the_setup();
        let choose = if setup["asks"] == true {
            let ways = [
                (Some(true), self.say("运行", "Run")),
                (Some(false), self.say("不运行", "Skip")),
            ];
            self.segments(title, &ways, runs, |desk, runs| {
                desk.edit_draft(|it| (it.runs_setup, it.error) = (runs, None));
            })
        } else {
            let turn = Switch {
                on: runs == Some(true),
                enabled: !draft.busy,
                changed: Some(hears(|desk: &mut Self, on| {
                    desk.edit_draft(|it| it.runs_setup = Some(on));
                })),
            };
            switch(turn).name(title)
        };
        let mut parts = vec![row([
            icon("shippingbox", 13.0, quiet),
            words(title, 12.5, theme.foreground),
            words(from, 11.5, quiet).grow(),
            button(theme, look, Kind::Quiet, turn).height(24.0),
            choose,
        ])
        .gap(7.0)
        .height(30.0)];
        if draft.shows_setup {
            let commands = words(written(&setup["command"]), 12.0, theme.foreground);
            let commands = scroll([commands.mono().lines(0)]).up_to(COMMANDS);
            let shown = column([commands]).padding(9.0).radius(7.0);
            parts.push(shown.background(theme.secondary));
        }
        // A chat has nothing that could go before it.
        let in_terminal = |it: &String| !self.opens_chat(it, &draft.runs);
        if runs == Some(true) && draft.agent.as_ref().is_some_and(in_terminal) {
            let title = self.say("等它跑完再启动 Agent", "Agents Wait Until It Is Done");
            let turn = Switch {
                on: draft.waits_for_setup(),
                enabled: !draft.busy,
                changed: Some(hears(|desk: &mut Self, on| {
                    desk.edit_draft(|it| it.waits = Some(on));
                })),
            };
            let line = row([
                words(title, 12.5, theme.foreground).grow(),
                switch(turn).name(title),
            ]);
            parts.push(line.height(26.0).pad(0.0, 0.0, 0.0, 20.0));
        }
        Some(column(parts).gap(6.0))
    }

    // ---- more choices ----

    pub(super) fn more_part(&self, draft: &Draft) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let is_group = draft.project.starts_with("group:");
        let labeled = |label: &str, inner: Element| {
            row([
                words(label, 12.5, quiet).width(LABEL),
                row([inner.grow()]).grow(),
            ])
            .gap(8.0)
        };
        let mut parts = Vec::new();
        if !is_group && !draft.is_for_pull() && !draft.goes_on {
            let hint = self.say("自动，和名称一样", "Automatic, like the name");
            let mut text = typed(theme, &draft.branch, hint);
            text.enabled = !draft.busy;
            text.changed = Some(hears(|desk: &mut Self, text| {
                desk.edit_draft(|it| (it.branch, it.error) = (text, None));
            }));
            text.key = Some(Rc::new(|key| draft_key(key, "branch of the new workspace")));
            let text = field(text).name("branch of the new workspace");
            parts.push(labeled(self.say("分支名", "Branch"), boxed(theme, text)));
        }
        if !is_group {
            let parent = draft.parent.as_ref().and_then(|it| self.space(it));
            let shown = match parent {
                Some(it) => words(&it.name, 12.5, theme.foreground).shrink(),
                None => words(self.say("无", "None"), 12.5, quiet).shrink(),
            };
            let sign = icon("arrow.turn.down.right", 11.0, quiet);
            let look = on(Self::pick_parent);
            let choose = picker(
                theme,
                "parent of the new workspace",
                vec![sign, shown],
                look,
            );
            parts.push(labeled(
                self.say("上级工作区", "Below"),
                row([choose, space()]),
            ));
        }
        let hint = self.say("想记下来的事", "Whatever is worth keeping");
        let mut note = typed(theme, &draft.note, hint);
        note.multiline = true;
        note.enabled = !draft.busy;
        note.changed = Some(hears(|desk: &mut Self, text| {
            desk.edit_draft(|it| it.note = text);
        }));
        note.key = Some(Rc::new(|key| draft_key(key, "note of the new workspace")));
        let note = field(note).name("note of the new workspace");
        let note = boxed(theme, note.min_height(20.0).max_height(120.0));
        parts.push(labeled(self.say("备注", "Note"), note));
        if self.is_partable(draft) && draft.presets.is_empty() {
            let choose = row([self.preset_chooser(draft), space()]);
            parts.push(labeled(self.say("检出", "Check Out"), choose));
        }
        let title = self.say("建好后接着建下一个", "Then Write the Next One");
        let turn = Switch {
            on: draft.again,
            enabled: !draft.busy,
            changed: Some(hears(|desk: &mut Self, on| {
                desk.edit_draft(|it| it.again = on);
            })),
        };
        let again = row([
            words(title, 12.5, theme.foreground).grow(),
            switch(turn).name(title),
        ]);
        parts.push(again.height(26.0));
        column(parts).gap(8.0)
    }

    fn pick_parent(&mut self) {
        let Some(draft) = self.draft.as_ref().filter(|it| !it.busy) else {
            return;
        };
        let host = |project: &str| {
            let mut all = self.projects.iter();
            all.find(|it| it.id == project)
                .and_then(|it| it.host.clone())
        };
        let own = host(&draft.project);
        let chosen = draft.parent.clone().unwrap_or_default();
        let mut all: Vec<&Space> = self.spaces.values().flatten().collect();
        all.retain(|it| !it.is_folder() && host(&it.project) == own);
        all.sort_by_key(|it| (it.project != draft.project, it.name.to_lowercase()));
        let quiet = self.theme.muted_foreground;
        let none = Choice {
            key: String::new(),
            title: self.say("无", "None").into(),
            detail: String::new(),
            sign: Some(Sign::Icon("minus", quiet)),
        };
        let others = all.into_iter().map(|it| {
            let mut detail = self.owner_name(it).to_owned();
            if it.branch != it.name && !it.branch.is_empty() {
                detail = format!("{detail} · {}", it.branch);
            }
            Choice {
                key: it.id.clone(),
                title: it.name.clone(),
                detail,
                sign: Some(Sign::Icon("arrow.turn.down.right", quiet)),
            }
        });
        let choices = [none].into_iter().chain(others).collect();
        let title = self.say(
            "放在哪个工作区下面？分支从哪里开始不受影响",
            "Below which workspace? Where its branch begins stays the same",
        );
        let hint = self.say("搜索工作区", "Search workspaces");
        let pick = Pick::one(title, hint, |desk, chosen| {
            let chosen = Some(chosen).filter(|it| !it.is_empty());
            desk.edit_draft(|it| it.parent = chosen);
        });
        self.open_pick(pick.choices(choices).chosen(vec![chosen]));
    }

    // ---- only some folders ----

    /// Whether only some folders can be checked out. Git cannot do that on other hosts from here.
    pub(super) fn is_partable(&self, draft: &Draft) -> bool {
        let mut all = self.projects.iter();
        all.any(|it| it.id == draft.project && it.host.is_none() && !it.folder)
    }

    /// Which part of the project is checked out.
    pub(super) fn preset_chooser(&self, draft: &Draft) -> Element {
        let theme = &self.theme;
        let name = |it: &Value| it["name"].as_str().unwrap_or("?").to_owned();
        let all = self.say("全部文件", "All Files");
        let chosen = draft.preset;
        let shown = chosen.and_then(|it| draft.presets.get(it)).map(name);
        let shown = vec![
            icon("folder", 12.0, theme.muted_foreground),
            words(shown.unwrap_or(all.into()), 12.5, theme.foreground).shrink(),
        ];
        let names: Vec<String> = draft.presets.iter().map(name).collect();
        let new = self.say("只要几个文件夹…", "Only Some Folders…");
        let items = move || {
            let one = |title: &str, at: Option<usize>| -> Item {
                let choose = item(title, move |desk| desk.edit_draft(|it| it.preset = at));
                choose.checked(at == chosen).into()
            };
            let mut items = vec![one(all, None)];
            items.extend(names.iter().enumerate().map(|it| one(it.1, Some(it.0))));
            items.push(Item::Line);
            let pick = item(new, |desk| desk.pick_folders_of_draft());
            items.push(pick.symbol("folder.badge.plus").into());
            items
        };
        let title = self.say("检出", "Check Out");
        chooser(theme, title, shown, Rc::new(items))
    }

    fn pick_folders_of_draft(&mut self) {
        let Some(draft) = self.draft.as_ref().filter(|it| !it.busy) else {
            return;
        };
        let project = draft.project.clone();
        let known = draft.writes_preset.as_ref();
        let known = known.map(|it| it.folders.clone()).unwrap_or_default();
        self.pick_folders(&project, known, |desk, folders| {
            desk.edit_draft(|it| {
                let name = it.writes_preset.take().map(|it| it.name);
                let name = name.filter(|it| !it.trim().is_empty());
                it.writes_preset = (!folders.is_empty()).then(|| Preset {
                    name: name.unwrap_or_else(|| name_for(&folders)),
                    folders,
                });
            });
        });
    }

    /// Chooses among the folders of a project.
    pub(in crate::desk) fn pick_folders(
        &mut self,
        project: &str,
        chosen: Vec<String>,
        done: impl Fn(&mut Self, Vec<String>) + 'static,
    ) {
        let title = self.say(
            "检出哪些文件夹？最上层的文件总会在",
            "Which folders? Files at the top are always there",
        );
        let hint = self.say("搜索文件夹，或输入路径", "Search folders, or type a path");
        let quiet = self.theme.muted_foreground;
        let as_choice = move |path: &str| Choice {
            key: path.to_owned(),
            title: path.to_owned(),
            detail: String::new(),
            sign: Some(Sign::Icon("folder", quiet)),
        };
        let mut pick = Pick::many(title, hint, done)
            .choices(chosen.iter().map(|it| as_choice(it)).collect())
            .chosen(chosen);
        (pick.free, pick.loading) = (true, true);
        self.open_pick(pick);
        let id = self.pick.as_ref().map(|it| it.id);
        let request = json!({ "repoId": project });
        let list = "sparsePresets:folders";
        self.client.ask(list, vec![request], move |desk, told| {
            let Some(pick) = desk.pick.as_mut().filter(|it| Some(it.id) == id) else {
                return;
            };
            pick.loading = false;
            match told {
                Ok(told) => {
                    let all = told.as_array().into_iter().flatten();
                    let all = all.filter_map(Value::as_str);
                    let new = all.filter(|it| !pick.choices.iter().any(|own| own.key == **it));
                    let new: Vec<Choice> = new.map(as_choice).collect();
                    pick.choices.extend(new);
                }
                // What is typed can be chosen all the same.
                Err(error) => eprintln!("[desk] no folders of the project: {error}"),
            }
        });
    }

    /// Gives the folders that were chosen a name.
    pub(super) fn preset_editor(&self, draft: &Draft) -> Option<Element> {
        let theme = &self.theme;
        let preset = draft.writes_preset.as_ref()?;
        let mut name = typed(theme, &preset.name, self.say("起个名字", "Name them"));
        name.focused = true;
        name.changed = Some(hears(|desk: &mut Self, text: String| {
            desk.edit_draft(|it| {
                if let Some(preset) = it.writes_preset.as_mut() {
                    preset.name = text;
                }
                it.error = None;
            });
        }));
        name.key = Some(Rc::new(|key| {
            let act: fn(&mut Self) = match key {
                Key::Enter { .. } => Self::save_preset_of_draft,
                Key::Escape => |desk| desk.edit_draft(|it| it.writes_preset = None),
                _ => return false,
            };
            crate::desk::enter(act);
            true
        }));
        let folders = preset.folders.join(", ");
        let shown = vec![
            icon("folder", 12.0, theme.muted_foreground),
            words(&folders, 12.5, theme.foreground).shrink(),
        ];
        let again = on(Self::pick_folders_of_draft);
        let hint = self.say("不要了", "Leave It");
        let leave = on(|desk: &mut Self| desk.edit_draft(|it| it.writes_preset = None));
        let title = self.say("保存并选它", "Save and Use");
        let save = on(Self::save_preset_of_draft);
        Some(
            row([
                boxed(theme, field(name).name("name of the preset")).width(130.0),
                picker(theme, "folders of the preset", shown, again).hint(folders),
                space(),
                button(theme, title, Kind::Secondary, save).height(28.0),
                symbol(theme, "xmark", hint, leave),
            ])
            .gap(8.0),
        )
    }

    fn save_preset_of_draft(&mut self) {
        let Some(draft) = self.draft.as_ref().filter(|it| !it.busy) else {
            return;
        };
        let Some(preset) = &draft.writes_preset else {
            return;
        };
        let project = draft.project.clone();
        let request = json!({
            "repoId": project, "name": preset.name.trim(), "directories": preset.folders,
        });
        let save = "sparsePresets:save";
        self.client.ask(save, vec![request], move |desk, told| {
            let told = told.unwrap_or_else(|error| json!({ "message": error }));
            let refused = desk.why_no_preset(&told);
            desk.edit_draft(|it| {
                if it.project != project {
                    return;
                }
                if refused.is_some() {
                    it.error = refused;
                    return;
                }
                (it.writes_preset, it.error) = (None, None);
                it.presets.push(told);
                it.preset = Some(it.presets.len() - 1);
            });
        });
    }

    /// What is wrong with a preset that was not saved.
    pub(in crate::desk) fn why_no_preset(&self, told: &Value) -> Option<String> {
        let said = match told["code"].as_str() {
            Some("invalid_name") => self.say("先给它起个名字", "Give it a name first"),
            Some("name_taken") => self.say(
                "已经有一个叫这个名字了",
                "There is one with this name already",
            ),
            Some("empty_directories") => self.say("至少写一个文件夹", "Name one folder at least"),
            _ => return told["message"].as_str().map(Into::into),
        };
        Some(said.into())
    }
}
