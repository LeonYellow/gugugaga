//! Carrying a tab or a pane somewhere else: along its strip, to another group, or to the side of
//! one, which splits it. What is carried in the sidebar is up to [`super::order`].

use gugugaga_kit::element::*;
use serde_json::json;

use super::keys::Chord;
use super::order::Slot;
use super::sidebar::HEADER;
use super::Desk;
use crate::backend::new_id;

/// This close to an edge, as a share of the whole, splits instead of joining.
const EDGE: f64 = 0.25;

#[derive(Clone, Debug, PartialEq)]
pub enum Load {
    Tab(String),
    Pane {
        tab: String,
        leaf: String,
    },
    Project(String),
    Group(String),
    Space(String),
    /// Files of the current workspace, by their whole paths.
    Files(Vec<String>),
    /// A historical agent session dragged onto a tab strip or group to resume there.
    Session(Box<super::history::Session>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

/// A place in the window: its top left corner, width and height.
pub type Frame = (f64, f64, f64, f64);

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// Among the tabs of a group, after this many others.
    Strip {
        group: String,
        at: usize,
    },
    Group {
        group: String,
        side: Option<Side>,
    },
    /// Dropping a tab onto the center of another split group swaps their active tabs (`pane-swap-cue`).
    SwapGroup {
        from_group: String,
        to_group: String,
    },
    Pane {
        tab: String,
        leaf: String,
        side: Side,
    },
    Slot(Slot),
    /// Next to another workspace, above or below it.
    Beside {
        space: String,
        below: bool,
    },
    /// Made from another workspace, or as far as others are.
    Below(String),
    Status(String),
    Pinned,
    /// A folder of the workspace, and an agent or a shell in a pane.
    Folder(String),
    Chat(String),
    Shell(String),
}

pub struct Carried {
    load: Load,
    title: String,
    at: (f64, f64),
    /// Where it would go now, and what to mark for the user to see it.
    target: Option<(Target, Frame)>,
    /// The user gave up, but has not let go yet.
    off: bool,
}

impl Side {
    /// The side of an area a point is close to, if it is close to any.
    fn near((x, y, width, height): Frame, at: (f64, f64), edge: f64) -> Option<Self> {
        let (across, down) = ((at.0 - x) / width, (at.1 - y) / height);
        let sides = [
            (across, Self::Left),
            (1.0 - across, Self::Right),
            (down, Self::Top),
            (1.0 - down, Self::Bottom),
        ];
        let nearest = sides.into_iter().min_by(|a, b| a.0.total_cmp(&b.0))?;
        (nearest.0 < edge).then_some(nearest.1)
    }

    /// The half of an area on this side.
    fn half(self, (x, y, width, height): Frame) -> Frame {
        match self {
            Self::Left => (x, y, width / 2.0, height),
            Self::Right => (x + width / 2.0, y, width / 2.0, height),
            Self::Top => (x, y, width, height / 2.0),
            Self::Bottom => (x, y + height / 2.0, width, height / 2.0),
        }
    }

    /// What the backend calls it for groups, and for panes.
    fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Left => ("left", "left"),
            Self::Right => ("right", "right"),
            Self::Top => ("up", "top"),
            Self::Bottom => ("down", "bottom"),
        }
    }
}

pub fn is_in((x, y, width, height): Frame, at: (f64, f64)) -> bool {
    (x..x + width).contains(&at.0) && (y..y + height).contains(&at.1)
}

impl Desk {
    /// Something is dragged, or was let go.
    pub(super) fn carry(&mut self, load: Load, title: &str, drag: Drag) {
        // Whatever was not let go before, because its view went away, is no longer in hand.
        if drag.began || self.carried.is_none() {
            self.carried = Some(Carried {
                load: load.clone(),
                title: title.to_owned(),
                at: drag.at,
                target: None,
                off: false,
            });
        }
        let off = self.carried.as_ref().is_some_and(|it| it.off);
        let target = match &load {
            _ if off => None,
            Load::Project(_) | Load::Group(_) => {
                let slot = self.slot_at(&load, drag.at);
                slot.map(|(slot, mark)| (Target::Slot(slot), mark))
            }
            Load::Files(_) => self.file_target(drag.at),
            Load::Session(_) => self.session_target(drag.at),
            Load::Space(id) => self.beside_space(id, drag.at),
            _ => self.target_at(&load, drag.at),
        };
        if drag.ended {
            self.carried = None;
            if let Some((target, _)) = target {
                self.put_down(&load, target);
            }
        } else if let Some(carried) = self.carried.as_mut() {
            (carried.at, carried.target) = (drag.at, target);
        }
    }

