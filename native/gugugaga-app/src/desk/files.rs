//! Goes to a file by a few letters of its name. ⌘P opens the palette with these instead of
//! everything else.

use gugugaga_kit::editor::Spot;
use serde_json::json;
use std::rc::Rc;

use super::palette::{fit, Goal, Palette};
use super::tabs::Place;
use super::Desk;
use crate::backend::new_id;
use crate::host::percent_decode;

/// How many files are offered.
const SHOWN: usize = 50;

/// Where something is within a folder, if it is in there.
pub fn within<'a>(path: &'a str, folder: &str) -> Option<&'a str> {
    let rest = path.strip_prefix(folder.trim_end_matches('/'))?;
    rest.strip_prefix('/').filter(|_| !folder.is_empty())
}

/// How a file is opened.
#[derive(Default)]
pub struct Opening {
    pub place: Place,
    /// The next one that is only looked at takes its place.
    pub preview: bool,
    /// The keyboard stays where it is.
    pub quiet: bool,
    pub spot: Option<Spot>,
}

/// The place in a file a link leads to, as `a.rs:12:5` or `a.rs#L12`.
pub fn linked_spot(link: &str) -> Option<Spot> {
    let number = |it: &str| it.parse::<usize>().ok().filter(|it| *it > 0);
    let spot = |line, column| Spot {
        line,
        column,
        length: 0,
    };
    if let Some((_, heading)) = link.split_once('#') {
        let line = heading.strip_prefix('L')?.split(['-', 'C']).next()?;
        return Some(spot(number(line)?, 1));
    }
    let mut parts = link.rsplit(':');
    let (last, before) = (number(parts.next()?)?, parts.next()?);
    match number(before) {
        Some(line) => Some(spot(line, last)),
        None => Some(spot(last, 1)),
    }
}

/// The file a link leads to, without the line or the heading that may be named with it.
pub fn linked(link: &str) -> String {
    let path = link.strip_prefix("file://").unwrap_or(link);
    let path = path.split('#').next().unwrap_or(path);
    let mut path = path.strip_prefix("./").unwrap_or(path);
    let is_number = |it: &str| !it.is_empty() && it.bytes().all(|it| it.is_ascii_digit());
    while let Some((file, _)) = path.rsplit_once(':').filter(|it| is_number(it.1)) {
        path = file;
    }
    percent_decode(path)
}

struct File {
    path: String,
    /// In small letters, and where its own name begins.
    small: String,
    name: usize,
}

/// The files of a workspace, and which of them fit what was typed.
#[derive(Default)]
pub struct Files {
    folder: String,
    all: Vec<File>,
    fitting: Vec<usize>,
    spot: Option<Spot>,
    pub loading: bool,
}

impl Files {
    pub fn new(folder: &str, paths: Vec<String>) -> Self {
        let all = paths.into_iter().map(|path| {
            let small = path.to_lowercase();
            let name = small.rfind('/').map_or(0, |it| it + 1);
            File { path, small, name }
        });
        Self {
            folder: folder.to_owned(),
            all: all.collect(),
            fitting: Vec::new(),
            spot: None,
            loading: false,
        }
    }

    /// Finds the best ones for what was typed. Accepts `file:line[:col]` suffixes.
    pub fn look_for(&mut self, text: &str) {
        let trimmed = text.trim();
        self.spot = linked_spot(trimmed);
        let query = if self.spot.is_some() {
            linked(trimmed)
        } else {
            trimmed.to_owned()
        };
        self.fitting = self.places(&query, SHOWN);
    }

