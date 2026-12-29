//! Terminals on the desk. Each pane has a view for as long as it is shown; the terminal process
//! keeps the screens of all others, so those take no memory here.

use gugugaga_kit::glyphs::Glyphs;
use gugugaga_kit::native::Native;
use gugugaga_kit::terminal::{
    Cursor, Emulator, Found, Habits, Input, Meta, Said, Size, TerminalView,
};
use gugugaga_kit::theme::{Palette, Rgb};
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::NSView;
use objc2_foundation::{NSPoint, NSRect, NSSize};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use tao::event_loop::EventLoopProxy;

use super::agents::Work;
use super::chat::quotes::Quote;
use super::{enter, Desk};
use crate::backend::{Backend, MAIN};
use crate::host::lock;
use crate::UserEvent;

/// Terminals that print are drawn again at most this often.
const PULSE: Duration = Duration::from_millis(8);
/// The cursor comes and goes this often.
const BEAT: Duration = Duration::from_millis(530);
/// How long a pane may be without a terminal before it is given one.
const SOON: Duration = Duration::from_millis(400);
/// How long an agent takes to show what a key did.
const SETTLED: Duration = Duration::from_millis(700);
/// How small and how large letters can be, in points.
const SMALLEST: f64 = 8.0;
const LARGEST: f64 = 32.0;
/// Output that arrives before its view is ready waits here, up to this many pieces.
const EARLY: usize = 256;

/// Where the output of a terminal goes.
enum Feed {
    /// The view asked for the screen and has not got it yet.
    Early(Vec<(u64, String)>),
    Shown {
        emulator: Emulator,
        from: u64,
    },
}

/// Takes output on the thread it arrives, so the main thread only draws.
#[derive(Clone)]
pub struct Feeds {
    all: Arc<Mutex<HashMap<String, Feed>>>,
    /// Told when something new can be drawn.
    news: Arc<(Mutex<bool>, Condvar)>,
    out: Sender<Out>,
}

/// What goes to the terminal process, in order.
enum Out {
    Type(String, String),
    Read(String, u64),
}

impl Feeds {
    pub fn new(backend: Backend, proxy: EventLoopProxy<UserEvent>) -> Self {
        let (out, orders) = channel::<Out>();
        std::thread::spawn(move || {
            for order in orders {
                let (channel, argument) = match order {
                    Out::Type(id, data) => ("pty:write", json!({ "id": id, "data": data })),
                    Out::Read(id, count) => {
                        ("pty:ackData", json!({ "id": id, "charCount": count }))
                    }
                };
                backend.ask_from(MAIN, channel, vec![argument], |_| {});
            }
        });
        let news: Arc<(Mutex<bool>, Condvar)> = Arc::default();
        let heard = Arc::clone(&news);
        let all: Arc<Mutex<HashMap<String, Feed>>> = Arc::default();
        let watched = Arc::clone(&all);
        std::thread::spawn(move || loop {
            let (flag, told) = &*heard;
            let mut new = lock(flag);
            if !*new {
                let earliest = lock(&watched)
                    .values()
                    .filter_map(|feed| match feed {
                        Feed::Shown { emulator, .. } => emulator.sync_deadline(),
                        Feed::Early(_) => None,
                    })
                    .min();
                new = match earliest {
                    Some(deadline) => {
                        let wait = deadline.saturating_duration_since(std::time::Instant::now());
                        if wait.is_zero() {
                            new
                        } else {
                            told.wait_timeout(new, wait)
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .0
                        }
                    }
                    None => told
                        .wait(new)
                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                };
            }
            let had_news = std::mem::replace(&mut *new, false);
            drop(new);
            let mut expired_news = false;
            let emulators: Vec<Emulator> = lock(&watched)
                .values()
                .filter_map(|feed| match feed {
                    Feed::Shown { emulator, .. } => Some(emulator.clone()),
                    Feed::Early(_) => None,
                })
                .collect();
            for emulator in emulators {
                expired_news |= emulator.flush_expired_sync();
            }
            if !(had_news || expired_news) {
                continue;
            }
            if proxy
                .send_event(UserEvent::Desk(Box::new(Desk::redraw_terminals)))
                .is_err()
            {
                return;
            }
            std::thread::sleep(PULSE);
        });
        Self { all, news, out }
    }

    /// Takes what a `pty:data` event brings.
    pub fn hear(&self, arguments: &Value) {
        let piece = &arguments[0];
        let (Some(id), Some(text)) = (piece["id"].as_str(), piece["data"].as_str()) else {
            return;
        };
        let sequence = piece["seq"].as_u64().unwrap_or(0);
        let (news, sync_pending) = match lock(&self.all).get_mut(id) {
            Some(Feed::Shown { emulator, from }) if sequence > *from => {
                let news = emulator.feed(text.as_bytes());
                let pending = emulator.sync_deadline().is_some();
                (news, pending)
            }
            Some(Feed::Early(early)) if early.len() < EARLY => {
                early.push((sequence, text.to_owned()));
                (false, false)
            }
            _ => (false, false),
        };
        let count = piece["rawLength"].as_u64().unwrap_or(0);
        let _ = self.out.send(Out::Read(id.to_owned(), count));
        if news || sync_pending {
            *lock(&self.news.0) |= news;
            self.news.1.notify_one();
        }
    }

    pub fn write(&self, id: &str, text: String) {
        let _ = self.out.send(Out::Type(id.to_owned(), text));
    }

    fn expect(&self, id: &str) {
        lock(&self.all).insert(id.to_owned(), Feed::Early(Vec::new()));
    }

    /// From now on output goes to an emulator that shows everything up to `from`.
    fn show(&self, id: &str, emulator: Emulator, from: u64) {
        let mut all = lock(&self.all);
        if let Some(Feed::Early(early)) = all.remove(id) {
            for (_, text) in early.iter().filter(|it| it.0 > from) {
                emulator.feed(text.as_bytes());
            }
        }
        all.insert(id.to_owned(), Feed::Shown { emulator, from });
    }

    fn forget(&self, id: &str) {
        lock(&self.all).remove(id);
    }
}

/// What the programs in terminals call themselves, by the terminals' names.
#[derive(Clone, Default)]
pub struct Titles(Arc<Mutex<HashMap<String, String>>>);

