//! Draws the rows of a conversation. It is asked for those in sight only, whenever they come there.

use gugugaga_kit::element::*;
use gugugaga_kit::markdown::{self, Bit, Block, Line};
use gugugaga_kit::menu::Item as MenuItem;
use gugugaga_kit::prose::{highlight_spans, pieces, Prose, ProseStyle, WrapToggle};
use gugugaga_kit::theme::{Rgba, Theme};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::extras::{
    diagnose_error, extract_reply_choices, extract_turn_deliverables, extract_turn_sources,
    format_tokens, is_compaction_note, TurnComment,
};
use super::helpers::{Helper, Way};
use super::journal::{Body, Cause, Item, Journal, Role, State, Tool, Turn};
use super::pictures::{self, Size as ImageSize};
use super::reply::{self, ReplyTarget};
use super::rows::Row;
use super::tools::{self, Change};
use crate::backend::chat::activity::COMPACTING;
use crate::backend::local_time;
use crate::desk::agents::Start;
use crate::desk::brought::FileIcons;
use crate::desk::editor::DiagramEntry;
use crate::desk::link_scan::{scan_chat_prose, scan_inline_code_path, LinkKind};
use crate::desk::parts::*;

pub const TEXT: f64 = 13.0;
const SMALL: f64 = 12.0;

/// Typography and contrast preferences derived from `nativeChatAppearance`.
#[derive(Clone, Debug)]
pub struct ChatLook {
    pub text_size: f64,
    pub code_size: f64,
    pub line_height: f64,
    pub max_width: f64,
    pub foreground: Rgba,
}

impl Default for ChatLook {
    fn default() -> Self {
        Self {
            text_size: TEXT,
            code_size: 12.0,
            line_height: 20.0 / 13.0,
            max_width: 736.0,
            foreground: Rgba::hex(0xffffff),
        }
    }
}

impl ChatLook {
    /// The reading column responds to the pane, including while dragging a split.
    /// Comfortable and Wide keep their ordering even on an ultra-wide display.
    pub fn column_width(&self, across: f64) -> f64 {
        let available = (across - if across < 460.0 { 28.0 } else { 48.0 }).max(80.0);
        let cap = if self.max_width <= 736.0 {
            (across * 0.84 - 48.0).clamp(self.max_width, 1272.0)
        } else if self.max_width <= 960.0 {
            (across * 0.94 - 48.0).clamp(self.max_width, 1584.0)
        } else {
            available
        };
        cap.min(available).floor()
    }

    pub fn from_settings(settings: &Value, theme: &Theme) -> Self {
        let app = &settings["nativeChatAppearance"];
        let match_term = app["matchTerminalInterface"] == true;
        let term_size = settings["terminalFontSize"]
            .as_f64()
            .unwrap_or(14.0)
            .clamp(8.0, 32.0);
        let text_size = if match_term {
            term_size
        } else {
            app["fontSize"].as_f64().unwrap_or(13.0).clamp(12.0, 28.0)
        };
        let code_size = if match_term {
            term_size
        } else {
            app["codeFontSize"]
                .as_f64()
                .unwrap_or(12.0)
                .clamp(10.0, 24.0)
        };
        let raw_lh = app["lineHeight"].as_f64().unwrap_or(1.5).clamp(1.2, 2.2);
        let line_height = if (raw_lh - 1.5).abs() < 0.01 {
            20.0 / 13.0
        } else {
            raw_lh
        };
        let max_width = match app["width"].as_str() {
            Some("wide") => 960.0,
            Some("full") => 4000.0,
            _ => 736.0,
        };
        let contrast = if match_term {
            100.0
        } else {
            app["contrast"].as_f64().unwrap_or(100.0).clamp(50.0, 150.0)
        };
        let low = if theme.dark { 56.0 } else { 64.0 };
        let pct = if contrast >= 100.0 {
            88.0 + (contrast - 100.0) * 12.0 / 50.0
        } else {
            88.0 - (100.0 - contrast) * (88.0 - low) / 50.0
        };
        let mix = (pct / 100.0).clamp(0.4, 1.0);
        let fg = theme.foreground.rgb;
        let bg = theme.background.rgb;
        let ch = |a: u8, b: u8| (f64::from(a) * mix + f64::from(b) * (1.0 - mix)).round() as u8;
        let foreground = Rgba {
            rgb: gugugaga_kit::theme::Rgb(ch(fg.0, bg.0), ch(fg.1, bg.1), ch(fg.2, bg.2)),
            alpha: 1.0,
        };
        Self {
            text_size,
            code_size,
            line_height,
            max_width,
            foreground,
        }
    }
}
/// Longer output is cut short until the user wants to see all of it.
const MOST_LINES: usize = 24;
const LONGEST_LINE: usize = 1200;
/// Of what the user wrote.
const MOST_WRITTEN: usize = 16;

const INCREMENTAL_MIN: usize = 2048;
const INCREMENTAL_TAIL_KEEP: usize = 512;

struct CachedProse {
    full_len: usize,
    full: Rc<Vec<Block>>,
    prefix: String,
    prefix_blocks: Vec<Block>,
}

/// Finds a top-level `\n\n` boundary safely outside fenced code blocks, display math blocks,
/// lists, blockquotes, and tables so parsing prefix and tail separately matches full parsing.
fn find_safe_markdown_split(text: &str) -> Option<usize> {
    let limit = text.len().saturating_sub(INCREMENTAL_TAIL_KEEP);
    if limit == 0 {
        return None;
    }
    let mut fence: Option<(u8, usize)> = None;
    let mut math_open = false;
    let mut pos = 0usize;
    let mut safe = None;
    let mut prev_blank = false;

    while pos < text.len() {
        let end = text[pos..]
            .find('\n')
            .map_or(text.len(), |rel| pos + rel + 1);
        let line = text[pos..end].trim_end_matches(['\r', '\n']);
        let trimmed = line.trim_start();
        let leading = line.len() - trimmed.len();
        let is_blank = trimmed.is_empty();

        if let Some((fc, flen)) = fence {
            if leading <= 3 {
                let count = trimmed.bytes().take_while(|b| *b == fc).count();
                if count >= flen && trimmed[count..].trim().is_empty() {
                    fence = None;
                }
            }
            prev_blank = false;
            pos = end;
            continue;
        }

        if math_open {
            if leading <= 3 && trimmed.starts_with("$$") {
                math_open = false;
            }
            prev_blank = false;
            pos = end;
            continue;
        }

        if prev_blank && !is_blank && pos <= limit && is_safe_block_start(line) {
            safe = Some(pos);
        }

        if !is_blank && leading <= 3 {
            let first = trimmed.as_bytes()[0];
            if first == b'`' || first == b'~' {
                let count = trimmed.bytes().take_while(|b| *b == first).count();
                if count >= 3 {
                    fence = Some((first, count));
                }
            } else if trimmed == "$$" {
                math_open = true;
            }
        }
        prev_blank = is_blank;
        pos = end;
    }
    safe
}

fn is_safe_block_start(line: &str) -> bool {
    let Some(first) = line.as_bytes().first().copied() else {
        return false;
    };
    if matches!(
        first,
        b' ' | b'\t' | b'>' | b'|' | b'-' | b'*' | b'+' | b'=' | b'~' | b'[' | b':'
    ) {
        return false;
    }
    if first.is_ascii_digit() {
        let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
        if rest.starts_with('.') || rest.starts_with(')') {
            return false;
        }
    }
    true
}

fn join_prose_blocks(mut prefix_blocks: Vec<Block>, tail_blocks: Vec<Block>) -> Vec<Block> {
    // Inspect before removing either boundary. Popping a code block, diagram or
    // picture in a failed pattern match used to discard both it and the tail's first block.
    if matches!(prefix_blocks.last(), Some(Block::Text(_)))
        && matches!(tail_blocks.first(), Some(Block::Text(_)))
    {
        let mut tail = tail_blocks.into_iter();
        if let (Some(Block::Text(mut head)), Some(Block::Text(next))) =
            (prefix_blocks.pop(), tail.next())
        {
            head.extend(next);
            prefix_blocks.extend(pieces(vec![Block::Text(head)]));
        }
        prefix_blocks.extend(tail);
    } else {
        prefix_blocks.extend(tail_blocks);
    }
    prefix_blocks
}

fn parse_markdown_incremental(cached: Option<CachedProse>, text: &str) -> CachedProse {
    let allow_incremental = text.len() > INCREMENTAL_MIN
        && !text.contains("]:")
        && !text.contains("[ ]")
        && !text.contains("[x]")
        && !text.contains("[X]");
    if !allow_incremental {
        return CachedProse {
            full_len: text.len(),
            full: Rc::new(pieces(markdown::parse_chat(text))),
            prefix: String::new(),
            prefix_blocks: Vec::new(),
        };
    }

    if let Some(mut prev) = cached {
        if !prev.prefix.is_empty() && text.starts_with(&prev.prefix) {
            let tail = &text[prev.prefix.len()..];
            if tail.len() > INCREMENTAL_MIN {
                if let Some(rel) = find_safe_markdown_split(tail) {
                    let abs = prev.prefix.len() + rel;
                    let more_prefix = &tail[..rel];
                    let more_blocks = pieces(markdown::parse_chat(more_prefix));
                    prev.prefix_blocks = join_prose_blocks(prev.prefix_blocks, more_blocks);
                    prev.prefix = text[..abs].to_owned();
                }
            }
            let rest_blocks = pieces(markdown::parse_chat(&text[prev.prefix.len()..]));
            let merged = join_prose_blocks(prev.prefix_blocks.clone(), rest_blocks);
            prev.full_len = text.len();
            prev.full = Rc::new(merged);
            return prev;
        }
    }

    if let Some(split) = find_safe_markdown_split(text) {
        let prefix = text[..split].to_owned();
        let prefix_blocks = pieces(markdown::parse_chat(&prefix));
        let tail_blocks = pieces(markdown::parse_chat(&text[split..]));
        let merged = join_prose_blocks(prefix_blocks.clone(), tail_blocks);
        return CachedProse {
            full_len: text.len(),
            full: Rc::new(merged),
            prefix,
            prefix_blocks,
        };
    }

    CachedProse {
        full_len: text.len(),
        full: Rc::new(pieces(markdown::parse_chat(text))),
        prefix: String::new(),
        prefix_blocks: Vec::new(),
    }
}

type Prepared = (Rc<Vec<Row>>, Rc<dyn Fn(usize) -> String>);

/// The virtual rows change with the journal, folding or prompts, not on every
/// blink of the cursor, resize, menu hover or composer keystroke.
struct Layout {
    count: usize,
    helpers: bool,
    waiting: bool,
    open: HashSet<String>,
    prepared: Prepared,
}

/// What is kept of a chat to draw it.
#[derive(Default)]
pub struct Book {
    pub journal: Journal,
    /// What the user unfolded, and what they want to see all of.
    pub open: HashSet<String>,
    pub whole: HashSet<String>,
    /// Code blocks with line wrap toggled on (in memory only).
    pub wrapped: HashSet<String>,
    /// Answers taken apart, with incremental prefix cache for streaming updates.
    prose: HashMap<String, CachedProse>,
    layout: Option<Layout>,
    pub(super) overview: std::cell::OnceCell<super::overview::SessionStats>,
    /// Cached local path existence checks for auto-linking (`path -> exists`).
    exists_cache: HashMap<String, bool>,
    /// Messages that did not reach the agent, and why.
    pub refused: HashMap<String, String>,
}

impl Book {
    pub fn blocks(&mut self, at: usize) -> Rc<Vec<Block>> {
        let item = &self.journal.items[at];
        let Body::Said { text, images, .. } = &item.body else {
            return Rc::default();
        };
        if let Some(known) = self.prose.get(&item.id) {
            if known.full_len == text.len() {
                return Rc::clone(&known.full);
            }
        }
        let prev = self.prose.remove(&item.id);
        let mut entry = parse_markdown_incremental(prev, text);
        for path in images {
            if !entry
                .full
                .iter()
                .any(|b| matches!(b, Block::Picture {address,..} if address==path))
            {
                Rc::make_mut(&mut entry.full).push(Block::Picture {
                    address: path.clone(),
                    about: String::new(),
                });
            }
        }
        let full = Rc::clone(&entry.full);
        self.prose.insert(item.id.clone(), entry);
        full
    }