    /// The places of those that fit, best first; the shorter of two that fit alike.
    fn places(&self, text: &str, count: usize) -> Vec<usize> {
        let typed: Vec<String> = text
            .to_lowercase()
            .split_whitespace()
            .map(Into::into)
            .collect();
        if typed.is_empty() {
            return Vec::new();
        }
        let mut found: Vec<(u32, usize)> = self
            .all
            .iter()
            .enumerate()
            .filter_map(|(at, it)| Some((fit(&typed, &it.small[it.name..], &it.small)?, at)))
            .collect();
        let better = |it: &(u32, usize)| {
            let path = &self.all[it.1].path;
            (std::cmp::Reverse(it.0), path.len(), path.clone())
        };
        if found.len() > count {
            found.select_nth_unstable_by_key(count, better);
            found.truncate(count);
        }
        found.sort_by_key(better);
        found.into_iter().map(|it| it.1).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// The best ones for a few letters. Before there are any, those that lie least deep.
    pub fn best(&self, text: &str, count: usize) -> Vec<String> {
        if text.is_empty() {
            let mut all: Vec<&File> = self.all.iter().collect();
            all.sort_by_key(|it| (it.path.matches('/').count(), it.path.clone()));
            return all.iter().take(count).map(|it| it.path.clone()).collect();
        }
        let places = self.places(text, count).into_iter();
        places.map(|at| self.all[at].path.clone()).collect()
    }

    fn found(&self) -> impl Iterator<Item = &str> {
        self.fitting.iter().map(|at| self.all[*at].path.as_str())
    }
}

/// What the web interface calls the language of a file.
pub fn language(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or_default() {
        "rs" => "rust",
        "ts" | "tsx" | "mts" | "cts" => "typescript",
        "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "json" | "jsonc" => "json",
        "md" | "mdx" | "markdown" => "markdown",
        "py" => "python",
        "go" => "go",
        "java" => "java",
        "kt" => "kotlin",
        "swift" => "swift",
        "c" | "h" => "c",
        "cc" | "cpp" | "hpp" => "cpp",
        "cs" => "csharp",
        "rb" => "ruby",
        "php" => "php",
        "sh" | "bash" | "zsh" => "shell",
        "yml" | "yaml" => "yaml",
        "toml" | "ini" => "ini",
        "html" | "htm" => "html",
        "css" => "css",
        "scss" => "scss",
        "less" => "less",
        "sql" => "sql",
        "xml" | "svg" => "xml",
        _ => "plaintext",
    }
}

impl Desk {
    /// Offers the files of the current workspace.
    pub(super) fn open_files(&mut self) {
        self.offer_files(|_| true, "");
    }

    pub(super) fn open_files_with_query(&mut self, query: &str) {
        self.offer_files(|_| true, query);
    }

    pub(super) fn open_markdown_files(&mut self) {
        self.offer_files(super::editor::is_markdown, "");
    }

    fn offer_files(&mut self, fits: fn(&str) -> bool, initial: &str) {
        if initial.is_empty() && self.palette.as_ref().is_some_and(Palette::shows_files) {
            return self.uncover();
        }
        let Some(home) = self.here() else { return };
        let folder = home.folder.clone();
        self.uncover();
        self.palette = Some(
            Palette::of_files(Files {
                loading: true,
                ..Files::default()
            })
            .with_query(initial.to_owned()),
        );
        let request = home.about(json!({ "rootPath": folder }));
        self.client
            .ask("fs:listFiles", vec![request], move |desk, found| {
                let Some(palette) = desk.palette.as_mut().filter(|it| it.shows_files()) else {
                    return;
                };
                let paths = found.unwrap_or_default();
                let mut paths: Vec<String> = serde_json::from_value(paths).unwrap_or_default();
                paths.retain(|it| fits(it));
                palette.take_files(Files::new(&folder, paths));
            });
    }

