//! The commits of a repository with the lines that lead from one to the other, and what can be done
//! with each.

mod lanes;
mod page;

use gugugaga_kit::list::Place;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use self::lanes::Lanes;
use super::compare::Source;
use super::home::Home;
use super::keys::Chord;
use super::refs::Ref;
use super::side::{Change, Commit};
use super::Desk;
use crate::backend::new_id;

/// What the tab is, for the backend and at the end of its name.
pub const KIND: &str = "git-graph";
/// So many commits are read at once, and no more than git gives.
const PAGE: usize = 200;
/// Somebody who looks for a commit further down waits no longer than this many pages.
const PAGES: usize = 40;

/// Which commits are shown: those of every branch, those of the one that is checked out, or those of
/// some branches and tags.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Filter {
    #[default]
    All,
    Head,
    Some(Vec<String>),
}

impl Filter {
    /// Kept in the way the web interface keeps it.
    fn read(value: &Value) -> Self {
        match value {
            Value::Array(all) => {
                let names = all.iter().filter_map(Value::as_str);
                Self::Some(names.map(ToOwned::to_owned).collect())
            }
            it if it == "head" => Self::Head,
            _ => Self::All,
        }
    }

    fn write(&self) -> Value {
        match self {
            Self::All => json!("all"),
            Self::Head => json!("head"),
            Self::Some(names) => json!(names),
        }
    }

    /// What git is asked for.
    fn refs(&self) -> Value {
        match self {
            Self::All => json!("all"),
            Self::Head => json!(["HEAD"]),
            Self::Some(names) => json!(names),
        }
    }
}

/// What a commit changed, once git has told.
#[derive(Clone, Debug, PartialEq)]
enum Files {
    Waiting,
    Known(Rc<Vec<Change>>),
    Refused(String),
}

pub struct Graph {
    entity: String,
    home: Home,
    commits: Rc<Vec<Commit>>,
    rows: Rc<Vec<lanes::Row>>,
    widest: usize,
    more: bool,
    known: bool,
    asking: bool,
    refused: Option<String>,
    /// The commit that is checked out, and the branch.
    head: Option<String>,
    current: Option<String>,
    chosen: Option<String>,
    files: Files,
    /// A commit further down that is looked for, and after how many pages one gives up.
    wanted: Option<(String, usize)>,
    place: Rc<RefCell<Option<Place>>>,
    reveal: Option<(u64, usize)>,
}

impl Graph {
    fn take(&mut self, commits: Vec<Commit>) {
        let mut lanes = Lanes::default();
        let rows = commits.iter().map(|it| {
            let is_head = self.head.as_ref() == Some(&it.id);
            lanes.add(&it.id, &it.parents, is_head)
        });
        self.rows = Rc::new(rows.collect());
        self.widest = lanes.widest;
        self.commits = Rc::new(commits);
    }

    fn chosen(&self) -> Option<&Commit> {
        let id = self.chosen.as_ref()?;
        self.commits.iter().find(|it| it.id == *id)
    }

    fn show(&mut self, row: usize) {
        let steps = self.reveal.map_or(0, |it| it.0) + 1;
        self.reveal = Some((steps, row));
    }
}

/// What the graphs of all workspaces show.
#[derive(Default)]
pub struct Graphs {
    all: Vec<Graph>,
    filters: HashMap<String, Filter>,
}

impl Graphs {
    pub fn restore(&mut self, ui: &Value) {
        let filters = ui["gitGraphFiltersByWorktree"].as_object();
        let filters = filters.into_iter().flatten();
        self.filters = filters
            .map(|it| (it.0.clone(), Filter::read(it.1)))
            .collect();
    }

    pub fn keep(&self, ui: &mut Value) {
        let filters = self.filters.iter().filter(|it| *it.1 != Filter::All);
        let filters: serde_json::Map<_, _> =
            filters.map(|it| (it.0.clone(), it.1.write())).collect();
        ui["gitGraphFiltersByWorktree"] = json!(filters);
    }