    /// A growing answer rarely changes how many virtual rows are needed. Reparse
    /// just the tail and keep the row map if the visible structure did not change.
    pub(super) fn receive(&mut self, batch: &Value, snapshot: bool) -> bool {
        let changes = batch["items"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        if snapshot || changes.iter().any(|item| item["body"]["kind"] != "message") {
            self.overview.take();
        }
        let single_delta = changes.first().filter(|entry| {
            let body = &entry["body"];
            !snapshot
                && changes.len() == 1
                && self.layout.is_some()
                && body["role"] == "assistant"
                && body["kind"] == "message"
                && body["blocks"]
                    .as_array()
                    .is_some_and(|b| b.len() == 1 && b[0]["type"] == "text")
        });
        let tail = single_delta.and_then(|entry| {
            let it = self.journal.items.last()?;
            if entry["itemId"] != it.id
                || it.helper.is_some()
                || !self.journal.is_running(it.turn.as_deref()?)
            {
                return None;
            }
            match &it.body {
                Body::Said {
                    role: Role::Agent,
                    images,
                    ..
                } if images.is_empty() => self.prose.get(&it.id).map(|parsed| parsed.full.len()),
                _ => None,
            }
        });
        for item in changes {
            let Some(id) = item["itemId"].as_str() else {
                continue;
            };
            if let Some(parsed) = self.prose.get(id) {
                let length = item["body"]["blocks"][0]["text"]
                    .as_str()
                    .map_or(0, str::len);
                if length <= parsed.full_len {
                    self.prose.remove(id);
                }
            }
        }
        let complete = if snapshot {
            self.journal.open(batch);
            true
        } else {
            self.journal.take(batch)
        };
        if !complete
            || snapshot
            || (!changes.is_empty()
                && !tail.is_some_and(|n| self.blocks(self.journal.items.len() - 1).len() == n))
        {
            self.layout = None;
        }
        complete
    }

    pub(in crate::desk) fn prepared(&mut self, helpers: bool, waiting: bool) -> Prepared {
        let count = self.journal.items.len();
        if let Some(it) = &self.layout {
            if it.count == count
                && it.helpers == helpers
                && it.waiting == waiting
                && it.open == self.open
            {
                return it.prepared.clone();
            }
        }
        let counts = self.parts();
        let mut rows = super::rows::rows(&self.journal.items, &self.open, helpers, |at| counts[at]);
        if waiting {
            rows.retain(|r| *r != Row::Busy);
        }
        let keys: Vec<_> = rows.iter().map(|it| it.key(&self.journal.items)).collect();
        let prepared: Prepared = (Rc::new(rows), Rc::new(move |at| keys[at].clone()));
        self.layout = Some(Layout {
            count,
            helpers,
            waiting,
            open: self.open.clone(),
            prepared: prepared.clone(),
        });
        prepared
    }

    pub(in crate::desk) fn replace_history(&mut self, journal: Journal) {
        self.overview.take();
        self.layout = None;
        self.prose
            .retain(|id, _| match (self.journal.get(id), journal.get(id)) {
                (Some(old), Some(new)) => old.body == new.body,
                _ => false,
            });
        self.journal = journal;
    }

    /// Of how many parts each answer is, and 0 for everything else.
    pub fn parts(&mut self) -> Vec<usize> {
        let mut counts = vec![0; self.journal.items.len()];
        for (at, count) in counts.iter_mut().enumerate() {
            if is_answer(&self.journal.items[at]) {
                *count = self.blocks(at).len();
            }
        }
        counts
    }

    pub fn path_exists(&mut self, root: &str, raw: &str, remote: bool) -> bool {
        if remote || raw.starts_with("//") || raw.starts_with("\\\\") {
            return false;
        }
        let abs = resolve_chat_path(root, raw);
        if let Some(&ok) = self.exists_cache.get(&abs) {
            return ok;
        }
        if self.exists_cache.len() >= 1024 {
            self.exists_cache.clear();
        }
        let ok = std::path::Path::new(&abs).exists();
        self.exists_cache.insert(abs, ok);
        ok
    }

    /// Lets go of all that is only needed while it is shown, and of what was said too unless the
    /// user is in the middle of it.
    pub fn close(&mut self, keeps: bool) {
        if !keeps {
            self.journal = Journal::default();
        }
        self.layout = None;
        self.overview.take();
        self.prose.clear();
        self.exists_cache.clear();
    }
}

fn resolve_chat_path(root: &str, raw: &str) -> String {
    if raw.starts_with("~/") || raw.starts_with("~\\") {
        return crate::platform::expand_tilde_str(raw);
    }
    if std::path::Path::new(raw).is_absolute() {
        return raw.to_owned();
    }
    let clean = raw
        .strip_prefix("./")
        .or_else(|| raw.strip_prefix(".\\"))
        .unwrap_or(raw);
    let direct = format!("{}/{}", root.trim_end_matches(['/', '\\']), clean);
    if std::path::Path::new(&direct).exists() {
        return direct;
    }
    // If path starts with the workspace folder name itself (e.g. `myrepo/src/a.rs`), try stripping it.
    if !clean.contains("..") {
        if let Some(folder_name) = root.trim_end_matches('/').rsplit('/').next() {
            if let Some(rest) = clean
                .strip_prefix(folder_name)
                .and_then(|r| r.strip_prefix('/'))
            {
                let alt = format!("{}/{}", root.trim_end_matches('/'), rest);
                if std::path::Path::new(&alt).exists() {
                    return alt;
                }
            }
        }
    }
    direct
}

fn autolink_bits(
    bits: &[Bit],
    book: &mut Book,
    root: &str,
    remote: bool,
    gh_source: Option<&(String, String, String)>,
    allow_files: bool,
    allow_github: bool,
) -> Vec<Bit> {
    let mut out = Vec::with_capacity(bits.len());
    for bit in bits {
        if bit.link.is_some() {
            out.push(bit.clone());
            continue;
        }
        if bit.code {
            if allow_files {
                if let Some(found) = scan_inline_code_path(&bit.text) {
                    if let LinkKind::File {
                        path, line, column, ..
                    } = found.kind
                    {
                        if book.path_exists(root, &path, remote) {
                            let mut target = resolve_chat_path(root, &path);
                            if let Some(l) = line {
                                target.push_str(&format!(":{l}"));
                                if let Some(c) = column {
                                    target.push_str(&format!(":{c}"));
                                }
                            }
                            let mut linked_bit = bit.clone();
                            linked_bit.link = Some(target);
                            out.push(linked_bit);
                            continue;
                        }
                    }
                }
            }
            out.push(bit.clone());
            continue;
        }
        let found = scan_chat_prose(&bit.text, allow_files, allow_github);
        if found.is_empty() {
            out.push(bit.clone());
            continue;
        }
        let mut cursor = 0usize;
        for f in found {
            if f.start < cursor {
                continue;
            }
            let target = match f.kind {
                LinkKind::Web(url) => Some(url),
                LinkKind::Terminal(handle) => Some(format!("gugugaga-term://{handle}")),
                LinkKind::GithubRef {
                    owner,
                    repo,
                    number,
                } => match (owner, repo, gh_source) {
                    (Some(o), Some(r), src) => {
                        let host = src.map_or("github.com", |s| s.0.as_str());
                        Some(format!("https://{host}/{o}/{r}/issues/{number}"))
                    }
                    (None, None, Some((host, o, r))) => {
                        Some(format!("https://{host}/{o}/{r}/issues/{number}"))
                    }
                    _ => None,
                },
                LinkKind::File {
                    path, line, column, ..
                } => {
                    if book.path_exists(root, &path, remote) {
                        let mut full = resolve_chat_path(root, &path);
                        if let Some(l) = line {
                            full.push_str(&format!(":{l}"));
                            if let Some(c) = column {
                                full.push_str(&format!(":{c}"));
                            }
                        }
                        Some(full)
                    } else {
                        None
                    }
                }
            };
            let Some(target) = target else {
                continue;
            };
            if f.start > cursor {
                let mut before = bit.clone();
                before.text = bit.text[cursor..f.start].to_owned();
                out.push(before);
            }
            let mut linked_bit = bit.clone();
            linked_bit.text = bit.text[f.start..f.end].to_owned();
            linked_bit.link = Some(target);
            out.push(linked_bit);
            cursor = f.end;
        }
        if cursor < bit.text.len() {
            let mut after = bit.clone();
            after.text = bit.text[cursor..].to_owned();
            out.push(after);
        }
    }
    out
}

fn autolink_block(
    block: &Block,
    book: &mut Book,
    root: &str,
    remote: bool,
    gh_source: Option<&(String, String, String)>,
) -> Block {
    match block {
        Block::Text(lines) => Block::Text(
            lines
                .iter()
                .map(|l| Line {
                    bits: autolink_bits(&l.bits, book, root, remote, gh_source, true, true),
                    ..l.clone()
                })
                .collect(),
        ),
        Block::Quote(inner) => Block::Quote(
            inner
                .iter()
                .map(|b| autolink_block(b, book, root, remote, gh_source))
                .collect(),
        ),
        Block::Table { aligns, rows } => Block::Table {
            aligns: aligns.clone(),
            rows: rows
                .iter()
                .map(|r| {
                    r.iter()
                        .map(|cell| autolink_bits(cell, book, root, remote, gh_source, true, true))
                        .collect()
                })
                .collect(),
        },
        other => other.clone(),
    }
}

pub struct Page {
    pub theme: Theme,
    pub icons: Rc<FileIcons>,
    pub chinese: bool,
    pub chat: String,
    pub agent: String,
    /// The folder of the workspace.
    pub root: String,
    /// True when the workspace is on an SSH host (disables local `std::path::exists` checks).
    pub remote: bool,
    pub(in crate::desk) pictures: pictures::Pictures,
    pub(in crate::desk) picture_host: Option<String>,
    /// Default GitHub issue source `(host, owner, repo)` for `#123` links.
    pub gh_source: Option<(String, String, String)>,
    /// True for a live structured chat (enables Reply, Hand-off, Continue in terminal, etc.).
    pub is_live: bool,
    pub is_global: bool,
    /// True when the chat is currently in Plan Mode (`interactionMode == "plan"`).
    pub in_plan_mode: bool,
    /// True while a turn is running in this chat.
    pub working: bool,
    /// Item ID of the latest plan document card in this chat (shows "Approve & Implement" action).
    pub latest_plan: Option<String>,
    pub show_turn_diff_summary: bool,
    /// Live session titles keyed by `chat_id` for cross-session provenance links.
    pub chat_names: Rc<HashMap<String, String>>,
    /// Friendly model display labels keyed by `"agent::model_id"` or `"model_id"`.
    pub model_labels: Rc<HashMap<String, String>>,
    /// Pre-rendered Mermaid & KaTeX diagram images keyed by `("mermaid"|"katex", source)`.
    pub diagrams: Rc<HashMap<(String, String), DiagramEntry>>,
    /// Per-turn user rating (`1` = up, `-1` = down).
    pub turn_ratings: Rc<HashMap<String, i8>>,
    /// Per-turn inline side comments (`chatComment`).
    pub turn_comments: Rc<HashMap<String, Vec<TurnComment>>>,
    pub open_comment_turn: Option<String>,
    pub comment_draft: String,
    /// Compaction summary note IDs expanded by the user.
    pub expanded_compactions: Rc<HashSet<String>>,
    /// Cached live egress diagnostic probe result (`net:diagnoseEgress`).
    pub egress_probe: Option<Value>,
    pub egress_probing: bool,
    /// Latest completed turn ID (for rendering interactive reply choice chips).
    pub latest_turn_id: Option<String>,
    /// Typography & contrast settings.
    pub look: ChatLook,
    /// How wide what one reads is.
    pub width: f64,
    pub now: u64,
    pub book: Rc<RefCell<Book>>,
    pub rows: Rc<Vec<Row>>,
    /// The helpers that can be looked at.
    pub helpers: Rc<Vec<Helper>>,
    /// What the agent thinks about right now, if it tells.
    pub doing: Option<String>,
    /// The one with a text that is looked for (row index).
    pub marked: Option<usize>,
    /// Search term for word-level highlighting.
    pub needle: Option<String>,
    /// Active hit occurrence index within `marked` row.
    pub active_occ: Option<usize>,
    /// What can be done with words somebody selects.
    pub offer: Offer,
}

/// What keeps an agent waiting that works: a service that is to be asked again, a long conversation
/// that is made shorter, or a long silence. None when it is just at work.
pub fn holdup(activity: &Value, now: u64, chinese: bool) -> Option<String> {
    let say = |zh, en| if chinese { zh } else { en };
    let retry = &activity["retry"];
    if !retry.is_object() {
        let text = activity["text"].as_str()?;
        if text == COMPACTING {
            return Some(
                say(
                    "对话太长，正在压缩…",
                    "The conversation is long, and being made shorter…",
                )
                .into(),
            );
        }
        // The backend has this one in Chinese only.
        let silent = text.strip_prefix("已等待 ")?;
        let seconds = silent.split(' ').next()?;
        return Some(if chinese {
            text.to_owned()
        } else {
            format!("Nothing came for {seconds} seconds. It may be thinking hard; stop it if this goes on")
        });
    }
    let mut told = String::from(match retry["kind"].as_str() {
        Some("rate_limited") => say("请求太频繁", "Too many requests"),
        Some("connection_error") => say("连不上服务", "Connection problem"),
        Some("server_error") => say("服务繁忙", "The service is busy"),
        _ => say("服务暂时出错", "Temporary error"),
    });
    if let Some(status) = retry["httpStatus"].as_u64() {
        told += &format!(" (HTTP {status})");
    }
    let left = retry["retryAt"].as_u64().unwrap_or(0).saturating_sub(now);
    told += &match left.div_ceil(1000) {
        0 => say("，正在重试", ", trying again").to_owned(),
        left if chinese => format!("，{left} 秒后重试"),
        left => format!(", trying again in {left}s"),
    };
    let count = (retry["attempt"].as_u64(), retry["maxAttempts"].as_u64());
    if let (Some(attempt), Some(most)) = count {
        told += &if chinese {
            format!("（第 {attempt} 次，最多 {most} 次）")
        } else {
            format!(" ({attempt} of {most})")
        };
    }
    Some(told)
}

/// Whether an agent failed to start because its executable or working directory was missing.
fn wants_agent_setup(text: &str) -> bool {
    let low = text.to_lowercase();
    let signs = [
        "executable not found",
        "working directory not found",
        "no such file or directory",
        "os error 2",
        "command not found",
        "cannot find the file",
    ];
    signs.iter().any(|it| low.contains(it))
}

/// Whether an agent does nothing because nobody is signed in to it. Each has its own words for that.
fn wants_sign_in(text: &str) -> bool {
    let text = text.to_lowercase();
    let signs = [
        "api key",
        "logged in",
        "log in",
        "/login",
        "sign in",
        "signed in",
        "authenticat",
        "unauthorized",
        "credentials",
    ];
    signs.iter().any(|it| text.contains(it))
}

/// How a helper stands.
pub fn way_sign(theme: &Theme, way: Way, size: f64) -> Element {
    match way {
        Way::Works => spinner(size),
        Way::Done => icon("checkmark.circle", size, theme.success),
        Way::Failed => icon("xmark.circle", size, theme.destructive),
        Way::Stopped => icon("minus.circle", size, theme.muted_foreground),
    }
}

/// How long something took, in the two largest units.
pub fn duration(chinese: bool, milliseconds: u64) -> String {
    let seconds = milliseconds / 1000;
    let (hours, minutes, rest) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    let parts = match (hours, minutes) {
        (0, 0) => [(rest, "秒", "s"), (0, "", "")],
        (0, _) => [(minutes, "分", "m"), (rest, "秒", "s")],
        _ => [(hours, "小时", "h"), (minutes, "分", "m")],
    };
    let told = parts
        .iter()
        .enumerate()
        .filter(|(at, it)| *at == 0 || it.0 > 0);
    let told = told.map(|(_, (count, zh, en))| {
        if chinese {
            format!("{count} {zh}")
        } else {
            format!("{count}{en}")
        }
    });
    told.collect::<Vec<_>>().join(" ")
}

/// When something was: clock for today, Yesterday + clock, month/day + clock, or with year.
pub fn moment(chinese: bool, at: u64, now: u64) -> String {
    let (then, today) = (local_time(at), local_time(now));
    let clock = format!("{}:{:02}", then.tm_hour, then.tm_min);
    if (then.tm_year, then.tm_yday) == (today.tm_year, today.tm_yday) {
        return clock;
    }
    let yday = local_time(now.saturating_sub(86_400_000));
    if (then.tm_year, then.tm_yday) == (yday.tm_year, yday.tm_yday) {
        return if chinese {
            format!("昨天 {clock}")
        } else {
            format!("Yesterday {clock}")
        };
    }
    let (year, month, day) = (then.tm_year + 1900, then.tm_mon + 1, then.tm_mday);
    if then.tm_year == today.tm_year {
        if chinese {
            format!("{month}月{day}日 {clock}")
        } else {
            format!("{month}/{day} {clock}")
        }
    } else if chinese {
        format!("{year}年{month}月{day}日 {clock}")
    } else {
        format!("{year}/{month}/{day} {clock}")
    }
}

/// Full date and time with seconds, used as the timestamp tooltip.
pub fn moment_full(at: u64) -> String {
    let t = local_time(at);
    format!(
        "{}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.tm_year + 1900,
        t.tm_mon + 1,
        t.tm_mday,
        t.tm_hour,
        t.tm_min,
        t.tm_sec
    )
}

/// The beginning of a long text, and how many lines all of it has.
fn beginning(text: &str, lines: usize) -> (String, Option<usize>) {
    let count = text.lines().count();
    let short = |line: &str| match line.char_indices().nth(LONGEST_LINE) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_owned(),
    };
    let shown: Vec<String> = text.lines().take(lines).map(short).collect();
    (shown.join("\n"), (count > lines).then_some(count))
}

