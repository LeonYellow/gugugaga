//! What changed: in one file, in all that is not committed yet, on a branch, or in a commit.

mod files;
mod hits;
mod lines;
pub(super) mod notes;
mod page;
mod single;

use gugugaga_kit::list::{Landing, Place};
use gugugaga_kit::thumb::Thumb;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;

use super::editor::plain_lines;
use super::home::{split, Home};
use super::model::Tab;
use super::parts::*;
use super::seeking::Seek;
use super::side::Sign;
use super::side::{Area, Change};
use super::{Desk, Mode};
use crate::backend::new_id;
pub use hits::Hit;
use lines::{Difference, Opened, MORE};
pub use notes::Note;
pub use page::counts;
pub use single::solid;
use single::Single;

/// With more files than this, or longer ones, only what the user unfolds is read.
const MANY: usize = 60;
const LONG: u64 = 800;

/// What is compared with what.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// Everything that is not committed, or only what is staged or not. Of a single file it is the text
    /// on the disk, unless what is staged is asked for.
    Open {
        area: Option<Area>,
        path: Option<String>,
    },
    /// What a branch has that another one does not.
    Branch {
        base: String,
        path: Option<String>,
    },
    Commit {
        id: String,
        path: Option<String>,
    },
    /// What a pull request changes that is open on the page of tasks.
    Pull {
        item: String,
    },
}

const PULL: &str = "pull-request::";
const ALL: &str = "::all-diffs::";
const ONE: &str = "::diff::";

impl Source {
    /// Reads what a tab is called, which has the same form as in the web interface.
    pub fn read(entity: &str) -> Option<Self> {
        let area = |it: &str| match it {
            "staged" => Some(Area::Staged),
            "unstaged" | "uncommitted-only" => Some(Area::Unstaged),
            "untracked" => Some(Area::Untracked),
            _ => None,
        };
        if let Some(item) = entity.strip_prefix(PULL) {
            return Some(Self::Pull {
                item: item.to_owned(),
            });
        }
        if let Some((_, rest)) = entity.split_once(ALL) {
            let parts: Vec<&str> = rest.split("::").collect();
            return Some(match parts.as_slice() {
                ["branch", base, ..] => Self::Branch {
                    base: (*base).to_owned(),
                    path: None,
                },
                ["commit", id, ..] => Self::Commit {
                    id: (*id).to_owned(),
                    path: None,
                },
                ["uncommitted", which] => Self::Open {
                    area: area(which),
                    path: None,
                },
                _ => Self::Open {
                    area: None,
                    path: None,
                },
            });
        }
        let (_, rest) = entity.split_once(ONE)?;
        let parts: Vec<&str> = rest.splitn(4, "::").collect();
        Some(match parts.as_slice() {
            ["branch", base, _, path] => Self::Branch {
                base: (*base).to_owned(),
                path: Some((*path).to_owned()),
            },
            ["commit", id, path @ ..] if !path.is_empty() => Self::Commit {
                id: (*id).to_owned(),
                path: Some(path.join("::")),
            },
            [which, path @ ..] if !path.is_empty() => Self::Open {
                area: area(which),
                path: Some(path.join("::")),
            },
            _ => return None,
        })
    }

    /// What its tab in a workspace is called.
    pub fn write(&self, workspace: &str) -> String {
        let which = |area: &Option<Area>| match area {
            Some(Area::Staged) => "staged",
            Some(Area::Untracked) => "untracked",
            _ => "unstaged",
        };
        match self {
            Self::Open {
                area: None,
                path: Some(path),
            } => format!("{workspace}{ONE}head::{path}"),
            Self::Open {
                area,
                path: Some(path),
            } => format!("{workspace}{ONE}{}::{path}", which(area)),
            Self::Open { area: None, .. } => format!("{workspace}{ALL}uncommitted"),
            Self::Open { area, .. } => format!("{workspace}{ALL}uncommitted::{}", which(area)),
            Self::Branch {
                base,
                path: Some(path),
            } => format!("{workspace}{ONE}branch::{base}::desk::{path}"),
            Self::Branch { base, .. } => format!("{workspace}{ALL}branch::{base}::desk"),
            Self::Commit {
                id,
                path: Some(path),
            } => format!("{workspace}{ONE}commit::{id}::{path}"),
            Self::Commit { id, .. } => format!("{workspace}{ALL}commit::{id}"),
            Self::Pull { item } => format!("{PULL}{item}"),
        }
    }

    pub fn path(&self) -> Option<&str> {
        match self {
            Self::Open { path, .. } | Self::Branch { path, .. } | Self::Commit { path, .. } => {
                path.as_deref()
            }
            Self::Pull { .. } => None,
        }
    }
}