    fn filter(&self, workspace: &str) -> Filter {
        self.filters.get(workspace).cloned().unwrap_or_default()
    }
}

impl Desk {
    fn graph(&self, entity: &str) -> Option<&Graph> {
        self.graphs.all.iter().find(|it| it.entity == entity)
    }

    fn graph_mut(&mut self, entity: &str) -> Option<&mut Graph> {
        self.graphs.all.iter_mut().find(|it| it.entity == entity)
    }

    /// The one in front of the user.
    fn current_graph(&self) -> Option<&Graph> {
        let tab = self.current_tab().filter(|it| it.kind == KIND)?;
        self.graph(&tab.entity)
    }

    pub(super) fn open_current_graph(&mut self) {
        if let Some(home) = self.here().and_then(|it| self.repo_home(&it)) {
            self.open_graph(&home);
        }
    }

    pub(super) fn open_graph(&mut self, home: &Home) {
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        let entity = format!("{}::{KIND}", self.name_of(home));
        let room = self.rooms.get(&workspace);
        let known = room.and_then(|room| {
            let mut tabs = room.tabs.values();
            let tab = tabs.find(|it| it.kind == KIND && it.entity == entity)?;
            Some((room.group_of(&tab.id)?.to_owned(), tab.id.clone()))
        });
        if let Some((group, tab)) = known {
            return self.show_tab(&group, &tab);
        }
        let tab = new_id();
        self.wanted = Some(tab.clone());
        self.command(json!({
            "type": "openEditorTab", "workspace": workspace, "tabId": tab, "fileId": entity,
            "contentType": KIND, "groupId": self.current_group(&workspace),
            "dirtyTabIds": self.unsaved_tabs(&workspace),
        }));
    }

    /// Reads the commits of those that came into sight, and forgets the ones that are closed.
    pub(super) fn follow_graphs(&mut self) {
        let tabs = self.rooms.values().flat_map(|it| it.tabs.values());
        let open: Vec<String> = tabs
            .filter(|it| it.kind == KIND)
            .map(|it| it.entity.clone())
            .collect();
        self.graphs.all.retain(|it| open.contains(&it.entity));
        let workspace = self.workspace.clone().unwrap_or_default();
        let groups = self.rooms.get(&workspace).map(|it| it.groups.iter());
        let seen: Vec<String> = groups
            .into_iter()
            .flatten()
            .filter_map(|it| self.shown_tab(&workspace, &it.0))
            .filter(|it| it.kind == KIND)
            .map(|it| it.entity.clone())
            .collect();
        for entity in seen {
            if self.graph(&entity).is_some() {
                continue;
            }
            let name = entity.strip_suffix(&format!("::{KIND}"));
            let Some(home) = name.and_then(|it| self.home_named(it)) else {
                continue;
            };
            self.follow_repo(&home);
            self.graphs.all.push(Graph {
                entity: entity.clone(),
                home,
                commits: Rc::default(),
                rows: Rc::default(),
                widest: 1,
                more: false,
                known: false,
                asking: false,
                refused: None,
                head: None,
                current: None,
                chosen: None,
                files: Files::Waiting,
                wanted: None,
                place: Rc::default(),
                reveal: None,
            });
            self.read_graph(&entity, false);
        }
    }

    /// Something was committed, fetched or checked out in one of the workspaces of these projects.
    pub(super) fn graphs_again(&mut self, projects: &[String]) {
        let all = self.graphs.all.iter();
        let all = all.filter(|it| projects.contains(&it.home.project));
        let all: Vec<String> = all.map(|it| it.entity.clone()).collect();
        for entity in all {
            self.read_graph(&entity, false);
        }
    }

    /// Reads the latest commits, or those after what is known.
    fn read_graph(&mut self, entity: &str, further: bool) {
        let Some(graph) = self.graph(entity) else {
            return;
        };
        if further && (graph.asking || !graph.more) {
            return;
        }
        let known = graph.commits.len();
        // Whoever has gone far down gets as far again, a page after the other.
        let pages = if further {
            0
        } else {
            known.div_ceil(PAGE).max(1) - 1
        };
        let skip = if further { known } else { 0 };
        self.read_page(entity, skip, Vec::new(), pages);
    }

