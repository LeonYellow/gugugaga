//! `gugugaga-app --report <agent>`: an agent runs this at the turns of its work and passes what
//! happened as the last argument or on standard input. It hands that to the app and is gone within
//! milliseconds. It never prints, because some agents read what their hooks say.

use serde_json::{json, Value};
use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

pub const ARGUMENT: &str = "--report";
/// Where the app listens, set in every terminal it starts.
pub const SOCKET: &str = "GUGUGAGA_SOCKET";
pub const PANE: &str = "GUGUGAGA_PANE_KEY";
const LONGEST: u64 = 8 << 20;

pub fn run(mut arguments: impl Iterator<Item = OsString>) {
    let agent = arguments.next().unwrap_or_default();
    let text = arguments.last().map_or_else(
        || {
            // Read to the end even when nobody wants it: the agent may still be writing.
            let mut text = String::new();
            let _ = std::io::stdin().take(LONGEST).read_to_string(&mut text);
            text
        },
        |last| last.to_string_lossy().into_owned(),
    );
    let (Some(socket), Ok(pane)) = (std::env::var_os(SOCKET), std::env::var(PANE)) else {
        return;
    };
    let Ok(event) = serde_json::from_str::<Value>(&text) else {
        return;
    };
    let message = json!({
        "op": "report", "agent": agent.to_string_lossy(), "pane": pane, "event": event,
    });
    if let Ok(mut app) = UnixStream::connect(socket) {
        let _ = app.set_write_timeout(Some(Duration::from_secs(1)));
        let _ = app.write_all(format!("{message}\n").as_bytes());
    }
}
