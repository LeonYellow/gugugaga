//! A conversation read from a transcript: either in History or the chat view (`⇧⌘J`) of an agent
//! running in a terminal. Supports persistent drafts, Stop, slash commands, `@` files, pictures,
//! interactive Question/Approval cards, recall with `↑`, model pill, folder/branch bar, and `⌘F`.

use gugugaga_kit::element::*;
use gugugaga_kit::list::{Landing, List, Place, RowHeight, Scrolled, END};
use gugugaga_kit::prose::count_matches;
use gugugaga_kit::terminal::Found;
use gugugaga_kit::thumb::Thumb;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use super::agents::{self, Agent, Work};
use super::chat::journal::{Body, Journal, Role};
use super::chat::page::{self, row_of, Book, ChatLook, Page};
use super::chat::rows;
use super::files::{within, Files};
use super::history::{read, KEY};
use super::parts::*;
use super::Desk;
use crate::backend::now;

type ReaderOfferRow = (String, String, String, bool);

/// Stands before the name of a reader where a chat has its id.
pub const READER: &str = "reader:";
/// Stands before the pane of an agent, where one writes to it.
pub const SAY: &str = "say to ";
/// How many messages are read at once.
const MANY: usize = 160;

/// Terminal slash commands per agent: `(name, zh, en, opens_terminal_screen)`.
const CLAUDE_CMDS: &[(&str, &str, &str, bool)] = &[
    ("clear", "清除对话历史", "Clear conversation history", false),
    (
        "compact",
        "总结并压缩对话",
        "Summarize and compact conversation",
        false,
    ),
    ("init", "初始化 CLAUDE.md", "Initialize CLAUDE.md", false),
    ("review", "审查当前更改", "Review current changes", false),
    ("usage", "查看用量", "View usage", true),
    ("status", "查看状态", "View status", true),
    ("config", "打开配置", "Open configuration", true),
    ("help", "查看帮助", "View help", true),
    ("resume", "恢复会话", "Resume session", true),
];

const CODEX_CMDS: &[(&str, &str, &str, bool)] = &[
    ("model", "切换模型", "Switch model", true),
    ("compact", "压缩对话", "Compact conversation", false),
    ("plan", "切换到计划模式", "Switch to plan mode", false),
    ("goal", "设置或查看目标", "Set or view goal", false),
    ("review", "审查当前更改", "Review current changes", true),
    ("new", "开始新聊天", "Start a new chat", false),
    ("clear", "清除对话历史", "Clear conversation history", false),
    ("diff", "查看差异", "Show diff", false),
    ("init", "初始化项目指令", "Initialize instructions", false),
    ("status", "查看状态", "View status", true),
    ("usage", "查看用量", "View usage", true),
    ("permissions", "查看权限", "View permissions", true),
    ("skills", "管理技能", "Manage skills", true),
    ("resume", "恢复会话", "Resume session", true),
    ("fork", "派生会话", "Fork session", false),
    ("stop", "停止", "Stop", false),
];

const FALLBACK_CMDS: &[(&str, &str, &str, bool)] = &[
    ("clear", "清除对话历史", "Clear conversation history", false),
    ("help", "查看帮助", "View help", true),
];

/// Which conversation, and where it is written down.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Source {
    pub agent: String,
    pub session: String,
    pub file: Option<String>,
    /// The folder it was held in.
    pub folder: String,
}

#[derive(Default)]
struct AskDraft {
    folded: bool,
    at: usize,
    chosen: HashMap<String, Vec<String>>,
    words: HashMap<String, String>,
    sending: bool,
}

#[derive(Default)]
pub struct Reader {
    pub source: Source,
    messages: Vec<Value>,
    /// Where older messages go on, if there are any.
    before: Option<u64>,
    pub book: Rc<RefCell<Book>>,
    known: bool,
    trouble: Option<String>,
    reaching_back: bool,
    /// There is little left above what is in sight.
    nears_start: bool,
    /// The agent is at work.
    works: bool,
    stream: Option<String>,
    place: Rc<RefCell<Option<Place>>>,
    steps: u64,
    at_end: bool,
    /// For how many more times it is drawn it stays where it is, even at the end.
    pub holds: u8,
    /// What the user writes to the agent, caret in UTF-16 units, and monotonic caret push counter.
    writing: String,
    caret: usize,
    put: (u64, usize),
    /// Attached image paths.
    pictures: Vec<(String, Option<Rc<Thumb>>)>,
    /// Recall index into sent user messages.
    recalled: Option<(String, String)>,
    /// Pending user message shown until the transcript catches up.
    pending: Option<String>,
    /// Recent slash commands sent (small grey lines, last 8 kept).
    command_notes: Vec<String>,
    /// Number of transcript messages to hide (set by `/clear`).
    clear_after: usize,
    /// Workspace files cache for `@` mentions.
    files: (u64, Files),
    /// Selected index & declined trigger start for `/` or `@` menu.
    offer_at: usize,
    offer_declined: Option<usize>,
    /// Interactive question/approval state in terminal chat view.
    ask: AskDraft,
    /// In-reader find (`⌘F`) state.
    pub last_find: String,
    found: Vec<(String, usize, usize)>,
    find_at: Option<usize>,
    active_occ: Option<usize>,
}

impl Reader {
    /// Lays the messages out anew. What was unfolded stays that way, as items keep their names.
    fn lay_out(&mut self) {
        let slice = if self.clear_after < self.messages.len() {
            &self.messages[self.clear_after..]
        } else {
            &[]
        };
        let items = read::items(slice, self.works);
        // Clear pending bubble once the transcript shows a matching user message.
        if let Some(pending) = &self.pending {
            let needle = pending.trim();
            let arrived = items.iter().rev().take(6).any(|it| {
                matches!(&it.body, Body::Said { role: Role::User, text, .. } if text.trim() == needle)
            });
            if arrived {
                self.pending = None;
            }
        }
        self.book.borrow_mut().journal = Journal::of(items);
    }

    fn take(&mut self, page: &Value) {
        let messages = page["messages"].as_array().cloned().unwrap_or_default();
        let added = messages.len();
        self.messages.splice(0..0, messages);
        if self.clear_after > 0 {
            self.clear_after += added;
        }
        self.before = page["beforeOffset"].as_u64();
        self.lay_out();
    }

    fn commands_for_agent(&self) -> &'static [(&'static str, &'static str, &'static str, bool)] {
        match self.source.agent.as_str() {
            "claude" => CLAUDE_CMDS,
            "codex" => CODEX_CMDS,
            _ => FALLBACK_CMDS,
        }
    }
}

fn is_picture_path(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or_default().to_lowercase();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp")
}