impl Page {
    pub(super) fn say(&self, chinese: &'static str, english: &'static str) -> &'static str {
        if self.chinese {
            chinese
        } else {
            english
        }
    }

    fn quiet(&self, text: impl Into<String>) -> Element {
        words(text, SMALL + 0.5, self.theme.muted_foreground)
    }

    fn prose_style(&self, row_idx: usize) -> ProseStyle {
        ProseStyle {
            line_height: self.look.line_height,
            code_size: self.look.code_size,
            max_width: self.width,
            foreground: Some(self.look.foreground),
            needle: self.needle.clone(),
            active_hit: if self.marked == Some(row_idx) {
                self.active_occ
            } else {
                None
            },
        }
    }

    fn message_menu(
        &self,
        message_id: String,
        user_reply: Option<ReplyTarget>,
        code_part: Option<usize>,
    ) -> Rc<dyn Fn(Pointed) -> Vec<MenuItem>> {
        let chat = self.chat.clone();
        let is_live = self.is_live;
        let is_global = self.is_global;
        let chinese = self.chinese;
        let journal = Rc::downgrade(&self.book);
        let agent = self.agent.clone();
        // Only fetch the full message and code on right-click. A long streamed
        // answer can have dozens of visible blocks sharing the very same text.
        Rc::new(move |pointed: Pointed| {
            let say = |zh: &'static str, en: &'static str| if chinese { zh } else { en };
            let mut items: Vec<MenuItem> = Vec::new();
            if let Some(sel) = pointed.selected.filter(|s| !s.text.trim().is_empty()) {
                let txt = sel.text.clone();
                items.push(
                    item(say("复制", "Copy"), move |_| {
                        gugugaga_kit::clipboard::write(&txt);
                    })
                    .symbol("doc.on.doc")
                    .shortcut(crate::desk::keys::shortcut("Mod+C"))
                    .into(),
                );
                let quote_txt = sel.text.trim_end().to_owned();
                items.push(
                    item(say("添加到聊天", "Add to chat"), move |desk| {
                        desk.quote_to_agent(super::quotes::Quote {
                            text: quote_txt.clone(),
                            source: String::new(),
                            language: None,
                        });
                    })
                    .symbol("text.quote")
                    .shortcut(crate::desk::keys::shortcut("Mod+Shift+L"))
                    .into(),
                );
            }
            if let Some(link) = pointed.link {
                let (l1, l2, c_id) = (link.clone(), link.clone(), chat.clone());
                let is_web = link.contains("://") && !link.starts_with("file://")
                    || link.starts_with("mailto:");
                items.push(
                    item(
                        if is_web {
                            say("打开链接", "Open link")
                        } else {
                            say("打开文件", "Open file")
                        },
                        move |desk| desk.follow_link(&c_id, &l1),
                    )
                    .symbol(if is_web { "globe" } else { "doc.text" })
                    .into(),
                );
                items.push(
                    item(
                        if is_web {
                            say("复制链接", "Copy link")
                        } else {
                            say("复制路径", "Copy Path")
                        },
                        move |desk| {
                            gugugaga_kit::clipboard::write(&l2);
                            let msg = desk.say("已复制", "Copied").to_owned();
                            desk.tell(msg, None);
                        },
                    )
                    .symbol("doc.on.doc")
                    .into(),
                );
            }
            let mut reply_target = user_reply.clone();
            if let Some(book) = journal.upgrade() {
                let mut book = book.borrow_mut();
                if let Some((at, part)) = code_part.and_then(|part| {
                    let at = book
                        .journal
                        .items
                        .iter()
                        .position(|it| it.id == message_id)?;
                    Some((at, part))
                }) {
                    if let Some(Block::Code { text, .. }) = book.blocks(at).get(part) {
                        let code = text.trim_end_matches('\n').to_owned();
                        items.push(
                            item(say("复制代码", "Copy code"), move |desk| {
                                gugugaga_kit::clipboard::write(&code);
                                desk.tell(desk.say("已复制", "Copied").to_owned(), None);
                            })
                            .symbol("chevron.left.forwardslash.chevron.right")
                            .into(),
                        );
                    }
                }
                if let Some(Body::Said { role, text, .. }) =
                    book.journal.get(&message_id).map(|it| &it.body)
                {
                    if *role == Role::Agent && !text.trim().is_empty() {
                        reply_target = Some(ReplyTarget {
                            item_id: message_id.clone(),
                            author: crate::desk::agents::name(&agent),
                            is_user: false,
                            excerpt: reply::excerpt_of(text),
                        });
                    }
                    let m = text.clone();
                    items.push(
                        item(say("复制消息", "Copy message"), move |desk| {
                            gugugaga_kit::clipboard::write(&m);
                            desk.tell(desk.say("已复制", "Copied").to_owned(), None);
                        })
                        .symbol("doc.on.doc")
                        .into(),
                    );
                }
            }
            if is_live {
                if let Some(target) = &reply_target {
                    let (c_id, t) = (chat.clone(), target.clone());
                    items.push(
                        item(say("回复", "Reply"), move |desk| {
                            desk.reply_to_message(&c_id, t.clone());
                        })
                        .symbol("arrowshape.turn.up.left")
                        .into(),
                    );
                }
            }
            if !items.is_empty() {
                items.push(MenuItem::Line);
            }
            items.push(
                item(say("在聊天中查找", "Find in chat"), |desk| {
                    desk.open_find()
                })
                .symbol("magnifyingglass")
                .shortcut(crate::desk::keys::shortcut("Mod+F"))
                .into(),
            );
            if is_live {
                let c_ctx = chat.clone();
                items.push(
                    item(say("复制上下文", "Copy Context"), move |desk| {
                        desk.copy_chat_context(&c_ctx);
                    })
                    .symbol("doc.on.clipboard")
                    .into(),
                );
                let c_ho = chat.clone();
                items.push(
                    item(say("交接给智能体", "Hand off to agent"), move |desk| {
                        desk.open_chat_handoff(&c_ho);
                    })
                    .symbol("arrow.right.arrow.left")
                    .into(),
                );
                let c_term = chat.clone();
                items.push(
                    item(
                        say("在终端中继续", "Continue in terminal"),
                        move |desk| {
                            desk.continue_chat_in_terminal(&c_term);
                        },
                    )
                    .symbol("terminal")
                    .into(),
                );
                if !is_global {
                    items.push(MenuItem::Line);
                    items.push(
                        item(say("向右拆分", "Split Right"), |desk| {
                            desk.split_pane("vertical");
                        })
                        .symbol("rectangle.split.2x1")
                        .shortcut(crate::desk::keys::shortcut("Mod+D"))
                        .into(),
                    );
                    items.push(
                        item(say("向下拆分", "Split Down"), |desk| {
                            desk.split_pane("horizontal");
                        })
                        .symbol("rectangle.split.1x2")
                        .shortcut(crate::desk::keys::shortcut("Mod+Shift+D"))
                        .into(),
                    );
                }
                items.push(MenuItem::Line);
                let c_sid = chat.clone();
                items.push(
                    item(say("复制会话 ID", "Copy Session ID"), move |desk| {
                        desk.copy_chat_provider_session_id(&c_sid);
                    })
                    .symbol("number")
                    .into(),
                );
                let c_ts = chat.clone();
                items.push(
                    item(
                        say("复制 咕咕嘎嘎 会话 ID", "Copy GuguGaga Session ID"),
                        move |desk| {
                            gugugaga_kit::clipboard::write(&format!("gugugaga_session_id:{c_ts}"));
                            let msg = desk
                                .say("已复制 咕咕嘎嘎 会话 ID", "GuguGaga session ID copied")
                                .to_owned();
                            desk.tell(msg, None);
                        },
                    )
                    .symbol("number.square")
                    .into(),
                );
                if !is_global {
                    items.push(MenuItem::Line);
                    items.push(
                        item(say("关闭选项卡", "Close tab"), |desk| {
                            desk.close_current_tab()
                        })
                        .symbol("xmark")
                        .shortcut(crate::desk::keys::shortcut("Mod+W"))
                        .into(),
                    );
                }
            }
            items
        })
    }

    /// Runs `work` with the text and the kind of each block; see [`Prose`].
    fn prose<T>(&self, draw: impl FnOnce(&Prose) -> T) -> T {
        self.prose_with_menu(None, draw)
    }

    fn prose_with_menu<T>(
        &self,
        menu: Option<Rc<dyn Fn(Pointed) -> Vec<MenuItem>>>,
        draw: impl FnOnce(&Prose) -> T,
    ) -> T {
        let follow = {
            let chat = self.chat.clone();
            hears(move |desk, link: String| desk.follow_link(&chat, &link))
        };
        let copy_msg = self.say("已复制", "Copied");
        let diagrams = Rc::clone(&self.diagrams);
        let dark = self.theme.dark;
        let diagram_fn =
            move |kind: &str, src: &str| match diagrams.get(&(kind.to_owned(), src.to_owned())) {
                Some(DiagramEntry::Ready(pic, bytes)) => {
                    let bytes = bytes.clone();
                    let kind = kind.to_owned();
                    let hash = {
                        use std::hash::{Hash, Hasher};
                        let mut h = std::collections::hash_map::DefaultHasher::new();
                        kind.hash(&mut h);
                        src.hash(&mut h);
                        dark.hash(&mut h);
                        h.finish()
                    };
                    let open = on(move |desk| {
                        let p = std::env::temp_dir().join(format!("gugugaga-{kind}-{hash}.png"));
                        if std::fs::write(&p, &bytes).is_ok() {
                            let s = p.to_string_lossy().into_owned();
                            desk.view_picture(&s, vec![s.clone()], None);
                        }
                    });
                    gugugaga_kit::prose::DiagramState::Ready(Rc::clone(pic), open)
                }
                Some(DiagramEntry::Failed(err)) => {
                    gugugaga_kit::prose::DiagramState::Failed(err.clone())
                }
                _ => gugugaga_kit::prose::DiagramState::Loading,
            };
        draw(&Prose {
            theme: &self.theme,
            size: self.look.text_size,
            follow,
            copy: Rc::new(move |text: String| {
                gugugaga_kit::clipboard::write(&text);
                crate::desk::enter(move |desk| desk.tell(copy_msg.into(), None));
            }),
            copy_hint: self.say("复制代码", "Copy code"),
            offer: Some(self.offer.clone()),
            menu,
            more: &|count| self.all_lines(count),
            diagram: Some(&diagram_fn),
            toggle_task: None,
            picture: &|raw| {
                let path = pictures::address(&self.root, raw, self.remote)?;
                self.pictures.thumbnail(path, self.picture_host.clone())
            },
        })
    }

    fn all_lines(&self, count: usize) -> String {
        if self.chinese {
            format!("显示全部 {count} 行")
        } else {
            format!("Show all {count} lines")
        }
    }

    /// Unfolds something, or folds it again.
    fn toggles(&self, what: String) -> Handler<Click> {
        let chat = self.chat.clone();
        on(move |desk| desk.unfold(&chat, &what))
    }

    fn shows_whole(&self, what: String) -> Handler<Click> {
        let chat = self.chat.clone();
        on(move |desk| desk.show_whole(&chat, &what))
    }

    /// Selectable text without any marks of its own (with bare URL auto-linking & find highlights).
    fn plain_with(
        &self,
        text: &str,
        size: f64,
        color: Rgba,
        row_idx: Option<usize>,
        menu: Option<Rc<dyn Fn(Pointed) -> Vec<MenuItem>>>,
    ) -> Element {
        let needle = self.needle.as_deref().filter(|s| !s.trim().is_empty());
        let active_hit = row_idx.and_then(|r| {
            (self.marked == Some(r))
                .then_some(self.active_occ)
                .flatten()
        });
        let active_bg = self.theme.warning.alpha(0.55);
        let other_bg = self.theme.warning.alpha(0.24);
        let lh = (size * self.look.line_height).round();
        let mut seen = 0usize;
        let paragraphs: Vec<Paragraph> = text
            .split('\n')
            .map(|line_text| {
                let urls = scan_chat_prose(line_text, false, false);
                let mut sp = if urls.is_empty() {
                    vec![span(line_text)]
                } else {
                    let mut out = Vec::new();
                    let mut cur = 0;
                    for u in urls {
                        if u.start > cur {
                            out.push(span(&line_text[cur..u.start]));
                        }
                        if let LinkKind::Web(url) = u.kind {
                            let mut s = span(&line_text[u.start..u.end]);
                            s.link = Some(url);
                            out.push(s);
                        } else {
                            out.push(span(&line_text[u.start..u.end]));
                        }
                        cur = u.end;
                    }
                    if cur < line_text.len() {
                        out.push(span(&line_text[cur..]));
                    }
                    out
                };
                if let Some(q) = needle {
                    sp = highlight_spans(sp, q, active_hit, &mut seen, active_bg, other_bg);
                }
                Paragraph::new(sp, size, lh)
            })
            .collect();
        let chat = self.chat.clone();
        rich(Rich {
            paragraphs: Rc::new(paragraphs),
            color,
            links: self.theme.info,
            wraps: true,
            follow: Some(hears(move |desk, link: String| {
                desk.follow_link(&chat, &link)
            })),
            picked: None,
            offer: Some(self.offer.clone()),
            menu,
        })
    }

    fn plain(&self, text: &str, size: f64, color: Rgba) -> Element {
        self.plain_with(text, size, color, None, None)
    }

    pub fn row(&self, at: usize) -> Element {
        let mut book = self.book.borrow_mut();
        let Some(wanted) = self.rows.get(at) else {
            return space();
        };
        // What was described last can be older than what is known now.
        let there = |at: &usize| *at < book.journal.items.len();
        let (shown, below) = match wanted {
            Row::User(idx) if there(idx) => (self.user(&mut book, *idx, at), 8.0),
            Row::Worked { turn, folds, open } if there(turn) => {
                (self.worked(&book.journal.items[*turn], *folds, *open), 12.0)
            }
            Row::Answer { item, part, last } if there(item) => {
                let blocks = book.blocks(*item);
                let item_id = book.journal.items[*item].id.clone();
                let id = format!("{part} {item_id}");
                let whole = book.whole.contains(&id);
                let Some(raw_block) = blocks.get(*part) else {
                    return space();
                };
                let block = autolink_block(
                    raw_block,
                    &mut book,
                    &self.root,
                    self.remote,
                    self.gh_source.as_ref(),
                );
                let is_wrapped = book.wrapped.contains(&id);
                let wrap_toggle = matches!(block, Block::Code { .. }).then(|| {
                    let (c_id, b_id) = (self.chat.clone(), id.clone());
                    WrapToggle {
                        wrapped: is_wrapped,
                        hint: if is_wrapped {
                            self.say("关闭自动换行", "Disable line wrap")
                        } else {
                            self.say("自动换行", "Wrap lines")
                        },
                        toggle: on(move |desk| desk.toggle_code_wrap(&c_id, &b_id)),
                    }
                });
                let menu = self.message_menu(
                    item_id.clone(),
                    None,
                    matches!(block, Block::Code { .. }).then_some(*part),
                );
                let expand = self.shows_whole(id);
                let style = self.prose_style(at);
                let shown = if let Block::Picture { address, about } = &block {
                    self.chat_picture(address, about, ImageSize::Illustration)
                } else {
                    let text = self.prose_with_menu(Some(menu), |it| {
                        it.block_with(&block, whole, Some(expand), &style, wrap_toggle)
                    });
                    let mut pictures = Vec::new();
                    if let Block::Text(lines) = &block {
                        for link in lines
                            .iter()
                            .flat_map(|line| &line.bits)
                            .filter_map(|b| b.link.as_deref())
                        {
                            if pictures::is_image(link) && !pictures.contains(&link) {
                                pictures.push(link);
                            }
                        }
                    }
                    if pictures.is_empty() {
                        text
                    } else {
                        let mut parts = vec![text];
                        let size = if pictures.len() == 1 {
                            ImageSize::Illustration
                        } else {
                            ImageSize::Delivery
                        };
                        parts.push(
                            row(pictures.iter().map(|p| self.chat_picture(p, "", size)))
                                .wrap()
                                .gap(6.0),
                        );
                        column(parts).gap(8.0)
                    }
                };
                (shown, if *last { 12.0 } else { 10.0 })
            }
            Row::Run { items, open, live } if items.iter().all(there) => {
                (self.run(&book.journal, items, *open, *live), 10.0)
            }
            Row::Step { item, open, last } if there(item) => {
                let below = if *last && !*open { 14.0 } else { 2.0 };
                (self.step(&book.journal.items[*item], *open), below)
            }
            Row::Detail(idx) if there(idx) => {
                let item = &book.journal.items[*idx];
                (self.detail(item, &book.whole), 10.0)
            }
            Row::Helper(idx) if there(idx) => (self.helper(*idx), 8.0),
            Row::Order(idx) if there(idx) => {
                (self.order(&book.journal.items[*idx], &book.whole), 14.0)
            }
            Row::Report(idx) if there(idx) => (self.report(&book.journal.items[*idx]), 12.0),
            Row::Asked(idx) if there(idx) => (self.asked(&book.journal.items[*idx]), 12.0),
            Row::Plan(idx) if there(idx) => (self.plan_card(&book.journal.items[*idx]), 14.0),
            Row::Note(idx) if there(idx) => (self.note(&book.journal.items[*idx]), 12.0),
            Row::Changed(items) if self.show_turn_diff_summary && items.iter().all(there) => {
                (self.changed(&book, items), 10.0)
            }
            Row::Changed(_) => return space(),
            Row::TurnChanged(turn) if self.show_turn_diff_summary && there(turn) => {
                (self.turn_changed(&book, *turn), 10.0)
            }
            Row::TurnChanged(_) => return space(),
            Row::Ending { answers, turn } if there(turn) && answers.iter().all(there) => {
                (self.ending(&book.journal, answers, *turn), 22.0)
            }
            Row::Pictures {
                viewed,
                delivered,
                turn,
            } => {
                let mut seen = HashSet::new();
                // Relative and absolute references can identify the same image.
                let key = |path: &str| {
                    pictures::address(&self.root, path, self.remote)
                        .map(|path| pictures::identity(&path))
                        .unwrap_or_else(|| path.to_owned())
                };
                let indexes: Vec<_> = self
                    .rows
                    .iter()
                    .filter_map(|r| match r {
                        Row::Answer { item, part, .. }
                            if book.journal.items.get(*item).is_some_and(|i| {
                                book.journal
                                    .items
                                    .get(*turn)
                                    .is_some_and(|t| i.turn.as_ref() == Some(&t.id))
                            }) =>
                        {
                            Some((*item, *part))
                        }
                        _ => None,
                    })
                    .collect();
                for (item, part) in indexes {
                    if let Some(block) = book.blocks(item).get(part) {
                        pictures::each_address(block, &mut |path| {
                            seen.insert(key(path));
                        });
                    }
                }
                let delivered: Vec<_> = delivered
                    .iter()
                    .filter(|path| seen.insert(key(path)))
                    .collect();
                let viewed: Vec<_> = viewed
                    .iter()
                    .filter(|path| seen.insert(key(path)))
                    .collect();
                if delivered.is_empty() && viewed.is_empty() {
                    return space();
                }
                let mut strips = Vec::new();
                if !viewed.is_empty() {
                    strips.push(self.quiet(self.say("查看过的图片", "Viewed images")));
                    strips.push(
                        row(viewed
                            .iter()
                            .map(|path| self.chat_picture(path, "", ImageSize::Viewed)))
                        .name("viewed images strip")
                        .hint(self.say("查看过的图片", "Viewed images"))
                        .gap(6.0)
                        .wrap(),
                    );
                }
                if !delivered.is_empty() {
                    if book
                        .journal
                        .items
                        .get(*turn)
                        .is_some_and(|t| matches!(t.body, Body::Turn(_)))
                    {
                        strips.push(self.quiet(self.say("本轮交付", "Turn deliverables")));
                    }
                    let size = if delivered.len() == 1 {
                        ImageSize::Illustration
                    } else {
                        ImageSize::Delivery
                    };
                    strips.push(
                        row(delivered
                            .iter()
                            .map(|path| self.chat_picture(path, "", size)))
                        .name("delivered images strip")
                        .gap(8.0)
                        .wrap(),
                    );
                }
                (column(strips).gap(8.0), 12.0)
            }
            Row::Busy => {
                let line = row([spinner(13.0), self.quiet(self.at_work())]).gap(8.0);
                (line.name("busy"), 12.0)
            }
            _ => return space(),
        };
        let shown = if self.marked == Some(at) && self.needle.is_none() {
            column([shown])
                .name("found here")
                .radius(8.0)
                .background(self.theme.warning.alpha(0.16))
        } else {
            shown
        };
        row_of(shown, self.width).pad(0.0, 0.0, below, 0.0)
    }

    fn user(&self, book: &mut Book, at: usize, row_idx: usize) -> Element {
        let theme = &self.theme;
        let item = &book.journal.items[at];
        let id = item.id.clone();
        let sent_at = item.at;
        let steered = item.steered;
        let Body::Said { text, images, .. } = &item.body else {
            return space();
        };
        let (text, images) = (text.clone(), images.clone());
        let parsed_reply = reply::parse_reply(&text);
        let raw_body = parsed_reply
            .as_ref()
            .map(|p| p.body.clone())
            .unwrap_or_else(|| text.clone());
        let (display_text, file_cards) = extract_pasted_file_tokens(&raw_body);
        let refused = book.refused.get(&id).cloned();
        // Often the turn tells the reason as well, and once is enough.
        let is_told = |reason: &str| {
            let mut all = book.journal.items.iter();
            all.any(|it| matches!(&it.body, Body::Note { text, failed: true } if text == reason))
        };
        let refused = refused.map(|it| if is_told(&it) { String::new() } else { it });
        let whole = book.whole.contains(&id);
        let (shown, more) = if whole {
            (display_text.clone(), None)
        } else {
            beginning(&display_text, MOST_WRITTEN)
        };
        let mut parts: Vec<Element> = item.cause.iter().map(|it| self.cause(it)).collect();
        let thumbs: Vec<_> = images
            .iter()
            .map(|path| {
                self.chat_picture(path, "", ImageSize::Attachment)
                    .name("picture")
            })
            .collect();
        if !thumbs.is_empty() {
            parts.push(row(thumbs).gap(6.0).wrap().justify(Align::End));
        }
        if !file_cards.is_empty() {
            let cards: Vec<Element> = file_cards
                .iter()
                .map(|path| {
                    let fname = std::path::Path::new(path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(path);
                    let is_paste = fname.starts_with("gugugaga-paste-") && fname.ends_with(".txt");
                    let label = if is_paste {
                        self.say("粘贴的文本", "Pasted text").to_owned()
                    } else {
                        fname.to_owned()
                    };
                    let ext = std::path::Path::new(path)
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("TXT")
                        .to_uppercase();
                    let p_open = path.clone();
                    row([
                        icon("doc.text", 13.0, theme.muted_foreground),
                        words(label, 12.0, theme.foreground).medium().shrink(),
                        words(ext, 10.0, theme.muted_foreground),
                    ])
                    .name("pasted text card")
                    .hint(path.clone())
                    .gap(6.0)
                    .height(28.0)
                    .max_width(288.0)
                    .pad_x(10.0)
                    .radius(8.0)
                    .border(theme.border)
                    .background(theme.card)
                    .hover(theme.accent)
                    .on_click(on(move |desk| desk.open_pasted_preview(&p_open)))
                })
                .collect();
            parts.push(row(cards).gap(6.0).wrap().justify(Align::End));
        }
        if !display_text.is_empty() || parsed_reply.is_some() {
            let mut inside = Vec::new();
            if let Some(parsed) = &parsed_reply {
                let who = match &parsed.author {
                    Some(name) if self.chinese => format!("回复了 {name}"),
                    Some(name) => format!("Replied to {name}"),
                    None => self
                        .say("回复了你的消息", "Replied to your message")
                        .to_owned(),
                };
                let first = parsed.first_line();
                let line_txt = if first.is_empty() {
                    who
                } else {
                    format!("{who} · {first}")
                };
                inside.push(
                    row([
                        icon("arrowshape.turn.up.left", 10.5, theme.muted_foreground),
                        words(line_txt, SMALL, theme.muted_foreground).shrink(),
                    ])
                    .gap(5.0)
                    .hint(parsed.excerpt.clone()),
                );
            }
            let reply_target =
                (refused.is_none() && !display_text.trim().is_empty()).then(|| ReplyTarget {
                    item_id: id.clone(),
                    author: String::new(),
                    is_user: true,
                    excerpt: reply::excerpt_of(&text),
                });
            let menu = self.message_menu(id.clone(), reply_target.clone(), None);
            if !shown.is_empty() {
                inside.push(self.plain_with(
                    &shown,
                    self.look.text_size,
                    self.look.foreground,
                    Some(row_idx),
                    Some(menu),
                ));
            }
            if let Some(count) = more {
                let title = self.all_lines(count);
                let expand = self.shows_whole(id.clone());
                inside.push(self.quiet(&title).name(title).on_click(expand));
            }
            let bubble = column(inside)
                .name("said by the user")
                .gap(6.0)
                .pad(9.0, 14.0, 9.0, 14.0)
                .radius(16.0)
                .max_width(self.width * 0.82)
                .border(theme.border)
                .background(theme.secondary)
                .shrink();
            parts.push(row([bubble]).justify(Align::End));
            // Action bar under the user bubble: steered badge, copy, reply, timestamp.
            let mut controls = Vec::new();
            if steered {
                controls.push(
                    row([
                        icon("arrow.turn.down.right", 10.0, theme.primary),
                        words(self.say("引导", "Steered"), 11.0, theme.primary).medium(),
                    ])
                    .name("steered tag")
                    .gap(3.0)
                    .height(20.0)
                    .pad_x(6.0)
                    .radius(5.0)
                    .background(theme.primary.alpha(0.12)),
                );
            }
            let copy_text = text.clone();
            controls.push(symbol(
                theme,
                "doc.on.doc",
                self.say("复制消息", "Copy message"),
                on(move |desk| {
                    gugugaga_kit::clipboard::write(&copy_text);
                    let msg = desk.say("已复制", "Copied").into();
                    desk.tell(msg, None);
                }),
            ));
            if self.is_live {
                // Find the turn associated with this user message (if any).
                let matched_turn = book.journal.items.iter().find_map(|it| match &it.body {
                    Body::Turn(t) if t.user_item_id.as_deref() == Some(id.as_str()) => {
                        Some(it.id.clone())
                    }
                    _ => None,
                });
                let (c_reuse, t_reuse, imgs_reuse) =
                    (self.chat.clone(), display_text.clone(), images.clone());
                controls.push(symbol(
                    theme,
                    "arrow.uturn.down.circle",
                    self.say("填入输入框", "Reuse in composer"),
                    on(move |desk| desk.reuse_user_message(&c_reuse, &t_reuse, &imgs_reuse)),
                ));
                if let Some(tid) = matched_turn {
                    let (c_ed, t_ed, txt_ed, imgs_ed) =
                        (self.chat.clone(), tid, display_text.clone(), images.clone());
                    controls.push(symbol(
                        theme,
                        "pencil.and.outline",
                        self.say("编辑并从此轮重发", "Edit & resend from here"),
                        on(move |desk| desk.edit_and_resend_turn(&c_ed, &t_ed, &txt_ed, &imgs_ed)),
                    ));
                }
                if let Some(target) = reply_target {
                    let c_id = self.chat.clone();
                    controls.push(symbol(
                        theme,
                        "arrowshape.turn.up.left",
                        self.say("回复", "Reply"),
                        on(move |desk| desk.reply_to_message(&c_id, target.clone())),
                    ));
                }
            }
            if sent_at > 0 {
                controls.push(
                    self.quiet(moment(self.chinese, sent_at, self.now))
                        .hint(moment_full(sent_at)),
                );
            }
            parts.push(row(controls).gap(4.0).justify(Align::End));
        }
        if let Some(reason) = refused {
            let said = self.say("没有送达", "Not delivered");
            let told = if reason.is_empty() {
                said.to_owned()
            } else {
                format!("{said}：{reason}")
            };
            let told = words(told, SMALL, theme.destructive).lines(3);
            let chat = self.chat.clone();
            let again = on(move |desk| {
                desk.insert_in_chat(&chat, &text);
                desk.attach(&chat, &images);
            });
            let title = self.say("放回输入框", "Write it again");
            let again = button(theme, title, Kind::Quiet, again).height(24.0);
            parts.push(row([told, again]).gap(6.0).justify(Align::End));
        }
        column(parts).gap(6.0).pad(16.0, 0.0, 12.0, 0.0)
    }

    /// What the app told the agent about, or a clickable link back to the originating chat session.
    fn cause(&self, cause: &Cause) -> Element {
        let theme = &self.theme;
        if let Cause::FromChat(from_id) = cause {
            let live_title = self
                .chat_names
                .get(from_id)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| from_id.chars().take(8).collect());
            let label = if self.chinese {
                format!("来自会话：{live_title}")
            } else {
                format!("From session: {live_title}")
            };
            let target_id = from_id.clone();
            let navigable = self.is_live && self.chat_names.contains_key(from_id);
            let mut pill = row([
                icon("arrowshape.turn.up.right", 10.5, theme.primary),
                words(
                    label,
                    11.5,
                    if navigable {
                        theme.primary
                    } else {
                        theme.muted_foreground
                    },
                )
                .medium()
                .shrink(),
            ])
            .name(format!("from session {from_id}"))
            .gap(5.0)
            .height(22.0)
            .pad_x(8.0)
            .radius(6.0)
            .background(theme.primary.alpha(0.10));
            if navigable {
                pill = pill
                    .hint(self.say("点击跳转到来源会话", "Click to jump to source session"))
                    .hover(theme.primary.alpha(0.20))
                    .on_click(on(move |desk| desk.jump_to_chat(&target_id)));
            }
            return row([pill]).justify(Align::End).pad(0.0, 0.0, 2.0, 0.0);
        }
        if let Cause::Goal { round, max_rounds } = cause {
            let label = if self.chinese {
                format!("目标自动验收 · 第 {round}/{max_rounds} 轮")
            } else {
                format!("Goal Auto-Verify · Round {round}/{max_rounds}")
            };
            let pill = row([
                icon("target", 10.5, theme.warning),
                words(label, 11.5, theme.warning).medium(),
            ])
            .name("goal round badge")
            .gap(5.0)
            .height(22.0)
            .pad_x(8.0)
            .radius(6.0)
            .background(theme.warning.alpha(0.12));
            return row([pill]).justify(Align::End).pad(0.0, 0.0, 2.0, 0.0);
        }
        let (sign, said) = match cause {
            Cause::Created => ("sparkles", self.say("Bot 建好了", "Bot created").to_owned()),
            Cause::TookOver(name) => (
                "arrow.left.arrow.right",
                format!("{}{name}", self.say("接管了 ", "Took over ")),
            ),
            Cause::FromChat(_) | Cause::Goal { .. } => unreachable!(),
        };
        row([
            line(theme.border).grow(),
            icon(sign, 11.0, theme.muted_foreground),
            self.quiet(said).shrink(),
            line(theme.border).grow(),
        ])
        .name("told by the app")
        .gap(8.0)
        .pad(0.0, 0.0, 6.0, 0.0)
    }

    fn worked(&self, item: &Item, folds: bool, open: bool) -> Element {
        let Body::Turn(turn) = &item.body else {
            return space();
        };
        let took = |time: u64| duration(self.chinese, time.max(1000));
        let Turn { outcome, .. } = turn;
        let told = match (turn.running, outcome.as_str(), self.chinese) {
            (true, _, true) => format!("已工作 {}", took(self.now.saturating_sub(turn.started))),
            (true, _, false) => format!(
                "Working for {}",
                took(self.now.saturating_sub(turn.started))
            ),
            (_, "failure", true) => format!("{}后失败", took(turn.took)),
            (_, "failure", false) => format!("Failed after {}", took(turn.took)),
            (_, "cancellation", true) => format!("{}后停止", took(turn.took)),
            (_, "cancellation", false) => format!("Stopped after {}", took(turn.took)),
            (_, _, true) => format!("工作了 {}", took(turn.took)),
            (_, _, false) => format!("Worked for {}", took(turn.took)),
        };
        let mut parts = vec![self.quiet(told)];
        if folds {
            let sign = if open {
                "chevron.down"
            } else {
                "chevron.right"
            };
            parts.push(icon(sign, 10.0, self.theme.muted_foreground));
        }
        let line = row(parts).name("worked").gap(5.0).height(22.0);
        if folds {
            row([line.on_click(self.toggles(item.id.clone()))])
        } else {
            row([line])
        }
    }

    fn at_work(&self) -> String {
        let usual = || self.say("处理中…", "Working…").to_owned();
        self.doing.clone().unwrap_or_else(usual)
    }

    fn run(&self, journal: &Journal, items: &[usize], open: bool, live: bool) -> Element {
        let theme = &self.theme;
        let all = items.iter().map(|at| &journal.items[*at]);
        let tools: Vec<&Tool> = all
            .clone()
            .filter_map(|it| match &it.body {
                Body::Tool(tool) => Some(tool),
                _ => None,
            })
            .collect();
        let failed = tools.iter().filter(|it| it.state == State::Failed).count();
        let mut parts = vec![if live {
            row([spinner(13.0)]).width(16.0)
        } else {
            row([icon("wrench.adjustable", 13.0, theme.muted_foreground)]).width(16.0)
        }];
        let last = all.clone().next_back().map(|it| &it.body);
        let mut told = if tools.is_empty() {
            self.thinking(journal.items.get(items[0]))
        } else {
            tools::sum_up(&tools, self.chinese)
        };
        if live {
            // What it does right now matters most.
            let now = match last {
                Some(Body::Tool(tool)) if tool.state == State::Running => {
                    let told = tools::tell(tool, &self.root, self.chinese);
                    format!("{} {}", told.verb, told.what)
                }
                Some(Body::Said { ended: None, .. }) if self.doing.is_none() => {
                    self.say("思考中", "Thinking").into()
                }
                _ => self.at_work(),
            };
            parts.push(words(now, SMALL + 0.5, theme.foreground));
            told = if tools.len() > 1 { told } else { String::new() };
        }
        if !told.is_empty() {
            parts.push(self.quiet(told));
        }
        if failed > 0 {
            let told = if self.chinese {
                format!("· {failed} 个失败")
            } else {
                format!("· {failed} failed")
            };
            parts.push(self.quiet(told));
        }
        let sign = if open {
            "chevron.down"
        } else {
            "chevron.right"
        };
        parts.push(icon(sign, 9.0, theme.muted_foreground));
        let first = &journal.items[items[0]].id;
        let line = row(parts)
            .name("run")
            .gap(7.0)
            .height(24.0)
            .shrink()
            .on_click(self.toggles(format!("run {first}")));
        row([line])
    }

    fn thinking(&self, item: Option<&Item>) -> String {
        let Some(Item {
            at,
            body: Body::Said { ended, .. },
            ..
        }) = item
        else {
            return String::new();
        };
        match ended {
            Some(ended) => {
                let took = duration(self.chinese, ended.saturating_sub(*at).max(1000));
                format!("{} {took}", self.say("思考了", "Thought for"))
            }
            None => self.say("思考中", "Thinking").into(),
        }
    }

    fn step(&self, item: &Item, open: bool) -> Element {
        let theme = &self.theme;
        let muted = theme.muted_foreground;
        let mut parts = Vec::new();
        let mut target_file: Option<String> = None;
        match &item.body {
            Body::Tool(tool) => {
                let told = tools::tell(tool, &self.root, self.chinese);
                let color = if tool.state == State::Failed {
                    theme.destructive
                } else {
                    muted
                };
                parts.push(if tool.state == State::Running {
                    row([spinner(12.0)]).width(16.0)
                } else {
                    row([icon(told.sign, 13.0, color)]).width(16.0)
                });
                parts.push(self.quiet(told.verb));
                parts.push(words(told.what, SMALL + 0.5, theme.foreground).shrink());
                if !told.more.is_empty() {
                    parts.push(words(told.more, SMALL, muted).shrink());
                }
                let changed = tools::changes(tool);
                parts.extend(self.counts(&changed));
                target_file = tool.input["file_path"]
                    .as_str()
                    .or_else(|| tool.input["path"].as_str())
                    .or_else(|| tool.input["filePath"].as_str())
                    .filter(|it| !it.is_empty())
                    .map(ToOwned::to_owned);
            }
            _ => {
                parts.push(row([icon("brain", 13.0, muted)]).width(16.0));
                parts.push(self.quiet(self.thinking(Some(item))));
            }
        }
        let sign = if open {
            "chevron.down"
        } else {
            "chevron.right"
        };
        parts.push(icon(sign, 9.0, muted));
        let line = row(parts)
            .name("step")
            .gap(7.0)
            .height(25.0)
            .shrink()
            .on_click(self.toggles(format!("step {}", item.id)));
        let mut outer = vec![line];
        if let Some(path) = target_file {
            let chat = self.chat.clone();
            outer.push(symbol(
                theme,
                "arrow.up.right.square",
                self.say("打开文件", "Open file"),
                on(move |desk| desk.follow_link(&chat, &path)),
            ));
        }
        row(outer).gap(4.0).pad(0.0, 0.0, 0.0, 22.0)
    }

    /// A helper in one line, which leads to what it does.
    fn helper(&self, at: usize) -> Element {
        let theme = &self.theme;
        let Some(helper) = self.helpers.iter().find(|it| it.call == Some(at)) else {
            return space();
        };
        let muted = theme.muted_foreground;
        let took = match helper.way {
            Way::Works => self.now.saturating_sub(helper.started),
            _ => helper.ended.saturating_sub(helper.started),
        };
        let mut parts = vec![
            row([way_sign(theme, helper.way, 13.0)]).width(16.0),
            words(&helper.title, TEXT, theme.foreground)
                .medium()
                .shrink(),
        ];
        let news = if helper.news.is_empty() && helper.way == Way::Works {
            self.say("正在开始", "Beginning")
        } else {
            &helper.news
        };
        parts.push(words(news, SMALL, muted).grow());
        if took >= 1000 {
            parts.push(words(duration(self.chinese, took), SMALL, muted));
        }
        parts.push(icon("chevron.right", 9.0, muted));
        let (chat, id) = (self.chat.clone(), helper.id.clone());
        row(parts)
            .name("helper")
            .hint(self.say("看它在做什么", "See what it does"))
            .gap(7.0)
            .height(32.0)
            .pad(0.0, 10.0, 0.0, 9.0)
            .radius(8.0)
            .border(theme.border)
            .background(theme.card)
            .hover(theme.accent.alpha(0.5))
            .on_click(on(move |desk| desk.look_at_helper(&chat, &id)))
    }

    /// What a helper was told when it was called.
    fn order(&self, item: &Item, whole: &HashSet<String>) -> Element {
        let theme = &self.theme;
        let Body::Tool(tool) = &item.body else {
            return space();
        };
        let text = tool.input["prompt"].as_str().unwrap_or_default().trim();
        let id = format!("order {}", item.id);
        let (shown, more) = if whole.contains(&id) {
            (text.to_owned(), None)
        } else {
            beginning(text, MOST_WRITTEN)
        };
        let title = self.say("它的任务", "What it was told");
        let mut parts = vec![
            words(title, SMALL, theme.muted_foreground),
            self.plain(&shown, TEXT, theme.foreground),
        ];
        if let Some(count) = more {
            let title = self.all_lines(count);
            let expand = self.shows_whole(id);
            parts.push(self.quiet(&title).name(title).on_click(expand));
        }
        column(parts)
            .name("order")
            .gap(6.0)
            .pad(10.0, 14.0, 11.0, 14.0)
            .radius(10.0)
            .background(theme.muted.alpha(if theme.dark { 0.4 } else { 0.6 }))
    }

    /// What a helper reported, when it did not say that itself.
    fn report(&self, item: &Item) -> Element {
        let Body::Tool(tool) = &item.body else {
            return space();
        };
        let text = tool.helper["report"].as_str().unwrap_or_default();
        let blocks = pieces(markdown::parse(text));
        let shown = blocks.iter().map(|it| {
            // There is nowhere else to see the rest of it.
            self.prose(|prose| prose.block(it, true, None))
        });
        column(shown).name("report").gap(10.0)
    }

    /// How many lines came and went.
    fn counts(&self, changes: &[Change]) -> Vec<Element> {
        let added: usize = changes.iter().map(|it| it.added).sum();
        let removed: usize = changes.iter().map(|it| it.removed).sum();
        let mut parts = Vec::new();
        if added > 0 {
            parts.push(words(format!("+{added}"), SMALL, self.theme.git_added));
        }
        if removed > 0 {
            parts.push(words(format!("-{removed}"), SMALL, self.theme.git_deleted));
        }
        parts
    }

    /// Text a program printed or read, or lines that changed, in a frame of their own.
    fn printed(&self, text: &str, language: &str, id: String, whole: &HashSet<String>) -> Element {
        let theme = &self.theme;
        let (shown, more) = if whole.contains(&id) {
            (text.to_owned(), None)
        } else {
            beginning(text, MOST_LINES)
        };
        let shown = self.prose(|it| it.lines(&shown, language, 11.5));
        let mut parts = vec![column([shown]).pad(9.0, 12.0, 9.0, 12.0)];
        if let Some(count) = more {
            let title = self.all_lines(count);
            parts.push(line(theme.border));
            parts.push(
                row([words(&title, SMALL, theme.muted_foreground)])
                    .name(title)
                    .justify(Align::Center)
                    .height(28.0)
                    .hover(theme.accent.alpha(0.5))
                    .on_click(self.shows_whole(id)),
            );
        }
        column(parts)
            .radius(8.0)
            .clip()
            .border(theme.border)
            .background(theme.muted.alpha(if theme.dark { 0.4 } else { 0.5 }))
    }

    fn detail(&self, item: &Item, whole: &HashSet<String>) -> Element {
        let mut parts = Vec::new();
        match &item.body {
            Body::Tool(tool) => {
                let id = |what: &str| format!("{what} {}", item.id);
                let changes = tools::changes(tool);
                if let Some(command) = tool.input["command"].as_str() {
                    let shown = format!("$ {command}");
                    parts.push(self.printed(&shown, "sh", id("command"), whole));
                } else if changes.is_empty() && tools::kind(&tool.name) != tools::Kind::Read {
                    let input = serde_json::to_string_pretty(&tool.input).unwrap_or_default();
                    parts.push(self.printed(&input, "json", id("input"), whole));
                }
                for (at, change) in changes.iter().enumerate() {
                    let text = change.lines.trim_end();
                    if !text.is_empty() {
                        parts.push(self.printed(text, "diff", id(&format!("change {at}")), whole));
                    }
                }
                let is_known = !changes.is_empty() && tool.state != State::Failed;
                let output = tool.output.trim_end();
                if !output.is_empty() && !is_known {
                    let language = match tool.input["file_path"].as_str() {
                        Some(path) => path.rsplit('.').next().unwrap_or_default(),
                        None => "",
                    };
                    parts.push(self.printed(output, language, id("output"), whole));
                }
            }
            Body::Said { text, .. } => {
                parts.push(self.plain(text.trim(), SMALL + 0.5, self.theme.muted_foreground));
            }
            _ => {}
        }
        column(parts).gap(6.0).pad(2.0, 0.0, 0.0, 45.0)
    }

    /// What was asked, once it is settled.
    fn asked(&self, item: &Item) -> Element {
        let theme = &self.theme;
        let Body::Ask(ask) = &item.body else {
            return space();
        };
        let resolution = &ask["resolution"];
        if ask["kind"] == "approval" {
            let chosen = resolution["selectedOptionId"].as_str();
            let mut options = ask["options"].as_array().into_iter().flatten();
            let intent = options
                .find(|it| it["id"].as_str() == chosen)
                .and_then(|it| it["intent"].as_str())
                .unwrap_or_default();
            if ask["subject"]["kind"] == "plan" {
                let (sign, status_label, badge_color) = match (chosen, intent) {
                    (None, _) => (
                        "minus.circle",
                        self.say("未回答", "Not answered"),
                        theme.muted_foreground,
                    ),
                    (_, "reject_once" | "reject_always") => (
                        "arrow.uturn.left.circle",
                        self.say("继续规划", "Kept planning"),
                        theme.warning,
                    ),
                    _ => (
                        "checkmark.circle.fill",
                        self.say("已批准计划", "Plan approved"),
                        theme.success,
                    ),
                };
                let mut head = vec![
                    icon("map", 13.5, theme.primary),
                    words(self.say("计划", "Plan"), 13.0, theme.foreground).semibold(),
                    row([
                        icon(sign, 11.0, badge_color),
                        words(status_label, 11.0, badge_color).medium(),
                    ])
                    .gap(4.0)
                    .height(20.0)
                    .pad_x(7.0)
                    .radius(5.0)
                    .background(badge_color.alpha(0.14)),
                    space(),
                ];
                if let Some(fp) = ask["subject"]["filePath"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                {
                    let fname = std::path::Path::new(fp)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(fp);
                    let (chat_id, path) = (self.chat.clone(), fp.to_owned());
                    head.push(
                        row([
                            icon("doc.text", 11.0, theme.muted_foreground),
                            words(fname, 11.5, theme.muted_foreground).shrink(),
                        ])
                        .hint(fp.to_owned())
                        .gap(4.0)
                        .height(22.0)
                        .pad_x(6.0)
                        .radius(5.0)
                        .hover(theme.accent.alpha(0.6))
                        .on_click(on(move |desk| desk.follow_link(&chat_id, &path))),
                    );
                }
                let mut card = vec![row(head).gap(6.0)];
                if let Some(fb) = resolution["feedback"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    card.push(words(format!("“{fb}”"), 12.0, theme.muted_foreground).lines(3));
                }
                let plan_text = ask["subject"]["text"].as_str().unwrap_or_default().trim();
                if !plan_text.is_empty() {
                    let blocks = pieces(markdown::parse(plan_text));
                    let body = blocks
                        .iter()
                        .map(|b| self.prose(|p| p.block(b, true, None)));
                    card.push(line(theme.border));
                    card.push(column(body).gap(8.0));
                }
                return column(card)
                    .name("settled plan card")
                    .gap(8.0)
                    .pad(11.0, 14.0, 12.0, 14.0)
                    .radius(12.0)
                    .border(theme.border)
                    .background(theme.card);
            }
            let (sign, told) = match (chosen, intent) {
                (None, _) => ("minus.circle", self.say("没有回答", "Not answered")),
                (_, "reject_once" | "reject_always") => {
                    ("xmark.circle", self.say("你已拒绝", "You refused"))
                }
                (_, "allow_always") => (
                    "checkmark.circle",
                    self.say("你已允许，以后也不再问", "You allowed, now and later"),
                ),
                _ => ("checkmark.circle", self.say("你已允许", "You allowed")),
            };
            let detail = super::asks::subject(ask);
            let mut parts = vec![
                icon(sign, 13.0, theme.muted_foreground),
                self.quiet(told),
                words(detail, SMALL + 0.5, theme.foreground).shrink(),
            ];
            if let Some(words) = resolution["feedback"].as_str() {
                parts.push(self.quiet(format!("“{words}”")).shrink());
            }
            return row(parts).name("asked").gap(7.0);
        }
        let questions = super::asks::questions(ask);
        let answers = resolution["answers"].as_array();
        let mut lines = Vec::new();
        for question in &questions {
            let given = answers.into_iter().flatten();
            let given = given
                .clone()
                .find(|it| it["questionId"] == question.id.as_str());
            let given = given.map(|it| {
                let chosen = it["optionIds"].as_array().into_iter().flatten();
                let chosen = chosen.filter_map(|it| {
                    let id = it.as_str()?;
                    let known = question.options.iter().find(|it| it.id == id);
                    Some(known.map_or(id, |it| it.label.as_str()))
                });
                let words: Vec<&str> = chosen.chain(it["other"].as_str()).collect();
                words.join("、")
            });
            let given = given.filter(|it| !it.is_empty());
            let none = || self.say("没有回答", "Not answered").to_owned();
            lines.push(self.quiet(&question.text).lines(3));
            lines.push(words(given.unwrap_or_else(none), TEXT, theme.foreground).lines(0));
        }
        column(lines)
            .name("asked")
            .gap(4.0)
            .pad(9.0, 13.0, 10.0, 13.0)
            .radius(10.0)
            .border(theme.border)
    }

    fn plan_card(&self, item: &Item) -> Element {
        let theme = &self.theme;
        let Body::Plan {
            text,
            file_path,
            running,
        } = &item.body
        else {
            return space();
        };
        let is_actionable = self.is_live
            && self.in_plan_mode
            && !*running
            && !self.working
            && self.latest_plan.as_deref() == Some(item.id.as_str());
        let (badge_label, badge_color) = if *running {
            (self.say("制定中…", "Drafting…"), theme.primary)
        } else if is_actionable {
            (self.say("待确认", "Ready for review"), theme.warning)
        } else {
            (self.say("计划文档", "Plan"), theme.muted_foreground)
        };
        let mut head = vec![
            if *running {
                spinner(12.0)
            } else {
                icon("map", 13.5, theme.primary)
            },
            words(self.say("计划", "Plan"), 13.5, theme.foreground).semibold(),
            row([words(badge_label, 11.0, badge_color).medium()])
                .height(20.0)
                .pad_x(7.0)
                .radius(5.0)
                .background(badge_color.alpha(0.14)),
            space(),
        ];
        if let Some(fp) = file_path.as_deref().filter(|s| !s.is_empty()) {
            let fname = std::path::Path::new(fp)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(fp);
            let (chat_id, path) = (self.chat.clone(), fp.to_owned());
            head.push(
                row([
                    icon("doc.text", 11.0, theme.muted_foreground),
                    words(fname, 11.5, theme.muted_foreground).shrink(),
                ])
                .name("open plan file")
                .hint(fp.to_owned())
                .gap(4.0)
                .height(22.0)
                .pad_x(6.0)
                .radius(5.0)
                .hover(theme.accent.alpha(0.6))
                .on_click(on(move |desk| desk.follow_link(&chat_id, &path))),
            );
        }
        let mut parts = vec![row(head).gap(6.0)];
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            parts.push(line(theme.border));
            let blocks = pieces(markdown::parse(trimmed));
            let shown = blocks
                .iter()
                .map(|b| self.prose(|p| p.block(b, true, None)));
            parts.push(column(shown).gap(8.0));
        }
        if is_actionable {
            let chat_id = self.chat.clone();
            let approve = button(
                theme,
                self.say("批准并开始执行", "Approve & Implement"),
                Kind::Primary,
                on(move |desk| desk.approve_plan_card(&chat_id)),
            )
            .name("approve plan card")
            .height(28.0);
            parts.push(line(theme.border));
            parts.push(
                row([
                    words(
                        self.say(
                            "或直接在下方输入修改意见继续规划",
                            "Or reply below to revise this plan",
                        ),
                        12.0,
                        theme.muted_foreground,
                    )
                    .grow(),
                    approve,
                ])
                .gap(8.0),
            );
        }
        let border = if is_actionable {
            theme.primary.alpha(0.45)
        } else {
            theme.border
        };
        column(parts)
            .name("plan document")
            .gap(9.0)
            .pad(12.0, 14.0, 12.0, 14.0)
            .radius(12.0)
            .border(border)
            .background(theme.card)
    }

    fn note(&self, item: &Item) -> Element {
        let theme = &self.theme;
        let Body::Note { text, failed } = &item.body else {
            return space();
        };
        if !failed {
            if is_compaction_note(text) {
                let expanded = self.expanded_compactions.contains(&item.id);
                let (cid, iid) = (self.chat.clone(), item.id.clone());
                let title = self.say(
                    "上下文已自动压缩（保留关键结论继续对话）",
                    "Conversation compacted (key context preserved)",
                );
                let head = row([
                    icon("rectangle.compress.vertical", 12.0, theme.primary),
                    words(title, 12.0, theme.foreground).medium().grow(),
                    icon(
                        if expanded {
                            "chevron.down"
                        } else {
                            "chevron.right"
                        },
                        9.5,
                        theme.muted_foreground,
                    ),
                ])
                .gap(7.0)
                .height(26.0)
                .pad_x(10.0)
                .hover(theme.accent.alpha(0.5))
                .on_click(on(move |desk| desk.toggle_compaction_note(&cid, &iid)));
                let mut card = vec![head];
                if expanded {
                    card.push(line(theme.border));
                    card.push(
                        words(text, 12.0, theme.muted_foreground)
                            .lines(8)
                            .pad(6.0, 10.0, 8.0, 10.0),
                    );
                }
                return column(card)
                    .name("compaction card")
                    .radius(10.0)
                    .clip()
                    .border(theme.border)
                    .background(theme.card);
            }
            // What the backend says on its own behalf is English everywhere.
            let text = match text.as_str() {
                "Conversation interrupted" => self.say("在这里被中断", "Interrupted here"),
                other => other,
            };
            return row([
                line(theme.border).grow(),
                self.quiet(text).lines(3),
                line(theme.border).grow(),
            ])
            .name("note")
            .gap(12.0);
        }
        let mut told = vec![self.plain(text, TEXT, theme.destructive)];
        if let Some(diag) = diagnose_error(text, self.chinese) {
            let mut diag_parts = vec![
                row([
                    icon("stethoscope", 12.5, theme.warning),
                    words(&diag.title, 12.5, theme.foreground).semibold().grow(),
                ])
                .gap(6.0),
                words(&diag.detail, SMALL, theme.muted_foreground).lines(3),
            ];
            let mut actions = Vec::new();
            if diag.open_models {
                actions.push(button(
                    theme,
                    self.say("检查模型接口", "Check Model Providers"),
                    Kind::Secondary,
                    on(|desk| desk.open_settings(crate::desk::settings::Page::Models)),
                ));
            }
            let cid_probe = self.chat.clone();
            actions.push(button(
                theme,
                if self.egress_probing {
                    self.say("正在检测网络出口…", "Probing Egress…")
                } else {
                    self.say("检测网络出口", "Probe Network Egress")
                },
                Kind::Quiet,
                on(move |desk| desk.probe_egress_for_chat(&cid_probe)),
            ));
            diag_parts.push(row(actions).gap(8.0).wrap());
            if let Some(probe) = &self.egress_probe {
                let mut lines_p = Vec::new();
                if let Some(proxy) = probe["proxy"].as_str().filter(|s| !s.is_empty()) {
                    lines_p.push(format!("Proxy: {proxy}"));
                } else {
                    lines_p.push(
                        self.say("代理环境变量：未设置", "Proxy env: not set")
                            .to_owned(),
                    );
                }
                if let Some(ca) = probe["extraCa"].as_str().filter(|s| !s.is_empty()) {
                    lines_p.push(format!("NODE_EXTRA_CA_CERTS: {ca}"));
                }
                for ep in probe["probes"].as_array().into_iter().flatten() {
                    let host = ep["host"].as_str().unwrap_or_default();
                    let ok = ep["ok"] == true;
                    let ms = ep["ms"].as_u64().unwrap_or(0);
                    let status = if ok {
                        format!("OK ({ms} ms)")
                    } else {
                        ep["error"].as_str().unwrap_or("unreachable").to_owned()
                    };
                    lines_p.push(format!("{host}: {status}"));
                }
                if !lines_p.is_empty() {
                    diag_parts.push(
                        words(lines_p.join("\n"), 11.0, theme.foreground)
                            .mono()
                            .lines(6)
                            .pad(6.0, 8.0, 6.0, 8.0)
                            .radius(6.0)
                            .background(theme.background.alpha(0.65)),
                    );
                }
            }
            told.push(
                column(diag_parts)
                    .name("error diagnosis")
                    .gap(6.0)
                    .pad(8.0, 10.0, 8.0, 10.0)
                    .radius(8.0)
                    .background(theme.warning.alpha(0.10)),
            );
        } else if wants_sign_in(text) {
            told.push(self.sign_in());
        } else if wants_agent_setup(text) {
            told.push(self.fix_agent());
        }
        row([
            row([icon("exclamationmark.circle", 15.0, theme.destructive)]).height(TEXT * 1.6),
            column(told).gap(8.0).grow(),
        ])
        .name("failure")
        .gap(9.0)
        .align(Align::Start)
        .pad(11.0, 13.0, 11.0, 13.0)
        .radius(10.0)
        .border(theme.border)
    }

    /// The files a turn changed. A click on one shows how.
    fn changed(&self, book: &Book, items: &[usize]) -> Element {
        let edits = items
            .iter()
            .filter_map(|at| match &book.journal.items[*at].body {
                Body::Tool(tool) => Some(tool),
                _ => None,
            });
        let first = &book.journal.items[items[0]].id;
        let all = tools::all_changes(edits);
        if all.is_empty() {
            return space();
        }
        self.changed_list(book, first, &all)
    }

    /// Real disk-level file changes captured by Shadow Git Index checkpoints for a turn.
    fn turn_changed(&self, book: &Book, turn: usize) -> Element {
        let item = &book.journal.items[turn];
        let files = match &item.body {
            Body::Turn(t) => t
                .checkpoint
                .as_ref()
                .map(|cp| cp.files.as_slice())
                .unwrap_or(&[]),
            _ => &[],
        };
        self.changed_list(book, &item.id, files)
    }

    fn changed_list(&self, book: &Book, first: &str, changes: &[tools::Change]) -> Element {
        let theme = &self.theme;
        let list_id = format!("changed-list {first}");
        let expanded = book.open.contains(&list_id);
        let n = changes.len();
        let summary = if self.chinese {
            format!("修改了 {n} 个文件")
        } else if n == 1 {
            "1 file changed".to_owned()
        } else {
            format!("{n} files changed")
        };
        let mut head = vec![
            icon(
                if expanded {
                    "chevron.down"
                } else {
                    "chevron.right"
                },
                9.5,
                theme.muted_foreground,
            ),
            icon("doc.on.doc", 12.5, theme.muted_foreground),
            words(summary, SMALL + 0.5, theme.foreground)
                .medium()
                .grow(),
        ];
        head.extend(self.counts(changes));
        let toggle_hint = if expanded {
            self.say("点击收起文件列表", "Click to collapse file list")
        } else {
            self.say("点击展开全部修改文件", "Click to expand all changed files")
        };
        let mut lines = vec![row(head)
            .name(format!("changed summary {first}"))
            .hint(toggle_hint)
            .gap(8.0)
            .height(34.0)
            .pad_x(12.0)
            .background_if(expanded, theme.muted.alpha(0.28))
            .hover(theme.accent.alpha(0.4))
            .on_click(self.toggles(list_id))];

        if expanded {
            for (at, change) in changes.iter().enumerate() {
                let (name, folder) = tools::split_path(&change.path, &self.root);
                let id = format!("file {at} {first}");
                let open = book.open.contains(&id);
                lines.push(line(theme.border));
                let mut parts = vec![
                    self.icons.file(theme, &change.path, 13.0),
                    words(&name, SMALL + 0.5, theme.foreground).shrink(),
                    words(folder, SMALL, theme.muted_foreground).grow(),
                ];
                parts.extend(self.counts(std::slice::from_ref(change)));
                let sign = if open {
                    "chevron.down"
                } else {
                    "chevron.right"
                };
                let (open_chat, open_path) = (self.chat.clone(), change.path.clone());
                parts.push(symbol(
                    theme,
                    "doc.text",
                    self.say("打开文件", "Open file"),
                    on(move |desk| desk.follow_link(&open_chat, &open_path)),
                ));
                parts.push(icon(sign, 9.0, theme.muted_foreground));
                lines.push(
                    row(parts)
                        .name(format!("changed {name}"))
                        .gap(8.0)
                        .height(34.0)
                        .pad_x(12.0)
                        .hover(theme.accent.alpha(0.4))
                        .on_click(self.toggles(id.clone())),
                );
                if open {
                    let text = change.lines.trim_end();
                    let shown = self.printed(text, "diff", format!("all {id}"), &book.whole);
                    lines.push(column([shown]).pad(0.0, 8.0, 8.0, 8.0));
                }
            }
        }
        column(lines).radius(10.0).clip().border(theme.border)
    }

    /// Recovery actions when an agent binary or working directory cannot be found on this machine.
    fn fix_agent(&self) -> Element {
        let theme = &self.theme;
        let name = crate::desk::agents::name(&self.agent);
        let hint = if self.chinese {
            format!(
                "无法启动 {name}：程序路径或当前工作目录在本机不存在。可在设置中检查或重置路径，再回来重新发送。"
            )
        } else {
            format!(
                "Could not start {name}: its executable or working directory does not exist on this machine. Check or reset its path in Settings, then try again."
            )
        };
        let agent = self.agent.clone();
        let configure = button(
            theme,
            self.say("去设置配置 Agent", "Configure Agent"),
            Kind::Secondary,
            on(move |desk| desk.open_agent_settings(&agent)),
        );
        let redetect = button(
            theme,
            self.say("重新检测", "Re-detect"),
            Kind::Quiet,
            on(|desk| {
                desk.refresh_agents_now();
            }),
        );
        column([
            words(hint, SMALL, theme.muted_foreground).lines(3),
            row([configure, redetect]).gap(8.0),
        ])
        .gap(8.0)
    }

    /// How to go on when nobody is signed in to the agent (or a custom model provider needs auth/binding).
    fn sign_in(&self) -> Element {
        let theme = &self.theme;
        let name = crate::desk::agents::name(&self.agent);
        let hint = if self.chinese {
            format!("看起来 {name} 还没有登录或接口鉴权失败。可以在终端里登录，或前往「设置 → 模型」检查 API Key 与智能体绑定。")
        } else {
            format!("{name} does not seem to be signed in or API authentication failed. Sign in from a terminal, or check your API key and agent binding in Settings → Models.")
        };
        let agent = self.agent.clone();
        let open = on(move |desk| desk.start_agent(&agent, Start::default()));
        let title = self.say("在终端里登录", "Sign In in a Terminal");
        let open = button(theme, title, Kind::Secondary, open);
        let check_models = button(
            theme,
            self.say("检查模型接口", "Check Model Providers"),
            Kind::Quiet,
            on(|desk| desk.open_settings(crate::desk::settings::Page::Models)),
        );
        column([
            words(hint, SMALL, theme.muted_foreground).lines(3),
            row([open, check_models]).gap(8.0),
        ])
        .gap(8.0)
    }

    fn ending(&self, journal: &Journal, answers: &[usize], turn: usize) -> Element {
        let theme = &self.theme;
        let texts = answers
            .iter()
            .filter_map(|at| match &journal.items[*at].body {
                Body::Said { text, .. } => Some(text.as_str()),
                _ => None,
            });
        let text = texts.collect::<Vec<_>>().join("\n\n");
        let first_answer_id = answers.first().map(|&at| journal.items[at].id.clone());
        let turn_item_id = journal.items[turn].id.clone();
        let turn_body = &journal.items[turn].body;
        // Some say so in an answer, and fail without a word.
        let failed = matches!(turn_body, Body::Turn(turn) if turn.outcome == "failure");
        let sign_in = (failed && wants_sign_in(&text)).then(|| self.sign_in());
        let mut stack_parts: Vec<Element> = Vec::new();
        if let Some(si) = sign_in {
            stack_parts.push(si);
        }

        // Turn deliverables strip (`本轮交付`: skip files already shown in TurnChanged/Changed right above).
        let mut shown_changed_paths: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        if self.show_turn_diff_summary {
            if let Some(turn_item) = journal.items.get(turn) {
                if let Body::Turn(t) = &turn_item.body {
                    if let Some(cp) = &t.checkpoint {
                        for f in &cp.files {
                            shown_changed_paths.insert(f.path.clone());
                        }
                    } else {
                        let tid = turn_item.id.as_str();
                        let edit_tools = journal.in_turn(tid).filter_map(|it| match &it.body {
                            Body::Tool(tl)
                                if super::rows::edits(&tl.name) && tl.state == State::Done =>
                            {
                                Some(tl)
                            }
                            _ => None,
                        });
                        for ch in tools::all_changes(edit_tools) {
                            shown_changed_paths.insert(ch.path);
                        }
                    }
                }
            }
        }
        let deliverables: Vec<_> = extract_turn_deliverables(journal, turn)
            .into_iter()
            .filter(|del| {
                !pictures::is_image(&del.path)
                    && !shown_changed_paths.iter().any(|p| {
                        p == &del.path
                            || p.ends_with(&format!("/{}", del.path))
                            || del.path.ends_with(&format!("/{p}"))
                    })
            })
            .collect();
        if !deliverables.is_empty() {
            let mut cards = Vec::new();
            for del in deliverables {
                let (cid, p_open) = (self.chat.clone(), del.path.clone());
                cards.push(
                    row([
                        icon(del.kind.icon(), 13.0, theme.primary),
                        words(&del.name, 12.0, theme.foreground).medium().shrink(),
                        words(del.kind.label(self.chinese), 10.5, theme.muted_foreground),
                        icon("arrow.up.right", 10.0, theme.muted_foreground),
                    ])
                    .name(format!("deliverable {}", del.name))
                    .hint(del.path.clone())
                    .gap(5.0)
                    .height(28.0)
                    .pad_x(9.0)
                    .radius(7.0)
                    .border(theme.border)
                    .background(theme.card)
                    .hover(theme.accent)
                    .on_click(on(move |desk| desk.follow_link(&cid, &p_open))),
                );
            }
            stack_parts.push(
                column([
                    words(
                        self.say("本轮交付", "Turn deliverables"),
                        11.0,
                        theme.muted_foreground,
                    )
                    .medium(),
                    row(cards).gap(6.0).wrap(),
                ])
                .name("turn deliverables strip")
                .gap(5.0),
            );
        }

        // Interactive Reply Choices bar on the latest finished turn when the assistant offers choices.
        let is_latest_turn = self.is_live
            && !self.working
            && self.latest_turn_id.as_deref() == Some(turn_item_id.as_str());
        if is_latest_turn {
            let choices = extract_reply_choices(&text);
            if !choices.is_empty() {
                let has_recommended = choices.iter().any(|c| c.recommended);
                let mut choice_btns: Vec<Element> = Vec::new();
                for ch in &choices {
                    let (cid, send_txt) = (self.chat.clone(), ch.send_text.clone());
                    let title = if ch.recommended {
                        if self.chinese {
                            format!("{}. {} · 推荐", ch.mark, ch.label)
                        } else {
                            format!("{}. {} · Recommended", ch.mark, ch.label)
                        }
                    } else {
                        format!("{}. {}", ch.mark, ch.label)
                    };
                    choice_btns.push(
                        row([words(
                            title,
                            12.0,
                            if ch.recommended {
                                theme.primary
                            } else {
                                theme.foreground
                            },
                        )
                        .medium()])
                        .name(format!("reply choice {}", ch.mark))
                        .height(26.0)
                        .pad_x(10.0)
                        .radius(13.0)
                        .border(if ch.recommended {
                            theme.primary.alpha(0.45)
                        } else {
                            theme.border
                        })
                        .background(if ch.recommended {
                            theme.primary.alpha(0.12)
                        } else {
                            theme.card
                        })
                        .hover(theme.accent)
                        .on_click(on(move |desk| desk.quick_reply_in_chat(&cid, &send_txt))),
                    );
                }
                if has_recommended {
                    let cid = self.chat.clone();
                    let rec_msg = self
                        .say(
                            "都按你的推荐来，请直接推进。",
                            "Go with all of your recommendations.",
                        )
                        .to_owned();
                    choice_btns.push(
                        button(
                            theme,
                            self.say("都按你的推荐", "All Recommended"),
                            Kind::Primary,
                            on(move |desk| desk.quick_reply_in_chat(&cid, &rec_msg)),
                        )
                        .name("reply all recommended")
                        .height(26.0),
                    );
                }
                stack_parts.push(row(choice_btns).name("reply choices").gap(6.0).wrap());
            }
        }

        let hint = self.say("复制回答", "Copy reply");
        let copy_text = text.clone();
        let copy_btn = symbol(
            theme,
            "doc.on.doc",
            hint,
            on(move |desk| {
                gugugaga_kit::clipboard::write(&copy_text);
                let msg = desk.say("已复制", "Copied").into();
                desk.tell(msg, None);
            }),
        );
        let mut bar = if text.trim().is_empty() {
            Vec::new()
        } else {
            vec![copy_btn]
        };
        if self.is_live && !text.trim().is_empty() {
            if let Some(first_id) = first_answer_id.clone() {
                let target = ReplyTarget {
                    item_id: first_id,
                    author: crate::desk::agents::name(&self.agent),
                    is_user: false,
                    excerpt: reply::excerpt_of(&text),
                };
                let c_id = self.chat.clone();
                bar.push(symbol(
                    theme,
                    "arrowshape.turn.up.left",
                    self.say("回复", "Reply"),
                    on(move |desk| desk.reply_to_message(&c_id, target.clone())),
                ));
            }
        }
        if self.is_live {
            let (c_rr, t_rr) = (self.chat.clone(), turn_item_id.clone());
            bar.push(symbol(
                theme,
                "arrow.clockwise",
                self.say("重新运行此轮", "Rerun turn"),
                on(move |desk| desk.rerun_turn(&c_rr, &t_rr, None, Vec::new())),
            ));
            let rating = self.turn_ratings.get(&turn_item_id).copied().unwrap_or(0);
            let comments = self.turn_comments.get(&turn_item_id).map_or(0, Vec::len);
            let open = self.open_comment_turn.as_ref() == Some(&turn_item_id);
            if rating != 0 {
                let (chat, turn) = (self.chat.clone(), turn_item_id.clone());
                let sign = if rating > 0 {
                    "hand.thumbsup.fill"
                } else {
                    "hand.thumbsdown.fill"
                };
                bar.push(symbol(
                    theme,
                    sign,
                    self.say("撤销评价", "Remove rating"),
                    on(move |desk| desk.rate_turn(&chat, &turn, rating)),
                ));
            }
            if comments > 0 || open {
                let (chat, turn) = (self.chat.clone(), turn_item_id.clone());
                let title = self.say("查看评论", "View comments");
                let mut badge = vec![icon("text.bubble", 12.0, theme.primary)];
                if comments > 0 {
                    badge.push(words(comments.to_string(), 11.0, theme.primary).medium());
                }
                bar.push(
                    row(badge)
                        .name("turn comments toggle")
                        .hint(title)
                        .gap(4.0)
                        .height(24.0)
                        .pad_x(6.0)
                        .radius(6.0)
                        .background_if(open, theme.accent)
                        .hover(theme.accent)
                        .on_click(on(move |desk| desk.toggle_turn_comments(&chat, &turn))),
                );
            }
            let (has_trees, has_files) = match turn_body {
                Body::Turn(t) => t.checkpoint.as_ref().map_or((false, false), |cp| {
                    (cp.has_git_trees, !cp.files.is_empty())
                }),
                _ => (false, false),
            };
            let (chat, turn) = (self.chat.clone(), turn_item_id.clone());
            let title = self
                .chat_names
                .get(&chat)
                .cloned()
                .unwrap_or_else(|| self.say("内容分发", "Content Distribution").to_owned());
            let answer = Rc::new(text);
            let more = menu(move |desk| {
                let mut actions = Vec::new();
                if comments == 0 && !open {
                    let (c, t) = (chat.clone(), turn.clone());
                    actions.push(
                        item(desk.say("添加评论…", "Add Comment…"), move |desk| {
                            desk.toggle_turn_comments(&c, &t)
                        })
                        .symbol("text.bubble")
                        .into(),
                    );
                }
                if !answer.trim().is_empty() {
                    let (c, txt) = (chat.clone(), Rc::clone(&answer));
                    actions.push(
                        item(desk.say("转为待办", "Create Todo"), move |desk| {
                            desk.add_todo_from_turn(&c, &txt)
                        })
                        .symbol("checklist.checked")
                        .into(),
                    );
                }
                let (c, t) = (chat.clone(), turn.clone());
                actions.push(
                    item(
                        desk.say("导出此轮对话…", "Export This Turn…"),
                        move |desk| desk.open_export_modal(&c, Some(&t)),
                    )
                    .symbol("square.and.arrow.up")
                    .into(),
                );
                if !answer.trim().is_empty() {
                    let (title, txt) = (title.clone(), Rc::clone(&answer));
                    actions.push(
                        item(
                            desk.say("多平台分发…", "Distribute…"),
                            move |desk| desk.open_distribute_modal(&title, &txt),
                        )
                        .symbol("paperplane")
                        .into(),
                    );
                }
                if let Some(id) = first_answer_id.clone() {
                    let c = chat.clone();
                    actions.push(
                        item(
                            desk.say("将此消息滚动到顶部", "Scroll to Top of Message"),
                            move |desk| desk.scroll_message_to_top(&c, &id),
                        )
                        .symbol("arrow.up.to.line")
                        .into(),
                    );
                }
                actions.push(MenuItem::Line);
                for (value, label, sym) in [
                    (1, desk.say("有帮助", "Helpful"), "hand.thumbsup"),
                    (
                        -1,
                        desk.say("有待改进", "Needs Improvement"),
                        "hand.thumbsdown",
                    ),
                ] {
                    let (c, t) = (chat.clone(), turn.clone());
                    actions.push(
                        item(label, move |desk| desk.rate_turn(&c, &t, value))
                            .checked(rating == value)
                            .symbol(sym)
                            .into(),
                    );
                }
                actions.push(MenuItem::Line);
                let can_wt = desk.can_fork_chat_to_worktree(&chat);
                let (c1, t1, c2, t2, c3, t3) = (
                    chat.clone(),
                    turn.clone(),
                    chat.clone(),
                    turn.clone(),
                    chat.clone(),
                    turn.clone(),
                );
                actions.push(MenuItem::Group {
                    title: desk.say("从此轮分叉会话", "Fork Session").into(),
                    items: vec![
                        item(
                            desk.say("带新首句分叉会话…", "Fork with New Prompt…"),
                            move |desk| desk.open_fork_prompt_modal(&c1, &t1),
                        )
                        .symbol("text.badge.plus")
                        .into(),
                        item(
                            desk.say("在当前目录分叉会话", "Fork in Current Directory"),
                            move |desk| desk.fork_chat_session(&c2, Some(&t2), false),
                        )
                        .symbol("doc.on.doc")
                        .into(),
                        item(
                            desk.say(
                                "在新 Worktree 中分叉（带入未提交改动）",
                                "Fork in New Worktree with Changes",
                            ),
                            move |desk| desk.fork_chat_session(&c3, Some(&t3), true),
                        )
                        .symbol("arrow.triangle.branch")
                        .enabled(can_wt)
                        .into(),
                    ],
                });
                let (c1, t1, c2, t2, c3, t3) = (
                    chat.clone(),
                    turn.clone(),
                    chat.clone(),
                    turn.clone(),
                    chat.clone(),
                    turn.clone(),
                );
                actions.push(MenuItem::Group {
                    title: desk.say("回退或撤销此轮", "Rewind or Undo Turn").into(),
                    items: vec![
                        item(
                            desk.say("回退对话与代码到此轮之前…", "Rewind Chat and Files…"),
                            move |desk| desk.open_rewind_preview(&c1, &t1, "both"),
                        )
                        .symbol("arrow.uturn.backward")
                        .enabled(has_trees)
                        .into(),
                        item(
                            desk.say("仅撤销此轮文件改动…", "Undo File Changes Only…"),
                            move |desk| desk.open_rewind_preview(&c2, &t2, "files-only"),
                        )
                        .symbol("doc.badge.ellipsis")
                        .enabled(has_files)
                        .into(),
                        item(
                            desk.say("仅回退对话到此轮之前", "Rewind Chat Only"),
                            move |desk| desk.rewind_chat_turn(&c3, &t3, "conversation"),
                        )
                        .symbol("bubble.left")
                        .into(),
                    ],
                });
                actions
            });
            bar.push(
                row([icon("ellipsis", 13.0, theme.muted_foreground)])
                    .name("turn actions")
                    .hint(self.say("更多回复操作", "More reply actions"))
                    .size(26.0, 26.0)
                    .radius(6.0)
                    .justify(Align::Center)
                    .hover(theme.accent)
                    .pressed(theme.muted)
                    .opens(more),
            );
        }
        bar.push(space());
        let sources = extract_turn_sources(journal, answers);
        if !sources.is_empty() {
            let src_label = if self.chinese {
                format!("{} 个来源", sources.len())
            } else {
                format!("{} sources", sources.len())
            };
            bar.push(
                row([
                    icon("link", 10.0, theme.muted_foreground),
                    words(src_label, 11.0, theme.muted_foreground),
                ])
                .hint(sources.join("\n"))
                .gap(3.0)
                .height(20.0)
                .pad_x(6.0)
                .radius(5.0)
                .background(theme.muted.alpha(0.35)),
            );
        }
        let (at, turn_agent, turn_model, ctx_used, ctx_win) = match turn_body {
            Body::Turn(turn) => (
                turn.started + turn.took,
                turn.agent.as_str(),
                turn.model.as_str(),
                turn.context_used,
                turn.context_window,
            ),
            _ => (0, "", "", None, None),
        };
        if let (Some(u), Some(w)) = (ctx_used, ctx_win.filter(|&w| w > 0)) {
            let pct = (u as f64 / w as f64 * 100.0).clamp(0.0, 100.0);
            bar.push(
                words(
                    format!("{:.0}% · {}", pct, format_tokens(u)),
                    11.0,
                    theme.muted_foreground,
                )
                .mono()
                .hint(format!(
                    "{}: {} / {} ({:.1}%)",
                    self.say("上下文用量", "Context usage"),
                    format_tokens(u),
                    format_tokens(w),
                    pct
                )),
            );
        }
        if !turn_agent.is_empty() {
            let label = if turn_model.is_empty() {
                crate::desk::agents::name(turn_agent)
            } else {
                self.model_labels
                    .get(&format!("{turn_agent}::{turn_model}"))
                    .or_else(|| self.model_labels.get(turn_model))
                    .cloned()
                    .unwrap_or_else(|| turn_model.to_owned())
            };
            bar.push(
                row([
                    crate::desk::agents::sign(theme, turn_agent, 11.0),
                    words(&label, 11.5, theme.muted_foreground).shrink(),
                ])
                .name(format!("turn model {label}"))
                .gap(4.0)
                .height(20.0)
                .pad_x(6.0)
                .radius(5.0)
                .background(theme.muted.alpha(0.45)),
            );
        }
        bar.push(
            self.quiet(moment(self.chinese, at, self.now))
                .hint(moment_full(at)),
        );
        let mut footer = row(bar).gap(4.0);
        if self.width < 480.0 {
            footer = footer.wrap();
        }
        stack_parts.push(footer);

        // Inline collapsible Turn Comments Drawer.
        if self.is_live && self.open_comment_turn.as_deref() == Some(turn_item_id.as_str()) {
            let comments = self
                .turn_comments
                .get(&turn_item_id)
                .cloned()
                .unwrap_or_default();
            let pending_count = comments.iter().filter(|c| !c.resolved).count();
            let mut drawer_rows: Vec<Element> = Vec::new();
            for c in &comments {
                let (cid_del, tid_del, cmid_del) =
                    (self.chat.clone(), turn_item_id.clone(), c.id.clone());
                drawer_rows.push(
                    row([
                        icon(
                            if c.resolved {
                                "checkmark.circle.fill"
                            } else {
                                "text.bubble"
                            },
                            11.5,
                            if c.resolved {
                                theme.success
                            } else {
                                theme.primary
                            },
                        ),
                        words(
                            &c.text,
                            12.0,
                            if c.resolved {
                                theme.muted_foreground
                            } else {
                                theme.foreground
                            },
                        )
                        .lines(3)
                        .grow(),
                        words(
                            moment(self.chinese, c.at, self.now),
                            10.5,
                            theme.muted_foreground,
                        ),
                        symbol(
                            theme,
                            "trash",
                            self.say("删除评论", "Delete comment"),
                            on(move |desk| desk.delete_turn_comment(&cid_del, &tid_del, &cmid_del)),
                        )
                        .size(18.0, 18.0),
                    ])
                    .gap(6.0),
                );
            }
            let (cid_ch, cid_add, tid_add, cid_btn, tid_btn) = (
                self.chat.clone(),
                self.chat.clone(),
                turn_item_id.clone(),
                self.chat.clone(),
                turn_item_id.clone(),
            );
            let mut cm_field = typed(
                theme,
                &self.comment_draft,
                self.say(
                    "写一条审阅意见，回车添加…",
                    "Write a review comment, Enter to add…",
                ),
            );
            cm_field.size = 12.0;
            cm_field.focused = true;
            cm_field.changed = Some(hears(move |desk: &mut crate::desk::Desk, txt| {
                if let Some(c) = desk.chats.get_mut(&cid_ch) {
                    c.comment_draft = txt;
                }
            }));
            cm_field.key = Some(Rc::new(move |key| match key {
                Key::Enter {
                    shift: false,
                    option: false,
                    command: false,
                } => {
                    let (c, t) = (cid_add.clone(), tid_add.clone());
                    crate::desk::enter(move |desk| desk.add_turn_comment(&c, &t));
                    true
                }
                _ => false,
            }));
            let mut input_row = vec![
                field(cm_field).name("turn comment input").grow(),
                button(
                    theme,
                    self.say("添加", "Add"),
                    Kind::Secondary,
                    on(move |desk| desk.add_turn_comment(&cid_btn, &tid_btn)),
                )
                .height(24.0),
            ];
            if pending_count > 0 {
                let (cid_ho, tid_ho) = (self.chat.clone(), turn_item_id.clone());
                input_row.push(
                    button(
                        theme,
                        self.say("交给智能体", "Send to Agent"),
                        Kind::Primary,
                        on(move |desk| desk.handoff_turn_comments(&cid_ho, &tid_ho)),
                    )
                    .height(24.0),
                );
            }
            drawer_rows.push(row(input_row).gap(6.0));
            stack_parts.push(
                column(drawer_rows)
                    .name("turn comments drawer")
                    .gap(6.0)
                    .pad(8.0, 10.0, 8.0, 10.0)
                    .radius(10.0)
                    .border(theme.border)
                    .background(theme.card),
            );
        }

        column(stack_parts).gap(8.0)
    }
}

