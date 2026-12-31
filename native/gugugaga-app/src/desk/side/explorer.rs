//! The files of a workspace, folder by folder. A folder is only looked into once it is opened.

use gugugaga_kit::element::*;
use gugugaga_kit::list::{List, Place, RowHeight};
use gugugaga_kit::menu::Item;
use gugugaga_kit::theme::Theme;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use super::{Page, Sign};
use crate::desk::brought::FileIcons;
use crate::desk::drag::{Frame, Load};
use crate::desk::files::Opening;
use crate::desk::home::{split, Home};
use crate::desk::keys::Chord;
use crate::desk::parts::*;
use crate::desk::Desk;

type TreeKeyAction = Box<dyn Fn(&mut Desk)>;

pub const LINE: f64 = 26.0;
/// How far what is in a folder is set in.
const STEP: f64 = 13.0;
const MARGIN: f64 = 4.0;
/// How many things can be taken back.
const DEEDS: usize = 50;

#[derive(Clone, Debug, PartialEq)]
struct Entry {
    name: String,
    folder: bool,
    link: bool,
}

/// What is being given a name.
#[derive(Clone, Debug, PartialEq)]
enum Naming {
    /// A file or folder that is not there yet.
    New {
        parent: String,
        folder: bool,
    },
    Old(String),
}

#[derive(Clone, Debug, PartialEq)]
enum Row {
    Entry {
        path: String,
        /// Its name, after those of folders that have nothing else in them.
        name: String,
        depth: usize,
        folder: bool,
        open: bool,
        link: bool,
    },
    New {
        depth: usize,
        folder: bool,
    },
    Said {
        about: String,
        text: String,
        depth: usize,
    },
}

impl Row {
    fn key(&self) -> String {
        match self {
            Self::Entry { path, .. } => path.clone(),
            Self::New { .. } => "\0new".into(),
            Self::Said { about, .. } => format!("\0said {about}"),
        }
    }

    fn entry(&self) -> Option<(&str, bool)> {
        match self {
            Self::Entry { path, folder, .. } => Some((path, *folder)),
            _ => None,
        }
    }
}

/// Something that was done with a file or folder.
#[derive(Clone, Debug, PartialEq)]
enum Step {
    Moved {
        from: String,
        to: String,
    },
    Came(String),
    /// It is in the Trash, at this place on the disk.
    Went {
        path: String,
        trash: String,
    },
}

/// Whether the user did it, takes it back, or does it once more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    Do,
    Undo,
    Redo,
}

/// What belongs to one thing the user did, so that it is taken back as one.
#[derive(Clone, Copy, Debug)]
struct Deed {
    id: u64,
    way: Way,
}

/// What can be taken back, and what was.
#[derive(Default)]
struct Deeds {
    next: u64,
    done: Vec<(u64, Vec<Step>)>,
    undone: Vec<(u64, Vec<Step>)>,
}

impl Deeds {
    fn begin(&mut self, way: Way) -> Deed {
        self.next += 1;
        Deed { id: self.next, way }
    }

    fn note(&mut self, deed: Deed, step: Step) {
        if deed.way == Way::Do {
            self.undone.clear();
        }
        let side = if deed.way == Way::Undo {
            &mut self.undone
        } else {
            &mut self.done
        };
        match side.iter_mut().find(|it| it.0 == deed.id) {
            Some((_, steps)) => steps.push(step),
            None => side.push((deed.id, vec![step])),
        }
        let extra = side.len().saturating_sub(DEEDS);
        side.drain(..extra);
    }

    /// What has to be done to take the last one back, or to do it once more: the last step first.
    fn turn(&mut self, way: Way) -> Option<Vec<Step>> {
        let side = if way == Way::Undo {
            &mut self.done
        } else {
            &mut self.undone
        };
        let (_, mut steps) = side.pop()?;
        steps.reverse();
        Some(steps)
    }

    /// It could not be done, and stays the last one.
    fn put_back(&mut self, way: Way, mut steps: Vec<Step>) {
        steps.reverse();
        self.next += 1;
        let side = if way == Way::Undo {
            &mut self.done
        } else {
            &mut self.undone
        };
        side.push((self.next, steps));
    }

    fn can(&self, way: Way) -> bool {
        match way {
            Way::Undo => !self.done.is_empty(),
            _ => !self.undone.is_empty(),
        }
    }
}

/// All paths are those within the workspace.
#[derive(Default)]
pub struct Explorer {
    deeds: Deeds,
    /// What is in the folders that were looked into; the workspace itself has no name.
    inside: HashMap<String, Vec<Entry>>,
    asked: HashSet<String>,
    doubted: HashSet<String>,
    refused: HashMap<String, String>,
    open: BTreeSet<String>,
    /// What git does not care about.
    ignored: Rc<RefCell<HashSet<String>>>,
    hide_dotfiles: bool,
    hide_ignored: bool,
    /// Folders with only another one in them take a single line together.
    compact: bool,
    /// The chosen ones. Arrows start from the last.
    chosen: Vec<String>,
    naming: Option<(Naming, String)>,
    /// The file that was in front of the user last, and one to bring into sight.
    shown: Option<String>,
    wanted: Option<String>,
    steps: u64,
    place: Rc<RefCell<Option<Place>>>,
    rows: RefCell<Option<Rc<Vec<Row>>>>,
}

fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_owned()
    } else {
        format!("{folder}/{name}")
    }
}

/// Whether something is in a folder, however deep, or is that folder.
fn is_within(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.is_empty() || folder.is_empty() || rest.starts_with('/'))
}

/// All folders on the way to something, the outermost first.
fn ways(path: &str) -> Vec<String> {
    path.match_indices('/')
        .map(|(at, _)| path[..at].to_owned())
        .collect()
}

/// Leaves out what goes along with a folder that is among them.
fn outermost(paths: &[String]) -> Vec<String> {
    let covered = |path: &String| paths.iter().any(|it| it != path && is_within(path, it));
    paths.iter().filter(|it| !covered(it)).cloned().collect()
}

impl Explorer {
    fn change(&mut self) {
        self.rows.take();
    }

    /// The workspace may have changed while nobody looked. What was known stays in sight until it is
    /// read again.
    pub fn doubt_all(&mut self) {
        self.asked.clear();
        self.refused.clear();
        self.doubted.extend(self.inside.keys().cloned());
    }

    fn rows(&self) -> Rc<Vec<Row>> {
        let mut known = self.rows.borrow_mut();
        let rows = known.get_or_insert_with(|| {
            let mut rows = Vec::new();
            self.add_rows("", 0, &mut rows);
            Rc::new(rows)
        });
        Rc::clone(rows)
    }

    fn add_rows(&self, folder: &str, depth: usize, rows: &mut Vec<Row>) {
        if let Some((Naming::New { parent, folder: is }, _)) = &self.naming {
            if parent == folder {
                rows.push(Row::New { depth, folder: *is });
            }
        }
        if let Some(text) = self.refused.get(folder) {
            rows.push(Row::Said {
                about: folder.to_owned(),
                text: text.clone(),
                depth,
            });
        }
        for entry in self.inside.get(folder).into_iter().flatten() {
            if self.hide_dotfiles && entry.name.starts_with('.') {
                continue;
            }
            let mut path = join(folder, &entry.name);
            if self.hide_ignored && self.ignored.borrow().contains(&path) {
                continue;
            }
            let mut name = entry.name.clone();
            while let Some(next) = self.only_folder_in(&path) {
                name = format!("{name}/{next}");
                path = join(&path, &next);
            }
            let open = entry.folder && self.open.contains(&path);
            rows.push(Row::Entry {
                path: path.clone(),
                name,
                depth,
                folder: entry.folder,
                open,
                link: entry.link,
            });
            if open {
                self.add_rows(&path, depth + 1, rows);
            }
        }
    }

    /// The folder that is all there is in an open one, which is shown together with that.
    fn only_folder_in(&self, path: &str) -> Option<String> {
        let is_named =
            matches!(&self.naming, Some((Naming::New { parent, .. }, _)) if parent == path);
        if !self.compact || is_named || !self.open.contains(path) {
            return None;
        }
        match self.inside.get(path)?.as_slice() {
            [only] if only.folder && !only.link => Some(only.name.clone()),
            _ => None,
        }
    }

    fn is_folder(&self, path: &str) -> bool {
        let (parent, name) = split(path);
        let mut entries = self.inside.get(parent).into_iter().flatten();
        path.is_empty() || entries.any(|it| it.name == name && it.folder)
    }

    /// Where something new goes: into the chosen folder, or beside the chosen file.
    fn target(&self) -> String {
        match self.chosen.last() {
            Some(path) if self.is_folder(path) => path.clone(),
            Some(path) => split(path).0.to_owned(),
            None => String::new(),
        }
    }

