//! The native interface: a window of AppKit views over the backend in this same process.
//!
//! All of it runs on the main thread. What the user does and what the backend says both come in
//! through [`enter`], one after the other. Whatever that changed is then described anew, and
//! `gugugaga_kit` brings the views in line.

#![deny(unsafe_code)]

mod agents;
mod brought;
mod chat;
mod clashes;
mod client;
mod closing;
mod commands;
mod compare;
mod compose;
mod details;
mod drag;
mod draw;
mod drive;
mod editor;
mod family;
mod files;
mod find;
mod folders;
mod graph;
mod groups;
mod handing;
mod handoff;
mod history;
mod home;
mod keys;
mod link_peek;
mod link_scan;
mod links;
mod marks;
mod mission;
mod model;
mod newcomer;
mod order;
mod palette;
mod parts;
mod pick;
mod picks;
mod quick;
mod reader;
mod refs;
mod removal;
mod room;
mod seeking;
mod seen;
mod settings;
mod shelf;
mod side;
mod sidebar;
mod spaces;
mod stage;
mod statusbar;
mod strangers;
mod strip;
mod switcher;
mod tabs;
mod terminals;
mod tidying;
mod viewer;
mod zoom;

use base64::{engine::general_purpose::STANDARD, Engine};
use gugugaga_kit::element::{row, stack, Cursor, Drag};
use gugugaga_kit::list::Place;
use gugugaga_kit::native::Native;
use gugugaga_kit::platform::{autorelease, MainThread, Size, Window};
use gugugaga_kit::theme::Theme;
use gugugaga_kit::tree::Tree;
use gugugaga_kit::views::Pane;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use tao::event_loop::EventLoopProxy;

use crate::backend::{new_id, now, Backend};
use crate::host::caught;
use crate::UserEvent;
use agents::Agent;
use brought::FileIcons;
use chat::Chat;
use client::Client;
use closing::Closed;
use commands::Keymap;
use compare::Comparison;
pub use drive::handle;
use editor::Document;
use keys::Chord;
use marks::Marks;
use model::{folder_project, Group, Project, Room, Space};
use reader::Reader;
use room::{Moving, View};
use side::Side;
use spaces::Trail;
use terminals::{Feeds, Terminals, Titles};

/// How many workspaces the user was in are remembered.
const VISITS: usize = 30;

/// Something for the desk to do, sent from another thread.
pub type Task = Box<dyn FnOnce(&mut Desk) + Send>;
type Turn = Box<dyn FnOnce(&mut Desk)>;
type Stream = Rc<dyn Fn(&mut Desk, &Value)>;

thread_local! {
    static DESK: RefCell<Option<Desk>> = const { RefCell::new(None) };
    static TURNS: RefCell<VecDeque<Turn>> = const { RefCell::new(VecDeque::new()) };
}

/// Which top-level surface occupies the center of the window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Workspace,
    Chat,
    History,
    Mission,
    Settings,
}

pub struct Desk {
    main: MainThread,
    backend: Backend,
    client: Client,
    /// How far the answers have come to what is asked for again and again.
    orders: HashMap<String, client::Order>,
    proxy: EventLoopProxy<UserEvent>,
    window: Window,
    tree: Tree,
    /// How much room there is, in the units everything is laid out in.
    size: Size,
    zoom: zoom::Zoom,
    /// Something changed since the desk was last shown.
    stale: bool,
    /// What was just done changed nothing but what a view draws by itself.
    unchanged: bool,
    /// Large views or buffers were dropped on this turn; hand unused pages back to macOS after autorelease.
    reclaim: bool,
    /// For when the desk is free again: menus wait for the user, and much can happen meanwhile.
    outside: Vec<Box<dyn FnOnce()>>,
    theme: Theme,
    icons: Rc<FileIcons>,
    chinese: bool,
    settings: Value,
    keymap: Keymap,
    /// What the menu bar offers at the moment.
    menu: Value,

    groups: Vec<Group>,
    projects: Vec<Project>,
    marks: Marks,
    /// By project, or by group for those that are just a folder.
    spaces: HashMap<String, Vec<Space>>,
    /// Workspaces git knows that are not listed, by their projects.
    strangers: HashMap<String, Vec<strangers::Stranger>>,
    stranger_view: Option<strangers::Strangers>,
    rooms: HashMap<String, Room>,
    /// The layout of all workspaces has arrived. Until then nothing is known to be missing.
    settled: bool,
    mode: Mode,
    /// Currently displayed standalone global chat (`Mode::Chat`).
    active_chat: Option<String>,
    /// Standalone global chats (`workspaceId == "__global__"`), synced from backend status.
    global_chats: HashMap<String, chat::GlobalChat>,
    /// Recently chosen `(agent, model)` pairs for the unified model picker.
    recent_models: Vec<chat::RecentModel>,
    /// User-starred favorite `(agent, model)` pairs persisted in `ui.json`.
    favorite_models: Vec<chat::RecentModel>,
    /// Whether the sidebar recent chats list is expanded beyond its compact cap.
    show_all_chats: bool,
    mission: mission::MissionState,
    /// What the agents in terminals do, by their panes.
    agents: HashMap<String, Agent>,
    seen: seen::Seen,
    /// Panes where an agent has ended, and those where a bell rang.
    over: HashSet<String>,
    rang: HashSet<String>,
    /// The agents there are to start, the user's own choice first.
    installed: Vec<String>,
    /// Whether initial agent detection has finished at least once, and whether a probe is running.
    agents_known: bool,
    agents_looking: bool,
    streams: HashMap<String, Stream>,
    terminals: Terminals,
    titles: Titles,
    /// The chats that were in sight, with what is written in them so far.
    chats: HashMap<String, Chat>,
    chat_images: chat::pictures::Pictures,
    drafts: chat::Drafts,
    chat_names: HashMap<String, String>,
    /// The workspace, the chat and the agent of a conversation, by the name its agent has for it.
    chat_of: HashMap<String, (String, String, String)>,
    /// Conversations that are only read here.
    readers: HashMap<String, Reader>,
    /// Persisted drafts per terminal pane when toggling terminal chat view (⇧⌘J).
    reader_drafts: HashMap<String, String>,
    history: history::HistoryState,
    settings_view: settings::SettingsState,
    /// The agents that can chat, which not all can.
    chatting: HashSet<String>,
    /// The page is drawn again in a second, because something on it counts them.
    ticking: bool,
    /// Holding `⌘`/`Ctrl` (or `⌥⌘`/`Ctrl+Alt` in `mod-enter` mode) while working previews alternate delivery.
    steer_preview: bool,
    steer_preview_gen: u64,

