//! The list of groups, projects and workspaces, with what the agents in them do.

pub mod choices;
pub mod inbox;
pub mod peek;
mod ranks;
mod row;
mod walk;

use gugugaga_kit::element::*;
use gugugaga_kit::list::{List, RowHeight};
use gugugaga_kit::menu::Item;
use std::cmp::Reverse;
use std::rc::Rc;

use self::choices::{Grouping, Mark, Sorting};
pub use self::ranks::Look;
use self::ranks::Section;
pub use self::ranks::{by_name, family, PINNED};
pub use self::walk::Walk;
use super::agents::{Agent, Work};
use super::chat::GlobalChat;
use super::drag::Load;
use super::model::{folder_project, Group, Project, Space};
use super::parts::*;
use super::{Desk, Mode};

/// What stands above the projects and can be hidden: the setting that says so, and its name.
pub const ENTRIES: [(&str, &str, &str); 2] = [
    ("showHistoryButton", "历史会话", "Session History"),
    ("showMissionButton", "指挥室", "Mission Control"),
];

pub const NARROWEST: f64 = 200.0;
pub const WIDEST: f64 = 480.0;
/// The name of the app has no room in one that is narrower.
const NAMELESS: f64 = 250.0;
pub const HEADER: f64 = 36.0;
/// How far what is in a group is set in.
pub const STEP: f64 = 14.0;

/// One row, with how deep in groups it is.
#[allow(clippy::large_enum_variant)]
pub enum Line {
    ChatsHeader(usize),
    GlobalChat(GlobalChat),
    MoreChats(usize),
    Header,
    Section(Section),
    Group(Group, usize),
    Project(Project, usize),
    Space(Row),
    Agent(String, Agent, usize),
    /// How many workspaces of a project were made elsewhere and are not listed.
    Strangers(String, usize, usize),
    /// A workspace that is being made.
    Making(String, usize),
    Hint(&'static str),
    /// The user's own choices leave nothing to show.
    AllLeftOut,
}

pub struct Row {
    pub space: Space,
    /// When set, this row merges a single-workspace project and its only workspace into 1 compact row.
    pub project: Option<Project>,
    pub depth: usize,
    /// It is not below its project, and so says which one that is.
    apart: bool,
    /// How many are below it, shown or not.
    below: usize,
    folded: bool,
    /// The branch, when that is worth a line of its own.
    branch: Option<String>,
}

impl Line {
    pub fn height(&self) -> f64 {
        match self {
            Self::ChatsHeader(_) | Self::Header | Self::Section(_) => 30.0,
            Self::GlobalChat(_) => 32.0,
            Self::MoreChats(_) | Self::Agent(..) | Self::Strangers(..) => 27.0,
            Self::Space(it) if it.branch.is_some() => 48.0,
            Self::Making(..) => 48.0,
            _ => 34.0,
        }
    }

    pub fn key(&self) -> String {
        match self {
            Self::ChatsHeader(_) => "chats-header".into(),
            Self::GlobalChat(it) => format!("gchat-{}", it.id),
            Self::MoreChats(_) => "more-chats".into(),
            Self::Header => "projects-header".into(),
            Self::Section(it) => it.key.clone(),
            Self::Group(it, _) => format!("group-{}", it.id),
            Self::Project(it, _) => format!("project-{}", it.id),
            Self::Space(it) => it.space.id.clone(),
            Self::Agent(pane, ..) => format!("agent-{pane}"),
            Self::Strangers(project, ..) => format!("strangers-{project}"),
            Self::Making(id, _) => format!("making-{id}"),
            Self::Hint(_) | Self::AllLeftOut => "hint".into(),
        }
    }
}

/// What stands side by side at the top, or in one group.
pub enum Entry<'a> {
    Group(&'a Group),
    Project(&'a Project),
}

/// How long ago something was, in one short word.
pub fn ago(chinese: bool, then: u64, now: u64) -> String {
    let minutes = now.saturating_sub(then) / 60_000;
    let (count, zh, en) = match minutes {
        0 => return if chinese { "现在" } else { "now" }.into(),
        1..60 => (minutes, "分", "m"),
        60..1440 => (minutes / 60, "时", "h"),
        1440..43200 => (minutes / 1440, "天", "d"),
        _ => (minutes / 43200, "个月", "mo"),
    };
    format!("{count}{}", if chinese { zh } else { en })
}

/// The same as a part of a sentence.
pub fn since(chinese: bool, then: u64, now: u64) -> String {
    match (now.saturating_sub(then) < 60_000, chinese) {
        (true, true) => "刚刚".into(),
        (true, false) => "just now".into(),
        (false, true) => ago(true, then, now) + "前",
        (false, false) => ago(false, then, now) + " ago",
    }
}

/// How long it takes until a moment. A part of a minute counts as one.
pub fn left(chinese: bool, now: u64, then: u64) -> String {
    ago(chinese, now, then.max(now) + 59_999)
}

/// Workspaces that were made from another one come right below it, and how deep each of them is.
fn families<'a>(spaces: &[&'a Space]) -> Vec<(&'a Space, usize)> {
    fn add<'a>(of: &'a Space, depth: usize, all: &[&'a Space], out: &mut Vec<(&'a Space, usize)>) {
        // Somebody may have made two of them each other's parents.
        if out.iter().any(|it| it.0.id == of.id) {
            return;
        }
        out.push((of, depth));
        // Below the project's own checkout would be everything.
        let is_child = |it: &&&Space| !of.main && it.parent.as_ref() == Some(&of.id);
        for child in all.iter().filter(is_child) {
            add(child, depth + 1, all, out);
        }
    }
    let mut out = Vec::new();
    let there = |id: &String| spaces.iter().any(|it| it.id == *id && !it.main);
    for space in spaces {
        if !space.parent.as_ref().is_some_and(there) {
            add(space, 0, spaces, &mut out);
        }
    }
    for space in spaces {
        add(space, 0, spaces, &mut out);
    }
    out
}