    fn unfold(&mut self, path: &str, open: bool) {
        if open {
            self.open.insert(path.to_owned());
        } else {
            self.open.remove(path);
        }
        self.change();
    }

    /// Opens everything on the way to something and brings it into sight.
    fn reveal(&mut self, path: &str) {
        self.open.extend(ways(path));
        self.chosen = vec![path.to_owned()];
        self.wanted = Some(path.to_owned());
        self.steps += 1;
        self.change();
    }

    /// What a folder holds is known now.
    fn learn(&mut self, folder: &str, entries: Vec<Entry>) {
        self.refused.remove(folder);
        if self.inside.get(folder) == Some(&entries) {
            return;
        }
        let gone: Vec<String> = self
            .inside
            .get(folder)
            .into_iter()
            .flatten()
            .filter(|old| old.folder && !entries.iter().any(|it| it.name == old.name && it.folder))
            .map(|it| join(folder, &it.name))
            .collect();
        for path in gone {
            self.forget(&path);
        }
        if let ([only], true) = (
            entries.as_slice(),
            self.compact && self.open.contains(folder),
        ) {
            // Both are one line, which was opened.
            if only.folder && !only.link {
                self.open.insert(join(folder, &only.name));
            }
        }
        self.inside.insert(folder.to_owned(), entries);
        self.change();
    }

    /// What is left out, and whether folders with nothing else in them take a line together.
    pub fn show_as(&mut self, hide_dotfiles: bool, hide_ignored: bool, compact: bool) {
        let ways = (hide_dotfiles, hide_ignored, compact);
        if (self.hide_dotfiles, self.hide_ignored, self.compact) != ways {
            (self.hide_dotfiles, self.hide_ignored, self.compact) = ways;
            self.change();
        }
    }

    /// The folder something is listed in.
    fn above(&self, path: &str) -> Option<String> {
        let rows = self.rows();
        let depth = |row: &Row| match row {
            Row::Entry { depth, .. } => Some(*depth),
            _ => None,
        };
        let at = rows
            .iter()
            .position(|it| it.entry().is_some_and(|it| it.0 == path))?;
        let own = depth(&rows[at])?;
        let mut before = rows[..at].iter().rev();
        let folder = before.find(|it| depth(it).is_some_and(|it| it < own))?;
        Some(folder.entry()?.0.to_owned())
    }

    /// Something is gone, with all that was in it.
    fn forget(&mut self, path: &str) {
        self.inside.retain(|it, _| !is_within(it, path));
        self.open.retain(|it| !is_within(it, path));
        self.chosen.retain(|it| !is_within(it, path));
        self.change();
    }

    /// Something has another name now, and so has all that is in it.
    fn moved(&mut self, from: &str, to: &str) {
        let new =
            |path: &str| is_within(path, from).then(|| format!("{to}{}", &path[from.len()..]));
        let open = std::mem::take(&mut self.open);
        self.open = open.into_iter().map(|it| new(&it).unwrap_or(it)).collect();
        let inside = std::mem::take(&mut self.inside);
        self.inside = inside
            .into_iter()
            .map(|(path, entries)| (new(&path).unwrap_or(path), entries))
            .collect();
        for path in &mut self.chosen {
            if let Some(new) = new(path) {
                *path = new;
            }
        }
        self.change();
    }

    /// Chooses with the pointer: one, one more, or all up to one.
    fn choose(&mut self, path: &str, more: bool, up_to: bool) {
        if more {
            match self.chosen.iter().position(|it| it == path) {
                Some(at) => {
                    self.chosen.remove(at);
                }
                None => self.chosen.push(path.to_owned()),
            }
            return;
        }
        let first = self.chosen.first().cloned().filter(|_| up_to);
        self.chosen = match first {
            Some(first) => self.between(&first, path),
            None => vec![path.to_owned()],
        };
    }

    /// All from one to another, in the order of the list, so that the second one is the last.
    fn between(&self, first: &str, last: &str) -> Vec<String> {
        let rows = self.rows();
        let paths: Vec<&str> = rows.iter().filter_map(|it| Some(it.entry()?.0)).collect();
        let at = |path: &str| paths.iter().position(|it| *it == path);
        let (Some(from), Some(to)) = (at(first), at(last)) else {
            return vec![last.to_owned()];
        };
        let mut all: Vec<String> = paths[from.min(to)..=from.max(to)]
            .iter()
            .map(|it| (*it).to_owned())
            .collect();
        if to < from {
            all.reverse();
        }
        all
    }

    fn step(&mut self, by: isize, extends: bool) {
        let rows = self.rows();
        let paths: Vec<&str> = rows.iter().filter_map(|it| Some(it.entry()?.0)).collect();
        let last = self.chosen.last();
        let at = last.and_then(|last| paths.iter().position(|it| it == last));
        let next = match at {
            Some(at) => at
                .saturating_add_signed(by)
                .min(paths.len().saturating_sub(1)),
            None if by > 0 => 0,
            None => paths.len().saturating_sub(1),
        };
        if let Some(path) = paths.get(next).map(|it| (*it).to_owned()) {
            self.choose(&path, false, extends);
            self.wanted = Some(path);
            self.steps += 1;
        }
    }
}

impl Desk {
    fn tree(&self) -> Option<&Explorer> {
        let ws = self.effective_home()?.workspace;
        self.side.trees.get(&ws)
    }

    fn tree_mut(&mut self) -> Option<&mut Explorer> {
        let ws = self.effective_home()?.workspace;
        self.side.trees.get_mut(&ws)
    }

    // ---- what is in it ----

    /// Looks into the folders that are open and not known yet.
    pub(super) fn follow_tree(&mut self, home: &Home) {
        let current = self.current_file();
        let current = current.and_then(|it| home.inside(&it).map(ToOwned::to_owned));
        let tree = self.side.trees.entry(home.workspace.clone()).or_default();
        if current.is_some() && tree.shown != current {
            // The list follows the file the user goes to, unless it is what brought them there.
            if tree.chosen.last() != current.as_ref() {
                tree.reveal(current.as_deref().unwrap_or_default());
            }
            tree.shown = current;
        }
        let known = |it: &&String| {
            tree.inside.contains_key(*it)
                || tree.asked.contains(*it)
                || tree.refused.contains_key(*it)
        };
        let root = String::new();
        let needed = std::iter::once(&root).chain(&tree.open);
        let mut needed: Vec<String> = needed.filter(|it| !known(it)).cloned().collect();
        needed.extend(tree.doubted.drain());
        for folder in needed {
            self.look_into(home, &folder);
        }
    }

    fn look_into(&mut self, home: &Home, folder: &str) {
        let Some(tree) = self.side.trees.get_mut(&home.workspace) else {
            return;
        };
        tree.asked.insert(folder.to_owned());
        let request = json!({ "dirPath": home.path(folder), "followSymlinks": true });
        let (home, own) = (home.clone(), folder.to_owned());
        let request = home.about(request);
        self.client
            .ask("fs:readDir", vec![request], move |desk, found| {
                let Some(tree) = desk.side.trees.get_mut(&home.workspace) else {
                    return;
                };
                tree.asked.remove(&own);
                match found {
                    Ok(found) => {
                        let entry = |it: &Value| {
                            let name = it["name"].as_str()?;
                            // Of no use to anyone.
                            (name != ".git" && name != ".DS_Store").then(|| Entry {
                                name: name.to_owned(),
                                folder: it["isDirectory"] == true,
                                link: it["isSymlink"] == true,
                            })
                        };
                        let entries = found.as_array().into_iter().flatten();
                        let entries: Vec<Entry> = entries.filter_map(entry).collect();
                        let paths: Vec<String> =
                            entries.iter().map(|it| join(&own, &it.name)).collect();
                        tree.learn(&own, entries);
                        desk.look_for_ignored(&home, paths);
                    }
                    Err(error) if own.is_empty() => {
                        tree.refused.insert(own.clone(), error);
                        tree.change();
                    }
                    // A folder that is gone is told by the one it was in.
                    Err(_) => tree.forget(&own),
                }
            });
    }

    /// Asks git which of these it does not care about.
    fn look_for_ignored(&self, home: &Home, paths: Vec<String>) {
        if !home.git || paths.is_empty() {
            return;
        }
        let (request, workspace) = (json!({ "paths": paths }), home.workspace.clone());
        self.client.ask(
            "git:checkIgnored",
            vec![home.of_git(request)],
            move |desk, found| {
                let found: Vec<String> =
                    serde_json::from_value(found.unwrap_or_default()).unwrap_or_default();
                if let Some(tree) = desk.side.trees.get_mut(&workspace) {
                    let mut ignored = tree.ignored.borrow_mut();
                    for path in &paths {
                        ignored.remove(path);
                    }
                    ignored.extend(found);
                    drop(ignored);
                    if tree.hide_ignored {
                        tree.change();
                    }
                }
            },
        );
    }