/// What there is to see of a file.
enum Body {
    Waiting,
    Text(Rc<Difference>),
    Pictures(Option<Rc<Thumb>>, Option<Rc<Thumb>>),
    /// Neither text nor a picture, or too large.
    Other(&'static str),
    Refused(String),
}

struct File {
    change: Change,
    folded: bool,
    body: Body,
    asked: bool,
    /// It has changed since it was read.
    old: bool,
    opened: Opened,
    /// The round of the open file that was compared, if it was one.
    round: Option<u64>,
}

/// The two states of the repository that are compared, for those that do not change any more.
#[derive(Clone, Debug, Default)]
struct Ends {
    before: String,
    after: String,
}

/// What is told of a commit.
#[derive(Clone, Debug, Default)]
struct About {
    subject: String,
    message: String,
    author: String,
    at: u64,
}

pub struct Comparison {
    /// What its tab is called.
    pub entity: String,
    pub home: Home,
    pub source: Source,
    files: Vec<File>,
    known: bool,
    refused: Option<String>,
    ends: Ends,
    about: Option<About>,
    /// The changes the files were taken from.
    from: Option<Rc<Vec<Change>>>,
    place: Rc<RefCell<Option<Place>>>,
    /// The row to bring into sight, by its key: others can come before it until then.
    reveal: Option<(u64, String)>,
    landing: Landing,
    /// The change the user stepped to last.
    at: usize,
    rows: RefCell<Option<Rc<Vec<page::Row>>>>,
    writing: Option<notes::Writing>,
    single: Single,
    pub(super) seek: Option<Seek>,
    shelf: files::Shelf,
    /// The file on top of what is in sight.
    top: Option<usize>,
}

/// So many files are named before their changes are thrown away.
const NAMED: usize = 10;

/// Nobody reads these line by line.
fn is_made(path: &str) -> bool {
    let name = split(path).1;
    let names = [
        "package-lock.json",
        "pnpm-lock.yaml",
        "yarn.lock",
        "Cargo.lock",
        "go.sum",
        "poetry.lock",
        "bun.lock",
        "composer.lock",
        "Gemfile.lock",
    ];
    names.contains(&name) || name.ends_with(".min.js") || name.ends_with(".map")
}

impl File {
    fn new(change: Change, folded: bool) -> Self {
        Self {
            change,
            folded,
            body: Body::Waiting,
            asked: false,
            old: false,
            opened: Opened::new(),
            round: None,
        }
    }
}

/// The change a comparison of a single file is about. One that is gone meanwhile leaves the text.
fn change_of(changes: &[Change], path: &str, area: Option<Area>) -> Change {
    let is_staged = |it: &&Change| (it.area == Area::Staged) == (area == Some(Area::Staged));
    let own = || changes.iter().filter(|it| it.path == path);
    let found = own().find(is_staged).or(own().next()).cloned();
    found.unwrap_or_else(|| Change {
        path: path.to_owned(),
        old: None,
        area: area.unwrap_or(Area::Unstaged),
        sign: Sign::Modified,
        added: None,
        removed: None,
        conflict: None,
        is_repo: false,
    })
}

impl Comparison {
    fn new(entity: String, home: Home, source: Source) -> Self {
        Self {
            entity,
            home,
            source,
            files: Vec::new(),
            known: false,
            refused: None,
            ends: Ends::default(),
            about: None,
            from: None,
            place: Rc::default(),
            reveal: None,
            landing: Landing::default(),
            at: 0,
            rows: RefCell::default(),
            writing: None,
            single: Single::default(),
            seek: None,
            shelf: files::Shelf::default(),
            top: None,
        }
    }

    fn change(&self) {
        self.rows.take();
    }

    /// Brings a row into sight, or all the way to the top.
    fn show(&mut self, row: &page::Row, landing: Landing) {
        let steps = self.reveal.as_ref().map_or(0, |it| it.0) + 1;
        (self.reveal, self.landing) = (Some((steps, row.key.clone())), landing);
    }

    /// Takes over which files there are, and keeps what is known of those that stay.
    fn take(&mut self, changes: Vec<Change>) {
        let is_one = self.source.path().is_some();
        let many = changes.len() > MANY;
        let mut before = std::mem::take(&mut self.files);
        self.files = changes
            .into_iter()
            .map(|change| {
                let same =
                    |it: &File| it.change.path == change.path && it.change.area == change.area;
                match before.iter().position(same) {
                    Some(at) => {
                        let mut file = before.swap_remove(at);
                        file.old |= file.change != change;
                        file.change = change;
                        file
                    }
                    None => {
                        let lines = change.added.unwrap_or(0) + change.removed.unwrap_or(0);
                        let folded = !is_one && (many || lines > LONG || is_made(&change.path));
                        File::new(change, folded)
                    }
                }
            })
            .collect();
        self.known = true;
        self.change();
    }