    fn read_page(&mut self, entity: &str, skip: usize, before: Vec<Commit>, pages: usize) {
        let Some(graph) = self.graph(entity) else {
            return;
        };
        let home = graph.home.clone();
        let filter = self.graphs.filter(&home.workspace);
        let request = json!({ "skip": skip, "limit": PAGE, "refs": filter.refs() });
        if let Some(graph) = self.graph_mut(entity) {
            graph.asking = true;
        }
        let own = entity.to_owned();
        let what = format!("graph {entity}");
        self.ask_anew(
            what,
            "git:history",
            home.of_git(request),
            move |desk, found| {
                desk.graph_read(&own, skip, before, pages, found);
            },
        );
    }

    fn graph_read(
        &mut self,
        entity: &str,
        skip: usize,
        mut commits: Vec<Commit>,
        pages: usize,
        found: Result<Value, String>,
    ) {
        let Some(graph) = self.graph_mut(entity) else {
            return;
        };
        graph.asking = false;
        let found = match found {
            Ok(found) => found,
            Err(error) => {
                (graph.known, graph.refused) = (true, Some(error));
                return;
            }
        };
        if skip > 0 && commits.is_empty() {
            commits = graph.commits.to_vec();
        }
        let items = found["items"].as_array().into_iter().flatten();
        for commit in items.filter_map(Commit::read) {
            // Newer ones may have moved the others down since.
            if !commits.iter().any(|it| it.id == commit.id) {
                commits.push(commit);
            }
        }
        let more = found["hasMore"] == true;
        if pages > 0 && more {
            let skip = skip + PAGE;
            return self.read_page(entity, skip, commits, pages - 1);
        }
        let text = |value: &Value| value.as_str().map(ToOwned::to_owned);
        graph.head = text(&found["currentRef"]["revision"]);
        graph.current = text(&found["currentRef"]["id"]);
        (graph.known, graph.refused, graph.more) = (true, None, more);
        graph.take(commits);
        // Whoever shows other branches now may have looked at one that is not on them.
        if graph.chosen().is_none() {
            let head = graph.head.clone();
            let head = head.filter(|it| graph.commits.iter().any(|commit| commit.id == *it));
            let first = head.or(graph.commits.first().map(|it| it.id.clone()));
            if let Some(first) = first {
                self.choose_commit(entity, &first);
            }
        }
        self.look_down(entity);
    }

    /// Goes on until the commit that is looked for is there.
    fn look_down(&mut self, entity: &str) {
        let Some(graph) = self.graph_mut(entity) else {
            return;
        };
        let Some((id, pages)) = graph.wanted.clone() else {
            return;
        };
        if let Some(row) = graph.commits.iter().position(|it| it.id == id) {
            graph.wanted = None;
            graph.show(row);
            return self.choose_commit(entity, &id);
        }
        if !graph.more || pages == 0 {
            graph.wanted = None;
            let said = self.say(
                "这个提交不在当前显示的分支里",
                "This commit is not on the branches that are shown",
            );
            return self.tell(said.into(), None);
        }
        graph.wanted = Some((id, pages - 1));
        self.read_graph(entity, true);
    }

    fn go_to_commit(&mut self, entity: &str, id: &str) {
        if let Some(graph) = self.graph_mut(entity) {
            graph.wanted = Some((id.to_owned(), PAGES));
        }
        self.look_down(entity);
    }