    /// Escape puts back what is carried.
    pub(super) fn take_plain_key(&mut self, chord: &Chord) -> bool {
        let Some(carried) = self.carried.as_mut().filter(|_| chord.key == "Escape") else {
            return false;
        };
        (carried.off, carried.target) = (true, None);
        super::enter(|_| {});
        true
    }

    fn target_at(&self, load: &Load, at: (f64, f64)) -> Option<(Target, Frame)> {
        let workspace = self.workspace.as_deref()?;
        let room = self.rooms.get(workspace)?;
        let own = match load {
            Load::Tab(tab) | Load::Pane { tab, .. } => room.tabs.get(tab)?,
            _ => return None,
        };
        // The last pane of a tab is as good as the tab.
        let alone = own.panes.len() < 2;
        for (group, tabs) in &room.groups {
            let strip = self.tree.frame(&format!("strip-{group}"));
            if let Some(strip) = strip.filter(|it| is_in(*it, at)) {
                let moves = |id: &&String| **id != own.id || matches!(load, Load::Pane { .. });
                let others: Vec<(bool, Frame)> = tabs
                    .iter()
                    .filter(moves)
                    .filter_map(|id| {
                        let pinned = room.tabs.get(id).is_some_and(|it| it.pinned);
                        Some((pinned, self.tree.frame(&format!("tab-{id}"))?))
                    })
                    .collect();
                let before = |it: &&(bool, Frame)| it.1 .0 + it.1 .2 / 2.0 < at.0;
                let index = others.iter().filter(before).count();
                // Pinned tabs stay in front of the others.
                let pinned = others.iter().filter(|it| it.0).count();
                let index = if own.pinned && !matches!(load, Load::Pane { .. }) {
                    index.min(pinned)
                } else {
                    index.max(pinned)
                };
                let x = match index.checked_sub(1).and_then(|it| others.get(it)) {
                    Some((_, before)) => before.0 + before.2 + 0.5,
                    None => others.first().map_or(strip.0 + 6.0, |it| it.1 .0 - 2.5),
                };
                let mark = (x, strip.1 + 5.0, 2.0, strip.3 - 10.0);
                let target = Target::Strip {
                    group: group.clone(),
                    at: index,
                };
                return Some((target, mark));
            }
            let whole = self.tree.frame(group).filter(|it| is_in(*it, at));
            let Some((x, y, width, height)) = whole else {
                continue;
            };
            let area = (x, y + HEADER, width, height - HEADER);
            if let Load::Pane { leaf, .. } = load {
                if let Some(target) = self.pane_at(leaf, group, at) {
                    return Some(target);
                }
            }
            let is_home = tabs.contains(&own.id);
            let side = Side::near(area, at, EDGE);
            // Center drop of a tab onto a different split group swaps both panes cleanly (`pane-swap-cue`).
            if side.is_none() && !is_home && matches!(load, Load::Tab(_)) && room.groups.len() > 1 {
                if let Some(src_group) = room
                    .groups
                    .iter()
                    .find(|(_, ts)| ts.contains(&own.id))
                    .map(|(g, _)| g.clone())
                {
                    let inner = (
                        area.0 + area.2 * 0.22,
                        area.1 + area.3 * 0.22,
                        area.2 * 0.56,
                        area.3 * 0.56,
                    );
                    if is_in(inner, at) {
                        return Some((
                            Target::SwapGroup {
                                from_group: src_group,
                                to_group: group.clone(),
                            },
                            area,
                        ));
                    }
                }
            }
            return match side {
                // A group of one tab beside itself is what it is already.
                Some(_) if is_home && tabs.len() < 2 && alone => None,
                None if is_home && matches!(load, Load::Tab(_)) => None,
                side => {
                    let mark = side.map_or(area, |it| it.half(area));
                    let target = Target::Group {
                        group: group.clone(),
                        side,
                    };
                    Some((target, mark))
                }
            };
        }
        None
    }

