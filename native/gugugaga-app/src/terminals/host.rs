//! The terminal process. It holds every terminal and its screen, and serves one app at a time.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Error, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::process::{Child, Command};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::frame::Frame;
use super::program::{Activity, Turn};
use super::pty::{self, Size};
use super::screen::{Ask, Fact, Screen, FOREGROUND};
use crate::host::lock;

/// With no terminal and no app left there is nothing to stay for.
const IDLE: Duration = Duration::from_secs(20);
/// Text the app has not shown yet. Above the first the program has to wait; below the second it goes on.
const MOST_UNREAD: u64 = 1 << 20;
const FEW_UNREAD: u64 = 1 << 18;
/// How long a program that was asked to stop may take.
const PATIENCE: Duration = Duration::from_secs(3);

/// The app hears of what a terminal it does not show prints at most this often.
const STIR: Duration = Duration::from_secs(5);

struct Host {
    terminals: Mutex<HashMap<String, Arc<Terminal>>>,
    app: Mutex<App>,
    /// The colours terminals are shown in, once the app has said.
    colors: Mutex<Vec<[u8; 3]>>,
    /// Executable fingerprint captured at launch so rebuilt apps can detect a stale host.
    stamp: String,
    socket: std::path::PathBuf,
}

struct App {
    /// Counts connections, so an old one's end does not end the new one.
    connection: u64,
    frames: Option<Sender<Vec<u8>>>,
    since: Instant,
}

struct Terminal {
    id: String,
    /// Tells apart two terminals that had the same id.
    incarnation: String,
    process: i32,
    master: File,
    keys: Sender<Vec<u8>>,
    state: Mutex<State>,
    /// Told when the app has read more, or has gone.
    read: Condvar,
    /// What the app wants to find again after a restart.
    note: Value,
}

struct State {
    screen: Screen,
    size: Size,
    sequence: u64,
    /// The start of a character whose rest has not arrived.
    partial: Vec<u8>,
    /// Shown in a window, whose emulator then also answers what programs ask.
    attached: bool,
    /// Where the output stood when its window put it out of sight.
    hidden_at: Option<u64>,
    stirred: Option<Instant>,
    unread: u64,
    /// Typed once the shell shows its first prompt.
    command: Option<String>,
}

/// Runs until nobody needs it.
pub fn run(socket: &Path) -> Result<(), Error> {
    // Signals meant for the app that started this must not end the terminals.
    // SAFETY: neither call touches memory; failing is harmless.
    unsafe {
        libc::setsid();
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
        libc::signal(libc::SIGINT, libc::SIG_IGN);
    }
    // A socket somebody still answers belongs to them.
    if UnixStream::connect(socket).is_ok() {
        return Ok(());
    }
    let _ = std::fs::remove_file(socket);
    let listener = UnixListener::bind(socket)?;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
    let host = Arc::new(Host {
        terminals: Mutex::default(),
        app: Mutex::new(App {
            connection: 0,
            frames: None,
            since: Instant::now(),
        }),
        colors: Mutex::default(),
        stamp: super::exe_stamp(),
        socket: socket.to_owned(),
    });
    let watching = Arc::clone(&host);
    let own = socket.to_owned();
    std::thread::spawn(move || loop {
        std::thread::sleep(IDLE / 10);
        let app = lock(&watching.app);
        let idle = app.frames.is_none() && app.since.elapsed() > IDLE;
        if idle && lock(&watching.terminals).is_empty() {
            let _ = std::fs::remove_file(&own);
            std::process::exit(0);
        }
    });
    for stream in listener.incoming().flatten() {
        let host = Arc::clone(&host);
        std::thread::spawn(move || host.serve(stream));
    }
    Ok(())
}

impl Host {
    fn serve(self: Arc<Self>, stream: UnixStream) {
        let Ok(mut writer) = stream.try_clone() else {
            return;
        };
        let (frames, waiting) = channel::<Vec<u8>>();
        let connection = {
            let mut app = lock(&self.app);
            app.connection += 1;
            app.frames = Some(frames);
            app.connection
        };
        self.forget_reader();
        std::thread::spawn(move || {
            for frame in waiting {
                if writer.write_all(&frame).is_err() {
                    break;
                }
            }
            let _ = writer.shutdown(std::net::Shutdown::Both);
        });
        let mut reader = BufReader::with_capacity(1 << 16, stream);
        while let Ok(frame) = Frame::read(&mut reader) {
            match frame {
                Frame::Text { id, text, .. } => {
                    if let Some(terminal) = lock(&self.terminals).get(&id) {
                        let _ = terminal.keys.send(text.into_bytes());
                    }
                }
                Frame::Message(message) => {
                    let result = self.answer(&message);
                    if let Some(id) = message["id"].as_u64() {
                        self.send(&Frame::Message(match result {
                            Ok(value) => json!({ "re": id, "value": value }),
                            Err(error) => json!({ "re": id, "error": error }),
                        }));
                    }
                }
            }
        }
        let mut app = lock(&self.app);
        if app.connection == connection {
            app.frames = None;
            app.since = Instant::now();
            drop(app);
            self.forget_reader();
        }
    }