    fn file(&mut self, path: &str, area: Area) -> Option<&mut File> {
        let mut files = self.files.iter_mut();
        files.find(|it| it.change.path == path && it.change.area == area)
    }
}

impl Desk {
    // ---- which one ----

    pub(super) fn comparison(&self, entity: &str) -> Option<&Comparison> {
        self.comparisons.iter().find(|it| it.entity == entity)
    }

    pub(super) fn comparison_mut(&mut self, entity: &str) -> Option<&mut Comparison> {
        self.comparisons.iter_mut().find(|it| it.entity == entity)
    }

    /// The one in front of the user.
    pub(super) fn current_comparison(&self) -> Option<&Comparison> {
        if self.mode != Mode::Workspace {
            return None;
        }
        let tab = self.current_tab().filter(|it| it.kind == "diff")?;
        self.comparison(&tab.entity)
    }

    pub(super) fn comparison_title(&self, tab: &Tab) -> String {
        let Some(source) = Source::read(&tab.entity) else {
            return self.say("改动", "Changes").into();
        };
        if let Some(path) = source.path() {
            return split(path).1.to_owned();
        }
        match source {
            Source::Open {
                area: Some(Area::Staged),
                ..
            } => self.say("已暂存的改动", "Staged Changes").into(),
            Source::Open { .. } => self.say("所有改动", "All Changes").into(),
            Source::Branch { base, .. } if self.chinese => format!("相对 {base} 的改动"),
            Source::Branch { base, .. } => format!("Changes from {base}"),
            Source::Commit { id, .. } => id.chars().take(7).collect(),
            Source::Pull { item } => item,
        }
    }

    // ---- opening ----

    /// Shows a comparison in a tab. Unless the user stays with it, the next one takes its place.
    pub(super) fn open_comparison(&mut self, home: &Home, source: &Source, stays: bool) {
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        let entity = source.write(&self.name_of(home));
        let room = self.rooms.get(&workspace);
        let known = room.and_then(|room| {
            let mut tabs = room.tabs.values();
            let tab = tabs.find(|it| it.kind == "diff" && it.entity == entity)?;
            Some((
                room.group_of(&tab.id)?.to_owned(),
                tab.id.clone(),
                tab.preview,
            ))
        });
        let keys = self.side.has_keys;
        if let Some((group, tab, is_preview)) = known {
            if stays && is_preview {
                self.command(json!({
                    "type": "promotePreviewTab", "workspace": workspace, "tabId": tab,
                }));
            }
            self.show_tab(&group, &tab);
            self.side.has_keys = keys && !stays;
            return;
        }
        let previews = self.settings["editorPreviewTabsEnabled"] != false;
        let tab = new_id();
        let command = json!({
            "type": "openEditorTab", "workspace": workspace, "tabId": tab, "fileId": entity,
            "contentType": "diff", "groupId": self.current_group(&workspace),
            "preview": previews && !stays, "dirtyTabIds": self.unsaved_tabs(&workspace),
        });
        self.wanted = Some(tab);
        self.wanted_quietly = !stays;
        self.command(command);
    }

    /// Reads what came into sight, and lets go of the rest.
    pub(super) fn follow_comparisons(&mut self) {
        let workspace = self.workspace.clone().unwrap_or_default();
        let groups = self.rooms.get(&workspace).map(|it| it.groups.iter());
        let tabs = groups
            .into_iter()
            .flatten()
            .filter_map(|it| self.shown_tab(&workspace, &it.0));
        let mut seen: Vec<String> = tabs
            .filter(|it| it.kind == "diff")
            .map(|it| it.entity.clone())
            .collect();
        let mut open: Vec<String> = self
            .rooms
            .values()
            .flat_map(|it| it.tabs.values())
            .filter(|it| it.kind == "diff")
            .map(|it| it.entity.clone())
            .collect();
        // Files can show what changed in them between their own lines.
        for document in self.documents.iter().filter(|it| it.contrast) {
            if let Some(name) = self.contrast_name(document) {
                let holder = self.holder_of(&document.path);
                if holder.is_some_and(|it| it.kind == "editor") {
                    seen.push(name.clone());
                }
                open.push(name);
            }
        }
        self.comparisons.retain(|it| open.contains(&it.entity));
        for comparison in &mut self.comparisons {
            if seen.contains(&comparison.entity) {
                continue;
            }
            comparison.single.rest();
            if comparison.writing.is_none() && comparison.source.path().is_none() {
                // It can be a lot, and is read again when somebody comes back.
                for file in &mut comparison.files {
                    (file.body, file.asked) = (Body::Waiting, false);
                }
                comparison.rows.take();
            }
        }
        for entity in seen {
            if self.comparison(&entity).is_none() {
                self.begin_comparison(&entity);
            }
            self.follow_comparison(&entity);
            self.follow_single(&entity);
        }
    }

