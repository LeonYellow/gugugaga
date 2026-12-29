//! Forms for projects that are not here yet: one to fetch, one to begin, or several found in a folder.

use gugugaga_kit::element::*;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use super::parts::*;
use super::Desk;
use crate::backend::new_id;

/// How long somebody types until the place is looked at.
const PAUSE: Duration = Duration::from_millis(250);
const WIDE: f64 = 500.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Clone,
    Begin,
}

/// A repository to fetch, or a project to begin.
pub struct Newcomer {
    /// Answers for a form that was closed do not go to the next one.
    id: String,
    kind: Kind,
    /// Its address, or its name.
    text: String,
    /// The folder it goes to.
    parent: String,
    /// What its own folder is called, if the usual name is taken.
    folder: String,
    /// What is in its way there.
    taken: Value,
    /// It is a plain folder, without git.
    plain: bool,
    busy: bool,
    progress: String,
    error: Option<String>,
    looks: u64,
}

/// Repositories found in a folder.
pub struct Nest {
    path: String,
    scan: String,
    is_scanning: bool,
    /// The path and the name of each.
    found: Vec<(String, String)>,
    left_out: HashSet<String>,
    name: String,
    /// They become a group, and not just projects.
    together: bool,
    busy: bool,
    error: Option<String>,
}

impl Nest {
    fn chosen(&self) -> Vec<&str> {
        let all = self.found.iter().map(|it| it.0.as_str());
        all.filter(|it| !self.left_out.contains(*it)).collect()
    }

    /// `scan` is what was found so far.
    fn learn(&mut self, scan: &Value) {
        let all = scan["repos"].as_array().into_iter().flatten();
        let text = |it: &Value| it.as_str().unwrap_or_default().to_owned();
        self.found = all
            .map(|it| (text(&it["path"]), text(&it["displayName"])))
            .collect();
    }
}

/// The last part of a path.
fn leaf(path: &str) -> &str {
    let path = path.trim_end_matches('/');
    path.rsplit('/').next().unwrap_or(path)
}

impl Desk {
    fn open_newcomer(&mut self, kind: Kind, text: &str) {
        self.uncover();
        self.newcomer = Some(Newcomer {
            id: new_id(),
            kind,
            text: text.to_owned(),
            parent: self.short_path(&self.new_projects),
            folder: String::new(),
            taken: Value::Null,
            plain: false,
            busy: false,
            progress: String::new(),
            error: None,
            looks: 0,
        });
        self.look_at_place();
    }

    pub(super) fn clone_project(&mut self) {
        self.open_newcomer(Kind::Clone, "");
    }

    pub(super) fn create_project(&mut self) {
        self.open_newcomer(Kind::Begin, "");
    }

    /// Gives up what is being fetched.
    pub(super) fn close_newcomer(&mut self) {
        let own = self.newcomer.take();
        if own.is_some_and(|it| it.busy && it.kind == Kind::Clone) {
            self.client.tell("repos:cloneAbort", Value::Null);
        }
        if let Some(nest) = self.nest.take_if(|it| !it.busy) {
            if nest.is_scanning {
                let request = json!({ "scanId": nest.scan });
                self.client.tell("projectGroups:cancelNestedScan", request);
            }
        }
    }

    fn edit_newcomer(&mut self, change: impl FnOnce(&mut Newcomer)) {
        if let Some(own) = self.newcomer.as_mut().filter(|it| !it.busy) {
            change(own);
            own.error = None;
        }
    }

    /// Finds out whether the folder it would get is free.
    fn look_at_place(&mut self) {
        let Some(own) = self.newcomer.as_mut() else {
            return;
        };
        own.looks += 1;
        // What was in the way of another address says nothing about this one.
        own.taken = Value::Null;
        own.folder.clear();
        let (id, look) = (own.id.clone(), own.looks);
        if own.kind != Kind::Clone || own.text.trim().is_empty() {
            return;
        }
        self.later(PAUSE, move |desk| {
            let is_this = move |it: &&mut Newcomer| it.id == id && it.looks == look;
            let Some(own) = desk.newcomer.as_mut().filter(&is_this) else {
                desk.unchanged = true;
                return;
            };
            let request = json!({ "url": own.text.trim(), "destination": own.parent });
            let check = "repos:checkCloneTarget";
            desk.client.ask(check, vec![request], move |desk, told| {
                let told = told.unwrap_or_default();
                let Some(own) = desk.newcomer.as_mut().filter(is_this) else {
                    return;
                };
                if told["status"] == "taken" {
                    let free = told["suggestedFolderName"].as_str();
                    own.folder = free.unwrap_or_default().to_owned();
                    own.taken = told;
                }
            });
        });
    }

