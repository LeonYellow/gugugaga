//! Reads and streams past agent transcripts in the `NativeChatMessage` format used by chat previews and resumed chats.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use super::super::document::write_whole;
use super::super::{now, runtime::Stream, Backend};
use super::index::Index;
use super::model::{extract_text_from_content, strip_context_wrapper};
use super::time::parse_timestamp_ms;
use crate::host::lock;

const DEFAULT_READ_LIMIT: usize = 80;
const MAX_LINE_BYTES: usize = 2 * 1024 * 1024;
const WATCH_INTERVAL: Duration = Duration::from_millis(450);
/// How much of a file is read at once on the way back from its end.
const CHUNK: u64 = 1 << 20;
/// What a program printed is cut to this.
const MAX_OUTPUT: usize = 64 * 1024;
/// A chat that goes on with an earlier conversation begins with this much of it.
const RESUMED: usize = 2000;

#[derive(Default)]
pub struct Watchers {
    active: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

impl Watchers {
    pub fn start(&self, id: String, work: impl FnOnce(Arc<AtomicBool>) + Send + 'static) {
        self.stop(&id);
        let flag = Arc::new(AtomicBool::new(true));
        lock(&self.active).insert(id, Arc::clone(&flag));
        std::thread::spawn(move || work(flag));
    }