    fn begin_comparison(&mut self, entity: &str) {
        let source = Source::read(entity);
        let name = entity.split_once(ALL).or(entity.split_once(ONE));
        let home = name.and_then(|it| self.home_named(it.0));
        let (Some(source), Some(home)) = (source, home) else {
            return;
        };
        let comparison = Comparison::new(entity.to_owned(), home.clone(), source);
        self.comparisons.push(comparison);
        self.follow_repo(&home);
        self.read_comparison(entity);
    }

    /// Finds out which files there are, where git has to be asked for that.
    fn read_comparison(&mut self, entity: &str) {
        let Some(comparison) = self.comparison(entity) else {
            return;
        };
        let home = comparison.home.clone();
        let (channel, request) = match &comparison.source {
            // These are known from what git says of the repository anyway, and those from GitHub.
            Source::Open { .. } | Source::Pull { .. } => return,
            Source::Branch { base, .. } => ("git:branchCompare", json!({ "baseRef": base })),
            Source::Commit { id, .. } => {
                self.read_about(entity, id);
                ("git:commitCompare", json!({ "commitId": id }))
            }
        };
        let own = entity.to_owned();
        self.client
            .ask(channel, vec![home.of_git(request)], move |desk, found| {
                desk.comparison_read(&own, found);
            });
    }

    fn read_about(&self, entity: &str, id: &str) {
        let Some(comparison) = self.comparison(entity) else {
            return;
        };
        let request = json!({ "refs": [id], "limit": 1 });
        let (own, request) = (entity.to_owned(), comparison.home.of_git(request));
        self.client
            .ask("git:history", vec![request], move |desk, found| {
                let found = found.unwrap_or_default();
                let item = &found["items"][0];
                let text = |name: &str| item[name].as_str().unwrap_or_default().to_owned();
                if let Some(comparison) = desk.comparison_mut(&own) {
                    let message = text("message");
                    let subject = text("subject");
                    let rest = message.strip_prefix(&subject).unwrap_or_default();
                    comparison.about = Some(About {
                        message: rest.trim().to_owned(),
                        subject,
                        author: text("author"),
                        at: item["timestamp"].as_u64().unwrap_or(0),
                    });
                }
            });
    }

    fn comparison_read(&mut self, entity: &str, found: Result<Value, String>) {
        let nothing = self.say("找不到要比较的提交", "What to compare with was not found");
        let Some(comparison) = self.comparison_mut(entity) else {
            return;
        };
        let found = match found {
            Ok(found) => found,
            Err(error) => {
                comparison.refused = Some(error);
                return;
            }
        };
        let summary = &found["summary"];
        if summary["status"] != "ready" {
            (comparison.known, comparison.refused) = (true, Some(nothing.into()));
            return;
        }
        let text = |name: &str| summary[name].as_str().unwrap_or_default().to_owned();
        comparison.ends = match comparison.source {
            Source::Commit { .. } => Ends {
                before: text("parentOid"),
                after: text("commitOid"),
            },
            _ => Ends {
                before: text("mergeBase"),
                after: text("headOid"),
            },
        };
        comparison.refused = None;
        let entries = found["entries"].as_array().into_iter().flatten();
        let mut changes: Vec<Change> = entries.filter_map(Change::read).collect();
        let wanted = comparison.source.path().map(ToOwned::to_owned);
        changes.retain(|it| wanted.as_ref().is_none_or(|wanted| it.path == *wanted));
        // Another head means other contents.
        for file in &mut comparison.files {
            file.old = true;
        }
        comparison.take(changes);
    }

    /// Follows what git says, for everything that is not committed yet.
    fn follow_comparison(&mut self, entity: &str) {
        let Some(comparison) = self.comparison(entity) else {
            return;
        };
        let Source::Open { area, path } = comparison.source.clone() else {
            return self.read_files_again(entity);
        };
        let Some(repo) = self.repo(&comparison.home).filter(|it| it.known) else {
            return;
        };
        let changes = Rc::clone(&repo.changes);
        if comparison
            .from
            .as_ref()
            .is_some_and(|it| Rc::ptr_eq(it, &changes))
        {
            return self.read_files_again(entity);
        }
        let fits = |it: &&Change| match area {
            None => true,
            Some(Area::Unstaged | Area::Untracked) => it.area != Area::Staged,
            Some(Area::Staged) => it.area == Area::Staged,
        };
        let mut own: Vec<Change> = match &path {
            // A file that was staged meanwhile is still the one the user looks at.
            Some(path) => vec![change_of(&changes, path, area)],
            None => changes.iter().filter(fits).cloned().collect(),
        };
        let rank = |it: &Change| match (it.conflict.is_some(), it.area) {
            (true, _) => 0,
            (_, Area::Staged) => 1,
            _ => 2,
        };
        own.sort_by_key(rank);
        if let Some(comparison) = self.comparison_mut(entity) {
            comparison.from = Some(changes);
            comparison.take(own);
        }
        self.read_files_again(entity);
    }

