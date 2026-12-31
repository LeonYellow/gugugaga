//! The files that are open: how they are read, changed and saved, and what happens to them on the
//! disk meanwhile.

mod advice;
pub(super) mod block_doc;
mod clash;
mod complete;
mod csv;
mod image;
mod markdown;
mod media;
mod mermaid;
pub(super) mod multitable;
mod nav;
mod notebook;
mod page;
mod pdf;
pub(super) mod review_loop;
pub(super) mod seek;
pub(super) mod stage_docs;
mod symbols;
mod tidy;

pub use self::csv::{is_csv, CsvMode, CsvState};
pub use self::image::{is_svg, ImageState, SvgMode};
pub use self::markdown::{DiagramEntry, MdFormat, MdMode, MdState, MdTemplate};
pub use self::mermaid::{is_mermaid, MermaidMode, MermaidState};
pub use self::multitable::is_multitable;
pub use self::nav::EditorNav;
pub use self::notebook::{is_notebook, NbMode, NotebookState};
pub use self::pdf::is_pdf;
pub use self::review_loop::ReviewLoopState;
pub use self::stage_docs::DocStageState;

use gugugaga_kit::editor::{Editor, Listener, Look, Mark, Spot, Stay};
use gugugaga_kit::list::Place;
use gugugaga_kit::markdown::Block;
use gugugaga_kit::native::Native;
use gugugaga_kit::thumb::Thumb;
use serde_json::{json, Value};
use similar::{DiffOp, TextDiff};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

pub use self::advice::Advice;
use self::clash::Clash;
use super::chat::quotes::{place, Quote};
use super::files::Opening;
use super::home::{split, Home};
use super::model::Tab;
use super::parts::on;
use super::seeking::Seek;
use super::sidebar::since;
use super::Desk;
use crate::backend::{now as now_ms, signature};

/// How large letters are until the user chooses a size.
pub const LETTERS: f64 = 13.0;
/// Larger files are only read, and without colours.
const LARGE: usize = 5 << 20;
/// So many files that nobody looks at right now stay ready, so that going back takes no time and
/// what was done can still be taken back.
const READY: usize = 6;
/// Whoever is typing does not need to know yet.
const PAUSE: Duration = Duration::from_millis(250);
/// Of longer texts nobody is told which lines changed.
const COMPARED: usize = 2 << 20;

/// What there is of a file.
enum Content {
    /// It is not there yet.
    Waiting,
    /// Its text, as long as nobody writes in it.
    Text(String),
    Editor(Rc<Editor>),
    Picture(Option<Rc<Thumb>>),
    Pdf(pdf::PdfState),
    Media(media::MediaState),
    /// Nothing one could read, and how large it is.
    Other(u64),
    Refused(String),
}

/// What happened to the file while the user was changing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Trouble {
    Changed,
    Gone,
    /// Saving would change more than the user did.
    Encoding,
}

type DeskTask = Box<dyn FnOnce(&mut Desk) + Send>;
type SaveDone = Box<dyn FnOnce(&mut Desk, bool) + Send>;

pub struct Document {
    id: u64,
    pub home: Home,
    /// Its whole path.
    pub path: String,
    content: Content,
    asked: bool,
    /// What the disk held when it was read or saved last, in the backend's words.
    on_disk: String,
    /// The same of the text as it is written here.
    clean: String,
    pub unsaved: bool,
    saving: bool,
    /// What waits until it is saved.
    queue: Vec<DeskTask>,
    /// Its formatter failed the last time.
    unformatted: bool,
    /// Whether its lines end as those of Windows. A text of one line does not say.
    windows_lines: Option<bool>,
    /// Too large to be changed.
    large: bool,
    trouble: Option<Trouble>,
    watched: bool,
    stay: Option<Stay>,
    goal: Option<Spot>,
    pub(super) seek: Option<Seek>,
    /// Shows what the text means and not how it is written.
    pub reads: bool,
    pub(super) md_mode: MdMode,
    pub(super) frontmatter: Option<Vec<(String, String)>>,
    pub(super) headings: Vec<markdown::Heading>,
    pub(super) active_heading: usize,
    pub(super) reveal_step: u64,
    pub(super) reveal_block: Option<(u64, usize)>,
    pub(super) show_toc: bool,
    pub(super) show_frontmatter: bool,
    pub(super) show_notes: bool,
    pub(super) csv: Option<CsvState>,
    pub(super) notebook: Option<NotebookState>,
    pub(super) image: ImageState,
    pub(super) mermaid: MermaidState,
    blocks: Option<Rc<Vec<Block>>>,
    place: Rc<RefCell<Option<Place>>>,
    /// The text of the last commit, and which commit that is.
    before: Option<(Option<String>, Arc<str>)>,
    asked_before: bool,
    /// Rises whenever its text changes.
    pub(super) round: u64,
    /// What changed since the last commit is shown between its lines.
    pub(super) contrast: bool,
    clashes: Rc<Vec<Clash>>,
    /// There were some once, so that none are left when there are none now.
    had_clashes: bool,
    /// Who said last what stands between its lines, and of which round.
    pub(super) dressed: Option<(String, u64)>,
    /// When the user was in it last.
    used: u64,
    caret_line: usize,
    pub(super) vim: Option<gugugaga_kit::editor::VimState>,
    pub(super) problems: Vec<gugugaga_kit::editor::Problem>,
}

/// What a language is called by the name of a file in it. What a plugin brings comes first.
pub fn language(path: &str, text: &str) -> String {
    if let Some(offered) = gugugaga_kit::code::offered(path) {
        return offered;
    }
    let name = split(path).1.to_lowercase();
    if let Some((_, ending)) = name.rsplit_once('.').filter(|it| !it.0.is_empty()) {
        return ending.to_owned();
    }
    let first = text.lines().next().filter(|it| it.starts_with("#!"));
    let known = ["python", "node", "ruby", "bash", "zsh", "sh"];
    let by_first = first.and_then(|it| known.into_iter().find(|name| it.contains(name)));
    match by_first {
        Some(language) => language.to_owned(),
        None if name.starts_with('.') => "sh".into(),
        None => name,
    }
}

pub fn is_markdown(path: &str) -> bool {
    let ending = path.rsplit('.').next().unwrap_or_default().to_lowercase();
    matches!(ending.as_str(), "md" | "mdx" | "markdown")
}

/// The lines of a text, each with its end. Other programs, and `similar` too, also see one end in a
/// return by itself, which would put all numbers after it out of step with the editor's.
pub(in crate::desk) fn by_lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

/// Which line of the text before a line of the text now was, counted from 1. None for a new one.
pub(in crate::desk) fn line_before(before: &str, now: &str, line: usize) -> Option<usize> {
    let mut config = TextDiff::configure();
    let (before, now) = (by_lines(before), by_lines(now));
    let diff = config.timeout(PAUSE).diff_slices(&before, &now);
    diff.ops().iter().find_map(|op| match *op {
        DiffOp::Equal {
            old_index,
            new_index,
            len,
        } if (new_index..new_index + len).contains(&(line - 1)) => {
            Some(old_index + line - new_index)
        }
        _ => None,
    })
}

/// The lines that are not as they were.
fn marks(before: &str, now: &str) -> Vec<(usize, Mark)> {
    let mut config = TextDiff::configure();
    let (before, now) = (by_lines(before), by_lines(now));
    let diff = config.timeout(PAUSE).diff_slices(&before, &now);
    let mut all = Vec::new();
    for op in diff.ops() {
        match *op {
            DiffOp::Equal { .. } => {}
            DiffOp::Delete { new_index, .. } => all.push((new_index + 1, Mark::Removed)),
            DiffOp::Insert {
                new_index, new_len, ..
            } => all.extend((new_index..new_index + new_len).map(|it| (it + 1, Mark::Added))),
            DiffOp::Replace {
                new_index, new_len, ..
            } => all.extend((new_index..new_index + new_len).map(|it| (it + 1, Mark::Changed))),
        }
    }
    all
}

