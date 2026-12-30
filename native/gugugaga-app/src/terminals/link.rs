//! The app's end of the terminal process: starts it when there is none, and asks it for things.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufReader, Error, Write};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::frame::Frame;
use super::{ARGUMENT, VERSION};
use crate::host::lock;
use crate::platform::LocalStream;

/// macOS allows no longer socket path.
const LONGEST_SOCKET: usize = 100;

pub enum Event {
    Printed {
        id: String,
        sequence: u64,
        text: String,
    },
    Ended {
        id: String,
        incarnation: String,
        code: i32,
    },
    /// What the interface acts on besides the text: titles, bells, finished commands.
    Facts {
        id: String,
        sequence: u64,
        facts: Value,
    },
    /// A terminal that was out of sight is shown again, and may have printed meanwhile.
    Shown {
        id: String,
        sequence: u64,
        missed: bool,
    },
    /// A terminal nobody shows prints something.
    Stirred { id: String },
    /// The terminal process itself ended, and every terminal with it.
    Lost,
}

type Listener = Arc<dyn Fn(Event) + Send + Sync>;

/// Connection lifecycle states so retired or mid-handshake sockets never emit a bogus `Lost`.
const PROBING: u8 = 1;
const PUBLISHED: u8 = 2;
const CLOSED: u8 = 3;
const DEAD: u8 = 4;

type Waiters = Arc<Mutex<HashMap<u64, (u64, Sender<Value>)>>>;

pub struct Link {
    socket: PathBuf,
    listener: Listener,
    connecting: Mutex<()>,
    connected: Arc<Mutex<Option<Connection>>>,
    next_connection: AtomicU64,
    waiting: Waiters,
    next: AtomicU64,
}

#[derive(Clone)]
struct Connection {
    id: u64,
    state: Arc<AtomicU8>,
    stream: Arc<Mutex<LocalStream>>,
}

/// Socket path used by this data directory's independent terminal host process.
pub fn socket_path(data: &Path) -> PathBuf {
    socket_in(data, &format!("terminals-{VERSION}.sock"))
}

impl Link {
    pub fn new(data: &Path, listener: impl Fn(Event) + Send + Sync + 'static) -> Self {
        Self {
            socket: socket_path(data),
            listener: Arc::new(listener),
            connecting: Mutex::default(),
            connected: Arc::default(),
            next_connection: AtomicU64::new(1),
            waiting: Arc::default(),
            next: AtomicU64::new(1),
        }
    }

    /// Connects to a terminal process that is already running, which is how a restart finds its
    /// terminals. False when there is none, or when an empty stale host was retired for a rebuild.
    pub fn find(&self) -> bool {
        let _guard = lock(&self.connecting);
        if lock(&self.connected).is_some() {
            return true;
        }
        self.connect_existing().is_some()
    }

    pub fn is_connected(&self) -> bool {
        lock(&self.connected).is_some()
    }

    fn connection(&self) -> Result<Connection, Error> {
        if let Some(connection) = lock(&self.connected).clone() {
            return Ok(connection);
        }
        let _guard = lock(&self.connecting);
        if let Some(connection) = lock(&self.connected).clone() {
            return Ok(connection);
        }
        if let Some(connection) = self.connect_existing() {
            return Ok(connection);
        }
        let stream = self.launch()?;
        let connection = self.adopt(stream)?;
        if !self.publish(&connection) {
            return Err(Error::other("the terminal process closed during startup"));
        }
        Ok(connection)
    }

