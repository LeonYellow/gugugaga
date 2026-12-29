//! Lets `gugugaga.mjs shot` and tests look at the running app; off unless they ask for it.

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Error, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;

use super::picture::Picture;
use super::{Backend, MAIN as PAGE};

pub fn start(backend: &Backend, socket: &Path) {
    let listener = match UnixListener::bind(socket) {
        Ok(listener) => listener,
        Err(error) => return eprintln!("[control] {error}"),
    };
    let backend = backend.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let backend = backend.clone();
            std::thread::spawn(move || serve(&backend, stream));
        }
    });
}

fn serve(backend: &Backend, stream: UnixStream) -> Result<(), Error> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
    let mut length = 0;
    loop {
        line.clear();
        reader.read_line(&mut line)?;
        let header = line.trim().to_lowercase();
        if header.is_empty() {
            break;
        }
        if let Some(value) = header.strip_prefix("content-length:") {
            length = value.trim().parse().unwrap_or(0);
        } else if header == "transfer-encoding: chunked" {
            return reply(stream, 411, b"send a length");
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let body = String::from_utf8_lossy(&body);
    match path.as_str() {
        "/ready" => reply(
            stream,
            200,
            backend.shell.is_loaded().to_string().as_bytes(),
        ),
        "/tree" => {
            let tree = backend.ask_shell(json!({ "op": "desk.tree" }));
            reply(stream, 200, tree.as_str().unwrap_or_default().as_bytes())
        }
        "/do" => {
            let step: Value = serde_json::from_str(&body).unwrap_or_default();
            if let Some(channel) = step["ask"].as_str() {
                return match backend.request(channel, step["with"].clone()) {
                    Ok(value) => reply(stream, 200, value.to_string().as_bytes()),
                    Err(error) => reply(stream, 500, error.as_bytes()),
                };
            }
            let done = backend.ask_shell(json!({ "op": "desk.do", "step": step }));
            match done["error"].as_str() {
                Some(error) => reply(stream, 500, error.as_bytes()),
                None => reply(stream, 200, done["value"].to_string().as_bytes()),
            }
        }
        "/snapshot" => reply(stream, 200, &picture(backend).unwrap_or_default()),
        _ => reply(stream, 404, b""),
    }
}

/// The window with the web pages in it, which WebKit leaves out of a picture of the interface.
fn picture(backend: &Backend) -> Option<Vec<u8>> {
    // A page that waits for a dialog cannot be pictured.
    let limit = Some(std::time::Duration::from_millis(1500));
    let ask = |message: Value| {
        STANDARD
            .decode(backend.ask_shell_within(message, limit).as_str()?)
            .ok()
    };
    let interface = ask(json!({ "op": "window.snapshot", "win": PAGE }))?;
    let shown = backend.ask_shell(json!({ "op": "guest.shown", "win": PAGE }));
    let Some(shown) = shown.as_array().filter(|it| !it.is_empty()) else {
        return Some(interface);
    };
    let mut whole = Picture::read(&interface)?;
    let width = backend
        .ask_shell(json!({ "op": "desk.width" }))
        .as_f64()
        .filter(|it| *it > 0.0)?;
    for place in shown {
        let page = ask(json!({ "op": "guest.snapshot", "guest": place["guest"] }));
        if let Some(page) = page.and_then(|it| Picture::read(&it)) {
            whole.paint(&page, place, f64::from(whole.width) / width);
        }
    }
    whole.write()
}

fn reply(mut stream: UnixStream, status: u16, body: &[u8]) -> Result<(), Error> {
    write!(
        stream,
        "HTTP/1.1 {status} -\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)
}