    workspace: Option<String>,
    views: HashMap<String, View>,
    /// Where the user was, the latest first.
    visits: Vec<String>,
    tab_visits: Vec<String>,
    /// The latest last.
    closed: Vec<Closed>,
    trail: Trail,
    /// Workspaces that send no notifications.
    muted: HashSet<String>,
    /// The files that are open, and numbers to tell them apart and which was used last.
    documents: Vec<Document>,
    nav: editor::EditorNav,
    md: editor::MdState,
    doc_stage: editor::DocStageState,
    review_loop: editor::ReviewLoopState,
    comparisons: Vec<Comparison>,
    clashes: Vec<clashes::Review>,
    graphs: graph::Graphs,
    drawing: Option<draw::Drawing>,
    next_document: u64,
    next_use: u64,
    side: Side,

    /// A tab to show, and a pane or a file to give the keyboard, as soon as they are there.
    wanted: Option<String>,
    /// That tab is only to be seen, and the keyboard stays where it is.
    wanted_quietly: bool,
    focus_wanted: Option<String>,
    /// A workspace and a pane to go to once the layout is known.
    awaited: Option<(String, String)>,
    /// A project that was just added, to be shown once its workspaces are known.
    expected: Option<String>,
    moving: Option<Moving>,
    moving_from: Option<f64>,
    carried: Option<drag::Carried>,
    /// A pane that has all the room of its tab.
    expanded: Option<(String, String)>,
    naming: Option<strip::Naming>,
    pane_naming: Option<(String, String, String)>,
    switching: Option<switcher::Switching>,
    viewer: Option<viewer::Viewer>,
    pasted_preview: Option<chat::PastedPreview>,
    rewind_preview: Option<chat::RewindPreviewModal>,
    goal_modal: Option<chat::GoalModal>,
    fork_prompt_modal: Option<chat::ForkPromptModal>,
    export_modal: Option<chat::export::ExportModal>,
    distribute_modal: Option<chat::distribute::DistributeModal>,
    handoff: Option<handoff::HandoffModal>,
    fork_modal: Option<handoff::ForkModal>,
    launch_modal: Option<agents::LaunchOptionsModal>,
    find: Option<find::Find>,

    sidebar_width: f64,
    sidebar_from: Option<f64>,
    sidebar_hidden: bool,
    sidebar_place: Rc<RefCell<Option<Place>>>,
    walk: sidebar::Walk,
    status_bar: statusbar::StatusBarState,
    stage: stage::StageState,
    quick: quick::QuickState,
    /// Projects, sections and workspaces of which nothing below is shown. Groups know this of
    /// themselves.
    folded: HashSet<String>,
    /// Whether the projects are listed that the user put away.
    shelf_open: bool,
    choices: sidebar::choices::Choices,
    peek: sidebar::peek::Peek,
    link_peek: link_peek::LinkPeek,
    picks: picks::Picks,
    inbox: sidebar::inbox::Inbox,
    tidying: tidying::Tidying,
    /// Workspaces that are being deleted.
    leaving: HashSet<String>,
    /// Rises whenever the current workspace is to come into sight, or another line of the sidebar, which
    /// then stands out for a moment.
    revealed: u64,
    sought: Option<String>,
    search: String,
    /// Where new projects go.
    new_projects: String,
    newcomer: Option<newcomer::Newcomer>,
    nest: Option<newcomer::Nest>,
    /// The user was told that the system blocks notifications.
    explained: bool,
    /// When the window opened.
    opened: u64,
    /// Workspaces in the order the sidebar shows them, which stays while the pointer is there.
    order: Vec<String>,
    order_held: bool,
    dialog: Option<parts::Dialog>,
    advice: editor::Advice,
    draft: Option<compose::Draft>,
    /// Workspaces that are being made.
    makings: compose::Makings,
    details: Option<details::Details>,
    palette: Option<palette::Palette>,
    pick: Option<pick::Pick>,
    notices: Vec<parts::Notice>,
    next_notice: u64,
}

/// Does something with the desk: now, or right after whoever has it is done. Then shows the outcome.
pub fn enter(work: impl FnOnce(&mut Desk) + 'static) {
    TURNS.with_borrow_mut(|turns| turns.push_back(Box::new(work)));
    let (outside, reclaim) = DESK
        .with(|desk| {
            let mut desk = desk.try_borrow_mut().ok()?;
            let Some(desk) = desk.as_mut() else {
                TURNS.with_borrow_mut(VecDeque::clear);
                return None;
            };
            autorelease(|| desk.take_turns());
            Some((
                std::mem::take(&mut desk.outside),
                std::mem::take(&mut desk.reclaim),
            ))
        })
        .unwrap_or_default();
    if reclaim {
        gugugaga_kit::memory::release();
        // Sweep once more after Core Animation commits the frame removing closed views.
        static SWEEP_PENDING: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        if !SWEEP_PENDING.swap(true, std::sync::atomic::Ordering::AcqRel) {
            let proxy = DESK.with(|desk| desk.borrow().as_ref().map(|d| d.proxy.clone()));
            if let Some(proxy) = proxy {
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    SWEEP_PENDING.store(false, std::sync::atomic::Ordering::Release);
                    let _ = proxy.send_event(UserEvent::Desk(Box::new(|_| {
                        gugugaga_kit::memory::release();
                    })));
                });
            } else {
                SWEEP_PENDING.store(false, std::sync::atomic::Ordering::Release);
            }
        }
    }
    for work in outside {
        work();
    }
}

/// Handles a menu edit action (`copy`, `cut`, `paste`, `selectAll`, `undo`, `redo`) directly on
/// the main thread when the file tree or code editor owns focus. Returns `true` if handled.
pub fn menu_edit(action: &str) -> bool {
    let mut taken = false;
    let (outside, reclaim) = DESK
        .with(|desk| {
            let mut desk = desk.try_borrow_mut().ok()?;
            let desk = desk.as_mut()?;
            if desk.acts_in_tree(action) || desk.edits(action) {
                taken = true;
                desk.stale = true;
                autorelease(|| desk.take_turns());
                Some((
                    std::mem::take(&mut desk.outside),
                    std::mem::take(&mut desk.reclaim),
                ))
            } else {
                None
            }
        })
        .unwrap_or_default();
    if reclaim {
        gugugaga_kit::memory::release();
    }
    for work in outside {
        work();
    }
    taken
}