    fn choose_parent(&mut self) {
        let pick = "repos:pickDirectory";
        self.client.ask(pick, vec![], |desk, chosen| {
            let chosen = chosen.unwrap_or_default();
            if let Some(path) = chosen.as_str() {
                let path = desk.short_path(path);
                desk.edit_newcomer(|it| it.parent = path);
                desk.look_at_place();
            }
        });
    }

    /// The clone that is in the place already.
    fn is_there(&self) -> Option<String> {
        let taken = &self.newcomer.as_ref()?.taken;
        let path = taken["path"].as_str().map(ToOwned::to_owned);
        path.filter(|_| taken["sameRepository"] == true)
    }

    /// Does what the form is for. What is there already needs no clone.
    fn finish_newcomer(&mut self) {
        match self.is_there() {
            Some(path) => {
                self.uncover();
                self.add_folder(path);
            }
            None => self.send_newcomer(),
        }
    }

    fn send_newcomer(&mut self) {
        let nothing = match self.newcomer.as_ref().map(|it| it.kind) {
            Some(Kind::Clone) => self.say("先写仓库的地址", "Give the address of a repository"),
            _ => self.say("先起个名字", "Give it a name"),
        };
        let Some(own) = self.newcomer.as_mut().filter(|it| !it.busy) else {
            return;
        };
        let text = own.text.trim().to_owned();
        if text.is_empty() {
            own.error = Some(nothing.into());
            return;
        }
        (own.busy, own.error) = (true, None);
        own.progress.clear();
        let kind = own.kind;
        let (channel, request) = match kind {
            Kind::Clone => {
                let folder = json!(Some(own.folder.trim()).filter(|it| !it.is_empty()));
                (
                    "repos:clone",
                    json!({ "url": text, "destination": own.parent, "folderName": folder }),
                )
            }
            Kind::Begin => {
                let kind = if own.plain { "folder" } else { "git" };
                (
                    "repos:create",
                    json!({ "parentPath": own.parent, "name": text, "kind": kind }),
                )
            }
        };
        let (id, parent) = (own.id.clone(), own.parent.clone());
        self.client.ask(channel, vec![request], move |desk, made| {
            let made = match made {
                Ok(made) => made,
                Err(error) => {
                    let error = desk.why_not_made(&error);
                    // Whoever gave it up knows why it did not work.
                    if let Some(own) = desk.newcomer.as_mut().filter(|it| it.id == id) {
                        (own.busy, own.error) = (false, Some(error));
                    }
                    return;
                }
            };
            if let Some(own) = desk.newcomer.as_mut().filter(|it| it.id == id) {
                own.busy = false;
                desk.uncover();
            }
            // The next one goes there too.
            desk.new_projects = parent;
            desk.remember();
            let project = if kind == Kind::Clone {
                &made
            } else {
                &made["repo"]
            };
            desk.project_added(project);
        });
    }

    fn why_not_made(&self, error: &str) -> String {
        let known = [
            ("Name cannot be empty", "名称不能为空"),
            (
                "cannot contain slashes",
                "名称里不能有斜杠，也不能是 . 或 ..",
            ),
            ("and is not empty", "那里已经有同名的文件夹，里面有东西"),
            ("and is not a folder", "那里已经有同名的文件"),
            (
                "is not an empty directory",
                "那里已经有同名的文件夹，里面有东西",
            ),
            (
                "The folder name cannot",
                "文件夹名称里不能有斜杠，也不能以点或短横开头",
            ),
            (
                "Please tell me who you are",
                "Git 还不知道你是谁。先运行 git config --global user.name 和 user.email",
            ),
        ];
        let said = known.iter().find(|it| error.contains(it.0));
        match said.filter(|_| self.chinese) {
            Some((_, said)) => (*said).to_owned(),
            None => error.trim().to_owned(),
        }
    }

    /// How far a clone has come.
    pub(super) fn hear_clone(&mut self, news: &Value) {
        if let Some(own) = self.newcomer.as_mut().filter(|it| it.busy) {
            let phase = news["phase"].as_str().unwrap_or_default();
            own.progress = format!("{phase} {}%", news["percent"].as_u64().unwrap_or(0));
        }
    }