    pub fn stop(&self, id: &str) {
        if let Some(flag) = lock(&self.active).remove(id) {
            flag.store(false, Ordering::Release);
        }
    }
}

pub fn read_session(index: &Index, args: &Value) -> Value {
    let agent = args["agent"].as_str().unwrap_or_default();
    let session_id = args["sessionId"].as_str().unwrap_or_default();
    let limit = args["limit"]
        .as_u64()
        .map_or(DEFAULT_READ_LIMIT, |n| (n as usize).clamp(1, 2000));
    let before = args["beforeOffset"].as_u64();
    let path = resolve_path(index, agent, session_id, args["transcriptPath"].as_str());
    let Some(path) = path else {
        return json!({
            "error": format!("No transcript found for {agent} session {session_id}"),
            "notFound": true,
        });
    };
    let page = Format::of(agent, &path).page(&path, before, limit);
    let mut out = json!({ "messages": page.messages, "hasMore": page.start > 0 });
    if page.start > 0 {
        out["beforeOffset"] = json!(page.start);
    }
    if let Some(lifecycle) = page.lifecycle {
        out["lifecycle"] = lifecycle;
    }
    out
}

pub fn subscribe_stream(backend: &Backend, stream: &Stream) {
    let agent = stream.params["agent"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let session_id = stream.params["sessionId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let limit = stream.params["limit"]
        .as_u64()
        .map_or(DEFAULT_READ_LIMIT, |n| (n as usize).clamp(1, 2000));
    let explicit = stream.params["transcriptPath"]
        .as_str()
        .map(ToOwned::to_owned);
    let sub_id = stream.params["subscriptionId"]
        .as_str()
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("stream:{session_id}"));
    let own = backend.clone();
    let stream = stream.clone();
    backend.runtime.follow(&stream);
    backend.history.watchers.start(sub_id, move |alive| {
        let sink = own.clone();
        watch_loop(
            &own,
            &agent,
            &session_id,
            explicit.as_deref(),
            limit,
            alive,
            move |frame| {
                sink.runtime.send(&sink, &stream, &frame);
            },
        );
    });
}

fn watch_loop(
    backend: &Backend,
    agent: &str,
    session_id: &str,
    explicit: Option<&str>,
    limit: usize,
    alive: Arc<AtomicBool>,
    emit: impl Fn(Value),
) {
    let mut path = resolve_path(&backend.history.index, agent, session_id, explicit);
    if path.is_none() {
        emit(json!({ "type": "snapshot", "messages": [], "hasMore": false, "pending": true }));
        while alive.load(Ordering::Acquire) && path.is_none() {
            std::thread::sleep(WATCH_INTERVAL);
            if !alive.load(Ordering::Acquire) {
                return;
            }
            path = resolve_path(&backend.history.index, agent, session_id, explicit);
        }
    }
    let Some(path) = path else {
        return;
    };
    let mut format = Format::of(agent, &path);
    let page = format.page(&path, None, limit);
    let mut read = page.end;
    let mut last_sig = file_sig(&path);
    let mut snap = json!({
        "type": "snapshot",
        "messages": page.messages,
        "hasMore": page.start > 0,
    });
    if let Some(lifecycle) = page.lifecycle {
        snap["lifecycle"] = lifecycle;
    }
    if page.start > 0 {
        snap["beforeOffset"] = json!(page.start);
    }
    emit(snap);

    while alive.load(Ordering::Acquire) {
        std::thread::sleep(WATCH_INTERVAL);
        if !alive.load(Ordering::Acquire) {
            break;
        }
        let sig = file_sig(&path);
        if sig == last_sig {
            continue;
        }
        last_sig = sig;
        if sig.0 < read {
            // It was written anew, so what was read before means nothing.
            format = Format::of(agent, &path);
            read = 0;
        }
        let news = format.news(&path, read);
        read = news.end;
        if !news.messages.is_empty() || news.lifecycle.is_some() {
            let mut frame = json!({ "type": "appended", "messages": news.messages });
            if let Some(lifecycle) = news.lifecycle {
                frame["lifecycle"] = lifecycle;
            }
            emit(frame);
        }
    }
}

/// Seeds a newly created chat journal from an existing provider transcript when resuming in Chat UI.
pub fn seed_resumed_chat(
    backend: &Backend,
    chats_folder: &Path,
    chat_id: &str,
    agent: &str,
    about: &mut Value,
    resume_from: &Value,
) {
    let Some(provider_sid) = resume_from["providerSessionId"]
        .as_str()
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    about["session"] = json!(provider_sid);
    let path = backend
        .history
        .index
        .find_transcript_path(agent, provider_sid);
    let Some(path) = path else { return };
    if let Some(cs) = backend.history.index.read_or_parse_file(agent, &path) {
        if let Some(title) = cs.title {
            about["name"] = json!(title);
        }
    }
    let messages = Format::of(agent, &path).page(&path, None, RESUMED).messages;
    if messages.is_empty() {
        return;
    }
    let mut lines = String::new();
    for (idx, mut msg) in messages.into_iter().enumerate() {
        let seq = (idx + 1) as u64;
        // Do not copy the provider's base64 payload into every journal snapshot.
        for block in msg["blocks"].as_array_mut().into_iter().flatten() {
            if let Some(path) = block["path"]
                .as_str()
                .filter(|s| s.starts_with("data:image/"))
            {
                if let Some(file) = crate::backend::chat::driver::store_picture(&backend.data, path)
                {
                    block["path"] = json!(file);
                }
            }
        }
        let role = msg["role"].as_str().unwrap_or("assistant");
        let observed = msg["timestamp"].as_u64().unwrap_or_else(now);
        let row = json!({
            "itemId": format!("imported:{seq}"),
            "revision": 1,
            "body": { "kind": "message", "role": role, "blocks": msg["blocks"] },
            "sequence": seq,
            "observedAt": observed,
            "turnScope": { "kind": "thread" },
            "changed": seq,
        });
        lines.push_str(&row.to_string());
        lines.push('\n');
    }
    let _ = write_whole(
        &chats_folder.join(format!("{chat_id}.jsonl")),
        lines.as_bytes(),
    );
}

fn resolve_path(
    index: &Index,
    agent: &str,
    session_id: &str,
    explicit: Option<&str>,
) -> Option<PathBuf> {
    if let Some(p) = explicit.filter(|s| !s.is_empty() && !s.contains('#')) {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    index.find_transcript_path(agent, session_id)
}

fn file_sig(path: &Path) -> (u64, i64) {
    fs::metadata(path)
        .map(|m| {
            let mt = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_millis() as i64);
            (m.len(), mt)
        })
        .unwrap_or((0, 0))
}

/// Some messages of a transcript, from `start` up to `end` in its file.
#[derive(Default)]
struct Page {
    messages: Vec<Value>,
    /// How its last turn went, if that is over.
    lifecycle: Option<Value>,
    start: u64,
    end: u64,
}

/// How an agent writes its transcripts down.
enum Format {
    Claude,
    /// `paged` ones tell of each step twice: as the model asked for it, and then what became of it.
    Codex {
        paged: bool,
    },
    Antigravity,
    Gugugaga,
    Unknown,
}

impl Format {
    fn of(agent: &str, path: &Path) -> Self {
        if agent == "gugugaga-chat" || is_gugugaga_journal(path) {
            return Self::Gugugaga;
        }
        match agent {
            "claude" => Self::Claude,
            "codex" => {
                let mut first = Vec::new();
                let file = File::open(path).map(|it| it.take(MAX_LINE_BYTES as u64));
                let _ = file.map(|it| BufReader::new(it).read_until(b'\n', &mut first));
                let first: Value = serde_json::from_slice(&first).unwrap_or_default();
                let paged = first["payload"]["history_mode"] == "paginated";
                Self::Codex { paged }
            }
            "antigravity" => Self::Antigravity,
            _ => Self::Unknown,
        }
    }

    /// The last messages before a place in the file, or before its end. Transcripts can have hundreds
    /// of megabytes, so it goes back only as far as it must.
    fn page(&self, path: &Path, before: Option<u64>, limit: usize) -> Page {
        if matches!(self, Self::Gugugaga) {
            return gugugaga_page(path, before, limit);
        }
        let mut page = Page::default();
        if matches!(self, Self::Unknown) {
            return page;
        }
        let Ok(mut file) = File::open(path) else {
            return page;
        };
        let length = file.metadata().map_or(0, |it| it.len());
        let mut at = before.map_or(length, |it| it.min(length));
        // What follows the last line end is still being written.
        let mut is_whole = before.is_some();
        (page.start, page.end) = (at, at);
        let mut rest: Vec<u8> = Vec::new();
        let mut found: Vec<Vec<Value>> = Vec::new();
        let mut count = 0;
        while at > 0 && count < limit {
            let from = at.saturating_sub(CHUNK);
            let mut bytes = vec![0; (at - from) as usize];
            if file.seek(SeekFrom::Start(from)).is_err() || file.read_exact(&mut bytes).is_err() {
                break;
            }
            bytes.append(&mut rest);
            at = from;
            let mut end = bytes.len();
            while count < limit {
                let Some(line_end) = bytes[..end].iter().rposition(|it| *it == b'\n') else {
                    break;
                };
                let line = &bytes[line_end + 1..end];
                let begin = at + line_end as u64 + 1;
                if is_whole {
                    count += self.take(line, begin, &mut found, &mut page.lifecycle);
                    page.start = begin;
                } else {
                    page.end = begin;
                    page.start = begin;
                }
                is_whole = true;
                end = line_end;
            }
            if at == 0 && count < limit {
                if is_whole {
                    self.take(&bytes[..end], 0, &mut found, &mut page.lifecycle);
                } else {
                    page.end = 0;
                }
                page.start = 0;
                break;
            }
            bytes.truncate(end);
            rest = bytes;
        }
        page.messages = found.into_iter().rev().flatten().collect();
        page
    }

    /// Decodes one line on the way back. The first ending of a turn that is met is the last one.
    fn take(
        &self,
        line: &[u8],
        at: u64,
        found: &mut Vec<Vec<Value>>,
        lifecycle: &mut Option<Value>,
    ) -> usize {
        let (messages, ended) = self.line(line, at);
        if lifecycle.is_none() && found.is_empty() {
            *lifecycle = ended;
        }
        let count = messages.len();
        if count > 0 {
            found.push(messages);
        }
        count
    }

    /// What was added since the file was read up to `from`, without a line that is not whole yet.
    fn news(&self, path: &Path, from: u64) -> Page {
        if matches!(self, Self::Gugugaga) {
            return gugugaga_news(path, from);
        }
        let mut page = Page {
            start: from,
            end: from,
            ..Page::default()
        };
        if matches!(self, Self::Unknown) {
            return page;
        }
        let Ok(mut file) = File::open(path) else {
            return page;
        };
        if file.seek(SeekFrom::Start(from)).is_err() {
            return page;
        }
        let mut reader = BufReader::with_capacity(64 * 1024, file);
        let mut line = Vec::new();
        while reader.read_until(b'\n', &mut line).unwrap_or(0) > 0 {
            if line.last() != Some(&b'\n') {
                break;
            }
            let (messages, ended) = self.line(&line, page.end);
            page.end += line.len() as u64;
            if !messages.is_empty() {
                // Whatever ended before this is not the end any more.
                page.lifecycle = None;
            }
            page.messages.extend(messages);
            page.lifecycle = ended.or(page.lifecycle.take());
            line.clear();
        }
        page
    }

    /// The messages in a line that begins at this place, and whether a turn ended there.
    fn line(&self, line: &[u8], at: u64) -> (Vec<Value>, Option<Value>) {
        if line.len() > MAX_LINE_BYTES {
            return Default::default();
        }
        let Ok(record) = serde_json::from_slice::<Value>(line) else {
            return Default::default();
        };
        let (mut messages, ended) = match self {
            Self::Claude => claude_line(&record, at),
            Self::Codex { paged } => codex_line(&record, at, *paged),
            Self::Antigravity => (antigravity_line(&record, at), None),
            Self::Gugugaga | Self::Unknown => Default::default(),
        };
        for (order, message) in messages.iter_mut().enumerate() {
            message["source"] = json!("transcript");
            message["transcriptOffset"] = json!(at);
            message["transcriptOrder"] = json!(at);
            message["transcriptOrderIndex"] = json!(order);
        }
        (messages, ended)
    }
}

fn message(id: String, role: &str, blocks: Vec<Value>, timestamp: Option<i64>) -> Value {
    json!({ "id": id, "role": role, "blocks": blocks, "timestamp": timestamp })
}

fn text_block(text: &str) -> Value {
    json!({ "type": "text", "text": text })
}

fn claude_line(record: &Value, at: u64) -> (Vec<Value>, Option<Value>) {
    let kind = record["type"].as_str().unwrap_or_default();
    let own = &record["message"];
    // Claude Code adds words of its own, which the user never wrote and never saw.
    let is_own = record["isMeta"] == true || own["model"] == "<synthetic>";
    if !matches!(kind, "user" | "assistant") || is_own {
        return Default::default();
    }
    let timestamp = parse_timestamp_ms(&record["timestamp"]);
    let id = record["uuid"]
        .as_str()
        .map_or_else(|| format!("claude:{at}"), ToOwned::to_owned);
    if record["isCompactSummary"] == true {
        let told = vec![text_block("Conversation compacted")];
        return (vec![message(id, "system", told, timestamp)], None);
    }
    let blocks = decode_claude_blocks(&own["content"]);
    if blocks.is_empty() {
        return Default::default();
    }
    let all = |is: &dyn Fn(&Value) -> bool| blocks.iter().all(is);
    let role = if kind == "user"
        && blocks.iter().any(|it| it["type"] == "tool-result")
        && all(&|it| it["type"] == "tool-result" || it["type"] == "image-ref")
    {
        "tool"
    } else if kind == "assistant" && all(&|it| it["presentation"] == "reasoning") {
        "reasoning"
    } else {
        kind
    };
    let ended = (kind == "assistant" && own["stop_reason"] == "end_turn")
        .then(|| json!({ "state": "completed", "turnId": id, "timestamp": timestamp }));
    let mut made = message(id, role, blocks, timestamp);
    if let Some(model) = own["model"].as_str().filter(|it| !it.is_empty()) {
        made["model"] = json!(model);
    }
    (vec![made], ended)
}

fn picture_blocks(content: &Value) -> impl Iterator<Item = Value> + '_ {
    crate::backend::chat::driver::image_paths(content)
        .map(|path| json!({"type":"image-ref","path":path}))
}

fn decode_claude_blocks(content: &Value) -> Vec<Value> {
    if let Some(s) = content.as_str() {
        let t = s.trim();
        return if t.is_empty() {
            Vec::new()
        } else {
            vec![text_block(t)]
        };
    }
    let trimmed = |value: &Value| {
        let text = value.as_str().map(str::trim)?;
        (!text.is_empty()).then(|| text.to_owned())
    };
    let mut blocks = Vec::new();
    for item in content.as_array().into_iter().flatten() {
        if let Some(path) = crate::backend::chat::image_ref(item) {
            blocks.push(json!({"type":"image-ref","path":path}));
            continue;
        }
        match item["type"].as_str().unwrap_or_default() {
            "text" | "input_text" | "output_text" => {
                blocks.extend(trimmed(&item["text"]).map(|it| text_block(&it)));
            }
            "thinking" => {
                if let Some(t) = trimmed(&item["thinking"]) {
                    blocks.push(json!({ "type": "text", "text": t, "presentation": "reasoning" }));
                }
            }
            "tool_use" => {
                let name = item["name"].as_str().unwrap_or("tool");
                blocks.push(call_block(name, item["input"].clone(), &item["id"]));
            }
            "tool_result" => {
                let output = extract_text_from_content(&item["content"]).unwrap_or_default();
                let failed = item["is_error"] == true;
                blocks.push(result_block(&output, failed, &item["tool_use_id"]));
                if !failed {
                    blocks.extend(picture_blocks(&item["content"]));
                }
            }
            _ => {}
        }
    }
    blocks
}

fn call_block(name: &str, input: Value, id: &Value) -> Value {
    let mut block = json!({ "type": "tool-call", "name": name, "input": input });
    if id.is_string() {
        block["callId"] = id.clone();
    }
    block
}

fn result_block(output: &str, failed: bool, id: &Value) -> Value {
    let shown = match output.char_indices().nth(MAX_OUTPUT) {
        Some((end, _)) => &output[..end],
        None => output,
    };
    let mut block = json!({ "type": "tool-result", "output": shown });
    if failed {
        block["isError"] = json!(true);
    }
    if id.is_string() {
        block["callId"] = id.clone();
    }
    block
}

fn codex_line(record: &Value, at: u64, paged: bool) -> (Vec<Value>, Option<Value>) {
    let payload = &record["payload"];
    let what = payload["type"].as_str().unwrap_or_default();
    let timestamp = parse_timestamp_ms(&record["timestamp"]);
    let own_id = |value: &Value| {
        let id = value["id"].as_str().map(ToOwned::to_owned);
        id.unwrap_or_else(|| format!("codex:{at}"))
    };
    let one = |id: String, role: &str, blocks: Vec<Value>| {
        (vec![message(id, role, blocks, timestamp)], None)
    };
    let ended = |state: &str| {
        let turn = payload["turn_id"].as_str().unwrap_or("turn");
        Some(json!({ "state": state, "turnId": turn, "timestamp": timestamp }))
    };
    match (record["type"].as_str().unwrap_or_default(), what) {
        ("response_item", "message") if !paged => {
            let role = payload["role"].as_str().unwrap_or_default();
            let blocks = decode_claude_blocks(&payload["content"]);
            if matches!(role, "user" | "assistant") && !blocks.is_empty() {
                return one(own_id(payload), role, blocks);
            }
        }
        ("response_item", "function_call" | "local_shell_call" | "custom_tool_call") if !paged => {
            let name = payload["name"].as_str().unwrap_or("shell");
            // Tools of its own get text, others JSON in a text.
            let given = ["arguments", "input", "action"].iter();
            let given = given.map(|it| &payload[*it]).find(|it| !it.is_null());
            let given = given.cloned().unwrap_or_default();
            let read = given.as_str().and_then(|it| serde_json::from_str(it).ok());
            let call = call_block(name, read.unwrap_or(given), &payload["call_id"]);
            return one(own_id(payload), "assistant", vec![call]);
        }
        ("response_item", "function_call_output" | "custom_tool_call_output") if !paged => {
            let content = &payload["output"];
            let text = content
                .is_array()
                .then(|| extract_text_from_content(content))
                .flatten();
            let output = content.as_str().or(text.as_deref()).unwrap_or_default();
            // Some wrap what was printed in JSON, together with the exit code.
            let wrapped: Option<Value> = serde_json::from_str(output).ok();
            let inner = wrapped.as_ref().and_then(|it| it["output"].as_str());
            let code = wrapped
                .as_ref()
                .and_then(|it| it["metadata"]["exit_code"].as_i64());
            let failed = code.is_some_and(|it| it != 0);
            let result = result_block(inner.unwrap_or(output), failed, &payload["call_id"]);
            let mut blocks = vec![result];
            if !failed {
                blocks.extend(picture_blocks(content));
            }
            return one(own_id(payload), "tool", blocks);
        }
        ("response_item", "image_generation_call") if !paged && payload["status"] != "failed" => {
            if let Some(path) = crate::backend::chat::generated_image(payload) {
                return one(
                    own_id(payload),
                    "assistant",
                    vec![json!({"type":"image-ref","path":path})],
                );
            }
        }
        ("event_msg", "item_completed") if paged => {
            let item = &payload["item"];
            let id = own_id(item);
            let text = || extract_text_from_content(&item["content"]);
            return match item["type"].as_str().unwrap_or_default() {
                "UserMessage" | "user_message" | "AgentMessage" | "agent_message" => {
                    let role =
                        if matches!(item["type"].as_str(), Some("UserMessage" | "user_message")) {
                            "user"
                        } else {
                            "assistant"
                        };
                    let mut blocks = Vec::new();
                    if let Some(text) = text() {
                        blocks.push(text_block(&text));
                    }
                    blocks.extend(picture_blocks(&item["content"]));
                    if blocks.is_empty() {
                        Default::default()
                    } else {
                        one(id, role, blocks)
                    }
                }
                "ImageGeneration" | "imageGeneration" | "image_generation"
                    if item["status"] != "failed" =>
                {
                    match crate::backend::chat::generated_image(item) {
                        Some(path) => one(
                            id,
                            "assistant",
                            vec![json!({"type":"image-ref","path":path})],
                        ),
                        None => Default::default(),
                    }
                }
                _ => match codex_step(item) {
                    Some((name, input, output, failed)) => {
                        let own = json!(id);
                        let call = call_block(&name, input, &own);
                        let result = result_block(&output, failed, &own);
                        let mut blocks = vec![result];
                        if !failed {
                            blocks.extend(picture_blocks(&item["result"]["content"]));
                        }
                        let messages = vec![
                            message(id.clone(), "assistant", vec![call], timestamp),
                            message(format!("{id}:result"), "tool", blocks, timestamp),
                        ];
                        (messages, None)
                    }
                    None => Default::default(),
                },
            };
        }
        ("event_msg", "user_message" | "agent_message") if !paged => {
            let role = if what == "user_message" {
                "user"
            } else {
                "assistant"
            };
            if let Some(text) = extract_text_from_content(&payload["message"]) {
                return one(format!("codex:{at}"), role, vec![text_block(&text)]);
            }
        }
        ("event_msg", "task_complete") => return (Vec::new(), ended("completed")),
        ("event_msg", "turn_aborted") => {
            let told = vec![text_block("Conversation interrupted")];
            let note = message(format!("codex:{at}"), "system", told, timestamp);
            return (vec![note], ended("interrupted"));
        }
        _ => {}
    }
    Default::default()
}

/// A step that is done, by the names that chats have for them: the tool, what it was given, what came
/// of it, and whether it failed.
fn codex_step(item: &Value) -> Option<(String, Value, String, bool)> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let failed = item["status"] == "failed";
    Some(match item["type"].as_str()? {
        "CommandExecution" => {
            let words = item["command"].as_array().into_iter().flatten();
            let words: Vec<&str> = words.filter_map(Value::as_str).collect();
            let command = match words[..] {
                [_, "-lc" | "-c", script] => script.to_owned(),
                _ => words.join(" "),
            };
            let failed = failed || item["exit_code"].as_i64().is_some_and(|it| it != 0);
            let output = text(&item["aggregated_output"]);
            ("Bash".into(), json!({ "command": command }), output, failed)
        }
        "FileChange" => {
            let signed = |sign: char, content: &Value| -> String {
                let text = content.as_str().unwrap_or_default();
                text.lines().map(|it| format!("{sign}{it}\n")).collect()
            };
            let changes = item["changes"].as_object().into_iter().flatten();
            let changes = changes.map(|(path, change)| {
                let diff = match change["type"].as_str() {
                    Some("add") => signed('+', &change["content"]),
                    Some("delete") => signed('-', &change["content"]),
                    _ => text(&change["unified_diff"]),
                };
                json!({ "path": path, "kind": change["type"], "diff": diff })
            });
            let changes: Vec<Value> = changes.collect();
            let input = json!({ "changes": changes });
            ("Edit".into(), input, text(&item["stderr"]), failed)
        }
        "McpToolCall" => {
            let name = format!("mcp__{}__{}", text(&item["server"]), text(&item["tool"]));
            let result = &item["result"];
            let output = extract_text_from_content(&result["content"]).unwrap_or_default();
            let failed = failed || result["isError"] == true;
            (name, item["arguments"].clone(), output, failed)
        }
        "WebSearch" => {
            let input = json!({ "query": item["query"] });
            ("WebSearch".into(), input, String::new(), failed)
        }
        "ImageView" => {
            let input = json!({ "file_path": item["path"] });
            ("Read".into(), input, String::new(), failed)
        }
        _ => return None,
    })
}

