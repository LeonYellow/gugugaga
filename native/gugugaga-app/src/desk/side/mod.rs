//! The panel on the right: the files of the workspace the user is in, what changed in them, and what
//! became of its branch.

mod changes;
mod changes_page;
mod explorer;
mod history;
mod repo;
mod search;
mod workspace_hub;

use gugugaga_kit::element::*;
use serde_json::{json, Value};
use std::collections::HashMap;

use super::home::Home;
use super::keys::Chord;
use super::model::Split;
use super::parts::*;
use super::sidebar::HEADER;
use super::Desk;
use explorer::Explorer;
pub use history::Commit;
pub use repo::{Area, Change, Marks, Repo, Sign};
use search::Search;

const NARROWEST: f64 = 240.0;
const WIDEST: f64 = 760.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Files,
    Changes,
    Delivered,
}

impl Page {
    const ALL: [Self; 3] = [Self::Files, Self::Changes, Self::Delivered];

    /// What it is remembered by.
    fn id(self) -> &'static str {
        match self {
            Self::Files => "explorer",
            Self::Changes => "source-control",
            Self::Delivered => "delivered",
        }
    }
}

pub struct Side {
    /// On a narrow window, a deliberate request to see files temporarily replaces
    /// the project sidebar. Never save this as a change of the user's layout.
    pub(super) prefer_panel: bool,
    pub shown: bool,
    pub width: f64,
    from: Option<f64>,
    pub page: Page,
    /// The folder whose changes are heard of.
    watched: Option<Home>,
    trees: HashMap<String, Explorer>,
    /// Whether files whose names begin with a dot are listed, by workspace.
    dotfiles: HashMap<String, bool>,
    /// Folders with nothing but another one in them take a line of their own.
    parts_folders: bool,
    search: Search,
    /// What git says, by the folder it was asked about.
    repos: HashMap<String, Repo>,
    /// Which repository is shown of a workspace that has several.
    pub repo_in: HashMap<String, String>,
    /// What the user is doing in each of them.
    work: HashMap<String, changes::Work>,
    /// The row the pointer is on, which offers what can be done with it.
    hovered: Option<String>,
    /// The keyboard is in the message to commit with.
    pub writes_message: bool,
    /// Arrows move in the list of files, and not in what has the keyboard otherwise.
    pub has_keys: bool,
    /// Batch 5 Deliverables Gallery & Per-Turn Change Log state.
    pub hub: workspace_hub::WorkspaceHubState,
}

impl Default for Side {
    fn default() -> Self {
        Self {
            prefer_panel: false,
            shown: true,
            width: 320.0,
            from: None,
            page: Page::default(),
            watched: None,
            trees: HashMap::new(),
            dotfiles: HashMap::new(),
            parts_folders: false,
            search: Search::default(),
            repos: HashMap::new(),
            repo_in: HashMap::new(),
            work: HashMap::new(),
            hovered: None,
            writes_message: false,
            has_keys: false,
            hub: workspace_hub::WorkspaceHubState::default(),
        }
    }
}

impl Side {
    /// Takes over what it was when the app ended.
    pub fn restore(&mut self, ui: &Value) {
        self.shown = ui["rightSidebarOpen"] != false;
        if let Some(width) = ui["rightSidebarWidth"].as_f64() {
            self.width = width.clamp(NARROWEST, WIDEST);
        }
        let dotfiles = ui["showDotfilesByWorktree"].clone();
        self.dotfiles = serde_json::from_value(dotfiles).unwrap_or_default();
        self.parts_folders = ui["desk"]["partsFolders"] == true;
        let page = ui["desk"]["sidePage"].as_str();
        let known = Page::ALL.into_iter().find(|it| Some(it.id()) == page);
        self.page = known.unwrap_or_default();
    }

    /// The same, to be kept.
    pub fn keep(&self, ui: &mut Value) {
        ui["rightSidebarOpen"] = json!(self.shown);
        ui["rightSidebarWidth"] = json!(self.width);
        ui["desk"]["sidePage"] = json!(self.page.id());
        ui["desk"]["partsFolders"] = json!(self.parts_folders);
        ui["showDotfilesByWorktree"] = json!(self.dotfiles);
    }

    fn hides_dotfiles(&self, workspace: &str) -> bool {
        self.dotfiles.get(workspace) == Some(&false)
    }
}

/// The group in the top right corner.
pub fn corner(split: &Split) -> &str {
    match split {
        Split::One(id) => id,
        Split::Two {
            across: true,
            second,
            ..
        } => corner(second),
        Split::Two { first, .. } => corner(first),
    }
}