    /// Reads those again that have changed since they were read.
    fn read_files_again(&mut self, entity: &str) {
        let Some(comparison) = self.comparison(entity) else {
            return;
        };
        let old = comparison.files.iter();
        let old = old.filter(|it| it.old && !it.asked && !matches!(it.body, Body::Waiting));
        let old: Vec<(String, Area)> = old
            .map(|it| (it.change.path.clone(), it.change.area))
            .collect();
        for (path, area) in old {
            self.read_difference(entity, &path, area);
        }
    }

    /// The language of these files may be known only now, or be another one.
    pub(super) fn color_differences_again(&mut self, id: Option<&str>) {
        for comparison in &mut self.comparisons {
            for file in &mut comparison.files {
                let own = super::editor::language(&file.change.path, "");
                file.old |= id.is_none_or(|it| it == own);
            }
        }
    }

    /// Files were written to, which git's list does not always tell.
    pub(super) fn files_touched(&mut self, home: &Home, events: &[Value]) {
        let everything = events.iter().any(|it| it["kind"] == "overflow");
        let paths = events.iter().filter_map(|it| it["absolutePath"].as_str());
        let paths: Vec<&str> = paths.filter_map(|it| home.inside(it)).collect();
        for comparison in &mut self.comparisons {
            let is_open = matches!(comparison.source, Source::Open { .. });
            if is_open && comparison.home.folder == home.folder {
                for file in &mut comparison.files {
                    let touched = everything || paths.contains(&file.change.path.as_str());
                    file.old |= touched && file.change.area != Area::Staged;
                }
            }
        }
    }

    /// A branch has moved, and so has what it is compared with.
    pub(super) fn compare_again(&mut self, home: &Home) {
        let of_it = self.comparisons.iter();
        let of_it = of_it.filter(|it| it.home.folder == home.folder);
        let branches = of_it.filter(|it| matches!(it.source, Source::Branch { .. }));
        let branches: Vec<String> = branches.map(|it| it.entity.clone()).collect();
        for entity in branches {
            self.read_comparison(&entity);
        }
    }

    // ---- one file of it ----

    /// Asks for both sides of a file, and finds out where they differ.
    fn read_difference(&mut self, entity: &str, path: &str, area: Area) {
        let Some(comparison) = self.comparison_mut(entity) else {
            return;
        };
        let (home, ends) = (comparison.home.clone(), comparison.ends.clone());
        let source = comparison.source.clone();
        let Some(file) = comparison.file(path, area).filter(|it| !it.asked) else {
            return;
        };
        (file.asked, file.old) = (true, false);
        let old = file.change.old.clone();
        let (channel, request) = match source {
            Source::Open {
                area: wanted,
                path: one,
            } => {
                // Of a single file the text is the one on the disk, even when all of it is staged.
                let is_disk = one.is_some() && wanted != Some(Area::Staged);
                let is_staged = area == Area::Staged;
                let is_whole = is_disk && (is_staged || wanted.is_none());
                (
                    "git:diff",
                    json!({
                        "filePath": path, "oldPath": old, "staged": is_staged && !is_disk,
                        // Both sides of a conflict are best seen against what one had.
                        "compareAgainstHead": is_whole || file.change.conflict.is_some(),
                    }),
                )
            }
            Source::Branch { .. } => (
                "git:branchDiff",
                json!({
                    "filePath": path, "oldPath": old,
                    "compare": { "mergeBase": ends.before, "headOid": ends.after },
                }),
            ),
            Source::Commit { .. } => (
                "git:commitDiff",
                json!({
                    "filePath": path, "oldPath": old, "commitOid": ends.after,
                    "parentOid": Some(ends.before).filter(|it| !it.is_empty()),
                }),
            ),
            Source::Pull { .. } => return,
        };
        let (entity, path) = (entity.to_owned(), path.to_owned());
        self.client
            .ask(channel, vec![home.of_git(request)], move |desk, found| {
                desk.difference_read(&entity, &path, area, found);
            });
    }

