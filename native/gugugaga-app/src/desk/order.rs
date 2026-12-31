//! Carrying projects and groups to another place in the sidebar.

use serde_json::{json, Value};

use super::drag::{is_in, Frame, Load, Target};
use super::model::{Group, Project};
use super::parts::on;
use super::sidebar::choices::Sorting;
use super::sidebar::{entries, Entry, Line, PINNED, STEP};
use super::Desk;

/// Between the places of neighbours that were given new ones.
const GAP: f64 = 1000.0;

/// A place among what is in a group, or in none, not counting what is carried.
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    pub group: Option<String>,
    pub at: usize,
}

/// A number that puts something at a place among others, if there is room for one.
fn between(ranks: &[f64], at: usize) -> Option<f64> {
    let before = at.checked_sub(1).and_then(|it| ranks.get(it));
    let before = before.copied().unwrap_or(f64::NEG_INFINITY);
    let after = ranks.get(at).copied().unwrap_or(f64::INFINITY);
    match (before.is_finite(), after.is_finite()) {
        (true, true) => (after - before > 0.01).then_some((before + after) / 2.0),
        (true, false) => Some(before + GAP),
        (false, true) => Some(after - GAP),
        // Groups that were never moved come first, and nothing fits among them.
        (false, false) => (after == f64::INFINITY).then_some(0.0),
    }
}

/// Whole numbers stay whole, which some who read them count on.
fn number(rank: f64) -> Value {
    if rank.fract() == 0.0 {
        json!(rank as i64)
    } else {
        json!(rank)
    }
}

fn is(entry: &Entry, load: &Load) -> bool {
    match (entry, load) {
        (Entry::Group(it), Load::Group(id)) => it.id == *id,
        (Entry::Project(it), Load::Project(id)) => it.id == *id,
        _ => false,
    }
}

/// Where something carried would go, from the line under the pointer: whether that is in the first
/// part of it, and in the first half of all that belongs to its header.
fn slot(
    (groups, projects, lines): (&[Group], &[Project], &[Line]),
    load: &Load,
    header: usize,
    (is_edge, is_first_half): (bool, bool),
) -> Option<Slot> {
    let place = |group: Option<&str>, beside: &Load| {
        let mut others = entries(groups, projects, group);
        others.retain(|it| !is(&it.1, load));
        let at = others.iter().position(|it| is(&it.1, beside))?;
        let slot = |at| Slot {
            group: group.map(Into::into),
            at,
        };
        Some(slot(at + usize::from(!is_first_half)))
    };
    let known = |id: &Option<String>| {
        let id = id.as_deref();
        id.filter(|id| groups.iter().any(|it| it.id == *id))
            .map(ToOwned::to_owned)
    };
    match (load, &lines[header]) {
        (Load::Project(_), Line::Group(group, 0)) if is_edge => {
            place(None, &Load::Group(group.id.clone()))
        }
        (Load::Project(_), Line::Group(group, _)) => Some(Slot {
            group: Some(group.id.clone()),
            at: usize::MAX,
        }),
        (_, Line::Project(project, _)) => place(
            known(&project.group).as_deref(),
            &Load::Project(project.id.clone()),
        ),
        (_, Line::Space(row)) if row.project.is_some() => {
            let project = row.project.as_ref().unwrap();
            place(
                known(&project.group).as_deref(),
                &Load::Project(project.id.clone()),
            )
        }
        (Load::Group(_), Line::Group(group, _)) => place(None, &Load::Group(group.id.clone())),
        _ => None,
    }
}

