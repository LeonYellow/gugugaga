//! Projects the user put away. They are not listed among the others, and everything in them goes on.

use gugugaga_kit::element::*;
use gugugaga_kit::menu::Item;
use serde_json::{json, Value};

use super::model::{folder_project, Group, Project};
use super::parts::*;
use super::Desk;
use crate::backend::now;

const ROW: f64 = 30.0;

impl Desk {
    /// Those that were put away, the last one first.
    fn hidden_projects(&self) -> Vec<&Project> {
        let mut all: Vec<&Project> = self.projects.iter().collect();
        all.retain(|it| it.hidden.is_some());
        all.sort_by(|a, b| {
            let by_name = || super::sidebar::by_name(&a.name, &b.name);
            b.hidden.cmp(&a.hidden).then_with(by_name)
        });
        all
    }

    pub(super) fn is_hidden(&self, project: &str) -> bool {
        let mut all = self.projects.iter();
        all.any(|it| it.id == project && it.hidden.is_some())
    }

    /// Whether nothing is left of a group because all of its projects were put away. One that never had
    /// any stays.
    pub(super) fn is_put_away(&self, group: &Group) -> bool {
        let folders = self.spaces.get(&folder_project(&group.id));
        if folders.is_some_and(|it| !it.is_empty()) {
            return false;
        }
        let own = |it: &&Project| it.group.as_ref() == Some(&group.id);
        let mut own = self.projects.iter().filter(own).peekable();
        let inner = self
            .groups
            .iter()
            .filter(|it| it.parent.as_ref() == Some(&group.id) && it.id != group.id);
        own.peek().is_some()
            && own.all(|it| it.hidden.is_some())
            && inner.into_iter().all(|it| self.is_put_away(it))
    }

    fn mark_hidden(&mut self, project: &str, at: Option<u64>) {
        let mut all = self.projects.iter_mut();
        if let Some(own) = all.find(|it| it.id == project) {
            own.hidden = at;
        }
        let request = json!({ "repoId": project, "updates": { "hiddenAt": at } });
        self.client
            .ask("repos:update", vec![request], |desk, done| {
                if let Err(error) = done {
                    desk.complain(error);
                    desk.load_projects();
                }
            });
    }

    pub(super) fn hide_project(&mut self, project: &str) {
        let found = self.projects.iter().find(|it| it.id == project);
        let Some(name) = found.map(|it| it.name.clone()) else {
            return;
        };
        let at = now();
        self.mark_hidden(project, Some(at));
        let said = if self.chinese {
            format!("已隐藏 {name}。它的终端和 Agent 会接着运行，在列表下面的“已隐藏的项目”里能再显示出来")
        } else {
            format!("{name} is hidden. Its terminals and agents keep running. Show it again from the hidden projects below the list")
        };
        let own = project.to_owned();
        let undo = on(move |desk: &mut Self| {
            // Somebody may have hidden it again since.
            let mut all = desk.projects.iter();
            if all.any(|it| it.id == own && it.hidden == Some(at)) {
                desk.mark_hidden(&own, None);
            }
        });
        let title = self.say("撤销", "Undo").to_owned();
        self.tell(said, Some((title, undo)));
    }

    /// Lists a project again. What is left out of the list has to make an exception for it.
    pub(super) fn unhide_project(&mut self, project: &str) {
        self.mark_hidden(project, None);
        let host = self.host_of(project);
        self.arrange_by(|it| it.admit_also(project, &host));
        self.reveal_project(project);
    }

    pub(super) fn hide_item(&self, project: &Project) -> Item {
        let own = project.id.clone();
        item(
            self.say("在侧栏里隐藏", "Hide from Sidebar"),
            move |desk| desk.hide_project(&own),
        )
        .symbol("eye.slash")
        .into()
    }

    /// The same as a switch, on the page of a project.
    pub(super) fn hide_row(&self, project: &Value) -> Element {
        let title = self.say("在侧栏里隐藏", "Hide from Sidebar");
        let about = self.say(
            "也不在命令面板和新建工作区里列出。终端、Agent 和自动化照常运行",
            "Nor listed in the palette and for new workspaces. Terminals, agents and automations go on",
        );
        let id = project["id"].as_str().unwrap_or_default().to_owned();
        let turn = switch(Switch {
            on: self.is_hidden(&id),
            enabled: true,
            changed: Some(hears(move |desk: &mut Self, on: bool| {
                desk.mark_hidden(&id, on.then(now));
            })),
        });
        self.settings_row(title, about, vec![turn.name(title)])
    }

    /// Below the list, out of its way.
    pub(super) fn hidden_shelf(&self) -> Option<Element> {
        let hidden = self.hidden_projects();
        if hidden.is_empty() {
            return None;
        }
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let title = if self.chinese {
            format!("已隐藏的项目（{}）", hidden.len())
        } else {
            format!("Hidden Projects ({})", hidden.len())
        };
        let head = row([
            self.fold_sign(!self.shelf_open),
            words(title, 12.0, quiet).medium().grow(),
        ])
        .name("hidden projects")
        .gap(6.0)
        .height(ROW)
        .pad_x(10.0)
        .on_click(on(|desk| desk.shelf_open = !desk.shelf_open));
        let mut parts = vec![line(theme.border), head];
        if self.shelf_open {
            let show = self.say("显示", "Show");
            let rows = hidden.into_iter().map(|project| {
                let own = project.id.clone();
                let mut line = vec![
                    self.mark(&project.id, 16.0),
                    words(&project.name, 13.0, quiet).grow(),
                ];
                line.extend(project.host.as_ref().map(|_| icon("network", 11.0, quiet)));
                let act = on(move |desk: &mut Self| desk.unhide_project(&own));
                let button = button(theme, show, Kind::Quiet, act).height(24.0);
                line.push(button.name(format!("{show} {}", project.name)));
                row(line)
                    .key(format!("hidden {}", project.id))
                    .name(format!("hidden {}", project.name))
                    .gap(8.0)
                    .height(ROW)
                    .pad(0.0, 6.0, 0.0, 24.0)
            });
            let most = (self.size.height * 0.4).max(ROW * 2.0);
            parts.push(scroll(rows.collect::<Vec<_>>()).up_to(most));
        }
        Some(column(parts).key("shelf"))
    }
}
