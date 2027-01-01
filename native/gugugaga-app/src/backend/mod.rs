//! The app's backend: answers what the native interface asks, and tells it what changed.
//!
//! Every channel belongs to the module that owns its data. A handler either answers at once, in
//! the order requests arrived, or hands back work that may wait on a disk, a program or the
//! network.

mod agents;
mod attention;
mod awake;
pub mod chat;
mod clock;
mod control;
mod doc_versions;
mod document;
mod door;
mod files;
mod finish;
mod folders;
mod formatter;
mod git;
mod history;
mod installed;
mod keybindings;
mod launches;
mod layout;
pub mod lsp;
mod markdown;
mod methods;
pub mod model_providers;
pub mod multitable;
mod notebook;
mod notices;
mod permissions;
mod picture;
mod plugins;
mod preferences;
mod previews;
mod programs;
mod projects;
mod resources;
mod review_media;
mod runtime;
mod search;
mod secrets;
mod session;
mod shell;
mod skills;
mod steering;
mod tabs;
mod terminals;
mod watch;
pub mod web;
mod wire;
mod workspace_state;
mod wrappers;

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;
use tao::event_loop::EventLoopProxy;

use crate::host::{caught, lock};
use crate::UserEvent;

pub use chat::{pane_key as chat_pane, permissions as chat_permissions};
pub use clock::local as local_time;
pub use document::Document;
pub use files::signature;
pub use formatter::USUAL as FORMATTED;
pub use history::parse_iso_ms;
pub use launches::{permissions as terminal_permissions, takes_model};
pub(crate) use previews::linked_picture;
pub use projects::{sha256_hex as sha256, workspace_id};
pub use shell::VERSION;

pub type Answer = Result<Value, String>;
/// Hears events as values: the channel and the arguments its listeners get.
type DeskSink = Box<dyn Fn(&str, &Value) + Send + Sync>;

/// The native main window the user works in.
pub const MAIN: u32 = 1;

pub enum Reply {
    Now(Answer),
    /// Runs on a thread of its own.
    Later(Box<dyn FnOnce() -> Answer + Send>),
}

impl Reply {
    pub fn ok(value: Value) -> Option<Self> {
        Some(Self::Now(Ok(value)))
    }
    pub fn done() -> Option<Self> {
        Self::ok(wire::undefined())
    }
    pub fn later(work: impl FnOnce() -> Answer + Send + 'static) -> Option<Self> {
        Some(Self::Later(Box::new(work)))
    }
}

/// One request from a page, with `undefined` arguments and fields already left out.
pub struct Call {
    pub window: u32,
    pub channel: String,
    pub args: Vec<Value>,
}

impl Call {
    pub fn arg(&self, index: usize) -> &Value {
        self.args.get(index).unwrap_or(&Value::Null)
    }
    /// A field of the first argument, which is how most requests carry theirs.
    pub fn text(&self, name: &str) -> &str {
        self.arg(0)[name].as_str().unwrap_or_default()
    }
}

#[derive(Clone)]
pub struct Backend(Arc<Inner>);

pub struct Inner {
    proxy: EventLoopProxy<UserEvent>,
    /// Receives backend events for the native main window.
    desk: RwLock<Option<Arc<DeskSink>>>,
    /// Requests to the main thread that expect a value.
    waiters: Mutex<HashMap<u64, Sender<Value>>>,
    next: AtomicU64,
    windows: Mutex<Vec<u32>>,
    pub data: PathBuf,
    pub home: PathBuf,
    pub background: bool,
    pub preferences: preferences::Preferences,
    pub keybindings: keybindings::Keybindings,
    pub session: session::Session,
    pub projects: projects::Projects,
    pub folders: folders::Folders,
    pub runtime: runtime::Runtime,
    pub layout: layout::Layout,
    pub lsp: lsp::LspManager,
    pub terminals: terminals::Terminals,
    pub agents: agents::Agents,
    pub chats: chat::Chats,
    pub history: history::History,
    pub workspace_state: workspace_state::WorkspaceState,
    pub door: door::Door,
    pub tabs: tabs::Tabs,
    pub previews: previews::Previews,
    pub model_providers: model_providers::ModelProviders,
    pub secrets: secrets::Secrets,
    pub steering: steering::Steering,
    pub plugins: Arc<plugins::Plugins>,
    pub notebooks: notebook::Notebooks,
    notices: notices::Notices,
    pub watches: watch::Watches,
    shell: shell::Shell,
}