    /// Where files go: into a folder, to an agent or a shell, or into a tab of their own.
    fn file_target(&self, at: (f64, f64)) -> Option<(Target, Frame)> {
        if let Some((folder, mark)) = self.folder_under(at) {
            return Some((Target::Folder(folder), mark));
        }
        let workspace = self.workspace.as_deref()?;
        let room = self.rooms.get(workspace)?;
        for (group, tabs) in &room.groups {
            let strip = self.tree.frame(&format!("strip-{group}"));
            if let Some(strip) = strip.filter(|it| is_in(*it, at)) {
                let frames = tabs.iter();
                let frames = frames.filter_map(|id| self.tree.frame(&format!("tab-{id}")));
                let frames: Vec<Frame> = frames.collect();
                let index = frames.iter().filter(|it| it.0 + it.2 / 2.0 < at.0).count();
                let x = match index.checked_sub(1).and_then(|it| frames.get(it)) {
                    Some(before) => before.0 + before.2 + 0.5,
                    None => frames.first().map_or(strip.0 + 6.0, |it| it.0 - 2.5),
                };
                let mark = (x, strip.1 + 5.0, 2.0, strip.3 - 10.0);
                let target = Target::Strip {
                    group: group.clone(),
                    at: index,
                };
                return Some((target, mark));
            }
            let whole = self.tree.frame(group).filter(|it| is_in(*it, at));
            let Some((x, y, width, height)) = whole else {
                continue;
            };
            let area = (x, y + HEADER, width, height - HEADER);
            let tab = self.shown_tab(workspace, group)?;
            if tab.kind == "agent-session" {
                return Some((Target::Chat(tab.entity.clone()), area));
            }
            for leaf in tab.panes.keys() {
                if let Some(frame) = self.tree.frame(leaf).filter(|it| is_in(*it, at)) {
                    return Some((Target::Shell(leaf.clone()), frame));
                }
            }
            let side = Side::near(area, at, EDGE);
            let mark = side.map_or(area, |it| it.half(area));
            let target = Target::Group {
                group: group.clone(),
                side,
            };
            return Some((target, mark));
        }
        None
    }

    fn session_target(&self, at: (f64, f64)) -> Option<(Target, Frame)> {
        let workspace = self.workspace.as_deref()?;
        let room = self.rooms.get(workspace)?;
        for (group, tabs) in &room.groups {
            let strip = self.tree.frame(&format!("strip-{group}"));
            if let Some(strip) = strip.filter(|it| is_in(*it, at)) {
                let frames: Vec<Frame> = tabs
                    .iter()
                    .filter_map(|id| self.tree.frame(&format!("tab-{id}")))
                    .collect();
                let index = frames.iter().filter(|it| it.0 + it.2 / 2.0 < at.0).count();
                let x = match index.checked_sub(1).and_then(|it| frames.get(it)) {
                    Some(before) => before.0 + before.2 + 0.5,
                    None => frames.first().map_or(strip.0 + 6.0, |it| it.0 - 2.5),
                };
                let mark = (x, strip.1 + 5.0, 2.0, strip.3 - 10.0);
                return Some((
                    Target::Strip {
                        group: group.clone(),
                        at: index,
                    },
                    mark,
                ));
            }
            let whole = self.tree.frame(group).filter(|it| is_in(*it, at));
            let Some((x, y, width, height)) = whole else {
                continue;
            };
            let area = (x, y + HEADER, width, height - HEADER);
            let side = Side::near(area, at, 0.20);
            let mark = side.map_or(area, |it| it.half(area));
            return Some((
                Target::Group {
                    group: group.clone(),
                    side,
                },
                mark,
            ));
        }
        None
    }

    fn put_session(&mut self, session: &super::history::Session, target: Target) {
        match target {
            Target::Strip { group, .. } | Target::Group { group, side: None } => {
                self.focus_group(&group);
                self.resume_session_in_current(session, None);
                let msg = self.say("会话已排队", "Session queued").to_owned();
                self.tell(msg, None);
            }
            Target::Group {
                group,
                side: Some(_),
            } => {
                self.focus_group(&group);
                self.resume_session_in_current(session, None);
                let msg = self.say("会话已排队", "Session queued").to_owned();
                self.tell(msg, None);
            }
            _ => {}
        }
    }

    fn put_files(&mut self, files: &[String], target: Target) {
        match target {
            Target::Folder(folder) => self.move_files(files, &folder),
            Target::Chat(chat) => {
                self.side.has_keys = false;
                self.attach(&chat, files);
            }
            Target::Shell(leaf) => {
                self.side.has_keys = false;
                self.drop_files(&leaf, files);
            }
            Target::Strip { group, at } => {
                for (step, file) in files.iter().enumerate() {
                    self.open_file_at(file, (Some(group.clone()), Some(at + step)));
                }
            }
            Target::Group { group, side } => {
                self.focus_group(&group);
                for file in files {
                    match side {
                        Some(side) => self.open_beside(file, side.names().0),
                        None => self.open_file_at(file, (Some(group.clone()), None)),
                    }
                }
            }
            _ => {}
        }
    }