    /// Nobody reads what terminals print any more, so none of them waits.
    fn forget_reader(&self) {
        for terminal in lock(&self.terminals).values() {
            let mut state = lock(&terminal.state);
            state.leave();
            state.hidden_at = None;
            terminal.read.notify_all();
        }
    }

    fn send(&self, frame: &Frame) {
        if let Some(frames) = &lock(&self.app).frames {
            let _ = frames.send(frame.encode());
        }
    }

    fn terminal(&self, message: &Value) -> Result<Arc<Terminal>, String> {
        let id = message["terminal"].as_str().unwrap_or_default();
        let found = lock(&self.terminals).get(id).cloned();
        found.ok_or_else(|| "The terminal has ended".into())
    }

    fn answer(self: &Arc<Self>, message: &Value) -> Result<Value, String> {
        match message["op"].as_str().unwrap_or_default() {
            "hello" => Ok(json!({
                "process": std::process::id(),
                "stamp": self.stamp,
                "terminals": lock(&self.terminals).len(),
            })),
            "retire" => {
                if lock(&self.terminals).is_empty() {
                    let _ = std::fs::remove_file(&self.socket);
                    std::thread::spawn(|| {
                        std::thread::sleep(Duration::from_millis(20));
                        std::process::exit(0);
                    });
                    Ok(json!(true))
                } else {
                    Ok(json!(false))
                }
            }
            "list" => Ok(lock(&self.terminals)
                .values()
                .map(|it| it.describe())
                .collect()),
            "start" => self.start(message).map_err(|error| error.to_string()),
            "attach" => {
                let terminal = self.terminal(message)?;
                let mut state = lock(&terminal.state);
                state.screen.flush_expired_sync();
                state.attached = true;
                state.hidden_at = None;
                state.unread = 0;
                let lines = message["lines"].as_u64().map(|it| it as usize);
                Ok(terminal.snapshot(&state, lines))
            }
            "hide" => {
                let terminal = self.terminal(message)?;
                let mut state = lock(&terminal.state);
                if state.attached {
                    state.leave();
                    state.hidden_at = Some(state.sequence);
                    terminal.read.notify_all();
                }
                Ok(Value::Null)
            }
            "show" => {
                let terminal = self.terminal(message)?;
                let mut state = lock(&terminal.state);
                if let Some(at) = state.hidden_at.take() {
                    state.attached = true;
                    // Said before anything it prints from here on.
                    self.send(&Frame::Message(json!({
                        "ev": "shown",
                        "terminal": terminal.id,
                        "sequence": state.sequence,
                        "missed": at != state.sequence,
                    })));
                }
                Ok(Value::Null)
            }
            "colors" => {
                let colors = serde_json::from_value(message["colors"].clone());
                *lock(&self.colors) = colors.map_err(|error| error.to_string())?;
                Ok(Value::Null)
            }
            "snapshot" => {
                let terminal = self.terminal(message)?;
                let mut state = lock(&terminal.state);
                state.screen.flush_expired_sync();
                let lines = message["lines"].as_u64().map(|it| it as usize);
                Ok(terminal.snapshot(&state, lines))
            }
            "look" => {
                let terminal = self.terminal(message)?;
                let mut state = lock(&terminal.state);
                state.screen.flush_expired_sync();
                let (text, shown) = state
                    .screen
                    .read(message["lines"].as_u64().unwrap_or(200) as usize);
                Ok(json!({
                    "text": text, "shown": shown, "sequence": state.sequence,
                    "title": state.screen.title(), "folder": state.screen.folder(),
                    "takesPastes": state.screen.takes_pastes(),
                }))
            }
            "read" => {
                let terminal = self.terminal(message)?;
                let mut state = lock(&terminal.state);
                let count = message["count"].as_u64().unwrap_or(0);
                state.unread = state.unread.saturating_sub(count);
                if state.unread < FEW_UNREAD {
                    terminal.read.notify_all();
                }
                Ok(Value::Null)
            }
            "resize" => {
                let terminal = self.terminal(message)?;
                let size = size(message);
                let mut state = lock(&terminal.state);
                if state.size != size {
                    state.size = size;
                    state.screen.resize(size.columns.into(), size.rows.into());
                    pty::resize(&terminal.master, size).map_err(|error| error.to_string())?;
                }
                Ok(Value::Null)
            }
            "clear" => {
                lock(&self.terminal(message)?.state).screen.clear_history();
                Ok(Value::Null)
            }
            "signal" => {
                let terminal = self.terminal(message)?;
                let number = pty::signal_number(message["signal"].as_str().unwrap_or_default())
                    .ok_or("Unknown signal")?;
                let group = pty::foreground(&terminal.master).unwrap_or(terminal.process);
                pty::signal(-group, number);
                Ok(Value::Null)
            }
            "process" => Ok(self.terminal(message)?.processes()),
            "stop" => {
                self.terminal(message)?.stop();
                Ok(Value::Null)
            }
            _ => Err("Unknown request".into()),
        }
    }