fn antigravity_line(rec: &Value, at: u64) -> Vec<Value> {
    let src = rec["source"].as_str().unwrap_or_default();
    let kind = rec["type"].as_str().unwrap_or_default();
    let content = rec["content"].as_str().unwrap_or_default().trim();
    let role = match (src, kind) {
        ("USER_EXPLICIT" | "USER", "USER_INPUT" | "REQUEST") => "user",
        ("MODEL", "PLANNER_RESPONSE") => "assistant",
        _ => return Vec::new(),
    };
    if content.is_empty() {
        return Vec::new();
    }
    let timestamp = parse_timestamp_ms(&rec["created_at"]);
    vec![message(
        format!("agy:{at}"),
        role,
        vec![text_block(content)],
        timestamp,
    )]
}

fn is_gugugaga_journal(path: &Path) -> bool {
    if path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        != Some("chats")
    {
        return false;
    }
    let Ok(file) = File::open(path) else {
        return false;
    };
    let mut reader = BufReader::new(file.take(MAX_LINE_BYTES as u64));
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line).unwrap_or(0) > 0 {
        if line.iter().any(|b| !b.is_ascii_whitespace()) {
            let Ok(v) = serde_json::from_slice::<Value>(&line) else {
                return false;
            };
            return v["itemId"].is_string() && v["body"].is_object();
        }
        line.clear();
    }
    false
}

