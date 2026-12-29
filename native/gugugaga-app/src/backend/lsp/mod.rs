//! Pure-Rust multi-language LSP stdio bridge: lazy per-workspace language server lifecycle,
//! document synchronization, live diagnostics push, and semantic navigation/hover/completion.

pub mod codec;

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufReader, BufWriter};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::{programs, Backend, Call, Reply};
use crate::host::lock;
use codec::{
    normalize_completions, normalize_diagnostics, normalize_hover, normalize_locations,
    path_to_uri, read_message, spec_for_path, write_message, ServerSpec,
};

const INIT_TIMEOUT: Duration = Duration::from_secs(12);
const NAV_TIMEOUT: Duration = Duration::from_secs(4);
const FAST_TIMEOUT: Duration = Duration::from_millis(2200);

type PendingMap = HashMap<i64, Sender<Result<Value, String>>>;

struct DocState {
    version: i64,
    language_id: String,
}

struct LspClient {
    root: String,
    server_id: String,
    command_name: String,
    ready: AtomicBool,
    alive: AtomicBool,
    next_id: AtomicI64,
    writer: Mutex<BufWriter<ChildStdin>>,
    pending: Arc<Mutex<PendingMap>>,
    docs: Mutex<HashMap<String, DocState>>,
    child: Mutex<Option<Child>>,
}