/// Sends an editing action directly to the desk window's first responder as a fallback when
/// `NSApplication::sendAction` has no key window.
#[cfg(target_os = "macos")]
pub fn perform_edit_in_window(action: &str) -> bool {
    let window = look(|desk| desk.window.clone());
    window.is_some_and(|w| gugugaga_kit::views::perform_edit(&w, action))
}

/// Looks at the desk, unless something is being done with it.
fn look<T>(at: impl FnOnce(&Desk) -> T) -> Option<T> {
    DESK.with(|desk| desk.try_borrow().ok()?.as_ref().map(at))
}

/// Puts the interface into a window that was just made.
pub fn open(
    main: MainThread,
    backend: &Backend,
    proxy: &EventLoopProxy<UserEvent>,
    pane: &Pane,
    window: Window,
) {
    if backend.background {
        gugugaga_kit::clipboard::keep_to_ourselves();
    }
    let feeds = Feeds::new(backend.clone(), proxy.clone());
    let titles = Titles::default();
    let (events, output, heard) = (proxy.clone(), feeds.clone(), titles.clone());
    backend.deliver_desk_to(move |channel, arguments| {
        if channel == "pty:data" {
            return output.hear(arguments);
        }
        if channel == "pty:sideEffect" && !heard.hear(&arguments[0]) {
            return;
        }
        let (channel, arguments) = (channel.to_owned(), arguments.clone());
        let _ = events.send_event(UserEvent::Desk(Box::new(move |desk| {
            desk.hear(&channel, &arguments);
        })));
    });
    let size = pane.size();
    pane.on_resize(|_| enter(Desk::fit_window));
    // Shortcuts come before whatever has the keyboard.
    gugugaga_kit::chrome::watch_keys(&window, |code, typed, flags| {
        take_key(&Chord::pressed(code, typed, flags))
    });
    gugugaga_kit::chrome::watch_held(|flags| held_changed(&Chord::pressed(0, "", flags)));
    let desk = Desk {
        main,
        client: Client::new(backend.clone(), proxy.clone()),
        orders: HashMap::new(),
        proxy: proxy.clone(),
        backend: backend.clone(),
        tree: Tree::new(main, pane.view()),
        window,
        size,
        zoom: zoom::Zoom::default(),
        stale: true,
        unchanged: false,
        reclaim: false,
        outside: Vec::new(),
        theme: Theme::dark(),
        icons: Rc::default(),
        chinese: backend.speaks_chinese(),
        settings: Value::Null,
        keymap: Keymap::new(&Value::Null),
        menu: Value::Null,
        groups: Vec::new(),
        projects: Vec::new(),
        marks: Marks::default(),
        spaces: HashMap::new(),
        strangers: HashMap::new(),
        stranger_view: None,
        rooms: HashMap::new(),
        settled: false,
        mode: Mode::default(),
        active_chat: None,
        global_chats: HashMap::new(),
        recent_models: Vec::new(),
        favorite_models: Vec::new(),
        show_all_chats: false,
        mission: mission::MissionState::default(),
        agents: HashMap::new(),
        seen: seen::Seen::default(),
        over: HashSet::new(),
        rang: HashSet::new(),
        installed: Vec::new(),
        agents_known: false,
        agents_looking: true,
        streams: HashMap::new(),
        terminals: Terminals::new(main, feeds),
        titles,
        chats: HashMap::new(),
        chat_images: Default::default(),
        drafts: chat::Drafts::default(),
        chat_names: HashMap::new(),
        chat_of: HashMap::new(),
        readers: HashMap::new(),
        reader_drafts: HashMap::new(),
        history: history::HistoryState::default(),
        settings_view: settings::SettingsState::default(),
        chatting: HashSet::new(),
        ticking: false,
        steer_preview: false,
        steer_preview_gen: 0,
        workspace: None,
        views: HashMap::new(),
        visits: Vec::new(),
        tab_visits: Vec::new(),
        closed: Vec::new(),
        trail: Trail::default(),
        muted: HashSet::new(),
        documents: Vec::new(),
        nav: editor::EditorNav::default(),
        md: editor::MdState::default(),
        doc_stage: editor::DocStageState::default(),
        review_loop: editor::ReviewLoopState::default(),
        comparisons: Vec::new(),
        clashes: Vec::new(),
        graphs: graph::Graphs::default(),
        drawing: None,
        next_document: 0,
        next_use: 0,
        side: Side::default(),
        wanted: None,
        wanted_quietly: false,
        focus_wanted: None,
        awaited: None,
        expected: None,
        moving: None,
        moving_from: None,
        carried: None,
        expanded: None,
        naming: None,
        pane_naming: None,
        switching: None,
        viewer: None,
        pasted_preview: None,
        rewind_preview: None,
        goal_modal: None,
        fork_prompt_modal: None,
        export_modal: None,
        distribute_modal: None,
        handoff: None,
        fork_modal: None,
        launch_modal: None,
        find: None,
        sidebar_width: 280.0,
        sidebar_from: None,
        sidebar_hidden: false,
        sidebar_place: Rc::default(),
        walk: sidebar::Walk::default(),
        status_bar: statusbar::StatusBarState::default(),
        stage: stage::StageState::default(),
        quick: quick::QuickState::default(),
        folded: HashSet::new(),
        shelf_open: false,
        choices: sidebar::choices::Choices::default(),
        peek: sidebar::peek::Peek::default(),
        link_peek: link_peek::LinkPeek::default(),
        picks: picks::Picks::default(),
        inbox: sidebar::inbox::Inbox::default(),
        tidying: tidying::Tidying::default(),
        leaving: HashSet::new(),
        revealed: 0,
        sought: None,
        search: String::new(),
        new_projects: String::new(),
        newcomer: None,
        nest: None,
        explained: false,
        opened: now(),
        order: Vec::new(),
        order_held: false,
        dialog: None,
        advice: editor::Advice::default(),
        draft: None,
        makings: compose::Makings::default(),
        details: None,
        palette: None,
        pick: None,
        notices: Vec::new(),
        next_notice: 0,
    };
    DESK.set(Some(desk));
    enter(Desk::begin);
}

/// Whether a key is a shortcut, which is then carried out.
fn take_key(chord: &Chord) -> bool {
    gugugaga_kit::views::let_go();
    let taken = DESK.with(|desk| {
        let mut desk = desk.try_borrow_mut().ok()?;
        let desk = desk.as_mut()?;
        desk.cancel_steer_preview();
        Some(desk.shortcut(chord))
    });
    let taken = taken.unwrap_or(false);
    if taken {
        // What it does waited until the desk was free.
        enter(|_| {});
    }
    taken
}