/// Escapes special characters in image paths for terminal paste per spec §8.
fn escape_terminal_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 8);
    for ch in path.chars() {
        let safe = ch.is_ascii_alphanumeric()
            || matches!(ch, '_' | '.' | '/' | '@' | ':' | '-')
            || (ch as u32) >= 0x80;
        if !safe {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn format_at_file(path: &str) -> String {
    if path.contains(char::is_whitespace) || path.contains('@') {
        format!("@\"{}\"", path.replace('"', "\\\""))
    } else {
        format!("@{path}")
    }
}

fn utf16_units(s: &str) -> usize {
    s.encode_utf16().count()
}

fn byte_of_utf16(s: &str, u: usize) -> usize {
    let mut left = u;
    for (idx, ch) in s.char_indices() {
        if left == 0 {
            return idx;
        }
        left = left.saturating_sub(ch.len_utf16());
    }
    s.len()
}

/// Trigger before caret for reader composer (`/` at start or `@` file).
#[derive(Clone, Debug, PartialEq, Eq)]
enum ReaderTrigger {
    Command { start: usize, query: String },
    File { start: usize, query: String },
}

fn reader_trigger(text: &str, caret: usize) -> Option<ReaderTrigger> {
    let before = &text[..byte_of_utf16(text, caret)];
    if let Some(q) = before.strip_prefix('/') {
        if !q.contains(char::is_whitespace) {
            return Some(ReaderTrigger::Command {
                start: 0,
                query: q.to_owned(),
            });
        }
    }
    let at = before.rfind('@')?;
    let q = &before[at + 1..];
    let ok = before[..at]
        .chars()
        .next_back()
        .is_none_or(|c| !c.is_ascii_alphanumeric());
    (ok && !q.contains(char::is_whitespace)).then(|| ReaderTrigger::File {
        start: at,
        query: q.to_owned(),
    })
}

impl Desk {
    /// Shows a conversation from its end. One that `follows` goes on as the agent does.
    pub(super) fn open_reader(&mut self, key: &str, source: Source, follows: bool) {
        self.close_reader(key);
        let mut request = json!({
            "agent": source.agent, "sessionId": source.session, "transcriptPath": source.file,
            "limit": MANY,
        });
        let own = key.to_owned();
        let saved_draft = if follows {
            self.reader_drafts.get(key).cloned().unwrap_or_default()
        } else {
            String::new()
        };
        let caret = utf16_units(&saved_draft);
        let mut reader = Reader {
            source: source.clone(),
            at_end: true,
            writing: saved_draft,
            caret,
            put: (1, caret),
            ..Reader::default()
        };
        if follows {
            request["subscriptionId"] = json!(format!("{READER}{key}"));
            let hear = move |desk: &mut Self, frame: &Value| desk.hear_reader(&own, frame);
            reader.stream = Some(self.subscribe("nativeChat.subscribe", request, hear));
        } else {
            self.client.ask(
                "nativeChat:readSession",
                vec![request],
                move |desk, page| {
                    let reader = desk.readers.get_mut(&own);
                    let Some(reader) = reader.filter(|it| it.source == source) else {
                        return;
                    };
                    reader.known = true;
                    match page {
                        Ok(page) if page["error"].is_null() => reader.take(&page),
                        Ok(page) => {
                            reader.trouble = page["error"].as_str().map(ToOwned::to_owned);
                        }
                        Err(error) => reader.trouble = Some(error),
                    }
                },
            );
        }
        self.readers.insert(key.to_owned(), reader);
    }

    pub(super) fn close_reader(&mut self, key: &str) {
        let Some(reader) = self.readers.remove(key) else {
            return;
        };
        if key != KEY {
            if reader.writing.is_empty() {
                self.reader_drafts.remove(key);
            } else {
                self.reader_drafts.insert(key.to_owned(), reader.writing);
            }
        }
        if let Some(stream) = reader.stream {
            self.streams.remove(&stream);
            let request = json!({ "subscriptionId": stream });
            self.client.tell("runtime:unsubscribe", request);
            let request = json!({ "subscriptionId": format!("{READER}{key}") });
            self.client
                .call("nativeChat.unsubscribe", request, |_, _| {});
        }
        self.reclaim = true;
    }

    // ---- find inside a reader (`⌘F` while in `⇧⌘J` mode) ----

    pub(super) fn look_in_reader(&mut self, leaf: &str, text: &str) -> Option<Found> {
        let reader = self.readers.get_mut(leaf)?;
        reader.last_find = text.to_owned();
        let q = text.trim();
        let mut found = Vec::new();
        if !q.is_empty() {
            let mut book = reader.book.borrow_mut();
            for at in 0..book.journal.items.len() {
                let item_id = book.journal.items[at].id.clone();
                let said = page::parts_of(&mut book, at);
                for (part, chunk) in said.iter().enumerate() {
                    let n = count_matches(chunk, q);
                    for occ in 0..n {
                        found.push((item_id.clone(), part, occ));
                    }
                }
            }
        }
        reader.found = found;
        reader.find_at = (!reader.found.is_empty()).then_some(0);
        reader.active_occ = reader.found.first().map(|s| s.2);
        if reader.find_at.is_some() {
            reader.steps += 1;
            reader.at_end = false;
        }
        Some(Found {
            count: reader.found.len(),
            at: reader.find_at.map_or(0, |i| i + 1),
        })
    }

    pub(super) fn look_further_in_reader(&mut self, leaf: &str, by: isize) -> Option<Found> {
        let reader = self.readers.get_mut(leaf)?;
        let count = reader.found.len() as isize;
        if count > 0 {
            let cur = reader.find_at.unwrap_or(0) as isize;
            let next = (cur + by).rem_euclid(count) as usize;
            reader.find_at = Some(next);
            reader.active_occ = reader.found.get(next).map(|s| s.2);
            reader.steps += 1;
            reader.at_end = false;
        }
        Some(Found {
            count: reader.found.len(),
            at: reader.find_at.map_or(0, |i| i + 1),
        })
    }

    // ---- an agent in a terminal ----

    /// Shows what the agent in the current pane said as a conversation, or its terminal again.
    pub(super) fn toggle_reading_pane(&mut self) {
        let Some((tab, Some(leaf))) = self.current_pane() else {
            return;
        };
        self.focus_wanted = Some(leaf.clone());
        if self.readers.contains_key(&leaf) {
            return self.close_reader(&leaf);
        }
        let agent = self.agents.get(&format!("{tab}:{leaf}"));
        let Some(source) = agent.and_then(|it| self.source_of(it)) else {
            let said = self.say(
                "这个窗格里没有能这样看的 Agent。它说过话之后再试。",
                "No agent in this pane can be read like this. Try again once it has said something.",
            );
            return self.complain(said);
        };
        self.open_reader(&leaf, source, true);
    }

    fn source_of(&self, agent: &Agent) -> Option<Source> {
        Some(Source {
            agent: agent.kind.clone(),
            session: agent.session.clone()?,
            file: agent.transcript.clone(),
            folder: self.home_of(&agent.workspace)?.folder,
        })
    }

    pub(super) fn can_read_pane(&self) -> bool {
        let Some((tab, Some(leaf))) = self.current_pane() else {
            return false;
        };
        let agent = self.agents.get(&format!("{tab}:{leaf}"));
        self.readers.contains_key(&leaf) || agent.is_some_and(|it| it.session.is_some())
    }

    /// Keeps what is read in panes in step with the agents there.
    pub(super) fn follow_readers(&mut self) {
        let panes: Vec<String> = self
            .readers
            .keys()
            .filter(|it| *it != KEY)
            .cloned()
            .collect();
        for leaf in panes {
            let end = format!(":{leaf}");
            let agent = self
                .agents
                .iter()
                .find(|it| it.0.ends_with(&end))
                .map(|it| it.1);
            let works = agent.is_some_and(|it| it.work == Work::Working);
            let waiting = agent.is_some_and(|it| it.work == Work::Waiting);
            let source = agent.and_then(|it| self.source_of(it));
            let rooms = self.rooms.values().flat_map(|it| it.tabs.values());
            let is_there = rooms.clone().any(|it| it.panes.contains_key(&leaf));
            let known_session = self.readers[&leaf].source.session.clone();
            if !waiting {
                if let Some(r) = self.readers.get_mut(&leaf) {
                    r.ask = AskDraft::default();
                }
            }
            match source {
                _ if !is_there => self.close_reader(&leaf),
                Some(source) if source.session != known_session => {
                    self.open_reader(&leaf, source, true);
                }
                _ => self.reader_works(&leaf, works),
            }
        }
    }

    fn agent_of_leaf(&self, leaf: &str) -> Option<(String, Agent)> {
        let end = format!(":{leaf}");
        self.agents
            .iter()
            .find(|(k, _)| k.ends_with(&end))
            .map(|(k, v)| (k.clone(), v.clone()))
    }

    fn reader_typed(&mut self, leaf: &str, text: String, caret: usize) {
        if let Some(r) = self.readers.get_mut(leaf) {
            if r.writing != text {
                r.writing = text.clone();
                r.offer_at = 0;
            }
            r.caret = caret;
            if r.offer_declined
                .is_some_and(|s| utf16_units(&r.writing[..s.min(r.writing.len())]) >= caret)
            {
                r.offer_declined = None;
            }
        }
        self.reader_drafts.insert(leaf.to_owned(), text);
        if matches!(
            self.reader_trigger_of(leaf),
            Some(ReaderTrigger::File { .. })
        ) {
            self.reader_load_files(leaf);
        }
    }

    fn reader_trigger_of(&self, leaf: &str) -> Option<ReaderTrigger> {
        let r = self.readers.get(leaf)?;
        if r.recalled
            .as_ref()
            .is_some_and(|(_, txt)| txt == &r.writing)
        {
            return None;
        }
        let tr = reader_trigger(&r.writing, r.caret)?;
        let start = match &tr {
            ReaderTrigger::Command { start, .. } | ReaderTrigger::File { start, .. } => *start,
        };
        (r.offer_declined != Some(start)).then_some(tr)
    }

    fn reader_load_files(&mut self, leaf: &str) {
        let Some(r) = self.readers.get_mut(leaf) else {
            return;
        };
        let root = r.source.folder.clone();
        if root.is_empty() {
            return;
        }
        let now_ms = now();
        if now_ms.saturating_sub(r.files.0) < 20_000 {
            return;
        }
        r.files.0 = now_ms;
        let own = leaf.to_owned();
        self.client.ask(
            "fs:listFiles",
            vec![json!({ "rootPath": root })],
            move |desk, ans| {
                let paths: Vec<String> =
                    serde_json::from_value(ans.unwrap_or_default()).unwrap_or_default();
                if let Some(r) = desk.readers.get_mut(&own) {
                    r.files.1 = Files::new(&root, paths);
                }
            },
        );
    }

    fn reader_offers(&self, leaf: &str) -> Option<(ReaderTrigger, Vec<ReaderOfferRow>)> {
        let r = self.readers.get(leaf)?;
        let tr = self.reader_trigger_of(leaf)?;
        let items: Vec<(String, String, String, bool)> = match &tr {
            ReaderTrigger::Command { query, .. } => {
                let q = query.to_lowercase();
                r.commands_for_agent()
                    .iter()
                    .filter(|(n, zh, en, _)| {
                        q.is_empty()
                            || n.contains(&q)
                            || zh.to_lowercase().contains(&q)
                            || en.to_lowercase().contains(&q)
                    })
                    .map(|(n, zh, en, screen)| {
                        (
                            format!("/{n}"),
                            self.say(zh, en).to_owned(),
                            format!("/{n} "),
                            *screen,
                        )
                    })
                    .collect()
            }
            ReaderTrigger::File { query, .. } => r
                .files
                .1
                .best(query, 16)
                .into_iter()
                .map(|p| {
                    let (dir, name) = p.rsplit_once('/').unwrap_or(("", &p));
                    (name.to_owned(), dir.to_owned(), format!("@{p} "), false)
                })
                .collect(),
        };
        (!items.is_empty()).then_some((tr, items))
    }

    fn reader_take_offer(&mut self, leaf: &str, idx: Option<usize>, send_if_cmd: bool) {
        let Some((tr, items)) = self.reader_offers(leaf) else {
            return;
        };
        let r_at = self.readers.get(leaf).map_or(0, |r| r.offer_at);
        let i = idx.unwrap_or(r_at).min(items.len() - 1);
        let (title, _, becomes, _) = &items[i];
        let is_cmd = matches!(tr, ReaderTrigger::Command { .. });
        if send_if_cmd && is_cmd {
            if let Some(r) = self.readers.get_mut(leaf) {
                r.writing = title.clone();
                r.caret = utf16_units(&r.writing);
                r.put = (r.put.0 + 1, r.caret);
            }
            self.say_to_agent(leaf);
            return;
        }
        let start = match tr {
            ReaderTrigger::Command { start, .. } | ReaderTrigger::File { start, .. } => start,
        };
        if let Some(r) = self.readers.get_mut(leaf) {
            let end = byte_of_utf16(&r.writing, r.caret);
            let next = format!(
                "{}{becomes}{}",
                &r.writing[..start],
                r.writing[end..].trim_start()
            );
            let c = utf16_units(&next[..start + becomes.len()]);
            r.writing = next.clone();
            r.caret = c;
            r.put = (r.put.0 + 1, c);
            r.offer_at = 0;
            self.reader_drafts.insert(leaf.to_owned(), next);
        }
    }

    fn reader_recall(&mut self, leaf: &str, back: bool) {
        let Some(r) = self.readers.get_mut(leaf) else {
            return;
        };
        let found = {
            let book = r.book.borrow();
            let sent: Vec<(&str, &str)> = book.journal.sent().collect();
            let cur = r
                .recalled
                .as_ref()
                .filter(|(_, txt)| txt == &r.writing)
                .map(|(id, _)| id.as_str());
            let at = cur.and_then(|id| sent.iter().position(|it| it.0 == id));
            let next = match (at, back) {
                (Some(at), true) => at.checked_sub(1),
                (Some(at), false) => Some(at + 1),
                (None, true) => sent.len().checked_sub(1),
                (None, false) => None,
            };
            let Some(next) = next else { return };
            sent.get(next).map(|it| (it.0.to_owned(), it.1.to_owned()))
        };
        let text = found.as_ref().map(|it| it.1.clone()).unwrap_or_default();
        let c = utf16_units(&text);
        r.writing = text.clone();
        r.caret = c;
        r.put = (r.put.0 + 1, c);
        r.offer_declined = text.starts_with('/').then_some(0);
        r.recalled = found;
        self.reader_drafts.insert(leaf.to_owned(), text);
    }

    fn reader_attach(&mut self, leaf: &str, paths: &[String]) {
        let root = self
            .readers
            .get(leaf)
            .map(|r| r.source.folder.clone())
            .unwrap_or_default();
        for path in paths {
            if is_picture_path(path) {
                let thumb = Thumb::open(path, 56.0);
                if let Some(r) = self.readers.get_mut(leaf) {
                    if !r.pictures.iter().any(|(p, _)| p == path) {
                        r.pictures.push((path.clone(), thumb));
                    }
                }
            } else {
                let short = within(path, &root).unwrap_or(path);
                let token = format_at_file(short);
                if let Some(r) = self.readers.get_mut(leaf) {
                    let at = byte_of_utf16(&r.writing, r.caret);
                    let gap = r.writing[..at].ends_with(|c: char| !c.is_whitespace());
                    let ins = format!("{}{token} ", if gap { " " } else { "" });
                    r.writing.insert_str(at, &ins);
                    r.caret += utf16_units(&ins);
                    r.put = (r.put.0 + 1, r.caret);
                    let w = r.writing.clone();
                    self.reader_drafts.insert(leaf.to_owned(), w);
                }
            }
        }
    }

    fn reader_attach_pasted_png(&mut self, leaf: &str, png: &[u8]) {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let req = json!({ "png": { "$": "bytes", "v": STANDARD.encode(png) }, "keep": true });
        let own = leaf.to_owned();
        self.client.ask(
            "clipboard:saveImageAsTempFile",
            vec![req],
            move |desk, ans| {
                if let Some(path) = ans.ok().and_then(|v| v.as_str().map(ToOwned::to_owned)) {
                    desk.reader_attach(&own, &[path]);
                }
            },
        );
    }

    fn reader_pick_files(&mut self, leaf: &str) {
        let own = leaf.to_owned();
        self.client
            .ask("shell:pickAttachments", vec![], move |desk, chosen| {
                let paths: Vec<String> =
                    serde_json::from_value(chosen.unwrap_or_default()).unwrap_or_default();
                desk.reader_attach(&own, &paths);
            });
    }

    fn stop_terminal_agent(&mut self, leaf: &str) {
        let Some((_, agent)) = self.agent_of_leaf(leaf) else {
            return;
        };
        if !agent.handle.is_empty() {
            self.client.call(
                "agent.interrupt",
                json!({ "id": agent.handle }),
                |desk, done| {
                    if let Err(err) = done {
                        desk.complain(err);
                    }
                },
            );
        } else {
            self.write_pty_raw(leaf, "\x1b");
        }
    }

    /// Returns the live PTY id for a pane even while Terminal Chat View hides its TerminalView.
    pub(super) fn live_pty_of(&self, leaf: &str) -> Option<String> {
        self.terminals.handle_of(leaf).or_else(|| {
            self.rooms
                .values()
                .flat_map(|r| r.tabs.values())
                .find_map(|t| t.panes.get(leaf)?.terminal.clone())
        })
    }

    pub(super) fn write_pty_raw(&self, leaf: &str, data: &str) -> bool {
        let Some(id) = self.live_pty_of(leaf) else {
            return false;
        };
        self.terminals.write_id(&id, data);
        true
    }

    /// Writes a sequence of timed raw byte chunks to the pane's PTY.
    fn write_pty_steps(&self, leaf: &str, steps: Vec<(u64, String)>) {
        let mut delay = 0u64;
        for (wait_ms, bytes) in steps {
            delay += wait_ms;
            let l = leaf.to_owned();
            if delay == 0 {
                self.write_pty_raw(&l, &bytes);
            } else {
                self.later(Duration::from_millis(delay), move |desk| {
                    desk.write_pty_raw(&l, &bytes);
                });
            }
        }
    }

    fn say_to_agent(&mut self, leaf: &str) {
        let agent_info = self.agent_of_leaf(leaf);
        if agent_info
            .as_ref()
            .is_some_and(|(_, a)| a.work == Work::Waiting)
        {
            return;
        }
        let Some(reader) = self.readers.get_mut(leaf) else {
            return;
        };
        let text = reader.writing.trim().to_owned();
        let pictures: Vec<String> = reader.pictures.iter().map(|(p, _)| p.clone()).collect();
        if text.is_empty() && pictures.is_empty() {
            return;
        }
        let agent_kind = reader.source.agent.clone();
        let cmd_entry = text.strip_prefix('/').and_then(|rest| {
            let (name, arg) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            reader
                .commands_for_agent()
                .iter()
                .find(|(n, _, _, _)| *n == name)
                .map(|(n, _, _, screen)| (*n, arg.trim().to_owned(), *screen))
        });

        reader.writing.clear();
        reader.caret = 0;
        reader.put = (reader.put.0 + 1, 0);
        reader.pictures.clear();
        reader.steps += 1;
        reader.at_end = true;
        self.reader_drafts.remove(leaf);

        if let Some((cmd_name, arg, opens_screen)) = cmd_entry {
            if cmd_name == "clear" && arg.is_empty() {
                if let Some(r) = self.readers.get_mut(leaf) {
                    r.clear_after = r.messages.len();
                    r.lay_out();
                }
            }
            if let Some(r) = self.readers.get_mut(leaf) {
                r.command_notes.push(text.clone());
                if r.command_notes.len() > 8 {
                    r.command_notes.remove(0);
                }
            }
            let mut steps = Vec::new();
            if agent_kind == "codex" {
                steps.push((0, "\x15".to_owned()));
                for ch in text.chars() {
                    steps.push((16, ch.to_string()));
                }
                steps.push((40, "\r".to_owned()));
            } else {
                let safe = text.replace('\x1b', "␛");
                steps.push((0, safe));
                steps.push((500, "\r".to_owned()));
            }
            self.write_pty_steps(leaf, steps);
            if opens_screen && arg.is_empty() {
                let l = leaf.to_owned();
                self.later(Duration::from_millis(650), move |desk| {
                    if desk.readers.contains_key(&l) {
                        desk.close_reader(&l);
                        desk.focus_wanted = Some(l);
                    }
                });
            }
            return;
        }

        // Regular message (with optional pictures).
        if let Some(r) = self.readers.get_mut(leaf) {
            r.pending = Some(if text.is_empty() {
                format!("[{} image(s)]", pictures.len())
            } else {
                text.clone()
            });
        }
        let mut steps: Vec<(u64, String)> = Vec::new();
        let paste_img_agent = matches!(
            agent_kind.as_str(),
            "claude" | "codex" | "cursor" | "copilot" | "droid" | "grok"
        );
        let mut final_text = text.clone();
        if !pictures.is_empty() {
            if paste_img_agent {
                for (i, p) in pictures.iter().enumerate() {
                    let esc = escape_terminal_path(p);
                    steps.push((
                        if i == 0 { 0 } else { 80 },
                        format!("\x1b[200~{esc}\x1b[201~"),
                    ));
                }
                steps.push((50, " ".to_owned()));
                if !final_text.is_empty() {
                    let payload = if final_text.len() <= 512 && !final_text.contains('\n') {
                        final_text.replace('\x1b', "␛")
                    } else {
                        format!("\x1b[200~{}\x1b[201~", final_text.replace('\n', "\r"))
                    };
                    steps.push((300, payload));
                }
                steps.push((500, "\r".to_owned()));
            } else {
                let refs: Vec<String> = pictures.iter().map(|p| format_at_file(p)).collect();
                if !final_text.is_empty() {
                    final_text.push(' ');
                }
                final_text.push_str(&refs.join(" "));
                steps.push((
                    0,
                    format!("\x1b[200~{}\x1b[201~", final_text.replace('\n', "\r")),
                ));
                steps.push((500, "\r".to_owned()));
            }
        } else if final_text.len() <= 512 && !final_text.contains('\n') {
            steps.push((0, final_text.replace('\x1b', "␛")));
            steps.push((500, "\r".to_owned()));
        } else {
            steps.push((
                0,
                format!("\x1b[200~{}\x1b[201~", final_text.replace('\n', "\r")),
            ));
            steps.push((500, "\r".to_owned()));
        }
        if self.live_pty_of(leaf).is_none() {
            let msg = self
                .say(
                    "没有实时终端，请切回终端以重新连接",
                    "No live terminal — toggle back to reconnect",
                )
                .to_owned();
            return self.complain(msg);
        }
        self.write_pty_steps(leaf, steps);
    }

    fn reader_send_approval(&mut self, pane_key: &str, leaf: &str, allow: bool) {
        let agent_kind = self
            .readers
            .get(leaf)
            .map(|r| r.source.agent.clone())
            .unwrap_or_default();
        let bytes = if allow {
            if matches!(agent_kind.as_str(), "opencode" | "opencode2") {
                "\r"
            } else {
                "1"
            }
        } else {
            "\x1b"
        };
        if let Some(r) = self.readers.get_mut(leaf) {
            r.ask.sending = true;
        }
        self.write_pty_raw(leaf, bytes);
        let pk = pane_key.to_owned();
        let l = leaf.to_owned();
        self.later(Duration::from_millis(700), move |desk| {
            if let Some(r) = desk.readers.get_mut(&l) {
                r.ask.sending = false;
            }
            let channel = if allow {
                "agentStatus:inferQuestionAnswered"
            } else {
                "agentStatus:inferInterrupt"
            };
            desk.client
                .ask(channel, vec![json!({ "paneKey": pk })], |_, _| {});
        });
    }

    fn reader_submit_questions(&mut self, pane_key: &str, leaf: &str, prompt: &Value) {
        let Some(qs) = prompt["questions"].as_array() else {
            return;
        };
        let Some(r) = self.readers.get_mut(leaf) else {
            return;
        };
        r.ask.sending = true;
        let agent = r.source.agent.clone();
        let chosen = r.ask.chosen.clone();
        let words = r.ask.words.clone();
        let multi_q = qs.len() > 1;
        let mut steps: Vec<(u64, String)> = Vec::new();
        let mut any_several = false;

        for (qi, q) in qs.iter().enumerate() {
            let qid = q["question"]
                .as_str()
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| qi.to_string());
            let opts = q["options"].as_array().map(Vec::as_slice).unwrap_or(&[]);
            let several = q["multiSelect"] == true;
            if several {
                any_several = true;
            }
            let picks = chosen.get(&qid).cloned().unwrap_or_default();
            let text = words.get(&qid).cloned().unwrap_or_default();
            let text = text.trim();
            let wait = if steps.is_empty() { 0 } else { 350 };

            if agent == "codex" {
                if picks.is_empty() && text.is_empty() {
                    steps.push((wait, "\x7f".into()));
                    steps.push((120, if qi + 1 < qs.len() { "\x1b[C" } else { "\r" }.into()));
                } else if !text.is_empty() {
                    let row_idx = picks
                        .first()
                        .and_then(|id| opts.iter().position(|o| o["label"].as_str() == Some(id)))
                        .unwrap_or(opts.len());
                    for _ in 0..row_idx {
                        steps.push((60, "\x1b[B".into()));
                    }
                    steps.push((100, "\t".into()));
                    steps.push((100, text.to_owned()));
                    steps.push((200, "\r".into()));
                } else if let Some(first) = picks.first() {
                    if let Some(pos) = opts.iter().position(|o| o["label"].as_str() == Some(first))
                    {
                        steps.push((wait, (pos + 1).to_string()));
                    }
                }
            } else {
                // Claude Code interactive AskUserQuestion keystrokes
                let has_previews = opts
                    .iter()
                    .any(|o| o["preview"].as_str().is_some_and(|p| !p.trim().is_empty()));
                if picks.is_empty() && text.is_empty() {
                    if multi_q {
                        steps.push((wait, "\x1b[C".into()));
                    }
                } else if has_previews {
                    if let Some(first) = picks.first() {
                        if let Some(pos) =
                            opts.iter().position(|o| o["label"].as_str() == Some(first))
                        {
                            steps.push((wait, (pos + 1).to_string()));
                        }
                    }
                    if !text.is_empty() {
                        steps.push((150, "n".into()));
                        steps.push((120, text.to_owned()));
                    }
                    steps.push((200, "\r".into()));
                } else if several {
                    for p in &picks {
                        if let Some(pos) = opts.iter().position(|o| o["label"].as_str() == Some(p))
                        {
                            steps.push((120, (pos + 1).to_string()));
                        }
                    }
                    if !text.is_empty() {
                        steps.push((120, (opts.len() + 1).to_string()));
                        steps.push((120, text.to_owned()));
                        steps.push((200, "\r".into()));
                    }
                    steps.push((150, "\x1b[C".into()));
                } else if !text.is_empty() {
                    steps.push((wait, (opts.len() + 1).to_string()));
                    steps.push((150, text.to_owned()));
                    steps.push((250, "\r".into()));
                } else if let Some(first) = picks.first() {
                    if let Some(pos) = opts.iter().position(|o| o["label"].as_str() == Some(first))
                    {
                        steps.push((wait, (pos + 1).to_string()));
                    }
                }
            }
        }
        if multi_q || any_several {
            steps.push((350, "\r".into()));
        }
        self.write_pty_steps(leaf, steps);
        let pk = pane_key.to_owned();
        let l = leaf.to_owned();
        self.later(Duration::from_millis(700), move |desk| {
            if let Some(r) = desk.readers.get_mut(&l) {
                r.ask = AskDraft::default();
            }
            desk.client.ask(
                "agentStatus:inferQuestionAnswered",
                vec![json!({ "paneKey": pk })],
                |_, _| {},
            );
        });
    }

    fn reader_ask_card(&self, pane: &str, leaf: &str, agent: &Agent, reader: &Reader) -> Element {
        let theme = &self.theme;
        let back = on(|desk| desk.toggle_reading_pane());
        let l_fold = leaf.to_owned();
        if reader.ask.folded {
            let summary = if !agent.said.is_empty() {
                agent.said.clone()
            } else {
                format!(
                    "{} {}",
                    agents::name(&agent.kind),
                    self.say("正在等待回答", "is waiting for a response")
                )
            };
            return row([
                icon("hand.raised.fill", 12.5, theme.warning),
                words(summary, 12.5, theme.foreground).grow(),
                button(
                    theme,
                    self.say("展开", "Expand"),
                    Kind::Secondary,
                    on(move |desk| {
                        if let Some(r) = desk.readers.get_mut(&l_fold) {
                            r.ask.folded = false;
                        }
                    }),
                )
                .height(24.0),
            ])
            .name("collapsed agent ask")
            .gap(8.0)
            .pad(6.0, 10.0, 6.0, 12.0)
            .radius(10.0)
            .border(theme.warning.alpha(0.5))
            .background(theme.card);
        }

        // Interactive multi-question card when `interactive_prompt` has structured questions.
        if let Some(prompt) = &agent.interactive_prompt {
            if let Some(qs) = prompt["questions"].as_array().filter(|q| !q.is_empty()) {
                let total = qs.len();
                let at = reader.ask.at.min(total - 1);
                let q = &qs[at];
                let qid = q["question"]
                    .as_str()
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| at.to_string());
                let title = q["question"].as_str().unwrap_or_default();
                let several = q["multiSelect"] == true;
                let opts = q["options"].as_array().map(Vec::as_slice).unwrap_or(&[]);
                let picked = reader.ask.chosen.get(&qid).cloned().unwrap_or_default();
                let typed_val = reader.ask.words.get(&qid).cloned().unwrap_or_default();

                let mut head = vec![
                    icon("questionmark.circle.fill", 13.0, theme.warning),
                    words(title, 13.0, theme.foreground)
                        .medium()
                        .lines(3)
                        .grow(),
                ];
                if total > 1 {
                    let count_lbl = if self.chinese {
                        format!("第 {} 个，共 {} 个", at + 1, total)
                    } else {
                        format!("{} of {}", at + 1, total)
                    };
                    head.push(words(count_lbl, 11.5, theme.muted_foreground));
                }
                head.push(symbol(
                    theme,
                    "chevron.down",
                    self.say("收起", "Collapse"),
                    on(move |desk| {
                        if let Some(r) = desk.readers.get_mut(&l_fold) {
                            r.ask.folded = true;
                        }
                    }),
                ));
                let mut parts = vec![row(head).gap(6.0)];

                for (oi, opt) in opts.iter().enumerate() {
                    let lbl = opt["label"].as_str().unwrap_or_default().to_owned();
                    let desc = opt["description"].as_str().unwrap_or_default().to_owned();
                    let is_sel = picked.contains(&lbl);
                    let (l_pick, q_key, val) = (leaf.to_owned(), qid.clone(), lbl.clone());
                    let mut col = vec![row([
                        words(format!("{}.", oi + 1), 11.5, theme.muted_foreground),
                        words(&lbl, 12.5, theme.foreground).medium().grow(),
                        if is_sel {
                            icon("checkmark.circle.fill", 13.0, theme.primary)
                        } else {
                            icon("circle", 13.0, theme.muted_foreground.alpha(0.5))
                        },
                    ])
                    .gap(6.0)];
                    if !desc.is_empty() {
                        col.push(
                            words(desc, 11.5, theme.muted_foreground)
                                .lines(2)
                                .pad(0.0, 0.0, 0.0, 18.0),
                        );
                    }
                    parts.push(
                        column(col)
                            .gap(2.0)
                            .pad(6.0, 10.0, 6.0, 10.0)
                            .radius(8.0)
                            .border(if is_sel { theme.primary } else { theme.border })
                            .background(if is_sel {
                                theme.primary.alpha(0.1)
                            } else {
                                theme.background
                            })
                            .hover(theme.accent.alpha(0.5))
                            .on_click(on(move |desk| {
                                if let Some(r) = desk.readers.get_mut(&l_pick) {
                                    let entry = r.ask.chosen.entry(q_key.clone()).or_default();
                                    if several {
                                        if let Some(p) = entry.iter().position(|x| x == &val) {
                                            entry.remove(p);
                                        } else {
                                            entry.push(val.clone());
                                        }
                                    } else {
                                        entry.clear();
                                        entry.push(val.clone());
                                        r.ask.words.remove(&q_key);
                                    }
                                }
                            })),
                    );
                }

                // Own words field
                let (l_words, q_w) = (leaf.to_owned(), qid.clone());
                let mut f = typed(
                    theme,
                    &typed_val,
                    self.say("输入你的回答", "Type your answer"),
                );
                f.changed = Some(hears(move |desk: &mut Self, text: String| {
                    if let Some(r) = desk.readers.get_mut(&l_words) {
                        if !several && !text.trim().is_empty() {
                            r.ask.chosen.remove(&q_w);
                        }
                        r.ask.words.insert(q_w.clone(), text);
                    }
                }));
                parts.push(boxed(theme, field(f).name("reader question words")));

                // Footer buttons
                let mut foot = Vec::new();
                if at > 0 {
                    let l_prev = leaf.to_owned();
                    foot.push(
                        button(
                            theme,
                            self.say("返回", "Back"),
                            Kind::Quiet,
                            on(move |desk| {
                                if let Some(r) = desk.readers.get_mut(&l_prev) {
                                    r.ask.at = r.ask.at.saturating_sub(1);
                                }
                            }),
                        )
                        .height(26.0),
                    );
                }
                foot.push(
                    button(
                        theme,
                        self.say("在终端中回答", "Answer in terminal"),
                        Kind::Quiet,
                        back,
                    )
                    .height(26.0),
                );
                foot.push(space());
                let (pk_sub, l_sub, p_clone) = (pane.to_owned(), leaf.to_owned(), prompt.clone());
                let is_last = at + 1 >= total;
                let primary_label = if reader.ask.sending {
                    self.say("正在发送…", "Sending…")
                } else if is_last {
                    self.say("提交", "Submit")
                } else {
                    self.say("下一步", "Next")
                };
                foot.push(
                    button(
                        theme,
                        primary_label,
                        Kind::Primary,
                        on(move |desk| {
                            if is_last {
                                desk.reader_submit_questions(&pk_sub, &l_sub, &p_clone);
                            } else if let Some(r) = desk.readers.get_mut(&l_sub) {
                                r.ask.at = (r.ask.at + 1).min(total - 1);
                            }
                        }),
                    )
                    .height(26.0),
                );
                parts.push(row(foot).gap(6.0));

                return column(parts)
                    .name("reader question card")
                    .gap(8.0)
                    .padding(12.0)
                    .radius(12.0)
                    .border(theme.warning.alpha(0.55))
                    .background(theme.card);
            }
        }

        // Approval card when `tool_name` is present.
        if let Some(tool) = &agent.tool_name {
            let title = if self.chinese {
                format!("允许 {tool}？")
            } else {
                format!("Allow {tool}?")
            };
            let (pk1, l1, pk2, l2) = (
                pane.to_owned(),
                leaf.to_owned(),
                pane.to_owned(),
                leaf.to_owned(),
            );
            let mut parts = vec![row([
                icon("hand.raised.fill", 13.0, theme.warning),
                words(title, 13.0, theme.foreground).semibold().grow(),
                symbol(
                    theme,
                    "chevron.down",
                    self.say("收起", "Collapse"),
                    on(move |desk| {
                        if let Some(r) = desk.readers.get_mut(&l_fold) {
                            r.ask.folded = true;
                        }
                    }),
                ),
            ])
            .gap(6.0)];
            if let Some(inp) = &agent.tool_input {
                parts.push(
                    words(inp, 12.0, theme.muted_foreground)
                        .mono()
                        .lines(3)
                        .pad(4.0, 8.0, 4.0, 8.0)
                        .radius(6.0)
                        .background(theme.muted.alpha(0.5)),
                );
            }
            parts.push(
                row([
                    button(
                        theme,
                        self.say("在终端中回答", "Answer in terminal"),
                        Kind::Quiet,
                        back,
                    )
                    .height(26.0),
                    space(),
                    button(
                        theme,
                        self.say("拒绝", "Deny"),
                        Kind::Secondary,
                        on(move |desk| desk.reader_send_approval(&pk2, &l2, false)),
                    )
                    .height(26.0),
                    button(
                        theme,
                        self.say("允许", "Allow"),
                        Kind::Primary,
                        on(move |desk| desk.reader_send_approval(&pk1, &l1, true)),
                    )
                    .height(26.0),
                ])
                .gap(6.0),
            );
            return column(parts)
                .name("reader approval card")
                .gap(8.0)
                .padding(12.0)
                .radius(12.0)
                .border(theme.warning.alpha(0.55))
                .background(theme.card);
        }

        // Generic fallback when waiting for terminal-only prompt (e.g. trust folder prompt).
        let msg = if !agent.said.is_empty() {
            agent.said.clone()
        } else {
            let name = agents::name(&agent.kind);
            if self.chinese {
                format!("{name} 正在终端中等待你做出选择")
            } else {
                format!("{name} is waiting for a choice in the terminal")
            }
        };
        row([
            icon("hand.raised.fill", 13.0, theme.warning),
            words(msg, 13.0, theme.foreground).lines(3).grow(),
            button(
                theme,
                self.say("在终端中回答", "Answer in terminal"),
                Kind::Secondary,
                back,
            ),
        ])
        .name("agent asks")
        .gap(8.0)
        .pad(8.0, 10.0, 8.0, 12.0)
        .radius(10.0)
        .border(theme.warning.alpha(0.5))
        .background(theme.card)
    }

    fn reader_model_pill(
        &self,
        leaf: &str,
        agent: Option<&Agent>,
        reader: &Reader,
    ) -> Option<Element> {
        let model = agent.and_then(|a| a.model.as_deref())?;
        let theme = &self.theme;
        let kind = reader.source.agent.clone();
        let l = leaf.to_owned();
        let items = menu(move |desk| {
            if kind == "codex" {
                let l_go = l.clone();
                return vec![item(
                    desk.say("在智能体选择器中选择…", "Choose in agent picker…"),
                    move |desk| {
                        desk.write_pty_steps(
                            &l_go,
                            vec![
                                (0, "\x15".into()),
                                (16, "/".into()),
                                (16, "m".into()),
                                (16, "o".into()),
                                (16, "d".into()),
                                (16, "e".into()),
                                (16, "l".into()),
                                (30, "\r".into()),
                            ],
                        );
                        desk.close_reader(&l_go);
                        desk.focus_wanted = Some(l_go.clone());
                    },
                )
                .symbol("cpu")
                .into()];
            }
            if kind == "claude" {
                return ["opus", "sonnet", "haiku"]
                    .into_iter()
                    .map(|m| {
                        let l_m = l.clone();
                        item(format!("/model {m}"), move |desk| {
                            desk.write_pty_steps(
                                &l_m,
                                vec![(0, format!("/model {m}")), (450, "\r".into())],
                            );
                        })
                        .symbol("cpu")
                        .into()
                    })
                    .collect();
            }
            Vec::new()
        });
        let pill = row([
            agents::sign(theme, &reader.source.agent, 13.0),
            words(model, 11.5, theme.muted_foreground).shrink(),
        ])
        .name("reader model")
        .gap(5.0)
        .height(24.0)
        .max_width(190.0)
        .pad_x(7.0)
        .radius(6.0)
        .hover(theme.accent.alpha(0.6));
        if matches!(reader.source.agent.as_str(), "claude" | "codex") {
            Some(pill.opens(items))
        } else {
            Some(pill)
        }
    }

    fn reader_details_bar(&self, agent: Option<&Agent>) -> Option<Element> {
        if self.settings["nativeChatComposerDetails"] == false {
            return None;
        }
        let home = self.here()?;
        let theme = &self.theme;
        let muted = theme.muted_foreground;
        let repo = self.repo(&home);
        let branch = repo.and_then(|r| r.branch.clone());
        let ws_name = self
            .current_space()
            .map(|s| s.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| {
                Path::new(&home.folder)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&home.folder)
                    .to_owned()
            });
        let copy_name = ws_name.clone();
        let mut items = vec![row([
            icon("folder", 11.0, muted),
            words(&ws_name, 11.5, muted).shrink(),
        ])
        .hint(home.folder.clone())
        .gap(4.0)
        .height(22.0)
        .pad_x(6.0)
        .radius(6.0)
        .hover(theme.accent.alpha(0.5))
        .on_click(on(move |desk| {
            gugugaga_kit::clipboard::write(&copy_name);
            let msg = desk.say("已复制", "Copied").to_owned();
            desk.tell(msg, None);
        }))];
        if home.git {
            if let Some(br) = branch {
                let working = agent.is_some_and(|a| a.work == Work::Working);
                let h = home.clone();
                items.push(
                    row([
                        icon("arrow.triangle.branch", 11.0, muted),
                        words(&br, 11.5, muted).shrink(),
                        icon("chevron.down", 8.0, muted),
                    ])
                    .gap(4.0)
                    .height(22.0)
                    .pad_x(6.0)
                    .radius(6.0)
                    .hover(theme.accent.alpha(0.5))
                    .on_click(on(move |desk| {
                        if working {
                            let msg = desk
                                .say("请等待智能体完成", "Wait for the agent to finish.")
                                .to_owned();
                            return desk.tell(msg, None);
                        }
                        desk.choose_branch(&h);
                    })),
                );
            }
        }
        Some(row(items).gap(4.0).height(22.0).pad_x(8.0))
    }

    /// The conversation of the agent in a pane, with upgraded composer, offers, ask cards, and find.
    pub(super) fn pane_reader(&self, pane: &str, leaf: &str, width: f64) -> Element {
        let theme = &self.theme;
        let Some(reader) = self.readers.get(leaf) else {
            return space();
        };
        let agent = self.agents.get(pane);
        let look = ChatLook::from_settings(&self.settings, theme);
        let wide = look.max_width.min((width - 36.0).max(160.0));
        let l_drop = leaf.to_owned();
        let conv = self.reader_page(leaf, wide).grow().on_drop(hears(
            move |desk: &mut Self, files: Vec<String>| {
                desk.reader_attach(&l_drop, &files);
            },
        ));

        let mut dock: Vec<Element> = Vec::new();
        // Recent slash command notes
        if !reader.command_notes.is_empty() {
            let notes: Vec<Element> = reader
                .command_notes
                .iter()
                .map(|c| words(c, 11.5, theme.muted_foreground).mono().pad_x(8.0))
                .collect();
            dock.push(row(notes).gap(8.0).wrap());
        }
        // Pending bubble shown immediately until transcript catches up
        if let Some(pending) = &reader.pending {
            let bubble = row([
                spinner(10.0),
                words(pending, 12.5, theme.foreground).lines(3).shrink(),
            ])
            .name("pending message")
            .gap(6.0)
            .pad(7.0, 12.0, 7.0, 12.0)
            .radius(14.0)
            .max_width(wide * 0.8)
            .border(theme.border)
            .background(theme.secondary.alpha(0.75));
            dock.push(row([space(), bubble]));
        }

        // Interactive Question / Approval card
        if let Some(ag) = agent.filter(|it| it.work == Work::Waiting) {
            dock.push(self.reader_ask_card(pane, leaf, ag, reader));
        }

        // Offer list above composer (`/` commands or `@` files)
        if let Some((_, offers)) = self.reader_offers(leaf) {
            let at = reader.offer_at.min(offers.len().saturating_sub(1));
            let rows_el: Vec<Element> = offers
                .iter()
                .enumerate()
                .take(12)
                .map(|(i, (title, about, _, _))| {
                    let l_pick = leaf.to_owned();
                    row([
                        words(title, 12.5, theme.foreground).mono().medium(),
                        words(about, 11.5, theme.muted_foreground).lines(1).grow(),
                    ])
                    .gap(8.0)
                    .height(28.0)
                    .pad_x(10.0)
                    .radius(6.0)
                    .background_if(i == at, theme.accent.alpha(0.8))
                    .hover(theme.accent.alpha(0.5))
                    .on_click(on(move |desk| {
                        desk.reader_take_offer(&l_pick, Some(i), true)
                    }))
                })
                .collect();
            dock.push(
                column([scroll(rows_el).up_to(220.0)])
                    .padding(5.0)
                    .radius(10.0)
                    .border(theme.border)
                    .background(theme.popover),
            );
        }

        // Composer box
        let has_live_pty = self.live_pty_of(leaf).is_some();
        let name = agents::name(&reader.source.agent);
        let hint = if !has_live_pty {
            self.say(
                "没有实时终端，请切回终端以重新连接",
                "No live terminal — toggle back to reconnect",
            )
            .to_owned()
        } else if self.chinese {
            format!("对 {name} 说… @ 引用文件，/ 使用命令")
        } else {
            format!("Write to {name}… @ for files, / for commands")
        };
        let mut writing = typed(theme, &reader.writing, &hint);
        writing.size = look.text_size;
        writing.multiline = true;
        writing.spellcheck = self.settings["nativeChatComposerSpellcheck"] != false;
        writing.enabled = has_live_pty;
        let own = leaf.to_owned();
        writing.edited = Some(hears(move |desk: &mut Self, (text, caret)| {
            desk.reader_typed(&own, text, caret);
        }));
        writing.caret = Some(reader.put);
        let own_paste = leaf.to_owned();
        writing.pasted = Some(Rc::new(move |pasted| {
            let own = own_paste.clone();
            match pasted {
                Pasted::Files(files) => {
                    super::enter(move |desk| desk.reader_attach(&own, &files));
                    true
                }
                Pasted::Picture(png) => {
                    super::enter(move |desk| desk.reader_attach_pasted_png(&own, &png));
                    true
                }
                Pasted::Text(_) => false,
            }
        }));
        let send_mode = self.settings["nativeChatSendShortcut"]
            .as_str()
            .unwrap_or("enter")
            .to_owned();
        let has_offers = self.reader_offers(leaf).is_some();
        let works = agent.is_some_and(|a| a.work == Work::Working);
        let recalling = reader
            .recalled
            .as_ref()
            .is_some_and(|(_, txt)| txt == &reader.writing);
        let can_back = recalling
            || (reader.writing.is_empty() && reader.book.borrow().journal.sent().next().is_some());
        let own_key = leaf.to_owned();
        writing.key = Some(Rc::new(move |key| {
            let own = own_key.clone();
            match key {
                Key::Up if has_offers => {
                    super::enter(move |desk| {
                        let count = desk.reader_offers(&own).map_or(0, |it| it.1.len()) as isize;
                        if count > 0 {
                            if let Some(r) = desk.readers.get_mut(&own) {
                                r.offer_at = (r.offer_at as isize - 1).rem_euclid(count) as usize;
                            }
                        }
                    });
                    true
                }
                Key::Down if has_offers => {
                    super::enter(move |desk| {
                        let count = desk.reader_offers(&own).map_or(0, |it| it.1.len()) as isize;
                        if count > 0 {
                            if let Some(r) = desk.readers.get_mut(&own) {
                                r.offer_at = (r.offer_at as isize + 1).rem_euclid(count) as usize;
                            }
                        }
                    });
                    true
                }
                Key::Up if can_back => {
                    super::enter(move |desk| desk.reader_recall(&own, true));
                    true
                }
                Key::Down if recalling => {
                    super::enter(move |desk| desk.reader_recall(&own, false));
                    true
                }
                Key::Tab if has_offers => {
                    super::enter(move |desk| desk.reader_take_offer(&own, None, false));
                    true
                }
                Key::Enter {
                    shift: false,
                    option: false,
                    command: false,
                } if has_offers => {
                    super::enter(move |desk| desk.reader_take_offer(&own, None, true));
                    true
                }
                Key::Escape if has_offers => {
                    super::enter(move |desk| {
                        let start = desk.reader_trigger_of(&own).map(|t| match t {
                            ReaderTrigger::Command { start, .. }
                            | ReaderTrigger::File { start, .. } => start,
                        });
                        if let Some(r) = desk.readers.get_mut(&own) {
                            r.offer_declined = start;
                        }
                    });
                    true
                }
                Key::Escape if works => {
                    super::enter(move |desk| desk.stop_terminal_agent(&own));
                    true
                }
                Key::Enter {
                    command: true,
                    shift: false,
                    option: false,
                } => {
                    super::enter(move |desk| desk.say_to_agent(&own));
                    true
                }
                Key::Enter {
                    shift: true,
                    option: false,
                    command: false,
                } if send_mode == "shift-enter" => {
                    super::enter(move |desk| desk.say_to_agent(&own));
                    true
                }
                Key::Enter {
                    shift: false,
                    option: false,
                    command: false,
                } if send_mode == "enter" => {
                    super::enter(move |desk| desk.say_to_agent(&own));
                    true
                }
                _ => false,
            }
        }));

        let mut box_parts: Vec<Element> = Vec::new();
        if !reader.pictures.is_empty() {
            let thumbs: Vec<Element> = reader
                .pictures
                .iter()
                .map(|(p, t)| {
                    let (l_rm, p_rm) = (leaf.to_owned(), p.clone());
                    let shown = match t {
                        Some(th) => thumb(Rc::clone(th), 48.0, 48.0),
                        None => icon("photo", 18.0, theme.muted_foreground),
                    };
                    let cross = row([icon("xmark", 8.0, theme.foreground).semibold()])
                        .justify(Align::Center)
                        .size(16.0, 16.0)
                        .radius(8.0)
                        .border(theme.border)
                        .background(theme.secondary)
                        .on_click(on(move |desk| {
                            if let Some(r) = desk.readers.get_mut(&l_rm) {
                                r.pictures.retain(|(x, _)| x != &p_rm);
                            }
                        }))
                        .place(Some(-4.0), Some(-4.0), None, None);
                    row([row([shown]).radius(6.0).clip()]).with(cross)
                })
                .collect();
            box_parts.push(row(thumbs).gap(8.0).wrap().pad(0.0, 0.0, 6.0, 0.0));
        }
        box_parts.push(
            field(writing)
                .name(format!("{SAY}{leaf}"))
                .min_height(36.0)
                .max_height(160.0),
        );

        let l_pick = leaf.to_owned();
        let attach_btn = symbol(
            theme,
            "plus",
            self.say("添加图片或文件", "Add pictures or files"),
            on(move |desk| desk.reader_pick_files(&l_pick)),
        );
        let back = on(|desk| desk.toggle_reading_pane());
        let terminal_btn = symbol(
            theme,
            "terminal",
            self.say("回到终端", "Back to the terminal"),
            back,
        );
        let mut foot = vec![attach_btn, terminal_btn, space()];
        if let Some(mp) = self.reader_model_pill(leaf, agent, reader) {
            foot.push(mp);
        }
        let empty = reader.writing.trim().is_empty() && reader.pictures.is_empty();
        let waiting = agent.is_some_and(|a| a.work == Work::Waiting);
        let l_act = leaf.to_owned();
        foot.push(if works && empty {
            row([icon("stop.fill", 13.0, theme.foreground).semibold()])
                .name(self.say("停止", "Stop"))
                .hint(self.say("停止", "Stop"))
                .justify(Align::Center)
                .size(28.0, 28.0)
                .radius(14.0)
                .background(theme.secondary)
                .on_click(on(move |desk| desk.stop_terminal_agent(&l_act)))
        } else {
            row([icon("arrow.up", 13.0, theme.primary_foreground).semibold()])
                .name(self.say("发送", "Send"))
                .hint(self.say("发送", "Send"))
                .justify(Align::Center)
                .size(28.0, 28.0)
                .radius(14.0)
                .background(theme.primary)
                .opacity(if empty || waiting || !has_live_pty {
                    0.4
                } else {
                    1.0
                })
                .on_click(on(move |desk| desk.say_to_agent(&l_act)))
        });
        box_parts.push(row(foot).gap(6.0).pad(4.0, 0.0, 0.0, 0.0));

        let l_drop2 = leaf.to_owned();
        let composer_box = column(box_parts)
            .pad(10.0, 10.0, 8.0, 14.0)
            .radius(16.0)
            .border(theme.border)
            .background(theme.card)
            .on_drop(hears(move |desk: &mut Self, files: Vec<String>| {
                desk.reader_attach(&l_drop2, &files);
            }));
        dock.push(composer_box);
        if let Some(details) = self.reader_details_bar(agent) {
            dock.push(details);
        }
        let dock_col = row_of(column(dock).gap(6.0), wide + 16.0).pad(4.0, 0.0, 12.0, 0.0);
        let mut layers = column([conv, dock_col]);
        if let Some(bar) = self.find_bar(leaf) {
            layers = layers.with(bar);
        }
        layers.background(theme.background)
    }

    fn hear_reader(&mut self, key: &str, frame: &Value) {
        let Some(reader) = self.readers.get_mut(key) else {
            return;
        };
        if frame["type"] == "snapshot" {
            reader.known = true;
            reader.messages.clear();
            reader.clear_after = 0;
            reader.take(frame);
        } else {
            let news = frame["messages"].as_array().cloned();
            reader.messages.extend(news.unwrap_or_default());
            reader.lay_out();
        }
    }

    /// Whether the agent is at work decides how the last turn is shown.
    pub(super) fn reader_works(&mut self, key: &str, works: bool) {
        if let Some(reader) = self.readers.get_mut(key).filter(|it| it.works != works) {
            reader.works = works;
            reader.lay_out();
        }
    }

    fn reader_scrolled(&mut self, key: &str, to: Scrolled) {
        if let Some(reader) = self.readers.get_mut(key) {
            (reader.at_end, reader.nears_start) = (to.at_end, to.nears_start);
            self.reach_back_in_reader(key);
        }
    }

    /// Fetches older messages, as long as there is little above what is in sight.
    fn reach_back_in_reader(&mut self, key: &str) {
        let Some(reader) = self.readers.get_mut(key) else {
            return;
        };
        let wants = reader.nears_start && !reader.reaching_back;
        let Some(before) = reader.before.filter(|_| wants) else {
            return;
        };
        reader.reaching_back = true;
        let (source, own) = (reader.source.clone(), key.to_owned());
        let request = json!({
            "agent": source.agent, "sessionId": source.session, "transcriptPath": source.file,
            "limit": MANY, "beforeOffset": before,
        });
        self.client.ask(
            "nativeChat:readSession",
            vec![request],
            move |desk, page| {
                let reader = desk.readers.get_mut(&own);
                let Some(reader) = reader.filter(|it| it.source == source) else {
                    return;
                };
                reader.reaching_back = false;
                match page {
                    Ok(page) if page["error"].is_null() => reader.take(&page),
                    _ => reader.before = None,
                }
                desk.later(Duration::from_millis(50), move |desk| {
                    desk.reach_back_in_reader(&own);
                });
            },
        );
    }

    /// The conversation, as wide as one likes to read.
    pub(super) fn reader_page(&self, key: &str, width: f64) -> Element {
        let theme = &self.theme;
        let Some(reader) = self.readers.get(key) else {
            return space();
        };
        let told = |sign: Option<&str>, text: &str| {
            let first = sign.map_or_else(
                || spinner(14.0),
                |it| icon(it, 22.0, theme.muted_foreground),
            );
            column([first, words(text, 13.0, theme.muted_foreground).lines(4)])
                .gap(8.0)
                .align(Align::Center)
                .justify(Align::Center)
        };
        if let Some(trouble) = &reader.trouble {
            return told(Some("doc.questionmark"), trouble).name("reader trouble");
        }
        if !reader.known {
            return told(None, self.say("正在读取对话…", "Reading the conversation…"));
        }
        if reader.book.borrow().journal.items.is_empty() {
            let said = self.say("这里没有可以显示的内容", "There is nothing to show here");
            return told(Some("text.bubble"), said).name("reader empty");
        }
        let rows = {
            let mut book = reader.book.borrow_mut();
            let counts = book.parts();
            rows::rows(&book.journal.items, &book.open, false, |at| counts[at])
        };
        let found = reader.find_at.and_then(|at| reader.found.get(at));
        let marked = found.and_then(|(id, part, _)| {
            let book = reader.book.borrow();
            let is_it = |at: usize| book.journal.items[at].id == *id;
            rows.iter().position(|it| match it {
                rows::Row::User(at) => is_it(*at),
                rows::Row::Answer {
                    item, part: own, ..
                } => is_it(*item) && own == part,
                _ => false,
            })
        });
        let keys: Vec<String> = {
            let book = reader.book.borrow();
            rows.iter().map(|it| it.key(&book.journal.items)).collect()
        };
        let count = rows.len();
        let needle = self
            .find
            .as_ref()
            .filter(|f| f.leaf == key && !f.text.trim().is_empty())
            .map(|f| f.text.clone());
        let page = Page {
            icons: Rc::clone(&self.icons),
            theme: theme.clone(),
            chinese: self.chinese,
            chat: format!("{READER}{key}"),
            agent: reader.source.agent.clone(),
            root: reader.source.folder.clone(),
            remote: self.here().is_some_and(|h| h.host.is_some()),
            gh_source: self.current_gh_source(),
            is_live: false,
            is_global: false,
            in_plan_mode: false,
            working: false,
            latest_plan: None,
            show_turn_diff_summary: self.settings["nativeChatTurnDiffSummary"] != false,
            chat_names: Rc::default(),
            model_labels: Rc::new(self.all_model_labels()),
            diagrams: Rc::new(self.diagram_entries_for_theme()),
            turn_ratings: Rc::default(),
            turn_comments: Rc::default(),
            open_comment_turn: None,
            comment_draft: String::new(),
            expanded_compactions: Rc::default(),
            egress_probe: None,
            egress_probing: false,
            latest_turn_id: None,
            look: ChatLook::from_settings(&self.settings, theme),
            width,
            now: now(),
            book: Rc::clone(&reader.book),
            rows,
            helpers: Rc::default(),
            doing: None,
            marked,
            needle,
            active_occ: reader.active_occ,
            offer: self.quoting(super::chat::quotes::plainly),
        };
        let own = key.to_owned();
        let shown = list(List {
            margin: 18.0,
            follow: reader.holds == 0,
            place: Some(Rc::clone(&reader.place)),
            reveal: Some((reader.steps, marked.unwrap_or(END))),
            landing: Landing::Near,
            scrolled: Some(hears(move |desk: &mut Self, to| {
                desk.reader_scrolled(&own, to);
            })),
            ..List::new(
                count,
                RowHeight::About(46.0),
                move |at| keys[at].clone(),
                move |at| page.row(at),
            )
        })
        .name("conversation")
        .key(reader.source.session.clone());
        let mut layers = column([shown]);
        if !reader.at_end {
            let own = key.to_owned();
            layers = layers.with(self.to_the_end(on(move |desk| {
                if let Some(reader) = desk.readers.get_mut(&own) {
                    (reader.steps, reader.at_end) = (reader.steps + 1, true);
                }
            })));
        }
        layers
    }
}