    fn start(self: &Arc<Self>, message: &Value) -> Result<Value, Error> {
        let text = |name: &str| message[name].as_str().unwrap_or_default().to_owned();
        let program: Vec<&str> = message["program"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let (file, arguments) = program
            .split_first()
            .ok_or_else(|| Error::other("no program to start"))?;
        let mut command = Command::new(file);
        command.args(arguments).env_clear();
        for (name, value) in message["env"].as_object().into_iter().flatten() {
            if let Some(value) = value.as_str() {
                command.env(name, value);
            }
        }
        let folder = text("folder");
        if Path::new(&folder).is_dir() {
            command.current_dir(&folder).env("PWD", &folder);
        }
        let size = size(message);
        let pty = pty::spawn(command, size)?;
        let (keys, typed) = channel::<Vec<u8>>();
        let mut writer = pty.master.try_clone()?;
        let mut reader = pty.master.try_clone()?;
        let lines = message["history"].as_u64().unwrap_or(5000) as usize;
        let mut screen = Screen::new(size.columns.into(), size.rows.into(), lines);
        if let Some(earlier) = message["earlier"].as_str() {
            screen.feed(earlier.as_bytes());
        }
        let terminal = Arc::new(Terminal {
            id: text("terminal"),
            incarnation: text("incarnation"),
            process: pty.child.id() as i32,
            master: pty.master,
            keys,
            state: Mutex::new(State {
                screen,
                size,
                sequence: 0,
                partial: Vec::new(),
                attached: false,
                hidden_at: None,
                stirred: None,
                unread: 0,
                command: message["command"].as_str().map(Into::into),
            }),
            read: Condvar::new(),
            note: message["note"].clone(),
        });
        lock(&self.terminals).insert(terminal.id.clone(), Arc::clone(&terminal));
        std::thread::spawn(move || {
            for keys in typed {
                if writer.write_all(&keys).is_err() {
                    break;
                }
            }
        });
        let (host, shown) = (Arc::clone(self), Arc::clone(&terminal));
        std::thread::spawn(move || {
            let mut buffer = vec![0; 1 << 16];
            while let Ok(count) = reader.read(&mut buffer) {
                if count == 0 {
                    break;
                }
                host.printed(&shown, &buffer[..count]);
            }
            drop(shown);
            drop(buffer);
            gugugaga_kit::memory::release();
        });
        let (host, ended) = (Arc::clone(self), Arc::clone(&terminal));
        std::thread::spawn(move || {
            host.wait(&ended, pty.child);
            drop(ended);
            gugugaga_kit::memory::release();
        });
        if lock(&terminal.state).command.is_some() {
            let late = Arc::clone(&terminal);
            std::thread::spawn(move || {
                // A shell without our marks never says it is ready.
                std::thread::sleep(PATIENCE);
                let command = lock(&late.state).command.take();
                if let Some(command) = command {
                    late.type_in(command);
                }
            });
        }
        Ok(terminal.describe())
    }

    fn printed(&self, terminal: &Terminal, bytes: &[u8]) {
        let mut state = lock(&terminal.state);
        while state.attached && state.unread > MOST_UNREAD {
            state = terminal
                .read
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        let mut all = std::mem::take(&mut state.partial);
        all.extend_from_slice(bytes);
        let whole = whole_characters(&all);
        state.partial = all.split_off(whole);
        let text = String::from_utf8_lossy(&all).into_owned();
        let prompts = state.screen.prompts();
        state.screen.feed(text.as_bytes());
        let length = text.encode_utf16().count() as u64;
        let silent = text.is_empty();
        state.sequence += length;
        if state.attached && !silent {
            state.unread += length;
            // Sent while the state is held, so an attach sees it either in its snapshot or after.
            self.send(&Frame::Text {
                id: terminal.id.clone(),
                sequence: state.sequence,
                text,
            });
        }
        let asks = state.screen.take_asks();
        if !state.attached {
            let replies = asks.iter().filter_map(|ask| self.reply(&state, ask));
            let replies = replies.collect::<String>();
            if !replies.is_empty() {
                let _ = terminal.keys.send(replies.into_bytes());
            }
            if !silent && state.stirred.is_none_or(|at| at.elapsed() > STIR) {
                state.stirred = Some(Instant::now());
                self.send(&Frame::Message(
                    json!({ "ev": "stirred", "terminal": terminal.id }),
                ));
            }
        }
        let facts: Vec<Value> = state
            .screen
            .take_facts()
            .into_iter()
            .map(describe)
            .collect();
        if !facts.is_empty() {
            self.send(&Frame::Message(json!({
                "ev": "facts",
                "terminal": terminal.id,
                "sequence": state.sequence,
                "facts": facts,
            })));
        }
        let command = if state.screen.prompts() > prompts {
            state.command.take()
        } else {
            None
        };
        drop(state);
        if let Some(command) = command {
            terminal.type_in(command);
        }
    }

    /// What a terminal nobody shows says to a program that asks. Unknown colours stay unanswered.
    fn reply(&self, state: &State, ask: &Ask) -> Option<String> {
        let color = |slot: usize| lock(&self.colors).get(slot).copied();
        let brightness = |slot: usize| {
            color(slot).map(|[red, green, blue]| {
                2126 * u32::from(red) + 7152 * u32::from(green) + 722 * u32::from(blue)
            })
        };
        Some(match ask {
            Ask::Known(answer) => answer.clone(),
            Ask::Color(name, slot) => {
                let [red, green, blue] = color(*slot)?;
                format!("\x1b]{name};rgb:{red:02x}{red:02x}/{green:02x}{green:02x}/{blue:02x}{blue:02x}\x1b\\")
            }
            Ask::Scheme => {
                let light = brightness(FOREGROUND + 1)? > brightness(FOREGROUND)?;
                format!("\x1b[?997;{}n", 1 + u8::from(light))
            }
            Ask::Pixels(what) => {
                let (width, height) = state.size.cell;
                if width == 0 || height == 0 {
                    return None;
                }
                let (width, height) = (u32::from(width), u32::from(height));
                if *what == 16 {
                    format!("\x1b[6;{height};{width}t")
                } else {
                    let (columns, rows) =
                        (u32::from(state.size.columns), u32::from(state.size.rows));
                    format!("\x1b[4;{};{}t", height * rows, width * columns)
                }
            }
        })
    }

    fn wait(&self, terminal: &Terminal, mut child: Child) {
        let code = child.wait().map_or(-1, pty::exit_code);
        // What it printed last may still be on its way.
        std::thread::sleep(Duration::from_millis(60));
        let mut terminals = lock(&self.terminals);
        if terminals
            .get(&terminal.id)
            .is_some_and(|it| it.incarnation == terminal.incarnation)
        {
            terminals.remove(&terminal.id);
        }
        drop(terminals);
        self.send(&Frame::Message(json!({
            "ev": "exit",
            "terminal": terminal.id,
            "incarnation": terminal.incarnation,
            "code": code,
        })));
    }
}

/// As the interface's `TerminalSideEffectFact`.
fn describe(fact: Fact) -> Value {
    match fact {
        Fact::Title(title) => {
            json!({ "kind": "title", "normalizedTitle": title, "rawTitle": title })
        }
        Fact::Bell => json!({ "kind": "bell" }),
        Fact::Finished(code) => json!({ "kind": "command-finished", "exitCode": code }),
        Fact::Themes(true) => json!({ "kind": "2031-subscribe" }),
        Fact::Themes(false) => json!({ "kind": "2031-unsubscribe" }),
        Fact::Turn(Turn::Began, _) => json!({ "kind": "agent-working" }),
        Fact::Turn(Turn::Ended(how), title) => json!({
            "kind": "agent-idle",
            "title": title,
            "status": if how == Activity::Asking { "permission" } else { "idle" },
        }),
        Fact::Turn(Turn::Left, _) => json!({ "kind": "agent-exited" }),
        // Not for the interface; the backend makes a status row of it.
        Fact::Program(change) => json!({
            "kind": "program",
            "status": change.status,
            "facet": change.facet,
            "gone": change.gone,
            "ended": change.ended,
        }),
    }
}

/// The part of `bytes` that does not end in the middle of a character.
fn whole_characters(bytes: &[u8]) -> usize {
    match std::str::from_utf8(bytes) {
        Err(error) if error.error_len().is_none() => error.valid_up_to(),
        // Anything else that is not UTF-8 is shown as such.
        Err(_) => {
            let tail = bytes.len().saturating_sub(3);
            let start = (tail..bytes.len()).find(|at| {
                std::str::from_utf8(&bytes[*at..])
                    .is_err_and(|error| error.valid_up_to() == 0 && error.error_len().is_none())
            });
            start.unwrap_or(bytes.len())
        }
        Ok(_) => bytes.len(),
    }
}

fn size(message: &Value) -> Size {
    let number = |value: &Value, otherwise: u16| {
        value
            .as_u64()
            .and_then(|it| u16::try_from(it).ok())
            .unwrap_or(otherwise)
    };
    Size {
        columns: number(&message["cols"], 80).clamp(2, 2000),
        rows: number(&message["rows"], 24).clamp(1, 2000),
        cell: (
            number(&message["cell"]["width"], 0),
            number(&message["cell"]["height"], 0),
        ),
    }
}

impl State {
    /// Nobody reads along any more.
    fn leave(&mut self) {
        self.attached = false;
        self.unread = 0;
    }
}

impl Terminal {
    fn describe(&self) -> Value {
        let state = lock(&self.state);
        json!({
            "terminal": self.id,
            "incarnation": self.incarnation,
            "process": self.process,
            "cols": state.size.columns,
            "rows": state.size.rows,
            "title": state.screen.title(),
            "folder": self.folder(state.screen.folder()),
            "program": state.screen.program(),
            "note": self.note,
        })
    }

    /// Where its shell is. What that said last can be from before the command that runs now.
    fn folder(&self, said: &str) -> String {
        // On another computer only the shell there knows.
        let is_away = pty::name(self.process).is_some_and(|it| it == "ssh");
        let real = pty::folder(self.process).filter(|_| !is_away);
        let known = std::fs::canonicalize(said).ok();
        match real {
            Some(real) if known.as_deref() != Some(Path::new(&real)) => real,
            _ => said.to_owned(),
        }
    }

    fn snapshot(&self, state: &State, lines: Option<usize>) -> Value {
        let snapshot = state.screen.snapshot(lines);
        json!({
            "incarnation": self.incarnation,
            "process": self.process,
            "text": snapshot.text,
            "cols": snapshot.columns,
            "rows": snapshot.rows,
            "alternate": snapshot.alternate,
            "keyboard": snapshot.keyboard,
            "title": snapshot.title,
            "folder": snapshot.folder,
            "sequence": state.sequence,
        })
    }

    /// Types a command once the shell reads keys itself. Before that the terminal would show it
    /// too, and the prompt a second time.
    fn type_in(&self, command: String) {
        let (keys, master) = (self.keys.clone(), self.master.try_clone());
        std::thread::spawn(move || {
            let asked = Instant::now();
            while asked.elapsed() < PATIENCE && !master.as_ref().is_ok_and(pty::reads_keys) {
                std::thread::sleep(Duration::from_millis(4));
            }
            let _ = keys.send(format!("{command}\r").into_bytes());
        });
    }

    fn processes(&self) -> Value {
        let group = pty::foreground(&self.master);
        json!({
            "process": self.process,
            "shell": pty::name(self.process),
            "group": group,
            "foreground": group.and_then(pty::command),
            "children": pty::jobs(self.process).len(),
        })
    }

    /// Asks everything in the terminal to end, and insists after a while.
    fn stop(&self) {
        let shell = self.process;
        let group = pty::foreground(&self.master);
        for target in group.into_iter().chain([shell]) {
            pty::signal(-target, libc::SIGHUP);
            pty::signal(-target, libc::SIGCONT);
        }
        std::thread::spawn(move || {
            std::thread::sleep(PATIENCE);
            // Its session is gone once the shell is, and then nothing is left to insist on.
            for target in group.into_iter().chain([shell]) {
                pty::signal(-target, libc::SIGKILL);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_the_rest_of_a_character() {
        let text = "a中".as_bytes();
        assert_eq!(whole_characters(text), 4);
        assert_eq!(whole_characters(&text[..3]), 1);
        assert_eq!(whole_characters(&text[..2]), 1);
        assert_eq!(whole_characters(&[0xff, b'a']), 2);
        assert_eq!(whole_characters(&[0xff, b'a', 0xe4, 0xb8]), 2);
    }
}
