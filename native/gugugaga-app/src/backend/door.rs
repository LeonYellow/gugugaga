//! Where other programs reach this app: agents that report what they do, the `gugugaga` command, and
//! a second copy of the app that finds the first one running. One JSON message per line each way.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::Backend;
use crate::platform::{LocalListener, LocalStream};
use crate::terminals::link::socket_in;

pub struct Door {
    pub socket: PathBuf,
}

impl Door {
    pub fn at(data: &Path) -> Self {
        Self {
            socket: socket_in(data, "app.sock"),
        }
    }

    /// Opens it. False when another copy of the app already answers there; that one comes forward.
    pub fn open(&self, backend: &Backend) -> bool {
        if let Ok(mut other) = LocalStream::connect(&self.socket) {
            let _ = other.set_write_timeout(Some(Duration::from_secs(1)));
            let _ = other.write_all(b"{\"op\":\"activate\"}\n");
            return false;
        }
        if let Some(parent) = self.socket.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::remove_file(&self.socket);
        let listener = match LocalListener::bind(&self.socket) {
            Ok(listener) => {
                // Only this user may knock, which is all the proof a caller needs.
                #[cfg(unix)]
                let res =
                    std::fs::set_permissions(&self.socket, std::fs::Permissions::from_mode(0o600))
                        .map(|()| listener);
                #[cfg(not(unix))]
                let res: std::io::Result<LocalListener> = Ok(listener);
                res
            }
            Err(error) => Err(error),
        };
        match listener {
            Ok(listener) => {
                let backend = backend.clone();
                std::thread::spawn(move || {
                    for stream in listener.incoming().flatten() {
                        let backend = backend.clone();
                        std::thread::spawn(move || serve(&backend, &stream));
                    }
                });
            }
            Err(error) => eprintln!("[backend] other programs cannot reach this app: {error}"),
        }
        true
    }
}

fn serve(backend: &Backend, stream: &LocalStream) {
    let mut writer = stream;
    for line in BufReader::new(stream).lines() {
        let Ok(line) = line else { return };
        let Ok(mut message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match message["op"].as_str().unwrap_or_default() {
            "report" => backend.agents.report(backend, &message),
            "activate" => super::shell::come_forward(backend),
            "call" => {
                // What a command makes was not made by the user in a window.
                if let Some(params) = message["params"].as_object_mut() {
                    let made = json!({ "kind": "created-by-cli", "createdAt": super::now() });
                    params.insert("byCommand".into(), made);
                }
                let answer = match super::runtime::call(backend, &message) {
                    Ok(result) => json!({ "ok": true, "result": result }),
                    Err(error) => json!({ "ok": false, "error": error }),
                };
                if writeln!(writer, "{answer}").is_err() {
                    return;
                }
            }
            _ => {}
        }
    }
}