/// Some of the keys that are held together with others were let go, or pressed.
fn held_changed(held: &Chord) {
    let cares = DESK.with(|desk| {
        let desk = desk.try_borrow().ok()?;
        let desk = desk.as_ref()?;
        let chat_working = desk
            .current_chat()
            .and_then(|id| desk.chats.get(&id))
            .is_some_and(chat::Chat::is_working);
        Some(desk.switching.is_some() || desk.steer_preview || chat_working)
    });
    if cares == Some(true) {
        let held = held.clone();
        enter(move |desk| {
            let mut changed = false;
            if desk.switching.is_some() {
                desk.keys_let_go(&held);
                changed = true;
            }
            if desk.note_held_modifiers(&held) {
                changed = true;
            }
            if !changed {
                desk.unchanged = true;
            }
        });
    }
}

/// Its window is gone, and everything in it.
pub fn close() {
    DESK.with(|desk| {
        if let Ok(mut desk) = desk.try_borrow_mut() {
            *desk = None;
        }
    });
}

/// What the window shows, as a base64 PNG.
pub fn picture() -> Value {
    let take = |desk: &RefCell<Option<Desk>>| {
        let desk = desk.try_borrow().ok()?;
        let desk = desk.as_ref()?;
        desk.window.snapshot_png(desk.theme.background)
    };
    let shown = caught(|| DESK.with(take)).unwrap_or_default();
    shown.map_or(Value::Null, |it| json!(STANDARD.encode(it)))
}

impl Desk {
    fn take_turns(&mut self) {
        // What is shown can make views speak up, which takes another turn, but not forever.
        for _ in 0..12 {
            while let Some(turn) = TURNS.with_borrow_mut(VecDeque::pop_front) {
                let before = std::mem::replace(&mut self.stale, true);
                if let Err(message) = caught(|| turn(self)) {
                    self.complain(message);
                }
                if std::mem::take(&mut self.unchanged) {
                    self.stale = before;
                }
            }
            if !std::mem::take(&mut self.stale) {
                break;
            }
            if let Err(message) = caught(|| self.show()) {
                self.tree.reset();
                self.complain(message);
                self.stale = false;
                break;
            }
        }
    }

    pub(super) fn cancel_steer_preview(&mut self) {
        self.steer_preview_gen = self.steer_preview_gen.wrapping_add(1);
        self.steer_preview = false;
    }

    fn current_chat_can_preview_steer(&self) -> bool {
        if self.is_covered() {
            return false;
        }
        let Some(id) = self.current_chat() else {
            return false;
        };
        let Some(chat) = self.chats.get(&id) else {
            return false;
        };
        chat.is_working() && (chat.is_writing_focused() || chat.queued_count() > 0)
    }

    /// Updates the delayed modifier-hold steer preview state. Returns true if visible UI state changed.
    fn note_held_modifiers(&mut self, held: &Chord) -> bool {
        let mod_enter = self.settings["nativeChatSendShortcut"].as_str() == Some("mod-enter");
        let chord_held = if mod_enter {
            held.command && held.option && !held.shift
        } else {
            held.command && !held.option && !held.shift
        };
        let active = chord_held && self.current_chat_can_preview_steer();
        if !active {
            let was = self.steer_preview;
            self.cancel_steer_preview();
            return was;
        }
        if self.steer_preview {
            return false;
        }
        self.steer_preview_gen = self.steer_preview_gen.wrapping_add(1);
        let gen = self.steer_preview_gen;
        self.later(std::time::Duration::from_millis(150), move |desk| {
            if desk.steer_preview_gen == gen && desk.current_chat_can_preview_steer() {
                desk.steer_preview = true;
            } else {
                desk.unchanged = true;
            }
        });
        false
    }

