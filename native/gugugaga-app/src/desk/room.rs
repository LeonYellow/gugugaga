//! What the current workspace shows: groups of tabs, and the panes of a terminal tab.

use gugugaga_kit::element::*;
use serde_json::{json, Value};
use std::collections::HashMap;

use super::agents::{self, Start};
use super::clashes;
use super::drag::Load;
use super::graph;
use super::model::{Pane, Room, Split, Tab};
use super::parts::*;
use super::side::corner;
use super::sidebar::HEADER;
use super::Desk;

/// A line between two parts, and how close to it the pointer has to be to move it.
const SEAM: f64 = 5.0;
/// No part of a split gets smaller than this share.
const LEAST: f64 = 0.1;

type PaneRenderer<'a> = dyn FnMut(&mut Desk, &str, (f64, f64)) -> Element + 'a;

/// What was shown last in a workspace. The backend knows its tabs, but not who looks at which.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    pub group: String,
    /// The tab each group shows, and the pane each tab has the keyboard in.
    pub tabs: HashMap<String, String>,
    pub panes: HashMap<String, String>,
}

impl View {
    pub fn read(value: &Value) -> Self {
        let names = |name: &str| serde_json::from_value(value[name].clone()).unwrap_or_default();
        Self {
            group: value["activeGroupId"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            tabs: names("activeTabByGroup"),
            panes: names("activeLeafByTab"),
        }
    }

    /// Lets go of tabs that are gone. Where one was shown, the next one is.
    pub fn follow(&mut self, before: Option<&Room>, now: &Room) {
        self.panes.retain(|tab, _| now.tabs.contains_key(tab));
        self.tabs.retain(|group, tab| {
            let left = now.tabs_of(group);
            if !left.contains(tab) {
                let at = before.and_then(|it| it.tabs_of(group).iter().position(|it| it == tab));
                let next = at.and_then(|at| left.get(at).or(left.last()));
                next.map(String::as_str).unwrap_or_default().clone_into(tab);
            }
            !tab.is_empty()
        });
    }

    pub fn write(&self) -> Value {
        json!({
            "activeGroupId": self.group, "activeTabByGroup": self.tabs, "activeLeafByTab": self.panes,
        })
    }
}

/// Where a divider is dragged to, before the backend hears of it.
pub struct Moving {
    key: String,
    ratio: f64,
}

/// The symbol of a tab that has nothing better to show.
pub fn kind_sign(kind: &str) -> &'static str {
    match kind {
        "terminal" => "terminal",
        "editor" => "doc.text",
        "diff" => "plus.forwardslash.minus",
        "browser" => "globe",
        "agent-session" => "bubble.left",
        clashes::KIND => "arrow.triangle.merge",
        graph::KIND => "point.3.connected.trianglepath.dotted",
        _ => "square",
    }
}

