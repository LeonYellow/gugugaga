//! All there is to go to and to do: what ⌘K offers.

use gugugaga_kit::element::*;
use serde_json::json;
use std::cmp::Reverse;
use std::rc::Rc;

use super::filter::Filter;
use super::{Goal, Palette, Section, Wide, FEW};
use crate::backend::now;
use crate::desk::agents::{self, Agent, Start, Work};
use crate::desk::commands::{Act, COMMANDS};
use crate::desk::model::{folder_project, Project, Room, Space, Tab};
use crate::desk::settings::everything;
use crate::desk::sidebar::ago;
use crate::desk::Desk;

/// How many tabs are shown before anything is typed. Nine tabs have a key.
const TABS: usize = 6;
const KEYS: usize = 9;

#[derive(Default)]
pub struct Reach {
    /// The tabs the user was in when it opened, the latest first. They stay in this order.
    tabs: Vec<String>,
    pub filter: Filter,
    /// The list is what there is to choose for the filter. What was typed before waits meanwhile.
    pub choosing: Option<String>,
}

impl Reach {
    pub fn new(tabs: Vec<String>) -> Self {
        Self {
            tabs,
            ..Self::default()
        }
    }

    /// Whether the list is about something else than everything.
    pub fn is_elsewhere(&self) -> bool {
        self.choosing.is_some()
    }
}

/// The first piece of what else is known of something in which all words are, unless its name says it.
fn evidence(typed: &[String], title: &str, all: &[String]) -> Option<String> {
    let has = |text: &str| {
        let text = text.to_lowercase();
        typed.iter().all(|word| text.contains(word.as_str()))
    };
    if typed.is_empty() || has(title) {
        return None;
    }
    let line = |it: &String| {
        let mut lines = it.lines();
        lines.find(|it| has(it)).map(|it| it.trim().to_owned())
    };
    all.iter().find_map(line)
}