/// Groups and projects in the order the user gave them, with the numbers that say so. Groups without
/// one come first, projects without one keep the order in which they were added.
pub fn entries<'a>(
    groups: &'a [Group],
    projects: &'a [Project],
    parent: Option<&str>,
) -> Vec<(f64, Entry<'a>)> {
    // What belongs to a group that is gone stands at the top.
    let known = |id: &'a Option<String>| {
        let id = id.as_deref();
        id.filter(|id| groups.iter().any(|it| it.id == *id))
    };
    let mut all: Vec<((f64, f64), Entry)> = Vec::new();
    for group in groups.iter().filter(|it| known(&it.parent) == parent) {
        let rank = group.order.unwrap_or(f64::NEG_INFINITY);
        all.push(((rank, group.place), Entry::Group(group)));
    }
    for (at, project) in projects.iter().enumerate() {
        if known(&project.group) == parent {
            let rank = project.order.unwrap_or(at as f64 * 1000.0);
            all.push(((rank, at as f64), Entry::Project(project)));
        }
    }
    all.sort_by(|a, b| a.0 .0.total_cmp(&b.0 .0).then(a.0 .1.total_cmp(&b.0 .1)));
    all.into_iter().map(|it| (it.0 .0, it.1)).collect()
}

impl Desk {
    pub(super) fn sidebar(&self) -> Element {
        let theme = &self.theme;
        let top = row([
            if self.sidebar_span() - 1.0 < NAMELESS {
                space()
            } else {
                let name = words(self.say("咕咕嘎嘎", "GuguGaga"), 13.0, theme.foreground);
                name.semibold().grow()
            },
            self.step_button("chevron.left", ("后退", "Back"), "worktree.history.back", 1),
            self.step_button(
                "chevron.right",
                ("前进", "Forward"),
                "worktree.history.forward",
                -1,
            ),
            symbol(
                theme,
                "sidebar.left",
                self.say("收起侧栏", "Hide sidebar"),
                on(|desk| {
                    desk.sidebar_hidden = true;
                }),
            ),
        ])
        .height(HEADER)
        .pad(0.0, 8.0, 0.0, self.lights())
        .drags_window();
        let mut search = typed(
            theme,
            &self.search,
            if self.inbox.open {
                self.say("搜索活动", "Search activity")
            } else {
                self.say("搜索工作区", "Search workspaces")
            },
        );
        search.changed = Some(hears(|desk, text| desk.search = text));
        search.key = Some(Rc::new(|key| {
            match key {
                Key::Enter { .. } => super::enter(Self::take_first_found),
                Key::Escape => super::enter(Self::end_search),
                _ => return false,
            }
            true
        }));
        let search = row([
            icon("magnifyingglass", 14.0, theme.muted_foreground),
            field(search).name("search"),
        ])
        .gap(6.0)
        .height(30.0)
        .pad_x(9.0)
        .radius(7.0)
        .background(theme.sidebar_accent);
        let nav_item = |active: bool,
                        sign: &str,
                        zh: &'static str,
                        en: &'static str,
                        cmd: &str,
                        badge: Option<String>,
                        act: Handler<Click>| {
            let title = self.say(zh, en);
            let entry = ENTRIES.iter().find(|it| it.1 == zh);
            if entry.is_some_and(|it| !self.shows_entry(it.0)) {
                return None;
            }
            let color = if active {
                theme.foreground
            } else {
                theme.muted_foreground
            };
            let mut parts = vec![icon(sign, 14.0, color)];
            if let Some(badge) = badge {
                parts.push(
                    words(
                        badge,
                        10.0,
                        if active {
                            theme.foreground
                        } else {
                            theme.primary
                        },
                    )
                    .semibold(),
                );
            }
            let keys = self.keymap.of(cmd);
            let shown = row(parts)
                .name(title)
                .hint(format!("{title} {keys}").trim_end().to_owned())
                .justify(Align::Center)
                .gap(3.0)
                .height(28.0)
                .pad_x(4.0)
                .radius(7.0)
                .grow()
                .background_if(
                    active,
                    theme.accent.alpha(if theme.dark { 0.72 } else { 1.0 }),
                )
                .hover(theme.sidebar_accent)
                .on_click(act);
            Some(match entry {
                Some((key, ..)) => shown.on_menu(menu(move |desk| desk.way_menu(key))),
                None => shown,
            })
        };
        let news = self.count_news();
        let new_chat_title = self.say("新聊天", "New Chat");
        let new_chat_btn = row([
            icon("square.and.pencil", 13.5, theme.primary),
            words(new_chat_title, 13.0, theme.foreground)
                .medium()
                .grow(),
            words(self.keymap.of("chat.new"), 11.0, theme.muted_foreground),
        ])
        .name(new_chat_title)
        .hint(
            format!("{new_chat_title} {}", self.keymap.of("chat.new"))
                .trim_end()
                .to_owned(),
        )
        .gap(8.0)
        .height(32.0)
        .pad_x(10.0)
        .radius(8.0)
        .background(theme.primary.alpha(if theme.dark { 0.16 } else { 0.12 }))
        .hover(theme.primary.alpha(if theme.dark { 0.25 } else { 0.20 }))
        .on_click(on(Desk::new_global_chat));
        let nav = [
            nav_item(
                self.inbox.open,
                if news > 0 { "bell.badge" } else { "bell" },
                "活动",
                "Activity",
                "view.activity",
                (news > 0).then(|| news.to_string()),
                on(Desk::toggle_inbox),
            ),
            nav_item(
                self.mode == Mode::History,
                "clock.arrow.circlepath",
                "历史会话",
                "Session History",
                "view.history",
                None,
                on(Desk::open_history),
            ),
            nav_item(
                self.mode == Mode::Mission,
                "target",
                "指挥室",
                "Mission Control",
                "view.mission",
                None,
                on(Desk::open_mission_control),
            ),
        ];
        let nav_items: Vec<Element> = nav.into_iter().flatten().collect();
        let nav = if nav_items.is_empty() {
            row([]).height(0.0)
        } else {
            row(nav_items).gap(2.0).pad(2.0, 8.0, 4.0, 8.0)
        };
        let foot = row([
            space(),
            symbol(
                theme,
                "gearshape",
                self.say("设置", "Settings"),
                on(|desk| desk.open_settings(super::settings::Page::General)),
            ),
        ])
        .pad(4.0, 8.0, 6.0, 8.0);
        let side = column([
            top,
            row([search.grow()]).pad(4.0, 8.0, 4.0, 8.0),
            row([new_chat_btn.grow()]).pad(2.0, 8.0, 4.0, 8.0),
            nav,
            if self.inbox.open {
                self.inbox_page()
            } else {
                column([self.workspace_list()])
                    .with_some(self.way_up())
                    .key("sidebar list")
                    .grow()
                    .on_hover(hears(|desk, inside| desk.order_held = inside))
                    .on_drop(hears(Self::add_folders))
            },
        ])
        .with_some(self.hidden_shelf().filter(|_| !self.inbox.open))
        .key("sidebar")
        .width((self.sidebar_span() - 1.0).max(0.0))
        .background(theme.sidebar);
        let side = match self.picks_bar() {
            Some(bar) => side.with(bar),
            None => side,
        };
        side.with(foot)
    }