    /// Does something after a while.
    fn later(&self, after: std::time::Duration, work: impl FnOnce(&mut Self) + Send + 'static) {
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            std::thread::sleep(after);
            let _ = proxy.send_event(UserEvent::Desk(Box::new(work)));
        });
    }

    /// Does something that may take a moment on a thread of its own, and goes on with what comes of it.
    fn aside<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Backend) -> T + Send + 'static,
        then: impl FnOnce(&mut Self, T) + Send + 'static,
    ) {
        let (backend, proxy) = (self.backend.clone(), self.proxy.clone());
        std::thread::spawn(move || {
            let made = work(&backend);
            let turn: Task = Box::new(move |desk| then(desk, made));
            let _ = proxy.send_event(UserEvent::Desk(turn));
        });
    }

    fn note_viewing(&self) {
        let in_room = self.mode == Mode::Workspace;
        let mut panes = HashSet::new();
        if in_room {
            if let Some(ws) = self.workspace.as_deref() {
                if let (Some(room), Some(view)) = (self.rooms.get(ws), self.views.get(ws)) {
                    for tab_id in view.tabs.values() {
                        if let Some(tab) = room.tabs.get(tab_id) {
                            if tab.kind == "agent-session" {
                                panes.insert(crate::backend::chat_pane(&tab.entity));
                            } else if let Some((exp_tab, exp_leaf)) =
                                self.expanded.as_ref().filter(|it| it.0 == tab.id)
                            {
                                panes.insert(format!("{exp_tab}:{exp_leaf}"));
                            } else {
                                for leaf in tab.panes.keys() {
                                    panes.insert(format!("{}:{leaf}", tab.id));
                                }
                            }
                        }
                    }
                }
            }
        }
        self.backend
            .note_viewing(self.workspace.clone(), in_room, panes);
    }

    fn show(&mut self) {
        let spaces = &self.spaces;
        let there = |id: &str| spaces.values().flatten().any(|it| it.id == id);
        self.picks.retain(there);
        let agents = &self.agents;
        self.inbox.picks.retain(|it| agents.contains_key(it));
        self.note_viewing();
        self.follow_chats();
        self.follow_history();
        self.follow_readers();
        self.follow_clashes();
        self.follow_documents();
        self.follow_advice();
        self.follow_comparisons();
        self.follow_graphs();
        self.follow_side();
        self.look_around();
        self.blink_cursor();
        self.order_spaces();
        self.show_menu_bar();
        let mut parts = Vec::new();
        if self.sidebar_span() > 0.0 {
            parts.push(self.sidebar());
            let width = self.sidebar_span() - 1.0;
            parts.push(
                row([gugugaga_kit::element::upright_line(self.theme.border)])
                    .key("sidebar edge")
                    .name("sidebar edge")
                    .width(1.0)
                    .stretch()
                    .cursor(Cursor::ResizeColumns)
                    .on_drag(parts::hears(move |desk: &mut Self, drag: Drag| {
                        let from = *desk.sidebar_from.get_or_insert(width);
                        desk.sidebar_width =
                            (from + drag.x).clamp(sidebar::NARROWEST, sidebar::WIDEST);
                        if drag.ended {
                            desk.sidebar_from = None;
                            desk.remember();
                        }
                    })),
            );
        }
        match self.mode {
            Mode::Chat => {
                let stage_el = stage::maybe_inset_stage(
                    &self.theme,
                    self.stage.layout,
                    self.global_chat_page(),
                );
                parts.push(stage_el.grow().key("global-chat"));
                if let Some(panel) = self.side_panel() {
                    parts.extend([self.side_edge(), panel]);
                }
            }
            Mode::History => {
                parts.push(self.history_page().grow().key("history"));
            }
            Mode::Mission => {
                parts.push(self.mission_page().grow().key("mission"));
            }
            Mode::Settings => {
                parts.push(self.settings_page().grow().key("settings"));
            }
            Mode::Workspace => {
                let room = self.room().key("room");
                let center = stage::maybe_inset_stage(&self.theme, self.stage.layout, room);
                parts.push(center.grow());
                if let Some(panel) = self.side_panel() {
                    parts.extend([self.side_edge(), panel]);
                }
            }
        }
        let base = if let Some(bar) = self.status_bar() {
            gugugaga_kit::element::column([
                row(parts).stretch().grow().key("desk"),
                gugugaga_kit::element::line(self.theme.border),
                bar,
            ])
            .background(self.theme.background)
            .key("shell")
        } else {
            row(parts)
                .stretch()
                .background(self.theme.background)
                .key("desk")
        };
        let mut layers = vec![base];
        layers.extend(self.turn_island_layer());
        layers.extend(self.offer_layer());
        layers.extend(self.model_picker_layer());
        layers.extend(self.peek_layer());
        layers.extend(self.link_peek_layer());
        layers.extend(self.palette_layer());
        layers.extend(self.switcher_layer());
        layers.extend(self.draft_layer());
        layers.extend(self.details_layer());
        layers.extend(self.pick_layer());
        layers.extend(self.quick_modal_layer());
        layers.extend(self.viewer_layer());
        layers.extend(self.pasted_preview_layer());
        layers.extend(self.rewind_preview_layer());
        layers.extend(self.goal_modal_layer());
        layers.extend(self.fork_prompt_modal_layer());
        layers.extend(self.export_modal_layer());
        layers.extend(self.distribute_modal_layer());
        if let Some(card) = self.global_review_card() {
            let stack_col = gugugaga_kit::element::column([card])
                .align(gugugaga_kit::element::Align::End)
                .gap(10.0)
                .place(None, Some(16.0), Some(42.0), None);
            layers.push(
                gugugaga_kit::element::row([stack_col])
                    .key("bottom right overlay stack")
                    .lets_through(),
            );
        }
        layers.extend(self.resources_modal_layer());
        layers.extend(self.handoff_layer());
        layers.extend(self.fork_modal_layer());
        layers.extend(self.launch_options_layer());
        layers.extend(self.stranger_layer());
        layers.extend(self.tidying_layer());
        layers.extend(self.newcomer_layer());
        layers.extend(self.guide_layer());
        layers.extend(self.dialog_layer());
        layers.extend(self.carry_layer());
        layers.extend(self.zoom_layer());
        let notices = self.notice_layer();
        let mut whole = stack(layers);
        if let Some(notices) = notices {
            whole = whole.with(notices);
        }
        self.tree.show(whole);
        self.tree.arrange(self.size.width, Some(self.size.height));
        self.place_media();
        self.give_focus();
    }

    /// Nothing in the window has the keyboard.
    fn keyboard_is_free(&self) -> bool {
        self.window.keyboard_is_free()
    }

    /// Gives the keyboard to the pane that should have it, once it is there. When what had it is
    /// gone, that is the current one.
    fn give_focus(&mut self) {
        let is_free = self.keyboard_is_free();
        if self.asks_only() && !is_free {
            // Nothing typed now is meant for what lies below.
            self.window.clear_focus();
            return;
        }
        if self.side.has_keys && !is_free {
            // Somebody clicked elsewhere.
            self.side.has_keys = false;
        }
        if self.side.has_keys && self.side_is_open() || self.walks(is_free) {
            return;
        }
        if self.watches_helper() {
            return;
        }
        if is_free && !self.is_covered() && self.current_chat().is_some() {
            self.tree.focus("composer");
            return;
        }
        let current = || self.current_keys();
        let wanted = self
            .focus_wanted
            .clone()
            .or_else(|| is_free.then(current).flatten());
        let Some(leaf) = wanted.filter(|_| !self.is_covered()) else {
            return;
        };
        if let Some(path) = leaf.strip_prefix(tabs::FILE) {
            if self.focus_document(path) {
                self.focus_wanted = None;
            }
            return;
        }
        if self.readers.contains_key(&leaf) {
            if self.tree.focus(&format!("{}{leaf}", reader::SAY)) {
                self.focus_wanted = None;
            }
            return;
        }
        if let Some(terminal) = self.terminals.get(&leaf) {
            if terminal.view().is_mounted() {
                self.focus_wanted = None;
                terminal.focus();
            }
        }
    }

    fn begin(&mut self) {
        self.client.ask("ui:get", vec![], |desk, ui| {
            let ui = ui.unwrap_or_default();
            if let Some(width) = ui["sidebarWidth"].as_f64() {
                desk.sidebar_width = width.clamp(sidebar::NARROWEST, sidebar::WIDEST);
            }
            desk.side.restore(&ui);
            desk.status_bar.restore(&ui);
            desk.stage.restore(&ui);
            desk.zoom.restore(&ui);
            desk.fit_window();
            desk.choices.restore(&ui);
            desk.graphs.restore(&ui);
            desk.seen.restore(&ui);
            desk.inbox.restore(&ui);
            desk.history.restore(&ui);
            let own = &ui["desk"];
            desk.sidebar_hidden = own["sidebarHidden"] == true;
            if let Some(folder) = own["newProjects"].as_str() {
                folder.clone_into(&mut desk.new_projects);
            }
            desk.inbox.open = own["inbox"] == true;
            desk.recent_models = own["recentModels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(chat::RecentModel::read)
                .collect();
            desk.favorite_models = own["favoriteModels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(chat::RecentModel::read)
                .collect();
            let muted = ui["notificationsMutedByWorktree"].as_object();
            let muted = muted.into_iter().flatten().filter(|it| *it.1 == true);
            desk.muted = muted.map(|it| it.0.clone()).collect();
            let list = |name: &str| own[name].as_array().cloned().unwrap_or_default();
            let names = |all: Vec<Value>| {
                let all = all.into_iter();
                all.filter_map(|it| it.as_str().map(ToOwned::to_owned))
            };
            desk.visits.extend(names(list("visits")));
            desk.tab_visits.extend(names(list("tabVisits")));
            desk.folded.extend(names(list("folded")));
            for (workspace, view) in own["views"].as_object().into_iter().flatten() {
                let view = View::read(view);
                desk.views.entry(workspace.clone()).or_insert(view);
            }
            // A notification can have brought the user somewhere already.
            if desk.workspace.is_none() {
                desk.workspace = own["workspace"].as_str().map(Into::into);
                desk.want_keys();
            }
        });
        self.client.ask("settings:get", vec![], |desk, settings| {
            desk.settings = settings.unwrap_or_default();
            desk.restyle();
            desk.need_looks();
            desk.look_what_was_brought();
            desk.look_for_agents();
        });
        self.subscribe("layout.subscribe", json!({}), Self::hear_layout);
        self.subscribe("agentSession.subscribeStatus", json!({}), Self::hear_chats);
        self.client
            .call("agentSession.agents", json!({}), |desk, all| {
                let all = all.unwrap_or_default();
                let all = all["agents"].as_array().into_iter().flatten();
                let names = all.filter_map(|it| it["agent"].as_str());
                desk.chatting = names.map(Into::into).collect();
                desk.rebind_uninstalled_blank_chat();
            });
        self.client
            .ask("agentStatus:getSnapshot", vec![], |desk, all| {
                for agent in all.unwrap_or_default().as_array().into_iter().flatten() {
                    desk.hear_agent(agent);
                }
            });
        self.client.ask("pty:listSessions", vec![], |desk, all| {
            for it in all.unwrap_or_default().as_array().into_iter().flatten() {
                if let (Some(id), Some(title)) = (it["id"].as_str(), it["title"].as_str()) {
                    desk.titles.learn(id, title);
                }
            }
        });
        self.client.ask("keybindings:get", vec![], |desk, known| {
            desk.learn_keys(&known.unwrap_or_default());
        });
        let parent = "repos:getDefaultCreateProjectParent";
        self.client.ask(parent, vec![], |desk, folder| {
            let folder = folder.unwrap_or_default();
            // The user may have chosen another one before.
            if desk.new_projects.is_empty() {
                desk.new_projects = folder.as_str().unwrap_or_default().to_owned();
            }
        });
        self.client.ask("session:get", vec![], |desk, session| {
            let session = session.unwrap_or_default();
            desk.recall_drafts(&session["chatDrafts"]);
        });
        self.load_projects();
        self.begin_guide();
        self.load_status_limits();
        self.begin_resources();
        self.backend.desk_ready();
    }

    /// Follows something the backend publishes piece by piece.
    fn subscribe(
        &mut self,
        method: &str,
        params: Value,
        hear: impl Fn(&mut Self, &Value) + 'static,
    ) -> String {
        let id = format!("desk-{}", new_id());
        self.streams.insert(id.clone(), Rc::new(hear));
        let request = json!({ "subscriptionId": id, "method": method, "params": params });
        self.client.tell("runtime:subscribe", request);
        id
    }

    /// Something happened in the backend.
    fn hear(&mut self, channel: &str, arguments: &Value) {
        let first = &arguments[0];
        if let Some(id) = channel.strip_prefix("runtime:subscription:") {
            if let Some(stream) = self.streams.get(id).cloned() {
                if first["ok"] == true {
                    stream(self, &first["result"]);
                } else {
                    let reason = first["error"]["message"].as_str().unwrap_or("?");
                    eprintln!("[desk] {reason}");
                    self.stream_refused(id, reason);
                }
            }
            return;
        }
        match channel {
            "repos:changed" => self.load_projects(),
            "modelProviders:changed" => self.hear_model_providers_changed(first),
            "lsp:diagnostics" => self.hear_lsp_diagnostics(first),
            "worktrees:changed" => {
                if let Some(project) = first["repoId"].as_str() {
                    self.load_spaces(project);
                }
            }
            "settings:changed" => self.settings_changed(first),
            "gugugaga:theme" => self.restyle(),
            "agentStatus:set" => self.hear_agent(first),
            "agentStatus:clear" => {
                self.agent_gone(first["paneKey"].as_str().unwrap_or_default());
            }
            "pty:sideEffect" => self.hear_terminal(first),
            "worktrees:unreadChanged" => {
                let id = first["worktreeId"].as_str().unwrap_or_default();
                let spaces = self.spaces.values_mut().flatten();
                for space in spaces.filter(|it| it.id == id) {
                    space.unread = first["isUnread"] == true;
                }
            }
            "ui:activateWorktree" => {
                if let Some(id) = first["worktreeId"].as_str() {
                    self.go_to(id);
                }
            }
            "ui:openChat" => {
                if let Some(id) = first["sessionId"].as_str().filter(|s| !s.is_empty()) {
                    self.jump_to_chat(id);
                }
            }
            "ui:focusTerminal" => {
                let text = |name: &str| first[name].as_str().unwrap_or_default();
                let pane = format!("{}:{}", text("tabId"), text("leafId"));
                self.go_to_pane(text("worktreeId"), &pane);
            }
            "keybindings:changed" => self.learn_keys(first),
            "desk:command" => self.run_command(first.as_str().unwrap_or_default()),
            "repos:clone-progress" => self.hear_clone(first),
            "projectGroups:scanNestedProgress" => self.hear_nest(first),
            "ui:focusEditorTab" => {
                let text = |name: &str| first[name].as_str().unwrap_or_default();
                self.go_to_pane(text("worktreeId"), text("paneKey"));
            }
            "ui:dismissWorkspaceOverlays" => self.uncover(),
            "ui:toggleWorktreePalette" => self.toggle_palette(),
            "ui:openSettings" => self.open_settings(settings::Page::General),
            "plugins:changed" => {
                self.need_looks();
                self.look_what_was_brought();
                self.hear_plugins();
                self.forget_advice();
            }
            "plugins:autoUpdateChanged" => self.hear_plugin_updates(first),
            "rateLimits:update" => self.hear_limits(first),
            "workspaceSpace:progress" => self.hear_measuring(first),
            "workspaceCleanup:scanProgress" => self.hear_scan(first),
            "notifications:blocked" => self.explain_silence(),
            "window:active-changed" if first == true => {
                self.refresh_settings_on_focus();
            }
            "window:close-requested" => {
                self.finish_typing();
                self.save_drafts();
                self.remember();
                self.leave();
            }
            "fs:changed" => self.hear_files(arguments),
            "fs:fileChanged" => self.hear_file(arguments),
            "notebook:kernelFrame" => self.hear_notebook_frame(first),
            "worktrees:gitStatusMetadataChanged" => self.hear_git(arguments),
            "ui:toggleRightSidebar" => self.toggle_side(),
            "ui:appMenuPaste" => {
                if !self.acts_in_tree("paste") && !self.edits("paste") {
                    self.backend
                        .tell_shell(json!({ "op": "app.action", "name": "paste" }));
                }
            }
            "ui:appMenuSelectionAction" => {
                let what = first.as_str().unwrap_or_default();
                if !self.acts_in_tree(what) && !self.edits(what) {
                    self.backend
                        .tell_shell(json!({ "op": "app.action", "name": first }));
                }
            }
            "ui:toggleLeftSidebar" => self.toggle_sidebar(),
            "terminal:zoom" => self.zoom(first.as_str().unwrap_or_default()),
            "model3d:pick" => self.hear_3d_pick(first),
            _ => {}
        }
    }

    /// A bell rang in a terminal the user may not see.
    fn hear_terminal(&mut self, news: &Value) {
        let facts = news["facts"].as_array();
        let rang = facts.is_some_and(|all| all.iter().any(|it| it["kind"] == "bell"));
        if let Some(pane) = news["paneKey"].as_str().filter(|_| rang) {
            // Agents say themselves what they want.
            if !self.agents.contains_key(pane) {
                self.rang.insert(pane.to_owned());
            }
        }
    }

    /// The system keeps notifications from the user, who may not know.
    fn explain_silence(&mut self) {
        if std::mem::replace(&mut self.explained, true) {
            return;
        }
        let said = self.say(
            "系统不允许咕咕嘎嘎发通知，所以 Agent 做完或在等你时不会有提醒。",
            "The system blocks notifications from GuguGaga, so nothing tells you when an agent is done or waits.",
        );
        let act = parts::on(|desk| {
            desk.client
                .tell("notifications:openSystemSettings", Value::Null);
        });
        let title = self.say("打开系统设置", "Open System Settings");
        self.warn(said.into(), Some((title.into(), act)));
    }

    fn hear_layout(&mut self, piece: &Value) {
        if piece["type"] == "snapshot" {
            self.rooms.clear();
        }
        for change in piece["workspaces"].as_array().into_iter().flatten() {
            let Some(key) = change["key"].as_str() else {
                continue;
            };
            if change["change"] == "removed" {
                self.rooms.remove(key);
                if self.terminals.retain(key, &[]) {
                    self.reclaim = true;
                }
                continue;
            }
            let room = Room::read(&change["layout"]);
            let leaves: Vec<&str> = room
                .tabs
                .values()
                .filter_map(|it| it.split.as_ref())
                .flat_map(model::Split::all)
                .collect();
            if self.terminals.retain(key, &leaves) {
                self.reclaim = true;
            }
            if self
                .rooms
                .get(key)
                .is_some_and(|before| before.tabs.len() > room.tabs.len())
            {
                self.reclaim = true;
            }
            let leaves: Vec<String> = leaves.into_iter().map(Into::into).collect();
            // A tab that was asked for is there now.
            if let Some(view) = self.views.get_mut(key) {
                view.follow(self.rooms.get(key), &room);
            }
            let wanted = self.wanted.clone().filter(|it| room.tabs.contains_key(it));
            let group = wanted
                .as_ref()
                .and_then(|it| room.group_of(it))
                .map(ToOwned::to_owned);
            self.rooms.insert(key.to_owned(), room);
            if let (Some(tab), Some(group)) = (wanted, group) {
                self.wanted = None;
                let quiet = std::mem::take(&mut self.wanted_quietly);
                let (keys, walks) = (self.side.has_keys, self.walk.has_keys);
                self.show_tab(&group, &tab);
                if quiet {
                    (self.focus_wanted, self.side.has_keys) = (None, keys);
                    self.walk.has_keys = walks;
                }
            }
            // Panes whose terminal has just started, or is another one now.
            for leaf in leaves {
                self.attach_terminal(&leaf);
            }
        }
        let panes: HashSet<String> = self
            .rooms
            .values()
            .flat_map(|it| it.tabs.values())
            .flat_map(|tab| tab.panes.keys().map(|leaf| format!("{}:{leaf}", tab.id)))
            .collect();
        self.over.retain(|it| panes.contains(it));
        self.rang.retain(|it| panes.contains(it));
        let there = |(tab, leaf): &(String, String)| panes.contains(&format!("{tab}:{leaf}"));
        self.expanded = self.expanded.take().filter(there);
        if !std::mem::replace(&mut self.settled, true) {
            self.want_keys();
            if let Some((workspace, pane)) = self.awaited.take() {
                self.go_to_pane(&workspace, &pane);
            }
        }
    }

    fn load_projects(&mut self) {
        self.client.ask("projectGroups:list", vec![], |desk, all| {
            let all = all.unwrap_or_default();
            let all = all.as_array().into_iter().flatten();
            desk.groups = all.map(Group::read).collect();
        });
        self.client
            .ask("folderWorkspaces:list", vec![], |desk, all| {
                let all = all.unwrap_or_default();
                desk.spaces
                    .retain(|project, _| !project.starts_with("group:"));
                let known: Vec<String> = desk
                    .groups
                    .iter()
                    .map(|it| folder_project(&it.id))
                    .collect();
                let all = all.as_array().into_iter().flatten();
                for item in all {
                    if let Some(space) =
                        Space::of_folder(item).filter(|it| known.contains(&it.project))
                    {
                        desk.spaces
                            .entry(space.project.clone())
                            .or_default()
                            .push(space);
                    }
                }
            });
        self.client.ask("repos:list", vec![], |desk, all| {
            let all = all.unwrap_or_default();
            let all = all.as_array().into_iter().flatten();
            desk.projects = all.map(Project::read).collect();
            desk.mark_projects();
            let ids: Vec<String> = desk.projects.iter().map(|it| it.id.clone()).collect();
            desk.spaces
                .retain(|project, _| ids.contains(project) || project.starts_with("group:"));
            for id in ids {
                desk.load_spaces(&id);
            }
        });
    }

    fn load_spaces(&mut self, project: &str) {
        if project.starts_with("group:") {
            // These come all at once, whenever one of them changes.
            return;
        }
        let id = project.to_owned();
        let request = json!({ "repoId": id, "executionHostId": "local" });
        self.ask_anew(
            format!("spaces of {id}"),
            "worktrees:listDetected",
            request,
            move |desk, answer| {
                let answer = answer.unwrap_or_else(|error| json!({ "error": error }));
                if answer["status"] == "stale" {
                    desk.spaces.insert(id.clone(), Vec::new());
                    return;
                }
                let Some(all) = answer["worktrees"].as_array() else {
                    return eprintln!("[desk] no workspaces of {id}: {answer}");
                };
                let others = all.iter().filter_map(strangers::Stranger::read);
                desk.strangers.insert(id.clone(), others.collect());
                let all: Vec<Space> = all.iter().filter_map(Space::read).collect();
                let first = all.iter().find(|it| it.main).or(all.first());
                let first = first.map(|it| it.id.clone());
                desk.spaces.insert(id.clone(), all);
                if let Some(first) = first.filter(|_| desk.expected.as_ref() == Some(&id)) {
                    desk.expected = None;
                    desk.enter_workspace(&first);
                }
            },
        );
    }

    /// Shows a workspace, opening a native chat tab (or terminal when preferred) if nothing is open.
    fn go_to(&mut self, workspace: &str) {
        self.enter_workspace(workspace);
        let room = self.rooms.get(workspace);
        if self.settled && room.is_none_or(|it| it.groups.is_empty()) {
            let prefer_blank = self.settings["defaultTuiAgent"].as_str() == Some("blank");
            let has_chat_agent = self
                .installed
                .iter()
                .any(|a| self.chatting.contains(a.as_str()));
            if !prefer_blank && has_chat_agent {
                self.new_workspace_session(workspace, None);
            } else {
                self.new_terminal();
            }
        }
    }

    /// Shows a workspace as it is.
    fn enter_workspace(&mut self, workspace: &str) {
        self.cleanup_unused_global_chat(None);
        self.mode = Mode::Workspace;
        self.workspace = Some(workspace.to_owned());
        self.makings.leave();
        self.want_keys();
        self.visits.retain(|it| it != workspace);
        self.visits.insert(0, workspace.to_owned());
        self.visits.truncate(VISITS);
        self.trail.go(workspace);
        if self.space(workspace).is_some_and(|it| it.unread) {
            self.update_space(workspace, json!({ "isUnread": false }));
        }
        self.tell_views();
    }

    fn toggle_sidebar(&mut self) {
        self.sidebar_hidden = self.sidebar_span() > 0.0;
        self.side.prefer_panel = false;
        self.remember();
    }

    /// Keeps what the window looked like for the next start.
    fn remember(&self) {
        let there = |it: &&String| !self.settled || self.rooms.contains_key(*it);
        let views = self.views.iter().filter(|it| there(&it.0));
        let views: serde_json::Map<_, _> = views.map(|it| (it.0.clone(), it.1.write())).collect();
        let mut folded: Vec<&String> = self.folded.iter().collect();
        folded.sort();
        // Nobody waits for a workspace that was being made when the app is opened again.
        let before = self.makings.before.as_ref();
        let before = before.filter(|_| self.makings.is_watched());
        let workspace = self.workspace.as_ref().or(before);
        let recent_models: Vec<Value> = self.recent_models.iter().map(|it| it.write()).collect();
        let favorite_models: Vec<Value> =
            self.favorite_models.iter().map(|it| it.write()).collect();
        let own = json!({
            "workspace": workspace, "sidebarHidden": self.sidebar_hidden, "visits": self.visits,
            "tabVisits": self.tab_visits, "newProjects": self.new_projects,
            "views": views, "folded": folded, "inbox": self.inbox.open,
            "recentModels": recent_models,
            "favoriteModels": favorite_models,
            "stage": self.stage.write(),
        });
        let mut ui = json!({
            "sidebarWidth": self.sidebar_width, "desk": own,
            // Cleaning up leaves the workspace alone that is open.
            "lastActiveWorktreeId": workspace,
        });
        self.side.keep(&mut ui);
        self.status_bar.keep(&mut ui);
        self.choices.keep(&mut ui);
        self.graphs.keep(&mut ui);
        self.inbox.keep(&mut ui);
        self.history.keep(&mut ui);
        self.client.tell("ui:set", ui);
    }

    /// Tells the backend which tabs are looked at, for `gugugaga` commands and other devices.
    fn tell_views(&self) {
        let all = self.views.iter();
        let all: serde_json::Map<_, _> = all.map(|it| (it.0.clone(), it.1.write())).collect();
        self.client
            .tell("runtime:syncWindowGraph", json!({ "viewByWorkspace": all }));
        self.remember();
    }

    /// Changes settings here and for everyone else. The backend tells only the others.
    pub fn change_settings(&mut self, updates: Value) {
        // Persist to backend first so any follow-up RPCs queued by `settings_changed`
        // (such as `preflight:detectAgents`) observe the new settings immediately.
        self.client.tell("settings:set", updates.clone());
        self.settings_changed(&updates);
    }

    fn settings_changed(&mut self, updates: &Value) {
        if let (Some(own), Some(new)) = (self.settings.as_object_mut(), updates.as_object()) {
            own.extend(new.clone());
        }
        self.restyle();
        let of_rows = ["diffDefaultView", "diffCollapseUnchangedRegions"];
        if of_rows.iter().any(|it| updates.get(it).is_some()) {
            self.arrange_comparisons();
        }
        if updates.get("pluginIconTheme").is_some() {
            self.load_file_icons();
        }
        let of_agents = ["agentCmdOverrides", "disabledTuiAgents", "defaultTuiAgent"];
        if of_agents.iter().any(|it| updates.get(it).is_some()) {
            self.look_for_agents();
        }
    }

    fn restyle(&mut self) {
        let dark = match self.settings["theme"].as_str() {
            Some("dark") => true,
            Some("light") => false,
            _ => self.backend.is_dark(),
        };
        self.chinese = self.backend.reads_chinese(&self.settings["uiLanguage"]);
        self.theme = self.chosen_theme(dark);
        let palette = self.theme.terminal.clone();
        self.terminals.restyle(&self.settings, palette);
        self.restyle_documents();
        self.tell_terminal_colors();
    }
}