type AltAction = (&'static str, Rc<dyn Fn(&mut Desk)>);

impl Desk {
    /// The projects that are not put away.
    pub(in crate::desk) fn shown_projects(&self) -> impl Iterator<Item = &Project> + Clone {
        self.projects.iter().filter(|it| it.hidden.is_none())
    }

    pub(super) fn reach_mut(&mut self) -> Option<&mut super::Reach> {
        self.palette.as_mut()?.reach_mut()
    }

    /// What there is for what is typed so far.
    pub(super) fn sections_of_all(
        &self,
        palette: &Palette,
        reach: &Reach,
        query: &str,
        typed: &[String],
    ) -> Vec<Section> {
        let wide = &palette.wide;
        if reach.choosing.is_some() {
            return self.filter_sections(&reach.filter, typed);
        }
        if typed.is_empty() {
            return self.first_sections(reach, wide);
        }
        let section = |title, goals| Section::new(title, goals);
        let mut all = vec![
            section(
                self.say("工作区", "Workspaces"),
                self.space_goals(reach, typed),
            ),
            section(self.say("标签", "Tabs"), self.tab_goals(reach, false)),
            section(self.say("快捷命令", "Quick commands"), self.quick_goals()),
            section(self.say("项目", "Projects"), self.project_goals(reach)),
            section(self.say("命令", "Commands"), self.act_goals()),
            section(self.say("设置", "Settings"), self.setting_goals()),
        ];
        let mut best: Vec<(u32, Section)> = all
            .drain(..)
            .map(|mut it| (it.narrow(typed), it.cut(super::MANY, wide)))
            .collect();
        best.sort_by_key(|it| Reverse(it.0));
        all = best.into_iter().map(|it| it.1).collect();
        all.push(section(self.say("新建", "New"), self.creation(query)));
        all
    }

    /// Before anything is typed: what waits for the user, and where they were.
    fn first_sections(&self, reach: &Reach, wide: &Wide) -> Vec<Section> {
        let mut spaces = self.space_goals(reach, &[]);
        spaces.retain(|it| Some(it.key.as_str()) != self.key_of_here().as_deref());
        let urgent = self.tab_goals(reach, true);
        let urgent_ids: std::collections::HashSet<&str> = urgent
            .iter()
            .filter_map(|it| it.key.strip_prefix("news "))
            .collect();
        let mut recent = self.recent_goals(reach);
        recent.retain(|it| {
            it.key
                .strip_prefix("recent ")
                .is_none_or(|id| !urgent_ids.contains(id))
        });
        vec![
            Section::new(self.say("需要你", "Needs you"), urgent).cut(FEW, wide),
            Section::new(self.say("最近的标签", "Recent tabs"), recent).cut(TABS, wide),
            Section::new(self.say("最近的工作区", "Recent workspaces"), spaces).cut(FEW, wide),
            Section::new(self.say("快捷命令", "Quick commands"), self.quick_goals()).cut(FEW, wide),
            Section::new(self.say("命令", "Commands"), self.act_goals()).cut(FEW, wide),
        ]
    }

    fn key_of_here(&self) -> Option<String> {
        self.workspace.as_ref().map(|it| format!("space {it}"))
    }

    fn project(&self, id: &str) -> Option<&Project> {
        self.projects.iter().find(|it| it.id == id)
    }

    /// The workspaces that may be listed, those of hidden projects not among them.
    fn spaces_within<'a>(&'a self, filter: &'a Filter) -> impl Iterator<Item = &'a Space> {
        self.shown_projects()
            .map(|it| it.id.clone())
            .chain(self.groups.iter().map(|it| folder_project(&it.id)))
            .flat_map(|it| self.spaces.get(&it).into_iter().flatten())
            .filter(|it| self.admits(filter, it))
    }

    /// All workspaces, those the user was in last first.
    fn space_goals(&self, reach: &Reach, typed: &[String]) -> Vec<Goal> {
        let mut spaces: Vec<&Space> = self.spaces_within(&reach.filter).collect();
        let visit = |id: &str| self.visits.iter().position(|it| it == id);
        spaces.sort_by_key(|it| (visit(&it.id).unwrap_or(usize::MAX), Reverse(it.active_at)));
        let theme = &self.theme;
        let goal = |space: &Space| {
            let project = self.project(&space.project);
            let plain = if space.is_folder() || project.is_some_and(|it| it.folder) {
                "folder"
            } else if space.main {
                "house"
            } else {
                "arrow.triangle.branch"
            };
            let sign = match self.work_in(&space.id) {
                Some(Work::Waiting) => icon("hand.raised.fill", 14.0, theme.warning),
                Some(Work::Working) => spinner(13.0),
                Some(Work::Done) => icon("checkmark.circle.fill", 14.0, theme.success),
                None => icon(plain, 14.0, theme.muted_foreground),
            };
            let id = space.id.clone();
            let mut known = vec![space.comment.clone()];
            known.extend(space.links.iter().map(|it| {
                let kind = if it.is_pull { "PR" } else { "Issue" };
                format!("{kind} #{} {}", it.number, it.title)
            }));
            let branch = (space.branch != space.name).then(|| space.branch.clone());
            let mut detail = branch.unwrap_or_default();
            if let Some(found) = evidence(typed, &format!("{} {detail}", space.name), &known) {
                detail = found;
            } else if self.workspace.as_deref() == Some(space.id.as_str()) {
                detail = format!("{detail}  {}", self.say("当前", "Current"));
            } else if space.active_at > 0 {
                detail = format!("{detail}  {}", ago(self.chinese, space.active_at, now()));
            }
            let host = project.and_then(|it| it.host.as_deref());
            let host = host.map(|it| self.host_name(it)).unwrap_or_default();
            Goal {
                key: format!("space {}", space.id),
                sign,
                title: space.name.clone(),
                detail: detail.trim().to_owned(),
                words: format!("{} {} {host}", space.branch, known.join(" ")),
                tail: self.owner_name(space),
                go: Rc::new(move |desk| desk.go_to(&id)),
            }
        };
        spaces.into_iter().map(goal).collect()
    }

    fn tab_goal(&self, space: (&str, &str), group: &str, tab: &Tab, key: String) -> Goal {
        let agent = self.agent_of(tab);
        let (id, group, tab_id) = (space.0.to_owned(), group.to_owned(), tab.id.clone());
        let said = agent.map(|it| it.said.clone()).unwrap_or_default();
        let title = match agent.filter(|it| !it.prompt.is_empty()) {
            Some(agent) => agent.title(),
            None => self.tab_title(tab),
        };
        let kind = agent.map(|it| agents::name(&it.kind)).unwrap_or_default();
        let place = tab.entity.as_str();
        Goal {
            key,
            sign: self.tab_sign(tab, 14.0, crate::desk::room::kind_sign(&tab.kind)),
            title,
            detail: said,
            words: format!("{kind} {} {place} {}", self.tab_title(tab), space.1),
            tail: space.1.to_owned(),
            go: Rc::new(move |desk| {
                desk.go_to_tab(&id, &group, &tab_id);
            }),
        }
    }

    /// Goes to a tab, wherever that is.
    fn go_to_tab(&mut self, workspace: &str, group: &str, tab: &str) {
        if self.workspace.as_deref() != Some(workspace) {
            self.enter_workspace(workspace);
        }
        self.mode = crate::desk::Mode::Workspace;
        self.show_tab(group, tab);
    }

    /// The workspaces with tabs, each with its name and what is in it.
    fn rooms_within<'a>(&'a self, filter: &'a Filter) -> Vec<((&'a str, &'a str), &'a Room)> {
        let spaces = self.spaces_within(filter);
        let spaces = spaces.map(|it| (it.id.as_str(), it.name.as_str()));
        spaces
            .filter_map(|it| Some((it, self.rooms.get(it.0)?)))
            .collect()
    }

    /// The tabs of all workspaces, or only those with an agent that wants the user.
    fn tab_goals(&self, reach: &Reach, urgent: bool) -> Vec<Goal> {
        let mut goals = Vec::new();
        let in_sight = self.panes_in_sight();
        for (space, room) in self.rooms_within(&reach.filter) {
            for (group, tabs) in &room.groups {
                for tab in tabs.iter().filter_map(|it| room.tabs.get(it)) {
                    let agent = self.agent_of(tab);
                    let mut panes = tab.panes.keys().map(|it| format!("{}:{it}", tab.id));
                    let is_here = panes.any(|it| in_sight.contains(&it));
                    if urgent && (is_here || !agent.is_some_and(Agent::is_news)) {
                        continue;
                    }
                    let waits = agent.is_some_and(|it| it.work == Work::Waiting);
                    let key = format!("{} {}", if urgent { "news" } else { "tab" }, tab.id);
                    // Those that cannot go on come before those that are done.
                    goals.push((!waits, self.tab_goal(space, group, tab, key)));
                }
            }
        }
        goals.sort_by_key(|it| it.0);
        goals.into_iter().map(|it| it.1).collect()
    }

    /// The tabs the user was in, without the one they are in.
    fn recent_goals(&self, reach: &Reach) -> Vec<Goal> {
        let rooms = self.rooms_within(&reach.filter);
        let here = self.current_tab().map(|it| it.id.as_str());
        let chord = self.keymap.of("workspace.selectByIndex");
        let mut goals: Vec<Goal> = Vec::new();
        for id in reach.tabs.iter().filter(|it| Some(it.as_str()) != here) {
            let found = rooms
                .iter()
                .find_map(|(space, room)| Some((*space, room.group_of(id)?, room.tabs.get(id)?)));
            let Some((space, group, tab)) = found else {
                continue;
            };
            let mut goal = self.tab_goal(space, group, tab, format!("recent {id}"));
            if goals.len() < KEYS && !chord.is_empty() {
                let own = chord.replace('1', &(goals.len() + 1).to_string());
                goal.tail = format!("{}   {own}", goal.tail);
            }
            goals.push(goal);
        }
        goals
    }

    /// Goes to one of the first tabs of the list by its number, from zero.
    pub(in crate::desk) fn choose_recent(&mut self, at: usize) {
        let keys = self.sections().into_iter().flat_map(|it| it.goals);
        let mut keys = keys.map(|it| it.key).filter(|it| it.starts_with("recent "));
        if let Some(key) = keys.nth(at) {
            self.choose_goal(Some(key), false);
        }
    }

    /// Projects and groups, which the sidebar then shows.
    fn project_goals(&self, reach: &Reach) -> Vec<Goal> {
        let kind = self.say("项目", "Project");
        let projects = self.shown_projects().filter(|it| reach.filter.admits(it));
        let projects = projects.map(|project| {
            let id = project.id.clone();
            Goal {
                key: format!("project {}", project.id),
                sign: self.mark(&project.id, 16.0),
                title: project.name.clone(),
                detail: self.short_path(&project.path),
                words: "项目 仓库 project repo".into(),
                tail: kind.into(),
                go: Rc::new(move |desk| desk.reveal_project(&id)),
            }
        });
        let groups = self.groups.iter().filter(|_| !reach.filter.is_on());
        let groups = groups.map(|group| {
            let id = group.id.clone();
            Goal {
                key: format!("group {}", group.id),
                sign: icon("folder", 14.0, self.theme.muted_foreground),
                title: group.name.clone(),
                detail: group
                    .path
                    .as_deref()
                    .map(|it| self.short_path(it))
                    .unwrap_or_default(),
                words: "分组 group".into(),
                tail: self.say("分组", "Group").into(),
                go: Rc::new(move |desk| desk.reveal_group(&id)),
            }
        });
        projects.chain(groups).collect()
    }

    /// The pages of the settings and what is on them, and those of each project.
    fn setting_goals(&self) -> Vec<Goal> {
        let quiet = self.theme.muted_foreground;
        let all = everything(|it| self.matters(it));
        let settings = all
            .into_iter()
            // `view.plugins` and `app.shortcuts` already expose these pages in Commands (with shortcuts).
            .filter(|hit| {
                !(hit.title.is_none()
                    && matches!(
                        hit.page,
                        crate::desk::settings::Page::Plugins | crate::desk::settings::Page::Keys
                    ))
            })
            .map(|hit| {
                let (page, title) = (hit.page, hit.title);
                let within = self.say(hit.within.0, hit.within.1);
                let name = title.map_or(within, |it| self.say(it.0, it.1));
                let of_page = if title.is_none() {
                    "设置 settings"
                } else {
                    ""
                };
                Goal {
                    key: format!("setting {page:?} {}", title.map_or("", |it| it.0)),
                    sign: icon(hit.symbol, 14.0, quiet),
                    title: name.into(),
                    detail: String::new(),
                    words: format!("{of_page} {}", hit.words),
                    tail: if title.is_some() {
                        within.into()
                    } else {
                        self.say("设置", "Settings").into()
                    },
                    go: Rc::new(move |desk| desk.show_setting(page, title)),
                }
            });
        let projects = self.shown_projects().map(|project| {
            let id = project.id.clone();
            Goal {
                key: format!("setting of {}", project.id),
                sign: self.mark(&project.id, 16.0),
                title: if self.chinese {
                    format!("{} 的设置", project.name)
                } else {
                    format!("Settings of {}", project.name)
                },
                detail: String::new(),
                words: "项目设置 project settings 脚本 script".into(),
                tail: self.say("设置", "Settings").into(),
                go: Rc::new(move |desk| desk.open_project_settings(&id)),
            }
        });
        settings.chain(projects).collect()
    }

    /// What ⌘↩ does with a line, and how that is called.
    pub(super) fn other_way(&self, key: &str) -> Option<AltAction> {
        let make = self.say("新建工作区", "New workspace");
        let project = self.project(key.strip_prefix("project ")?)?;
        let id = project.id.clone();
        let act: Rc<dyn Fn(&mut Self)> = Rc::new(move |desk| desk.new_workspace(&id, ""));
        (!project.folder).then_some((make, act))
    }

    /// Everything that can be done, what is wanted most first.
    fn act_goals(&self) -> Vec<Goal> {
        let theme = &self.theme;
        let act = |id: &str, symbol: &str, (zh, en), go: Rc<dyn Fn(&mut Self)>| Goal {
            key: format!("act-{id}"),
            sign: icon(symbol, 14.0, theme.muted_foreground),
            title: self.say(zh, en).into(),
            detail: String::new(),
            // Found by either name, whatever language it is shown in.
            words: format!("{zh} {en}"),
            tail: self.keymap.of(id),
            go,
        };
        let mut goals = Vec::new();
        for command in COMMANDS {
            let Act::Do(go) = command.act else { continue };
            if command.id == "worktree.palette"
                || command.id == "terminal.switchInputSource"
                || command.id.starts_with("tab.newAgent.")
                || !self.can(command)
            {
                continue;
            }
            if command.id == "tab.newAgent" {
                goals.extend(self.agent_goals());
                continue;
            }
            goals.push(act(command.id, command.symbol, command.names, Rc::new(go)));
        }
        if let Some(space) = self.current_space().cloned() {
            let on_space = |id, symbol, names, go: fn(&mut Self, &Space)| {
                let own = space.clone();
                act(id, symbol, names, Rc::new(move |desk| go(desk, &own)))
            };
            goals.push(if space.pinned {
                let names = ("取消置顶工作区", "Unpin Workspace");
                on_space("unpin", "pin.slash", names, |desk, it| {
                    desk.update_space(&it.id, json!({ "isPinned": false }));
                })
            } else {
                on_space(
                    "pin",
                    "pin",
                    ("置顶工作区", "Pin Workspace"),
                    |desk, it| {
                        desk.update_space(&it.id, json!({ "isPinned": true }));
                    },
                )
            });
            goals.push(if self.muted.contains(&space.id) {
                let names = ("恢复这里的通知", "Unmute Notifications Here");
                on_space("unmute", "bell", names, |desk, it| desk.mute(&it.id, false))
            } else {
                let names = ("静音这里的通知", "Mute Notifications Here");
                on_space("mute", "bell.slash", names, |desk, it| {
                    desk.mute(&it.id, true);
                })
            });
        }
        let look = |id, symbol, names, theme: &'static str| {
            let go = move |desk: &mut Self| desk.change_settings(json!({ "theme": theme }));
            act(id, symbol, names, Rc::new(go))
        };
        goals.extend([
            look(
                "system",
                "circle.lefthalf.filled",
                ("外观：跟随系统", "Appearance: System"),
                "system",
            ),
            look(
                "light",
                "sun.max",
                ("外观：浅色", "Appearance: Light"),
                "light",
            ),
            look(
                "dark",
                "moon.stars",
                ("外观：深色", "Appearance: Dark"),
                "dark",
            ),
            act(
                "agents",
                "arrow.clockwise",
                ("重新检测已安装的 Agent", "Look for Installed Agents Again"),
                Rc::new(Self::look_for_agents_again),
            ),
            act(
                "group",
                "folder.badge.plus",
                ("新建分组…", "New Group…"),
                Rc::new(|desk| desk.new_group(None)),
            ),
        ]);
        goals
    }

    /// Each agent there is to start.
    fn agent_goals(&self) -> Vec<Goal> {
        let first = self.default_agent();
        let goal = |kind: &String| {
            let (own, name) = (kind.clone(), agents::name(kind));
            let shortcut = Some(kind) == first.as_ref();
            Goal {
                key: format!("start-{kind}"),
                sign: agents::sign(&self.theme, kind, 14.0),
                title: format!("{} {name}", self.say("启动", "Start")),
                detail: String::new(),
                words: format!("启动 新建 start new agent {kind}"),
                tail: if shortcut {
                    self.keymap.of("tab.newAgent")
                } else {
                    String::new()
                },
                go: Rc::new(move |desk| desk.open_agent(&own, Start::default())),
            }
        };
        // The way the user does not usually take.
        let other = |kind: &String| {
            let (own, name) = (kind.clone(), agents::name(kind));
            let chats = self.prefers_chat(kind);
            let title = match (chats, self.chinese) {
                (true, true) => format!("在终端中启动 {name}"),
                (true, false) => format!("Start {name} in a Terminal"),
                (false, true) => format!("和 {name} 聊天"),
                (false, false) => format!("Chat with {name}"),
            };
            Goal {
                key: format!("other-{kind}"),
                sign: agents::sign(&self.theme, kind, 14.0),
                title,
                detail: String::new(),
                words: format!("聊天 终端 启动 新建 chat terminal start new agent {kind}"),
                tail: String::new(),
                go: Rc::new(move |desk| {
                    if chats {
                        desk.start_agent(&own, Start::default());
                    } else {
                        desk.new_chat(&own, "", None);
                    }
                }),
            }
        };
        let usual = self.installed.iter().map(goal);
        let others = self
            .installed
            .iter()
            .filter(|it| self.chatting.contains(*it));
        usual.chain(others.map(other)).collect()
    }
    /// A workspace by the name that was typed, in the project the user is in.
    fn creation(&self, name: &str) -> Vec<Goal> {
        let own = self.workspace.as_deref().and_then(|it| it.split_once("::"));
        let mut git = self.shown_projects().filter(|it| !it.folder);
        let own = git
            .clone()
            .find(|it| Some(it.id.as_str()) == own.map(|it| it.0));
        let Some(project) = own.or_else(|| git.next()) else {
            return Vec::new();
        };
        let (id, wanted) = (project.id.clone(), name.to_owned());
        vec![Goal {
            key: "create".into(),
            sign: icon("plus.square", 14.0, self.theme.muted_foreground),
            title: if self.chinese {
                format!("新建工作区“{name}”")
            } else {
                format!("New Workspace “{name}”")
            },
            detail: String::new(),
            words: String::new(),
            tail: project.name.clone(),
            go: Rc::new(move |desk| desk.new_workspace(&id, &wanted)),
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_why_something_was_found() {
        let typed = |text: &str| -> Vec<String> {
            text.split_whitespace().map(ToOwned::to_owned).collect()
        };
        let all = [
            "先修 A\n再看登录 token".to_owned(),
            "PR #12 Login".to_owned(),
        ];
        let of = |text: &str| evidence(&typed(text), "fix-login", &all);
        assert_eq!(of("token").as_deref(), Some("再看登录 token"));
        assert_eq!(of("#12").as_deref(), Some("PR #12 Login"));
        assert_eq!((of("login"), of("nothing"), of("")), (None, None, None));
    }
}