    /// Connects to an existing socket and verifies its binary stamp before publishing it.
    /// If the running host is from an older build and holds zero terminals, retires it cleanly.
    fn connect_existing(&self) -> Option<Connection> {
        let stream = LocalStream::connect(&self.socket).ok()?;
        let candidate = self.adopt(stream).ok()?;
        let ours = super::exe_stamp();
        if !ours.is_empty() {
            if let Ok(info) = self.ask_on(&candidate, json!({ "op": "hello" })) {
                let theirs = info["stamp"].as_str().unwrap_or_default();
                let count = info["terminals"].as_u64().unwrap_or(0);
                if !theirs.is_empty() && theirs != ours {
                    if count == 0
                        && self.ask_on(&candidate, json!({ "op": "retire" })).ok()
                            == Some(json!(true))
                    {
                        candidate.state.store(CLOSED, Ordering::SeqCst);
                        let _ = lock(&candidate.stream).shutdown(std::net::Shutdown::Both);
                        return None;
                    }
                    if std::env::var_os("GUGUGAGA_TEST_CONTROL").is_none() {
                        let pid = info["process"].as_u64().unwrap_or(0);
                        eprintln!(
                            "[terminals] host PID {pid} is running an older binary ({count} active terminals)"
                        );
                    }
                }
            }
        }
        self.publish(&candidate).then_some(candidate)
    }

    fn publish(&self, connection: &Connection) -> bool {
        let mut connected = lock(&self.connected);
        if connection
            .state
            .compare_exchange(PROBING, PUBLISHED, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return false;
        }
        *connected = Some(connection.clone());
        true
    }

    /// Reads what arrives from now on.
    fn adopt(&self, stream: LocalStream) -> Result<Connection, Error> {
        let id = self.next_connection.fetch_add(1, Ordering::Relaxed);
        let state = Arc::new(AtomicU8::new(PROBING));
        let connection = Connection {
            id,
            state: Arc::clone(&state),
            stream: Arc::new(Mutex::new(stream.try_clone()?)),
        };
        let (listener, waiting, connected) = (
            Arc::clone(&self.listener),
            Arc::clone(&self.waiting),
            Arc::clone(&self.connected),
        );
        std::thread::spawn(move || {
            let mut reader = BufReader::with_capacity(1 << 16, stream);
            while let Ok(frame) = Frame::read(&mut reader) {
                match frame {
                    Frame::Text { id, sequence, text } => {
                        listener(Event::Printed { id, sequence, text });
                    }
                    Frame::Message(message) => match message["re"].as_u64() {
                        Some(re) => {
                            let matched = lock(&waiting)
                                .get(&re)
                                .is_some_and(|(conn_id, _)| *conn_id == id);
                            if matched {
                                if let Some((_, waiter)) = lock(&waiting).remove(&re) {
                                    let _ = waiter.send(message);
                                }
                            }
                        }
                        None => {
                            let id = message["terminal"].as_str().unwrap_or_default().to_owned();
                            let sequence = message["sequence"].as_u64().unwrap_or(0);
                            listener(match message["ev"].as_str() {
                                Some("facts") => Event::Facts {
                                    id,
                                    sequence,
                                    facts: message["facts"].clone(),
                                },
                                Some("shown") => Event::Shown {
                                    id,
                                    sequence,
                                    missed: message["missed"] == true,
                                },
                                Some("stirred") => Event::Stirred { id },
                                _ => Event::Ended {
                                    id,
                                    incarnation: message["incarnation"]
                                        .as_str()
                                        .unwrap_or_default()
                                        .into(),
                                    code: message["code"].as_i64().unwrap_or(-1) as i32,
                                },
                            });
                        }
                    },
                }
            }
            // Only waiters belonging to this dead connection learn that no answer will come.
            lock(&waiting).retain(|_, (conn_id, _)| *conn_id != id);
            let was_published = state.swap(DEAD, Ordering::SeqCst) == PUBLISHED;
            if was_published {
                {
                    let mut current = lock(&connected);
                    if current.as_ref().is_some_and(|c| c.id == id) {
                        *current = None;
                    }
                }
                listener(Event::Lost);
            }
        });
        Ok(connection)
    }