    /// Reads those folders again in which something came or went.
    pub(super) fn tree_changed(&mut self, home: &Home, events: &[Value]) {
        let Some(tree) = self.side.trees.get(&home.workspace) else {
            return;
        };
        let mut touched = BTreeSet::new();
        for event in events {
            if event["kind"] == "overflow" {
                touched.extend(tree.inside.keys().cloned());
                break;
            }
            // A file that was only written to is still there.
            if event["kind"] == "update" && event["isDirectory"] != true {
                let path = event["absolutePath"]
                    .as_str()
                    .and_then(|it| home.inside(it));
                let is_known = path.is_some_and(|path| {
                    let (folder, name) = split(path);
                    let entries = tree.inside.get(folder);
                    entries.is_none_or(|all| all.iter().any(|it| it.name == name))
                });
                if is_known {
                    continue;
                }
            }
            let path = event["absolutePath"]
                .as_str()
                .and_then(|it| home.inside(it));
            touched.extend(path.map(|it| split(it).0.to_owned()));
        }
        touched.retain(|it| tree.inside.contains_key(it));
        for folder in touched {
            self.look_into(home, &folder);
        }
    }

    // ---- what the user does ----

    pub(super) fn take_tree_keys(&mut self) {
        self.side.has_keys = true;
        self.focus_wanted = None;
        self.window.clear_focus();
        if let Some(tree) = self.tree_mut() {
            if tree.chosen.is_empty() {
                tree.step(1, false);
            }
        }
    }

    pub(super) fn leave_tree(&mut self) {
        self.side.has_keys = false;
        self.want_keys();
    }

    fn click_in_tree(&mut self, path: &str, click: Click) {
        self.take_tree_keys();
        let Some(tree) = self.tree_mut() else { return };
        let is_folder = tree.is_folder(path);
        if click.count < 2 {
            tree.choose(path, click.command, click.shift);
        }
        if click.command || click.shift {
            return;
        }
        if is_folder {
            let open = !tree.open.contains(path);
            tree.unfold(path, open);
        } else {
            self.open_from_tree(path, click.count > 1);
        }
    }

    /// Shows a file. Until the user does more with it, the next one takes its place.
    fn open_from_tree(&mut self, path: &str, stays: bool) {
        let Some(home) = self.effective_home() else {
            return;
        };
        self.open_document(
            &home.path(path),
            Opening {
                preview: !stays,
                quiet: !stays,
                ..Opening::default()
            },
        );
    }

    /// What a key does in the list, if anything.
    pub(super) fn tree_key(&self, chord: &Chord) -> Option<TreeKeyAction> {
        if self.side.page != Page::Files || !self.searches_nothing() {
            return None;
        }
        let tree = self.tree()?;
        if tree.naming.is_some() {
            return None;
        }
        let shift = chord.shift;
        let step = move |by: isize| -> TreeKeyAction {
            Box::new(move |desk: &mut Self| {
                if let Some(tree) = desk.tree_mut() {
                    tree.step(by, shift);
                }
            })
        };
        let path = tree.chosen.last().cloned().unwrap_or_default();
        let is_folder = tree.is_folder(&path);
        Some(match chord.key.as_str() {
            "ArrowDown" => step(1),
            "ArrowUp" => step(-1),
            "PageDown" => step(20),
            "PageUp" => step(-20),
            "Home" => step(isize::MIN / 2),
            "End" => step(isize::MAX / 2),
            "ArrowRight" if is_folder && !tree.open.contains(&path) => {
                Box::new(move |desk| desk.unfold_in_tree(&path, true))
            }
            "ArrowRight" => step(1),
            "ArrowLeft" if tree.open.contains(&path) => {
                Box::new(move |desk| desk.unfold_in_tree(&path, false))
            }
            "ArrowLeft" => {
                let parent = tree.above(&path);
                Box::new(move |desk| {
                    if let (Some(tree), Some(parent)) = (desk.tree_mut(), &parent) {
                        tree.reveal(parent);
                    }
                })
            }
            "Space" if is_folder => {
                let open = !tree.open.contains(&path);
                Box::new(move |desk| desk.unfold_in_tree(&path, open))
            }
            "Space" => Box::new(move |desk| desk.open_from_tree(&path, false)),
            "Enter" | "NumpadEnter" | "F2" if !path.is_empty() => {
                Box::new(move |desk| desk.rename_file(&path))
            }
            "Escape" => Box::new(Self::leave_tree),
            // Whoever types looks for something.
            key if key.len() == 1 => {
                let letter = if shift {
                    key.to_owned()
                } else {
                    key.to_lowercase()
                };
                Box::new(move |desk| desk.start_file_search(&letter))
            }
            _ => return None,
        })
    }

    fn unfold_in_tree(&mut self, path: &str, open: bool) {
        if let Some(tree) = self.tree_mut() {
            tree.unfold(path, open);
        }
    }

    fn fold_tree(&mut self) {
        if let Some(tree) = self.tree_mut() {
            tree.open.clear();
            tree.change();
        }
    }

    fn read_tree_again(&mut self) {
        if let (Some(home), Some(tree)) = (self.effective_home(), self.tree()) {
            let folders: Vec<String> = tree.inside.keys().cloned().collect();
            for folder in folders {
                self.look_into(&home, &folder);
            }
            self.look_at_repo_again();
        }
    }

    /// Shows a file or folder in the list.
    pub(in crate::desk) fn show_in_tree(&mut self, path: &str) {
        let Some(home) = self.effective_home() else {
            return;
        };
        let Some(inside) = home.inside(path).map(ToOwned::to_owned) else {
            return;
        };
        self.show_side_page(Page::Files);
        self.end_file_search();
        let tree = self.side.trees.entry(home.workspace).or_default();
        tree.reveal(&inside);
        self.take_tree_keys();
    }

    /// The chosen files, by their whole paths.
    pub(in crate::desk) fn chosen_files(&self) -> Vec<String> {
        let chosen = self.tree().filter(|_| self.side.has_keys);
        let chosen = chosen.map(|it| it.chosen.clone()).unwrap_or_default();
        let home = self.effective_home();
        let whole = chosen.iter().filter_map(|it| Some(home.as_ref()?.path(it)));
        whole.collect()
    }

    /// Those a command is about: all that are chosen, if this is one of them.
    fn meant(&self, path: &str) -> Vec<String> {
        let chosen = self.tree().map(|it| it.chosen.clone()).unwrap_or_default();
        if chosen.iter().any(|it| it == path) {
            chosen
        } else {
            vec![path.to_owned()]
        }
    }

    // ---- names ----

    pub(in crate::desk) fn new_file_here(&mut self) {
        self.name_new(None, false);
    }

    pub(in crate::desk) fn new_folder_here(&mut self) {
        self.name_new(None, true);
    }

    fn name_new(&mut self, parent: Option<String>, folder: bool) {
        let Some(home) = self.effective_home() else {
            return;
        };
        self.show_side_page(Page::Files);
        self.end_file_search();
        let tree = self.side.trees.entry(home.workspace).or_default();
        let parent = parent.unwrap_or_else(|| tree.target());
        if !parent.is_empty() {
            tree.open.insert(parent.clone());
        }
        tree.naming = Some((Naming::New { parent, folder }, String::new()));
        tree.wanted = Some("\0new".into());
        tree.steps += 1;
        tree.change();
    }

    pub(in crate::desk) fn rename_file_by_path(&mut self, abs_path: &str) {
        let Some(home) = self.effective_home() else {
            return;
        };
        let rel = abs_path
            .strip_prefix(&home.folder)
            .map(|it| it.trim_start_matches('/'))
            .unwrap_or(abs_path)
            .to_owned();
        if rel.is_empty() || rel == abs_path {
            return;
        }
        self.show_in_tree(abs_path);
        self.rename_file(&rel);
    }

    fn rename_file(&mut self, path: &str) {
        if let Some(tree) = self.tree_mut() {
            let name = split(path).1.to_owned();
            tree.naming = Some((Naming::Old(path.to_owned()), name));
            tree.change();
        }
    }

    fn end_naming(&mut self, keeps: bool) {
        let Some(home) = self.effective_home() else {
            return;
        };
        let Some((naming, name)) = self.tree_mut().and_then(|it| it.naming.take()) else {
            return;
        };
        if let Some(tree) = self.tree_mut() {
            tree.change();
        }
        self.take_tree_keys();
        let name = name.trim().trim_matches('/').to_owned();
        if !keeps || name.is_empty() {
            return;
        }
        match naming {
            Naming::New { parent, folder } => self.make_file(&home, &join(&parent, &name), folder),
            Naming::Old(path) => {
                let to = join(split(&path).0, &name);
                if to != path {
                    let deed = self.begin_deed(&home, Way::Do);
                    self.move_file(&home, &path, &to, deed);
                }
            }
        }
    }