    /// The folder in the list something is held over.
    pub(super) fn carried_into(&self) -> Option<String> {
        let carried = self.carried.as_ref().filter(|it| !it.off)?;
        match &carried.target {
            Some((Target::Folder(folder), _)) => Some(folder.clone()),
            _ => None,
        }
    }

    /// A pane shown in a group under the pointer, for another pane to go beside.
    fn pane_at(&self, carried: &str, group: &str, at: (f64, f64)) -> Option<(Target, Frame)> {
        let workspace = self.workspace.as_deref()?;
        let tab = self.shown_tab(workspace, group)?;
        for leaf in tab.panes.keys() {
            let frame = self.tree.frame(leaf).filter(|it| is_in(*it, at));
            let Some(frame) = frame else { continue };
            if leaf == carried {
                return None;
            }
            // Panes always go to a side; the nearest one, however far.
            let side = Side::near(frame, at, f64::MAX)?;
            let target = Target::Pane {
                tab: tab.id.clone(),
                leaf: leaf.clone(),
                side,
            };
            return Some((target, side.half(frame)));
        }
        None
    }

    fn put_down(&mut self, load: &Load, target: Target) {
        if let Target::Slot(slot) = &target {
            return self.put_in_order(load, slot);
        }
        if let Load::Space(id) = load {
            return match &target {
                Target::Beside { space, below } => self.put_beside(id, space, *below),
                Target::Below(parent) => self.put_below(id, Some(parent)),
                Target::Status(status) => self.set_status(id, status),
                Target::Pinned => self.update_space(id, json!({ "isPinned": true })),
                _ => {}
            };
        }
        if let Load::Files(files) = load {
            return self.put_files(files, target);
        }
        if let Load::Session(session) = load {
            return self.put_session(session, target);
        }
        let workspace = self.workspace.clone();
        let room = workspace.as_ref().and_then(|it| self.rooms.get(it));
        let tab = match load {
            Load::Tab(tab) | Load::Pane { tab, .. } => tab.clone(),
            _ => return,
        };
        let alone = room
            .and_then(|it| it.tabs.get(&tab))
            .is_some_and(|it| it.panes.len() < 2);
        let count = |group: &str| room.map_or(0, |it| it.tabs_of(group).len());
        match (load, target) {
            (
                Load::Pane { leaf, .. },
                Target::Pane {
                    tab: to,
                    leaf: beside,
                    side,
                },
            ) => {
                if to == tab {
                    self.command(json!({
                        "type": "movePane", "workspace": workspace, "tabId": tab, "leafId": leaf,
                        "targetLeafId": beside, "side": side.names().1,
                    }));
                } else {
                    let terminal = room
                        .and_then(|it| it.tabs.get(&tab)?.panes.get(leaf))
                        .and_then(|it| it.terminal.clone());
                    self.command(json!({
                        "type": "movePaneToTab", "workspace": workspace, "tabId": tab, "leafId": leaf,
                        "targetTabId": to, "targetLeafId": beside, "side": side.names().1,
                        "expectedPtyId": terminal,
                    }));
                }
                self.focus_wanted = Some(leaf.clone());
            }
            (Load::Pane { leaf, .. }, Target::Strip { group, at }) if !alone => {
                self.pane_to_tab(&tab, leaf, &group, at);
            }
            (Load::Pane { leaf, .. }, Target::Group { group, side }) if !alone => {
                let at = count(&group);
                let made = self.pane_to_tab(&tab, leaf, &group, at);
                if let Some(side) = side {
                    self.command(json!({
                        "type": "splitGroup", "workspace": workspace, "tabId": made,
                        "besideGroupId": group, "direction": side.names().0,
                    }));
                }
            }
            (_, Target::Strip { group, at }) => {
                self.wanted = Some(tab.clone());
                self.move_tab(&tab, &group, at);
            }
            (_, Target::Group { group, side: None }) => {
                let at = count(&group);
                self.wanted = Some(tab.clone());
                self.move_tab(&tab, &group, at);
            }
            (
                _,
                Target::SwapGroup {
                    from_group,
                    to_group,
                },
            ) => {
                if let Some(ws) = workspace.as_deref() {
                    if let Some(other_tab) = room
                        .and_then(|r| self.tab_in(r, ws, &to_group))
                        .map(|t| t.id.clone())
                    {
                        self.command(json!({
                            "type": "moveTab",
                            "workspace": workspace,
                            "tabId": tab,
                            "targetGroupId": to_group,
                        }));
                        self.command(json!({
                            "type": "moveTab",
                            "workspace": workspace,
                            "tabId": other_tab,
                            "targetGroupId": from_group,
                        }));
                        self.wanted = Some(tab.clone());
                        let msg = self
                            .say("已互换窗格位置", "Swapped pane positions")
                            .to_owned();
                        self.tell(msg, None);
                    }
                }
            }
            (
                _,
                Target::Group {
                    group,
                    side: Some(side),
                },
            ) => {
                self.wanted = Some(tab.clone());
                self.command(json!({
                    "type": "splitGroup", "workspace": workspace, "tabId": tab,
                    "besideGroupId": group, "direction": side.names().0,
                }));
            }
            _ => {}
        }
    }