impl Desk {
    /// The tab a group shows: the one chosen last, or its first.
    pub(super) fn tab_in<'a>(
        &self,
        room: &'a Room,
        workspace: &str,
        group: &str,
    ) -> Option<&'a Tab> {
        let tabs = room.tabs_of(group);
        let chosen = self.views.get(workspace).and_then(|it| it.tabs.get(group));
        let id = chosen
            .filter(|id| tabs.contains(id))
            .or_else(|| tabs.first())?;
        room.tabs.get(id)
    }

    pub(super) fn shown_tab(&self, workspace: &str, group: &str) -> Option<&Tab> {
        self.tab_in(self.rooms.get(workspace)?, workspace, group)
    }

    /// The group that new tabs go to.
    pub(super) fn current_group(&self, workspace: &str) -> Option<String> {
        let room = self.rooms.get(workspace)?;
        let chosen = self.views.get(workspace).map(|it| it.group.as_str());
        let there = |id: &&str| room.groups.iter().any(|it| it.0 == *id);
        chosen
            .filter(there)
            .map(Into::into)
            .or_else(|| Some(room.groups.first()?.0.clone()))
    }

    /// The tab and pane the keyboard belongs to.
    pub fn current_pane(&self) -> Option<(String, Option<String>)> {
        if self.mode != super::Mode::Workspace {
            return None;
        }
        let workspace = self.workspace.as_deref()?;
        let room = self.rooms.get(workspace)?;
        let tab = self.tab_in(room, workspace, &self.current_group(workspace)?)?;
        let chosen = self
            .views
            .get(workspace)
            .and_then(|it| it.panes.get(&tab.id));
        let pane = chosen
            .filter(|it| tab.panes.contains_key(*it))
            .map(String::as_str);
        Some((
            tab.id.clone(),
            pane.or_else(|| tab.first_pane()).map(Into::into),
        ))
    }

    /// The panes the user has in front of them, as `tab:leaf`.
    pub(super) fn panes_in_sight(&self) -> Vec<String> {
        if self.mode != super::Mode::Workspace {
            return Vec::new();
        }
        let workspace = self.workspace.as_deref().unwrap_or_default();
        let Some(room) = self.rooms.get(workspace) else {
            return Vec::new();
        };
        let tabs = room.groups.iter();
        tabs.filter_map(|it| self.tab_in(room, workspace, &it.0))
            .flat_map(Tab::pane_keys)
            .collect()
    }

    pub(super) fn room(&mut self) -> Element {
        let theme = self.theme.clone();
        let Some(workspace) = self.workspace.clone() else {
            let making = self.making_panel();
            return making.unwrap_or_else(|| self.nothing_open());
        };
        let Some(room) = self
            .rooms
            .get(&workspace)
            .cloned()
            .filter(|it| !it.groups.is_empty())
        else {
            return self.empty_workspace(&workspace);
        };
        let split = room
            .split
            .clone()
            .unwrap_or_else(|| Split::One(room.groups[0].0.clone()));
        let sidebar = self.sidebar_span();
        let width = self.size.width - sidebar - self.side_width();
        let area = (
            width,
            (self.size.height - self.status_bar_height()).max(0.0),
        );
        let group_count = Self::split_group_count(&split);
        if group_count <= 1 {
            self.stage.maximized_group = None;
            self.stage.force_unfolded = false;
        }
        if let Some(max_gid) = self
            .stage
            .maximized_group
            .clone()
            .filter(|gid| group_count > 1 && room.groups.iter().any(|g| &g.0 == gid))
        {
            let strip_bar = self.group_strip_bar(&room, &workspace);
            let only = self.group(
                &room,
                &workspace,
                &max_gid,
                (area.0, (area.1 - 29.0).max(120.0)),
                (true, true),
            );
            return column([strip_bar, line(theme.border), only.grow()])
                .background(theme.background);
        }
        if group_count > 1 && area.0 < super::stage::NARROW_FOLD_WIDTH && !self.stage.force_unfolded
        {
            return self.narrow_folded_room(&room, &workspace, area);
        }
        let first = split.all().first().map(|it| (*it).to_owned());
        let last = corner(&split).to_owned();
        let groups = self.divided(&split, area, "groups", "", &mut |desk, group, area| {
            let leading = first.as_deref() == Some(group);
            desk.group(&room, &workspace, group, area, (leading, last == group))
        });
        column([groups.grow()]).background(theme.background)
    }

    /// Top Multi-Group Chip Strip rendered whenever a workspace has 2+ split groups.
    fn group_strip_bar(&self, room: &Room, workspace: &str) -> Element {
        let theme = &self.theme;
        let current = self.current_group(workspace);
        let mut chips: Vec<Element> = Vec::new();
        for (idx, (gid, _)) in room.groups.iter().enumerate() {
            let is_cur = current.as_deref() == Some(gid.as_str());
            let is_max = self.stage.maximized_group.as_deref() == Some(gid.as_str());
            let (total, active) = self.group_live_counts(room, gid);
            let name = if idx == 0 {
                self.say("默认分组", "Default").to_owned()
            } else if self.chinese {
                format!("分组 {}", idx + 1)
            } else {
                format!("Group {}", idx + 1)
            };
            let g_pick = gid.clone();
            let mut parts = vec![words(
                format!("{name} · {total}"),
                11.0,
                if is_cur {
                    theme.primary_foreground
                } else {
                    theme.foreground
                },
            )
            .medium()];
            if active > 0 {
                parts.push(row([]).size(5.5, 5.5).radius(3.0).background(if is_cur {
                    theme.primary_foreground
                } else {
                    theme.info
                }));
            }
            if is_max {
                parts.push(icon(
                    "arrow.up.left.and.arrow.down.right",
                    9.0,
                    if is_cur {
                        theme.primary_foreground
                    } else {
                        theme.primary
                    },
                ));
            }
            chips.push(
                row(parts)
                    .name(format!("group chip {}", idx + 1))
                    .gap(5.0)
                    .height(21.0)
                    .pad_x(8.0)
                    .radius(6.0)
                    .background(if is_cur {
                        theme.primary
                    } else {
                        theme.muted.alpha(0.55)
                    })
                    .hover(if is_cur { theme.primary } else { theme.accent })
                    .on_click(on(move |desk| {
                        if desk.stage.maximized_group.is_some() {
                            desk.stage.maximized_group = Some(g_pick.clone());
                        }
                        desk.focus_group(&g_pick);
                    })),
            );
        }
        chips.push(
            row([
                icon("plus", 10.0, theme.muted_foreground),
                words(self.say("分组", "Group"), 11.0, theme.muted_foreground),
            ])
            .name("add split group chip")
            .hint(self.say("新建右侧分屏分组", "Create a new split group"))
            .gap(3.0)
            .height(21.0)
            .pad_x(7.0)
            .radius(6.0)
            .hover(theme.accent)
            .on_click(on(|desk| desk.split_right_group(None))),
        );
        chips.push(space());
        if self.stage.maximized_group.is_some() {
            chips.push(
                button(
                    theme,
                    self.say("退出最大化", "Restore Split"),
                    Kind::Secondary,
                    on(|desk| desk.stage.maximized_group = None),
                )
                .height(20.0),
            );
        } else {
            chips.push(
                button(
                    theme,
                    self.say("互换分屏", "Swap Panes"),
                    Kind::Quiet,
                    on(Desk::swap_split_groups),
                )
                .height(20.0),
            );
        }
        row(chips)
            .name("multi group strip")
            .gap(5.0)
            .height(28.0)
            .pad_x(8.0)
            .background(theme.card)
    }

    /// Lays out a split, down to its single parts.
    fn divided(
        &mut self,
        split: &Split,
        (width, height): (f64, f64),
        key: &str,
        path: &str,
        part: &mut PaneRenderer<'_>,
    ) -> Element {
        let (across, first, second, ratio) = match split {
            Split::One(id) => return part(self, id, (width, height)).key(id.clone()),
            Split::Two {
                across,
                first,
                second,
                ratio,
            } => (*across, first, second, *ratio),
        };
        let own = format!("{key}/{path}");
        let moving = self.moving.as_ref().filter(|it| it.key == own);
        let ratio = moving
            .map_or(ratio, |it| it.ratio)
            .clamp(LEAST, 1.0 - LEAST);
        let room = ((if across { width } else { height }) - SEAM).max(1.0);
        let minimum = if key != "groups" {
            LEAST
        } else {
            ((if across { 344.0 } else { 270.0 }) / room).clamp(LEAST, 0.5)
        };
        let ratio = ratio.clamp(minimum, 1.0 - minimum);
        let (near, far) = (room * ratio, room * (1.0 - ratio));
        let sizes = if across {
            ((near, height), (far, height))
        } else {
            ((width, near), (width, far))
        };
        let below = |side: &str| {
            if path.is_empty() {
                side.into()
            } else {
                format!("{path}.{side}")
            }
        };
        let before = self
            .divided(first, sizes.0, key, &below("first"), part)
            .share(ratio);
        let after = self
            .divided(second, sizes.1, key, &below("second"), part)
            .share(1.0 - ratio);
        let (whole, part_of) = (key.to_owned(), path.to_owned());
        let even = hears(move |desk: &mut Self, click: Click| {
            if click.count > 1 {
                desk.set_ratio(&whole, &part_of, 0.5);
            }
        });
        let (dragged, group, path) = (own.clone(), key.to_owned(), path.to_owned());
        let drag = hears(move |desk: &mut Self, drag: Drag| {
            let by = if across { drag.x } else { drag.y };
            let began = desk.moving_from.get_or_insert(ratio);
            let ratio = (*began + by / room).clamp(minimum, 1.0 - minimum);
            desk.moving = Some(Moving {
                key: dragged.clone(),
                ratio,
            });
            if drag.ended {
                desk.moving_from = None;
                desk.set_ratio(&group, &path, ratio);
            }
        });
        let is_pane_split = key != "groups";
        let thickness = if is_pane_split {
            self.settings["terminalDividerThicknessPx"]
                .as_f64()
                .unwrap_or(1.0)
                .clamp(1.0, 12.0)
        } else {
            1.0
        };
        let grab = SEAM.max(thickness + 4.0);
        let line_color = if is_pane_split {
            let key = if self.theme.dark {
                "terminalDividerColorDark"
            } else {
                "terminalDividerColorLight"
            };
            self.settings[key]
                .as_str()
                .and_then(gugugaga_kit::theme::Rgba::read)
                .unwrap_or_else(|| {
                    if self.theme.dark {
                        self.theme.border.alpha(0.12)
                    } else {
                        self.theme.border
                    }
                })
        } else if self.theme.dark {
            self.theme.border.alpha(0.12)
        } else {
            self.theme.border
        };
        let (seam, cursor) = if across {
            (
                row([
                    space(),
                    row([]).width(thickness).stretch().background(line_color),
                    space(),
                ])
                .width(grab),
                Cursor::ResizeColumns,
            )
        } else {
            (
                column([
                    space(),
                    row([]).height(thickness).background(line_color),
                    space(),
                ])
                .height(grab),
                Cursor::ResizeRows,
            )
        };
        let hint = self.say(
            "拖动调整，双击均分",
            "Drag it, or click twice for equal halves",
        );
        let seam = seam.name("divider").hint(hint).cursor(cursor);
        let seam = seam.on_drag(drag).on_click(even);
        let parts = [before, seam, after];
        let made = if across {
            row(parts).stretch()
        } else {
            column(parts)
        };
        made.key(own)
    }

    /// Tells the backend where a divider was put. `path` leads to its split from the outermost one.
    fn set_ratio(&mut self, key: &str, path: &str, ratio: f64) {
        let workspace = self.workspace.clone();
        let ratios = json!([{ "path": path, "ratio": ratio }]);
        self.command(if key == "groups" {
            json!({ "type": "setGroupRatios", "workspace": workspace, "ratios": ratios })
        } else {
            json!({ "type": "setPaneRatios", "workspace": workspace, "tabId": key, "ratios": ratios })
        });
    }

    pub(super) fn group_area(
        &mut self,
        room: &Room,
        workspace: &str,
        group: &str,
        area: (f64, f64),
        ends: (bool, bool),
    ) -> Element {
        self.group(room, workspace, group, area, ends)
    }

    fn group(
        &mut self,
        room: &Room,
        workspace: &str,
        group: &str,
        area: (f64, f64),
        ends: (bool, bool),
    ) -> Element {
        let strip = self.tab_strip(room, workspace, group, ends);
        let shown = self.tab_in(room, workspace, group);
        let content = match shown {
            Some(tab) if tab.kind == "terminal" => {
                self.terminal_tab(workspace, tab, (area.0, area.1 - HEADER))
            }
            Some(tab) if tab.kind == "agent-session" => {
                self.chat_page(tab, (area.0, area.1 - HEADER))
            }
            Some(tab) if tab.kind == "editor" => self.document_page(tab, (area.0, area.1 - HEADER)),
            Some(tab) if tab.kind == "diff" => self.comparison_page(tab, (area.0, area.1 - HEADER)),
            Some(tab) if tab.kind == clashes::KIND => {
                self.clashes_page(tab, (area.0, area.1 - HEADER))
            }
            Some(tab) if tab.kind == graph::KIND => self.graph_page(tab, (area.0, area.1 - HEADER)),
            Some(tab) => self.foreign_tab(tab),
            None => space(),
        };
        // Terminals and chats take files for themselves.
        let own = group.to_owned();
        let open = hears(move |desk: &mut Self, files| desk.open_dropped(&own, files));
        column([strip, line(self.theme.border), content.grow()])
            .name("opened area")
            .on_drop(open)
    }

    /// What a pane is called: by the user, or by the program in it.
    fn pane_title(&self, tab: &Tab, leaf: &str) -> String {
        let pane = tab.panes.get(leaf);
        if let Some(title) = pane.and_then(|it| it.title.clone()) {
            return title;
        }
        let agent = self.agents.get(&format!("{}:{leaf}", tab.id));
        let kind = agent.map(|it| it.kind.as_str()).or(self.started(tab));
        let title = pane.and_then(|it| self.titles.get(it.terminal.as_ref()?));
        let Some(kind) = kind else {
            return title.unwrap_or_else(|| self.say("终端", "Terminal").into());
        };
        let folder = agent.and_then(|it| it.workspace.rsplit('/').next());
        title
            .filter(|it| agents::says_more(it, kind, folder))
            .or_else(|| agent.map(agents::Agent::title))
            .unwrap_or_else(|| agents::name(kind))
    }

    pub fn tab_title(&self, tab: &Tab) -> String {
        if let Some(title) = &tab.title {
            return title.clone();
        }
        match tab.kind.as_str() {
            "terminal" => self.pane_title(tab, tab.first_pane().unwrap_or_default()),
            "editor" => tab
                .entity
                .rsplit('/')
                .next()
                .unwrap_or(&tab.entity)
                .to_owned(),
            "diff" => self.comparison_title(tab),
            clashes::KIND => self.clashes_title(),
            graph::KIND => self.graph_title(),
            "agent-session" => {
                let known = self.chat_names.get(&tab.entity).cloned();
                known.unwrap_or_else(|| agents::name(tab.agent.as_deref().unwrap_or("chat")))
            }
            other => other.to_owned(),
        }
    }

    fn terminal_tab(&mut self, workspace: &str, tab: &Tab, area: (f64, f64)) -> Element {
        let Some(split) = &tab.split else {
            return space();
        };
        let several = tab.panes.len() > 1;
        let chosen = self
            .views
            .get(workspace)
            .and_then(|it| it.panes.get(&tab.id))
            .cloned();
        let current = chosen
            .filter(|it| tab.panes.contains_key(it))
            .or_else(|| tab.first_pane().map(Into::into));
        let one = |desk: &mut Self, leaf: &str, (width, height): (f64, f64)| {
            let known = tab.panes.get(leaf).cloned().unwrap_or_default();
            let current = current.as_deref() == Some(leaf);
            if desk.readers.contains_key(leaf) {
                let pane = format!("{}:{leaf}", tab.id);
                let head = desk.pane_header(tab, leaf, (several, current), (width, height));
                let read = desk.pane_reader(&pane, leaf, width).grow();
                return column([head, read]);
            }
            desk.pane(
                workspace,
                tab,
                leaf,
                &known,
                (several, current),
                (width, height),
            )
        };
        let expanded = self.expanded.clone().filter(|it| it.0 == tab.id && several);
        let panes = match expanded {
            Some((_, leaf)) => one(self, &leaf, area).key(leaf),
            None => self.divided(split, area, &tab.id, "", &mut |desk, leaf, size| {
                one(desk, leaf, size)
            }),
        };
        column([panes.grow()]).key(tab.id.clone())
    }

    /// Starts inline renaming for a terminal pane header.
    pub(super) fn start_pane_naming(&mut self, tab: &str, leaf: &str, current: &str) {
        self.focus_wanted = None;
        self.pane_naming = Some((tab.to_owned(), leaf.to_owned(), current.to_owned()));
    }

    fn finish_pane_naming(&mut self, commit: bool) {
        let Some((tab, leaf, text)) = self.pane_naming.take() else {
            return;
        };
        self.want_keys();
        if commit {
            self.set_pane_title(&tab, &leaf, Some(&text));
        }
    }

    /// The header bar above every terminal pane: state, title (double-click to rename), recent images,
    /// chat toggle, split button, zoom/close.
    fn pane_header(
        &self,
        tab: &Tab,
        leaf: &str,
        (several, current): (bool, bool),
        (width, height): (f64, f64),
    ) -> Element {
        let theme = &self.theme;
        let title = self.pane_title(tab, leaf);
        let pane_key = format!("{}:{leaf}", tab.id);
        let color = if current {
            theme.foreground
        } else {
            theme.muted_foreground
        };
        let mut parts: Vec<Element> = Vec::new();
        parts.extend(self.pane_sign(&pane_key, self.started(tab), 11.0));
        let is_naming = self
            .pane_naming
            .as_ref()
            .filter(|(t, l, _)| t == &tab.id && l == leaf);
        if let Some((_, _, text)) = is_naming {
            let mut input = typed(theme, text, &title);
            input.focused = true;
            input.changed = Some(hears(|desk: &mut Self, next| {
                if let Some(naming) = &mut desk.pane_naming {
                    naming.2 = next;
                }
            }));
            input.blurred = Some(hears(|desk: &mut Self, ()| desk.finish_pane_naming(true)));
            input.key = Some(std::rc::Rc::new(|key| {
                match key {
                    Key::Enter { .. } | Key::Tab => {
                        super::enter(|desk| desk.finish_pane_naming(true))
                    }
                    Key::Escape => super::enter(|desk| desk.finish_pane_naming(false)),
                    _ => return false,
                }
                true
            }));
            parts.push(
                field(input)
                    .name("pane title")
                    .key("pane title")
                    .width(160.0),
            );
            parts.push(space());
        } else {
            let sub = self
                .agents
                .get(&pane_key)
                .map(|it| agents::name(&it.kind))
                .filter(|name| name != &title);
            let mut title_parts = vec![words(&title, 11.0, color).medium().shrink()];
            if let Some(sub) = sub.filter(|_| width >= 180.0) {
                title_parts.push(words(sub, 10.5, theme.muted_foreground.alpha(0.75)).shrink());
            }
            if !current {
                if let Some(agent) = self.agents.get(&pane_key) {
                    if agent.work == agents::Work::Waiting {
                        let label = self.say("需要输入", "Needs input");
                        title_parts.push(
                            row([words(label, 10.0, theme.warning).medium()])
                                .pad(1.0, 5.0, 1.0, 5.0)
                                .radius(4.0)
                                .background(theme.warning.alpha(0.14)),
                        );
                    } else if agent.failed {
                        let label = self.say("失败", "Failed");
                        title_parts.push(
                            row([words(label, 10.0, theme.destructive).medium()])
                                .pad(1.0, 5.0, 1.0, 5.0)
                                .radius(4.0)
                                .background(theme.destructive.alpha(0.14)),
                        );
                    }
                }
            }
            parts.push(row(title_parts).gap(6.0).grow());
        }
        // Recent pasted/dropped local image chips.
        if width >= 220.0 && self.settings["terminalDroppedImagesPreview"] != false {
            let imgs = self.terminals.recent_images(leaf);
            if !imgs.is_empty() {
                let all_paths: Vec<String> = imgs.iter().map(|it| it.path.clone()).collect();
                for img in imgs {
                    let label = if img.pasted {
                        self.say("粘贴的图片", "Pasted image").to_owned()
                    } else {
                        img.path.rsplit('/').next().unwrap_or(&img.path).to_owned()
                    };
                    let path = img.path.clone();
                    let paths = all_paths.clone();
                    let open = on(move |desk: &mut Self| {
                        desk.view_picture(&path, paths.clone(), None);
                    });
                    let menu_path = img.path.clone();
                    let menu_paths = all_paths.clone();
                    let chip = row([
                        icon("photo", 10.0, theme.muted_foreground),
                        words(label, 10.5, theme.muted_foreground).shrink(),
                    ])
                    .name(format!("recent image {}", img.path))
                    .hint(img.path.clone())
                    .gap(4.0)
                    .height(18.0)
                    .max_width(116.0)
                    .pad_x(6.0)
                    .radius(4.0)
                    .background(theme.muted.alpha(0.7))
                    .hover(theme.accent)
                    .on_click(open)
                    .on_menu(menu(move |desk| {
                        let (p1, p2, p3, all) = (
                            menu_path.clone(),
                            menu_path.clone(),
                            menu_path.clone(),
                            menu_paths.clone(),
                        );
                        vec![
                            item(desk.say("打开预览", "Open preview"), move |desk| {
                                desk.view_picture(&p1, all.clone(), None);
                            })
                            .symbol("eye")
                            .into(),
                            item(desk.say("复制路径", "Copy path"), move |desk| {
                                gugugaga_kit::clipboard::write(&p2);
                                let msg = desk.say("已复制", "Copied").to_owned();
                                desk.tell(msg, None);
                            })
                            .symbol("doc.on.doc")
                            .into(),
                            item(desk.reveal_in_files(), move |desk| {
                                desk.client.tell("shell:openInFileManager", json!(p3));
                            })
                            .symbol("folder")
                            .into(),
                        ]
                    }));
                    parts.push(chip);
                }
            }
        }
        let small = |sign: &str, hint: &str, act| {
            row([icon(sign, 11.0, theme.muted_foreground)])
                .name(hint)
                .hint(hint)
                .justify(Align::Center)
                .size(20.0, 20.0)
                .radius(5.0)
                .hover(theme.accent)
                .on_click(act)
        };
        if width >= 120.0 {
            if tab.panes.get(leaf).is_some_and(|p| p.title.is_some()) {
                let (t, l) = (tab.id.clone(), leaf.to_owned());
                let hint = self.say("删除标题", "Remove title");
                parts.push(small(
                    "eraser",
                    hint,
                    on(move |desk| desk.set_pane_title(&t, &l, None)),
                ));
            }
            if self.agents.contains_key(&pane_key) {
                let reading = self.readers.contains_key(leaf);
                let (sign, hint) = if reading {
                    ("terminal", self.say("显示终端", "Show terminal"))
                } else {
                    (
                        "bubble.left.and.text.bubble.right",
                        self.say("用聊天的样子看", "Read as chat"),
                    )
                };
                let l = leaf.to_owned();
                parts.push(small(
                    sign,
                    hint,
                    on(move |desk| {
                        desk.focus_wanted = Some(l.clone());
                        desk.toggle_reading_pane();
                    }),
                ));
                if width >= 200.0 {
                    let (t_h, l_h) = (tab.id.clone(), leaf.to_owned());
                    parts.push(small(
                        "arrow.right.arrow.left",
                        self.say("交接给智能体", "Hand off to agent"),
                        on(move |desk| desk.open_terminal_handoff(&t_h, &l_h)),
                    ));
                }
            }
            let split_right = width >= height;
            let (split_sign, split_hint, dir) = if split_right {
                (
                    "rectangle.split.2x1",
                    self.say("向右拆分终端", "Split Terminal Right"),
                    "vertical",
                )
            } else {
                (
                    "rectangle.split.1x2",
                    self.say("向下拆分终端", "Split Terminal Down"),
                    "horizontal",
                )
            };
            let l_split = leaf.to_owned();
            parts.push(small(
                split_sign,
                split_hint,
                on(move |desk| {
                    desk.pane_focused(&l_split);
                    desk.split_pane(dir);
                }),
            ));
            let expanded = self.expanded.is_some();
            if several && (expanded || current) {
                let (sign, hint) = if expanded {
                    let hint = self.say("还原窗格", "Restore pane");
                    ("arrow.down.right.and.arrow.up.left", hint)
                } else {
                    let hint = self.say("放大窗格", "Zoom pane");
                    ("arrow.up.left.and.arrow.down.right", hint)
                };
                parts.push(small(sign, hint, on(Self::toggle_expanded)));
            }
            if several {
                let closed = (tab.id.clone(), leaf.to_owned());
                let hint = self.say("关闭窗格", "Close pane");
                let close = on(move |desk| desk.close_pane(&closed.0, &closed.1));
                parts.push(small("xmark", hint, close));
            }
        }
        let load = Load::Pane {
            tab: tab.id.clone(),
            leaf: leaf.to_owned(),
        };
        let faint = if self.is_carried(&load) { 0.4 } else { 1.0 };
        let (own, menu_leaf, name) = (leaf.to_owned(), leaf.to_owned(), format!("pane {title}"));
        let (click_tab, click_title) = (tab.id.clone(), title.clone());
        row(parts)
            .name(name)
            .gap(4.0)
            .height(24.0)
            .pad(0.0, 4.0, 0.0, 10.0)
            .opacity(faint)
            .on_click(hears(move |desk: &mut Self, click: Click| {
                if click.count > 1 {
                    desk.start_pane_naming(&click_tab, &own, &click_title);
                } else {
                    desk.focus_wanted = Some(own.clone());
                }
            }))
            .on_menu(menu(move |desk| desk.pane_menu(&menu_leaf)))
            .on_drag(hears(move |desk: &mut Self, drag| {
                desk.carry(load.clone(), &title, drag);
            }))
    }

    fn pane(
        &mut self,
        workspace: &str,
        tab: &Tab,
        leaf: &str,
        pane: &Pane,
        (several, current): (bool, bool),
        area: (f64, f64),
    ) -> Element {
        let back = gugugaga_kit::theme::Rgba {
            rgb: self.theme.terminal.background,
            alpha: 1.0,
        };
        let pane_key = format!("{}:{leaf}", tab.id);
        let has_custom_title = pane.title.is_some();
        let is_naming = self
            .pane_naming
            .as_ref()
            .is_some_and(|(t, l, _)| t == &tab.id && l == leaf);
        let has_images = self.settings["terminalDroppedImagesPreview"] != false
            && !self.terminals.recent_images(leaf).is_empty();
        let has_agent = self.agents.contains_key(&pane_key);
        let show_header = several || has_custom_title || is_naming || has_images || has_agent;
        let mut parts = if show_header {
            vec![self.pane_header(tab, leaf, (several, current), area)]
        } else {
            Vec::new()
        };
        parts.push(match pane.status.as_deref() {
            Some("failed") => self.ended_pane(tab, leaf, pane, "failed").grow(),
            // Keep exited terminal output visible behind a bottom banner so crash logs stay readable.
            status => {
                let terminal = native(self.terminals.pane(workspace, &tab.id, leaf));
                let terminal = terminal.name(if current {
                    "terminal"
                } else {
                    "other terminal"
                });
                let own = leaf.to_owned();
                let mut layers = column([terminal]).grow().on_drop(hears(
                    move |desk: &mut Self, files: Vec<String>| desk.drop_files(&own, &files),
                ));
                if let Some(bar) = self.find_bar(leaf) {
                    layers = layers.with(bar);
                }
                if status == Some("exited") {
                    layers = layers.with(self.exited_banner(tab, leaf, pane));
                }
                layers
            }
        });
        let faint = self.settings["terminalInactivePaneOpacity"].as_f64();
        let faint = faint.unwrap_or(0.9).clamp(0.2, 1.0);
        let shown = column(parts).background(back);
        shown.opacity(if several && !current { faint } else { 1.0 })
    }

    fn exited_banner(&self, tab: &Tab, leaf: &str, pane: &Pane) -> Element {
        let theme = &self.theme;
        let said = match pane.exit_code {
            Some(code) => format!(
                "{} {code}",
                self.say("终端已退出，退出码", "Terminal exited with code")
            ),
            None => self.say("终端已退出", "Terminal exited").to_owned(),
        };
        let pane_key = format!("{}:{leaf}", tab.id);
        let again = on(move |desk| {
            let workspace = desk.workspace.clone();
            desk.command(
                json!({ "type": "restartPane", "workspace": workspace, "paneKey": pane_key }),
            );
        });
        let (close_tab, close_leaf) = (tab.id.clone(), leaf.to_owned());
        let close = on(move |desk| desk.close_pane(&close_tab, &close_leaf));
        row([
            icon("exclamationmark.triangle", 13.0, theme.warning),
            words(said, 12.5, theme.foreground).medium(),
            space(),
            button(theme, self.say("关闭", "Close"), Kind::Quiet, close),
            button(
                theme,
                self.say("重新启动", "Restart"),
                Kind::Secondary,
                again,
            ),
        ])
        .key("exited banner")
        .gap(8.0)
        .pad(8.0, 12.0, 8.0, 12.0)
        .radius(9.0)
        .border(theme.border)
        .background(theme.popover)
        .shadow()
        .place(None, Some(14.0), Some(14.0), Some(14.0))
    }

    fn ended_pane(&self, tab: &Tab, leaf: &str, pane: &Pane, status: &str) -> Element {
        let theme = &self.theme;
        let said = match (status, pane.exit_code) {
            ("exited", Some(code)) => {
                format!(
                    "{} {code}",
                    self.say("程序已结束，退出码", "The program ended with code")
                )
            }
            _ => self
                .say("终端没有启动成功", "The terminal did not start")
                .to_owned(),
        };
        let pane_key = format!("{}:{leaf}", tab.id);
        let again = on(move |desk| {
            let workspace = desk.workspace.clone();
            desk.command(
                json!({ "type": "restartPane", "workspace": workspace, "paneKey": pane_key }),
            );
        });
        let (close_tab, close_leaf) = (tab.id.clone(), leaf.to_owned());
        let close = on(move |desk| desk.close_pane(&close_tab, &close_leaf));
        let mut parts = vec![words(said, 14.0, theme.foreground).medium()];
        if let Some(reason) = &pane.reason {
            parts.push(words(reason, 12.5, theme.muted_foreground).lines(4));
        }
        parts.push(
            row([
                button(theme, self.say("关闭", "Close"), Kind::Quiet, close),
                button(
                    theme,
                    self.say("重新启动", "Start again"),
                    Kind::Secondary,
                    again,
                ),
            ])
            .gap(8.0),
        );
        column(parts)
            .gap(10.0)
            .align(Align::Center)
            .justify(Align::Center)
    }

    /// A tab of a kind that only the web interface shows so far.
    fn foreign_tab(&self, tab: &Tab) -> Element {
        let theme = &self.theme;
        let mut ways = Vec::new();
        if tab.kind == "editor" && tab.entity.starts_with('/') {
            for (zh, en, channel) in [
                (
                    "用默认程序打开",
                    "Open with its own program",
                    "shell:openPath",
                ),
                (
                    if cfg!(windows) {
                        "在文件资源管理器中显示"
                    } else {
                        "在访达中显示"
                    },
                    if cfg!(windows) {
                        "Show in File Explorer"
                    } else {
                        "Reveal in Finder"
                    },
                    "shell:openInFileManager",
                ),
            ] {
                let path = tab.entity.clone();
                let act = on(move |desk| desk.client.tell(channel, json!(path)));
                ways.push(button(theme, self.say(zh, en), Kind::Secondary, act));
            }
        }
        column([
            words(self.tab_title(tab), 15.0, theme.foreground).semibold(),
            words(
                self.say(
                    "这类标签还没有原生版。",
                    "The native interface cannot show this kind of tab yet.",
                ),
                13.0,
                theme.muted_foreground,
            ),
            row(ways).gap(8.0),
        ])
        .gap(10.0)
        .align(Align::Center)
        .justify(Align::Center)
    }

    /// Shortcut hints for empty states. `with_workspace` includes file-open shortcuts.
    fn hints(&self, with_workspace: bool) -> Element {
        let mut items: Vec<(&str, &str, &str)> = vec![
            ("chat.new", "新聊天", "New chat"),
            ("worktree.palette", "命令面板", "Commands"),
            ("workspace.create", "新建工作区", "New workspace"),
        ];
        if with_workspace {
            items.push(("worktree.quickOpen", "打开文件", "Go to file"));
        }
        let mut all = Vec::new();
        for (id, zh, en) in items {
            let keys = self.keymap.of(id);
            if !keys.is_empty() {
                all.push(format!("{keys} {}", self.say(zh, en)));
            }
        }
        words(all.join("　　"), 12.0, self.theme.muted_foreground)
    }

    fn nothing_open(&self) -> Element {
        let theme = &self.theme;
        let actions = row([
            button(
                theme,
                self.say("新聊天", "New Chat"),
                Kind::Primary,
                on(Desk::new_global_chat),
            ),
            button(
                theme,
                self.say("打开项目文件夹…", "Open Project Folder…"),
                Kind::Secondary,
                on(Desk::add_project),
            ),
            button(
                theme,
                self.say("克隆仓库…", "Clone Repository…"),
                Kind::Secondary,
                on(Desk::clone_project),
            ),
        ])
        .gap(8.0);
        column([
            words(self.say("咕咕嘎嘎", "GuguGaga"), 24.0, theme.foreground).semibold(),
            words(
                self.say(
                    "直接开始新聊天，或打开一个项目文件夹进入工作区",
                    "Start a new chat, or open a project folder to enter a workspace",
                ),
                13.0,
                theme.muted_foreground,
            ),
            actions,
            self.hints(false),
        ])
        .gap(12.0)
        .align(Align::Center)
        .justify(Align::Center)
        .background(theme.background)
    }

    fn empty_workspace(&self, workspace: &str) -> Element {
        let theme = &self.theme;
        let space = self.space(workspace);
        let name = space
            .map(|it| self.space_display_name(it).to_owned())
            .unwrap_or_default();
        let agents = self.installed.iter().take(3).map(|kind| {
            let (own, title) = (kind.clone(), agents::name(kind));
            row([
                agents::sign(theme, kind, 14.0),
                words(&title, 13.0, theme.foreground).medium(),
            ])
            .name(format!("start {title}"))
            .gap(7.0)
            .height(30.0)
            .pad_x(12.0)
            .radius(7.0)
            .background(theme.secondary)
            .hover(theme.accent)
            .on_click(on(move |desk| desk.open_agent(&own, Start::default())))
        });
        let ws_chat = workspace.to_owned();
        let session = button(
            theme,
            self.say("新建会话", "New session"),
            Kind::Primary,
            on(move |desk| {
                desk.new_workspace_session(&ws_chat, None);
            }),
        );
        let terminal = button(
            theme,
            self.say("新建终端", "New terminal"),
            Kind::Secondary,
            on(Desk::new_terminal),
        );
        column([
            words(name, 18.0, theme.foreground).semibold(),
            words(
                self.say("这里还没有打开的标签", "Nothing is open here"),
                13.0,
                theme.muted_foreground,
            ),
            row([session].into_iter().chain(agents).chain([terminal])).gap(8.0),
            self.hints(true),
        ])
        .gap(10.0)
        .align(Align::Center)
        .justify(Align::Center)
        .background(theme.background)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(tabs: &[&str]) -> Room {
        let all: Vec<Value> = tabs.iter().map(|it| json!({ "id": it })).collect();
        Room::read(&json!({ "groups": [{ "id": "g", "tabIds": tabs }], "tabs": all }))
    }

    #[test]
    fn shows_the_next_tab_when_one_closes() {
        let shown = |tab: &str, before: &[&str], now: &[&str]| {
            let mut view = View::read(&json!({
                "activeTabByGroup": { "g": tab }, "activeLeafByTab": { tab: "x" },
            }));
            view.follow(Some(&room(before)), &room(now));
            (view.tabs.get("g").cloned(), view.panes.len())
        };
        let all = ["a", "b", "c"];
        assert_eq!(shown("b", &all, &all), (Some("b".into()), 1));
        assert_eq!(shown("b", &all, &["a", "c"]), (Some("c".into()), 0));
        assert_eq!(shown("c", &all, &["a", "b"]), (Some("b".into()), 0));
        assert_eq!(shown("a", &["a"], &[]), (None, 0));
    }
}