/// Turns the line ends of Windows into plain ones, and says whether these were what it had.
pub(in crate::desk) fn plain_lines(text: String) -> (String, bool) {
    if text.contains("\r\n") {
        (text.replace("\r\n", "\n"), true)
    } else {
        (text, false)
    }
}

impl Document {
    fn new(id: u64, home: Home, path: String, reads: bool) -> Self {
        Self {
            id,
            home,
            path,
            content: Content::Waiting,
            asked: false,
            on_disk: String::new(),
            clean: String::new(),
            unsaved: false,
            saving: false,
            queue: Vec::new(),
            unformatted: false,
            windows_lines: None,
            large: false,
            trouble: None,
            watched: false,
            stay: None,
            goal: None,
            seek: None,
            reads,
            md_mode: if reads {
                MdMode::Preview
            } else {
                MdMode::Source
            },
            frontmatter: None,
            headings: Vec::new(),
            active_heading: 0,
            reveal_step: 0,
            reveal_block: None,
            show_toc: false,
            show_frontmatter: true,
            show_notes: false,
            csv: None,
            notebook: None,
            image: ImageState::default(),
            mermaid: MermaidState::default(),
            blocks: None,
            place: Rc::default(),
            before: None,
            asked_before: false,
            round: 0,
            contrast: false,
            clashes: Rc::default(),
            had_clashes: false,
            dressed: None,
            used: 0,
            caret_line: 0,
            vim: None,
            problems: Vec::new(),
        }
    }

    pub(super) fn has_id(&self, id: u64) -> bool {
        self.id == id
    }

    /// It is there, and not too large (supports text-mode CSV/Notebook editing too).
    pub fn can_be_changed(&self) -> bool {
        !self.large
            && (self.editor().is_some()
                || (self.is_text() && (is_csv(&self.path) || is_notebook(&self.path))))
    }

    pub fn editor(&self) -> Option<&Rc<Editor>> {
        match &self.content {
            Content::Editor(editor) => Some(editor),
            _ => None,
        }
    }

    pub fn text(&self) -> Option<String> {
        match &self.content {
            Content::Editor(editor) => Some(editor.text()),
            Content::Text(text) => Some(text.clone()),
            _ => None,
        }
    }

    pub fn is_text(&self) -> bool {
        matches!(self.content, Content::Editor(_) | Content::Text(_))
    }

    /// Its path within the workspace, or all of it when it is not in there.
    pub fn short(&self) -> &str {
        self.home.inside(&self.path).unwrap_or(&self.path)
    }
}

impl Desk {
    // ---- which one ----

    /// The file whose text a tab holds in an editor, so that one can write in it there.
    pub(super) fn file_of(&self, tab: &Tab) -> Option<String> {
        match tab.kind.as_str() {
            "editor" => Some(tab.entity.clone()),
            "diff" => self.compared_file(&tab.entity),
            super::clashes::KIND => self.clash_in_front(&tab.entity),
            _ => None,
        }
    }

    /// The tabs the user has in front of them, those that are only a file first.
    fn shown_tabs(&self) -> Vec<&Tab> {
        let workspace = self.workspace.as_deref().unwrap_or_default();
        let groups = self.rooms.get(workspace).map(|it| it.groups.iter());
        let groups = groups.into_iter().flatten();
        let mut tabs: Vec<&Tab> = groups
            .filter_map(|it| self.shown_tab(workspace, &it.0))
            .collect();
        tabs.sort_by_key(|it| (it.kind != "editor", it.kind == "diff"));
        tabs
    }

    /// The tab in sight that has the editor of a file. There is only one editor for each.
    pub(super) fn holder_of(&self, path: &str) -> Option<&Tab> {
        let mut tabs = self.shown_tabs().into_iter();
        tabs.find(|it| self.file_of(it).as_deref() == Some(path))
    }

    /// The file the current tab shows.
    pub(super) fn current_file(&self) -> Option<String> {
        let tab = self.current_tab()?;
        let path = self.file_of(tab)?;
        let holds = || self.holder_of(&path).is_some_and(|it| it.id == tab.id);
        (tab.kind == "editor" || holds()).then_some(path)
    }

    /// Whether a file is shown as it reads, and not as it is written.
    pub(super) fn is_read(&self, document: &Document) -> bool {
        let is_alone = || {
            let holder = self.holder_of(&document.path);
            holder.is_none_or(|it| it.kind == "editor")
        };
        document.reads && !document.contrast && is_alone()
    }

    pub(super) fn document(&self, path: &str) -> Option<&Document> {
        self.documents.iter().find(|it| it.path == path)
    }

    pub(super) fn document_mut(&mut self, path: &str) -> Option<&mut Document> {
        self.documents.iter_mut().find(|it| it.path == path)
    }

    fn by_id(&mut self, id: u64) -> Option<&mut Document> {
        self.documents.iter_mut().find(|it| it.id == id)
    }

    pub(super) fn current_document(&self) -> Option<&Document> {
        self.document(&self.current_file()?)
    }

    /// The editor in front of the user.
    pub(super) fn current_editor(&self) -> Option<Rc<Editor>> {
        let document = self.current_document().filter(|it| !self.is_read(it))?;
        document.editor().cloned()
    }

    /// What somebody has selected, if it is short enough to look for.
    pub(super) fn picked_text(&self) -> Option<String> {
        let editor = self.current_editor().filter(|it| it.has_keyboard())?;
        let text = editor.selected();
        let fits = !text.trim().is_empty() && !text.contains('\n') && text.len() < 200;
        fits.then_some(text)
    }

    /// The tabs of a workspace whose files were changed and not saved.
    pub(super) fn unsaved_tabs(&self, workspace: &str) -> Vec<String> {
        let room = self.rooms.get(workspace);
        let tabs = room.into_iter().flat_map(|it| it.tabs.values());
        let unsaved = tabs.filter(|it| self.is_unsaved(it));
        unsaved.map(|it| it.id.clone()).collect()
    }

    /// Workspaces with files that were changed and not saved.
    pub(super) fn unsaved_workspaces(&self) -> Vec<String> {
        let unsaved = self.documents.iter().filter(|it| it.unsaved);
        let mut all: Vec<String> = unsaved.map(|it| it.home.workspace.clone()).collect();
        all.sort_unstable();
        all.dedup();
        all
    }

    pub(super) fn is_unsaved(&self, tab: &Tab) -> bool {
        if !self.documents.iter().any(|it| it.unsaved) {
            return false;
        }
        let path = self.file_of(tab);
        let document = path.and_then(|it| self.document(&it));
        document.is_some_and(|it| it.unsaved)
    }

    /// Those of these paths, or of what is in them, that were changed and not saved.
    pub(super) fn unsaved_in(&self, home: &Home, paths: &[String]) -> Vec<String> {
        let within = |it: &str| {
            paths.iter().any(|path| {
                let whole = home.path(path);
                it == whole || it.starts_with(&format!("{whole}/"))
            })
        };
        let unsaved = self.documents.iter().filter(|it| it.unsaved);
        let within = unsaved.filter(|it| within(&it.path));
        within.map(|it| it.short().to_owned()).collect()
    }

    // ---- opening ----

    /// The files the user has in front of them.
    fn files_in_sight(&self) -> Vec<String> {
        let tabs = self.shown_tabs().into_iter();
        let mut files: Vec<String> = tabs.filter_map(|it| self.file_of(it)).collect();
        files.sort_unstable();
        files.dedup();
        files
    }