    pub(super) fn shows_entry(&self, key: &str) -> bool {
        self.settings[key] != false
    }

    /// Those that nobody needs can go. They are still there in the menu bar and in the palette.
    fn way_menu(&self, key: &'static str) -> Vec<Item> {
        let hide = item(
            self.say("在侧栏里隐藏", "Hide in the Sidebar"),
            move |desk| {
                desk.change_settings(serde_json::json!({ key: false }));
                let said = desk.say(
                    "已隐藏。在 设置 › 外观 里能再显示",
                    "Hidden. Show it again in Settings › Appearance",
                );
                let back = on(move |desk: &mut Self| {
                    desk.change_settings(serde_json::json!({ key: true }));
                });
                let undo = desk.say("撤销", "Undo");
                desk.tell(said.into(), Some((undo.into(), back)));
            },
        );
        vec![hide.symbol("eye.slash").into()]
    }

    /// A way back to where the user was, or forward again. It is faint when it leads nowhere.
    fn step_button(
        &self,
        sign: &str,
        said: (&'static str, &'static str),
        id: &str,
        by: isize,
    ) -> Element {
        let theme = &self.theme;
        let title = self.say(said.0, said.1);
        let leads = self.can_walk(by);
        let color = if leads {
            theme.muted_foreground
        } else {
            theme.muted_foreground.alpha(0.35)
        };
        let shown = row([icon(sign, 12.0, color)])
            .name(title)
            .hint(format!("{title} {}", self.keymap.of(id)))
            .justify(Align::Center)
            .size(22.0, 26.0)
            .radius(6.0);
        if leads {
            shown
                .hover(theme.accent)
                .on_click(on(move |desk| desk.walk_back(by)))
        } else {
            shown
        }
    }

    /// Everything the sidebar shows, from top to bottom.
    pub(super) fn lines(&self) -> Vec<Line> {
        let wanted = self.search.trim().to_lowercase();
        let look = self.look();
        let mut lines = Vec::new();
        let mut global: Vec<&GlobalChat> = self.listed_global_chats();
        if !wanted.is_empty() {
            global.retain(|g| {
                g.display_title(self.chinese)
                    .to_lowercase()
                    .contains(&wanted)
                    || self
                        .chat_context_label(&g.id)
                        .is_some_and(|ctx| ctx.to_lowercase().contains(&wanted))
            });
        }
        if !global.is_empty() {
            lines.push(Line::ChatsHeader(global.len()));
            if !self.folded.contains("recent-chats") || !wanted.is_empty() {
                const CAP: usize = 6;
                let show_all = self.show_all_chats || !wanted.is_empty();
                let visible = if show_all {
                    global.len()
                } else {
                    global.len().min(CAP)
                };
                for g in global.iter().take(visible) {
                    lines.push(Line::GlobalChat((*g).clone()));
                }
                if global.len() > CAP && wanted.is_empty() {
                    lines.push(Line::MoreChats(global.len() - CAP));
                }
            }
        }
        lines.push(Line::Header);
        let before = lines.len();
        let mut pinned: Vec<&Space> = self.spaces.values().flatten().collect();
        pinned.retain(|it| look.pinned.contains(&it.id) && look.keeps(it));
        if !pinned.is_empty() {
            self.in_order(&mut pinned);
            let section = self.pinned_section(pinned.len());
            self.add_section(section, &pinned, &look, &mut lines);
        }
        if self.choices.grouping == Grouping::Project {
            self.add_entries(None, 0, &look, &wanted, &mut lines);
        } else {
            let making = self.makings_of(None, &wanted).into_iter();
            lines.extend(making.map(|it| Line::Making(it, 0)));
            for (section, spaces) in self.sections_of(&look) {
                self.add_section(section, &spaces, &look, &mut lines);
            }
        }
        if lines.len() == before {
            lines.push(if !wanted.is_empty() {
                Line::Hint(self.say("没有找到", "Nothing found"))
            } else if self.choices.count() > 0 {
                Line::AllLeftOut
            } else if !self.projects.is_empty() {
                Line::Hint(self.say(
                    "项目都隐藏了，在下面能再显示出来",
                    "Every project is hidden. Show one again below",
                ))
            } else {
                Line::Hint(self.say("还没有项目", "No projects yet"))
            });
        }
        lines
    }