impl Desk {
    /// Keep a readable conversation between the two resizable panels. Stored widths
    /// are only preferences: resizing the window back restores both of them.
    pub(super) fn sidebar_span(&self) -> f64 {
        if self.sidebar_hidden || self.mode == super::Mode::Settings {
            return 0.0;
        }
        if self.side.prefer_panel
            && self.side.shown
            && self.panels_compete()
            && self.effective_home().is_some()
        {
            return 0.0;
        }
        self.sidebar_width
            .min((self.size.width - 396.0).max(super::sidebar::NARROWEST))
            + 1.0
    }

    fn panels_compete(&self) -> bool {
        !self.sidebar_hidden && self.size.width < self.sidebar_width + self.side.width + 416.0
    }

    pub(super) fn side_width(&self) -> f64 {
        if !self.side_is_open() {
            return 0.0;
        }
        self.side
            .width
            .min((self.size.width - self.sidebar_span() - 382.0).max(NARROWEST))
            + 1.0
    }

    pub(super) fn side_is_open(&self) -> bool {
        self.side.shown
            && (!self.panels_compete() || self.side.prefer_panel)
            && self.effective_home().is_some()
    }

    pub(super) fn toggle_side(&mut self) {
        self.side.shown = !self.side_is_open();
        self.side.prefer_panel = self.side.shown && self.panels_compete();
        if !self.side.shown && self.side.has_keys {
            self.leave_tree();
        }
        self.remember();
    }

    /// Shows a page of the panel, or hides the panel when it is there already.
    pub(super) fn toggle_side_page(&mut self, page: Page) {
        if self.side_is_open() && self.side.page == page {
            return self.toggle_side();
        }
        self.show_side_page(page);
    }

    pub(super) fn show_side_page(&mut self, page: Page) {
        self.side.prefer_panel = self.panels_compete();
        (self.side.shown, self.side.page) = (true, page);
        self.remember();
    }

    pub(super) fn show_changes(&mut self) {
        self.toggle_side_page(Page::Changes);
    }

    /// Gives the keyboard to the list of files, wherever it was before.
    pub(super) fn show_tree(&mut self) {
        if self.side.has_keys {
            return self.toggle_side();
        }
        self.show_side_page(Page::Files);
        self.end_file_search();
        self.take_tree_keys();
    }

    /// Follows the folder of the active workspace (or bound global chat), while anything of it is shown.
    pub(super) fn follow_side(&mut self) {
        let home = self.effective_home();
        let wanted = home.clone().filter(|_| self.side_is_open());
        let watched = self.side.watched.as_ref().map(|it| &it.folder);
        if watched != wanted.as_ref().map(|it| &it.folder) {
            if let Some(before) = self.side.watched.take() {
                let request = before.about(json!({ "worktreePath": before.folder }));
                self.client.tell("fs:unwatchWorktree", request);
                if before.workspace == crate::backend::chat::GLOBAL_WORKSPACE {
                    self.side.trees.remove(&before.workspace);
                }
            }
            if let Some(home) = &wanted {
                let request = home.about(json!({ "worktreePath": home.folder }));
                self.client.tell("fs:watchWorktree", request);
                // What happened there while nobody looked is not known.
                if let Some(tree) = self.side.trees.get_mut(&home.workspace) {
                    tree.doubt_all();
                }
            }
            self.side.watched = wanted.clone();
        }
        let global_active = wanted
            .as_ref()
            .is_some_and(|w| w.workspace == crate::backend::chat::GLOBAL_WORKSPACE);
        let known: Vec<String> = self.side.trees.keys().cloned().collect();
        for workspace in known {
            let keep_global = workspace == crate::backend::chat::GLOBAL_WORKSPACE && global_active;
            if !keep_global && self.home_of(&workspace).is_none() && self.settled {
                self.side.trees.remove(&workspace);
            }
        }
        if let Some(home) = wanted {
            if let Some(home) = self.repo_home(&home) {
                self.follow_repo(&home);
                if self.is_on_changes() {
                    self.follow_changes(&home);
                }
            }
            if self.side.page == Page::Files {
                self.follow_tree(&home);
                self.follow_file_search(&home);
            }
        }
        let hides_ignored = self.settings["showGitIgnoredFiles"] == false;
        let compact = !self.side.parts_folders;
        let dotfiles = &self.side.dotfiles;
        for (workspace, tree) in &mut self.side.trees {
            let hides_dotfiles = dotfiles.get(workspace) == Some(&false);
            tree.show_as(hides_dotfiles, hides_ignored, compact);
        }
    }

    /// Files of a folder that is watched have changed.
    pub(super) fn hear_files(&mut self, news: &Value) {
        for change in news.as_array().into_iter().flatten() {
            let folder = change["worktreePath"].as_str().unwrap_or_default();
            let home = self.side.watched.clone().filter(|it| it.folder == folder);
            if let Some(home) = home {
                let events = change["events"].as_array().cloned().unwrap_or_default();
                self.tree_changed(&home, &events);
                self.search_again(&home, &events);
                if let Some(home) = self.repo_home(&home) {
                    self.files_touched(&home, &events);
                    self.look_at_repo(&home);
                }
            }
        }
    }