/// A title without the sign agents put before theirs, which many of them keep turning.
fn plain_title(title: &str) -> &str {
    let title = title.strip_prefix("OC | ").unwrap_or(title);
    let is_sign = |it: char| !it.is_alphanumeric() && !"~/.([{<\"'$@#_-".contains(it);
    title.trim_start_matches(is_sign).trim_end()
}

impl Titles {
    /// Takes what happened in a terminal. True when there is something new to show.
    pub fn hear(&self, news: &Value) -> bool {
        let facts = news["facts"].as_array().into_iter().flatten();
        let id = news["ptyId"].as_str().unwrap_or_default();
        let mut shows = false;
        let mut named = false;
        for fact in facts {
            shows |= match fact["kind"].as_str() {
                Some("title") => {
                    named = true;
                    self.learn(id, fact["rawTitle"].as_str().unwrap_or_default())
                }
                // Its title was about itself, unless the shell has just given one of its own.
                Some("command-finished") if !named => self.learn(id, ""),
                Some("bell") => true,
                _ => false,
            };
        }
        shows
    }

    /// False when that is its title already.
    pub fn learn(&self, id: &str, title: &str) -> bool {
        let title = plain_title(title);
        let mut all = lock(&self.0);
        if all.get(id).map_or("", String::as_str) == title {
            return false;
        }
        all.insert(id.to_owned(), title.to_owned());
        true
    }

    pub fn get(&self, id: &str) -> Option<String> {
        lock(&self.0).get(id).filter(|it| !it.is_empty()).cloned()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    /// Not shown, or about to be.
    Idle,
    Attaching,
    Attached,
}

/// A pane's terminal view.
pub struct Terminal {
    view: Retained<TerminalView>,
    emulator: Emulator,
    pub workspace: String,
    pub tab: String,
    pub leaf: String,
    /// The terminal it shows, by the name the backend gave it.
    id: RefCell<Option<String>>,
    stage: Cell<Stage>,
    shown: Cell<bool>,
    /// It has no terminal, and gets one in a moment.
    waking: Cell<bool>,
    /// A key was typed to an agent, and what comes of it is looked at in a moment.
    watched: Cell<bool>,
}

impl Native for Terminal {
    fn view(&self) -> Retained<NSView> {
        Retained::into_super(self.view.clone())
    }

    fn describe(&self) -> String {
        self.emulator.text()
    }

    fn shown(&self, shown: bool) {
        self.shown.set(shown);
        let leaf = self.leaf.clone();
        enter(move |desk| desk.terminal_shown(&leaf));
    }
}

impl Terminal {
    /// Looks for a text, or for nothing any more when it is empty.
    pub fn paste(&self, text: &str) {
        self.view.paste_text(text);
    }

    pub fn look_for(&self, text: &str) -> Found {
        let found = self.emulator.find(text);
        self.view.refresh();
        found
    }

    pub fn look_for_with(
        &self,
        text: &str,
        case_sensitive: bool,
        regex: bool,
    ) -> Result<Found, gugugaga_kit::terminal::InvalidPattern> {
        let found = self.emulator.find_with(text, case_sensitive, regex);
        self.view.refresh();
        found
    }

    pub fn look_further(&self, by: isize) -> Found {
        let found = self.emulator.find_next(by);
        self.view.refresh();
        found
    }

    pub fn found(&self) -> Found {
        self.emulator.found()
    }
}

/// Which terminal a pane has by now, for what is typed into it.
#[derive(Default)]
struct Name {
    id: Option<String>,
    /// Typed before there was one.
    early: String,
}

impl Name {
    fn write(&mut self, feeds: &Feeds, text: String) {
        match &self.id {
            Some(id) => feeds.write(id, text),
            None => self.early.push_str(&text),
        }
    }
}

/// An image recently pasted or dropped into a terminal pane.
#[derive(Clone, Debug)]
pub struct RecentImage {
    pub path: String,
    pub pasted: bool,
}

type Shared = Arc<Mutex<Name>>;

pub struct Terminals {
    main: MainThreadMarker,
    feeds: Feeds,
    all: HashMap<String, (Rc<Terminal>, Shared)>,
    pub palette: Palette,
    /// The font's name and size, and how high lines are.
    pub font: (String, f64, f64),
    pub habits: Habits,
    /// Programs may put text on the clipboard.
    copies: Arc<AtomicBool>,
    history: usize,
    word_separators: String,
    /// Somebody makes the cursor blink already.
    beats: bool,
    /// What was selected last.
    selected: String,
    /// Panes whose letters the user made larger or smaller than those of the others, and by how much.
    zoomed: HashMap<String, f64>,
    /// Recent local image paths pasted or dropped per pane leaf (newest first, up to 4).
    recent_images: HashMap<String, Vec<RecentImage>>,
    /// Live working directory per terminal pane leaf (queried via `pty:getCwd`).
    cwds: HashMap<String, String>,
    /// Cached path-existence answers keyed by `(host_or_local, abs_path)`.
    /// Positive answers persist for the session; negatives expire after 10 s.
    paths_exist: HashMap<String, (bool, std::time::Instant)>,
    /// Pending existence queries already in flight.
    paths_pending: std::collections::HashSet<String>,
}

impl Terminals {
    pub fn new(main: MainThreadMarker, feeds: Feeds) -> Self {
        Self {
            main,
            feeds,
            all: HashMap::new(),
            palette: Palette::dark(),
            font: ("Menlo".into(), 13.0, 1.0),
            habits: Habits::default(),
            copies: Arc::new(AtomicBool::new(true)),
            history: 5000,
            word_separators: " ()[]{}',\"`".into(),
            beats: false,
            selected: String::new(),
            zoomed: HashMap::new(),
            recent_images: HashMap::new(),
            cwds: HashMap::new(),
            paths_exist: HashMap::new(),
            paths_pending: std::collections::HashSet::new(),
        }
    }

    pub fn get(&self, leaf: &str) -> Option<&Rc<Terminal>> {
        self.all.get(leaf).map(|it| &it.0)
    }

    pub fn handle_of(&self, leaf: &str) -> Option<String> {
        self.all.get(leaf)?.0.id.borrow().clone()
    }