    fn begin_deed(&mut self, home: &Home, way: Way) -> Deed {
        let trees = &mut self.side.trees;
        let tree = trees.entry(home.workspace.clone()).or_default();
        tree.deeds.begin(way)
    }

    fn note_deed(&mut self, home: &Home, deed: Deed, step: Step) {
        // Elsewhere there is no Trash, so nothing may be deleted without asking.
        if home.host.is_some() && !matches!(step, Step::Moved { .. }) {
            return;
        }
        if let Some(tree) = self.side.trees.get_mut(&home.workspace) {
            tree.deeds.note(deed, step);
        }
    }

    /// What was to be taken back, or done again, could not be. It stays the next one, because those
    /// before it counted on it.
    fn keep_deed(&mut self, home: &Home, deed: Deed, step: Step) {
        let tree = self.side.trees.get_mut(&home.workspace);
        if let Some(tree) = tree.filter(|_| deed.way != Way::Do) {
            tree.deeds.put_back(deed.way, vec![step]);
        }
    }

    /// Undo, copy, paste and the like, when they are meant for the list of files.
    pub(in crate::desk) fn acts_in_tree(&mut self, what: &str) -> bool {
        let is_named = self.tree().is_some_and(|it| it.naming.is_some());
        let is_open = self.side_is_open() && self.side.page == Page::Files;
        if !self.side.has_keys || !is_open || is_named || !self.searches_nothing() {
            return false;
        }
        match what {
            "undo" => self.turn_deed(Way::Undo),
            "redo" => self.turn_deed(Way::Redo),
            "copy" => {
                let files = self.chosen_files();
                if !files.is_empty() {
                    gugugaga_kit::clipboard::write_files(&files);
                }
            }
            "paste" => {
                let folder = self.tree().map(Explorer::target).unwrap_or_default();
                self.paste_files(&folder);
            }
            "selectAll" => {
                if let Some(tree) = self.tree_mut() {
                    let rows = tree.rows();
                    let all = rows.iter().filter_map(|it| Some(it.entry()?.0.to_owned()));
                    tree.chosen = all.collect();
                }
            }
            _ => return false,
        }
        true
    }

    /// Copies the files on the clipboard into a folder.
    fn paste_files(&mut self, folder: &str) {
        let Some(home) = self.effective_home() else {
            return;
        };
        let is_there = false;
        let files = gugugaga_kit::clipboard::files();
        // One that is pasted while it is still chosen is meant to stand beside itself.
        let own = home.path(folder);
        let folder = if files.contains(&own) && !folder.is_empty() {
            split(folder).0
        } else {
            folder
        };
        if files.is_empty() {
            let said = self.say("剪贴板里没有文件", "There are no files on the clipboard");
            return self.tell(said.into(), None);
        }
        self.bring(folder, &files, is_there);
    }

    fn turn_deed(&mut self, way: Way) {
        let Some(home) = self.effective_home() else {
            return;
        };
        let steps = self.tree_mut().and_then(|it| it.deeds.turn(way));
        let Some(steps) = steps else {
            let said = match way {
                Way::Redo => self.say("没有可以重做的", "There is nothing to do again"),
                _ => self.say("没有可以撤销的", "There is nothing to take back"),
            };
            return self.tell(said.into(), None);
        };
        let came = steps.iter().filter_map(|it| match it {
            Step::Came(path) => Some(path.clone()),
            _ => None,
        });
        let unsaved = self.unsaved_in(&home, &came.collect::<Vec<_>>());
        if !unsaved.is_empty() {
            // It would be gone together with what was written in it since.
            if let Some(tree) = self.tree_mut() {
                tree.deeds.put_back(way, steps);
            }
            let said = self.say(
                "先保存或关闭这些文件，再撤销",
                "Save or close these files first",
            );
            return self.tell(format!("{said}：{}", unsaved.join("、")), None);
        }
        let deed = self.begin_deed(&home, way);
        for step in steps {
            match step {
                Step::Moved { from, to } => self.move_file(&home, &to, &from, deed),
                Step::Came(path) => self.delete_file(&home, &path, deed),
                Step::Went { path, trash } => self.bring_back(&home, &path, &trash, deed),
            }
        }
    }

    /// Puts something from the Trash where it was.
    fn bring_back(&mut self, home: &Home, path: &str, trash: &str, deed: Deed) {
        let request = json!({ "oldPath": trash, "newPath": home.path(path) });
        let (own, path, trash) = (home.clone(), path.to_owned(), trash.to_owned());
        self.client
            .ask("fs:rename", vec![home.about(request)], move |desk, done| {
                if let Some(said) = desk.refusal(&path, &done) {
                    desk.keep_deed(&own, deed, Step::Went { path, trash });
                    return desk.complain(said);
                }
                desk.note_deed(&own, deed, Step::Came(path.clone()));
                for folder in ways(&path).into_iter().chain([String::new()]) {
                    desk.look_into(&own, &folder);
                }
                if let Some(tree) = desk.side.trees.get_mut(&own.workspace) {
                    tree.reveal(&path);
                }
            });
    }

    /// Why something could not get another place.
    fn refusal(&self, path: &str, done: &Result<Value, String>) -> Option<String> {
        // As this computer says it, and shells elsewhere.
        let taken = ["EEXIST", "with this name already", "existing file"];
        let is_taken = match done {
            Ok(answer) => answer["ok"] == false,
            Err(error) => taken.iter().any(|it| error.contains(it)),
        };
        if is_taken {
            let said = self.say(
                "这里已经有同名的文件或文件夹",
                "Something with this name is already there",
            );
            return Some(format!("{said}: {}", split(path).1));
        }
        done.as_ref().err().cloned()
    }

    fn make_file(&mut self, home: &Home, path: &str, folder: bool) {
        let whole = home.path(path);
        let (channel, request) = if folder {
            ("fs:createDir", json!({ "dirPath": whole }))
        } else {
            ("fs:createFile", json!({ "filePath": whole }))
        };
        let (own, path) = (home.clone(), path.to_owned());
        let deed = self.begin_deed(home, Way::Do);
        self.client
            .ask(channel, vec![home.about(request)], move |desk, made| {
                if let Some(said) = desk.refusal(&path, &made) {
                    return desk.complain(said);
                }
                desk.note_deed(&own, deed, Step::Came(path.clone()));
                for folder in ways(&path).into_iter().chain([split(&path).0.to_owned()]) {
                    desk.look_into(&own, &folder);
                }
                desk.look_into(&own, "");
                if let Some(tree) = desk.side.trees.get_mut(&own.workspace) {
                    tree.reveal(&path);
                    if folder {
                        tree.unfold(&path, true);
                    }
                }
                if !folder {
                    desk.open_document(&whole, Opening::default());
                }
            });
    }

    /// Gives a file or folder another name or place.
    fn move_file(&mut self, home: &Home, from: &str, to: &str, deed: Deed) {
        let (old, new) = (home.path(from), home.path(to));
        let request = home.about(json!({ "oldPath": old, "newPath": new }));
        let (home, from, to) = (home.clone(), from.to_owned(), to.to_owned());
        self.client
            .ask("fs:rename", vec![request], move |desk, done| {
                if let Some(said) = desk.refusal(&to, &done) {
                    let step = Step::Moved { from: to, to: from };
                    desk.keep_deed(&home, deed, step);
                    return desk.complain(said);
                }
                let step = Step::Moved {
                    from: from.clone(),
                    to: to.clone(),
                };
                desk.note_deed(&home, deed, step);
                if let Some(tree) = desk.side.trees.get_mut(&home.workspace) {
                    tree.moved(&from, &to);
                    if !split(&to).0.is_empty() {
                        tree.open.insert(split(&to).0.to_owned());
                    }
                }
                desk.look_into(&home, split(&from).0);
                desk.look_into(&home, split(&to).0);
                desk.documents_moved(&home, &old, &new);
            });
    }

    /// Puts files and folders into another folder.
    pub(in crate::desk) fn move_files(&mut self, paths: &[String], folder: &str) {
        let Some(home) = self.effective_home() else {
            return;
        };
        let deed = self.begin_deed(&home, Way::Do);
        for path in outermost(paths) {
            let Some(path) = home.inside(&path) else {
                continue;
            };
            // Nothing goes into itself.
            if split(path).0 != folder && !is_within(folder, path) {
                self.move_file(&home, path, &join(folder, split(path).1), deed);
            }
        }
    }