    fn newcomer_field(
        &self,
        name: &'static str,
        shown: &str,
        hint: &str,
        change: fn(&mut Newcomer, String),
    ) -> Field {
        let mut text = typed(&self.theme, shown, hint);
        text.enabled = self.newcomer.as_ref().is_some_and(|it| !it.busy);
        text.changed = Some(hears(move |desk: &mut Self, text| {
            desk.edit_newcomer(|it| change(it, text));
            if name != "folder of the clone" {
                desk.look_at_place();
            }
        }));
        text.key = Some(Rc::new(|key| match key {
            Key::Enter { .. } => {
                super::enter(Self::finish_newcomer);
                true
            }
            Key::Escape => {
                super::enter(Self::uncover);
                true
            }
            _ => false,
        }));
        text
    }

    pub(super) fn newcomer_layer(&self) -> Option<Element> {
        if let Some(nest) = &self.nest {
            return Some(self.nest_panel(nest));
        }
        let own = self.newcomer.as_ref()?;
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let is_clone = own.kind == Kind::Clone;
        let (title, label, hint, action) = if is_clone {
            (
                self.say("克隆仓库", "Clone a Repository"),
                self.say("地址", "Address"),
                "https://github.com/user/repo.git",
                self.say("克隆", "Clone"),
            )
        } else {
            (
                self.say("新建空项目", "New Empty Project"),
                self.say("名称", "Name"),
                "my-project",
                self.say("新建", "Create"),
            )
        };
        let labeled = |label: &str, inner: Element| {
            column([words(label, 12.0, quiet).medium(), inner]).gap(5.0)
        };
        let mut first = self.newcomer_field("text", &own.text, hint, |it, text| it.text = text);
        // It gets the keyboard back when something did not work.
        first.focused = !own.busy;
        let first = field(first).name("new project");
        let mut parts = vec![
            words(title, 15.0, theme.foreground).semibold(),
            labeled(label, boxed(theme, first)),
        ];
        if !is_clone {
            let all = [
                (false, self.say("Git 仓库", "Git Repository")),
                (true, self.say("普通文件夹", "Plain Folder")),
            ];
            let kind = self.say("种类", "Kind");
            let choose = self.segments(kind, &all, own.plain, |desk, plain| {
                desk.edit_newcomer(|it| it.plain = plain);
            });
            parts.push(row([choose, space()]));
        }
        let parent = self.newcomer_field("parent", &own.parent, "~/", |it, text| it.parent = text);
        let choose = self.say("选择…", "Choose…");
        let line = row([
            boxed(theme, field(parent).name("folder for the project")).grow(),
            button(
                theme,
                choose,
                super::parts::Kind::Secondary,
                on(Self::choose_parent),
            ),
        ]);
        parts.push(labeled(self.say("放在", "It Goes To"), line.gap(8.0)));
        if !own.taken.is_null() {
            parts.push(self.taken_part(own));
        }
        if let Some(error) = &own.error {
            parts.push(words(error, 12.5, theme.destructive).lines(6));
        }
        let mut foot = vec![words(&own.progress, 12.0, quiet).grow()];
        if own.busy {
            foot.push(spinner(16.0));
        }
        let cancel = self.say("取消", "Cancel");
        foot.push(button(
            theme,
            cancel,
            super::parts::Kind::Quiet,
            on(Self::uncover),
        ));
        let faint = if own.busy { 0.5 } else { 1.0 };
        let action = if self.is_there().is_some() {
            let again = self.say("再克隆一份", "Clone Once More");
            let again = button(
                theme,
                again,
                super::parts::Kind::Secondary,
                on(Self::send_newcomer),
            );
            foot.push(again.opacity(faint));
            self.say("直接添加它", "Add That One")
        } else {
            action
        };
        let send = button(
            theme,
            action,
            super::parts::Kind::Primary,
            on(Self::finish_newcomer),
        );
        foot.push(send.opacity(faint));
        parts.push(row(foot).gap(8.0));
        let panel = column(parts).width(WIDE).gap(12.0).padding(18.0);
        Some(floating(theme, "new project form", panel))
    }