    fn difference_read(
        &mut self,
        entity: &str,
        path: &str,
        area: Area,
        found: Result<Value, String>,
    ) {
        let found = match found {
            Ok(found) => found,
            Err(error) => {
                let body = Body::Refused(error);
                return self.show_difference(entity, path, area, (body, None));
            }
        };
        let text = |name: &str| found[name].as_str().unwrap_or_default().to_owned();
        let (before, after) = (text("originalContent"), text("modifiedContent"));
        if found["isImage"] == true && found["tooLarge"] != true {
            use base64::{engine::general_purpose::STANDARD, Engine};
            let picture = |side: &str| {
                let bytes = STANDARD.decode(side).ok()?;
                Thumb::read(&bytes, 420.0)
            };
            let body = Body::Pictures(picture(&before), picture(&after));
            return self.show_difference(entity, path, area, (body, None));
        }
        if found["kind"] != "text" {
            let said = if found["tooLarge"] == true {
                self.say("文件太大，不能比较", "Too large to be compared")
            } else {
                self.say("不是文本文件", "Not a text file")
            };
            return self.show_difference(entity, path, area, (Body::Other(said), None));
        }
        let ((before, _), (mut after, _)) = (plain_lines(before), plain_lines(after));
        // What is written in the file counts, saved or not.
        let edited = self.comparison(entity).and_then(|it| self.edited(it));
        let edited = edited.and_then(|it| Some((it.round, it.text()?)));
        let round = edited.map(|(round, text)| {
            after = text;
            round
        });
        let language = super::editor::language(path, &after);
        let is_loose = false;
        let (entity, path) = (entity.to_owned(), path.to_owned());
        self.aside(
            move |_| Difference::found(before.into(), after, &language, is_loose),
            move |desk, made| {
                let body = Body::Text(Rc::new(made));
                desk.show_difference(&entity, &path, area, (body, round));
            },
        );
    }

    fn show_difference(
        &mut self,
        entity: &str,
        path: &str,
        area: Area,
        (body, round): (Body, Option<u64>),
    ) {
        let Some(comparison) = self.comparison_mut(entity) else {
            return;
        };
        if let Some(file) = comparison.file(path, area) {
            file.asked = false;
            file.round = round;
            if let (Body::Text(old), Body::Text(new)) = (&file.body, &body) {
                if !old.is_like(new) {
                    // The gaps are elsewhere now.
                    file.opened = new.still_opened(old, &file.opened);
                }
            }
            file.body = body;
        }
        comparison.change();
        if comparison.seek.is_some() {
            self.look_for_in(&super::seeking::Where::Comparison(entity.to_owned()));
        }
    }

    // ---- what the user does ----

    fn fold_difference(&mut self, entity: &str, at: usize) {
        if let Some(comparison) = self.comparison_mut(entity) {
            if let Some(file) = comparison.files.get_mut(at) {
                file.folded = !file.folded;
            }
            comparison.change();
        }
    }

    fn fold_all_differences(&mut self, entity: &str, folded: bool) {
        if let Some(comparison) = self.comparison_mut(entity) {
            for file in &mut comparison.files {
                file.folded = folded;
            }
            comparison.change();
        }
    }

    /// Shows more of what is left out between two changes.
    fn open_gap(&mut self, entity: &str, at: usize, part: usize, how: Gap) {
        if let Some(comparison) = self.comparison_mut(entity) {
            if let Some(file) = comparison.files.get_mut(at) {
                let opened = file.opened.entry(part).or_default();
                match how {
                    Gap::Down => opened.0 += MORE,
                    Gap::Up => opened.1 += MORE,
                    Gap::All => opened.0 += usize::MAX / 4,
                }
            }
            comparison.change();
        }
    }

    pub(super) fn toggle_sides(&mut self) {
        let view = if self.shows_sides() {
            "inline"
        } else {
            "side-by-side"
        };
        self.change_settings(json!({ "diffDefaultView": view }));
    }

    /// The sides are shown another way now.
    pub(super) fn arrange_comparisons(&self) {
        for comparison in &self.comparisons {
            comparison.change();
        }
    }

    /// Goes to the next place where something changed.
    pub(super) fn step_difference(&mut self, by: isize) {
        let file = self.current_file().unwrap_or_default();
        let comparison = self
            .current_comparison()
            .or_else(|| self.contrast_of(&file));
        let entity = comparison.map(|it| it.entity.clone()).unwrap_or_default();
        if self.step_single(&entity, by) {
            return;
        }
        let rows = self.difference_rows(&entity);
        let Some(comparison) = self.comparison_mut(&entity) else {
            return;
        };
        let places: Vec<usize> = (0..rows.len()).filter(|it| rows[*it].is_change).collect();
        if places.is_empty() {
            return;
        }
        let before = comparison.reveal.as_ref().map(|it| &it.1);
        let count = places.len() as isize;
        let now = before.and_then(|key| places.iter().position(|it| rows[*it].key == *key));
        let next = match now {
            Some(at) => (at as isize + by).rem_euclid(count) as usize,
            None if by > 0 => 0,
            None => places.len() - 1,
        };
        comparison.at = next;
        let row = &rows[places[next]];
        comparison.show(row, Landing::Near);
        comparison.top = Some(row.file());
    }