    pub fn write_id(&self, id: &str, data: &str) {
        self.feeds.write(id, data.to_owned());
    }

    pub fn recent_images(&self, leaf: &str) -> &[RecentImage] {
        self.recent_images
            .get(leaf)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn record_image(&mut self, leaf: &str, path: &str, pasted: bool) {
        let list = self.recent_images.entry(leaf.to_owned()).or_default();
        list.retain(|it| it.path != path);
        list.insert(
            0,
            RecentImage {
                path: path.to_owned(),
                pasted,
            },
        );
        list.truncate(4);
    }

    /// The view of a pane, made when it is first asked for.
    pub fn pane(&mut self, workspace: &str, tab: &str, leaf: &str) -> Rc<Terminal> {
        if let Some((known, _)) = self.all.get(leaf) {
            return Rc::clone(known);
        }
        let name: Shared = Arc::default();
        let (feeds, answers) = (self.feeds.clone(), Arc::clone(&name));
        let copies = Arc::clone(&self.copies);
        let size = Size {
            columns: 80,
            rows: 24,
        };
        let emulator = Emulator::new(size, self.history, move |said| match said {
            Said::Answer(text) => {
                if let Some(id) = &lock(&answers).id {
                    feeds.write(id, text);
                }
            }
            Said::Copied(text) if copies.load(Ordering::Relaxed) => {
                gugugaga_kit::clipboard::write(&text);
            }
            Said::Copied(_) => {}
        });
        let (feeds, typed, own) = (self.feeds.clone(), Arc::clone(&name), leaf.to_owned());
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));
        let glyphs = self.glyphs(leaf);
        let view = TerminalView::new(
            self.main,
            frame,
            emulator.clone(),
            self.palette.clone(),
            glyphs,
            move |input| match input {
                Input::Text(text) => {
                    // Escape and the like are longer for programs that want to tell keys apart.
                    let key = text.len() <= 1 || (text.starts_with("\x1b[") && text.len() < 12);
                    lock(&typed).write(&feeds, text);
                    if key {
                        let leaf = own.clone();
                        enter(move |desk| desk.key_typed(&leaf));
                    }
                }
                other => {
                    let leaf = own.clone();
                    enter(move |desk| desk.terminal_input(&leaf, other));
                }
            },
        );
        view.set_palette(self.palette.clone());
        view.set_habits(self.habits);
        emulator.set_options(self.history, self.habits.cursor, &self.word_separators);
        let terminal = Rc::new(Terminal {
            view,
            emulator,
            workspace: workspace.into(),
            tab: tab.into(),
            leaf: leaf.into(),
            id: RefCell::default(),
            stage: Cell::new(Stage::Idle),
            shown: Cell::new(false),
            waking: Cell::new(false),
            watched: Cell::new(false),
        });
        self.all
            .insert(leaf.to_owned(), (Rc::clone(&terminal), name));
        terminal
    }

    /// Drops the views of panes that are gone. True when any pane was removed.
    pub fn retain(&mut self, workspace: &str, leaves: &[&str]) -> bool {
        let feeds = &self.feeds;
        let before = self.all.len();
        self.all.retain(|leaf, (terminal, _)| {
            let there = terminal.workspace != workspace || leaves.contains(&leaf.as_str());
            if !there {
                self.zoomed.remove(leaf);
                self.recent_images.remove(leaf);
                self.cwds.remove(leaf);
                if let Some(id) = terminal.id.take() {
                    feeds.forget(&id);
                }
                terminal.emulator.drop_screen();
            }
            there
        });
        self.all.len() < before
    }

    /// Takes the user's choices, for the terminals there are and for new ones.
    pub fn restyle(&mut self, settings: &Value, palette: Palette) {
        let text = |name: &str| settings[name].as_str().unwrap_or_default();
        let number = |name: &str, usual: f64| settings[name].as_f64().unwrap_or(usual);
        let name = Some(text("terminalFontFamily")).filter(|it| !it.is_empty());
        let font = (
            name.unwrap_or("SF Mono").to_owned(),
            number("terminalFontSize", 14.0),
            number("terminalLineHeight", 1.0),
        );
        self.habits = Habits {
            cursor: match text("terminalCursorStyle") {
                "bar" => Cursor::Beam,
                "underline" => Cursor::Underline,
                _ => Cursor::Block,
            },
            meta: match text("terminalMacOptionAsAlt") {
                "true" => Meta::Both,
                "left" => Meta::Left,
                "right" => Meta::Right,
                _ => Meta::None,
            },
            // What the web interface calls usual is a little more than one.
            wheel: number("terminalScrollSensitivity", 1.15) / 1.15,
            program_wheel: number("terminalTuiScrollSensitivity", 1.0),
            fast: number("terminalFastScrollSensitivity", 5.0),
            returns: settings["terminalScrollOnUserInput"] != false,
            hides_pointer: settings["terminalMouseHideWhileTyping"] == true,
            follows_pointer: settings["terminalFocusFollowsMouse"] == true,
            yen: settings["terminalJISYenToBackslash"] == true,
            bold_bright: settings["terminalBoldBrightColors"] != false,
            min_contrast: {
                let bg = palette.background;
                let light =
                    (0.299 * f64::from(bg.0) + 0.587 * f64::from(bg.1) + 0.114 * f64::from(bg.2))
                        > 128.0;
                match &settings["terminalMinimumContrastRatio"] {
                    Value::String(s) if s == "auto" => {
                        if light {
                            4.5
                        } else {
                            3.0
                        }
                    }
                    Value::String(s) if s == "off" => 0.0,
                    Value::String(s) => s.parse::<f64>().ok().filter(|v| *v > 1.0).unwrap_or(0.0),
                    Value::Number(n) => {
                        let v = n.as_f64().unwrap_or(1.0);
                        if v <= 1.0 {
                            0.0
                        } else {
                            v.clamp(1.1, 21.0)
                        }
                    }
                    _ => 0.0,
                }
            },
            padding: (
                number("terminalPaddingX", 8.0).clamp(0.0, 64.0),
                number("terminalPaddingY", 8.0).clamp(0.0, 64.0),
            ),
        };
        let copies = settings["terminalAllowOsc52Clipboard"] != false;
        self.copies.store(copies, Ordering::Relaxed);
        let history = settings["terminalScrollbackRows"]
            .as_u64()
            .map(|rows| (rows as usize).clamp(100, 100_000))
            .unwrap_or(self.history);
        let word_separators = settings["terminalWordSeparator"]
            .as_str()
            .filter(|it| !it.is_empty())
            .unwrap_or(" ()[]{}',\"`")
            .to_owned();
        let options_changed = self.history != history || self.word_separators != word_separators;
        self.history = history;
        self.word_separators = word_separators;
        let (new_font, new_colors) = (self.font != font, self.palette != palette);
        (self.font, self.palette) = (font, palette);
        for (leaf, (terminal, _)) in &self.all {
            terminal.view.set_habits(self.habits);
            if options_changed {
                terminal.emulator.set_options(
                    self.history,
                    self.habits.cursor,
                    &self.word_separators,
                );
            }
            if new_colors {
                terminal.view.set_palette(self.palette.clone());
            }
            if new_font {
                terminal.view.set_glyphs(self.glyphs(leaf));
            }
        }
    }