impl Desk {
    /// Where a project or group would go, and what to mark for the user to see it.
    pub(super) fn slot_at(&self, load: &Load, at: (f64, f64)) -> Option<(Slot, Frame)> {
        let list = self
            .tree
            .frame("sidebar list")
            .filter(|it| is_in(*it, at))?;
        // What is looked for is only a part, in which places mean little.
        if !self.search.trim().is_empty() || self.choices.projects_by_use {
            return None;
        }
        let lines = self.lines();
        let frame = |line: &Line| self.tree.frame(&format!("row-{}", line.key()));
        let under = lines
            .iter()
            .position(|it| frame(it).is_some_and(|it| is_in(it, at)));
        let mark = |y: f64, depth: usize| {
            let inset = 10.0 + depth as f64 * STEP;
            (list.0 + inset, y - 1.0, list.2 - inset - 10.0, 2.0)
        };
        let Some(under) = under else {
            // Below everything there is.
            let last = frame(lines.last()?).filter(|it| at.1 > it.1 + it.3)?;
            let count = entries(&self.groups, &self.projects, None).len() - 1;
            let end = Slot {
                group: None,
                at: count,
            };
            return Some((end, mark(last.1 + last.3, 0)));
        };
        // Groups stay outside of others, so theirs are only the outermost headers.
        let heads = |line: &Line| match (line, load) {
            (Line::Group(_, depth) | Line::Project(_, depth), Load::Group(_)) => *depth == 0,
            (Line::Space(row), Load::Group(_)) if row.project.is_some() => row.depth == 0,
            (Line::Group(..) | Line::Project(..), _) => true,
            (Line::Space(row), _) if row.project.is_some() => true,
            _ => false,
        };
        let header = lines[..=under].iter().rposition(heads)?;
        let own = match &lines[header] {
            Line::Group(it, _) => Load::Group(it.id.clone()),
            Line::Project(it, _) => Load::Project(it.id.clone()),
            Line::Space(row) if row.project.is_some() => {
                Load::Project(row.project.as_ref().unwrap().id.clone())
            }
            _ => return None,
        };
        if own == *load {
            return None;
        }
        let next = lines[header + 1..].iter().position(|it| match load {
            Load::Group(_) => heads(it),
            _ => {
                matches!(it, Line::Group(..) | Line::Project(..))
                    || matches!(it, Line::Space(row) if row.project.is_some())
            }
        });
        let end = next.map_or(lines.len(), |it| header + 1 + it);
        let whole = frame(&lines[under])?;
        let height = |from: usize, to: usize| lines[from..to].iter().map(Line::height).sum::<f64>();
        let top = whole.1 - height(header, under);
        let bottom = whole.1 + height(under, end);
        let is_edge = under == header && at.1 < whole.1 + whole.3 / 4.0;
        let is_first_half = is_edge || at.1 < (top + bottom) / 2.0;
        let all = (&self.groups[..], &self.projects[..], &lines[..]);
        let slot = slot(all, load, header, (is_edge, is_first_half))?;
        let mark = if slot.at == usize::MAX {
            (whole.0 + 8.0, top, whole.2 - 16.0, lines[header].height())
        } else {
            let depth = usize::from(slot.group.is_some());
            mark(if is_first_half { top } else { bottom }, depth)
        };
        Some((slot, mark))
    }

    /// Where a workspace would go: beside another one of the same section, below it when it is let go
    /// on its middle, or into another section when that stands for a status.
    pub(super) fn beside_space(&self, id: &str, at: (f64, f64)) -> Option<(Target, Frame)> {
        let own = self.space(id)?;
        if !self.search.trim().is_empty() {
            return None;
        }
        let lines = self.lines();
        let frame = |line: &Line| {
            let frame = self.tree.frame(&format!("row-{}", line.key()));
            frame.filter(|it| is_in(*it, at))
        };
        let under = lines.iter().position(|it| frame(it).is_some())?;
        let (x, y, width, height) = frame(&lines[under])?;
        let section = self.section_of(own);
        // The section the pointer is in, by the header above it. Those of projects end it too.
        let is_header =
            |it: &&Line| matches!(it, Line::Section(_) | Line::Project(..) | Line::Group(..));
        let header = match lines[..=under].iter().rev().find(is_header) {
            Some(Line::Section(it)) => Some(it),
            _ => None,
        };
        if let Some(header) = header.filter(|it| it.key != section && !own.pinned) {
            let target = match &header.status {
                Some(status) => Target::Status(status.clone()),
                None if header.key == PINNED => Target::Pinned,
                None => return None,
            };
            return Some((target, (x + 8.0, y, width - 16.0, height)));
        }
        let Line::Space(row) = &lines[under] else {
            return None;
        };
        let other = &row.space;
        if own.main || own.is_folder() || other.main || other.is_folder() || other.id == own.id {
            return None;
        }
        // What is below it moves along with it.
        if self.descendants(id).contains(&other.id) {
            return None;
        }
        let share = (at.1 - y) / height;
        let fits = other.project == own.project;
        if fits && (0.3..0.7).contains(&share) && own.parent.as_ref() != Some(&other.id) {
            let mark = (x + 8.0, y + 1.0, width - 16.0, height - 2.0);
            return Some((Target::Below(other.id.clone()), mark));
        }
        if self.section_of(other) != section {
            return None;
        }
        let below = share > 0.5;
        let inset = 10.0 + row.depth as f64 * STEP;
        let edge = if below { y + height } else { y };
        let mark = (x + inset, edge - 1.0, width - inset - 10.0, 2.0);
        let space = other.id.clone();
        Some((Target::Beside { space, below }, mark))
    }

    /// Puts a workspace above or below another one, on the same level. From then on the user says what
    /// the order is.
    pub(super) fn put_beside(&mut self, id: &str, other: &str, below: bool) {
        let level = |id: &str| {
            self.space(id)
                .map(|it| (it.project.clone(), it.parent.clone()))
        };
        if let (Some(own), Some(beside)) = (level(id), level(other)) {
            if own.0 == beside.0 && own.1 != beside.1 {
                self.put_below(id, beside.1.as_deref());
            }
        }
        let mut all = self.order.clone();
        all.retain(|it| it != id);
        let Some(at) = all.iter().position(|it| it == other) else {
            return;
        };
        all.insert(at + usize::from(below), id.to_owned());
        self.arrange(all);
        if self.choices.sorting != Sorting::Manual {
            self.arrange_by(|it| it.sorting = Sorting::Manual);
            let said = self.say(
                "改成按你拖的顺序排列了",
                "Workspaces now keep the order you give them",
            );
            let back = on(|desk: &mut Self| desk.sort_by(Sorting::Recent));
            let title = self.say("按最近用过的排列", "Order by Last Use");
            self.tell(said.into(), Some((title.into(), back)));
        } else {
            self.sort_spaces(false);
        }
    }