    fn copy_file(&mut self, path: &str) {
        let Some(home) = self.effective_home() else {
            return;
        };
        let (folder, name) = split(path);
        let known = self.tree().and_then(|it| it.inside.get(folder));
        let taken = |name: &str| known.is_some_and(|all| all.iter().any(|it| it.name == name));
        let (stem, ending) = match name.rfind('.').filter(|it| *it > 0) {
            Some(at) => name.split_at(at),
            None => (name, ""),
        };
        let word = self.say("副本", "copy");
        let free = (1..).map(|it| match it {
            1 => format!("{stem} {word}{ending}"),
            _ => format!("{stem} {word} {it}{ending}"),
        });
        let mut free = free.filter(|it| !taken(it));
        let to = join(folder, &free.next().unwrap_or_default());
        let request = json!({ "sourcePath": home.path(path), "destinationPath": home.path(&to) });
        let folder = folder.to_owned();
        let deed = self.begin_deed(&home, Way::Do);
        self.client.ask(
            "fs:copy",
            vec![home.about(request)],
            move |desk, done| match done {
                Ok(_) => {
                    desk.note_deed(&home, deed, Step::Came(to.clone()));
                    desk.look_into(&home, &folder);
                    if let Some(tree) = desk.side.trees.get_mut(&home.workspace) {
                        tree.reveal(&to);
                    }
                }
                Err(error) => desk.complain(error),
            },
        );
    }

    /// Copies files from elsewhere on this computer into a folder of the workspace.
    pub(in crate::desk) fn bring_files(&mut self, folder: &str, files: &[String]) {
        self.bring(folder, files, false);
    }

    /// `is_there` says that they are on the host of the workspace.
    fn bring(&mut self, folder: &str, files: &[String], is_there: bool) {
        let Some(home) = self.effective_home() else {
            return;
        };
        let request = json!({
            "destDir": home.path(folder), "sourcePaths": files, "sourcesAreRemote": is_there,
        });
        let folder = folder.to_owned();
        let deed = self.begin_deed(&home, Way::Do);
        self.client.ask(
            "fs:importExternalPaths",
            vec![home.about(request)],
            move |desk, done| {
                let done = match done {
                    Ok(done) => done,
                    Err(error) => return desk.complain(error),
                };
                desk.look_into(&home, &folder);
                let results = done["results"].as_array().into_iter().flatten();
                let mut last = None;
                for result in results {
                    if result["status"] == "imported" {
                        last = result["destPath"].as_str().map(ToOwned::to_owned);
                        let inside = last.as_ref().and_then(|it| home.inside(it));
                        if let Some(inside) = inside.map(ToOwned::to_owned) {
                            desk.note_deed(&home, deed, Step::Came(inside));
                        }
                    } else {
                        let reason = result["reason"].as_str().unwrap_or_default();
                        let source = result["sourcePath"].as_str().unwrap_or_default();
                        desk.complain(format!("{}: {reason}", split(source).1));
                    }
                }
                let last = last.and_then(|it| home.inside(&it).map(ToOwned::to_owned));
                if let (Some(last), Some(tree)) = (last, desk.side.trees.get_mut(&home.workspace)) {
                    tree.reveal(&last);
                }
            },
        );
    }

    // ---- getting rid of them ----

    fn download_remote_entry(
        &mut self,
        home: Home,
        remote_path: String,
        name: String,
        is_dir: bool,
    ) {
        let (channel, args) = if is_dir {
            ("shell:pickDirectory", vec![json!({})])
        } else {
            ("shell:pickSavePath", vec![json!({ "defaultPath": name })])
        };
        self.client.ask(channel, args, move |desk, answer| {
            let Ok(chosen) = answer else {
                return;
            };
            let Some(local_path) = chosen
                .as_str()
                .filter(|it| !it.is_empty())
                .map(str::to_owned)
            else {
                return;
            };
            let req = home.about(json!({
                "remotePath": remote_path,
                "localPath": local_path,
                "isDir": is_dir,
            }));
            let shown_name = name.clone();
            desk.client
                .ask("fs:downloadRemote", vec![req], move |desk, res| match res {
                    Ok(_) => {
                        let msg = if desk.chinese {
                            format!("已下载 {shown_name}")
                        } else {
                            format!("Downloaded {shown_name}")
                        };
                        desk.tell(msg, None);
                    }
                    Err(err) => desk.complain(err),
                });
        });
    }

    pub(in crate::desk) fn delete_chosen_files(&mut self) {
        let chosen = self.tree().map(|it| it.chosen.clone()).unwrap_or_default();
        self.delete_files(&chosen);
    }

    fn delete_files(&mut self, paths: &[String]) {
        let Some(home) = self.effective_home() else {
            return;
        };
        let paths = outermost(paths);
        let [first, ..] = paths.as_slice() else {
            return;
        };
        let name = split(first).1;
        let is_gone = home.host.is_some();
        let title = match (paths.len(), is_gone, self.chinese) {
            (1, false, true) => format!("把“{name}”移到废纸篓？"),
            (1, true, true) => format!("永久删除“{name}”？"),
            (count, false, true) => format!("把这 {count} 项移到废纸篓？"),
            (count, true, true) => format!("永久删除这 {count} 项？"),
            (1, false, _) => format!("Move “{name}” to the Trash?"),
            (1, true, _) => format!("Delete “{name}” for good?"),
            (count, false, _) => format!("Move these {count} items to the Trash?"),
            (count, true, _) => format!("Delete these {count} items for good?"),
        };
        let unsaved = self.unsaved_in(&home, &paths);
        let action = if is_gone {
            self.say("删除", "Delete")
        } else {
            self.say("移到废纸篓", "Move to Trash")
        };
        let own = (home, paths.clone());
        let mut dialog = Dialog::new(&title, action, move |desk, _| {
            desk.close_dialog();
            let deed = desk.begin_deed(&own.0, Way::Do);
            for path in &own.1 {
                desk.delete_file(&own.0, path, deed);
            }
        });
        if paths.len() > 1 {
            dialog.detail = paths.join("\n");
        }
        if !unsaved.is_empty() {
            let said = self.say(
                "还没有保存的修改也会丢掉：",
                "Changes that were not saved are lost too:",
            );
            dialog.detail = format!("{said}\n{}", unsaved.join("\n"));
        }
        dialog.destructive = true;
        self.open_dialog(dialog);
    }

    fn delete_file(&mut self, home: &Home, path: &str, deed: Deed) {
        let whole = home.path(path);
        let request = json!({ "targetPath": whole, "permanent": home.host.is_some() });
        let (own, path) = (home.clone(), path.to_owned());
        self.client.ask(
            "fs:deletePath",
            vec![home.about(request)],
            move |desk, done| match done {
                Ok(done) => {
                    if let Some(trash) = done["trashedTo"].as_str() {
                        let step = Step::Went {
                            path: path.clone(),
                            trash: trash.to_owned(),
                        };
                        desk.note_deed(&own, deed, step);
                    }
                    if let Some(tree) = desk.side.trees.get_mut(&own.workspace) {
                        let next = tree.rows();
                        let mut next = next.iter().filter_map(|it| Some(it.entry()?.0.to_owned()));
                        // The one after it, or before when it was the last.
                        let mut before = None;
                        let after = loop {
                            match next.next() {
                                Some(it) if it == path => {
                                    break next.find(|it| !is_within(it, &path));
                                }
                                Some(it) => before = Some(it),
                                None => break None,
                            }
                        };
                        tree.forget(&path);
                        if tree.chosen.is_empty() {
                            tree.chosen.extend(after.or(before));
                        }
                    }
                    desk.look_into(&own, split(&path).0);
                    desk.documents_deleted(&whole);
                }
                Err(error) => {
                    desk.keep_deed(&own, deed, Step::Came(path));
                    desk.complain(error);
                }
            },
        );
    }

    // ---- what it looks like ----

    pub(in crate::desk) fn files_page(&self, home: &Home) -> Element {
        let mut parts = vec![self.file_search_field(home)];
        if self.searches_nothing() {
            parts.push(self.tree_heading(home));
            parts.push(self.tree_list(home));
        } else {
            parts.push(self.file_search_results(home));
        }
        column(parts)
    }

    pub(in crate::desk) fn toggle_dotfiles(&mut self) {
        if let Some(workspace) = self.effective_home().map(|it| it.workspace) {
            let shown = self.side.hides_dotfiles(&workspace);
            self.side.dotfiles.insert(workspace, shown);
            self.remember();
        }
    }

    fn toggle_gitignored(&mut self) {
        let shown = self.settings["showGitIgnoredFiles"] != false;
        self.change_settings(json!({ "showGitIgnoredFiles": !shown }));
    }