    /// The letters of a pane.
    fn glyphs(&self, leaf: &str) -> Glyphs {
        let (name, size, spacing) = &self.font;
        let own = self.zoomed.get(leaf).copied().unwrap_or(0.0);
        Glyphs::new(name, (size + own).clamp(SMALLEST, LARGEST), *spacing)
    }

    /// The size of the letters of all is the same, but they are drawn on other dots of the screen.
    pub fn draw_anew(&self) {
        for (leaf, (terminal, _)) in &self.all {
            terminal.view.set_glyphs(self.glyphs(leaf));
        }
    }

    /// Makes the letters of one pane larger or smaller, or as those of the others again. Says how large
    /// they are then compared to those.
    pub fn zoom(&mut self, leaf: &str, by: Option<f64>) -> f64 {
        let size = self.font.1;
        let own = self.zoomed.get(leaf).copied().unwrap_or(0.0);
        match by.map(|by| (size + own + by).clamp(SMALLEST, LARGEST) - size) {
            Some(own) if own != 0.0 => self.zoomed.insert(leaf.to_owned(), own),
            _ => self.zoomed.remove(leaf),
        };
        if let Some((terminal, _)) = self.all.get(leaf) {
            terminal.view.set_glyphs(self.glyphs(leaf));
        }
        let own = self.zoomed.get(leaf).copied().unwrap_or(0.0);
        (size + own) / size.max(1.0)
    }
}

impl Desk {
    fn redraw_terminals(&mut self) {
        for (terminal, _) in self.terminals.all.values() {
            if terminal.shown.get() {
                terminal.view.refresh();
            }
        }
        self.unchanged = self.find.is_none();
        self.count_found();
    }

    /// A pane came into sight or left it.
    fn terminal_shown(&mut self, leaf: &str) {
        let Some((terminal, name)) = self.terminals.all.get(leaf) else {
            return;
        };
        if terminal.shown.get() {
            return self.attach_terminal(leaf);
        }
        terminal.stage.set(Stage::Idle);
        if let Some(id) = terminal.id.take() {
            *lock(name) = Name::default();
            self.terminals.feeds.forget(&id);
            self.client.tell(
                "pty:setHiddenRendererPty",
                json!({ "id": id, "hidden": true }),
            );
        }
        terminal.emulator.drop_screen();
        self.reclaim = true;
        if self.find.as_ref().is_some_and(|it| it.leaf == leaf) {
            self.find = None;
        }
    }

    /// Asks for what a pane's terminal shows, and for everything it prints from then on.
    pub fn attach_terminal(&mut self, leaf: &str) {
        let Some((terminal, _)) = self.terminals.all.get(leaf) else {
            return;
        };
        let room = self.rooms.get(&terminal.workspace);
        let pane = room.and_then(|it| it.tabs.get(&terminal.tab)?.panes.get(leaf));
        let Some(id) = pane.and_then(|it| it.terminal.clone()) else {
            if terminal.shown.get() && !terminal.waking.replace(true) {
                let leaf = leaf.to_owned();
                // One that was just made gets its terminal without this.
                self.later(SOON, move |desk| desk.wake_terminal(&leaf));
            }
            return;
        };
        let same = terminal.id.borrow().as_deref() == Some(id.as_str());
        if !terminal.shown.get() || (same && terminal.stage.get() != Stage::Idle) {
            return;
        }
        terminal.stage.set(Stage::Attaching);
        self.terminals.feeds.expect(&id);
        terminal.id.replace(Some(id.clone()));
        let request = json!({
            "worktreeId": terminal.workspace, "tabId": terminal.tab, "leafId": terminal.leaf,
        });
        self.client.tell(
            "pty:setHiddenRendererPty",
            json!({ "id": id, "hidden": false }),
        );
        let leaf = leaf.to_owned();
        self.client
            .ask("pty:attachPane", vec![request], move |desk, answer| {
                desk.terminal_attached(&leaf, &id, answer.unwrap_or_default());
            });
    }

    /// Starts the terminal of a pane in sight that has none, as after the computer was restarted or
    /// its workspace slept.
    fn wake_terminal(&mut self, leaf: &str) {
        let Some((terminal, _)) = self.terminals.all.get(leaf) else {
            return;
        };
        terminal.waking.set(false);
        let room = self.rooms.get(&terminal.workspace);
        let pane = room.and_then(|it| it.tabs.get(&terminal.tab)?.panes.get(leaf));
        let rests = pane.is_some_and(|it| it.terminal.is_none() && it.status.is_none());
        if rests && terminal.shown.get() {
            let pane = format!("{}:{leaf}", terminal.tab);
            let workspace = &terminal.workspace;
            let start = json!({ "type": "startPane", "workspace": workspace, "paneKey": pane });
            self.command(start);
        }
    }