    /// What is selected in the editor with the keyboard, to be quoted.
    pub(in crate::desk) fn quote_of_editor(&self) -> Option<Quote> {
        if let Some(quote) = self.quote_of_comparison() {
            return Some(quote);
        }
        let document = self.current_document().filter(|it| !self.is_read(it))?;
        let editor = document.editor().filter(|it| it.has_keyboard())?;
        let text = editor.selected();
        let (first, last) = editor.selected_lines();
        let language = language(&document.path, &text);
        (!text.trim().is_empty()).then(|| Quote {
            text,
            source: place(document.short(), first, last),
            language: Some(language),
        })
    }

    /// The line the caret is in, when git may know who wrote it: where that is, the path of the file
    /// in there, the line, and the last commit.
    pub(in crate::desk) fn caret_place(&self) -> Option<(Home, String, usize, Option<String>)> {
        if self.mode != super::Mode::Workspace {
            return None;
        }
        let document = self.current_document().filter(|it| !self.is_read(it))?;
        let line = document.editor()?.caret().line;
        let home = self.repo_around(&document.home, &document.path);
        let inside = home.inside(&document.path).filter(|_| home.git)?.to_owned();
        let head = self.repo(&home).and_then(|it| it.head.clone());
        Some((home, inside, line, head))
    }

    /// The files that are open, each with the folder of its workspace.
    pub(in crate::desk) fn known_files(&self) -> Vec<(String, String)> {
        let all = self.documents.iter();
        all.map(|it| (it.home.folder.clone(), it.short().to_owned()))
            .collect()
    }

    /// The caret moved. Only who wrote its line is shown elsewhere.
    fn document_moved(&mut self, id: u64) {
        self.track_tag_pair(id);
        self.sync_md_heading(id);
        let dismissed = self
            .by_id(id)
            .and_then(|it| {
                let unit = it.editor()?.caret_unit();
                Some((it.path.clone(), unit))
            })
            .is_some_and(|(path, unit)| {
                let out = self.nav.suggest.as_ref().is_some_and(|s| {
                    s.path == path
                        && !(s.range.start..=s.range.end.saturating_add(1)).contains(&unit)
                });
                if out {
                    self.nav.suggest = None;
                }
                out
            });
        let shows = self.status_bar.shows_blame() || self.settings["editorInlineBlame"] == true;
        let line = |it: &mut Document| {
            let line = it.editor()?.caret().line;
            Some(std::mem::replace(&mut it.caret_line, line) != line)
        };
        let has_moved = self.by_id(id).and_then(line).unwrap_or(false);
        self.unchanged = !(dismissed || (shows && has_moved));
    }

    /// Reads what came into sight, and lets go of what nobody needs any more.
    pub(super) fn follow_documents(&mut self) {
        let seen = self.files_in_sight();
        if seen.is_empty() && self.documents.is_empty() {
            return;
        }
        let Some(home) = self.here() else { return };
        for path in &seen {
            if self.document(path).is_none() {
                let reads = (is_markdown(path)
                    && self.settings["markdownDefaultViewMode"] != "source")
                    || is_csv(path)
                    || is_notebook(path)
                    || is_svg(path)
                    || is_mermaid(path);
                self.next_document += 1;
                let made = Document::new(self.next_document, home.clone(), path.clone(), reads);
                self.documents.push(made);
            }
            self.follow_repo(&home);
            self.ready(path);
        }
        self.let_go(&seen);
        self.follow_caret();
    }

    /// Makes everything it takes to show a file.
    fn ready(&mut self, path: &str) {
        self.next_use += 1;
        let used = self.next_use;
        let Some(document) = self.document_mut(path) else {
            return;
        };
        document.used = used;
        if matches!(document.content, Content::Waiting) && !document.asked {
            document.asked = true;
            return self.read_document(path);
        }
        if !document.watched && document.home.host.is_none() {
            document.watched = true;
            let id = format!("desk-file-{}", document.id);
            let request = json!({ "id": id, "filePath": document.path });
            self.client.tell("fs:watchFile", request);
        }
        let reads = self.document(path).is_some_and(|it| self.is_read(it));
        let md_needs_blocks = self.document(path).is_some_and(|it| {
            is_markdown(&it.path) && it.md_mode != MdMode::Source && it.blocks.is_none()
        });
        if md_needs_blocks {
            self.rebuild_markdown(path);
        }
        let media_id = self.document(path).and_then(|it| match &it.content {
            Content::Media(_) => Some(it.id),
            _ => None,
        });
        if let Some(id) = media_id {
            self.ensure_media_guest(id);
            return;
        }
        let want_csv = self.document(path).is_some_and(|it| {
            is_csv(&it.path)
                && it.is_text()
                && it.csv.as_ref().is_none_or(|c| c.mode == CsvMode::Table)
        });
        if want_csv {
            self.ensure_csv_state(path);
        }
        let want_nb = self.document(path).is_some_and(|it| {
            is_notebook(&it.path)
                && it.is_text()
                && it
                    .notebook
                    .as_ref()
                    .is_none_or(|n| n.mode == NbMode::Notebook)
        });
        if want_nb {
            self.ensure_notebook_state(path);
        }
        let want_svg = self.document(path).is_some_and(|it| {
            is_svg(&it.path) && it.is_text() && it.image.svg_mode == SvgMode::Preview
        });
        if want_svg {
            self.ensure_svg_thumb(path);
        }
        let want_mmd = self.document(path).is_some_and(|it| {
            is_mermaid(&it.path) && it.is_text() && it.mermaid.mode != MermaidMode::Source
        });
        if want_mmd {
            self.ensure_standalone_mermaid(path);
        }
        let Some(document) = self.document_mut(path) else {
            return;
        };
        if reads {
            // A place in the text is found where it is written.
            if document.goal.is_some() && document.is_text() {
                document.reads = false;
                document.md_mode = MdMode::Source;
                if let Some(csv) = document.csv.as_mut() {
                    csv.mode = CsvMode::Source;
                }
                if let Some(nb) = document.notebook.as_mut() {
                    nb.mode = NbMode::Source;
                }
                document.image.svg_mode = SvgMode::Source;
                document.mermaid.mode = MermaidMode::Source;
            } else {
                return;
            }
        }
        if let Content::Text(_) = document.content {
            self.open_editor(path);
        }
        let Some(document) = self.document_mut(path) else {
            return;
        };
        if let (Content::Editor(editor), Some(spot)) = (&document.content, document.goal.take()) {
            document.stay = None;
            editor.go_to(spot);
        }
        let holder = self.holder_of(path).map(|it| it.kind.clone());
        let is_plain = self.document(path).is_some_and(|it| !it.contrast);
        if is_plain && holder.as_deref() != Some("diff") {
            if let Some(editor) = self.document(path).and_then(Document::editor) {
                editor.style(self.editor_look());
            }
            self.dress_clashes(path);
        }
        self.learn_before(path);
    }