impl std::ops::Deref for Backend {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl Backend {
    pub fn start(proxy: EventLoopProxy<UserEvent>, background: bool) -> Self {
        // Git and the agents wait for what the user's shell says, so it is asked first of all.
        std::thread::spawn(programs::environment);
        let home = crate::platform::home_dir();
        let data = std::env::var_os("GUGUGAGA_DEV_USER_DATA_PATH")
            .map_or_else(|| crate::platform::default_data_dir(&home), PathBuf::from);
        let state = data.join("state");
        if background {
            shell::only_note(&data);
        }
        let backend = Self(Arc::new(Inner {
            proxy,
            desk: RwLock::default(),
            waiters: Mutex::default(),
            next: AtomicU64::new(1),
            windows: Mutex::default(),
            background,
            preferences: preferences::Preferences::open(&state, &home),
            keybindings: keybindings::Keybindings::at(&home),
            session: session::Session::open(&state),
            projects: projects::Projects::open(&state, &home),
            folders: folders::Folders::open(&state),
            runtime: runtime::Runtime::default(),
            layout: layout::Layout::open(&state),
            lsp: lsp::LspManager::default(),
            terminals: terminals::Terminals::default(),
            agents: agents::Agents::open(&state),
            chats: chat::Chats::open(&state),
            history: history::History::open(&state, &home),
            workspace_state: workspace_state::WorkspaceState::open(&state),
            door: door::Door::at(&data),
            tabs: tabs::Tabs::default(),
            previews: previews::Previews::default(),
            model_providers: model_providers::ModelProviders::open(&state),
            secrets: secrets::Secrets::at(&data),
            steering: steering::Steering::default(),
            plugins: plugins::Plugins::open(&data, &state),
            notebooks: notebook::Notebooks::default(),
            notices: notices::Notices::default(),
            watches: watch::Watches::default(),
            shell: shell::Shell::default(),
            data,
            home,
        }));
        if let Some(socket) = std::env::var_os("GUGUGAGA_TEST_CONTROL") {
            control::start(&backend, socket.as_ref());
        }
        if !backend.door.open(&backend) {
            std::process::exit(0);
        }
        if let Err(error) = wrappers::write(&backend.data) {
            eprintln!("[backend] agents cannot report what they do: {error}");
        }
        let own = backend.clone();
        std::thread::spawn(move || {
            own.terminals.find_again(&own);
        });
        chat::rest::start(&backend);
        plugins::start(&backend);
        awake::start(&backend);
        backend
    }

    pub fn deliver_desk_to(&self, sink: impl Fn(&str, &Value) + Send + Sync + 'static) {
        let mut desk = self.desk.write().unwrap_or_else(PoisonError::into_inner);
        *desk = Some(Arc::new(Box::new(sink)));
    }

    /// Asks for something the way a page does. `then` hears the answer, on whatever thread has it.
    pub fn ask_from(
        &self,
        window: u32,
        channel: &str,
        args: Vec<Value>,
        then: impl FnOnce(Answer) + Send + 'static,
    ) {
        let call = Call {
            window,
            channel: channel.to_owned(),
            args,
        };
        match caught(|| self.route(&call)) {
            Ok(Some(Reply::Now(answer))) => then(answer.map(wire::decode)),
            Ok(Some(Reply::Later(work))) => {
                std::thread::spawn(move || {
                    then(caught(work).and_then(|it| it).map(wire::decode));
                });
            }
            Ok(None) => {
                eprintln!("[backend] no handler for {channel}");
                then(Err(format!("{channel} is not available yet")));
            }
            Err(message) => then(Err(message)),
        }
    }

    /// The native interface is there and can be used.
    pub fn desk_ready(&self) {
        self.shell.ready();
        attention::count(self);
    }

    pub fn speaks_chinese(&self) -> bool {
        shell::chinese(self)
    }

    pub fn reads_chinese(&self, language: &Value) -> bool {
        shell::reads_chinese(self, language)
    }

    pub fn is_dark(&self) -> bool {
        self.shell.is_dark()
    }

    /// The native interface has another menu bar now.
    pub fn show_menu(&self, items: Value) {
        shell::show_menu(self, items);
    }

    /// Whether another agent started the one in a pane, and waits for it.
    pub fn is_helper(&self, pane: &str) -> bool {
        steering::is_helper(self, pane)
    }

    /// Tells the backend what the native window currently has in front of the user.
    pub fn note_viewing(
        &self,
        workspace: Option<String>,
        in_room: bool,
        panes: std::collections::HashSet<String>,
    ) {
        self.shell.note_viewing(workspace, in_room, panes);
    }

    // ---- from pages ----

    fn route(&self, call: &Call) -> Option<Reply> {
        preferences::answer(self, call)
            .or_else(|| keybindings::answer(self, call))
            .or_else(|| session::answer(self, call))
            .or_else(|| terminals::answer(self, call))
            .or_else(|| agents::answer(self, call))
            .or_else(|| history::answer(self, call))
            .or_else(|| formatter::answer(self, call))
            .or_else(|| files::answer(self, call))
            .or_else(|| lsp::answer(self, call))
            .or_else(|| watch::answer(self, call))
            .or_else(|| previews::answer(self, call))
            .or_else(|| git::answer(self, call))
            .or_else(|| projects::answer(self, call))
            .or_else(|| runtime::answer(self, call))
            .or_else(|| notices::answer(self, call))
            .or_else(|| installed::answer(self, call))
            .or_else(|| model_providers::answer(self, call))
            .or_else(|| resources::answer(self, call))
            .or_else(|| skills::answer(self, call))
            .or_else(|| steering::answer(self, call))
            .or_else(|| permissions::answer(call))
            .or_else(|| plugins::answer(self, call))
            .or_else(|| notebook::answer(self, call))
            .or_else(|| markdown::answer(self, call))
            .or_else(|| multitable::answer(self, call))
            .or_else(|| doc_versions::answer(self, call))
            .or_else(|| review_media::answer(self, call))
            .or_else(|| workspace_state::answer(self, call))
            .or_else(|| shell::answer(self, call))
    }