    fn terminal_attached(&mut self, leaf: &str, id: &str, answer: Value) {
        let Some((terminal, name)) = self.terminals.all.get(leaf) else {
            return;
        };
        if terminal.id.borrow().as_deref() != Some(id) || terminal.stage.get() != Stage::Attaching {
            return;
        }
        let shown = &answer["terminal"];
        if answer["state"] != "attached" || shown["id"] != id {
            // Its terminal is gone; the layout says so in a moment.
            terminal.stage.set(Stage::Idle);
            return self.terminals.feeds.forget(id);
        }
        let number = |name: &str| shown[name].as_u64().unwrap_or(0);
        let size = Size {
            columns: (number("snapshotCols") as usize).max(2),
            rows: (number("snapshotRows") as usize).max(1),
        };
        terminal
            .emulator
            .restore(size, shown["snapshot"].as_str().unwrap_or_default());
        self.terminals
            .feeds
            .show(id, terminal.emulator.clone(), number("snapshotSeq"));
        {
            let mut name = lock(name);
            name.id = Some(id.to_owned());
            let early = std::mem::take(&mut name.early);
            if !early.is_empty() {
                self.terminals.feeds.write(id, early);
            }
        }
        terminal.stage.set(Stage::Attached);
        terminal.emulator.resize(terminal.view.size());
        self.tell_terminal_size(leaf);
        if let Some((terminal, _)) = self.terminals.all.get(leaf) {
            terminal.view.refresh();
        }
    }

    /// Claude does not say when a key stopped it, or allowed what it asked for. What it shows a moment
    /// later tells.
    fn key_typed(&mut self, leaf: &str) {
        self.unchanged = true;
        let Some((terminal, _)) = self.terminals.all.get(leaf) else {
            return;
        };
        let pane = format!("{}:{leaf}", terminal.tab);
        let Some(agent) = self.agents.get(&pane).filter(|it| it.kind == "claude") else {
            return;
        };
        let before = agent.work;
        if before != Work::Done && !terminal.watched.replace(true) {
            let leaf = leaf.to_owned();
            self.later(SETTLED, move |desk| {
                desk.unchanged = true;
                desk.infer_work(&leaf, &pane, before);
            });
        }
    }

    fn infer_work(&self, leaf: &str, pane: &str, before: Work) {
        let Some((terminal, _)) = self.terminals.all.get(leaf) else {
            return;
        };
        terminal.watched.set(false);
        let agent = self.agents.get(pane);
        if !terminal.shown.get() || agent.is_none_or(|it| it.work != before) {
            return;
        }
        let screen = terminal.emulator.text().to_lowercase();
        let works = screen.contains("esc to interrupt");
        let asks = screen.contains("esc to cancel");
        let infer = match before {
            Work::Working if !works && !asks => "agentStatus:inferInterrupt",
            Work::Waiting if works => "agentStatus:inferQuestionAnswered",
            Work::Waiting if !asks => "agentStatus:inferInterrupt",
            _ => return,
        };
        self.client.tell(infer, json!({ "paneKey": pane }));
    }

    fn tell_terminal_size(&self, leaf: &str) {
        let Some((terminal, _)) = self.terminals.all.get(leaf) else {
            return;
        };
        let (id, size, cell) = (
            terminal.id.borrow(),
            terminal.view.size(),
            terminal.view.cell(),
        );
        if let Some(id) = id
            .as_ref()
            .filter(|_| terminal.stage.get() == Stage::Attached)
        {
            self.client.tell(
                "pty:resize",
                json!({
                    "id": id, "cols": size.columns, "rows": size.rows,
                    "cell": { "width": (cell.width * 2.0) as u32, "height": (cell.height * 2.0) as u32 },
                }),
            );
        }
    }

    fn terminal_input(&mut self, leaf: &str, input: Input) {
        match input {
            Input::Resized(_) => self.tell_terminal_size(leaf),
            Input::Focused(true) => {
                self.pane_focused(leaf);
                self.blink_cursor();
            }
            Input::Link(url) => self.open_url(&url),
            Input::Paste => {
                self.paste_into_terminal(leaf);
            }
            Input::Middle => self.paste_selection(leaf),
            Input::Menu(_, _, false) if self.settings["terminalRightClickToPaste"] == true => {
                self.terminal_input(leaf, Input::Paste);
            }
            Input::Menu(x, y, _) => self.open_terminal_menu(leaf, x, y),
            Input::Selected => self.terminal_selected(leaf),
            Input::Hover(spot) => self.terminal_hover(leaf, spot),
            Input::ClickCell {
                column,
                row,
                x,
                y,
                button,
                command,
                shift,
            } => self.terminal_click_cell(leaf, column, row, (x, y), button, command, shift),
            Input::Text(_) | Input::Focused(false) => {}
        }
    }

    fn resolve_candidate_path(&self, leaf: &str, raw: &str) -> Option<(String, Option<String>)> {
        if raw.starts_with("//") || raw.starts_with("\\\\") {
            return None;
        }
        let terminal = self.terminals.get(leaf)?;
        let home = self.home_of(&terminal.workspace)?;
        let base = self
            .terminals
            .cwds
            .get(leaf)
            .cloned()
            .unwrap_or_else(|| home.folder.clone());
        let resolved = if let Some(rest) = raw.strip_prefix("~/") {
            let user_home = std::env::var("HOME").unwrap_or_default();
            if home.host.is_some() || user_home.is_empty() {
                raw.to_owned()
            } else {
                format!("{}/{}", user_home.trim_end_matches('/'), rest)
            }
        } else if raw.starts_with('/') {
            raw.to_owned()
        } else {
            let clean = raw.strip_prefix("./").unwrap_or(raw);
            format!("{}/{}", base.trim_end_matches('/'), clean)
        };
        Some((resolved, home.host))
    }

    fn cached_exists(&self, host: Option<&str>, path: &str) -> Option<bool> {
        let key = format!("{}::{path}", host.unwrap_or("local"));
        let (exists, ts) = self.terminals.paths_exist.get(&key)?;
        if *exists || ts.elapsed() < Duration::from_secs(10) {
            Some(*exists)
        } else {
            None
        }
    }