    fn launch(&self) -> Result<LocalStream, Error> {
        if let Some(folder) = self.socket.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let mut cmd = Command::new(std::env::current_exe()?);
        cmd.arg(ARGUMENT)
            .arg(&self.socket)
            .current_dir(if cfg!(windows) {
                std::env::temp_dir()
            } else {
                PathBuf::from("/")
            })
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // Its own group, so ending the app from a shell does not reach it.
        #[cfg(unix)]
        cmd.process_group(0);
        #[cfg(windows)]
        {
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        }
        cmd.spawn()?;
        for _ in 0..200 {
            if let Ok(stream) = LocalStream::connect(&self.socket) {
                return Ok(stream);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Err(Error::other("the terminal process did not start"))
    }

    pub fn disconnected(&self) {
        let mut connected = lock(&self.connected);
        if let Some(connection) = connected.take() {
            connection.state.store(CLOSED, Ordering::SeqCst);
            let _ = lock(&connection.stream).shutdown(std::net::Shutdown::Both);
        }
    }

    pub fn tell(&self, message: &Value) {
        self.send(&Frame::Message(message.clone()));
    }

    fn send(&self, frame: &Frame) {
        if let Ok(connection) = self.connection() {
            // A failed write means it is gone, which the reader reports.
            let _ = lock(&connection.stream).write_all(&frame.encode());
        }
    }

    pub fn write(&self, id: &str, text: &str) {
        self.send(&Frame::Text {
            id: id.into(),
            sequence: 0,
            text: text.into(),
        });
    }

    pub fn ask(&self, message: Value) -> Result<Value, String> {
        let connection = self.connection().map_err(|error| error.to_string())?;
        self.ask_on(&connection, message)
    }

    fn ask_on(&self, connection: &Connection, mut message: Value) -> Result<Value, String> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (sender, answer) = channel();
        lock(&self.waiting).insert(id, (connection.id, sender));
        message["id"] = json!(id);
        let sent = Frame::Message(message).write(&mut *lock(&connection.stream));
        if let Err(error) = sent {
            lock(&self.waiting).remove(&id);
            return Err(error.to_string());
        }
        let answer = answer
            .recv()
            .map_err(|_| "The terminal process ended".to_owned())?;
        match answer["error"].as_str() {
            Some(error) => Err(error.to_owned()),
            None => Ok(answer["value"].clone()),
        }
    }
}

/// Where a socket belonging to the data folder goes. A path too long for AF_UNIX moves to temp.
pub fn socket_in(data: &Path, name: &str) -> PathBuf {
    let socket = data.join(name);
    if socket.as_os_str().len() <= LONGEST_SOCKET {
        return socket;
    }
    // Any other folder must be just as private and as stable.
    let base = if cfg!(windows) {
        std::env::temp_dir()
    } else {
        PathBuf::from("/tmp")
    };
    let folder = base.join(format!("gugugaga-{:x}", hash(data)));
    let _ = private_folder(&folder);
    folder.join(name)
}

#[cfg(unix)]
fn private_folder(folder: &Path) -> Result<(), Error> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    match std::fs::DirBuilder::new().mode(0o700).create(folder) {
        Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    let about = std::fs::symlink_metadata(folder)?;
    // SAFETY: the call only returns a number.
    let own = about.uid() == unsafe { libc::getuid() };
    if about.is_dir() && own && about.mode() & 0o077 == 0 {
        Ok(())
    } else {
        Err(Error::other("somebody else's folder"))
    }
}

#[cfg(not(unix))]
fn private_folder(folder: &Path) -> Result<(), Error> {
    std::fs::create_dir_all(folder)
}

fn hash(path: &Path) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    path.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::LocalListener;
    use std::sync::atomic::AtomicUsize;