    /// Resolves the directory path for any workspace id (worktree, bot home, or folder workspace).
    pub fn workspace_folder(&self, workspace: &str) -> Option<String> {
        if let Some(id) = workspace.strip_prefix("folder:") {
            return self.folders.path(workspace).or_else(|| {
                self.projects
                    .folder_workspace(id)
                    .and_then(|fw| fw["folderPath"].as_str().map(Into::into))
            });
        }
        projects::workspace_path(workspace).map(Into::into)
    }

    /// Asks for something the way the interface does, from inside.
    pub fn request(&self, channel: &str, argument: Value) -> Answer {
        let call = Call {
            window: 0,
            channel: channel.to_owned(),
            args: vec![argument],
        };
        match self.route(&call) {
            Some(Reply::Now(answer)) => answer,
            Some(Reply::Later(work)) => work(),
            None => Err(format!("{channel} is not available yet")),
        }
    }

    fn window_opened(&self, window: u32) {
        let mut windows = lock(&self.windows);
        if !windows.contains(&window) {
            windows.push(window);
        }
    }

    fn window_closed(&self, window: u32) {
        lock(&self.windows).retain(|it| *it != window);
        self.runtime.forget(window);
        self.terminals.unseen(window);
        self.notebooks.close_window(window);
    }

    /// Tells one page. `arguments` is the array its listeners receive.
    pub fn emit(&self, window: u32, channel: &str, arguments: &Value) {
        if window == MAIN {
            let desk = self.desk.read().unwrap_or_else(PoisonError::into_inner);
            let desk = desk.clone();
            if let Some(desk) = desk {
                desk(channel, arguments);
            }
        }
    }

    pub fn emit_all(&self, channel: &str, arguments: &Value) {
        for window in lock(&self.windows).clone() {
            self.emit(window, channel, arguments);
        }
    }

    pub fn emit_others(&self, except: u32, channel: &str, arguments: &Value) {
        for window in lock(&self.windows).clone() {
            if window != except {
                self.emit(window, channel, arguments);
            }
        }
    }

    // ---- to and from the main thread, which owns the windows ----

    pub fn tell_shell(&self, message: Value) {
        if is_elsewhere(&message) {
            return;
        }
        let _ = self.proxy.send_event(UserEvent::Backend(message));
    }

    /// Waits for the main thread, so never call this on it.
    pub fn ask_shell(&self, message: Value) -> Value {
        self.ask_shell_within(message, None)
    }

    /// Gives up after a while, for answers a web page can hold back.
    pub fn ask_shell_within(&self, mut message: Value, limit: Option<Duration>) -> Value {
        if is_elsewhere(&message) {
            return Value::Null;
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (sender, answer) = channel();
        lock(&self.waiters).insert(id, sender);
        message["id"] = id.into();
        self.tell_shell(message);
        let Some(limit) = limit else {
            return answer.recv().unwrap_or_default();
        };
        answer.recv_timeout(limit).unwrap_or_else(|_| {
            lock(&self.waiters).remove(&id);
            Value::Null
        })
    }

    /// What the main thread reports. It must not be kept waiting.
    pub fn event(&self, message: &Value) {
        if let Some(id) = message["re"].as_u64() {
            if let Some(waiter) = lock(&self.waiters).remove(&id) {
                let _ = waiter.send(message["value"].clone());
            }
            return;
        }
        shell::event(self, message);
    }

    /// The state of a checkout changed: a commit, a switch, something staged.
    pub fn git_changed(&self, folder: &str) {
        if let Some(repo) = self.projects.repo_at(folder) {
            let change = json!([{ "repoId": repo, "worktreePaths": [folder] }]);
            self.emit_all("worktrees:gitStatusMetadataChanged", &change);
        }
    }

    /// Writes what is still only in memory. Called before the process ends.
    pub fn flush(&self) {
        self.preferences.flush();
        self.session.flush();
        self.projects.flush();
        self.folders.flush();
        self.plugins.flush();
        self.layout.flush();
        self.agents.flush();
        self.chats.flush();
        self.model_providers.flush();
        self.history.flush();
        self.workspace_state.flush();
        self.lsp.stop_all();
    }
}

fn is_elsewhere(_message: &Value) -> bool {
    false
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_millis() as u64)
}

/// A random (version 4) UUID.
pub fn new_id() -> String {
    let mut bytes = [0_u8; 16];
    crate::platform::fill_random(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    [
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..],
    ]
    .join("-")
}