    fn open_editor(&mut self, path: &str) {
        let look = self.editor_look();
        let main = self.main;
        let Some(document) = self.document_mut(path) else {
            return;
        };
        let Content::Text(text) = std::mem::replace(&mut document.content, Content::Waiting) else {
            return;
        };
        let id = document.id;
        let hear = |work: fn(&mut Self, u64)| -> Rc<dyn Fn()> {
            Rc::new(move || super::enter(move |desk| work(desk, id)))
        };
        let listener = Listener {
            changed: Some(hear(Self::document_changed)),
            focused: Some(Rc::new(move |on| {
                if on {
                    super::enter(move |desk| desk.document_focused(id));
                }
            })),
            moved: Some(hear(Self::document_moved)),
            menu: Some(Rc::new(move |x, y| {
                super::enter(move |desk| desk.open_editor_menu(id, x, y));
            })),
            number: Some(Rc::new(move |first, last| {
                super::enter(move |desk| desk.note_in_document(id, (first, last)));
            })),
            beside: Some(Rc::new(move |line, x, y| {
                super::enter(move |desk| desk.open_line_menu(id, line, x, y));
            })),
            opened: Some(Rc::new(move |line| {
                super::enter(move |desk| desk.lines_shown(id, line));
            })),
            hover: Some(Rc::new(move |unit, x, y| {
                super::enter(move |desk| desk.hover_at(id, unit, x, y));
            })),
            follow: Some(Rc::new(move |unit| {
                super::enter(move |desk| desk.follow_at(id, unit));
            })),
            command_hover: Some(Rc::new(move |unit| {
                super::enter(move |desk| desk.command_hover_at(id, unit));
            })),
            complete: Some(Rc::new(move |explicit| {
                super::enter(move |desk| desk.complete_at(id, explicit));
            })),
            vim: Some(Rc::new(move |state| {
                super::enter(move |desk| {
                    if let Some(doc) = desk.by_id(id) {
                        doc.vim = Some(state);
                    }
                });
            })),
            save: Some(Rc::new(move || {
                super::enter(move |desk| desk.save_document(id, false, |_, _| {}));
            })),
            close: Some(Rc::new(move || {
                super::enter(Self::close_current_tab);
            })),
        };
        let editor = Editor::new(main, look, listener);
        let language = if document.large {
            String::new()
        } else {
            language(path, &text)
        };
        editor.load(&text, &language);
        editor.set_editable(!document.large);
        if let Some(stay) = document.stay.take() {
            editor.come_back(stay);
        }
        document.content = Content::Editor(editor);
        document.dressed = None;
        document.count_clashes();
        self.refresh_problems(id);
        self.lsp_did_open(id);
    }

    pub(super) fn editor_look(&self) -> Look {
        let theme = &self.theme;
        let size = self.letters();
        let family = self.settings["editorFontFamily"].as_str();
        let line_height = self.settings["editorLineHeight"]
            .as_f64()
            .filter(|it| *it > 0.0)
            .map_or(1.55, |raw| {
                if raw > 4.0 {
                    (raw / size.max(1.0)).clamp(1.0, 2.5)
                } else {
                    raw.clamp(1.0, 2.5)
                }
            });
        let weight = self.settings["editorFontWeight"]
            .as_u64()
            .map_or(400, |it| it.clamp(100, 900) as u16);
        Look {
            font: family.unwrap_or_default().to_owned(),
            size,
            line_height,
            weight,
            ink: theme.ink.clone(),
            wraps: self.settings["editorWordWrap"] != false,
            minimap: self.settings["editorMinimapEnabled"] == true,
            sticky: true,
            folds: true,
            guides: true,
            ambiguous: self.settings["editorHighlightAmbiguousCharacters"] != false,
            vim: self.settings["editorKeybindings"] == "vim",
            text: theme.foreground,
            background: theme.editor,
            numbers: theme.muted_foreground.alpha(0.6),
            line: theme.foreground.alpha(0.045),
            found: theme.warning.alpha(0.28),
            here: theme.warning.alpha(0.7),
            added: theme.git_added,
            changed: theme.git_modified,
            removed: theme.git_deleted,
            warning: theme.warning,
            error: theme.destructive,
            accent: theme.info,
            border: theme.border,
        }
    }

    /// What is in sight gets its new look right after this, and all else when it is shown again.
    pub(super) fn restyle_documents(&mut self) {
        let md_paths: Vec<String> = self
            .documents
            .iter()
            .filter(|d| is_markdown(&d.path) && d.md_mode != MdMode::Source)
            .map(|d| d.path.clone())
            .collect();
        let mmd_paths: Vec<String> = self
            .documents
            .iter()
            .filter(|d| is_mermaid(&d.path) && d.mermaid.mode != MermaidMode::Source)
            .map(|d| d.path.clone())
            .collect();
        let nb_paths: Vec<String> = self
            .documents
            .iter()
            .filter(|d| {
                is_notebook(&d.path)
                    && d.notebook
                        .as_ref()
                        .is_some_and(|n| n.mode == NbMode::Notebook)
            })
            .map(|d| d.path.clone())
            .collect();
        let media_ids: Vec<u64> = self
            .documents
            .iter()
            .filter_map(|d| match &d.content {
                Content::Media(_) => Some(d.id),
                _ => None,
            })
            .collect();
        for document in &mut self.documents {
            // What stands between the lines is made for other colours.
            document.dressed = None;
        }
        for path in md_paths {
            self.ensure_diagrams_for(&path);
        }
        for path in mmd_paths {
            self.ensure_standalone_mermaid(&path);
        }
        for path in nb_paths {
            self.ensure_notebook_diagrams(&path);
        }
        for id in media_ids {
            self.ensure_media_guest(id);
        }
    }

    /// The language of a file may be known only now, or be another one.
    pub(super) fn speak_again(&self, id: Option<&str>) {
        for document in self.documents.iter().filter(|it| !it.large) {
            let Some(editor) = document.editor() else {
                continue;
            };
            let language = language(&document.path, &editor.text());
            if id.is_none_or(|it| it == language) {
                editor.speak(&language);
            }
        }
    }

    /// Those that were in sight last stay ready. A changed one always stays.
    fn let_go(&mut self, seen: &[String]) {
        let open: Vec<String> = self
            .rooms
            .values()
            .flat_map(|it| it.tabs.values())
            .filter_map(|it| self.file_of(it))
            .collect();
        let mut hidden: Vec<(u64, u64, bool)> = self
            .documents
            .iter()
            .filter(|it| !it.unsaved && !it.saving && !seen.contains(&it.path))
            .map(|it| (it.used, it.id, open.contains(&it.path)))
            .collect();
        hidden.sort_unstable();
        let extra = hidden.len().saturating_sub(READY);
        for (at, (_, id, is_open)) in hidden.into_iter().enumerate() {
            let Some(place) = self.documents.iter().position(|it| it.id == id) else {
                continue;
            };
            if !is_open && self.settled {
                self.forget_document(place);
            } else if at < extra {
                let (guest_id, nb_path) = {
                    let document = &mut self.documents[place];
                    let gid = match &document.content {
                        Content::Media(m) => m.guest_id,
                        _ => None,
                    };
                    let nbp = document.notebook.is_some().then(|| document.path.clone());
                    if let Some(editor) = document.editor() {
                        document.stay = Some(editor.stay());
                    }
                    // It is read again when somebody comes back to it.
                    document.content = Content::Waiting;
                    (document.asked, document.blocks, document.before) = (false, None, None);
                    document.dressed = None;
                    (gid, nbp)
                };
                if guest_id.is_some() {
                    self.destroy_media_guest(guest_id);
                }
                if let Some(nb_path) = nb_path {
                    self.shutdown_notebook_kernel(&nb_path);
                }
                self.unwatch_document(place);
            }
        }
    }

    fn unwatch_document(&mut self, place: usize) {
        let document = &mut self.documents[place];
        if std::mem::take(&mut document.watched) {
            let id = format!("desk-file-{}", document.id);
            self.client.tell("fs:unwatchFile", json!(id));
        }
    }

    fn forget_document(&mut self, place: usize) {
        let guest_id = match &self.documents[place].content {
            Content::Media(m) => m.guest_id,
            _ => None,
        };
        let nb_path = self.documents[place]
            .notebook
            .is_some()
            .then(|| self.documents[place].path.clone());
        if guest_id.is_some() {
            self.destroy_media_guest(guest_id);
        }
        if let Some(nb_path) = nb_path {
            self.shutdown_notebook_kernel(&nb_path);
        }
        let (lsp_root, lsp_path) = (
            self.documents[place].home.folder.clone(),
            self.documents[place].path.clone(),
        );
        let lsp_local = self.documents[place].home.host.is_none();
        self.unwatch_document(place);
        self.documents.remove(place);
        if lsp_local {
            self.lsp_did_close(&lsp_root, &lsp_path);
        }
    }