    /// The files that fit, or before anything is typed MRU files then open tabs.
    pub(super) fn file_goals(&self, files: &Files, typed: bool) -> Vec<Goal> {
        let theme = &self.theme;
        let open = self.workspace.as_ref().and_then(|it| self.rooms.get(it));
        let open = open.into_iter().flat_map(|room| {
            let tabs = room.groups.iter().flat_map(|it| &it.1);
            tabs.filter_map(|id| room.tabs.get(id))
                .filter(|it| it.kind == "editor")
                .filter_map(|it| within(&it.entity, &files.folder))
        });
        let shown: Vec<&str> = if typed {
            files.found().collect()
        } else {
            let mut mru: Vec<&str> = self
                .nav
                .recent_files
                .iter()
                .filter_map(|p| within(p, &files.folder))
                .collect();
            for p in open {
                if !mru.contains(&p) {
                    mru.push(p);
                }
            }
            if mru.is_empty() {
                files.all.iter().take(20).map(|f| f.path.as_str()).collect()
            } else {
                mru
            }
        };
        let spot = typed.then_some(files.spot).flatten();
        shown
            .into_iter()
            .map(|path| {
                let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
                let whole = format!("{}/{path}", files.folder);
                let tail = match spot {
                    Some(Spot { line, column, .. }) if column > 1 => format!(":{line}:{column}"),
                    Some(Spot { line, .. }) => format!(":{line}"),
                    None => String::new(),
                };
                Goal {
                    key: format!("file-{path}"),
                    sign: self.icons.file(theme, path, 13.0),
                    title: name.to_owned(),
                    detail: folder.to_owned(),
                    words: String::new(),
                    tail,
                    go: Rc::new(move |desk| {
                        desk.open_document(
                            &whole,
                            Opening {
                                spot,
                                ..Opening::default()
                            },
                        )
                    }),
                }
            })
            .collect()
    }

    /// Shows a file in a tab of the current group.
    pub(super) fn open_file(&mut self, path: &str) {
        self.open_document(path, Opening::default());
    }

    pub(super) fn open_file_at(&mut self, path: &str, place: Place) {
        let opening = Opening {
            place,
            ..Opening::default()
        };
        self.open_document(path, opening);
    }

    /// The tab of a file in the current workspace, and the group that is in.
    pub(super) fn file_tab(&self, path: &str) -> Option<(String, String)> {
        let room = self.rooms.get(self.workspace.as_deref()?)?;
        let mut tabs = room.tabs.values();
        let tab = tabs.find(|it| it.kind == "editor" && it.entity == path)?;
        Some((room.group_of(&tab.id)?.to_owned(), tab.id.clone()))
    }

    /// Goes to the tab of a file, or opens one. Says which one that is.
    pub(super) fn open_file_tab(&mut self, path: &str, opening: Opening) -> Option<String> {
        self.record_recent_file(path);
        let workspace = self.workspace.clone()?;
        let keys = self.side.has_keys;
        if let Some((group, tab)) = self.file_tab(path) {
            if !opening.preview {
                self.keep_tab(path);
            }
            let is_shown = self.shown_tab(&workspace, &group).map(|it| &it.id) == Some(&tab);
            if !is_shown || !opening.quiet {
                self.show_tab(&group, &tab);
            }
            if opening.quiet {
                (self.focus_wanted, self.side.has_keys) = (None, keys);
            }
            return Some(tab);
        }
        let folder = self.here().map(|it| it.folder);
        let relative = within(path, folder.as_deref().unwrap_or_default()).unwrap_or(path);
        let (group, at) = opening.place;
        let group = group.or_else(|| self.current_group(&workspace));
        let previews = self.settings["editorPreviewTabsEnabled"] != false;
        let tab = new_id();
        let command = json!({
            "type": "openEditorTab", "workspace": workspace, "tabId": tab, "fileId": path,
            "contentType": "editor", "groupId": group, "index": at,
            "preview": opening.preview && previews, "dirtyTabIds": self.unsaved_tabs(&workspace),
            "file": { "filePath": path, "relativePath": relative, "language": language(path) },
        });
        self.wanted = Some(tab.clone());
        self.wanted_quietly = opening.quiet;
        self.command(command);
        Some(tab)
    }