    fn temp_data_dir(tag: &str) -> PathBuf {
        let base = if cfg!(windows) {
            std::env::temp_dir()
        } else {
            PathBuf::from("/tmp")
        };
        let dir = base.join(format!(
            "ts-link-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn retiring_empty_stale_host_never_emits_lost_or_breaks_new_host() {
        let data = temp_data_dir("retire");
        let sock = socket_in(&data, &format!("terminals-{VERSION}.sock"));
        let stale = LocalListener::bind(&sock).expect("bind stale");
        let sock_for_stale = sock.clone();
        let stale_thread = std::thread::spawn(move || {
            let (mut stream, _) = stale.accept().expect("accept stale");
            drop(stale);
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            while let Ok(Frame::Message(msg)) = Frame::read(&mut reader) {
                let id = msg["id"].as_u64().unwrap();
                match msg["op"].as_str().unwrap_or_default() {
                    "hello" => {
                        Frame::Message(json!({
                            "re": id,
                            "value": { "process": 1, "stamp": "stale-stamp", "terminals": 0 }
                        }))
                        .write(&mut stream)
                        .unwrap();
                    }
                    "retire" => {
                        let _ = std::fs::remove_file(&sock_for_stale);
                        Frame::Message(json!({ "re": id, "value": true }))
                            .write(&mut stream)
                            .unwrap();
                        std::thread::sleep(Duration::from_millis(35));
                        break;
                    }
                    _ => break,
                }
            }
        });

        let lost = Arc::new(AtomicUsize::new(0));
        let lost_flag = Arc::clone(&lost);
        let link = Arc::new(Link::new(&data, move |ev| {
            if matches!(ev, Event::Lost) {
                lost_flag.fetch_add(1, Ordering::SeqCst);
            }
        }));

        assert!(!link.find(), "empty stale host should be retired");
        assert!(!link.is_connected());

        // Immediately bind a fresh host on the same socket before the retired host's 35ms exit.
        let fresh = LocalListener::bind(&sock).expect("bind fresh");
        let fresh_stamp = super::super::exe_stamp();
        let fresh_thread = std::thread::spawn(move || {
            let (mut stream, _) = fresh.accept().expect("accept fresh");
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            for _ in 0..3 {
                let Ok(Frame::Message(msg)) = Frame::read(&mut reader) else {
                    break;
                };
                let id = msg["id"].as_u64().unwrap();
                let value = match msg["op"].as_str().unwrap_or_default() {
                    "hello" => json!({ "process": 2, "stamp": fresh_stamp, "terminals": 0 }),
                    "list" => json!(["ok"]),
                    _ => Value::Null,
                };
                Frame::Message(json!({ "re": id, "value": value }))
                    .write(&mut stream)
                    .unwrap();
            }
        });

        assert_eq!(link.ask(json!({ "op": "list" })).unwrap(), json!(["ok"]));
        // Wait past the old host's delayed exit and confirm the new connection stays healthy.
        stale_thread.join().unwrap();
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(lost.load(Ordering::SeqCst), 0, "no spurious Event::Lost");
        assert!(link.is_connected());
        assert_eq!(link.ask(json!({ "op": "list" })).unwrap(), json!(["ok"]));

        link.disconnected();
        fresh_thread.join().unwrap();
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn unexpected_host_drop_emits_lost_once() {
        let data = temp_data_dir("drop");
        let sock = socket_in(&data, &format!("terminals-{VERSION}.sock"));
        let listener = LocalListener::bind(&sock).expect("bind");
        let stamp = super::super::exe_stamp();
        let (drop_tx, drop_rx) = channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            if let Ok(Frame::Message(msg)) = Frame::read(&mut reader) {
                let id = msg["id"].as_u64().unwrap();
                Frame::Message(json!({
                    "re": id,
                    "value": { "process": 9, "stamp": stamp, "terminals": 1 }
                }))
                .write(&mut stream)
                .unwrap();
            }
            let _ = drop_rx.recv();
            // Drop stream abruptly after publish to simulate runtime host crash.
        });

        let lost = Arc::new(AtomicUsize::new(0));
        let lost_flag = Arc::clone(&lost);
        let link = Arc::new(Link::new(&data, move |ev| {
            if matches!(ev, Event::Lost) {
                lost_flag.fetch_add(1, Ordering::SeqCst);
            }
        }));

        assert!(link.find());
        assert!(link.is_connected());
        let _ = drop_tx.send(());
        server.join().unwrap();
        for _ in 0..40 {
            if lost.load(Ordering::SeqCst) > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(lost.load(Ordering::SeqCst), 1);
        assert!(!link.is_connected());
        let _ = std::fs::remove_dir_all(&data);
    }
}