    /// Puts a project or group at a place, and gives all its neighbours new ones when there is no
    /// room between two of them.
    pub(super) fn put_in_order(&mut self, load: &Load, slot: &Slot) {
        let group = slot.group.as_deref();
        let mut others = entries(&self.groups, &self.projects, group);
        others.retain(|it| !is(&it.1, load));
        // Groups within a group come before its projects.
        let groups = others.iter().filter(|it| matches!(it.1, Entry::Group(_)));
        let least = if group.is_some() { groups.count() } else { 0 };
        let at = slot.at.clamp(least, others.len());
        let ranks: Vec<f64> = others.iter().map(|it| it.0).collect();
        let changes = match between(&ranks, at) {
            Some(rank) => vec![(load.clone(), rank)],
            None => {
                let others = others.iter().map(|it| match it.1 {
                    Entry::Group(it) => Load::Group(it.id.clone()),
                    Entry::Project(it) => Load::Project(it.id.clone()),
                });
                let mut all: Vec<Load> = others.collect();
                all.insert(at, load.clone());
                let all = all.into_iter().enumerate();
                all.map(|(at, it)| (it, at as f64 * GAP)).collect()
            }
        };
        let mut of_groups = Vec::new();
        for (it, rank) in changes {
            match it {
                Load::Project(id) => {
                    for project in self.projects.iter_mut().filter(|it| it.id == id) {
                        project.order = Some(rank);
                        project.group = slot.group.clone();
                    }
                    let updates = json!({
                        "projectGroupId": slot.group, "projectGroupOrder": number(rank),
                    });
                    let request = json!({ "repoId": id, "updates": updates });
                    self.client.tell("repos:update", request);
                }
                Load::Group(id) => {
                    for group in self.groups.iter_mut().filter(|it| it.id == id) {
                        group.order = Some(rank);
                    }
                    let updates = json!({ "rootProjectOrder": number(rank) });
                    of_groups.push(json!({ "groupId": id, "updates": updates }));
                }
                _ => {}
            }
        }
        if !of_groups.is_empty() {
            let request = json!({ "mutations": of_groups });
            self.client.tell("projectGroups:updateMany", request);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_room_between_neighbours() {
        let never = f64::NEG_INFINITY;
        assert_eq!(between(&[], 0), Some(0.0));
        assert_eq!(between(&[0.0, 1000.0], 1), Some(500.0));
        assert_eq!(between(&[0.0, 1000.0], 0), Some(-1000.0));
        assert_eq!(between(&[0.0, 1000.0], 2), Some(2000.0));
        assert_eq!(between(&[never, 0.0], 1), Some(-1000.0));
        assert_eq!(between(&[never], 1), Some(0.0));
        // No number comes before a group that was never moved, nor between two alike.
        assert_eq!(between(&[never, 0.0], 0), None);
        assert_eq!(between(&[5.0, 5.0], 1), None);
        assert_eq!((number(500.0), number(0.5)), (json!(500), json!(0.5)));
    }

    #[test]
    fn knows_where_a_project_would_go() {
        let groups = [Group::read(&json!({ "id": "g" }))];
        let projects = ["a", "b", "c"].map(|id| Project::read(&json!({ "id": id })));
        let mut inner = Project::read(&json!({ "id": "d", "projectGroupId": "g" }));
        inner.order = Some(0.0);
        let projects: Vec<Project> = projects.into_iter().chain([inner.clone()]).collect();
        let mut lines = vec![Line::Group(groups[0].clone(), 0), Line::Project(inner, 1)];
        lines.extend(projects[..3].iter().map(|it| Line::Project(it.clone(), 0)));
        let slot = |id: &str, header: usize, edge: bool, first: bool| {
            let load = Load::Project(id.into());
            let slot = slot((&groups, &projects, &lines), &load, header, (edge, first))?;
            Some((slot.group, slot.at))
        };
        let (inside, outside) = (Some("g".to_owned()), None);
        // Before the group, into it, and beside the project in it.
        assert_eq!(slot("b", 0, true, true), Some((outside.clone(), 0)));
        assert_eq!(
            slot("b", 0, false, true),
            Some((inside.clone(), usize::MAX))
        );
        assert_eq!(slot("b", 1, false, false), Some((inside, 1)));
        // Its own place does not count: after `c` is where only the group and `a` come before both.
        assert_eq!(slot("b", 4, false, false), Some((outside.clone(), 3)));
        assert_eq!(slot("d", 2, false, true), Some((outside, 1)));
    }
}