    /// Shows a file, and perhaps a place in it.
    pub(super) fn open_document(&mut self, path: &str, opening: Opening) {
        if self.mode == super::Mode::Chat {
            if let Some(cid) = self.active_chat.clone() {
                if self.chat_home(&cid).is_some() {
                    self.promote_global_chat_to_workspace(&cid, Some((path.to_owned(), opening)));
                    return;
                }
            }
            if let Some(ws) = self.space_at(path) {
                self.enter_workspace(&ws);
            }
        }
        if let Some(spot) = opening.spot {
            if let Some(document) = self.document_mut(path) {
                document.goal = Some(spot);
            } else if let Some(home) = self.here() {
                self.next_document += 1;
                let mut made = Document::new(self.next_document, home, path.to_owned(), false);
                made.goal = Some(spot);
                self.documents.push(made);
            }
        }
        self.open_file_tab(path, opening);
    }

    // ---- what is on the disk ----

    fn read_document(&mut self, path: &str) {
        let Some(document) = self.document(path) else {
            return;
        };
        let (id, home) = (document.id, document.home.clone());
        let request = home.about(json!({ "filePath": path }));
        self.client
            .ask("fs:readFile", vec![request], move |desk, found| {
                desk.document_read(id, found);
            });
    }

    fn document_read(&mut self, id: u64, found: Result<Value, String>) {
        let room = self.size.width.max(self.size.height);
        let Some(document) = self.by_id(id) else {
            return;
        };
        document.asked = false;
        let found = match found {
            Ok(found) => found,
            Err(error) => {
                if document.is_text() {
                    // Another computer may only be out of reach.
                    let is_far = document.home.host.is_some();
                    if !is_far || error.contains("No such file") {
                        document.trouble = Some(Trouble::Gone);
                    }
                } else {
                    document.asked = true;
                    document.content = Content::Refused(error);
                }
                return;
            }
        };
        if found["isBinary"] == true || found["content"].is_null() {
            let mime = found["mimeType"].as_str().unwrap_or_default();
            let size_bytes = found["size"].as_u64().unwrap_or(0);
            document.asked = true;
            let doc_path = document.path.clone();
            let is_local = document.home.host.is_none();
            if stage_docs::is_3d_model(&doc_path) && is_local {
                let preview = self.backend.previews.file(
                    crate::backend::MAIN,
                    std::path::Path::new(&doc_path),
                    "model/gltf-binary",
                );
                if let Some(url) = preview["mediaUrl"].as_str() {
                    if let Some(document) = self.by_id(id) {
                        document.content =
                            Content::Media(media::MediaState::new_3d(url.to_owned(), size_bytes));
                    }
                    self.ensure_media_guest(id);
                    self.load_doc_versions(&doc_path);
                    return;
                }
            }
            let Some(document) = self.by_id(id) else {
                return;
            };
            if mime == "application/pdf" || is_pdf(&document.path) {
                let bytes = found["content"]
                    .as_str()
                    .and_then(|s| {
                        use base64::{engine::general_purpose::STANDARD, Engine};
                        STANDARD.decode(s).ok()
                    })
                    .unwrap_or_default();
                let bytes = if bytes.is_empty() && document.home.host.is_none() {
                    std::fs::read(&document.path).unwrap_or_default()
                } else {
                    bytes
                };
                let sz = if size_bytes > 0 {
                    size_bytes
                } else {
                    bytes.len() as u64
                };
                document.content = Content::Pdf(pdf::PdfState::new(&bytes, sz));
            } else if let Some(url) = found["mediaUrl"]
                .as_str()
                .filter(|_| mime.starts_with("audio/") || mime.starts_with("video/"))
            {
                document.content = Content::Media(media::MediaState::new(
                    url.to_owned(),
                    mime.to_owned(),
                    size_bytes,
                ));
            } else if found["isImage"] == true {
                let pic = picture(document, &found, room);
                document.image.size_bytes = size_bytes;
                document.image.format = image::format_label(&document.path);
                if let Some(p) = &pic {
                    document.image.width_px = (p.width * 2.0).round() as u32;
                    document.image.height_px = (p.height * 2.0).round() as u32;
                }
                document.content = Content::Picture(pic);
                self.load_doc_versions(&doc_path);
            } else {
                document.content = Content::Other(size_bytes);
            }
            return;
        }
        let text = found["content"].as_str().unwrap_or_default().to_owned();
        let on_disk = signature(&text);
        if on_disk == document.on_disk && document.is_text() {
            // It is what was there already; what was wrong with it is over.
            document.trouble = None;
            return;
        }
        if document.unsaved && document.is_text() {
            document.trouble = Some(Trouble::Changed);
            return;
        }
        document.on_disk = on_disk;
        document.trouble = None;
        document.large = text.len() > LARGE;
        let (text, windows_lines) = plain_lines(text);
        document.windows_lines = text.contains('\n').then_some(windows_lines);
        document.clean = signature(&text);
        document.blocks = None;
        match &document.content {
            Content::Editor(editor) => editor.renew(&text),
            _ => document.content = Content::Text(text),
        }
        document.round += 1;
        document.count_clashes();
        let path = document.path.clone();
        if stage_docs::is_3d_model(&path) && document.home.host.is_none() {
            let sz = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            let preview = self.backend.previews.file(
                crate::backend::MAIN,
                std::path::Path::new(&path),
                "model/gltf+json",
            );
            if let Some(url) = preview["mediaUrl"].as_str() {
                if let Some(doc) = self.by_id(id) {
                    doc.content = Content::Media(media::MediaState::new_3d(url.to_owned(), sz));
                }
                self.ensure_media_guest(id);
            }
        }
        self.ensure_multitable_loaded(&path);
        self.load_doc_versions(&path);
        self.mark_document(&path);
        self.look_for_in_file(&path);
        self.compare_text_of(&path);
    }

    /// Reads files on another computer again, where nothing tells that somebody changed them.
    pub(super) fn read_far_documents(&mut self) {
        for path in self.files_in_sight() {
            let document = self.document_mut(&path);
            let document = document.filter(|it| it.home.host.is_some() && it.is_text());
            if let Some(document) = document.filter(|it| !it.asked && !it.saving) {
                document.asked = true;
                self.read_document(&path);
            }
        }
    }

    /// A file that is open was changed by somebody else.
    pub(super) fn hear_file(&mut self, news: &Value) {
        for change in news.as_array().into_iter().flatten() {
            let path = change["filePath"].as_str().unwrap_or_default().to_owned();
            let Some(document) = self.document_mut(&path) else {
                continue;
            };
            if document.saving {
                continue;
            }
            if change["kind"] == "delete" && document.is_text() {
                document.trouble = Some(Trouble::Gone);
            } else {
                // Pictures too are read again.
                document.asked = true;
                self.read_document(&path);
            }
        }
    }

    // ---- changing it ----