    // ---- what it looks like ----

    pub(super) fn side_panel(&self) -> Option<Element> {
        let theme = &self.theme;
        let home = self.effective_home().filter(|_| self.side_is_open())?;
        let content = match self.side.page {
            Page::Files => self.files_page(&home),
            Page::Changes => self.changes_page(&home),
            Page::Delivered => self.delivered_page(&home),
        };
        let tab = |page: Page, zh, en, id: &str| {
            let shown = self.side.page == page;
            let title = self.say(zh, en);
            let color = if shown {
                theme.foreground
            } else {
                theme.muted_foreground
            };
            let keys = self.keymap.of(id);
            let count = match page {
                Page::Changes => self.changes_count(&home),
                _ => 0,
            };
            let mut parts = vec![words(title, 12.0, color).medium()];
            if count > 0 {
                parts.push(words(count.to_string(), 10.5, theme.muted_foreground));
            }
            row(parts)
                .name(format!("page {title}"))
                .hint(format!("{title} {keys}").trim_end().to_owned())
                .gap(4.0)
                .height(26.0)
                .pad_x(6.0)
                .radius(7.0)
                .background_if(shown, theme.sidebar_accent)
                .hover(theme.sidebar_accent)
                .on_click(on(move |desk| desk.show_side_page(page)))
        };
        let tabs = sideways([
            tab(Page::Files, "文件", "Files", "sidebar.explorer.toggle"),
            tab(
                Page::Changes,
                "改动",
                "Changes",
                "sidebar.sourceControl.toggle",
            ),
            tab(Page::Delivered, "产物", "Deliverables", ""),
        ])
        .gap(2.0)
        .align(Align::Center)
        .grow();
        let top = row([tabs, self.side_button("收起右侧栏", "Hide the panel")])
            .height(HEADER)
            .gap(4.0)
            .pad_x(6.0)
            .drags_window();
        let panel = column([top, content.grow()])
            .key("side")
            .name("side")
            .width((self.side_width() - 1.0).max(0.0))
            .background(theme.sidebar);
        Some(panel)
    }

    pub(super) fn side_button(&self, zh: &'static str, en: &'static str) -> Element {
        symbol(
            &self.theme,
            "sidebar.right",
            self.say(zh, en),
            on(Self::toggle_side),
        )
    }

    /// The line between the panel and the rest, by which it gets wider.
    pub(super) fn side_edge(&self) -> Element {
        let width = self.side_width() - 1.0;
        row([upright_line(self.theme.border)])
            .key("side edge")
            .name("side edge")
            .width(1.0)
            .stretch()
            .cursor(Cursor::ResizeColumns)
            .on_drag(hears(move |desk: &mut Self, drag: Drag| {
                let from = *desk.side.from.get_or_insert(width);
                let cap = (desk.size.width - desk.sidebar_span() - 418.0).clamp(NARROWEST, WIDEST);
                desk.side.width = (from - drag.x).clamp(NARROWEST, cap);
                if drag.ended {
                    desk.side.from = None;
                    desk.remember();
                }
            }))
    }

    /// A key without Command while the list of files listens.
    pub(super) fn take_side_key(&mut self, chord: &Chord) -> bool {
        let is_theirs = self.side.has_keys && self.side_is_open() && !self.is_covered();
        if !is_theirs || chord.command || chord.control || chord.option {
            return false;
        }
        let Some(act) = self.tree_key(chord) else {
            return false;
        };
        super::enter(act);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_corner() {
        let one = |id: &str| Box::new(Split::One(id.into()));
        let two = |across, first, second| Split::Two {
            across,
            first,
            second,
            ratio: 0.5,
        };
        assert_eq!(corner(&Split::One("a".into())), "a");
        assert_eq!(corner(&two(true, one("a"), one("b"))), "b");
        assert_eq!(corner(&two(false, one("a"), one("b"))), "a");
        let right = Box::new(two(false, one("b"), one("c")));
        assert_eq!(corner(&two(true, one("a"), right)), "b");
    }

    #[test]
    fn remembers_what_it_was() {
        let mut side = Side::default();
        side.restore(&json!({
            "rightSidebarOpen": false, "rightSidebarWidth": 9000, "desk": { "sidePage": "delivered" },
        }));
        assert_eq!(
            (side.shown, side.width, side.page),
            (false, WIDEST, Page::Delivered)
        );
        let mut ui = json!({ "desk": {} });
        side.keep(&mut ui);
        assert_eq!(ui["desk"]["sidePage"], "delivered");
        side.restore(&json!({}));
        assert_eq!((side.shown, side.page), (true, Page::Files));
    }
}