    fn query_terminal_paths(&mut self, leaf: &str, host: Option<String>, paths: Vec<String>) {
        let prefix = host.as_deref().unwrap_or("local").to_owned();
        let mut ask = Vec::new();
        for p in paths {
            let key = format!("{prefix}::{p}");
            if self.cached_exists(host.as_deref(), &p).is_none()
                && self.terminals.paths_pending.insert(key)
            {
                ask.push(p);
            }
        }
        if ask.is_empty() {
            return;
        }
        let own_leaf = leaf.to_owned();
        if let Some(conn) = host {
            let sent = ask.clone();
            self.client.ask(
                "fs:pathsExist",
                vec![json!({ "connectionId": conn, "filePaths": ask })],
                move |desk, ans| {
                    let now_t = std::time::Instant::now();
                    let list = ans
                        .ok()
                        .and_then(|v| v.as_array().cloned())
                        .unwrap_or_default();
                    for (i, p) in sent.into_iter().enumerate() {
                        let key = format!("{conn}::{p}");
                        desk.terminals.paths_pending.remove(&key);
                        let exists = list.get(i).is_some_and(|v| v["exists"] == true);
                        desk.terminals.paths_exist.insert(key, (exists, now_t));
                    }
                    let _ = own_leaf;
                },
            );
        } else {
            let sent = ask.clone();
            self.client
                .ask("shell:pathsExist", vec![json!(ask)], move |desk, ans| {
                    let now_t = std::time::Instant::now();
                    let list = ans
                        .ok()
                        .and_then(|v| v.as_array().cloned())
                        .unwrap_or_default();
                    for (i, p) in sent.into_iter().enumerate() {
                        let key = format!("local::{p}");
                        desk.terminals.paths_pending.remove(&key);
                        let exists = list.get(i).is_some_and(|v| *v == true);
                        desk.terminals.paths_exist.insert(key, (exists, now_t));
                    }
                    let _ = own_leaf;
                });
        }
    }

    /// Finds the best verified link at `(col, row)` of a terminal and its screen cells.
    fn terminal_link_at(
        &mut self,
        leaf: &str,
        col: usize,
        row: usize,
        verify_sync: bool,
    ) -> Option<(super::links::ResolvedLink, Vec<(usize, usize)>)> {
        let terminal = self.terminals.get(leaf)?.clone();
        // Refresh CWD lazily if we don't know it yet.
        if !self.terminals.cwds.contains_key(leaf) {
            if let Some(id) = terminal.id.borrow().clone() {
                let own_leaf = leaf.to_owned();
                self.client
                    .ask("pty:getCwd", vec![json!({ "id": id })], move |desk, ans| {
                        if let Ok(Value::String(cwd)) = ans {
                            if !cwd.is_empty() {
                                desk.terminals.cwds.insert(own_leaf, cwd);
                            }
                        }
                    });
            }
        }
        let wrapped = terminal.emulator.wrapped_line(col, row)?;
        if let Some((uri, cells)) = wrapped.osc8 {
            let link = if uri.starts_with("file://") {
                let p = crate::desk::files::linked(&uri);
                let spot = crate::desk::files::linked_spot(&uri);
                self.resolve_file_link(p, spot, None)
            } else {
                super::links::ResolvedLink::Web(uri)
            };
            return Some((link, cells));
        }
        let byte = wrapped.byte_at(row, col)?;
        let candidates = super::link_scan::candidates_at(&wrapped.text, byte);
        let mut to_query_host: Option<String> = None;
        let mut to_query: Vec<String> = Vec::new();
        for cand in candidates {
            let cells = wrapped.cells_in(cand.start, cand.end);
            match cand.kind {
                super::link_scan::LinkKind::Web(url) => {
                    return Some((super::links::ResolvedLink::Web(url), cells));
                }
                super::link_scan::LinkKind::Terminal(handle) => {
                    return Some((super::links::ResolvedLink::Terminal(handle), cells));
                }
                super::link_scan::LinkKind::File {
                    path, line, column, ..
                } => {
                    let Some((resolved, host)) = self.resolve_candidate_path(leaf, &path) else {
                        continue;
                    };
                    let spot = line.filter(|l| *l > 0).map(|l| gugugaga_kit::editor::Spot {
                        line: l,
                        column: column.filter(|c| *c > 0).unwrap_or(1),
                        length: 0,
                    });
                    // Workspace root links don't need an existence probe.
                    let trimmed = resolved.trim_end_matches('/');
                    let is_ws = self
                        .spaces
                        .values()
                        .flatten()
                        .any(|s| s.path.trim_end_matches('/') == trimmed);
                    if is_ws {
                        return Some((self.resolve_file_link(resolved, spot, host), cells));
                    }
                    match self.cached_exists(host.as_deref(), &resolved) {
                        Some(true) => {
                            return Some((self.resolve_file_link(resolved, spot, host), cells));
                        }
                        Some(false) => continue,
                        None if verify_sync && host.is_none() => {
                            let exists = std::path::Path::new(&resolved).exists();
                            let key = format!("local::{resolved}");
                            self.terminals
                                .paths_exist
                                .insert(key, (exists, std::time::Instant::now()));
                            if exists {
                                return Some((self.resolve_file_link(resolved, spot, None), cells));
                            }
                        }
                        None => {
                            to_query_host = host;
                            to_query.push(resolved);
                        }
                    }
                }
                super::link_scan::LinkKind::GithubRef { .. } => {}
            }
        }
        if !to_query.is_empty() {
            self.query_terminal_paths(leaf, to_query_host, to_query);
        }
        None
    }