    /// Shows what changed in one file.
    pub(super) fn show_changes_of(&mut self, path: &str) {
        let Some(home) = self.here().and_then(|it| self.repo_home(&it)) else {
            return;
        };
        let Some(path) = home.inside(path).map(ToOwned::to_owned) else {
            return;
        };
        let changes = self.repo(&home).map(|it| Rc::clone(&it.changes));
        let changes = changes.unwrap_or_default();
        let mut own = changes.iter().filter(|it| it.path == path);
        // What is staged only counts when nothing else changed since.
        let area = own
            .clone()
            .find(|it| it.area != Area::Staged)
            .or(own.next());
        let area = area.map_or(Area::Unstaged, |it| it.area);
        let source = Source::Open {
            area: Some(area),
            path: Some(path),
        };
        self.open_comparison(&home, &source, true);
    }

    /// Throws away what was changed in some files, after asking.
    pub(super) fn discard_changes(&mut self, home: &Home, changes: Vec<Change>) {
        let [first, ..] = changes.as_slice() else {
            return;
        };
        let name = split(&first.path).1;
        let title = match (changes.len(), self.chinese) {
            (1, true) => format!("丢弃“{name}”的改动？"),
            (1, false) => format!("Discard the changes to “{name}”?"),
            (count, true) => format!("丢弃这 {count} 个文件的改动？"),
            (count, false) => format!("Discard the changes to these {count} files?"),
        };
        let own = home.clone();
        let is_new = changes.iter().any(|it| it.area == Area::Untracked);
        // What is staged of a file cannot go without what was changed in it since.
        let has_more = |it: &&Change| {
            let known = self.repo(home).map(|it| Rc::clone(&it.changes));
            let known = known.unwrap_or_default();
            let mut known = known.iter().filter(|other| other.path == it.path);
            it.area == Area::Staged && known.any(|other| !changes.contains(other))
        };
        let more_in: Vec<&Change> = changes.iter().filter(has_more).collect();
        let more_in = more_in
            .first()
            .map(|it| (split(&it.path).1.to_owned(), more_in.len()));
        let mut names: Vec<String> = changes.iter().map(|it| it.path.clone()).collect();
        let more = names.len().saturating_sub(NAMED);
        if more > 1 {
            names.truncate(NAMED);
            names.push(format!("… +{more}"));
        }
        let names = (names.len() > 1).then(|| names.join("\n"));
        let mut dialog = Dialog::new(&title, self.say("丢弃", "Discard"), move |desk, _| {
            desk.close_dialog();
            let staged = changes.iter().filter(|it| it.area == Area::Staged);
            let request = json!({
                "filePaths": both_names(changes.iter()), "stagedPaths": both_names(staged),
            });
            desk.ask_git(&own, "git:bulkDiscard", request);
        });
        dialog.detail = if is_new {
            self.say(
                "改动会丢掉，新建的文件会被删除，都找不回来。",
                "The changes are lost for good, and new files are deleted.",
            )
        } else {
            self.say("丢掉以后找不回来。", "They are lost for good.")
        }
        .into();
        if let Some((name, count)) = more_in {
            let more = match (count, self.chinese) {
                (1, true) => format!("“{name}”暂存之后又改过，那些改动也会一起丢掉。"),
                (1, false) => {
                    format!("“{name}” was changed again after it was staged, which is lost too.")
                }
                (_, true) => format!("其中 {count} 个文件暂存之后又改过，那些改动也会一起丢掉。"),
                (_, false) => format!(
                    "{count} of them were changed again after they were staged, which is lost too."
                ),
            };
            dialog.detail = format!("{}\n{more}", dialog.detail);
        }
        dialog.script = names;
        dialog.destructive = true;
        self.open_dialog(dialog);
    }

    /// Lets git change something, and looks at what came of it.
    pub(super) fn ask_git(&mut self, home: &Home, channel: &str, request: Value) {
        let own = home.clone();
        self.client
            .ask(channel, vec![home.of_git(request)], move |desk, done| {
                if let Err(error) = done {
                    desk.complain(error);
                }
                desk.look_at_repo_now(&own);
            });
    }

    pub(super) fn stage(&mut self, home: &Home, changes: &[Change], on: bool) {
        if on && changes.iter().any(|it| it.conflict.is_some()) {
            return self.stage_settled(home, changes.to_vec());
        }
        let channel = if on {
            "git:bulkStage"
        } else {
            "git:bulkUnstage"
        };
        let mut paths: Vec<&str> = Vec::new();
        for change in changes {
            paths.push(&change.path);
            // A name that is gone belongs to the new one.
            paths.extend(change.old.as_deref().filter(|_| !on));
        }
        self.ask_git(home, channel, json!({ "filePaths": paths }));
    }