    fn toggle_compact(&mut self) {
        self.side.parts_folders = !self.side.parts_folders;
        self.remember();
    }

    /// What the list of files shows, and how.
    fn tree_ways(&self) -> Vec<Item> {
        let workspace = self
            .effective_home()
            .map(|it| it.workspace)
            .unwrap_or_default();
        vec![
            item(
                self.say("显示点文件", "Show Dotfiles"),
                Self::toggle_dotfiles,
            )
            .checked(!self.side.hides_dotfiles(&workspace))
            .shortcut(self.keymap.of("fileExplorer.toggleDotfiles"))
            .into(),
            item(
                self.say("显示 Git 忽略的文件", "Show Files Git Ignores"),
                Self::toggle_gitignored,
            )
            .checked(self.settings["showGitIgnoredFiles"] != false)
            .into(),
            item(
                self.say("合并只含一个文件夹的层级", "Compact Folders"),
                Self::toggle_compact,
            )
            .checked(!self.side.parts_folders)
            .into(),
        ]
    }

    fn tree_heading(&self, home: &Home) -> Element {
        let theme = &self.theme;
        let name = split(&home.folder).1.to_owned();
        let small = |sign: &str, hint: &'static str, act| {
            row([icon(sign, 13.0, theme.muted_foreground)])
                .name(hint)
                .hint(hint)
                .justify(Align::Center)
                .size(24.0, 24.0)
                .radius(6.0)
                .hover(theme.accent)
                .on_click(act)
        };
        row([
            words(name, 12.0, theme.muted_foreground).medium().grow(),
            small(
                "doc.badge.plus",
                self.say("新建文件", "New file"),
                on(Self::new_file_here),
            ),
            small(
                "folder.badge.plus",
                self.say("新建文件夹", "New folder"),
                on(Self::new_folder_here),
            ),
            small(
                "arrow.clockwise",
                self.say("重新读取文件", "Read the files again"),
                on(Self::read_tree_again),
            ),
            small(
                "rectangle.compress.vertical",
                self.say("全部折叠", "Collapse all"),
                on(Self::fold_tree),
            ),
            row([icon("slider.horizontal.3", 13.0, theme.muted_foreground)])
                .name("files shown")
                .hint(self.say("显示哪些文件", "Which files are shown"))
                .justify(Align::Center)
                .size(24.0, 24.0)
                .radius(6.0)
                .hover(theme.accent)
                .opens(menu(Self::tree_ways)),
        ])
        .gap(1.0)
        .pad(2.0, 8.0, 2.0, 14.0)
    }

    fn tree_list(&self, home: &Home) -> Element {
        let Some(tree) = self.side.trees.get(&home.workspace) else {
            return space();
        };
        let rows = tree.rows();
        if rows.is_empty() {
            let is_known = tree.inside.contains_key("");
            let said = if is_known {
                words(
                    self.say("文件夹是空的", "The folder is empty"),
                    13.0,
                    self.theme.muted_foreground,
                )
            } else {
                spinner(16.0)
            };
            return column([row([said])
                .justify(Align::Center)
                .pad(20.0, 12.0, 0.0, 12.0)])
            .grow();
        }
        let wanted = tree.wanted.as_ref();
        let wanted = wanted.and_then(|it| rows.iter().position(|row| row.key() == *it));
        let view = TreeView {
            theme: self.theme.clone(),
            icons: Rc::clone(&self.icons),
            home: home.clone(),
            marks: self.marks_of(home),
            ignored: Rc::clone(&tree.ignored),
            chosen: tree.chosen.clone(),
            has_keys: self.side.has_keys,
            naming: tree.naming.clone(),
            into: self.carried_into(),
            chinese: self.chinese,
            rows: Rc::clone(&rows),
        };
        let keys = Rc::clone(&rows);
        let made = list(List {
            margin: MARGIN,
            place: Some(Rc::clone(&tree.place)),
            reveal: wanted.map(|it| (tree.steps, it)),
            ..List::new(
                rows.len(),
                RowHeight::Exactly(LINE),
                move |at| keys[at].key(),
                move |at| view.row(at),
            )
        });
        column([made.name("files")])
            .key("files")
            .grow()
            .on_drop(hears(|desk: &mut Self, files: Vec<String>| {
                desk.bring_files("", &files);
            }))
            .on_menu(menu(|desk| desk.tree_menu()))
    }

    /// Taking back what was done with files, and doing it again.
    fn deed_items(&self) -> Vec<Item> {
        let can = |way: Way| self.tree().is_some_and(|it| it.deeds.can(way));
        let turn = |zh, en, way: Way, keys: &str| -> Item {
            let act = item(self.say(zh, en), move |desk| desk.turn_deed(way));
            act.enabled(can(way)).shortcut(keys).into()
        };
        vec![
            turn("撤销文件操作", "Undo File Operation", Way::Undo, "⌘Z"),
            turn("重做文件操作", "Redo File Operation", Way::Redo, "⇧⌘Z"),
        ]
    }

    /// What can be done beside the files.
    fn tree_menu(&self) -> Vec<Item> {
        let mut items = vec![
            item(self.say("新建文件", "New File"), |desk| {
                desk.name_new(Some(String::new()), false);
            })
            .symbol("doc.badge.plus")
            .into(),
            item(self.say("新建文件夹", "New Folder"), |desk| {
                desk.name_new(Some(String::new()), true);
            })
            .symbol("folder.badge.plus")
            .into(),
            Item::Line,
            item(
                self.say("重新读取文件", "Read the Files Again"),
                Self::read_tree_again,
            )
            .symbol("arrow.clockwise")
            .into(),
            item(self.say("全部折叠", "Collapse All"), Self::fold_tree)
                .symbol("rectangle.compress.vertical")
                .into(),
            Item::Line,
            item(self.say("粘贴文件", "Paste Files"), |desk| {
                desk.paste_files("");
            })
            .symbol("doc.on.clipboard")
            .into(),
        ];
        items.extend(self.deed_items());
        items.push(Item::Line);
        items.extend(self.tree_ways());
        items
    }

    pub(super) fn file_menu(&self, path: &str) -> Vec<Item> {
        let Some(home) = self.effective_home() else {
            return Vec::new();
        };
        let is_folder = self.tree().is_some_and(|it| it.is_folder(path));
        let own = || path.to_owned();
        let meant = self.meant(path);
        let whole = home.path(path);
        let mut items: Vec<Item> = Vec::new();
        if meant.len() < 2 {
            if is_folder {
                let (file, folder, shell, look) = (own(), own(), whole.clone(), own());
                items.extend([
                    item(self.say("新建文件", "New File"), move |desk| {
                        desk.name_new(Some(file.clone()), false);
                    })
                    .symbol("doc.badge.plus")
                    .into(),
                    item(self.say("新建文件夹", "New Folder"), move |desk| {
                        desk.name_new(Some(folder.clone()), true);
                    })
                    .symbol("folder.badge.plus")
                    .into(),
                    Item::Line,
                    item(
                        self.say("在这里打开终端", "Open a Terminal Here"),
                        move |desk| {
                            let group = desk
                                .workspace
                                .as_ref()
                                .and_then(|it| desk.current_group(it));
                            desk.open_terminal((group, None), Some(shell.clone()), None);
                        },
                    )
                    .symbol("terminal")
                    .into(),
                    item(
                        self.say("在这里查找…", "Search in Here…"),
                        move |desk| {
                            desk.search_in(&look);
                        },
                    )
                    .symbol("magnifyingglass")
                    .into(),
                ]);
                if home.host.is_none() {
                    let project = whole.clone();
                    let title = self.say("添加为项目", "Add as a Project");
                    let add = item(title, move |desk| desk.add_folder(project.clone()));
                    items.push(add.symbol("folder.badge.gearshape").into());
                }
            } else {
                let (open, beside) = (own(), whole.clone());
                items.extend([
                    item(self.say("打开", "Open"), move |desk| {
                        desk.open_from_tree(&open, true);
                    })
                    .symbol("doc.text")
                    .into(),
                    item(
                        self.say("在右侧打开", "Open on the Right"),
                        move |desk| {
                            desk.open_beside(&beside, "right");
                        },
                    )
                    .symbol("rectangle.split.2x1")
                    .into(),
                ]);
                if home.host.is_none() {
                    let program = whole.clone();
                    items.push(
                        item(
                            self.say("用默认程序打开", "Open with Its Own Program"),
                            move |desk| desk.open_with_its_program(&program),
                        )
                        .symbol("arrow.up.forward.app")
                        .into(),
                    );
                }
            }
            items.push(Item::Line);
            if home.host.is_some() {
                let remote_path = whole.clone();
                let target_home = home.clone();
                let file_name = split(path).1.to_owned();
                items.push(
                    item(
                        self.say("下载到本地…", "Download to Local…"),
                        move |desk| {
                            desk.download_remote_entry(
                                target_home.clone(),
                                remote_path.clone(),
                                file_name.clone(),
                                is_folder,
                            );
                        },
                    )
                    .symbol("arrow.down.circle")
                    .into(),
                );
            }
            if home.host.is_none() {
                let reveal = whole.clone();
                items.push(
                    item(self.reveal_in_files(), move |desk| {
                        desk.client.tell("shell:openInFileManager", json!(reveal));
                    })
                    .symbol("folder")
                    .into(),
                );
                let programs = self.programs();
                if !programs.is_empty() {
                    let sub: Vec<Item> = programs
                        .into_iter()
                        .map(|(label, cmd)| {
                            let target = whole.clone();
                            item(&label, move |desk| {
                                desk.client.tell(
                                    "shell:openInExternalEditor",
                                    json!({ "path": target, "command": cmd }),
                                );
                            })
                            .into()
                        })
                        .collect();
                    items.push(Item::Group {
                        title: self.say("打开于", "Open In").into(),
                        items: sub,
                    });
                }
            }
        }
        let (paths, inside) = (meant.clone(), meant.clone());
        let folder = home.clone();
        if home.host.is_none() {
            let files: Vec<String> = meant.iter().map(|it| home.path(it)).collect();
            let copy = item(self.say("拷贝文件", "Copy Files"), move |_| {
                gugugaga_kit::clipboard::write_files(&files);
            });
            items.push(copy.symbol("doc.on.doc").shortcut("⌘C").into());
        }
        let into = if is_folder {
            own()
        } else {
            split(path).0.to_owned()
        };
        let paste = item(self.say("粘贴文件", "Paste Files"), move |desk| {
            desk.paste_files(&into);
        });
        items.push(paste.symbol("doc.on.clipboard").shortcut("⌘V").into());
        items.push(
            item(self.say("复制路径", "Copy Path"), move |_| {
                let all: Vec<String> = paths.iter().map(|it| folder.path(it)).collect();
                gugugaga_kit::clipboard::write(&all.join("\n"));
            })
            .shortcut(self.keymap.of("fileExplorer.copyPath"))
            .into(),
        );
        items.push(
            item(
                self.say("复制相对路径", "Copy Relative Path"),
                move |_| {
                    gugugaga_kit::clipboard::write(&inside.join("\n"));
                },
            )
            .shortcut(self.keymap.of("fileExplorer.copyRelativePath"))
            .into(),
        );
        if self.takes_paths() {
            let (given, folder) = (meant.clone(), home.clone());
            items.push(
                item(self.say("交给 Agent", "Give to the Agent"), move |desk| {
                    let all: Vec<String> = given.iter().map(|it| folder.path(it)).collect();
                    desk.hand_over(&all);
                })
                .symbol("at")
                .into(),
            );
        }
        items.push(Item::Line);
        if meant.len() < 2 {
            let (rename, copy) = (own(), own());
            items.push(
                item(self.say("重命名…", "Rename…"), move |desk| {
                    desk.rename_file(&rename)
                })
                .symbol("pencil")
                .shortcut("↩")
                .into(),
            );
            items.push(
                item(self.say("复制一份", "Duplicate"), move |desk| {
                    desk.copy_file(&copy)
                })
                .symbol("plus.square.on.square")
                .into(),
            );
        }
        let gone = meant.clone();
        items.push(
            item(self.say("删除…", "Delete…"), move |desk| {
                desk.delete_files(&gone)
            })
            .symbol("trash")
            .shortcut(self.keymap.of("fileExplorer.delete"))
            .into(),
        );
        items.push(Item::Line);
        items.extend(self.deed_items());
        items
    }

    /// The folder in the list something is held over, and where that is to be seen.
    pub(in crate::desk) fn folder_under(&self, at: (f64, f64)) -> Option<(String, Frame)> {
        let is_shown =
            self.side_is_open() && self.side.page == Page::Files && self.searches_nothing();
        let frame = self.tree.frame("files").filter(|_| is_shown)?;
        if !crate::desk::drag::is_in(frame, at) {
            return None;
        }
        let tree = self.tree()?;
        let (rows, place) = (tree.rows(), tree.place.borrow());
        let row = place.as_ref()?.row_at(at.1 - frame.1, LINE);
        let folder = match row.and_then(|it| rows.get(it)?.entry()) {
            Some((path, true)) => path.to_owned(),
            Some((path, false)) => split(path).0.to_owned(),
            None => String::new(),
        };
        let mark = match row.filter(|_| !folder.is_empty()) {
            // The row of the folder itself, unless it is out of sight.
            Some(row) => {
                let own = rows
                    .iter()
                    .position(|it| it.entry().is_some_and(|it| it.0 == folder));
                let up = own.map_or(0, |own| row - own.min(row)) as f64;
                let within = place.as_ref()?.row_at(0.0, LINE).unwrap_or(0) as f64;
                let below = frame.1 + (row as f64 - within - up) * LINE;
                (frame.0 + 4.0, below.max(frame.1), frame.2 - 8.0, LINE)
            }
            None => frame,
        };
        Some((folder, mark))
    }
}