    fn terminal_hover(&mut self, leaf: &str, spot: Option<(usize, usize, f64, f64)>) {
        self.unchanged = true;
        let Some(terminal) = self.terminals.get(leaf).cloned() else {
            return;
        };
        let Some((col, row, vx, vy)) = spot else {
            terminal.view.set_hover_link(None);
            self.hover_link_target(None);
            return;
        };
        if let Some((link, cells)) = self.terminal_link_at(leaf, col, row, false) {
            terminal.view.set_hover_link(Some(cells));
            let win_pt = terminal
                .view
                .convertPoint_toView(NSPoint::new(vx, vy), self.window.contentView().as_deref());
            let target = match link {
                super::links::ResolvedLink::Web(url) => {
                    Some((super::link_peek::LinkTarget::Web(url), (win_pt.x, win_pt.y)))
                }
                super::links::ResolvedLink::File {
                    path,
                    remote_host: None,
                    is_dir: false,
                    ..
                } if super::viewer::is_picture(&path) => Some((
                    super::link_peek::LinkTarget::Image(path),
                    (win_pt.x, win_pt.y),
                )),
                _ => None,
            };
            self.hover_link_target(target);
        } else {
            terminal.view.set_hover_link(None);
            self.hover_link_target(None);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn terminal_click_cell(
        &mut self,
        leaf: &str,
        col: usize,
        row: usize,
        (x, y): (f64, f64),
        button: u8,
        command: bool,
        shift: bool,
    ) {
        let gesture = if button == 2 {
            super::links::LinkGesture::Middle
        } else if command && shift {
            super::links::LinkGesture::ShiftCommand
        } else if command {
            super::links::LinkGesture::Command
        } else {
            super::links::LinkGesture::Plain
        };
        if let Some((link, _)) = self.terminal_link_at(leaf, col, row, true) {
            let anchor = self.terminals.get(leaf).map(|it| (it.view(), x, y));
            if self.click_resolved_link(link, gesture, super::links::LinkSource::Terminal, anchor) {
                if let Some(terminal) = self.terminals.get(leaf) {
                    terminal.emulator.clear_selection();
                    terminal.view.refresh();
                }
                return;
            }
        }
        if button == 2 {
            self.paste_selection(leaf);
        }
    }

    fn terminal_selected(&mut self, leaf: &str) {
        let terminal = self.terminals.get(leaf);
        if let Some(text) = terminal.and_then(|it| it.emulator.selected()) {
            self.terminals.selected = text;
        }
        if self.settings["terminalClipboardOnSelect"] == true {
            self.copy_from_terminal(leaf);
        }
    }

    /// Pastes what was selected last in any terminal, as X11 does.
    fn paste_selection(&mut self, leaf: &str) {
        let wanted = self.settings["primarySelectionMiddleClickPaste"] != false;
        let text = strip_gutter(&self.terminals.selected);
        let terminal = self.terminals.get(leaf);
        if let Some(terminal) = terminal.filter(|_| wanted && !text.is_empty()) {
            terminal.paste(&text);
        }
    }

    /// What is selected in the terminal with the keyboard, when it is one line that could be looked
    /// for elsewhere.
    pub(super) fn picked_in_terminal(&self) -> Option<String> {
        if !self.terminal_has_keyboard() {
            return None;
        }
        let (_, leaf) = self.current_pane()?;
        let text = self.terminals.get(&leaf?)?.emulator.selected()?;
        let text = text.trim();
        let fits = !text.is_empty() && !text.contains('\n') && text.len() < 200;
        fits.then(|| text.to_owned())
    }

    /// Makes the cursor of the terminal with the keyboard blink, for as long as one has it.
    pub(super) fn blink_cursor(&mut self) {
        if !std::mem::replace(&mut self.terminals.beats, true) {
            self.beat();
        }
    }

    fn beat(&mut self) {
        let wanted = self.settings["terminalCursorBlink"] != false && self.window.isKeyWindow();
        let holder = self.window.firstResponder();
        let mut views = self.terminals.all.values().map(|it| &it.0.view);
        let holds = |it: &&Retained<TerminalView>| {
            let view: *const TerminalView = &***it;
            holder
                .as_ref()
                .is_some_and(|it| Retained::as_ptr(it).cast() == view)
        };
        match views.find(holds) {
            Some(view) if wanted => view.blink(),
            view => {
                self.terminals.beats = false;
                if let Some(view) = view {
                    view.stop_blinking();
                }
                return;
            }
        }
        self.later(BEAT, |desk| {
            desk.unchanged = true;
            desk.beat();
        });
    }

    pub fn paste_into_terminal(&mut self, leaf: &str) {
        if self.backend.background {
            let text = gugugaga_kit::clipboard::read();
            if let Some(terminal) = self.terminals.get(leaf).filter(|_| !text.is_empty()) {
                terminal.view.paste_text(&text);
                return;
            }
        }
        let own = leaf.to_owned();
        self.client.ask(
            "clipboard:readPasteContent",
            vec![json!({})],
            move |desk, answer| {
                let Ok(content) = answer else {
                    let text = gugugaga_kit::clipboard::read();
                    if let Some(terminal) = desk.terminals.get(&own).filter(|_| !text.is_empty()) {
                        terminal.view.paste_text(&text);
                    }
                    return;
                };
                let files: Vec<String> = content["filePaths"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|it| it.as_str().filter(|p| !p.is_empty()).map(ToOwned::to_owned))
                    .collect();
                if !files.is_empty() {
                    desk.drop_files(&own, &files);
                    return;
                }
                let text = content["text"].as_str().unwrap_or_default();
                if content["hasImage"] == true && text.is_empty() {
                    let leaf_for_img = own.clone();
                    desk.client.ask(
                        "clipboard:saveImageAsTempFile",
                        vec![json!({})],
                        move |desk, saved| {
                            if let Ok(path) = saved {
                                if let Some(path) = path.as_str().filter(|p| !p.is_empty()) {
                                    desk.terminals.record_image(&leaf_for_img, path, true);
                                    desk.drop_files_inner(&leaf_for_img, &[path.to_owned()], true);
                                }
                            }
                        },
                    );
                    return;
                }
                if !text.is_empty() {
                    if let Some(terminal) = desk.terminals.get(&own) {
                        terminal.view.paste_text(text);
                    }
                }
            },
        );
    }

    pub(super) fn select_all_in_terminal(&self, leaf: &str) {
        if let Some(terminal) = self.terminals.get(leaf) {
            terminal.emulator.select_all();
            terminal.view.refresh();
        }
    }

    pub(super) fn reset_terminal(&mut self, leaf: &str) {
        let Some((terminal, _)) = self.terminals.all.get(leaf) else {
            return;
        };
        if let Some(id) = terminal.id.borrow().as_ref() {
            self.client.tell("pty:clearBuffer", json!({ "id": id }));
            self.terminals.feeds.write(id, "\u{1b}c".into());
        }
        terminal.emulator.forget_history();
        terminal.view.refresh();
    }

    /// Types the paths of files that were dropped on a terminal.
    pub(super) fn drop_files(&mut self, leaf: &str, files: &[String]) {
        self.drop_files_inner(leaf, files, false);
    }

    fn drop_files_inner(&mut self, leaf: &str, files: &[String], pasted: bool) {
        for path in files {
            if super::viewer::is_picture(path) {
                self.terminals.record_image(leaf, path, pasted);
            }
        }
        let Some(terminal) = self.terminals.get(leaf) else {
            return;
        };
        let paths: Vec<String> = files.iter().map(|it| quoted(it)).collect();
        terminal.view.paste_text(&(paths.join(" ") + " "));
        terminal.focus();
    }

    pub(super) fn run_in_terminal(&self, leaf: &str, text: &str, enter: bool) {
        let Some((terminal, _)) = self.terminals.all.get(leaf) else {
            return;
        };
        terminal.view.paste_text(text);
        if enter {
            if let Some(id) = terminal.id.borrow().as_ref() {
                self.terminals.feeds.write(id, "\r".into());
            }
        }
        terminal.focus();
    }

    /// Forgets what the current terminal has printed. The program in it draws its screen again.
    pub(super) fn clear_terminal(&mut self) {
        let Some((_, Some(leaf))) = self.current_pane() else {
            return;
        };
        let Some((terminal, _)) = self.terminals.all.get(&leaf) else {
            return;
        };
        if let Some(id) = terminal.id.borrow().as_ref() {
            self.client.tell("pty:clearBuffer", json!({ "id": id }));
            self.terminals.feeds.write(id, "\u{c}".into());
        }
        terminal.emulator.forget_history();
        terminal.view.refresh();
    }

    /// What is selected in the terminal with the keyboard, to be quoted.
    pub(super) fn quote_of_terminal(&self) -> Option<Quote> {
        let (_, leaf) = self.current_pane()?;
        self.quote_of_pane(&leaf?)
    }

    pub(super) fn quote_of_pane(&self, leaf: &str) -> Option<Quote> {
        let text = self.terminals.get(leaf)?.emulator.selected()?;
        (!text.trim().is_empty()).then(|| Quote {
            text: strip_gutter(&text).trim_end().to_owned(),
            source: String::new(),
            language: Some(String::new()),
        })
    }

    /// Copies what is selected in a terminal. False when nothing is.
    pub fn copy_from_terminal(&self, leaf: &str) -> bool {
        let text = self
            .terminals
            .get(leaf)
            .and_then(|it| it.emulator.selected());
        if let Some(text) = &text {
            let trimmed = if self.settings["terminalCopyTrimsGutter"] == false {
                text.clone()
            } else {
                strip_gutter(text)
            };
            gugugaga_kit::clipboard::write(&trimmed);
        }
        text.is_some()
    }

    /// Tells programs which colours they are shown in.
    pub fn tell_terminal_colors(&self) {
        let rgb = |it: Rgb| json!([it.0, it.1, it.2]);
        let palette = &self.terminals.palette;
        let ansi: Vec<Value> = (0..=255).map(|at| rgb(palette.indexed(at))).collect();
        self.client.tell(
            "pty:terminalViewAttributes",
            json!({
                "ansi": ansi, "foreground": rgb(palette.foreground),
                "background": rgb(palette.background), "cursor": rgb(palette.cursor),
            }),
        );
    }
}

/// Strips the common leading plain-space gutter that agent CLIs paint beside wrapped output.
fn strip_gutter(selection: &str) -> String {
    let lines: Vec<&str> = selection.split('\n').collect();
    let mut gutter = usize::MAX;
    for line in &lines {
        let text = line.strip_suffix('\r').unwrap_or(line);
        let indent = text.bytes().take_while(|it| *it == b' ').count();
        if indent < text.len() {
            gutter = gutter.min(indent);
        }
    }
    if gutter == usize::MAX || gutter == 0 {
        return selection.to_owned();
    }
    lines
        .iter()
        .map(|line| {
            let trimmed = line.strip_suffix('\r');
            let text = trimmed.unwrap_or(line);
            let cut = gutter.min(text.len());
            if trimmed.is_some() {
                format!("{}\r", &text[cut..])
            } else {
                text[cut..].to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A path as a shell takes it, in quotes only when it needs them.
fn quoted(path: &str) -> String {
    let plain = |it: char| it.is_alphanumeric() || "/._-+@:,".contains(it);
    if path.chars().all(plain) {
        path.to_owned()
    } else {
        format!("'{}'", path.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_paths() {
        assert_eq!(quoted("/a/文件.txt"), "/a/文件.txt");
        assert_eq!(quoted("/a b/$(x)"), "'/a b/$(x)'");
        assert_eq!(quoted("/it's"), r"'/it'\''s'");
    }

    #[test]
    fn trims_common_terminal_gutter() {
        assert_eq!(
            strip_gutter("    line 1\n      line 2\n\n    line 3"),
            "line 1\n  line 2\n\nline 3"
        );
        assert_eq!(
            strip_gutter("no gutter\n  indented"),
            "no gutter\n  indented"
        );
        assert_eq!(strip_gutter("   "), "   ");
    }

    #[test]
    fn follows_titles_but_not_their_spinners() {
        let titles = Titles::default();
        let title =
            |it: &str| json!({ "ptyId": "p", "facts": [{ "kind": "title", "rawTitle": it }] });
        assert!(titles.hear(&title("✳ 修登录")));
        assert!(!titles.hear(&title("⠂ 修登录")) && !titles.hear(&title("⠐ 修登录")));
        assert_eq!(titles.get("p").as_deref(), Some("修登录"));
        assert!(titles.hear(&title("~/demo")));
        assert_eq!(titles.get("p").as_deref(), Some("~/demo"));
        assert!(titles.hear(&title("⠂ ")) && titles.get("p").is_none());
        assert!(titles.hear(&json!({ "ptyId": "p", "facts": [{ "kind": "bell" }] })));
        let ended = json!({ "kind": "command-finished" });
        titles.hear(&title("vim"));
        assert!(titles.hear(&json!({ "ptyId": "p", "facts": [ended] })));
        assert_eq!(titles.get("p"), None);
        let own = json!({ "kind": "title", "rawTitle": "~" });
        titles.hear(&json!({ "ptyId": "p", "facts": [own, ended] }));
        assert_eq!(titles.get("p").as_deref(), Some("~"));
        assert_eq!(plain_title("OC | fix it"), "fix it");
    }
}