    /// Makes a pane a tab of its own, and says which.
    fn pane_to_tab(&mut self, tab: &str, leaf: &str, group: &str, at: usize) -> String {
        let made = new_id();
        self.wanted = Some(made.clone());
        self.command(json!({
            "type": "movePaneToNewTab", "workspace": self.workspace, "tabId": tab, "leafId": leaf,
            "groupId": group, "index": at, "windowDetach": { "tabId": made },
        }));
        made
    }

    /// Whether this is what the user has in hand.
    pub(super) fn is_carried(&self, load: &Load) -> bool {
        let carried = self.carried.as_ref().filter(|it| !it.off);
        carried.is_some_and(|it| it.load == *load)
    }

    /// What is carried, next to the pointer, and a mark where it would go.
    pub(super) fn carry_layer(&self) -> Option<Element> {
        let theme = &self.theme;
        let carried = self.carried.as_ref().filter(|it| !it.off)?;
        let mut parts = Vec::new();
        if let Some((target, (x, y, width, height))) = &carried.target {
            let is_swap = matches!(target, Target::SwapGroup { .. });
            let mark = if is_swap {
                row([row([
                    icon("arrow.left.arrow.right", 14.0, theme.primary_foreground),
                    words(
                        self.say("松手互换窗格位置", "Drop to Swap Panes"),
                        12.5,
                        theme.primary_foreground,
                    )
                    .semibold(),
                ])
                .gap(6.0)
                .height(30.0)
                .pad_x(12.0)
                .radius(15.0)
                .background(theme.primary)])
                .justify(Align::Center)
                .align(Align::Center)
                .size(*width, *height)
                .radius(10.0)
                .border(theme.primary)
                .background(theme.primary.alpha(0.14))
            } else {
                let mark = row([]).size(*width, *height);
                // Between two others, or in all of something.
                if width.min(*height) < 4.0 {
                    mark.radius(1.0).background(theme.info)
                } else {
                    mark.radius(8.0)
                        .border(theme.info.alpha(0.6))
                        .background(theme.info.alpha(0.14))
                }
            };
            parts.push(mark.name("drop here").place(Some(*y), None, None, Some(*x)));
        }
        let label = row([words(&carried.title, 12.5, theme.foreground)])
            .name("carried")
            .height(26.0)
            .max_width(220.0)
            .pad_x(10.0)
            .radius(7.0)
            .border(theme.border)
            .background(theme.popover)
            .shadow();
        let (x, y) = (carried.at.0 + 10.0, carried.at.1 + 12.0);
        parts.push(label.place(Some(y), None, None, Some(x)));
        Some(row(parts).key("carried"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_nearest_side() {
        let area = (100.0, 50.0, 400.0, 200.0);
        let near = |x: f64, y: f64| Side::near(area, (x, y), EDGE);
        assert_eq!(near(120.0, 150.0), Some(Side::Left));
        assert_eq!(near(480.0, 150.0), Some(Side::Right));
        assert_eq!(near(300.0, 60.0), Some(Side::Top));
        assert_eq!(near(300.0, 240.0), Some(Side::Bottom));
        assert_eq!(near(300.0, 150.0), None);
        // In a corner the closer one wins, measured by the area's own shape.
        assert_eq!(near(110.0, 70.0), Some(Side::Left));
        assert_eq!(Side::Right.half(area), (300.0, 50.0, 200.0, 200.0));
        assert!(is_in(area, (100.0, 50.0)) && !is_in(area, (500.0, 50.0)));
    }
}