    fn document_changed(&mut self, id: u64) {
        let Some(document) = self.by_id(id) else {
            return;
        };
        let Content::Editor(editor) = &document.content else {
            return;
        };
        // Only a text of the same length can be the same.
        let same_length = document
            .clean
            .rsplit('-')
            .next()
            .is_some_and(|it| usize::from_str_radix(it, 16) == Ok(editor.length()));
        let is_clean = same_length && signature(&editor.text()) == document.clean;
        let began = !document.unsaved && !is_clean;
        document.unsaved = !is_clean;
        document.blocks = None;
        document.round += 1;
        let (round, path) = (document.round, document.path.clone());
        if began {
            self.keep_tab(&path);
        }
        self.nav.hover = None;
        self.mirror_tag_edit(id);
        if self.nav.suggest.as_ref().is_some_and(|s| s.path == path) {
            self.complete_at(id, false);
        }
        let is_json = path.ends_with(".json") || path.ends_with(".jsonc");
        if is_json {
            self.refresh_problems(id);
        } else {
            self.lsp_did_change_soon(id, round);
        }
        if is_markdown(&path)
            && self
                .document(&path)
                .is_some_and(|d| d.md_mode != MdMode::Source)
        {
            self.rebuild_markdown(&path);
        }
        if is_mermaid(&path)
            && self
                .document(&path)
                .is_some_and(|d| d.mermaid.mode == MermaidMode::Split)
        {
            self.ensure_standalone_mermaid(&path);
        }
        if is_svg(&path)
            && self
                .document(&path)
                .is_some_and(|d| d.image.svg_mode == SvgMode::Preview)
        {
            self.ensure_svg_thumb(&path);
        }
        let delay = self.settings["editorAutoSaveDelayMs"].as_u64();
        let delay = Duration::from_millis(delay.unwrap_or(1000).max(200));
        if self.settings["editorAutoSave"] == true && !is_clean {
            self.later(delay, move |desk| {
                if desk
                    .by_id(id)
                    .is_some_and(|it| it.round == round && it.trouble.is_none())
                {
                    desk.save_document(id, false, |_, _| {});
                }
            });
        }
        self.later(PAUSE, move |desk| {
            if let Some(document) = desk.by_id(id).filter(|it| it.round == round) {
                document.count_clashes();
                desk.mark_document(&path);
                desk.look_for_in_file(&path);
                desk.compare_text_of(&path);
            }
        });
    }

    /// The keyboard went to an editor.
    fn document_focused(&mut self, id: u64) {
        self.side.has_keys = false;
        let Some(path) = self.by_id(id).map(|it| it.path.clone()) else {
            return;
        };
        if let Some(tab) = self.holder_of(&path).map(|it| it.id.clone()) {
            self.tab_focused(&tab);
        }
    }

    /// The keyboard went to something in a tab.
    pub(super) fn tab_focused(&mut self, tab: &str) {
        self.side.has_keys = false;
        let room = self.workspace.as_ref().and_then(|it| self.rooms.get(it));
        let group = room.and_then(|it| it.group_of(tab)).map(ToOwned::to_owned);
        if let Some(group) = group {
            self.focus_group(&group);
            self.visited_tab(tab);
            self.tell_views();
        }
    }

    /// A tab that was only looked at stays from now on.
    pub(super) fn keep_tab(&mut self, path: &str) {
        for (workspace, room) in &self.rooms {
            let tabs = room.tabs.values().filter(|it| it.preview);
            for tab in tabs.filter(|it| self.file_of(it).as_deref() == Some(path)) {
                let command = serde_json::json!({
                    "type": "promotePreviewTab", "workspace": workspace, "tabId": tab.id,
                });
                self.command(command);
            }
        }
    }

    // ---- saving ----

    pub(super) fn save_current(&mut self) {
        if let Some(id) = self.current_document().map(|it| it.id) {
            self.save_document(id, false, |_, _| {});
        }
    }

    pub(super) fn save_all(&mut self) {
        let unsaved = self.documents.iter().filter(|it| it.unsaved);
        let unsaved: Vec<u64> = unsaved.map(|it| it.id).collect();
        for id in unsaved {
            self.save_document(id, false, |_, _| {});
        }
    }

    /// Saves files one after the other, and says whether all of them are safe then.
    pub(super) fn save_documents(
        &mut self,
        mut paths: Vec<String>,
        then: impl FnOnce(&mut Self, bool) + Send + 'static,
    ) {
        let Some(path) = paths.pop() else {
            return then(self, true);
        };
        let Some(id) = self.document(&path).map(|it| it.id) else {
            return self.save_documents(paths, then);
        };
        let then: SaveDone = Box::new(then);
        self.save_document(id, false, move |desk, saved| {
            if saved {
                desk.save_documents(paths, then);
            } else {
                then(desk, false);
            }
        });
    }

    /// Saves a file. `force` does so whatever is on the disk now.
    fn save_document(
        &mut self,
        id: u64,
        force: bool,
        then: impl FnOnce(&mut Self, bool) + Send + 'static,
    ) {
        let formats = self.settings["editorFormatOnSave"] == true;
        let Some(document) = self.by_id(id) else {
            return then(self, true);
        };
        if document.saving {
            // What was typed since then comes after what is on its way.
            let again = move |desk: &mut Self| desk.save_document(id, force, then);
            return document.queue.push(Box::new(again));
        }
        if !document.can_be_changed() || (!document.unsaved && !force) {
            return then(self, true);
        }
        document.saving = true;
        let done = move |desk: &mut Self, saved: bool| {
            let mut queue = Vec::new();
            if let Some(document) = desk.by_id(id) {
                document.saving = false;
                queue = std::mem::take(&mut document.queue);
            }
            then(desk, saved);
            for next in queue {
                next(desk);
            }
        };
        if formats {
            self.format_document(id, 2, move |desk| desk.write_document(id, force, done));
        } else {
            self.write_document(id, force, done);
        }
    }

    fn write_document(
        &mut self,
        id: u64,
        force: bool,
        then: impl FnOnce(&mut Self, bool) + Send + 'static,
    ) {
        let ends_well = self.settings["editorInsertFinalNewline"] == true;
        let for_windows = self.settings["editorEndOfLine"] == "crlf";
        let Some(document) = self.by_id(id) else {
            return then(self, true);
        };
        let mut text = match &document.content {
            Content::Editor(editor) => {
                let mut t = editor.text();
                if ends_well && !t.is_empty() && !t.ends_with('\n') {
                    let end = editor.length();
                    editor.replace(&[(end..end, "\n".into())]);
                    t.push('\n');
                }
                t
            }
            Content::Text(t) => t.clone(),
            _ => return then(self, true),
        };
        let clean = signature(&text);
        if text.contains('\n') {
            // A script for a shell would not run with those of Windows.
            let is_script = || matches!(&*language(&document.path, &text), "sh" | "bash" | "zsh");
            let ends = document.windows_lines;
            let ends = ends.unwrap_or_else(|| for_windows && !is_script());
            document.windows_lines = Some(ends);
            if ends {
                text = text.replace('\n', "\r\n");
            }
        }
        let on_disk = signature(&text);
        let mut request = json!({ "filePath": document.path, "content": text });
        if !force {
            request["diskPrecondition"] = json!({
                "expectedSignature": document.on_disk, "requireLosslessUtf8": true,
            });
        }
        let request = document.home.about(request);
        self.client
            .ask("fs:writeFile", vec![request], move |desk, done| {
                let is_saved = desk.document_saved(id, done, on_disk, clean);
                if is_saved {
                    desk.lsp_did_save(id);
                }
                then(desk, is_saved);
            });
    }

    fn document_saved(
        &mut self,
        id: u64,
        done: Result<Value, String>,
        on_disk: String,
        clean: String,
    ) -> bool {
        let Some(document) = self.by_id(id) else {
            return true;
        };
        let done = match done {
            Ok(done) => done,
            Err(error) => {
                let name = document.short().to_owned();
                self.complain(format!("{name}: {error}"));
                return false;
            }
        };
        if done["ok"] == false {
            document.trouble = Some(match done["diskConflict"].as_str() {
                Some("missing") => Trouble::Gone,
                Some("not-utf8") => Trouble::Encoding,
                _ => Trouble::Changed,
            });
            return false;
        }
        (document.on_disk, document.clean, document.trouble) = (on_disk, clean, None);
        // Something can have been typed in the meantime, or the user let go of all that.
        let text = document.text();
        document.unsaved = text.is_some_and(|it| signature(&it) != document.clean);
        let (home, path) = (document.home.clone(), document.path.clone());
        let home = self.repo_around(&home, &path);
        self.look_at_repo(&home);
        self.auto_snapshot_doc_version(&path);
        true
    }