/// What it takes to draw the rows in sight.
struct TreeView {
    theme: Theme,
    icons: Rc<FileIcons>,
    home: Home,
    marks: Rc<super::Marks>,
    ignored: Rc<RefCell<HashSet<String>>>,
    chosen: Vec<String>,
    has_keys: bool,
    naming: Option<(Naming, String)>,
    /// The folder something is held over.
    into: Option<String>,
    chinese: bool,
    rows: Rc<Vec<Row>>,
}

impl TreeView {
    fn row(&self, at: usize) -> Element {
        let theme = &self.theme;
        let Some(shown) = self.rows.get(at) else {
            return space();
        };
        let inset = |depth: usize| 8.0 + depth as f64 * STEP;
        match shown {
            Row::New { depth, folder } => {
                let name = self.naming.as_ref().map_or("", |it| it.1.as_str());
                self.name_field(self.sign(name, *folder, false), inset(*depth))
            }
            Row::Said { text, depth, .. } => row([words(text, 12.5, theme.muted_foreground)])
                .height(LINE)
                .pad(0.0, 8.0, 0.0, 6.0 + inset(*depth)),
            Row::Entry {
                path,
                name,
                depth,
                folder,
                open,
                link,
            } => {
                let naming = self.naming.as_ref();
                let is_named = naming.is_some_and(|it| it.0 == Naming::Old(path.clone()));
                let sign = self.sign(path, *folder, *open);
                if is_named {
                    return self.name_field(sign, inset(*depth));
                }
                self.entry((path, name), sign, inset(*depth), *folder, *open, *link)
            }
        }
    }

    fn sign(&self, path: &str, folder: bool, open: bool) -> Element {
        if folder {
            self.icons.folder(&self.theme, path, open, 12.0)
        } else {
            self.icons.file(&self.theme, path, 12.0)
        }
    }

    fn entry(
        &self,
        (path, name): (&str, &str),
        sign: Element,
        inset: f64,
        folder: bool,
        open: bool,
        link: bool,
    ) -> Element {
        let theme = &self.theme;
        // What is in a folder that does not matter does not matter either.
        let is_ignored = {
            let ignored = self.ignored.borrow();
            ignored.contains(path) || ways(path).iter().any(|it| ignored.contains(it))
        };
        let mark = self.marks.of(path);
        let mark = mark.or_else(|| is_ignored.then_some(Sign::Ignored));
        let color = mark.map_or(theme.foreground, |it| it.color(theme));
        let chosen = self.chosen.iter().any(|it| it == path);
        let is_current = chosen && self.chosen.last().is_some_and(|it| it == path);
        let arrow = if open {
            "chevron.down"
        } else {
            "chevron.right"
        };
        let arrow = row([icon(arrow, 9.0, theme.muted_foreground).semibold()])
            .width(10.0)
            .justify(Align::Center)
            .opacity(if folder { 1.0 } else { 0.0 });
        let mut parts = vec![arrow, sign, words(name, 13.0, color).grow()];
        if link {
            parts.push(icon("arrow.turn.up.right", 9.0, theme.muted_foreground));
        }
        if let Some(mark) = mark.filter(|it| *it != Sign::Ignored) {
            parts.push(if folder {
                icon("circle.fill", 5.0, color.alpha(0.8))
            } else {
                words(mark.letter(), 11.0, color).medium()
            });
        }
        let what = if folder { "folder" } else { "file" };
        let whole = self.home.path(path);
        let (own, menu_of) = (path.to_owned(), path.to_owned());
        let (target, title) = (
            if folder { path } else { split(path).0 }.to_owned(),
            name.to_owned(),
        );
        let carried = if chosen {
            self.chosen.iter().map(|it| self.home.path(it)).collect()
        } else {
            vec![whole]
        };
        let title = match carried.len() {
            1 => title,
            count if self.chinese => format!("{count} 项"),
            count => format!("{count} items"),
        };
        let load = Load::Files(carried);
        let strength = if self.has_keys { 1.0 } else { 0.55 };
        let inner = row(parts)
            .name(format!("{what} {path}"))
            .gap(5.0)
            .height(LINE)
            .grow()
            .pad(0.0, 9.0, 0.0, inset)
            .radius(6.0)
            .background_if(chosen, theme.accent.alpha(strength))
            .hover(theme.accent.alpha(if chosen { 1.0 } else { 0.4 }))
            .on_click(hears(move |desk: &mut Desk, click: Click| {
                desk.click_in_tree(&own, click);
            }))
            .on_drag(hears(move |desk: &mut Desk, drag| {
                desk.carry(load.clone(), &title, drag);
            }))
            .on_menu(menu(move |desk| desk.file_menu(&menu_of)))
            .on_drop(hears(move |desk: &mut Desk, files: Vec<String>| {
                desk.bring_files(&target, &files);
            }));
        let is_target = folder && self.into.as_deref() == Some(path);
        let inner = if is_target || (is_current && self.has_keys) {
            inner.border(theme.ring.alpha(0.6))
        } else {
            inner
        };
        row([inner]).height(LINE).pad_x(4.0)
    }