fn gugugaga_page(path: &Path, before: Option<u64>, limit: usize) -> Page {
    let mut page = Page::default();
    let Ok(file) = File::open(path) else {
        return page;
    };
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut line = Vec::new();
    let mut pos = 0u64;
    let mut rows: HashMap<String, (u64, u64, Value)> = HashMap::new();
    let mut order = 0u64;
    while reader.read_until(b'\n', &mut line).unwrap_or(0) > 0 {
        if line.last() != Some(&b'\n') {
            break;
        }
        pos += line.len() as u64;
        if line.len() <= MAX_LINE_BYTES {
            if let Ok(rec) = serde_json::from_slice::<Value>(&line) {
                if let Some(id) = rec["itemId"].as_str() {
                    let seq = rec["sequence"].as_u64().unwrap_or(0);
                    order += 1;
                    rows.insert(id.to_owned(), (seq, order, rec));
                }
            }
        }
        line.clear();
    }
    page.end = pos;
    let mut collapsed: Vec<(u64, u64, Value)> = rows.into_values().collect();
    collapsed.sort_by_key(|(seq, ord, _)| (*seq, *ord));
    let mut all = Vec::new();
    for (seq, _, rec) in collapsed {
        all.extend(gugugaga_row_messages(&rec, seq));
    }
    let end_idx = before.map_or(all.len(), |b| (b as usize).min(all.len()));
    let start_idx = end_idx.saturating_sub(limit);
    page.start = start_idx as u64;
    page.messages = all
        .into_iter()
        .skip(start_idx)
        .take(end_idx - start_idx)
        .collect();
    page
}