/// Puts what one reads in the middle of the page, however wide that is.
pub fn row_of(shown: Element, width: f64) -> Element {
    row([column([shown]).width(width)]).justify(Align::Center)
}

/// The words of something that was said, part by part as it is shown.
pub fn parts_of(book: &mut Book, at: usize) -> Vec<String> {
    match &book.journal.items[at].body {
        Body::Said {
            role: Role::User,
            text,
            ..
        } => vec![text.clone()],
        Body::Said {
            role: Role::Agent, ..
        } => book.blocks(at).iter().map(Block::plain).collect(),
        _ => Vec::new(),
    }
}

/// Whether it is an answer, and not a thought or what the user wrote.
pub fn is_answer(item: &Item) -> bool {
    matches!(
        item.body,
        Body::Said {
            role: Role::Agent,
            ..
        }
    )
}

/// Extracts `@/abs/path.ext` / `@"/abs/path.ext"` / `@'/abs/path.ext'` tokens outside code fences
/// or inline backticks into separate clickable file cards.
pub(super) fn extract_pasted_file_tokens(raw: &str) -> (String, Vec<String>) {
    let mut files: Vec<String> = Vec::new();
    let mut kept = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut in_fence = false;
    let mut in_inline = false;
    let is_abs_file = |p: &str| -> bool {
        if !p.starts_with('/') || p.len() < 4 {
            return false;
        }
        let Some((_, ext)) = p.rsplit_once('.') else {
            return false;
        };
        !ext.is_empty() && ext.len() <= 10 && ext.bytes().all(|b| b.is_ascii_alphanumeric())
    };
    while i < len {
        // Track fenced code blocks ``` at line start
        if (i == 0 || bytes[i - 1] == b'\n') && raw[i..].starts_with("```") {
            in_fence = !in_fence;
            kept.push_str("```");
            i += 3;
            continue;
        }
        if !in_fence && bytes[i] == b'`' {
            in_inline = !in_inline;
            kept.push('`');
            i += 1;
            continue;
        }
        if !in_fence && !in_inline && bytes[i] == b'@' {
            let at_boundary = i == 0
                || raw[..i]
                    .chars()
                    .next_back()
                    .is_none_or(|c| c.is_whitespace());
            if at_boundary && i + 1 < len {
                let next = bytes[i + 1];
                if next == b'"' || next == b'\'' {
                    let q = next;
                    let mut j = i + 2;
                    let mut path = String::new();
                    let mut closed = false;
                    while j < len {
                        if q == b'"' && bytes[j] == b'\\' && j + 1 < len {
                            path.push(bytes[j + 1] as char);
                            j += 2;
                            continue;
                        }
                        if bytes[j] == q {
                            j += 1;
                            closed = true;
                            break;
                        }
                        let ch = raw[j..].chars().next().unwrap();
                        path.push(ch);
                        j += ch.len_utf8();
                    }
                    if closed && is_abs_file(&path) {
                        if !files.contains(&path) {
                            files.push(path);
                        }
                        i = j;
                        while i < len && bytes[i] == b' ' {
                            i += 1;
                        }
                        continue;
                    }
                } else if next == b'/' {
                    let mut j = i + 1;
                    while j < len && !raw[j..].chars().next().unwrap().is_whitespace() {
                        j += raw[j..].chars().next().unwrap().len_utf8();
                    }
                    let path = &raw[i + 1..j];
                    if is_abs_file(path) {
                        if !files.iter().any(|f| f == path) {
                            files.push(path.to_owned());
                        }
                        i = j;
                        while i < len && bytes[i] == b' ' {
                            i += 1;
                        }
                        continue;
                    }
                }
            }
        }
        let ch = raw[i..].chars().next().unwrap();
        kept.push(ch);
        i += ch.len_utf8();
    }
    if files.is_empty() {
        (raw.to_owned(), files)
    } else {
        (kept.trim().to_owned(), files)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_reuses_rows_but_refreshes_corrected_text_and_new_blocks() {
        use serde_json::json;
        let mut book = Book::default();
        let msg = |txt: &str| {
            json!({"itemId":"a", "sequence":2,
            "turnScope":{"kind":"turn","turnItemId":"t"},"body":{"role":"assistant","kind":"message","blocks":[{"type":"text","text":txt}]}})
        };
        let turn = json!({"itemId":"t","sequence":1,"body":{"kind":"turn","state":"running"}});
        book.receive(&json!({"items":[turn,msg("a")]}), true);
        let (old, _) = book.prepared(true, false);
        assert!(book.receive(&json!({"items":[msg("alpha")]}), false));
        assert!(Rc::ptr_eq(&old, &book.prepared(true, false).0));
        assert_eq!(book.blocks(1)[0].plain(), "alpha");
        book.receive(&json!({"items":[msg("bravo")]}), false);
        assert_eq!(book.blocks(1)[0].plain(), "bravo");
        book.receive(
            &json!({"items":[msg("bravo\n\n![图](preview.png)")]}),
            false,
        );
        let (after, _) = book.prepared(true, false);
        assert_eq!(after.len(), old.len() + 1);
        assert!(!Rc::ptr_eq(&old, &after));
    }

    #[test]
    fn joining_streamed_prose_keeps_code_and_images_at_split_points() {
        let picture = Block::Picture {
            address: "a.png".into(),
            about: "a".into(),
        };
        let code = Block::Code {
            language: "rs".into(),
            text: "fn main() {}".into(),
        };
        let tail = Block::Text(vec![Line::default()]);
        for (left, right) in [
            (picture.clone(), code.clone()),
            (code, tail.clone()),
            (tail, picture),
        ] {
            let joined = join_prose_blocks(vec![left.clone()], vec![right.clone()]);
            assert_eq!(joined, vec![left, right]);
        }
        assert_eq!(
            join_prose_blocks(vec![Block::Rule], Vec::new()),
            [Block::Rule]
        );
    }

    #[test]
    fn reading_width_is_monotonic_and_bounded_by_the_pane() {
        let normal = ChatLook::default();
        let wide = ChatLook {
            max_width: 960.0,
            ..ChatLook::default()
        };
        let full = ChatLook {
            max_width: 4000.0,
            ..ChatLook::default()
        };
        for w in [220.0, 410.0, 720.0, 900.0, 1232.0, 1920.0, 3200.0] {
            assert!(normal.column_width(w) <= wide.column_width(w));
            assert!(wide.column_width(w) <= full.column_width(w));
            assert!(full.column_width(w) < w);
        }
        assert!(normal.column_width(1232.0) > normal.column_width(880.0));
    }

    #[test]
    fn tells_how_long_it_took() {
        let told = |seconds: u64| duration(true, seconds * 1000 + 900);
        assert_eq!(
            [
                told(0),
                told(59),
                told(60),
                told(251),
                told(3600),
                told(7500)
            ],
            [
                "0 秒",
                "59 秒",
                "1 分",
                "4 分 11 秒",
                "1 小时",
                "2 小时 5 分"
            ]
        );
        assert_eq!(duration(false, 251_000), "4m 11s");
    }

    #[test]
    fn tells_what_keeps_an_agent_waiting() {
        use serde_json::json;
        let retry = json!({ "text": "", "retry": {
            "kind": "rate_limited", "attempt": 2, "maxAttempts": 8, "retryAt": 12_500,
        } });
        assert_eq!(
            holdup(&retry, 1000, true).unwrap(),
            "请求太频繁，12 秒后重试（第 2 次，最多 8 次）"
        );
        assert_eq!(
            holdup(&retry, 90_000, false).unwrap(),
            "Too many requests, trying again (2 of 8)"
        );
        let broken = json!({ "retry": { "kind": "temporary_error", "httpStatus": 502 } });
        assert_eq!(
            holdup(&broken, 0, true).unwrap(),
            "服务暂时出错 (HTTP 502)，正在重试"
        );
        let silent = crate::backend::chat::activity::stall_notice(60);
        assert!(holdup(&silent, 0, true).unwrap().contains("60 秒"));
        assert!(holdup(&silent, 0, false).unwrap().contains("60 seconds"));
        let thinks = json!({ "text": "Checking the tokens" });
        assert_eq!(holdup(&thinks, 0, true), None);
        assert_eq!(holdup(&Value::Null, 0, true), None);
    }

    #[test]
    fn cuts_long_output_short() {
        let text = "x\n".repeat(30);
        assert_eq!(beginning(&text, 24).1, Some(30));
        assert_eq!(beginning("a\nb", 24), ("a\nb".into(), None));
        assert!(beginning(&"字".repeat(5000), 24).0.chars().count() < 1300);
    }

    #[test]
    fn extracts_pasted_file_tokens_outside_code() {
        let (body, files) = extract_pasted_file_tokens(
            "Check this\n@/tmp/gugugaga-paste-123.txt\nand `@/tmp/ignored.txt`",
        );
        assert_eq!(files, vec!["/tmp/gugugaga-paste-123.txt"]);
        assert_eq!(body, "Check this\n\nand `@/tmp/ignored.txt`");
        let (body2, files2) =
            extract_pasted_file_tokens("@\"/Users/me/My Docs/gugugaga-paste-1.txt\"");
        assert_eq!(files2, vec!["/Users/me/My Docs/gugugaga-paste-1.txt"]);
        assert!(body2.is_empty());
    }

    #[test]
    fn leaves_out_the_date_of_today() {
        let noon = 1_798_000_000_000;
        assert!(!moment(true, noon, noon).contains('月'));
        assert!(moment(true, noon, noon + 3 * 86_400_000).contains('月'));
    }

    #[test]
    fn incremental_markdown_matches_full_parse_while_streaming() {
        let mut full = String::new();
        for i in 0..18 {
            full.push_str(&format!(
                "## Section {i}\n\nParagraph {i} with **bold** and `inline()` text.\n\n```rust\nfn part_{i}() {{\n    println!(\"hello {i}\");\n}}\n```\n\n| Col A | Col B |\n| ----- | ----- |\n| {i} | ok |\n\n"
            ));
        }
        full.push_str("$$\nE = mc^2\n$$\n\nFinal trailing paragraph.");
        assert!(full.len() > 3000);

        let mut cached: Option<CachedProse> = None;
        let mut end = 0usize;
        while end < full.len() {
            end = (end + 280).min(full.len());
            while end < full.len() && !full.is_char_boundary(end) {
                end += 1;
            }
            let slice = &full[..end];
            let next = parse_markdown_incremental(cached, slice);
            assert_eq!(
                *next.full,
                pieces(markdown::parse(slice)),
                "mismatch at byte {end}"
            );
            cached = Some(next);
        }
        assert!(cached.is_some_and(|c| !c.prefix.is_empty()));
    }
}