    /// Opens files from another program. A folder is for the sidebar.
    pub(super) fn open_dropped(&mut self, group: &str, files: Vec<String>) {
        if self.here().is_some_and(|it| it.host.is_some()) {
            return self.complain(self.say(
                "这个工作区在别的电脑上，先把文件拖进它的文件树",
                "This workspace is on another computer. Drop the files on its file tree first",
            ));
        }
        let group = group.to_owned();
        self.aside(
            move |_| {
                let files = files.into_iter();
                files.partition(|it| std::path::Path::new(it).is_file())
            },
            move |desk, (files, folders): (Vec<String>, Vec<String>)| {
                if files.is_empty() && !folders.is_empty() {
                    let said = desk.say(
                        "拖到左侧栏，可以把文件夹加成项目",
                        "Drop a folder on the sidebar to add it as a project",
                    );
                    desk.tell(said.into(), None);
                }
                for path in files {
                    let place = (Some(group.clone()), None);
                    let opening = Opening {
                        place,
                        ..Opening::default()
                    };
                    desk.open_document(&path, opening);
                }
            },
        );
    }

    /// Opens a file in a group of its own beside the current one.
    pub(super) fn open_beside(&mut self, path: &str, direction: &str) {
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        let group = self.current_group(&workspace);
        let before = self.file_tab(path);
        let tab = match &before {
            Some((_, tab)) => Some(tab.clone()),
            None => self.open_file_tab(path, Opening::default()),
        };
        let room = self.rooms.get(&workspace);
        let others = room.zip(group.as_ref()).map(|(room, group)| {
            let tabs = room.tabs_of(group).iter();
            tabs.filter(|it| Some(*it) != tab.as_ref()).count()
        });
        if others.unwrap_or(0) > 0 {
            self.wanted = tab.clone();
            self.command(json!({
                "type": "splitGroup", "workspace": workspace, "tabId": tab,
                "besideGroupId": group, "direction": direction,
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_where_files_are() {
        assert_eq!(within("/w/demo/src/a.rs", "/w/demo"), Some("src/a.rs"));
        assert_eq!(within("/w/demo/a.rs", "/w/demo/"), Some("a.rs"));
        assert_eq!(within("/w/demo2/a.rs", "/w/demo"), None);
        assert_eq!(within("/w/demo", "/w/demo"), None);
        assert_eq!(within("/a.rs", ""), None);
        assert_eq!(linked("file:///w/a%20b.md#top"), "/w/a b.md");
        assert_eq!(linked("./src/a.rs:12:5"), "src/a.rs");
        assert_eq!(linked("src/a.rs#L12"), "src/a.rs");
        assert_eq!(linked("song.mp3"), "song.mp3");
        assert_eq!(linked("docs/2024"), "docs/2024");
        let spot = |link: &str| linked_spot(link).map(|it| (it.line, it.column));
        assert_eq!(spot("src/a.rs:12:5"), Some((12, 5)));
        assert_eq!(spot("/w/a.rs:12"), Some((12, 1)));
        assert_eq!(spot("a.rs#L12-L20"), Some((12, 1)));
        assert_eq!(spot("a.md#top"), None);
        assert_eq!((spot("a.rs"), spot("docs/2024")), (None, None));
        let mut files = Files::new("/w/demo", vec!["src/main.rs".into(), "README.md".into()]);
        files.look_for("main.rs:42:7");
        assert_eq!(files.found().collect::<Vec<_>>(), vec!["src/main.rs"]);
        assert_eq!(files.spot.map(|s| (s.line, s.column)), Some((42, 7)));
    }

    #[test]
    fn finds_files_by_a_few_letters() {
        let paths = [
            "src/main.rs",
            "src/desk/mod.rs",
            "docs/main-page.md",
            "README.md",
            "native/domain/readme.txt",
        ];
        let mut files = Files::new("/x", paths.map(Into::into).to_vec());
        let mut found = |text: &str| {
            files.look_for(text);
            files.found().map(Into::into).collect::<Vec<String>>()
        };
        assert_eq!(found("main")[..2], ["src/main.rs", "docs/main-page.md"]);
        assert_eq!(found("desk mod"), ["src/desk/mod.rs"]);
        assert_eq!(found("ReadMe")[0], "README.md");
        assert_eq!(found("desk/mod"), ["src/desk/mod.rs"]);
        assert!(found("").is_empty() && found("nothing here").is_empty());
        assert_eq!(language("a/b.tsx"), "typescript");
        assert_eq!(language("Makefile"), "plaintext");
    }
}