fn gugugaga_news(path: &Path, from: u64) -> Page {
    let mut page = Page {
        start: from,
        end: from,
        ..Page::default()
    };
    let Ok(mut file) = File::open(path) else {
        return page;
    };
    if file.seek(SeekFrom::Start(from)).is_err() {
        return page;
    }
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line).unwrap_or(0) > 0 {
        if line.last() != Some(&b'\n') {
            break;
        }
        let at = page.end;
        page.end += line.len() as u64;
        if line.len() <= MAX_LINE_BYTES {
            if let Ok(rec) = serde_json::from_slice::<Value>(&line) {
                let seq = rec["sequence"].as_u64().unwrap_or(at);
                page.messages.extend(gugugaga_row_messages(&rec, seq));
            }
        }
        line.clear();
    }
    page
}

fn gugugaga_row_messages(rec: &Value, seq: u64) -> Vec<Value> {
    let Some(id) = rec["itemId"].as_str() else {
        return Vec::new();
    };
    let body = &rec["body"];
    let obs = rec["observedAt"].as_i64();
    let mut messages = match body["kind"].as_str() {
        Some("message") => {
            let role = match body["role"].as_str() {
                Some("user") => {
                    if body["origin"].is_string() {
                        "system"
                    } else {
                        "user"
                    }
                }
                Some("assistant") => "assistant",
                Some("system") => "system",
                _ => return Vec::new(),
            };
            let mut blocks = Vec::new();
            for block in body["blocks"].as_array().into_iter().flatten() {
                if block["type"] == "text" {
                    let raw = block["text"].as_str().unwrap_or_default();
                    let cleaned = if role == "user" || role == "system" {
                        strip_context_wrapper(raw).trim()
                    } else {
                        raw.trim()
                    };
                    if !cleaned.is_empty() {
                        blocks.push(text_block(cleaned));
                    }
                } else {
                    blocks.push(block.clone());
                }
            }
            if blocks.is_empty() {
                return Vec::new();
            }
            vec![message(id.to_owned(), role, blocks, obs)]
        }
        Some("tool-call") => {
            let name = body["name"].as_str().unwrap_or("tool");
            let call_id = json!(id);
            let call = call_block(name, body["input"].clone(), &call_id);
            let mut out = vec![message(id.to_owned(), "assistant", vec![call], obs)];
            if let Some(head) = body["output"]["head"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let failed = body["state"] == "failed" || body["output"]["failed"] == true;
                let result = result_block(head, failed, &call_id);
                out.push(message(format!("{id}:result"), "tool", vec![result], obs));
            }
            out
        }
        Some("status") => {
            let text = body["text"]
                .as_str()
                .or_else(|| body["message"].as_str())
                .map(str::trim)
                .unwrap_or_default();
            if text.is_empty() {
                return Vec::new();
            }
            vec![message(
                id.to_owned(),
                "system",
                vec![text_block(text)],
                obs,
            )]
        }
        _ => return Vec::new(),
    };
    for (order, msg) in messages.iter_mut().enumerate() {
        msg["source"] = json!("transcript");
        msg["transcriptOffset"] = json!(seq);
        msg["transcriptOrder"] = json!(seq);
        msg["transcriptOrderIndex"] = json!(order);
    }
    messages
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn written(lines: &[Value]) -> PathBuf {
        let path = std::env::temp_dir().join(format!("ts-tr-{}.jsonl", crate::backend::new_id()));
        let mut file = File::create(&path).unwrap();
        for line in lines {
            writeln!(file, "{line}").unwrap();
        }
        path
    }

    fn said(at: usize, role: &str, text: &str) -> Value {
        json!({
            "type": role, "uuid": format!("m{at}"), "timestamp": "2026-06-01T10:00:00Z",
            "message": { "role": role, "content": text, "stop_reason": (role == "assistant").then_some("end_turn") },
        })
    }

    fn ids(page: &Page) -> Vec<&str> {
        let ids = page.messages.iter().map(|it| it["id"].as_str().unwrap());
        ids.collect()
    }

    #[test]
    fn reads_back_from_the_end() {
        // Lines longer than what is read at once, and ones that say nothing.
        let long = "字".repeat(CHUNK as usize / 2);
        let mut lines = vec![json!({ "type": "mode" })];
        for at in 0..9 {
            let role = if at % 2 == 0 { "user" } else { "assistant" };
            lines.push(said(at, role, if at == 4 { &long } else { "hi" }));
            lines.push(json!({ "type": "attachment", "content": "x".repeat(at * 1000) }));
        }
        let path = written(&lines);
        let format = Format::of("claude", &path);
        let (mut seen, mut before) = (Vec::new(), None);
        loop {
            let page = format.page(&path, before, 2);
            assert!(page.messages.len() <= 2);
            let own: Vec<String> = ids(&page).into_iter().map(Into::into).collect();
            seen.splice(0..0, own);
            if page.start == 0 {
                break;
            }
            before = Some(page.start);
        }
        let all: Vec<String> = (0..9).map(|at| format!("m{at}")).collect();
        assert_eq!(seen, all);
        assert_eq!(ids(&format.page(&path, None, 99)), all);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn follows_what_is_added() {
        let path = written(&[said(0, "user", "a"), said(1, "assistant", "b")]);
        let format = Format::of("claude", &path);
        let page = format.page(&path, None, 80);
        assert_eq!(page.lifecycle.unwrap()["state"], "completed");
        assert!(format.news(&path, page.end).messages.is_empty());
        let mut file = File::options().append(true).open(&path).unwrap();
        let next = said(2, "user", "c").to_string();
        // Half a line says nothing yet, wherever one begins to read.
        write!(file, "{}", &next[..20]).unwrap();
        assert!(format.news(&path, page.end).messages.is_empty());
        let begun = format.page(&path, None, 80);
        assert_eq!((ids(&begun), begun.end), (vec!["m0", "m1"], page.end));
        writeln!(file, "{}", &next[20..]).unwrap();
        let news = format.news(&path, page.end);
        assert_eq!((ids(&news), &news.lifecycle), (vec!["m2"], &None));
        assert_eq!(news.end, file.metadata().unwrap().len());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn leaves_out_what_nobody_said() {
        let mut meta = said(0, "user", "Caveat");
        meta["isMeta"] = json!(true);
        let mut summary = said(1, "user", "This session is being continued");
        summary["isCompactSummary"] = json!(true);
        let path = written(&[meta, summary, said(2, "user", "go")]);
        let page = Format::of("claude", &path).page(&path, None, 80);
        let roles: Vec<&Value> = page.messages.iter().map(|it| &it["role"]).collect();
        assert_eq!(roles, ["system", "user"]);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn restores_provider_output_images_without_inventing_user_messages() {
        let image = json!({"type":"image","data":"YWJj","mimeType":"image/png"});
        let claude = json!({"type":"user","message":{"content":[
            {"type":"tool_result","tool_use_id":"x","content":[image]}
        ]}});
        let (messages, _) = claude_line(&claude, 0);
        assert_eq!(messages[0]["role"], "tool");
        let picture = json!({"type":"image-ref","path":"data:image/png;base64,YWJj"});
        assert_eq!(messages[0]["blocks"][1], picture);
        let paged = json!({"type":"event_msg","payload":{"type":"item_completed","item":{
            "id":"x","type":"McpToolCall","server":"s","tool":"t","result":{"content":[image]}
        }}});
        let (messages, _) = codex_line(&paged, 0, true);
        assert_eq!(messages[1]["blocks"][1], picture);
        let old = json!({"type":"response_item","payload":{"type":"function_call_output",
            "output":[{"type":"input_text","text":"saved"},{"type":"input_image","image_url":picture["path"]}]
        }});
        let (messages, _) = codex_line(&old, 0, false);
        assert_eq!(messages[0]["blocks"][0]["output"], "saved");
        assert_eq!(messages[0]["blocks"][1], picture);
        let generated = json!({"type":"response_item","payload":{"type":"image_generation_call",
            "result":"YWJj","status":"completed"}});
        assert_eq!(codex_line(&generated, 0, false).0[0]["blocks"][0], picture);
        assert!(codex_line(&generated, 0, true).0.is_empty());
    }

    #[test]
    fn knows_the_steps_of_codex() {
        let done = |item: Value| json!({ "type": "event_msg", "payload": { "type": "item_completed", "item": item } });
        let path = written(&[
            json!({ "type": "session_meta", "payload": { "history_mode": "paginated" } }),
            done(
                json!({ "type": "UserMessage", "id": "u", "content": [{ "type": "text", "text": "go" }] }),
            ),
            // The same step as the model asked for it.
            json!({ "type": "response_item", "payload": { "type": "custom_tool_call", "name": "exec", "input": "x" } }),
            done(json!({
                "type": "CommandExecution", "id": "c", "command": ["/bin/zsh", "-lc", "ls -l"],
                "aggregated_output": "no", "exit_code": 2, "status": "completed",
            })),
            done(
                json!({ "type": "FileChange", "id": "f", "status": "completed", "changes": {
                "/w/a.txt": { "type": "add", "content": "1\n2\n" },
                "/w/b.txt": { "type": "update", "unified_diff": "@@ -1 +1 @@\n-x\n+y\n" },
            } }),
            ),
            json!({ "type": "event_msg", "payload": { "type": "task_complete", "turn_id": "t" } }),
        ]);
        let page = Format::of("codex", &path).page(&path, None, 80);
        assert_eq!(ids(&page), ["u", "c", "c:result", "f", "f:result"]);
        let block = |at: usize| &page.messages[at]["blocks"][0];
        assert_eq!(block(1)["input"], json!({ "command": "ls -l" }));
        assert_eq!(
            (&block(2)["output"], &block(2)["isError"]),
            (&json!("no"), &json!(true))
        );
        assert_eq!(block(3)["input"]["changes"][0]["diff"], "+1\n+2\n");
        assert_eq!(page.lifecycle.unwrap()["turnId"], "t");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn reads_gugugaga_journal_without_context_wrapper_and_includes_tools() {
        let dir = std::env::temp_dir()
            .join(format!("ts-tr-gugugaga-{}", crate::backend::new_id()))
            .join("chats");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("chat-1.jsonl");
        let mut file = File::create(&path).unwrap();
        let rows = [
            json!({
                "itemId": "m1", "sequence": 1, "observedAt": 1_750_000_001_000i64,
                "body": {
                    "kind": "message", "role": "user",
                    "blocks": [{
                        "type": "text",
                        "text": "<conversation_context>\nprior summary\n</conversation_context>\n\nRun unit tests"
                    }]
                }
            }),
            json!({
                "itemId": "tool:1", "sequence": 2, "observedAt": 1_750_000_002_000i64,
                "body": { "kind": "tool-call", "name": "Bash", "input": { "command": "cargo test" }, "state": "running" }
            }),
            // Latest revision of tool:1 replaces the earlier running snapshot.
            json!({
                "itemId": "tool:1", "sequence": 2, "observedAt": 1_750_000_003_000i64,
                "body": {
                    "kind": "tool-call", "name": "Bash", "input": { "command": "cargo test" },
                    "state": "completed", "output": { "head": "test result: ok" }
                }
            }),
            json!({
                "itemId": "s1", "sequence": 3, "observedAt": 1_750_000_004_000i64,
                "body": { "kind": "status", "text": "Switched provider" }
            }),
        ];
        for row in rows {
            writeln!(file, "{row}").unwrap();
        }
        drop(file);

        let page = Format::of("antigravity", &path).page(&path, None, 80);
        assert_eq!(ids(&page), ["m1", "tool:1", "tool:1:result", "s1"]);
        assert_eq!(page.messages[0]["blocks"][0]["text"], "Run unit tests");
        assert!(!page.messages[0]["blocks"][0]["text"]
            .as_str()
            .unwrap()
            .contains("conversation_context"));
        assert_eq!(page.messages[1]["blocks"][0]["name"], "Bash");
        assert_eq!(page.messages[2]["blocks"][0]["output"], "test result: ok");
        assert_eq!(page.messages[3]["role"], "system");
        assert_eq!(page.messages[3]["blocks"][0]["text"], "Switched provider");
        fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }
}