    /// The user does not want what they changed.
    pub(super) fn drop_changes(&mut self, paths: &[String]) {
        for path in paths {
            if let Some(document) = self.document_mut(path) {
                document.unsaved = false;
                document.trouble = None;
                (document.on_disk, document.clean) = (String::new(), String::new());
                (document.content, document.asked) = (Content::Waiting, false);
            }
        }
    }

    /// Reloads from disk, asking first when there are unsaved changes.
    pub(super) fn reload_from_disk(&mut self, id: u64) {
        let Some(document) = self.by_id(id) else {
            return;
        };
        if !document.unsaved {
            return self.take_disk(id);
        }
        let name = super::home::split(&document.path).1.to_owned();
        let title = if self.chinese {
            format!("放弃对“{name}”的未保存修改并重新加载？")
        } else {
            format!("Discard unsaved changes to “{name}” and reload?")
        };
        let mut dialog = crate::desk::parts::Dialog::new(
            &title,
            self.say("重新加载", "Reload"),
            move |desk, _| {
                desk.close_dialog();
                desk.take_disk(id);
            },
        );
        dialog.destructive = true;
        self.open_dialog(dialog);
    }

    /// Takes what is on the disk, and drops what was changed here.
    fn take_disk(&mut self, id: u64) {
        if let Some(document) = self.by_id(id) {
            document.unsaved = false;
            document.on_disk.clear();
            document.trouble = None;
            document.asked = true;
            let path = document.path.clone();
            self.read_document(&path);
        }
    }

    // ---- elsewhere ----

    /// A file or a folder has another path now.
    pub(super) fn documents_moved(&mut self, home: &Home, from: &str, to: &str) {
        let new = |path: &str| {
            let rest = path.strip_prefix(from)?;
            (rest.is_empty() || rest.starts_with('/')).then(|| format!("{to}{rest}"))
        };
        for place in 0..self.documents.len() {
            if let Some(path) = new(&self.documents[place].path) {
                self.unwatch_document(place);
                self.documents[place].path = path;
            }
        }
        let mut renames = Vec::new();
        for (workspace, room) in &self.rooms {
            for tab in room.tabs.values().filter(|it| it.kind == "editor") {
                if let Some(path) = new(&tab.entity) {
                    let inside = home.inside(&path).unwrap_or(&path).to_owned();
                    let file = json!({
                        "filePath": path, "relativePath": inside,
                        "language": super::files::language(&path),
                    });
                    let record = json!({ "fromFilePath": tab.entity, "file": file });
                    let rename =
                        json!({ "fileId": tab.entity, "newFileId": path, "record": record });
                    renames.push((workspace.clone(), rename));
                }
            }
        }
        for (workspace, rename) in renames {
            self.command(json!({
                "type": "renameEditorFiles", "workspace": workspace, "renames": [rename],
            }));
        }
    }

    /// A file or a folder was deleted by the user, and with it goes its tab.
    pub(super) fn documents_deleted(&mut self, path: &str) {
        let within = |it: &str| it == path || it.starts_with(&format!("{path}/"));
        for document in self.documents.iter_mut().filter(|it| within(&it.path)) {
            document.unsaved = false;
        }
        let mut gone = Vec::new();
        for (workspace, room) in &self.rooms {
            let tabs = room.tabs.values();
            let tabs = tabs.filter(|it| it.kind == "editor" && within(&it.entity));
            let tabs: Vec<String> = tabs.map(|it| it.id.clone()).collect();
            if !tabs.is_empty() {
                gone.push(json!({ "type": "closeTabs", "workspace": workspace, "tabIds": tabs }));
            }
        }
        for command in gone {
            self.command(command);
        }
    }

    // ---- what changed since the last commit ----

    /// Reads what the last commit has of a file, once for each commit.
    fn learn_before(&mut self, path: &str) {
        let around = self.document(path);
        let around = around.map(|it| self.repo_around(&it.home, path));
        let Some(home) = around.filter(|it| it.git) else {
            return;
        };
        self.follow_repo(&home);
        let (Some(document), Some(repo)) = (self.document(path), self.repo(&home)) else {
            return;
        };
        if !repo.known {
            return;
        }
        let id = document.id;
        let head = repo.head.clone();
        let Some(inside) = home.inside(path).map(ToOwned::to_owned) else {
            return;
        };
        let is_known = document.before.as_ref().is_some_and(|it| it.0 == head);
        if is_known || document.asked_before || document.large || head.is_none() {
            return;
        }
        if let Some(document) = self.by_id(id) {
            document.asked_before = true;
        }
        let request = json!({ "filePath": inside, "staged": false, "compareAgainstHead": true });
        self.client.ask(
            "git:diff",
            vec![home.of_git(request)],
            move |desk, found| {
                let Some(document) = desk.by_id(id) else {
                    return;
                };
                document.asked_before = false;
                let found = found.unwrap_or_default();
                let text = found["originalContent"].as_str().unwrap_or_default();
                let (text, _) = plain_lines(text.to_owned());
                document.before = Some((head, text.into()));
                let path = document.path.clone();
                desk.mark_document(&path);
            },
        );
    }

    /// Shows beside the text which lines are not as they were.
    fn mark_document(&mut self, path: &str) {
        self.forget_writer();
        let Some(document) = self.document(path) else {
            return;
        };
        let (id, round) = (document.id, document.round);
        let (Some((_, before)), Content::Editor(editor)) = (&document.before, &document.content)
        else {
            return;
        };
        // All of a new file is new, which goes without saying.
        if before.is_empty() || editor.length() > COMPARED {
            return editor.set_marks(Vec::new());
        }
        let (before, now) = (Arc::clone(before), editor.text());
        self.aside(
            move |_| marks(&before, &now),
            move |desk, marks| {
                let document = desk.by_id(id).filter(|it| it.round == round);
                if let Some(editor) = document.and_then(|it| it.editor().cloned()) {
                    editor.set_marks(marks);
                }
            },
        );
    }

    /// Tells who changed a line last, and in which commit.
    fn tell_who_wrote(&mut self, id: u64, line: usize) {
        let Some(document) = self.by_id(id) else {
            return;
        };
        let (home, path) = (document.home.clone(), document.path.clone());
        let Some(now) = document.text() else {
            return;
        };
        let home = self.repo_around(&home, &path);
        let path = home.inside(&path).unwrap_or(&path).to_owned();
        let request = home.of_git(json!({ "filePath": path }));
        self.client
            .ask("git:blame", vec![request], move |desk, found| {
                let found = found.unwrap_or_else(|error| json!({ "kind": error }));
                let before = found["headText"].as_str().unwrap_or_default();
                let (before, _) = plain_lines(before.to_owned());
                let line = line_before(&before, &now, line).map(|it| it as u64);
                let ranges = found["ranges"].as_array().into_iter().flatten();
                let ranges: Vec<u64> = ranges.filter_map(Value::as_u64).collect();
                let commit = line.and_then(|line| {
                    let mut ranges = ranges.as_chunks::<3>().0.iter();
                    let range = ranges.find(|it| (it[0]..it[0] + it[1]).contains(&line))?;
                    found["commits"].get(range[2] as usize)
                });
                let Some(commit) = commit else {
                    let said = match found["kind"].as_str() {
                        Some("too-large") => desk.say("这个文件太大了", "This file is too large"),
                        _ => desk.say("这一行还没有提交过", "This line was never committed"),
                    };
                    return desk.tell(said.into(), None);
                };
                let text = |name: &str| commit[name].as_str().unwrap_or_default().to_owned();
                let at = commit["authorTime"].as_u64().unwrap_or(0);
                let when = since(desk.chinese, at, now_ms());
                let said = format!("{} · {when}\n{}", text("author"), text("summary"));
                let commit = text("oid");
                let look = on(move |desk: &mut Self| desk.look_at_commit(&home, &commit, true));
                let title = desk.say("查看这次提交", "Show the Commit");
                desk.tell(said, Some((title.into(), look)));
            });
    }