impl LspClient {
    fn spawn(
        backend: &Backend,
        root: &str,
        server_id: &str,
        binary: &Path,
        args: &[&str],
    ) -> Result<Arc<Self>, String> {
        let mut cmd = Command::new(binary);
        cmd.args(args)
            .current_dir(root)
            .envs(programs::environment().as_ref())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // SAFETY: `setpgid(0, 0)` is async-signal-safe and isolates the language server process group.
        unsafe {
            cmd.pre_exec(|| {
                libc::setpgid(0, 0);
                Ok(())
            });
        }
        let mut child = cmd
            .spawn()
            .map_err(|err| format!("failed to spawn {}: {err}", binary.display()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "LSP stdin unavailable".to_owned())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "LSP stdout unavailable".to_owned())?;

        let client = Arc::new(Self {
            root: root.to_owned(),
            server_id: server_id.to_owned(),
            command_name: binary
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(server_id)
                .to_owned(),
            ready: AtomicBool::new(false),
            alive: AtomicBool::new(true),
            next_id: AtomicI64::new(1),
            writer: Mutex::new(BufWriter::new(stdin)),
            pending: Arc::new(Mutex::default()),
            docs: Mutex::default(),
            child: Mutex::new(Some(child)),
        });

        let reader_client = Arc::clone(&client);
        let reader_backend = backend.clone();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            while let Ok(Some(msg)) = read_message(&mut reader) {
                reader_client.handle_incoming(&reader_backend, msg);
            }
            reader_client.alive.store(false, Ordering::Release);
            let mut pending = lock(&reader_client.pending);
            for (_, waiter) in pending.drain() {
                let _ = waiter.send(Err("LSP server exited".into()));
            }
        });

        client.initialize()?;
        Ok(client)
    }

    fn handle_incoming(&self, backend: &Backend, msg: Value) {
        let has_id = msg.get("id").is_some_and(|v| !v.is_null());
        let method = msg["method"].as_str();

        // 1. Response to our outgoing request.
        if has_id && method.is_none() {
            if let Some(id) = msg["id"].as_i64() {
                if let Some(tx) = lock(&self.pending).remove(&id) {
                    let result = if let Some(err) = msg.get("error").filter(|v| !v.is_null()) {
                        Err(err["message"]
                            .as_str()
                            .unwrap_or("LSP request failed")
                            .to_owned())
                    } else {
                        Ok(msg["result"].clone())
                    };
                    let _ = tx.send(result);
                }
            }
            return;
        }

        // 2. Server-initiated request (must reply so the server doesn't stall).
        if has_id && method.is_some() {
            let result = match method.unwrap_or_default() {
                "workspace/configuration" => {
                    let count = msg["params"]["items"].as_array().map_or(0, Vec::len);
                    Value::Array(vec![json!({}); count])
                }
                _ => Value::Null,
            };
            let reply = json!({
                "jsonrpc": "2.0",
                "id": msg["id"],
                "result": result,
            });
            let _ = self.send_raw(&reply);
            return;
        }

        // 3. Server notification.
        if method == Some("textDocument/publishDiagnostics") {
            if let Some(normalized) = normalize_diagnostics(&msg["params"]) {
                backend.emit_all("lsp:diagnostics", &json!([normalized]));
            }
        }
    }

    fn send_raw(&self, msg: &Value) -> Result<(), String> {
        if !self.alive.load(Ordering::Acquire) {
            return Err("LSP server is not running".into());
        }
        let mut writer = lock(&self.writer);
        write_message(&mut *writer, msg).map_err(|err| format!("LSP write failed: {err}"))
    }

    fn notify(&self, method: &str, params: Value) -> Result<(), String> {
        self.send_raw(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }))
    }

    fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = channel();
        lock(&self.pending).insert(id, tx);
        if let Err(err) = self.send_raw(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        })) {
            lock(&self.pending).remove(&id);
            return Err(err);
        }
        match rx.recv_timeout(timeout) {
            Ok(res) => res,
            Err(_) => {
                lock(&self.pending).remove(&id);
                Err(format!("LSP '{method}' timed out"))
            }
        }
    }

    fn initialize(&self) -> Result<(), String> {
        let root_uri = path_to_uri(&self.root);
        let root_name = Path::new(&self.root)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("workspace");
        let params = json!({
            "processId": std::process::id(),
            "clientInfo": { "name": "GuguGaga", "version": "1.0.0" },
            "rootPath": self.root,
            "rootUri": root_uri,
            "workspaceFolders": [{ "uri": root_uri, "name": root_name }],
            "capabilities": {
                "textDocument": {
                    "synchronization": {
                        "didSave": true,
                        "willSave": false,
                        "dynamicRegistration": false
                    },
                    "hover": {
                        "contentFormat": ["markdown", "plaintext"]
                    },
                    "definition": { "linkSupport": true },
                    "references": {},
                    "completion": {
                        "completionItem": {
                            "snippetSupport": false,
                            "documentationFormat": ["markdown", "plaintext"]
                        }
                    },
                    "publishDiagnostics": {
                        "relatedInformation": false
                    }
                },
                "workspace": {
                    "workspaceFolders": true,
                    "configuration": true
                }
            }
        });
        let _ = self.request("initialize", params, INIT_TIMEOUT)?;
        self.notify("initialized", json!({}))?;
        self.ready.store(true, Ordering::Release);
        Ok(())
    }

    fn did_open(&self, path: &str, language_id: &str, text: &str) -> Result<(), String> {
        let uri = path_to_uri(path);
        {
            let mut docs = lock(&self.docs);
            if docs.contains_key(&uri) {
                return self.did_change_locked(&mut docs, &uri, text);
            }
            docs.insert(
                uri.clone(),
                DocState {
                    version: 1,
                    language_id: language_id.to_owned(),
                },
            );
        }
        self.notify(
            "textDocument/didOpen",
            json!({
                "textDocument": {
                    "uri": uri,
                    "languageId": language_id,
                    "version": 1,
                    "text": text,
                }
            }),
        )
    }

    fn did_change(&self, path: &str, language_id: &str, text: &str) -> Result<(), String> {
        let uri = path_to_uri(path);
        let mut docs = lock(&self.docs);
        if !docs.contains_key(&uri) {
            drop(docs);
            return self.did_open(path, language_id, text);
        }
        self.did_change_locked(&mut docs, &uri, text)
    }

    fn did_change_locked(
        &self,
        docs: &mut HashMap<String, DocState>,
        uri: &str,
        text: &str,
    ) -> Result<(), String> {
        let version = {
            let entry = docs.get_mut(uri).ok_or("doc missing")?;
            entry.version += 1;
            entry.version
        };
        let _ = &docs[uri].language_id;
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": uri, "version": version },
                "contentChanges": [{ "text": text }],
            }),
        )
    }

    fn did_save(&self, path: &str, text: Option<&str>) -> Result<(), String> {
        let uri = path_to_uri(path);
        if !lock(&self.docs).contains_key(&uri) {
            return Ok(());
        }
        let mut params = json!({ "textDocument": { "uri": uri } });
        if let Some(t) = text {
            params["text"] = json!(t);
        }
        self.notify("textDocument/didSave", params)
    }

    fn did_close(&self, path: &str) -> Result<(), String> {
        let uri = path_to_uri(path);
        if lock(&self.docs).remove(&uri).is_none() {
            return Ok(());
        }
        self.notify(
            "textDocument/didClose",
            json!({ "textDocument": { "uri": uri } }),
        )
    }

    fn shutdown(&self) {
        if !self.alive.swap(false, Ordering::AcqRel) {
            return;
        }
        let _ = self.notify("exit", json!({}));
        if let Some(mut child) = lock(&self.child).take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for LspClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[derive(Default)]
pub struct LspManager {
    clients: Mutex<HashMap<(String, String), Arc<LspClient>>>,
    /// Server IDs already probed and confirmed absent in PATH (avoid repeated lookups).
    missing: Mutex<HashSet<String>>,
    /// Guard so concurrent didOpen calls for the same `(root, server)` only spawn once.
    starting: Mutex<HashSet<(String, String)>>,
}

impl LspManager {
    fn find_binary(
        &self,
        spec: ServerSpec,
    ) -> Option<(std::path::PathBuf, &'static [&'static str])> {
        if lock(&self.missing).contains(spec.id) {
            return None;
        }
        for &(bin, args) in spec.candidates {
            if let Some(found) = programs::find(bin) {
                return Some((found, args));
            }
        }
        lock(&self.missing).insert(spec.id.to_owned());
        None
    }

    fn get_or_spawn(
        &self,
        backend: &Backend,
        root: &str,
        path: &str,
    ) -> Option<(Arc<LspClient>, &'static str)> {
        if backend.background || root.is_empty() || !Path::new(root).is_dir() {
            return None;
        }
        let (spec, lang_id) = spec_for_path(path)?;
        let key = (root.to_owned(), spec.id.to_owned());
        {
            let mut clients = lock(&self.clients);
            if let Some(existing) = clients.get(&key) {
                if existing.alive.load(Ordering::Acquire) {
                    return Some((Arc::clone(existing), lang_id));
                }
                clients.remove(&key);
            }
        }
        let (binary, args) = self.find_binary(spec)?;
        {
            let mut starting = lock(&self.starting);
            if !starting.insert(key.clone()) {
                return None;
            }
        }
        let spawned = LspClient::spawn(backend, root, spec.id, &binary, args);
        lock(&self.starting).remove(&key);
        match spawned {
            Ok(client) => {
                lock(&self.clients).insert(key, Arc::clone(&client));
                Some((client, lang_id))
            }
            Err(err) => {
                eprintln!("[lsp] {err}");
                None
            }
        }
    }

    fn existing(&self, root: &str, path: &str) -> Option<(Arc<LspClient>, &'static str)> {
        let (spec, lang_id) = spec_for_path(path)?;
        let key = (root.to_owned(), spec.id.to_owned());
        let client = lock(&self.clients).get(&key).cloned()?;
        client
            .alive
            .load(Ordering::Acquire)
            .then_some((client, lang_id))
    }

    pub fn status(&self) -> Value {
        let clients = lock(&self.clients);
        let servers: Vec<Value> = clients
            .values()
            .filter(|c| c.alive.load(Ordering::Acquire))
            .map(|c| {
                json!({
                    "root": c.root,
                    "language": c.server_id,
                    "command": c.command_name,
                    "ready": c.ready.load(Ordering::Acquire),
                    "openDocs": lock(&c.docs).len(),
                })
            })
            .collect();
        json!({ "servers": servers })
    }

    pub fn restart(&self, root: Option<&str>) {
        lock(&self.missing).clear();
        let mut clients = lock(&self.clients);
        let to_stop: Vec<(String, String)> = clients
            .keys()
            .filter(|(r, _)| root.is_none_or(|wanted| wanted == r))
            .cloned()
            .collect();
        for key in to_stop {
            if let Some(client) = clients.remove(&key) {
                client.shutdown();
            }
        }
    }

    pub fn stop_all(&self) {
        self.restart(None);
    }
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let channel = call.channel.as_str();
    if !channel.starts_with("lsp:") {
        return None;
    }
    let req = call.arg(0).clone();
    let own = backend.clone();
    match channel {
        "lsp:status" => Reply::ok(backend.lsp.status()),
        "lsp:restart" => {
            let root = req["rootPath"].as_str().map(str::to_owned);
            Reply::later(move || {
                own.lsp.restart(root.as_deref());
                Ok(own.lsp.status())
            })
        }
        "lsp:didOpen" => Reply::later(move || {
            let root = req["rootPath"].as_str().unwrap_or_default();
            let path = req["filePath"].as_str().unwrap_or_default();
            let text = req["text"].as_str().unwrap_or_default();
            if let Some((client, lang_id)) = own.lsp.get_or_spawn(&own, root, path) {
                let _ = client.did_open(path, lang_id, text);
            }
            Ok(json!({ "ok": true }))
        }),
        "lsp:didChange" => Reply::later(move || {
            let root = req["rootPath"].as_str().unwrap_or_default();
            let path = req["filePath"].as_str().unwrap_or_default();
            let text = req["text"].as_str().unwrap_or_default();
            if let Some((client, lang_id)) = own.lsp.existing(root, path) {
                let _ = client.did_change(path, lang_id, text);
            }
            Ok(json!({ "ok": true }))
        }),
        "lsp:didSave" => Reply::later(move || {
            let root = req["rootPath"].as_str().unwrap_or_default();
            let path = req["filePath"].as_str().unwrap_or_default();
            let text = req["text"].as_str();
            if let Some((client, _)) = own.lsp.existing(root, path) {
                let _ = client.did_save(path, text);
            }
            Ok(json!({ "ok": true }))
        }),
        "lsp:didClose" => Reply::later(move || {
            let root = req["rootPath"].as_str().unwrap_or_default();
            let path = req["filePath"].as_str().unwrap_or_default();
            if let Some((client, _)) = own.lsp.existing(root, path) {
                let _ = client.did_close(path);
            }
            Ok(json!({ "ok": true }))
        }),
        "lsp:definition" => Reply::later(move || {
            let root = req["rootPath"].as_str().unwrap_or_default();
            let path = req["filePath"].as_str().unwrap_or_default();
            let line = req["line"].as_u64().unwrap_or(0);
            let character = req["character"].as_u64().unwrap_or(0);
            let Some((client, _)) = own.lsp.existing(root, path) else {
                return Ok(json!({ "available": false, "locations": [] }));
            };
            let params = json!({
                "textDocument": { "uri": path_to_uri(path) },
                "position": { "line": line, "character": character },
            });
            match client.request("textDocument/definition", params, NAV_TIMEOUT) {
                Ok(res) => Ok(json!({ "available": true, "locations": normalize_locations(&res) })),
                Err(_) => Ok(json!({ "available": false, "locations": [] })),
            }
        }),
        "lsp:references" => Reply::later(move || {
            let root = req["rootPath"].as_str().unwrap_or_default();
            let path = req["filePath"].as_str().unwrap_or_default();
            let line = req["line"].as_u64().unwrap_or(0);
            let character = req["character"].as_u64().unwrap_or(0);
            let Some((client, _)) = own.lsp.existing(root, path) else {
                return Ok(json!({ "available": false, "locations": [] }));
            };
            let params = json!({
                "textDocument": { "uri": path_to_uri(path) },
                "position": { "line": line, "character": character },
                "context": { "includeDeclaration": true },
            });
            match client.request("textDocument/references", params, NAV_TIMEOUT) {
                Ok(res) => Ok(json!({ "available": true, "locations": normalize_locations(&res) })),
                Err(_) => Ok(json!({ "available": false, "locations": [] })),
            }
        }),
        "lsp:hover" => Reply::later(move || {
            let root = req["rootPath"].as_str().unwrap_or_default();
            let path = req["filePath"].as_str().unwrap_or_default();
            let line = req["line"].as_u64().unwrap_or(0);
            let character = req["character"].as_u64().unwrap_or(0);
            let Some((client, _)) = own.lsp.existing(root, path) else {
                return Ok(json!({ "available": false, "text": Value::Null }));
            };
            let params = json!({
                "textDocument": { "uri": path_to_uri(path) },
                "position": { "line": line, "character": character },
            });
            match client.request("textDocument/hover", params, FAST_TIMEOUT) {
                Ok(res) => Ok(json!({ "available": true, "text": normalize_hover(&res) })),
                Err(_) => Ok(json!({ "available": false, "text": Value::Null })),
            }
        }),
        "lsp:completion" => Reply::later(move || {
            let root = req["rootPath"].as_str().unwrap_or_default();
            let path = req["filePath"].as_str().unwrap_or_default();
            let line = req["line"].as_u64().unwrap_or(0);
            let character = req["character"].as_u64().unwrap_or(0);
            let Some((client, _)) = own.lsp.existing(root, path) else {
                return Ok(json!({ "available": false, "items": [] }));
            };
            let params = json!({
                "textDocument": { "uri": path_to_uri(path) },
                "position": { "line": line, "character": character },
            });
            match client.request("textDocument/completion", params, FAST_TIMEOUT) {
                Ok(res) => Ok(json!({ "available": true, "items": normalize_completions(&res) })),
                Err(_) => Ok(json!({ "available": false, "items": [] })),
            }
        }),
        _ => None,
    }
}