    /// To stage a file settles its conflict with what is on the disk. That has to be what the user sees
    /// in the editor.
    fn stage_settled(&mut self, home: &Home, changes: Vec<Change>) {
        let clashing = changes.iter().filter(|it| it.conflict.is_some());
        let clashing = clashing.map(|it| home.path(&it.path));
        let is_unsaved = |it: &String| self.document(it).is_some_and(|it| it.unsaved);
        let unsaved: Vec<String> = clashing.filter(is_unsaved).collect();
        let home = home.clone();
        self.save_documents(unsaved, move |desk, saved| {
            if !saved {
                let said = desk.say(
                    "有文件没能保存，所以没有标为已解决",
                    "Nothing was marked as resolved, as a file could not be saved",
                );
                return desk.complain(said);
            }
            desk.stage_without_signs(&home, changes);
        });
    }

    /// Asks first when there are still signs of a conflict in one of them.
    fn stage_without_signs(&mut self, home: &Home, changes: Vec<Change>) {
        let paths = json!(both_names(changes.iter()));
        let request = json!({ "filePaths": paths, "refuseSigns": true });
        let own = home.clone();
        self.client.ask(
            "git:bulkStage",
            vec![home.of_git(request)],
            move |desk, done| {
                let done = match done {
                    Ok(done) => done,
                    Err(error) => {
                        desk.complain(error);
                        Value::Null
                    }
                };
                let left = done["signs"].as_array().into_iter().flatten();
                let left: Vec<&str> = left.filter_map(Value::as_str).collect();
                if left.is_empty() {
                    return desk.look_at_repo_now(&own);
                }
                let title = match (left.len(), desk.chinese) {
                    (1, true) => format!("“{}”里还有冲突标记", split(left[0]).1),
                    (1, false) => format!("There are still conflicts in “{}”", split(left[0]).1),
                    (count, true) => format!("{count} 个文件里还有冲突标记"),
                    (count, false) => format!("There are still conflicts in {count} files"),
                };
                let action = desk.say("仍然标为已解决", "Mark as Resolved Anyway");
                let names = (left.len() > 1).then(|| left.join("\n"));
                let mut dialog = Dialog::new(&title, action, move |desk, _| {
                    desk.close_dialog();
                    desk.ask_git(&own, "git:bulkStage", json!({ "filePaths": paths }));
                });
                dialog.detail = desk
                    .say(
                        "<<<<<<< 这样的标记会跟着一起提交。",
                        "Signs such as <<<<<<< would be committed as well.",
                    )
                    .into();
                dialog.script = names;
                dialog.destructive = true;
                desk.open_dialog(dialog);
            },
        );
    }
}

/// The names of changed files, and of those that had another one before.
fn both_names<'a>(changes: impl Iterator<Item = &'a Change>) -> Vec<String> {
    let mut all = Vec::new();
    for change in changes {
        all.push(change.path.clone());
        all.extend(change.old.clone().filter(|_| change.sign == Sign::Renamed));
    }
    all
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gap {
    /// More after what is above it, more before what is below it, or everything.
    Down,
    Up,
    All,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_tabs_as_the_web_interface_does() {
        let workspace = "p::/w/a";
        let all = [
            (
                Source::Open {
                    area: None,
                    path: None,
                },
                "p::/w/a::all-diffs::uncommitted",
            ),
            (
                Source::Open {
                    area: Some(Area::Staged),
                    path: None,
                },
                "p::/w/a::all-diffs::uncommitted::staged",
            ),
            (
                Source::Open {
                    area: Some(Area::Unstaged),
                    path: Some("src/a::b.rs".into()),
                },
                "p::/w/a::diff::unstaged::src/a::b.rs",
            ),
            (
                Source::Branch {
                    base: "origin/main".into(),
                    path: None,
                },
                "p::/w/a::all-diffs::branch::origin/main::desk",
            ),
            (
                Source::Branch {
                    base: "main".into(),
                    path: Some("a.rs".into()),
                },
                "p::/w/a::diff::branch::main::desk::a.rs",
            ),
            (
                Source::Commit {
                    id: "abc".into(),
                    path: None,
                },
                "p::/w/a::all-diffs::commit::abc",
            ),
            (
                Source::Commit {
                    id: "abc".into(),
                    path: Some("a.rs".into()),
                },
                "p::/w/a::diff::commit::abc::a.rs",
            ),
            (
                Source::Open {
                    area: None,
                    path: Some("a.rs".into()),
                },
                "p::/w/a::diff::head::a.rs",
            ),
        ];
        let pull = Source::Pull {
            item: "a/b pr:3".into(),
        };
        assert_eq!(Source::read(&pull.write("")), Some(pull));
        for (source, entity) in all {
            assert_eq!(source.write(workspace), entity);
            assert_eq!(Source::read(entity), Some(source));
        }
        assert_eq!(Source::read("/w/a/src/b.rs"), None);
    }

    #[test]
    fn leaves_out_what_programs_wrote() {
        assert!(is_made("web/pnpm-lock.yaml") && is_made("a.min.js"));
        assert!(!is_made("src/lock.rs"));
    }
}