    /// Something was committed, or changed otherwise.
    pub(super) fn compare_documents(&mut self, home: &Home, has_moved: bool) {
        if !has_moved {
            return;
        }
        self.forget_blame(&home.folder);
        let of_it = self.documents.iter();
        let of_it = of_it.filter(|it| home.inside(&it.path).is_some());
        let paths: Vec<String> = of_it.map(|it| it.path.clone()).collect();
        for path in paths {
            self.learn_before(&path);
        }
    }

    // ---- other things one does ----

    /// Between how it is written and how it reads.
    pub(super) fn toggle_reading(&mut self) {
        let path = self.current_file().unwrap_or_default();
        if !is_markdown(&path) {
            return;
        }
        let reads = self.document(&path).is_some_and(|it| self.is_read(it));
        self.read_or_write(&path, !reads);
    }

    fn read_or_write(&mut self, path: &str, reads: bool) {
        self.set_md_mode(
            path,
            if reads {
                MdMode::Preview
            } else {
                MdMode::Source
            },
        );
    }

    /// Something has to be found where it is written.
    pub(super) fn stop_reading(&mut self, path: &str) {
        if self.document(path).is_some_and(|it| self.is_read(it)) {
            self.set_md_mode(path, MdMode::Source);
        }
    }

    /// Shows between the lines what changed since the last commit, or only the text again.
    pub(super) fn toggle_contrast(&mut self) {
        let path = self.current_file().unwrap_or_default();
        let is_file = self.current_tab().is_some_and(|it| it.kind == "editor");
        if let Some(document) = self.document_mut(&path).filter(|_| is_file) {
            document.contrast = !document.contrast;
            document.dressed = None;
        }
        self.want_keys();
    }

    pub(super) fn toggle_wrapping(&mut self) {
        let wraps = self.settings["editorWordWrap"] != false;
        self.change_settings(json!({ "editorWordWrap": !wraps }));
    }

    pub(super) fn toggle_vim(&mut self) {
        let next = if self.settings["editorKeybindings"] == "vim" {
            "default"
        } else {
            "vim"
        };
        self.change_settings(json!({ "editorKeybindings": next }));
    }

    pub(super) fn toggle_minimap(&mut self) {
        let on = self.settings["editorMinimapEnabled"] == true;
        self.change_settings(json!({ "editorMinimapEnabled": !on }));
    }

    pub(super) fn toggle_inline_blame(&mut self) {
        let on = self.settings["editorInlineBlame"] == true;
        self.change_settings(json!({ "editorInlineBlame": !on }));
        self.forget_writer();
        self.follow_caret();
    }

    pub(super) fn fold_here(&mut self) {
        if let Some(editor) = self.current_editor() {
            editor.fold_here();
        }
    }

    pub(super) fn unfold_here(&mut self) {
        if let Some(editor) = self.current_editor() {
            editor.unfold_here();
        }
    }

    pub(super) fn fold_all(&mut self, on: bool) {
        if let Some(editor) = self.current_editor() {
            editor.fold_all(on);
        }
    }

    pub(super) fn select_next_occurrence(&mut self) {
        if let Some(editor) = self.current_editor() {
            editor.add_next_occurrence();
        }
    }

    pub(super) fn select_all_occurrences(&mut self) {
        if let Some(editor) = self.current_editor() {
            editor.select_all_occurrences();
        }
    }

    pub(super) fn add_caret_above(&mut self) {
        if let Some(editor) = self.current_editor() {
            editor.add_caret_line(-1);
        }
    }

    pub(super) fn add_caret_below(&mut self) {
        if let Some(editor) = self.current_editor() {
            editor.add_caret_line(1);
        }
    }

    /// Goes to the next line that was changed.
    pub(super) fn step_change(&mut self, by: isize) {
        let path = self.current_file().unwrap_or_default();
        if self.current_comparison().is_some() || self.contrast_of(&path).is_some() {
            return self.step_difference(by);
        }
        if self.step_clash(&path, by) {
            return;
        }
        let Some(editor) = self.current_editor() else {
            return;
        };
        let line = editor.caret().line;
        let mut starts = Vec::new();
        let mut last = 0;
        for (at, _) in editor.marks() {
            if at != last + 1 {
                starts.push(at);
            }
            last = at;
        }
        let next = if by > 0 {
            let after = starts.iter().find(|it| **it > line);
            after.or(starts.first())
        } else {
            let before = starts.iter().rev().find(|it| **it < line);
            before.or(starts.last())
        };
        if let Some(line) = next {
            editor.go_to(Spot {
                line: *line,
                column: 1,
                length: 0,
            });
        }
    }

    pub(super) fn toggle_comment(&mut self) {
        if let Some(editor) = self.current_editor() {
            editor.toggle_comment();
        }
    }

    /// Undo, copy and the like, when they are meant for an editor.
    pub(super) fn edits(&self, what: &str) -> bool {
        let editor = self.current_editor().filter(|it| it.has_keyboard());
        if let Some(editor) = &editor {
            editor.act(what);
        }
        editor.is_some()
    }

    /// Gives the keyboard to the editor of a file.
    pub(super) fn focus_document(&self, path: &str) -> bool {
        let Some(document) = self.document(path) else {
            return false;
        };
        match &document.content {
            Content::Editor(editor) if !self.is_read(document) => {
                let is_there = editor.view().is_mounted();
                if is_there {
                    editor.focus();
                }
                is_there
            }
            // There is nothing to write in.
            Content::Waiting | Content::Text(_) => {
                self.is_read(document) && document.blocks.is_some()
            }
            _ => true,
        }
    }

    /// Opens the Markdown template picker to create a new document.
    pub(super) fn new_markdown(&mut self) {
        self.open_markdown_templates();
    }
}

/// A picture, from its file or from what was sent of it.
fn picture(document: &Document, found: &Value, longest: f64) -> Option<Rc<Thumb>> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    if document.home.host.is_none() {
        return Thumb::open(&document.path, longest);
    }
    let bytes = STANDARD.decode(found["content"].as_str()?).ok()?;
    Thumb::read(&bytes, longest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_where_a_line_was() {
        let (before, now) = ("a\nb\nc\n", "new\na\nB\nc\n");
        let found = [1, 2, 3, 4].map(|line| line_before(before, now, line));
        assert_eq!(found, [None, Some(1), None, Some(3)]);
    }

    #[test]
    fn marks_what_changed() {
        let before = "a\nb\nc\nd\n";
        assert_eq!(marks(before, before), []);
        assert_eq!(marks(before, "a\nB\nc\nd\n"), [(2, Mark::Changed)]);
        assert_eq!(
            marks(before, "a\nb\nx\ny\nc\nd\n"),
            [(3, Mark::Added), (4, Mark::Added)]
        );
        assert_eq!(marks(before, "a\nd\n"), [(2, Mark::Removed)]);
        assert_eq!(marks("a\rb\nc\n", "a\rb\nd\n"), [(2, Mark::Changed)]);
    }

    #[test]
    fn knows_languages() {
        assert_eq!(language("/w/a.test.tsx", ""), "tsx");
        assert_eq!(language("/w/Makefile", ""), "makefile");
        assert_eq!(language("/w/run", "#!/usr/bin/env python3\n"), "python");
        assert_eq!(language("/w/.zshrc", ""), "sh");
        assert!(is_markdown("/w/README.MD") && !is_markdown("/w/md"));
    }

    #[test]
    fn keeps_line_ends() {
        assert_eq!(plain_lines("a\r\nb\n".into()), ("a\nb\n".into(), true));
        assert_eq!(plain_lines("a\n".into()), ("a\n".into(), false));
    }
}
