//! What comes first in the sidebar, and which parts of it belong together.

use gugugaga_kit::theme::Rgba;
use serde_json::json;
use std::cmp::{Ordering, Reverse};
use std::collections::{HashMap, HashSet};

use super::choices::{Grouping, Sorting, HERE};
use crate::backend::now;
use crate::desk::agents::Work;
use crate::desk::model::{Project, Space};
use crate::desk::Desk;

/// A new workspace stays on top this long, whatever happens elsewhere.
const NEW: u64 = 5 * 60_000;
/// An agent that is done this long ago is no news any more.
const NEWS: u64 = 30 * 60_000;

/// The section of what is pinned, and of everything when nothing is grouped.
pub const PINNED: &str = "section pinned";
const ALL: &str = "section all";

/// Workspaces that have something in common, below a header of their own.
#[derive(Clone)]
pub struct Section {
    pub key: String,
    pub title: String,
    pub sign: (&'static str, Rgba),
    pub count: usize,
    /// The status all of them have, which those that are put here get.
    pub status: Option<String>,
}

/// What is looked for, and what the user's choices leave of everything.
pub struct Look {
    pub wanted: String,
    kept: HashSet<String>,
    /// Pinned ones and what is below them, which have a place of their own.
    pub pinned: HashSet<String>,
}

impl Look {
    pub fn keeps(&self, space: &Space) -> bool {
        self.kept.contains(&space.id)
    }
}

/// Compares names the way people do: 2 comes before 10, and capitals do not matter.
pub fn by_name(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    let number = |from: &mut std::iter::Peekable<std::str::Chars>| {
        let mut digits = String::new();
        while let Some(digit) = from.next_if(char::is_ascii_digit) {
            digits.push(digit);
        }
        let digits = digits.trim_start_matches('0').to_owned();
        (digits.len(), digits)
    };
    loop {
        let (Some(x), Some(y)) = (a.peek().copied(), b.peek().copied()) else {
            return a.peek().is_some().cmp(&b.peek().is_some());
        };
        let order = if x.is_ascii_digit() && y.is_ascii_digit() {
            number(&mut a).cmp(&number(&mut b))
        } else {
            a.next();
            b.next();
            x.to_lowercase().cmp(y.to_lowercase())
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

/// When something happened in a workspace last.
fn used(space: &Space, now: u64) -> u64 {
    let until = space.created + NEW;
    let made = if now < until { until } else { space.created };
    space.active_at.max(made)
}

/// The key of a workspace whose descendants are not shown.
pub fn family(id: &str) -> String {
    format!("family {id}")
}

impl Desk {
    pub(in crate::desk) fn host_of(&self, project: &str) -> String {
        let project = self.projects.iter().find(|it| it.id == project);
        let host = project.and_then(|it| it.host.as_ref());
        host.map_or_else(|| HERE.into(), |it| format!("ssh:{it}"))
    }

    /// Nothing runs in there: no terminal, no page and no chat.
    pub(in crate::desk) fn is_idle(&self, workspace: &str) -> bool {
        let tabs = self.rooms.get(workspace).into_iter();
        let mut tabs = tabs.flat_map(|it| it.tabs.values());
        !tabs.any(|tab| match tab.kind.as_str() {
            "browser" => true,
            "agent-session" => tab
                .pane_keys()
                .iter()
                .any(|it| self.agents.contains_key(it)),
            _ => tab.panes.values().any(|it| it.terminal.is_some()),
        })
    }

    /// What to show for what is looked for. A search goes through everything, whatever the user
    /// usually leaves out, and where they are right now is always there.
    pub(super) fn look(&self) -> Look {
        let wanted = self.search.trim().to_lowercase();
        let all: HashMap<&str, &Space> = {
            let all = self.spaces.values().flatten();
            all.map(|it| (it.id.as_str(), it)).collect()
        };
        let is_free = !wanted.is_empty() || self.choices.count() == 0;
        let mut kept = HashSet::new();
        for space in all.values() {
            if self.is_hidden(&space.project) {
                continue;
            }
            let current = self.workspace.as_deref() == Some(space.id.as_str());
            let host = || self.host_of(&space.project);
            let sleeps = || self.is_idle(&space.id);
            if !(is_free || current || self.choices.admit(space, &host(), sleeps())) {
                continue;
            }
            // Whatever it is below comes with it.
            let mut at = Some(*space);
            while let Some(space) = at {
                if !kept.insert(space.id.clone()) {
                    break;
                }
                at = space.parent.as_deref().and_then(|it| all.get(it).copied());
            }
        }
        let mut pinned = HashSet::new();
        if wanted.is_empty() {
            for space in all.values() {
                let mut line = Vec::new();
                let mut at = Some(*space);
                while let Some(space) = at.filter(|it| !line.contains(&it.id)) {
                    line.push(space.id.clone());
                    if space.pinned {
                        pinned.extend(line);
                        break;
                    }
                    let parent = space.parent.as_deref().filter(|_| !space.main);
                    at = parent.and_then(|it| all.get(it).copied());
                    at = at.filter(|it| !it.main);
                }
            }
        }
        Look {
            wanted,
            kept,
            pinned,
        }
    }

    // ---- which belong together ----

    pub(super) fn pinned_section(&self, count: usize) -> Section {
        Section {
            key: PINNED.into(),
            title: self.say("置顶", "Pinned").into(),
            sign: ("pin", self.theme.muted_foreground),
            count,
            status: None,
        }
    }

    /// The sections there can be, in their order. None when workspaces are below their projects.
    fn known_sections(&self) -> Vec<Section> {
        let theme = &self.theme;
        let section = |key: &str, title: String, sign| Section {
            key: key.into(),
            title,
            sign,
            count: 0,
            status: None,
        };
        match self.choices.grouping {
            Grouping::Project => Vec::new(),
            Grouping::None => {
                let title = self.say("全部", "All").to_owned();
                vec![section(ALL, title, ("tray.full", theme.muted_foreground))]
            }
            Grouping::Status => {
                let all = self.choices.statuses.iter();
                all.map(|it| {
                    let key = format!("section status {}", it.id);
                    let mut made = section(&key, it.title(self.chinese), it.sign(theme));
                    made.status = Some(it.id.clone());
                    made
                })
                .collect()
            }
            Grouping::Pull => vec![section(
                &pull_key(None),
                self.say("全部", "All").to_owned(),
                ("circle.dashed", theme.muted_foreground),
            )],
        }
    }

    /// The sections there are when workspaces are not below their projects.
    pub(in crate::desk) fn section_keys(&self) -> Vec<String> {
        let all = self.known_sections().into_iter();
        all.map(|it| it.key).collect()
    }

    /// The section a workspace is in, or the project when that is what they are grouped by.
    pub(in crate::desk) fn section_of(&self, space: &Space) -> String {
        if space.pinned {
            return PINNED.into();
        }
        match self.choices.grouping {
            Grouping::Project => space.project.clone(),
            Grouping::None => ALL.into(),
            Grouping::Status => {
                let status = self.choices.status_of(space).map(|it| it.id.as_str());
                format!("section status {}", status.unwrap_or_default())
            }
            Grouping::Pull => pull_key(None),
        }
    }

    /// The sections with something in them. Those below another one go where that is.
    pub(super) fn sections_of(&self, look: &Look) -> Vec<(Section, Vec<&Space>)> {
        let mut all: Vec<&Space> = self.spaces.values().flatten().collect();
        let project = |it: &Space| self.owner_name(it).to_lowercase();
        all.retain(|it| {
            let wanted = &look.wanted;
            look.keeps(it)
                && !look.pinned.contains(&it.id)
                && (it.is_called(wanted) || project(it).contains(wanted))
        });
        self.in_order(&mut all);
        let sections = self.known_sections().into_iter().map(|mut section| {
            let own = all.iter().filter(|it| self.section_of(it) == section.key);
            let own: Vec<&Space> = own.copied().collect();
            section.count = own.len();
            (section, own)
        });
        sections.filter(|it| it.0.count > 0).collect()
    }

    // ---- what comes first ----

    /// Puts workspaces into the order they have in the sidebar.
    pub(super) fn in_order(&self, all: &mut [&Space]) {
        let places: HashMap<&str, usize> = {
            let all = self.order.iter().enumerate();
            all.map(|(at, id)| (id.as_str(), at)).collect()
        };
        all.sort_by_key(|it| places.get(it.id.as_str()).copied());
    }

    /// Agents make something happen all the time, so nothing moves while the user is about to click.
    pub(in crate::desk) fn order_spaces(&mut self) {
        // A pointer that leaves together with the sidebar or the window is not heard of.
        self.sort_spaces(self.order_held && self.window.isKeyWindow());
    }

    /// How much a workspace wants the user, and since when.
    fn urgency(&self, workspace: &str, now: u64) -> (u8, Reverse<u64>) {
        let agents = self.agents.values().filter(|it| it.workspace == workspace);
        let of = agents.filter_map(|it| {
            let rank = match it.work {
                Work::Waiting => 0,
                Work::Done if !it.fresh && now.saturating_sub(it.since) < NEWS => 1,
                Work::Working => 2,
                Work::Done => return None,
            };
            Some((rank, Reverse(it.since)))
        });
        of.min().unwrap_or((3, Reverse(0)))
    }

    pub(in crate::desk) fn sort_spaces(&mut self, stay: bool) {
        let now = now();
        let sorting = self.choices.sorting;
        let stay = stay && matches!(sorting, Sorting::Recent | Sorting::Urgent);
        let leads = self.choices.grouping == Grouping::Project;
        let places: HashMap<&str, usize> = {
            let all = self.order.iter().enumerate();
            all.map(|(at, id)| (id.as_str(), at)).collect()
        };
        let projects: HashMap<&str, &str> = {
            let all = self.projects.iter();
            all.map(|it| (it.id.as_str(), it.name.as_str())).collect()
        };
        let all = self.spaces.values().flatten();
        let mut all: Vec<_> = all
            .map(|it| {
                let urgency = (sorting == Sorting::Urgent).then(|| self.urgency(&it.id, now));
                (it, urgency)
            })
            .collect();
        all.sort_by(|(a, first), (b, second)| {
            let newest = || used(b, now).cmp(&used(a, now));
            let project = |it: &Space| projects.get(it.project.as_str()).copied();
            let project = |it: &Space| project(it).unwrap_or_default();
            // The project's own checkout stands for the project.
            let head = (leads && b.main).cmp(&(leads && a.main));
            head.then_with(|| match sorting {
                // New ones go first, as they would anyway.
                _ if stay => places.get(a.id.as_str()).cmp(&places.get(b.id.as_str())),
                Sorting::Urgent => first.cmp(second).then_with(newest),
                Sorting::Recent => newest(),
                Sorting::Name => Ordering::Equal,
                Sorting::Project => by_name(project(a), project(b)),
                Sorting::Manual => {
                    let unknown = |it: &Space| (it.is_folder(), it.order.is_some());
                    let order = unknown(a).cmp(&unknown(b));
                    order.then(b.order.cmp(&a.order)).then_with(newest)
                }
            })
            .then_with(|| by_name(&a.name, &b.name))
            .then_with(|| a.id.cmp(&b.id))
        });
        self.order = all.into_iter().map(|it| it.0.id.clone()).collect();
    }

    /// Projects by their last use, those without a workspace at the end.
    pub(super) fn last_used(&self, project: &Project) -> u64 {
        let spaces = self.spaces.get(&project.id).into_iter().flatten();
        spaces.map(|it| it.active_at).max().unwrap_or(0)
    }

    /// Writes down the order in which the workspaces are now.
    pub(in crate::desk) fn keep_order(&mut self) {
        let order = self.order.clone();
        self.arrange(order);
    }

    /// Gives all workspaces the places they have in a list. The first gets the highest number.
    pub(in crate::desk) fn arrange(&mut self, mut order: Vec<String>) {
        order.retain(|it| !it.starts_with("folder:"));
        let places: HashMap<&str, u64> = {
            let all = order.iter().rev().zip(1..);
            all.map(|(id, place)| (id.as_str(), place)).collect()
        };
        for space in self.spaces.values_mut().flatten() {
            space.order = places.get(space.id.as_str()).copied();
        }
        self.client
            .tell("worktrees:persistSortOrder", json!({ "orderedIds": order }));
    }
}

fn pull_key(_state: Option<()>) -> String {
    "section pull None".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn puts_names_in_the_order_people_expect() {
        let mut all = ["b", "fix-10", "Fix-2", "a", "fix", "fix-02x", "修复"];
        all.sort_by(|a, b| by_name(a, b));
        assert_eq!(all, ["a", "b", "fix", "Fix-2", "fix-02x", "fix-10", "修复"]);
        assert_eq!(by_name("a", "A"), Ordering::Equal);
    }

    #[test]
    fn keeps_a_new_workspace_on_top_for_a_while() {
        let space = |created: u64, active: u64| {
            let value = json!({ "id": "w", "createdAt": created, "lastActivityAt": active });
            Space::read(&value).unwrap()
        };
        let start = 1_000_000;
        assert!(used(&space(start, start), start + 1) > used(&space(0, start + 9), start + 1));
        let later = start + NEW + 1;
        assert!(used(&space(start, start), later) < used(&space(0, start + 9), later));
    }
}