    fn name_field(&self, sign: Element, inset: f64) -> Element {
        let theme = &self.theme;
        let text = self.naming.as_ref().map(|it| it.1.as_str());
        let hint = if self.chinese { "名称" } else { "Name" };
        let mut name = typed(theme, text.unwrap_or_default(), hint);
        name.focused = true;
        // The ending mostly stays as it is.
        let old = text.unwrap_or_default();
        let stem = old.rfind('.').filter(|it| *it > 0).unwrap_or(old.len());
        name.chosen = Some(0..old[..stem].encode_utf16().count());
        name.changed = Some(hears(|desk: &mut Desk, text: String| {
            if let Some((_, name)) = desk.tree_mut().and_then(|it| it.naming.as_mut()) {
                *name = text;
            }
        }));
        name.key = Some(Rc::new(|key| {
            match key {
                Key::Enter { .. } => crate::desk::enter(|desk| desk.end_naming(true)),
                Key::Escape => crate::desk::enter(|desk| desk.end_naming(false)),
                _ => return false,
            }
            true
        }));
        name.blurred = Some(hears(|desk: &mut Desk, ()| desk.end_naming(true)));
        let inner = row([row([]).width(10.0), sign, field(name).name("file name")])
            .gap(5.0)
            .height(LINE)
            .grow()
            .pad(0.0, 9.0, 0.0, inset)
            .radius(6.0)
            .border(theme.ring)
            .background(theme.background);
        row([inner]).height(LINE).pad_x(4.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str) -> Entry {
        let folder = name.ends_with('/');
        Entry {
            name: name.trim_end_matches('/').into(),
            folder,
            link: false,
        }
    }

    fn tree() -> Explorer {
        let mut tree = Explorer::default();
        tree.learn("", ["src/", "test/", "a.md"].map(entry).to_vec());
        tree.learn("src", ["desk/", "main.rs"].map(entry).to_vec());
        tree.learn("src/desk", ["mod.rs"].map(entry).to_vec());
        tree
    }

    fn shown(tree: &Explorer) -> Vec<String> {
        tree.rows().iter().map(Row::key).collect()
    }

    #[test]
    fn shows_what_is_open() {
        let mut tree = tree();
        assert_eq!(shown(&tree), ["src", "test", "a.md"]);
        tree.reveal("src/desk/mod.rs");
        let all = [
            "src",
            "src/desk",
            "src/desk/mod.rs",
            "src/main.rs",
            "test",
            "a.md",
        ];
        assert_eq!(shown(&tree), all);
        assert_eq!(tree.chosen, ["src/desk/mod.rs"]);
        // A folder that is open within one that is not is still open afterwards.
        tree.unfold("src", false);
        assert_eq!(shown(&tree), ["src", "test", "a.md"]);
        tree.unfold("src", true);
        assert_eq!(shown(&tree), all);
    }

    #[test]
    fn forgets_what_is_gone() {
        let mut tree = tree();
        tree.reveal("src/desk/mod.rs");
        tree.learn("src", ["main.rs"].map(entry).to_vec());
        assert_eq!(shown(&tree), ["src", "src/main.rs", "test", "a.md"]);
        assert!(tree.chosen.is_empty() && !tree.open.contains("src/desk"));
    }

    #[test]
    fn follows_what_is_renamed() {
        let mut tree = tree();
        tree.reveal("src/desk/mod.rs");
        tree.moved("src", "lib");
        assert_eq!(tree.chosen, ["lib/desk/mod.rs"]);
        assert!(tree.open.contains("lib") && tree.open.contains("lib/desk"));
        assert!(tree.inside.contains_key("lib/desk") && !tree.inside.contains_key("src"));
        // Only the same beginning is not enough.
        assert!(!is_within("srcs/a", "src") && is_within("src/a", "src") && is_within("a", ""));
    }

    #[test]
    fn puts_single_folders_in_one_line() {
        let mut tree = Explorer::default();
        tree.show_as(false, false, true);
        tree.learn("", ["java/", "a.md"].map(entry).to_vec());
        tree.unfold("java", true);
        tree.learn("java", ["com/"].map(entry).to_vec());
        tree.learn("java/com", ["A.java"].map(entry).to_vec());
        assert_eq!(shown(&tree), ["java/com", "java/com/A.java", "a.md"]);
        assert_eq!(tree.above("java/com/A.java").as_deref(), Some("java/com"));
        tree.unfold("java/com", false);
        assert_eq!(shown(&tree), ["java/com", "a.md"]);
        tree.learn("java", ["com/", "org/"].map(entry).to_vec());
        assert_eq!(shown(&tree), ["java", "java/com", "java/org", "a.md"]);
    }

    #[test]
    fn takes_back_what_was_done() {
        let moved = |from: &str, to: &str| Step::Moved {
            from: from.into(),
            to: to.into(),
        };
        let mut deeds = Deeds::default();
        let first = deeds.begin(Way::Do);
        deeds.note(first, moved("a", "b"));
        deeds.note(first, moved("c", "d"));
        let second = deeds.begin(Way::Do);
        deeds.note(second, Step::Came("e".into()));
        assert_eq!(deeds.turn(Way::Undo), Some(vec![Step::Came("e".into())]));
        let undo = deeds.begin(Way::Undo);
        let trash = "/trash/e".into();
        let went = Step::Went {
            path: "e".into(),
            trash,
        };
        deeds.note(undo, went.clone());
        // What was done as one goes back as one, the last step first.
        let both = vec![moved("c", "d"), moved("a", "b")];
        assert_eq!(deeds.turn(Way::Undo), Some(both.clone()));
        deeds.put_back(Way::Undo, both.clone());
        assert_eq!(deeds.turn(Way::Undo), Some(both));
        assert!(!deeds.can(Way::Undo) && deeds.can(Way::Redo));
        assert_eq!(deeds.turn(Way::Redo), Some(vec![went.clone()]));
        deeds.put_back(Way::Redo, vec![went]);
        // Nothing can be done again after something new.
        let third = deeds.begin(Way::Do);
        deeds.note(third, Step::Came("f".into()));
        assert!(deeds.can(Way::Undo) && !deeds.can(Way::Redo));
    }

    #[test]
    fn chooses_several() {
        let mut tree = tree();
        tree.unfold("src", true);
        tree.choose("src", false, false);
        tree.choose("test", false, true);
        assert_eq!(tree.chosen, ["src", "src/desk", "src/main.rs", "test"]);
        // What is in a chosen folder goes along with it.
        assert_eq!(outermost(&tree.chosen), ["src", "test"]);
        tree.choose("src/desk", true, false);
        tree.choose("a.md", true, false);
        assert_eq!(tree.chosen, ["src", "src/main.rs", "test", "a.md"]);
        tree.step(-1, false);
        assert_eq!(tree.chosen, ["test"]);
        tree.step(isize::MAX / 2, false);
        assert_eq!(tree.chosen, ["a.md"]);
        tree.step(isize::MIN / 2, false);
        assert_eq!(tree.chosen, ["src"]);
        assert_eq!(tree.target(), "src");
        tree.choose("a.md", false, false);
        assert_eq!(tree.target(), "");
    }
}