    fn add_section(&self, section: Section, spaces: &[&Space], look: &Look, lines: &mut Vec<Line>) {
        let folded = self.folded.contains(&section.key) && look.wanted.is_empty();
        lines.push(Line::Section(section));
        if !folded {
            self.add_spaces(spaces, (0, true), look, lines);
        }
    }

    /// Groups and projects in the order the user gave them, or by when they were used.
    fn entries_in(&self, parent: Option<&str>) -> Vec<Entry<'_>> {
        let all = entries(&self.groups, &self.projects, parent).into_iter();
        let mut all: Vec<Entry> = all.map(|it| it.1).collect();
        all.retain(|it| match it {
            Entry::Project(it) => it.hidden.is_none(),
            Entry::Group(it) => !self.is_put_away(it),
        });
        if self.choices.projects_by_use {
            all.sort_by_key(|it| {
                Reverse(match it {
                    Entry::Project(it) => self.last_used(it),
                    Entry::Group(it) => {
                        let inside = self.inside(&it.id).into_iter();
                        inside.map(|it| it.active_at).max().unwrap_or(0)
                    }
                })
            });
        }
        all
    }

    fn add_entries(
        &self,
        parent: Option<&str>,
        depth: usize,
        look: &Look,
        wanted: &str,
        lines: &mut Vec<Line>,
    ) {
        for entry in self.entries_in(parent) {
            match entry {
                Entry::Project(project) => {
                    let named = project.name.to_lowercase().contains(wanted)
                        || self
                            .project_display_name(project)
                            .to_lowercase()
                            .contains(wanted);
                    let spaces = self.fitting(&project.id, named, look, wanted);
                    let within = if named { "" } else { wanted };
                    let making = self.makings_of(Some(&project.id), within);
                    let is_left_out = self.is_left_out(project, look);
                    if (spaces.is_empty() && !named || is_left_out) && making.is_empty() {
                        continue;
                    }
                    let strangers = self.new_strangers(project);
                    let can_merge = spaces.len() == 1
                        && making.is_empty()
                        && (strangers == 0 || !wanted.is_empty());
                    if can_merge {
                        let space = spaces[0];
                        lines.push(Line::Space(Row {
                            space: space.clone(),
                            project: Some(project.clone()),
                            depth,
                            apart: false,
                            below: 0,
                            folded: false,
                            branch: None,
                        }));
                        if self.choices.shows(Mark::Agents) {
                            let agents = self.agents_in(&space.id).into_iter();
                            lines.extend(
                                agents.map(|it| Line::Agent(it.0.clone(), it.1.clone(), depth)),
                            );
                        }
                        continue;
                    }
                    lines.push(Line::Project(project.clone(), depth));
                    if !self.folded.contains(&project.id) || !wanted.is_empty() {
                        lines.extend(making.into_iter().map(|it| Line::Making(it, depth)));
                        self.add_spaces(&spaces, (depth, false), look, lines);
                        if strangers > 0 && wanted.is_empty() {
                            let own = project.id.clone();
                            lines.push(Line::Strangers(own, strangers, depth));
                        }
                    }
                }
                Entry::Group(group) => {
                    let named = group.name.to_lowercase().contains(wanted);
                    let folders = self.fitting(&folder_project(&group.id), named, look, wanted);
                    // A group that is looked for shows all that is in it.
                    let within = if named { "" } else { wanted };
                    let making = self.makings_of(Some(&folder_project(&group.id)), within);
                    let making = making.into_iter();
                    let mut inside: Vec<Line> =
                        making.map(|it| Line::Making(it, depth + 1)).collect();
                    self.add_spaces(&folders, (depth + 1, false), look, &mut inside);
                    self.add_entries(Some(&group.id), depth + 1, look, within, &mut inside);
                    let is_free = !wanted.is_empty() || self.choices.count() == 0;
                    if inside.is_empty() && !(named && is_free) {
                        continue;
                    }
                    lines.push(Line::Group(group.clone(), depth));
                    if !group.folded || !wanted.is_empty() {
                        lines.extend(inside);
                    }
                }
            }
        }
    }

    /// Whether the user's choices leave nothing of a project.
    fn is_left_out(&self, project: &Project, look: &Look) -> bool {
        if !look.wanted.is_empty() || self.choices.count() == 0 {
            return false;
        }
        let spaces = self.spaces.get(&project.id).map_or(&[][..], Vec::as_slice);
        let is_kept = spaces.iter().any(|it| look.keeps(it));
        !is_kept && (!spaces.is_empty() || !self.choices.admits_project(&project.id))
    }

    /// The workspaces of a project that fit what is looked for, without the pinned ones.
    fn fitting(&self, project: &str, all: bool, look: &Look, wanted: &str) -> Vec<&Space> {
        let mut spaces: Vec<&Space> = self.spaces.get(project).into_iter().flatten().collect();
        spaces.retain(|it| {
            look.keeps(it) && !look.pinned.contains(&it.id) && (all || it.is_called(wanted))
        });
        self.in_order(&mut spaces);
        spaces
    }

    pub(super) fn add_spaces(
        &self,
        spaces: &[&Space],
        (depth, apart): (usize, bool),
        look: &Look,
        lines: &mut Vec<Line>,
    ) {
        let all = families(spaces);
        // Whatever is deeper than this is folded away.
        let mut deepest = usize::MAX;
        for (at, (space, level)) in all.iter().enumerate() {
            if *level > deepest {
                continue;
            }
            let below = all[at + 1..].iter().take_while(|it| it.1 > *level);
            let below = below.count();
            let is_folded = below > 0 && self.folded.contains(&family(&space.id));
            let folded = is_folded && look.wanted.is_empty();
            deepest = if folded { *level } else { usize::MAX };
            let depth = depth + level;
            let is_told = !space.branch.is_empty() && space.branch != space.name;
            let branch = is_told && self.choices.shows(Mark::Branch);
            lines.push(Line::Space(Row {
                space: (*space).clone(),
                project: None,
                depth,
                apart,
                below,
                folded,
                branch: branch.then(|| space.branch.clone()),
            }));
            if self.choices.shows(Mark::Agents) {
                let agents = self.agents_in(&space.id).into_iter();
                lines.extend(agents.map(|it| Line::Agent(it.0.clone(), it.1.clone(), depth)));
            }
        }
    }

    /// Whether everything in a workspace was stopped. It goes on once somebody looks at it.
    pub(super) fn sleeps(&self, workspace: &str) -> bool {
        let tabs = self.rooms.get(workspace).into_iter();
        let mut panes = tabs
            .flat_map(|it| it.tabs.values())
            .flat_map(|it| it.panes.values());
        let mut any = false;
        panes.all(|it| {
            any = true;
            it.terminal.is_none() && it.status.is_none()
        }) && any
    }

    fn workspace_list(&self) -> Element {
        let lines = self.lines();
        let drawn: Vec<Element> = lines.iter().map(|line| self.line(line)).collect();
        let keys: Vec<String> = lines.iter().map(Line::key).collect();
        let heights: Vec<f64> = lines.iter().map(Line::height).collect();
        let current = |it: &Line| match (it, &self.sought) {
            (it, Some(key)) => it.key() == *key,
            (Line::Space(it), None) => self.workspace.as_deref() == Some(it.space.id.as_str()),
            _ => false,
        };
        let marked = self.walk.marked();
        let marked = marked.and_then(|own| lines.iter().position(|it| it.key() == own));
        let current = marked.or_else(|| lines.iter().position(current));
        let to_top = self.walk.to_top == self.revealed;
        let current = if to_top { Some(0) } else { current };
        list(List {
            margin: 4.0,
            place: Some(Rc::clone(&self.sidebar_place)),
            moves: Some(hears(|desk: &mut Self, ()| desk.list_moved())),
            reveal: current
                .filter(|_| self.revealed > 0)
                .map(|at| (self.revealed, at)),
            ..List::new(
                lines.len(),
                RowHeight::Each(Rc::new(move |at| heights[at])),
                move |at| keys[at].clone(),
                move |at| drawn[at].clone(),
            )
        })
        .name("workspaces")
    }

    fn line(&self, line: &Line) -> Element {
        let theme = &self.theme;
        let shown = match line {
            Line::ChatsHeader(count) => self.chats_header_line(*count),
            Line::GlobalChat(chat) => self.global_chat_line(chat),
            Line::MoreChats(extra) => self.more_chats_line(*extra),
            Line::Header => self.header_line(),
            Line::Section(section) => self.section_line(section),
            Line::Hint(text) => {
                row([words(*text, 13.0, theme.muted_foreground)]).pad(8.0, 12.0, 0.0, 12.0)
            }
            Line::Group(group, depth) => self.group_line(group, *depth),
            Line::Project(project, depth) => self.project_line(project, *depth),
            Line::Space(row) => self.space_line(row),
            Line::AllLeftOut => {
                let said = self.say(
                    "都被筛掉了，点这里清除筛选",
                    "All are left out. Click to clear the filters",
                );
                let said = words(said, 13.0, theme.muted_foreground).grow();
                row([said])
                    .name("clear filters")
                    .pad(8.0, 12.0, 0.0, 12.0)
                    .on_click(on(Self::clear_choices))
            }
            Line::Agent(pane, agent, depth) => self.agent_line(pane, agent, *depth as f64 * STEP),
            Line::Strangers(project, count, depth) => {
                self.stranger_line(project, *count, *depth as f64 * STEP)
            }
            Line::Making(id, depth) => self.making_line(id, *depth),
        };
        // Whatever is carried finds its place by these.
        let is_sought = self.sought.as_ref().is_some_and(|it| *it == line.key());
        column([shown.grow()])
            .key(format!("row-{}", line.key()))
            .background_if(is_sought, theme.accent)
    }

    fn chats_header_line(&self, count: usize) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let folded = self.folded.contains("recent-chats");
        let title = self.say("最近聊天", "Recent Chats");
        row([
            self.fold_sign(folded),
            words(title, 12.0, quiet).medium(),
            words(count.to_string(), 11.0, quiet.alpha(0.75)),
            space(),
        ])
        .name("recent chats header")
        .gap(5.0)
        .pad(6.0, 6.0, 0.0, 8.0)
        .on_click(on(|desk| desk.fold("recent-chats")))
    }

    fn global_chat_line(&self, chat: &GlobalChat) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let active = self.mode == Mode::Chat && self.active_chat.as_deref() == Some(&chat.id);
        let title = chat.display_title(self.chinese);
        let sign = match chat.status.as_deref() {
            Some("working") => spinner(11.0),
            Some("attention") => icon("hand.raised.fill", 12.0, theme.warning),
            _ => super::agents::sign(theme, &chat.agent, 13.0),
        };
        let mut parts = vec![
            sign,
            words(&title, 12.5, if active { theme.foreground } else { quiet })
                .medium()
                .lines(1)
                .grow(),
        ];
        if let Some(ctx) = self.chat_context_label(&chat.id) {
            parts.push(icon("folder", 10.5, quiet.alpha(0.8)).hint(ctx));
        }
        if chat.updated > 0 {
            parts.push(words(
                ago(self.chinese, chat.updated, crate::backend::now()),
                10.5,
                quiet.alpha(0.7),
            ));
        }
        let cid_open = chat.id.clone();
        let cid_menu = chat.id.clone();
        row(parts)
            .name(format!("chat {title}"))
            .hint(title)
            .gap(6.0)
            .height(30.0)
            .pad(0.0, 8.0, 0.0, 10.0)
            .radius(7.0)
            .background_if(
                active,
                theme.accent.alpha(if theme.dark { 0.65 } else { 1.0 }),
            )
            .hover(theme.sidebar_accent)
            .on_click(on(move |desk| desk.open_global_chat(&cid_open)))
            .on_menu(menu(move |desk| desk.global_chat_menu(&cid_menu, false)))
            .pad_x(6.0)
    }

    fn more_chats_line(&self, extra: usize) -> Element {
        let theme = &self.theme;
        let label = if self.show_all_chats {
            self.say("收起聊天", "Show fewer").to_owned()
        } else if self.chinese {
            format!("还有 {extra} 条聊天…")
        } else {
            format!("{extra} more chats…")
        };
        row([words(label, 11.5, theme.muted_foreground)])
            .name("toggle more chats")
            .height(26.0)
            .pad(0.0, 10.0, 0.0, 18.0)
            .radius(6.0)
            .hover(theme.sidebar_accent)
            .on_click(on(|desk| desk.show_all_chats = !desk.show_all_chats))
            .pad_x(6.0)
    }

    fn header_line(&self) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let title = if self.choices.grouping == Grouping::Project {
            self.say("项目", "Projects")
        } else {
            self.say("工作区", "Workspaces")
        };
        let opens = |sign: &str, hint: String, color, name: &str| {
            row([icon(sign, 14.0, color)])
                .name(name)
                .hint(hint)
                .justify(Align::Center)
                .size(26.0, 26.0)
                .radius(6.0)
                .hover(theme.accent)
        };
        let count = self.choices.count();
        let hint = match (count, self.chinese) {
            (0, true) => "分组、排序和筛选".to_owned(),
            (0, false) => "Grouping, Order and Filters".to_owned(),
            (_, true) => format!("分组、排序和筛选（{count} 个筛选条件）"),
            (_, false) => format!("Grouping, Order and Filters ({count})"),
        };
        let color = if count > 0 { theme.info } else { quiet };
        let choices = opens("line.3.horizontal.decrease", hint, color, "sidebar choices");
        let add = self.say("添加项目", "Add project");
        row([
            words(title, 12.0, quiet).medium().grow(),
            choices.opens(menu(Self::choices_menu)),
            opens("plus", add.into(), quiet, add).opens(menu(Self::add_menu)),
        ])
        .pad(6.0, 4.0, 0.0, 10.0)
    }

    fn section_line(&self, section: &Section) -> Element {
        let theme = &self.theme;
        let key = section.key.clone();
        let (sign, color) = section.sign;
        row([
            self.fold_sign(self.folded.contains(&key)),
            icon(sign, 12.0, color),
            words(&section.title, 12.5, theme.foreground).semibold(),
            words(section.count.to_string(), 11.0, theme.muted_foreground),
            space(),
        ])
        .name(format!("section {}", section.title))
        .gap(6.0)
        .pad(6.0, 12.0, 0.0, 8.0)
        .on_click(on(move |desk| desk.fold(&key)))
    }

    /// Folds something in the sidebar, or unfolds it again.
    pub(super) fn fold(&mut self, key: &str) {
        if !self.folded.remove(key) {
            self.folded.insert(key.to_owned());
        }
        self.remember();
    }

    /// What a folded header says of everything below it.
    fn folded_sign(&self, spaces: &[&Space]) -> Option<Element> {
        let theme = &self.theme;
        let work = spaces.iter().filter_map(|it| self.work_in(&it.id)).max();
        Some(match work {
            Some(Work::Waiting) => icon("hand.raised.fill", 12.0, theme.warning),
            Some(Work::Working) => spinner(11.0),
            Some(Work::Done) => icon("checkmark.circle.fill", 12.0, theme.success),
            None if spaces.iter().any(|it| it.unread) => icon("circle.fill", 7.0, theme.info),
            None => return None,
        })
    }

    pub(super) fn fold_sign(&self, folded: bool) -> Element {
        let name = if folded {
            "chevron.right"
        } else {
            "chevron.down"
        };
        row([icon(name, 9.0, self.theme.muted_foreground).semibold()])
            .width(10.0)
            .justify(Align::Center)
    }

    /// Everything in a group, however deep.
    fn inside<'a>(&'a self, group: &str) -> Vec<&'a Space> {
        let mut all: Vec<&Space> = Vec::new();
        all.extend(
            self.spaces
                .get(&folder_project(group))
                .into_iter()
                .flatten(),
        );
        for (_, entry) in entries(&self.groups, &self.projects, Some(group)) {
            match entry {
                Entry::Group(inner) if inner.id != group => all.extend(self.inside(&inner.id)),
                Entry::Project(it) => all.extend(self.spaces.get(&it.id).into_iter().flatten()),
                Entry::Group(_) => {}
            }
        }
        all
    }

    fn group_line(&self, group: &Group, depth: usize) -> Element {
        let theme = &self.theme;
        let mut parts = vec![
            self.fold_sign(group.folded),
            icon("folder", 14.0, theme.muted_foreground),
            words(&group.name, 13.0, theme.foreground).semibold().grow(),
        ];
        if group.folded {
            parts.extend(self.folded_sign(&self.inside(&group.id)));
        }
        let create = folder_project(&group.id);
        parts.push(symbol(
            theme,
            "plus",
            self.say("新建文件夹工作区", "New folder workspace"),
            on(move |desk| desk.new_workspace(&create, "")),
        ));
        let (id, folded, own) = (group.id.clone(), group.folded, group.clone());
        let load = Load::Group(group.id.clone());
        let title = group.name.clone();
        let faint = if self.is_carried(&load) { 0.4 } else { 1.0 };
        let line = row(parts)
            .name(format!("group {}", group.name))
            .gap(6.0)
            .pad(4.0, 6.0, 0.0, 8.0 + depth as f64 * STEP)
            .opacity(faint)
            .on_click(on(move |desk| desk.fold_group(&id, !folded)))
            .on_menu(menu(move |desk| desk.group_menu(&own)));
        // One within another stays there.
        if depth > 0 {
            return line;
        }
        line.on_drag(hears(move |desk: &mut Self, drag| {
            desk.carry(load.clone(), &title, drag);
        }))
    }

    /// Localized display label for built-in default project `"Home"`.
    pub(in crate::desk) fn project_display_name<'a>(&'a self, project: &'a Project) -> &'a str {
        if project.home && project.name == "Home" {
            self.say("个人空间", "Home")
        } else {
            &project.name
        }
    }

    /// Localized display label for built-in default workspaces (`"Home"` / `"My Workspace"`).
    pub(in crate::desk) fn space_display_name<'a>(&'a self, space: &'a Space) -> &'a str {
        if space.name == "My Workspace" {
            self.say("默认目录", "My Workspace")
        } else if space.main
            && space.name == "Home"
            && self
                .projects
                .iter()
                .any(|p| p.id == space.project && p.home)
        {
            self.say("个人空间", "Home")
        } else {
            &space.name
        }
    }

    fn project_line(&self, project: &Project, depth: usize) -> Element {
        let theme = &self.theme;
        let folded = self.folded.contains(&project.id);
        let label = self.project_display_name(project);
        let mut parts = vec![
            self.fold_sign(folded),
            self.mark(&project.id, 18.0),
            words(label, 13.0, theme.foreground).semibold(),
        ];
        parts.push(space());
        parts.extend(self.host_sign(project));
        if folded {
            let spaces = self.spaces.get(&project.id).into_iter().flatten();
            parts.extend(self.folded_sign(&spaces.collect::<Vec<_>>()));
        }
        if !project.home {
            let chat_pid = project.id.clone();
            parts.push(symbol(
                theme,
                "square.and.pencil",
                self.say("新建会话", "New session"),
                on(move |desk| {
                    desk.start_project_session(&chat_pid);
                }),
            ));
        }
        if !project.folder {
            let id = project.id.clone();
            parts.push(symbol(
                theme,
                "plus",
                self.say("新建工作区", "New workspace"),
                on(move |desk| desk.new_workspace(&id, "")),
            ));
        }
        let (id, own) = (project.id.clone(), project.clone());
        let load = Load::Project(project.id.clone());
        let title = project.name.clone();
        let faint = if self.is_carried(&load) { 0.4 } else { 1.0 };
        row(parts)
            .name(format!("project {}", project.name))
            .gap(6.0)
            .pad(4.0, 6.0, 0.0, 8.0 + depth as f64 * STEP)
            .opacity(faint)
            .on_click(on(move |desk| desk.fold_project(&id, !folded)))
            .on_drag(hears(move |desk: &mut Self, drag| {
                desk.carry(load.clone(), &title, drag);
            }))
            .on_menu(menu(move |desk| desk.project_menu(&own)))
    }

    /// Remote SSH hosts are not included in this build.
    pub(super) fn host_sign(&self, _project: &Project) -> Option<Element> {
        None
    }

    /// The most urgent thing agents do in a workspace. Those that are done and seen are no news.
    pub fn work_in(&self, workspace: &str) -> Option<Work> {
        self.agents
            .values()
            .filter(|it| it.workspace == workspace && (it.is_news() || it.work != Work::Done))
            .map(|it| it.work)
            .max()
    }

    /// Combined context menu for a merged 1-row project + single workspace entry.
    pub(super) fn merged_project_space_menu(&self, project: &Project, space: &Space) -> Vec<Item> {
        let mut items = self.project_menu(project);
        let ws_term = space.id.clone();
        let pin = space.clone();
        let unread = space.clone();
        let muted = self.muted.contains(&space.id);
        let mute_id = space.id.clone();
        items.push(Item::Line);
        items.push(
            item(self.say("新建终端", "New Terminal"), move |desk| {
                desk.enter_workspace(&ws_term);
                desk.new_terminal();
            })
            .symbol("terminal")
            .into(),
        );
        items.push(
            item(
                if space.pinned {
                    self.say("取消置顶", "Unpin")
                } else {
                    self.say("置顶", "Pin")
                },
                move |desk| {
                    desk.update_space(&pin.id, serde_json::json!({ "isPinned": !pin.pinned }))
                },
            )
            .symbol("pin")
            .into(),
        );
        items.push(
            item(
                if space.unread {
                    self.say("标为已读", "Mark as Read")
                } else {
                    self.say("标为未读", "Mark as Unread")
                },
                move |desk| {
                    desk.update_space(
                        &unread.id,
                        serde_json::json!({ "isUnread": !unread.unread }),
                    )
                },
            )
            .symbol("circle.badge")
            .into(),
        );
        items.push(
            item(self.say("静音通知", "Mute Notifications"), move |desk| {
                desk.mute(&mute_id, !muted)
            })
            .symbol("bell.slash")
            .checked(muted)
            .into(),
        );
        items
    }

    fn project_menu(&self, project: &Project) -> Vec<Item> {
        let (create, path, copied) = (
            project.id.clone(),
            project.path.clone(),
            project.path.clone(),
        );
        let mut items: Vec<Item> = Vec::new();
        if !project.home {
            let chat_pid = project.id.clone();
            items.push(
                item(self.say("新建会话", "New Session"), move |desk| {
                    desk.start_project_session(&chat_pid);
                })
                .symbol("square.and.pencil")
                .into(),
            );
            if project.folder {
                items.push(Item::Line);
            }
        }
        if !project.folder {
            let new = item(
                self.say("新建工作区…", "New Workspace…"),
                move |desk| desk.new_workspace(&create, ""),
            );
            items.push(new.symbol("plus").into());
            items.push(Item::Line);
        }
        items.push(
            item(self.reveal_in_files(), move |desk| {
                desk.client
                    .tell("shell:openInFileManager", serde_json::json!(path));
            })
            .symbol("folder")
            .into(),
        );
        items.push(
            item(self.say("复制路径", "Copy Path"), move |_| {
                gugugaga_kit::clipboard::write(&copied)
            })
            .symbol("doc.on.doc")
            .into(),
        );
        let own = project.id.clone();
        if self.choices.sorting == Sorting::Manual {
            let title = self.say("按最近用过的排列", "Order by Last Use");
            let again = item(title, |desk| desk.sort_by(Sorting::Recent));
            items.push(again.symbol("arrow.up.arrow.down").into());
        }
        items.push(
            item(self.say("项目设置", "Project Settings"), move |desk| {
                desk.open_project_settings(&own)
            })
            .symbol("gearshape")
            .into(),
        );
        if !project.home {
            let (rename, remove) = (project.clone(), project.clone());
            items.extend([
                Item::Line,
                item(self.say("重命名…", "Rename…"), move |desk| {
                    desk.rename_project(&rename)
                })
                .symbol("pencil")
                .into(),
                self.group_choices(project),
            ]);
            items.extend(self.stranger_item(project));
            items.extend([
                Item::Line,
                self.hide_item(project),
                item(
                    self.say("移除项目…", "Remove Project…"),
                    move |desk| desk.remove_project(&remove),
                )
                .symbol("minus.circle")
                .into(),
            ]);
        }
        items
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn says_how_long_ago() {
        const MINUTE: u64 = 60_000;
        let say = |minutes: u64| ago(true, 0, minutes * MINUTE);
        assert_eq!(
            [say(0), say(5), say(125), say(3000), say(100_000)],
            ["现在", "5分", "2时", "2天", "2个月"]
        );
        assert_eq!(ago(false, 0, 61 * MINUTE), "1h");
        assert_eq!(ago(false, 9 * MINUTE, 0), "now");
        let say = [since(true, 0, 5), since(true, 0, 3 * MINUTE)];
        assert_eq!(say, ["刚刚", "3分前"]);
        let say = [left(true, 0, 5), left(true, 0, 3 * MINUTE)];
        assert_eq!(say, ["1分", "3分"]);
    }

    #[test]
    fn shows_every_workspace_once_below_its_parent() {
        let space = |id: &str, parent: &str| {
            let value =
                json!({ "id": id, "parentWorktreeId": parent, "isMainWorktree": id == "main" });
            Space::read(&value).unwrap()
        };
        let all = [
            space("main", ""),
            space("child", "a"),
            space("a", "main"),
            space("grandchild", "child"),
            space("left", "right"),
            space("right", "left"),
            space("b", "gone"),
        ];
        let all: Vec<&Space> = all.iter().collect();
        let shown: Vec<(&str, usize)> = families(&all)
            .into_iter()
            .map(|it| (it.0.id.as_str(), it.1))
            .collect();
        assert_eq!(
            shown,
            [
                ("main", 0),
                ("a", 0),
                ("child", 1),
                ("grandchild", 2),
                ("b", 0),
                ("left", 0),
                ("right", 1),
            ]
        );
    }

    #[test]
    fn keeps_the_users_order() {
        let groups: Vec<Group> = [
            json!({ "id": "late", "tabOrder": 1, "rootProjectOrder": 1500 }),
            json!({ "id": "b", "tabOrder": 2 }),
            json!({ "id": "a", "tabOrder": 1 }),
            json!({ "id": "inner", "parentGroupId": "a" }),
        ]
        .iter()
        .map(Group::read)
        .collect();
        let projects: Vec<Project> = [
            json!({ "id": "p0" }),
            json!({ "id": "p1" }),
            json!({ "id": "p2", "projectGroupOrder": -1 }),
            json!({ "id": "p3", "projectGroupId": "a" }),
            json!({ "id": "p4", "projectGroupId": "gone" }),
        ]
        .iter()
        .map(Project::read)
        .collect();
        let names = |parent: Option<&str>| {
            let name = |it: &(f64, Entry)| match it.1 {
                Entry::Group(it) => it.id.clone(),
                Entry::Project(it) => it.id.clone(),
            };
            let all = entries(&groups, &projects, parent);
            all.iter().map(name).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(names(None), "a b p2 p0 p1 late p4");
        assert_eq!(names(Some("a")), "inner p3");
    }
}