    /// Something is where the clone would go.
    fn taken_part(&self, own: &Newcomer) -> Element {
        let theme = &self.theme;
        let name = own.taken["folderName"].as_str().unwrap_or_default();
        if self.is_there().is_some() {
            let said = self.say(
                "这个仓库已经在那里了，不用再克隆",
                "This repository is there already, and needs no clone",
            );
            return row([
                icon("checkmark.circle", 14.0, theme.success),
                words(said, 12.5, theme.foreground).lines(2).grow(),
            ])
            .gap(8.0);
        }
        let said = match (own.taken["reason"] == "other-repository", self.chinese) {
            (true, true) => format!("那里的“{name}”是另一个仓库，换个文件夹名称："),
            (true, false) => format!("“{name}” there is another repository. Use another folder:"),
            (false, true) => format!("那里已经有“{name}”，换个文件夹名称："),
            (false, false) => format!("There is a “{name}” already. Use another folder:"),
        };
        let text = self.newcomer_field("folder of the clone", &own.folder, name, |it, text| {
            it.folder = text;
        });
        column([
            words(said, 12.5, theme.foreground).lines(2),
            boxed(theme, field(text).name("folder of the clone")),
        ])
        .gap(6.0)
    }

    // ---- several in a folder ----

    /// Looks for repositories in a folder that is none itself.
    pub(super) fn look_inside(&mut self, path: String, error: String) {
        let scan = new_id();
        self.nest = Some(Nest {
            name: leaf(&path).to_owned(),
            path: path.clone(),
            scan: scan.clone(),
            is_scanning: true,
            found: Vec::new(),
            left_out: HashSet::new(),
            together: true,
            busy: false,
            error: None,
        });
        let request = json!({ "path": path, "scanId": scan });
        self.client.ask(
            "projectGroups:scanNested",
            vec![request],
            move |desk, found| {
                let Some(nest) = desk.nest.as_mut().filter(|it| it.scan == scan) else {
                    return;
                };
                nest.is_scanning = false;
                nest.learn(&found.unwrap_or_default());
                if nest.found.is_empty() {
                    desk.nest = None;
                    desk.offer_plain_folder(path, &error);
                }
            },
        );
    }

    /// The search in a folder has found more.
    pub(super) fn hear_nest(&mut self, news: &Value) {
        let id = news["scanId"].as_str().unwrap_or_default();
        if let Some(nest) = self.nest.as_mut().filter(|it| it.scan == id) {
            nest.learn(&news["scan"]);
        }
    }

    fn import_nest(&mut self) {
        let Some(nest) = self.nest.as_mut().filter(|it| !it.busy) else {
            return;
        };
        let paths = nest.chosen();
        if paths.is_empty() {
            return;
        }
        let name = nest.name.trim();
        let name = if name.is_empty() {
            leaf(&nest.path)
        } else {
            name
        };
        let request = json!({
            "parentPath": nest.path, "groupName": name, "projectPaths": paths, "scanId": nest.scan,
            "mode": if nest.together { "group" } else { "separate" },
        });
        (nest.busy, nest.error) = (true, None);
        let import = "projectGroups:importNested";
        self.client.ask(import, vec![request], |desk, done| {
            let done = match done {
                Ok(done) => done,
                Err(error) => {
                    if let Some(nest) = desk.nest.as_mut() {
                        (nest.busy, nest.error) = (false, Some(error));
                    }
                    return;
                }
            };
            desk.nest = None;
            let all = done["projects"].as_array().into_iter().flatten();
            let failed = all.clone().filter(|it| it["status"] == "failed");
            let failed = failed.map(|it| {
                let path = it["path"].as_str().unwrap_or_default();
                let why = it["error"].as_str().unwrap_or_default();
                format!("{}: {why}", leaf(path))
            });
            let failed: Vec<String> = failed.collect();
            if !failed.is_empty() {
                let said = desk.say("有的仓库没有加进来：", "Some were not added:");
                desk.complain(format!("{said}\n{}", failed.join("\n")));
            }
            let first = all.filter_map(|it| it["projectId"].as_str()).next();
            if let Some(first) = first {
                desk.project_added(&json!({ "id": first }));
            }
        });
    }