    fn choose_commit(&mut self, entity: &str, id: &str) {
        let Some(graph) = self.graph_mut(entity) else {
            return;
        };
        if graph.chosen.as_deref() == Some(id) && graph.files != Files::Waiting {
            return;
        }
        (graph.chosen, graph.files) = (Some(id.to_owned()), Files::Waiting);
        let request = graph.home.of_git(json!({ "commitId": id }));
        let (own, id) = (entity.to_owned(), id.to_owned());
        self.client
            .ask("git:commitCompare", vec![request], move |desk, found| {
                let graph = desk.graph_mut(&own);
                let Some(graph) = graph.filter(|it| it.chosen.as_ref() == Some(&id)) else {
                    return;
                };
                graph.files = match found {
                    Ok(found) => {
                        let entries = found["entries"].as_array().into_iter().flatten();
                        Files::Known(Rc::new(entries.filter_map(Change::read).collect()))
                    }
                    Err(error) => Files::Refused(error),
                };
            });
    }

    /// Arrows go through the commits of the graph in front, unless they are meant for something else.
    pub(super) fn take_graph_key(&self, chord: &Chord) -> bool {
        let by = match chord.key.as_str() {
            "ArrowDown" => 1,
            "ArrowUp" => -1,
            _ => return false,
        };
        let is_ours = chord.is_plain() && !self.side.has_keys && !self.is_covered();
        let takes = is_ours && self.current_graph().is_some() && self.keyboard_is_free();
        if takes {
            super::enter(move |desk| desk.step_graph(by));
        }
        takes
    }

    fn step_graph(&mut self, by: isize) {
        let Some(graph) = self.current_graph() else {
            return;
        };
        let (entity, count) = (graph.entity.clone(), graph.commits.len() as isize);
        let at = graph.chosen.as_ref();
        let at = at.and_then(|id| graph.commits.iter().position(|it| it.id == *id));
        let next = at.map_or(0, |it| it as isize + by);
        if (0..count).contains(&next) {
            let id = graph.commits[next as usize].id.clone();
            if let Some(graph) = self.graph_mut(&entity) {
                graph.show(next as usize);
            }
            self.choose_commit(&entity, &id);
        }
    }

    fn filter_graph(&mut self, entity: &str, filter: Filter) {
        let Some(graph) = self.graph_mut(entity) else {
            return;
        };
        let workspace = graph.home.workspace.clone();
        (graph.commits, graph.rows) = (Rc::default(), Rc::default());
        (graph.known, graph.more) = (false, false);
        (graph.place, graph.reveal) = (Rc::default(), None);
        self.graphs.filters.insert(workspace, filter);
        self.remember();
        self.read_graph(entity, false);
    }

    /// Also shows the commits of one more branch or tag, or no longer those of one.
    fn turn_ref(&mut self, entity: &str, name: &Ref) {
        let Some(workspace) = self.graph(entity).map(|it| it.home.workspace.clone()) else {
            return;
        };
        let mut names = match self.graphs.filter(&workspace) {
            Filter::Some(names) => names,
            _ => Vec::new(),
        };
        if names.contains(&name.id) {
            names.retain(|it| *it != name.id);
        } else {
            names.push(name.id.clone());
        }
        let filter = if names.is_empty() {
            Filter::All
        } else {
            Filter::Some(names)
        };
        self.filter_graph(entity, filter);
    }

    fn look_at_file(&mut self, home: &Home, id: &str, path: &str, stays: bool) {
        let source = Source::Commit {
            id: id.to_owned(),
            path: Some(path.to_owned()),
        };
        self.open_comparison(home, &source, stays);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_what_is_shown() {
        let ui = json!({ "gitGraphFiltersByWorktree": {
            "a": "head", "b": ["refs/heads/x"], "c": "all",
        } });
        let mut graphs = Graphs::default();
        graphs.restore(&ui);
        assert_eq!(graphs.filter("a").refs(), json!(["HEAD"]));
        assert_eq!(
            graphs.filter("b"),
            Filter::Some(vec!["refs/heads/x".into()])
        );
        assert_eq!(graphs.filter("other"), Filter::All);
        let mut kept = json!({});
        graphs.keep(&mut kept);
        // Everything is what is shown anyway.
        let kept = &kept["gitGraphFiltersByWorktree"];
        assert_eq!(*kept, json!({ "a": "head", "b": ["refs/heads/x"] }));
    }
}