    fn nest_panel(&self, nest: &Nest) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let (count, name) = (nest.found.len(), leaf(&nest.path));
        let title = match (nest.is_scanning && count == 0, self.chinese) {
            (true, true) => format!("正在“{name}”里找 Git 仓库…"),
            (true, false) => format!("Looking for Git repositories in “{name}”…"),
            (false, true) => format!("“{name}”里有 {count} 个 Git 仓库"),
            (false, false) => format!("There are {count} Git repositories in “{name}”"),
        };
        let mut head = vec![words(title, 15.0, theme.foreground).semibold().grow()];
        if nest.is_scanning {
            head.push(spinner(14.0));
        }
        let mut parts = vec![row(head).gap(8.0)];
        let chosen = nest.chosen().len();
        if count > 0 {
            let rows = nest.found.iter().map(|(path, name)| {
                let is_in = !nest.left_out.contains(path);
                let sign = if is_in {
                    icon("checkmark.circle.fill", 15.0, theme.primary)
                } else {
                    icon("circle", 15.0, quiet)
                };
                let within = path.strip_prefix(&nest.path);
                let place = within.map_or(path.as_str(), |it| it.trim_start_matches('/'));
                let own = path.clone();
                let mut line = vec![sign, words(name, 13.0, theme.foreground).grow()];
                if place != name {
                    line.push(words(place, 12.0, quiet).shrink());
                }
                row(line)
                    .key(path.clone())
                    .name(format!("{} {name}", if is_in { "take" } else { "leave" }))
                    .gap(9.0)
                    .height(32.0)
                    .pad_x(12.0)
                    .hover(theme.accent.alpha(0.6))
                    .on_click(on(move |desk| {
                        if let Some(nest) = desk.nest.as_mut() {
                            if !nest.left_out.remove(&own) {
                                nest.left_out.insert(own.clone());
                            }
                        }
                    }))
            });
            let rows: Vec<Element> = rows.collect();
            let list = scroll(rows).up_to((self.size.height - 420.0).clamp(96.0, 320.0));
            parts.push(column([list]).radius(9.0).border(theme.border));
            let title = if chosen == count {
                self.say("都不选", "Pick None")
            } else {
                self.say("全选", "Pick All")
            };
            let turn = on(move |desk: &mut Self| {
                if let Some(nest) = desk.nest.as_mut() {
                    nest.left_out = if chosen == count {
                        nest.found.iter().map(|it| it.0.clone()).collect()
                    } else {
                        HashSet::new()
                    };
                }
            });
            let told = if self.chinese {
                format!("选了 {chosen} 个")
            } else {
                format!("{chosen} picked")
            };
            parts.push(row([
                words(told, 12.0, quiet).grow(),
                button(theme, title, super::parts::Kind::Quiet, turn).height(26.0),
            ]));
            let ways = [
                (true, self.say("放进一个分组", "As a Group")),
                (false, self.say("分开添加", "One by One")),
            ];
            let how = self.say("怎么加", "How");
            let choose = self.segments(how, &ways, nest.together, |desk, together| {
                if let Some(nest) = desk.nest.as_mut() {
                    nest.together = together;
                }
            });
            let mut line = vec![choose];
            if nest.together {
                let hint = self.say("分组的名称", "Name of the group");
                let mut text = typed(theme, &nest.name, hint);
                text.changed = Some(hears(|desk: &mut Self, text| {
                    if let Some(nest) = desk.nest.as_mut() {
                        nest.name = text;
                    }
                }));
                line.push(boxed(theme, field(text).name("group name")).grow());
            }
            parts.push(row(line).gap(10.0));
        }
        if let Some(error) = &nest.error {
            parts.push(words(error, 12.5, theme.destructive).lines(6));
        }
        let path = nest.path.clone();
        let plain = on(move |desk: &mut Self| {
            desk.uncover();
            desk.add_plain_folder(&path);
        });
        let title = self.say("只当作普通文件夹", "Only as a Folder");
        let mut foot = vec![
            button(theme, title, super::parts::Kind::Secondary, plain),
            space(),
        ];
        if nest.busy {
            foot.push(spinner(16.0));
        }
        let cancel = self.say("取消", "Cancel");
        foot.push(button(
            theme,
            cancel,
            super::parts::Kind::Quiet,
            on(Self::uncover),
        ));
        let title = if self.chinese {
            format!("导入 {chosen} 个")
        } else {
            format!("Import {chosen}")
        };
        let act = on(Self::import_nest);
        let import = button(theme, &title, super::parts::Kind::Primary, act);
        let faint = if chosen == 0 || nest.busy { 0.5 } else { 1.0 };
        foot.push(import.opacity(faint));
        parts.push(row(foot).gap(8.0));
        let panel = column(parts).width(WIDE).gap(12.0).padding(18.0);
        floating(theme, "nested repositories", panel)
    }
}
