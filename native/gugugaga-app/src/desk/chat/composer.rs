//! Where one writes to an agent: text, pictures, long pasted texts, `@` files, `/` commands,
//! `$` skills, plan-mode chip, model picker, send-key behavior, and folder/branch details.

use gugugaga_kit::element::*;
use gugugaga_kit::menu::Item;
use gugugaga_kit::thumb::Thumb;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use super::drafts::Draft;
use super::extras::{MentionTab, SchedulePreset};
use super::journal::message;
use super::page::ChatLook;
use super::quotes::{with_quotes, Quote};
use super::Chat;
use crate::backend::{chat_permissions, new_id, terminal_permissions};
use crate::desk::agents;
use crate::desk::files::{within, Files, Opening};
use crate::desk::history::Scope;
use crate::desk::parts::*;
use crate::desk::Desk;

const MAX_COMMANDS: usize = 50;
const MAX_SKILLS: usize = 500;
const MAX_MESSAGE_BYTES: usize = 256 * 1024;
const LONG_PASTE_THRESHOLD: usize = 32_768;
const MAX_COPY_BYTES: usize = 16 * 1024 * 1024;
const OFFER_MAX_H: f64 = 288.0;

const SHELL_ENV_VARS: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "SHELL",
    "PWD",
    "TMPDIR",
    "TEMP",
    "TMP",
    "LANG",
    "TERM",
    "XDG_CONFIG_HOME",
];

/// Read-only modal for viewing a long pasted text file.
pub struct PastedPreview {
    pub path: String,
    pub content: String,
    pub too_large: bool,
    pub copied: bool,
}

/// A picture that goes with the next message.
pub struct Picture {
    path: String,
    thumb: Option<Rc<Thumb>>,
}

impl Writing {
    pub(super) fn replace_text(&mut self, text: String) {
        let len = text.encode_utf16().count();
        self.text = text;
        self.caret = len;
        self.put = (self.put.0 + 1, len);
        self.focused = true;
    }
}

impl Picture {
    fn of(path: &str) -> Self {
        Self {
            path: path.to_owned(),
            thumb: Thumb::open(path, 56.0),
        }
    }

    pub(super) fn of_path(path: &str) -> Self {
        Self::of(path)
    }
}

/// A discovered skill from `skills:discover`.
#[derive(Clone, Debug)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub source_kind: String,
    pub sources_count: usize,
    pub file_path: String,
}

/// Per-chat cache of discovered skills.
#[derive(Default)]
pub struct SkillCache {
    pub fetched_at: u64,
    pub loading: bool,
    pub failed: bool,
    pub items: Vec<Skill>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Offers {
    Commands { at_start: bool },
    Skills,
    Files,
}

#[derive(Default)]
pub struct Writing {
    pub text: String,
    /// Where the caret is, in UTF-16 units, and where it was last put.
    caret: usize,
    put: (u64, usize),
    pub pictures: Vec<Picture>,
    /// Long pasted texts stored in kept files, sent as `@path`.
    pub pasted_texts: Vec<String>,
    /// How many long pasted texts are currently being saved to disk.
    saving_pastes: usize,
    /// What goes ahead of the text.
    pub quotes: Vec<Quote>,
    pub focused: bool,
    /// The chosen index inside the flattened offer list.
    at: usize,
    /// The word start byte index for which the user dismissed offers.
    declined: Option<usize>,
    /// An earlier message that was brought back, and its words.
    recalled: Option<(String, String)>,
}

impl Writing {
    pub fn is_blank(&self) -> bool {
        self.text.is_empty()
            && self.pictures.is_empty()
            && self.quotes.is_empty()
            && self.pasted_texts.is_empty()
    }

    /// Whether there is nothing to send.
    fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
            && self.pictures.is_empty()
            && self.quotes.is_empty()
            && self.pasted_texts.is_empty()
    }

    pub fn paths(&self) -> Vec<String> {
        self.pictures.iter().map(|it| it.path.clone()).collect()
    }

    /// Goes on with what was written earlier. Missing files stay away.
    pub fn recall(&mut self, draft: &Draft) {
        let there = draft.pictures.iter().filter(|it| Path::new(it).is_file());
        self.pictures = there.map(|it| Picture::of(it)).collect();
        self.pasted_texts = draft
            .pasted_texts
            .iter()
            .filter(|it| Path::new(it).is_file())
            .cloned()
            .collect();
        self.quotes.clone_from(&draft.quotes);
        self.text.clone_from(&draft.text);
        self.caret = units(&draft.text);
        self.put = (self.put.0 + 1, self.caret);
    }

    /// Nothing is written any more, and one can begin anew.
    fn clear(&mut self) {
        *self = Self {
            put: (self.put.0 + 1, 0),
            focused: true,
            ..Self::default()
        };
    }

    /// The message that was brought back, as long as nothing in it was changed.
    fn recalling(&self) -> Option<&str> {
        let (item, text) = self.recalled.as_ref()?;
        (*text == self.text).then_some(item)
    }
}

/// What a word being written could become: where it begins, and what is there of it.
#[derive(Debug, PartialEq)]
struct Asked {
    offer: Offers,
    start: usize,
    letters: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OfferGroup {
    Command,
    Skill,
    File,
}

struct Offered {
    group: OfferGroup,
    title: String,
    hint: String,
    about: String,
    badge: Option<String>,
    extra: Option<String>,
    sign: Option<&'static str>,
    becomes: String,
    rank: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SendMode {
    Enter,
    ModEnter,
    ShiftEnter,
}

impl SendMode {
    fn from_settings(settings: &Value) -> Self {
        match settings["nativeChatSendShortcut"].as_str() {
            Some("mod-enter") => Self::ModEnter,
            Some("shift-enter") => Self::ShiftEnter,
            _ => Self::Enter,
        }
    }

    fn primary_key(self) -> &'static str {
        if cfg!(windows) {
            match self {
                Self::Enter => "Enter",
                Self::ModEnter => "Ctrl+Enter",
                Self::ShiftEnter => "Shift+Enter",
            }
        } else {
            match self {
                Self::Enter => "↩",
                Self::ModEnter => "⌘↩",
                Self::ShiftEnter => "⇧↩",
            }
        }
    }

    fn alternate_key(self) -> &'static str {
        if cfg!(windows) {
            match self {
                Self::ModEnter => "Ctrl+Alt+Enter",
                Self::Enter | Self::ShiftEnter => "Ctrl+Enter",
            }
        } else {
            match self {
                Self::ModEnter => "⌥⌘↩",
                Self::Enter | Self::ShiftEnter => "⌘↩",
            }
        }
    }

    fn alternate_hold_modifier(self) -> &'static str {
        if cfg!(windows) {
            match self {
                Self::ModEnter => "Ctrl+Alt",
                Self::Enter | Self::ShiftEnter => "Ctrl",
            }
        } else {
            match self {
                Self::ModEnter => "⌥⌘",
                Self::Enter | Self::ShiftEnter => "⌘",
            }
        }
    }
}

/// How a composer submission should be delivered when the agent is already working.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::desk) enum SendDelivery {
    /// Follow the default behavior (setting for Claude/Codex; queue on Enter for ACP agents).
    Default,
    /// Perform the opposite of the default (`⌘↩` / `⌥⌘↩`).
    Alternate,
    /// Explicitly queue behind the active turn.
    Queue,
    /// Explicitly steer (inject mid-turn for Claude/Codex; interrupt & send for ACP agents).
    Steer,
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The byte place in `text` of a caret counted in UTF-16 units.
fn place(text: &str, caret: usize) -> usize {
    let mut left = caret;
    for (at, letter) in text.char_indices() {
        if left == 0 {
            return at;
        }
        left = left.saturating_sub(letter.len_utf16());
    }
    text.len()
}

fn is_valid_dollar_query(q: &str) -> bool {
    if q.is_empty() {
        return true;
    }
    if q.starts_with('_')
        || q.starts_with('-')
        || q.chars().next().is_some_and(|c| c.is_ascii_digit())
    {
        return false;
    }
    if SHELL_ENV_VARS.iter().any(|v| v.eq_ignore_ascii_case(q)) {
        return false;
    }
    q.chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '_' | ':' | '-'))
}

/// Detects `/` commands (at start or mid-text), `$` skills (Codex), or `@` files before the caret.
fn asked(text: &str, caret: usize, agent: &str) -> Option<Asked> {
    let before = &text[..place(text, caret)];
    // Leading `/` command
    if let Some(letters) = before.strip_prefix('/') {
        if !letters.contains(char::is_whitespace) {
            return Some(Asked {
                offer: Offers::Commands { at_start: true },
                start: 0,
                letters: letters.to_owned(),
            });
        }
    }
    // Check last whitespace-bounded token before caret
    let token_start = before
        .rfind(char::is_whitespace)
        .map(|i| i + before[i..].chars().next().map_or(1, char::len_utf8))
        .unwrap_or(0);
    let tok = &before[token_start..];
    // Codex `$` skill trigger
    if agent == "codex" {
        if let Some(letters) = tok.strip_prefix('$') {
            if is_valid_dollar_query(letters) {
                return Some(Asked {
                    offer: Offers::Skills,
                    start: token_start,
                    letters: letters.to_owned(),
                });
            }
        }
    }
    // Mid-text `/` trigger (only after whitespace; no inner `/` unless `skill:`)
    if token_start > 0 {
        if let Some(letters) = tok.strip_prefix('/') {
            let valid = letters.starts_with("skill:") || !letters.contains('/');
            if valid {
                return Some(Asked {
                    offer: Offers::Commands { at_start: false },
                    start: token_start,
                    letters: letters.to_owned(),
                });
            }
        }
    }
    // `@` file mention
    let start = before.rfind('@')?;
    let letters = &before[start + 1..];
    let begins = before[..start]
        .chars()
        .next_back()
        .is_none_or(|it| !it.is_ascii_alphanumeric());
    (begins && !letters.contains(char::is_whitespace)).then(|| Asked {
        offer: Offers::Files,
        start,
        letters: letters.to_owned(),
    })
}

/// Spec ranking: exact=0, prefix=2, contains=4, subsequence=6, description contains=8; alias +1.
fn rank_match(query: &str, name: &str, alias: Option<&str>, desc: &str) -> Option<u32> {
    if query.is_empty() {
        return Some(0);
    }
    let q = query.to_lowercase();
    let score_word = |word: &str| -> Option<u32> {
        let w = word.to_lowercase();
        if w == q {
            return Some(0);
        }
        if w.starts_with(&q) {
            return Some(2);
        }
        if w.contains(&q) {
            return Some(4);
        }
        let mut chars = w.chars();
        if q.chars().all(|qc| chars.any(|wc| wc == qc)) {
            return Some(6);
        }
        None
    };
    let mut best = score_word(name);
    if let Some(al) = alias {
        if let Some(s) = score_word(al) {
            best = Some(best.map_or(s + 1, |b| b.min(s + 1)));
        }
    }
    if best.is_none() && !desc.is_empty() && desc.to_lowercase().contains(&q) {
        best = Some(8);
    }
    best
}

/// Splits a leading slash command into `(name, rest, is_multiline_arg)`.
fn split_slash_command(text: &str) -> Option<(&str, &str, bool)> {
    let body = text.strip_prefix('/')?;
    if body.is_empty() {
        return None;
    }
    let split_at = body.find(char::is_whitespace);
    let (name, tail) = match split_at {
        Some(idx) => (&body[..idx], &body[idx..]),
        None => (body, ""),
    };
    if name.is_empty() {
        return None;
    }
    let rest = tail.trim();
    let multiline = rest.contains('\n');
    Some((name, rest, multiline))
}

fn format_at_path(path: &str) -> String {
    if path.contains(char::is_whitespace) || path.contains('@') || path.contains('"') {
        let escaped = path.replace('"', "\\\"");
        format!("@\"{escaped}\"")
    } else {
        format!("@{path}")
    }
}

fn skill_belongs_to(agent: &str, owners: &[Option<String>]) -> bool {
    match agent {
        "claude" => owners.iter().any(|o| o.as_deref() == Some("claude")),
        "codex" => owners
            .iter()
            .any(|o| o.is_none() || o.as_deref() == Some("codex")),
        "antigravity" => owners
            .iter()
            .any(|o| o.is_none() || matches!(o.as_deref(), Some("antigravity" | "gemini"))),
        _ => true,
    }
}

fn parse_discovered_skills(agent: &str, response: &Value) -> Vec<Skill> {
    let mut owner_by_root: HashMap<String, Option<String>> = HashMap::new();
    for src in response["sources"].as_array().into_iter().flatten() {
        if let Some(path) = src["path"].as_str() {
            let owner = src["owner"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            owner_by_root.insert(path.to_owned(), owner);
        }
    }
    let mut by_name: HashMap<String, Skill> = HashMap::new();
    let kind_rank = |k: &str| match k {
        "repo" => 0u8,
        "home" => 1,
        "builtin" => 2,
        _ => 3,
    };
    for raw in response["skills"].as_array().into_iter().flatten() {
        let raw_name = raw["name"].as_str().unwrap_or_default().trim();
        let file_path = raw["skillFilePath"].as_str().unwrap_or_default().to_owned();
        let folder_name = raw["directoryPath"]
            .as_str()
            .and_then(|p| Path::new(p).file_name().and_then(|n| n.to_str()))
            .unwrap_or_default();
        let name = if !raw_name.is_empty()
            && raw_name.len() <= 200
            && !raw_name.contains(char::is_whitespace)
        {
            raw_name.to_owned()
        } else if !folder_name.is_empty() {
            folder_name.to_owned()
        } else {
            continue;
        };
        let roots: Vec<String> = raw["rootPaths"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(ToOwned::to_owned))
            .collect();
        let owners: Vec<Option<String>> = if roots.is_empty() {
            let rp = raw["rootPath"].as_str().unwrap_or_default();
            vec![owner_by_root.get(rp).cloned().flatten()]
        } else {
            roots
                .iter()
                .map(|r| owner_by_root.get(r).cloned().flatten())
                .collect()
        };
        if !skill_belongs_to(agent, &owners) {
            continue;
        }
        let desc = raw["description"].as_str().unwrap_or_default().to_owned();
        let source_kind = raw["sourceKind"].as_str().unwrap_or("home").to_owned();
        let key = name.to_lowercase();
        if let Some(existing) = by_name.get_mut(&key) {
            existing.sources_count += 1;
            if kind_rank(&source_kind) < kind_rank(&existing.source_kind) {
                existing.source_kind = source_kind;
                existing.file_path = file_path;
                if !desc.is_empty() {
                    existing.description = desc;
                }
            }
        } else {
            by_name.insert(
                key,
                Skill {
                    name,
                    description: desc,
                    source_kind,
                    sources_count: 1,
                    file_path,
                },
            );
        }
    }
    let mut skills: Vec<Skill> = by_name.into_values().collect();
    skills.sort_by(|a, b| {
        kind_rank(&a.source_kind)
            .cmp(&kind_rank(&b.source_kind))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    skills
}

type LocalizedPair = (&'static str, &'static str);
type PermissionRow = (&'static str, &'static str, LocalizedPair, LocalizedPair);

/// The user's own words for what an agent may do by itself.
const PERMISSIONS: [PermissionRow; 4] = [
    (
        "ask",
        "hand.raised",
        ("请求批准", "Ask first"),
        (
            "修改文件和运行命令前都先问",
            "Asks before edits and commands",
        ),
    ),
    (
        "accept-edits",
        "square.and.pencil",
        ("接受编辑", "Accept edits"),
        ("可以改文件，其余先问", "Edits files, asks before the rest"),
    ),
    (
        "auto",
        "checkmark.shield",
        ("替我批准", "Approve for me"),
        (
            "由它自己判断哪些要问",
            "Decides by itself what needs asking",
        ),
    ),
    (
        "full-access",
        "bolt",
        ("完全访问", "Full access"),
        ("从不询问", "Never asks"),
    ),
];

fn is_picture(path: &str) -> bool {
    let end = path.rsplit('.').next().unwrap_or_default().to_lowercase();
    ["png", "jpg", "jpeg", "gif", "webp"].contains(&end.as_str())
}

impl Desk {
    pub(super) fn write_in(&mut self, chat: &str, change: impl FnOnce(&mut Writing)) {
        match self.chats.get_mut(chat) {
            Some(known) => {
                change(&mut known.writing);
                self.note_draft(chat);
            }
            None => self.draft_in(chat, change),
        }
    }

    fn typed_in_chat(&mut self, chat: &str, text: String, caret: usize) {
        self.write_in(chat, |it| {
            if it.text != text {
                (it.text, it.at) = (text, 0);
            }
            it.caret = caret;
            if it
                .declined
                .is_some_and(|start| units(&it.text[..start.min(it.text.len())]) >= caret)
            {
                it.declined = None;
            }
        });
        match self.asked_in(chat).map(|it| it.offer) {
            Some(Offers::Files) => self.look_for_mentions(chat),
            Some(Offers::Commands { .. } | Offers::Skills) => {
                self.look_for_skills(chat, false);
                self.refresh_chat_commands(chat);
            }
            None => {}
        }
    }

    fn asked_in(&self, chat: &str) -> Option<Asked> {
        let c = self.chats.get(chat)?;
        let writing = &c.writing;
        if writing.recalling().is_some() {
            return None;
        }
        let asked = asked(&writing.text, writing.caret, &c.agent)?;
        (writing.declined != Some(asked.start)).then_some(asked)
    }

    fn refresh_chat_commands(&mut self, id: &str) {
        let own = id.to_owned();
        self.client.call(
            "agentSession.commands",
            json!({ "sessionId": id }),
            move |desk, ans| {
                if let Ok(v) = ans {
                    if let Some(cmds) = v["commands"].as_array() {
                        if let Some(chat) = desk.chats.get_mut(&own) {
                            chat.commands.clone_from(cmds);
                        }
                    }
                }
            },
        );
    }

    fn look_for_skills(&mut self, id: &str, refresh: bool) {
        if self.chat_home(id).is_some_and(|h| h.host.is_some()) {
            return;
        }
        let root = self.chat_folder(id);
        let Some(chat) = self.chats.get_mut(id) else {
            return;
        };
        let now = crate::backend::now();
        if !refresh && (chat.skills.loading || now.saturating_sub(chat.skills.fetched_at) < 15_000)
        {
            return;
        }
        chat.skills.loading = true;
        chat.skills.failed = false;
        chat.skills.fetched_at = now;
        let own = id.to_owned();
        let agent = chat.agent.clone();
        let req = if root.is_empty() {
            json!({ "refresh": refresh })
        } else {
            json!({ "cwd": root, "refresh": refresh })
        };
        self.client
            .ask("skills:discover", vec![req], move |desk, ans| {
                if let Some(chat) = desk.chats.get_mut(&own) {
                    chat.skills.loading = false;
                    match ans {
                        Ok(val) => {
                            chat.skills.failed = false;
                            chat.skills.items = parse_discovered_skills(&agent, &val);
                        }
                        Err(_) => {
                            chat.skills.failed = true;
                        }
                    }
                }
            });
    }

    /// Reads which files there are, unless that was done a moment ago.
    fn look_for_mentions(&mut self, id: &str) {
        let root = self.chat_folder(id);
        let Some(chat) = self.chats.get_mut(id).filter(|_| !root.is_empty()) else {
            return;
        };
        let now = crate::backend::now();
        if now.saturating_sub(chat.files.0) < 20_000 {
            return;
        }
        chat.files.0 = now;
        let own = id.to_owned();
        let request = json!({ "rootPath": root });
        self.client
            .ask("fs:listFiles", vec![request], move |desk, found| {
                let paths = serde_json::from_value(found.unwrap_or_default()).unwrap_or_default();
                if let Some(chat) = desk.chats.get_mut(&own) {
                    chat.files.1 = Files::new(&root, paths);
                }
            });
    }

    fn skill_source_badge(&self, kind: &str) -> String {
        match kind {
            "repo" => self.say("项目", "Project"),
            "home" => self.say("个人", "Personal"),
            "builtin" => self.say("内置", "Built-in"),
            _ => self.say("插件", "Plugin"),
        }
        .to_owned()
    }

    fn offered(&self, chat: &Chat) -> Option<(Asked, Vec<Offered>)> {
        let asked = self.asked_in(&chat.id).filter(|_| chat.writing.focused)?;
        let q = asked.letters.as_str();
        let agent = chat.agent.as_str();
        match asked.offer {
            Offers::Files => {
                let mut items: Vec<Offered> = Vec::new();
                let tab = chat.mention_tab;
                let ql = q.to_lowercase();
                if matches!(tab, MentionTab::All | MentionTab::Files) {
                    let cap = if tab == MentionTab::All { 14 } else { 24 };
                    let paths = chat.files.1.best(q, cap);
                    for path in paths {
                        let (folder, name) = path.rsplit_once('/').unwrap_or(("", &path));
                        items.push(Offered {
                            group: OfferGroup::File,
                            title: name.to_owned(),
                            hint: String::new(),
                            about: folder.to_owned(),
                            badge: None,
                            extra: None,
                            sign: None,
                            becomes: format!("@{path} "),
                            rank: 0,
                        });
                    }
                }
                if matches!(tab, MentionTab::All | MentionTab::Sessions) {
                    let cap = if tab == MentionTab::All { 5 } else { 15 };
                    let mut added = 0usize;
                    let mut seen_cids: HashSet<String> = HashSet::new();
                    let cur_ws = self
                        .chat_home(&chat.id)
                        .map(|h| h.workspace)
                        .filter(|w| !w.is_empty());
                    let mut push_chat = |cid: &str, title: String| -> bool {
                        if added >= cap {
                            return true;
                        }
                        if cid == chat.id || !seen_cids.insert(cid.to_owned()) {
                            return false;
                        }
                        if !ql.is_empty() && !title.to_lowercase().contains(&ql) {
                            return false;
                        }
                        let short: String = title.chars().take(42).collect();
                        let tok = if self.chinese {
                            format!("[参考会话: {short} (id: {cid})] ")
                        } else {
                            format!("[Ref chat: {short} (id: {cid})] ")
                        };
                        items.push(Offered {
                            group: OfferGroup::File,
                            title: short,
                            hint: String::new(),
                            about: self
                                .say("会话上下文引用", "Reference conversation")
                                .to_owned(),
                            badge: Some(self.say("会话", "Chat").to_owned()),
                            extra: None,
                            sign: Some("bubble.left.and.bubble.right"),
                            becomes: tok,
                            rank: 1,
                        });
                        added += 1;
                        added >= cap
                    };
                    let mut full = false;
                    for g in self.listed_global_chats() {
                        if g.has_messages && push_chat(&g.id, g.display_title(self.chinese)) {
                            full = true;
                            break;
                        }
                    }
                    if !full {
                        for (sid, (ws, _, _)) in &self.chat_of {
                            if cur_ws.as_deref().is_some_and(|w| ws != w) {
                                continue;
                            }
                            if let Some(name) =
                                self.chat_names.get(sid).filter(|s| !s.trim().is_empty())
                            {
                                if push_chat(sid, name.clone()) {
                                    break;
                                }
                            }
                        }
                    }
                }
                if matches!(tab, MentionTab::All | MentionTab::Todos) {
                    let _ = &ql;
                }
                Some((asked, items))
            }
            Offers::Skills => {
                // Codex `$` skills only (matched by name, not description).
                let mut skills = Vec::new();
                for s in &chat.skills.items {
                    let Some(rank) = rank_match(q, &s.name, None, "") else {
                        continue;
                    };
                    let extra = (s.sources_count > 1).then(|| {
                        if self.chinese {
                            format!("{} 个来源 - 由智能体解析", s.sources_count)
                        } else {
                            format!("{} sources - agent resolves", s.sources_count)
                        }
                    });
                    skills.push(Offered {
                        group: OfferGroup::Skill,
                        title: format!("${}", s.name),
                        hint: String::new(),
                        about: s.description.clone(),
                        badge: Some(self.skill_source_badge(&s.source_kind)),
                        extra,
                        sign: Some("shippingbox"),
                        becomes: format!("${} ", s.name),
                        rank,
                    });
                }
                skills.sort_by_key(|it| it.rank);
                skills.truncate(MAX_SKILLS);
                Some((asked, skills))
            }
            Offers::Commands { .. } => {
                let models = chat.options["models"]
                    .as_array()
                    .filter(|a| !a.is_empty())
                    .map(Vec::as_slice)
                    .unwrap_or_else(|| self.known_models(&chat.agent));
                let has_models = !models.is_empty();
                let chosen = chat.options["current"]["model"]
                    .as_str()
                    .unwrap_or_default();
                let cur_model = resolve_model(models, chosen);
                let has_efforts = cur_model
                    .and_then(|m| m["efforts"].as_array())
                    .is_some_and(|e| !e.is_empty());

                // Build built-in commands in spec order.
                let mut builtin: Vec<(String, String, String, Option<&str>)> = Vec::new();
                builtin.push((
                    "plan".into(),
                    self.say("切换到计划模式", "Switch to Plan mode").into(),
                    String::new(),
                    None,
                ));
                if matches!(agent, "codex" | "opencode") {
                    builtin.push((
                        "default".into(),
                        self.say("切换到构建模式", "Switch to Build mode").into(),
                        String::new(),
                        None,
                    ));
                }
                if has_models {
                    builtin.push((
                        "model".into(),
                        self.say("选择模型", "Choose the model").into(),
                        String::new(),
                        None,
                    ));
                }
                if has_efforts {
                    builtin.push((
                        "effort".into(),
                        self.say("选择推理强度", "Choose reasoning effort").into(),
                        String::new(),
                        None,
                    ));
                }
                if chat.does("clear") {
                    builtin.push((
                        "clear".into(),
                        self.say(
                            "清除上下文并开始新聊天（别名 /new）",
                            "Clear context & start new chat (alias /new)",
                        )
                        .into(),
                        String::new(),
                        None,
                    ));
                } else if matches!(agent, "codex" | "antigravity") {
                    builtin.push((
                        "new".into(),
                        self.say("开始新聊天", "Start a new chat").into(),
                        String::new(),
                        None,
                    ));
                }
                if chat.does("compact") {
                    let hint = if agent == "claude" {
                        self.say("[说明]", "[instructions]").into()
                    } else {
                        String::new()
                    };
                    builtin.push((
                        "compact".into(),
                        self.say("压缩对话上下文", "Compact conversation context")
                            .into(),
                        hint,
                        None,
                    ));
                }
                builtin.push((
                    "goal".into(),
                    self.say(
                        "开启或管理目标自动验收续跑",
                        "Configure or stop auto-verify goal loop",
                    )
                    .into(),
                    self.say("[验收命令]", "[verify command]").into(),
                    None,
                ));
                builtin.push((
                    "btw".into(),
                    self.say(
                        "不打断当前对话的旁路快速提问",
                        "Ask a quick non-interrupting side question",
                    )
                    .into(),
                    self.say("<问题>", "<question>").into(),
                    Some("side"),
                ));

                let reserved = [
                    "plan", "default", "new", "model", "effort", "clear", "compact", "goal",
                    "resume", "usage", "fork", "side", "btw", "mcp",
                ];

                // Map scanned skills by lowercase name for Claude/Antigravity reconciliation.
                let mut scanned_by_name: HashMap<String, &Skill> = HashMap::new();
                for s in &chat.skills.items {
                    scanned_by_name.insert(s.name.to_lowercase(), s);
                }

                let mut reported_cmds: Vec<(String, String, String, Option<String>)> = Vec::new();
                let mut claude_reported_skill_names: std::collections::HashSet<String> =
                    std::collections::HashSet::new();
                let claude_has_reported = agent == "claude" && !chat.commands.is_empty();

                for raw in &chat.commands {
                    let name = raw["name"].as_str().unwrap_or_default().trim();
                    if name.is_empty() {
                        continue;
                    }
                    let low = name.to_lowercase();
                    if reserved.contains(&low.as_str()) {
                        continue;
                    }
                    let desc = raw["description"].as_str().unwrap_or_default().to_owned();
                    let hint = raw["argumentHint"].as_str().unwrap_or_default().to_owned();
                    if agent == "claude" && scanned_by_name.contains_key(&low) {
                        claude_reported_skill_names.insert(low);
                        continue;
                    }
                    if agent == "antigravity" {
                        if let Some(sk) = scanned_by_name.get(&low) {
                            if sk.description == desc {
                                continue;
                            }
                        }
                    }
                    let extra = scanned_by_name.contains_key(&low).then(|| {
                        self.say(
                            "也是技能名称 - 由智能体决定",
                            "Also a skill name - agent decides",
                        )
                        .to_owned()
                    });
                    reported_cmds.push((name.to_owned(), desc, hint, extra));
                }

                // `/resume` stands last (also found by `sessions`).
                let resume_entry = (
                    "resume".to_owned(),
                    self.say("打开智能体会话历史", "Open Agent Session History")
                        .to_owned(),
                    self.say("[搜索]", "[search]").to_owned(),
                    Some("sessions"),
                );

                let mut cmds: Vec<Offered> = Vec::new();
                let mut seen_cmd: std::collections::HashSet<String> =
                    std::collections::HashSet::new();
                for (name, about, hint, alias) in
                    builtin.into_iter().chain(std::iter::once(resume_entry))
                {
                    if !seen_cmd.insert(name.to_lowercase()) {
                        continue;
                    }
                    let Some(rank) = rank_match(q, &name, alias, &about) else {
                        continue;
                    };
                    cmds.push(Offered {
                        group: OfferGroup::Command,
                        title: format!("/{name}"),
                        becomes: format!("/{name} "),
                        hint,
                        about,
                        badge: None,
                        extra: None,
                        sign: Some("slash.circle"),
                        rank,
                    });
                }
                for (name, about, hint, extra) in reported_cmds {
                    if !seen_cmd.insert(name.to_lowercase()) {
                        continue;
                    }
                    let Some(rank) = rank_match(q, &name, None, &about) else {
                        continue;
                    };
                    cmds.push(Offered {
                        group: OfferGroup::Command,
                        title: format!("/{name}"),
                        becomes: format!("/{name} "),
                        hint,
                        about,
                        badge: None,
                        extra,
                        sign: Some("slash.circle"),
                        rank,
                    });
                }
                cmds.sort_by_key(|it| it.rank);
                cmds.truncate(MAX_COMMANDS);

                // Skills for `/` (Claude & Antigravity; Codex uses `$`).
                let mut skills: Vec<Offered> = Vec::new();
                if agent != "codex" {
                    for s in &chat.skills.items {
                        let low = s.name.to_lowercase();
                        if claude_has_reported && !claude_reported_skill_names.contains(&low) {
                            continue;
                        }
                        if seen_cmd.contains(&low) {
                            continue;
                        }
                        let Some(rank) = rank_match(q, &s.name, None, &s.description) else {
                            continue;
                        };
                        let extra = (s.sources_count > 1).then(|| {
                            if self.chinese {
                                format!("{} 个来源 - 由智能体解析", s.sources_count)
                            } else {
                                format!("{} sources - agent resolves", s.sources_count)
                            }
                        });
                        skills.push(Offered {
                            group: OfferGroup::Skill,
                            title: format!("/{}", s.name),
                            becomes: format!("/{} ", s.name),
                            hint: String::new(),
                            about: s.description.clone(),
                            badge: Some(self.skill_source_badge(&s.source_kind)),
                            extra,
                            sign: Some("shippingbox"),
                            rank,
                        });
                    }
                    skills.sort_by_key(|it| it.rank);
                    skills.truncate(MAX_SKILLS);
                }

                // When searching, put whichever section holds the best match first (commands win ties).
                let mut all = Vec::with_capacity(cmds.len() + skills.len());
                let skill_wins = !q.is_empty()
                    && skills
                        .first()
                        .zip(cmds.first())
                        .is_some_and(|(s, c)| s.rank < c.rank);
                if skill_wins {
                    all.extend(skills);
                    all.extend(cmds);
                } else {
                    all.extend(cmds);
                    all.extend(skills);
                }
                Some((asked, all))
            }
        }
    }

    fn step_offer(&mut self, chat: &str, by: isize) {
        let count = self.chats.get(chat).and_then(|it| self.offered(it));
        let count = count.map_or(0, |it| it.1.len()) as isize;
        if count > 0 {
            self.write_in(chat, |it| {
                it.at = (it.at as isize + by).rem_euclid(count) as usize;
            });
        }
    }

    fn take_offer(&mut self, chat: &str, at: Option<usize>) {
        let Some(own) = self.chats.get(chat) else {
            return;
        };
        let Some((asked, offered)) = self.offered(own) else {
            return;
        };
        if offered.is_empty() {
            return;
        }
        let at = at.unwrap_or(own.writing.at).min(offered.len() - 1);
        let becomes = &offered[at].becomes;
        let writing = &own.writing;
        let end = place(&writing.text, writing.caret);
        // Replace partial word behind caret and one trailing space if present.
        let rest_raw = &writing.text[end..];
        let rest = rest_raw
            .strip_prefix(|c: char| !c.is_whitespace())
            .unwrap_or(rest_raw);
        let rest = rest.trim_start_matches(|c: char| !c.is_whitespace());
        let rest = rest.strip_prefix(' ').unwrap_or(rest);
        let text = format!("{}{becomes}{rest}", &writing.text[..asked.start]);
        let caret = units(&text[..asked.start + becomes.len()]);
        self.write_in(chat, |it| {
            (it.text, it.caret, it.at) = (text, caret, 0);
            it.put = (it.put.0 + 1, caret);
        });
    }

    /// Enter on a command at the start sends it immediately; on a skill/mid-text/file completes it.
    fn settle_offer(&mut self, id: &str, at: Option<usize>) {
        let decision = self.chats.get(id).and_then(|chat| {
            let (asked, offered) = self.offered(chat)?;
            if offered.is_empty() {
                return None;
            }
            let idx = at.unwrap_or(chat.writing.at).min(offered.len() - 1);
            let chosen = &offered[idx];
            let send_now = matches!(asked.offer, Offers::Commands { at_start: true })
                && chosen.group == OfferGroup::Command;
            Some((send_now, chosen.title.clone(), idx))
        });
        let Some((send_now, title, idx)) = decision else {
            return;
        };
        if send_now {
            self.write_in(id, |it| {
                it.text = title;
                it.caret = units(&it.text);
                it.put = (it.put.0 + 1, it.caret);
            });
            self.send_chat(id, SendDelivery::Default);
        } else {
            self.take_offer(id, Some(idx));
        }
    }

    /// Goes through what the user sent before, like a shell does.
    fn recall(&mut self, id: &str, back: bool) {
        let Some(chat) = self.chats.get_mut(id) else {
            return;
        };
        let found = {
            let book = chat.book.borrow();
            let sent: Vec<(&str, &str)> = book.journal.sent().collect();
            let now = chat.writing.recalling();
            let at = now.and_then(|now| sent.iter().position(|it| it.0 == now));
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
        self.write_in(id, |it| {
            (it.caret, it.at) = (units(&text), 0);
            it.put = (it.put.0 + 1, it.caret);
            it.declined = text.starts_with('/').then_some(0);
            (it.text, it.recalled) = (text, found);
        });
    }

    /// Puts words where the caret is, such as the path of a file that was dropped.
    pub(in crate::desk) fn insert_in_chat(&mut self, chat: &str, words: &str) {
        self.write_in(chat, |it| {
            let at = place(&it.text, it.caret);
            let gap = it.text[..at].ends_with(|it: char| !it.is_whitespace());
            let words = format!("{}{words} ", if gap { " " } else { "" });
            it.text.insert_str(at, &words);
            it.caret += units(&words);
            it.put = (it.put.0 + 1, it.caret);
            it.focused = true;
        });
    }

    /// Inserts a trigger prefix (`@` or `/`) at the caret without a trailing space so autocomplete opens.
    pub(in crate::desk) fn trigger_composer_token(&mut self, chat: &str, token: &str) {
        self.write_in(chat, |it| {
            let at = place(&it.text, it.caret);
            let gap = it.text[..at].ends_with(|c: char| !c.is_whitespace());
            let inserted = if gap {
                format!(" {token}")
            } else {
                token.to_owned()
            };
            it.text.insert_str(at, &inserted);
            it.caret += units(&inserted);
            it.put = (it.put.0 + 1, it.caret);
            it.declined = None;
            it.focused = true;
        });
        self.look_for_mentions(chat);
        self.look_for_skills(chat, false);
        self.tree.focus("composer");
    }

    /// Pictures go along with the message; of other files the agent gets the path.
    pub(in crate::desk) fn attach(&mut self, chat: &str, paths: &[String]) {
        let root = self.chat_folder(chat);
        for path in paths {
            if is_picture(path) {
                let picture = Picture::of(path);
                self.write_in(chat, |it| {
                    if !it.pictures.iter().any(|it| it.path == picture.path) {
                        it.pictures.push(picture);
                    }
                    it.focused = true;
                });
            } else {
                let short = within(path, &root).unwrap_or(path);
                self.insert_in_chat(chat, &format!("@{short}"));
            }
        }
    }

    /// Keeps a picture that was pasted, which no file has yet.
    fn attach_pasted(&mut self, chat: &str, png: &[u8]) {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let request = json!({ "png": { "$": "bytes", "v": STANDARD.encode(png) }, "keep": true });
        let own = chat.to_owned();
        let channel = "clipboard:saveImageAsTempFile";
        self.client.ask(channel, vec![request], move |desk, saved| {
            match saved.as_ref().ok().and_then(Value::as_str) {
                Some(path) => desk.attach(&own, &[path.to_owned()]),
                None => {
                    let said = desk.say("图片没有保存下来", "The picture could not be saved");
                    desk.complain(said);
                }
            }
        });
    }

    /// Saves a long plain-text paste into `<data>/native-chat-pastes/gugugaga-paste-*.txt`.
    fn attach_long_text(&mut self, chat: &str, text: String) {
        if let Some(c) = self.chats.get_mut(chat) {
            c.writing.saving_pastes += 1;
        }
        let own = chat.to_owned();
        let req = json!({ "text": text, "keep": true });
        self.client.ask(
            "clipboard:savePastedTextAsFile",
            vec![req],
            move |desk, ans| {
                if let Some(c) = desk.chats.get_mut(&own) {
                    c.writing.saving_pastes = c.writing.saving_pastes.saturating_sub(1);
                }
                match ans.as_ref().ok().and_then(Value::as_str) {
                    Some(path) => {
                        let p = path.to_owned();
                        desk.write_in(&own, |it| {
                            if !it.pasted_texts.contains(&p) {
                                it.pasted_texts.push(p);
                            }
                            it.focused = true;
                        });
                    }
                    None => {
                        let msg = desk
                            .say(
                                "此粘贴内容未保存。请重新粘贴或将其移除",
                                "This paste was not saved. Paste it again or remove it.",
                            )
                            .to_owned();
                        desk.complain(msg);
                    }
                }
            },
        );
    }

    pub(in crate::desk) fn open_pasted_preview(&mut self, path: &str) {
        match std::fs::metadata(path) {
            Ok(meta) => {
                let len = meta.len() as usize;
                let too_large = len > MAX_COPY_BYTES;
                let content = if too_large {
                    std::fs::read(path)
                        .map(|b| String::from_utf8_lossy(&b[..b.len().min(65_536)]).into_owned())
                        .unwrap_or_default()
                } else {
                    std::fs::read_to_string(path).unwrap_or_default()
                };
                self.pasted_preview = Some(PastedPreview {
                    path: path.to_owned(),
                    content,
                    too_large,
                    copied: false,
                });
            }
            Err(_) => {
                let msg = self
                    .say("找不到该粘贴文件", "Could not read the pasted text file")
                    .to_owned();
                self.complain(msg);
            }
        }
    }

    pub(in crate::desk) fn pasted_preview_layer(&self) -> Option<Element> {
        let preview = self.pasted_preview.as_ref()?;
        let theme = &self.theme;
        let fname = Path::new(&preview.path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&preview.path);
        let is_paste = fname.starts_with("gugugaga-paste-") && fname.ends_with(".txt");
        let title = if is_paste {
            self.say("粘贴的文本", "Pasted text").to_owned()
        } else {
            fname.to_owned()
        };
        let copy_label = if preview.copied {
            self.say("已复制内容", "Copied contents")
        } else {
            self.say("复制内容", "Copy contents")
        };
        let path_open = preview.path.clone();
        let too_large = preview.too_large;
        let content_copy = preview.content.clone();
        let copy_btn = button(
            theme,
            copy_label,
            Kind::Secondary,
            on(move |desk| {
                if too_large {
                    let msg = desk
                        .say("文件过大，无法复制", "Too large to copy")
                        .to_owned();
                    return desk.complain(msg);
                }
                gugugaga_kit::clipboard::write(&content_copy);
                if let Some(p) = &mut desk.pasted_preview {
                    p.copied = true;
                }
                desk.later(std::time::Duration::from_millis(1500), |desk| {
                    if let Some(p) = &mut desk.pasted_preview {
                        p.copied = false;
                    }
                });
            }),
        )
        .height(28.0);
        let open_btn = button(
            theme,
            self.say("在编辑器中打开", "Open in editor"),
            Kind::Quiet,
            on(move |desk| {
                desk.pasted_preview = None;
                desk.open_document(&path_open, Opening::default());
            }),
        )
        .height(28.0);
        let close_btn = symbol(
            theme,
            "xmark",
            self.say("关闭", "Close"),
            on(|desk| desk.pasted_preview = None),
        );
        let header = row([
            icon("doc.text", 14.0, theme.muted_foreground),
            words(title, 14.0, theme.foreground).semibold().grow(),
            copy_btn,
            open_btn,
            close_btn,
        ])
        .gap(8.0)
        .pad(12.0, 14.0, 10.0, 14.0);

        let body_lines: Vec<Element> = preview
            .content
            .lines()
            .take(2000)
            .map(|l| words(l, 12.0, theme.foreground).mono())
            .collect();
        let max_h = (self.size.height * 0.78).max(240.0);
        let body =
            scroll([column(body_lines).gap(2.0).pad(12.0, 16.0, 14.0, 16.0)]).up_to(max_h - 60.0);
        let panel = column([header, line(theme.border), body])
            .width((self.size.width - 80.0).clamp(480.0, 820.0))
            .max_height(max_h);
        Some(floating(theme, "pasted preview", panel))
    }

    fn pick_files(&mut self, chat: &str) {
        let own = chat.to_owned();
        self.client
            .ask("shell:pickAttachments", vec![], move |desk, chosen| {
                let paths = serde_json::from_value::<Vec<String>>(chosen.unwrap_or_default());
                desk.attach(&own, &paths.unwrap_or_default());
            });
    }

    fn apply_model_arg(&mut self, id: &str, arg: &str) {
        let low = arg.trim().to_lowercase();
        let stripped = low.strip_prefix("claude ").unwrap_or(&low);
        let matched = self.chats.get(id).and_then(|c| {
            let models = c.options["models"].as_array()?;
            models.iter().find_map(|m| {
                let mid = m["id"].as_str()?;
                let lbl = m["label"].as_str().unwrap_or_default().to_lowercase();
                let lbl_s = lbl.strip_prefix("claude ").unwrap_or(&lbl);
                if mid.eq_ignore_ascii_case(arg.trim())
                    || mid.eq_ignore_ascii_case(stripped)
                    || lbl == low
                    || lbl_s == stripped
                {
                    Some(mid.to_owned())
                } else {
                    None
                }
            })
        });
        let value = matched.unwrap_or_else(|| arg.trim().to_owned());
        let request = json!({ "sessionId": id, "key": "model", "value": value });
        let own = id.to_owned();
        let shown = arg.trim().to_owned();
        self.client
            .call("agentSession.setOption", request, move |desk, done| {
                if done.is_err() {
                    let msg = if desk.chinese {
                        format!("无法应用模型 {shown}")
                    } else {
                        format!("Could not apply model {shown}.")
                    };
                    desk.complain(msg);
                }
                desk.load_chat_options(&own);
            });
    }

    fn apply_effort_arg(&mut self, id: &str, arg: &str) {
        let low = arg.trim().to_lowercase();
        let matched = self.chats.get(id).and_then(|c| {
            let models = c.options["models"]
                .as_array()
                .filter(|a| !a.is_empty())
                .map(Vec::as_slice)
                .unwrap_or_else(|| self.known_models(&c.agent));
            let cur = c.options["current"]["model"].as_str().unwrap_or_default();
            let model = resolve_model(models, cur)?;
            model["efforts"].as_array()?.iter().find_map(|e| {
                let val = e["value"].as_str()?;
                let lbl = e["label"].as_str().unwrap_or_default();
                if val.eq_ignore_ascii_case(&low) || lbl.eq_ignore_ascii_case(&low) {
                    Some(val.to_owned())
                } else {
                    None
                }
            })
        });
        let value = matched.unwrap_or_else(|| arg.trim().to_owned());
        let request = json!({ "sessionId": id, "key": "effort", "value": value });
        let own = id.to_owned();
        let shown = arg.trim().to_owned();
        self.client
            .call("agentSession.setOption", request, move |desk, done| {
                if done.is_err() {
                    let msg = if desk.chinese {
                        format!("无法应用推理强度 {shown}")
                    } else {
                        format!("Could not apply effort {shown}.")
                    };
                    desk.complain(msg);
                }
                desk.load_chat_options(&own);
            });
    }

    /// Whether default send (Enter / configured send key) queues while this chat is working.
    /// Defaults to safe queueing (`nativeChatQueueFollowUps != false`), and ACP models without
    /// mid-turn injection always default to queueing on Enter to avoid accidental interruption.
    fn default_send_queues(&self, chat: &Chat) -> bool {
        !chat.can_inject_steer() || self.settings["nativeChatQueueFollowUps"] != false
    }

    /// Sends what is written. While the agent works it steers or queues according to `delivery`.
    pub(in crate::desk) fn send_chat(&mut self, id: &str, delivery: SendDelivery) {
        self.cancel_steer_preview();
        let Some(chat) = self.chats.get(id) else {
            return;
        };
        let waits = match delivery {
            SendDelivery::Queue => true,
            SendDelivery::Steer => false,
            SendDelivery::Default => self.default_send_queues(chat),
            SendDelivery::Alternate => !self.default_send_queues(chat),
        };
        if chat.worktree_making.is_some() {
            let msg = self
                .say(
                    "正在准备隔离 Worktree，请稍候或先处理上方提示",
                    "Preparing isolated worktree — wait or resolve the banner above.",
                )
                .to_owned();
            return self.tell(msg, None);
        }
        if chat.writing.saving_pastes > 0 {
            let msg = self
                .say("正在保存粘贴的文本…", "Saving pasted text…")
                .to_owned();
            return self.tell(msg, None);
        }
        let code_draft = chat.code_block.code.trim().to_owned();
        if chat.writing.is_empty() && code_draft.is_empty() {
            if delivery == SendDelivery::Alternate {
                self.send_first_queued(id);
            }
            return;
        }
        let mut text = chat.writing.text.trim().to_owned();
        let pinned_skills = chat.pinned_skills.clone();
        let code_lang = chat.code_block.language.trim().to_owned();
        let pictures = chat.writing.paths();
        let pasted_texts = chat.writing.pasted_texts.clone();
        let quotes = chat.writing.quotes.clone();
        let agent = chat.agent.clone();
        let does_clear = chat.does("clear");
        let does_compact = chat.does("compact");
        let has_attachments =
            !pictures.is_empty() || !pasted_texts.is_empty() || !quotes.is_empty();

        // Handle leading slash commands before regular sending.
        if let Some((cmd, rest, multiline)) = split_slash_command(&text) {
            let cmd = cmd.to_lowercase();
            let rest = rest.to_owned();
            match cmd.as_str() {
                "plan" | "default" => {
                    let mode = if cmd == "plan" { "plan" } else { "default" };
                    self.set_chat_option(id, "interactionMode", mode);
                    if rest.is_empty() && !has_attachments {
                        self.write_in(id, Writing::clear);
                        return;
                    }
                    // Continue sending the rest of the text / attachments in the new mode.
                    text = rest;
                }
                "model" if !multiline && !has_attachments => {
                    self.write_in(id, Writing::clear);
                    if rest.is_empty() {
                        self.open_model_picker(id);
                    } else {
                        self.apply_model_arg(id, &rest);
                    }
                    return;
                }
                "effort" if !multiline && !has_attachments => {
                    self.write_in(id, Writing::clear);
                    if rest.is_empty() {
                        let available: Vec<String> = self
                            .chats
                            .get(id)
                            .and_then(|c| {
                                let cur = c.options["current"]["model"].as_str().unwrap_or("");
                                let list = c.options["models"].as_array()?;
                                let m = resolve_model(list, cur)?;
                                let arr = m["efforts"].as_array()?;
                                Some(
                                    arr.iter()
                                        .filter_map(|e| e["value"].as_str().map(ToOwned::to_owned))
                                        .collect(),
                                )
                            })
                            .unwrap_or_default();
                        let msg = if available.is_empty() {
                            self.say(
                                "当前模型不支持调整推理强度",
                                "The active model does not support reasoning effort levels",
                            )
                            .to_owned()
                        } else if self.chinese {
                            format!(
                                "可用推理强度：{} — 点击输入框右侧强度胶囊或输入 /effort <档位>",
                                available.join(" / ")
                            )
                        } else {
                            format!(
                                "Available effort levels: {} — use the effort pill or /effort <level>",
                                available.join(" / ")
                            )
                        };
                        self.tell(msg, None);
                    } else {
                        self.apply_effort_arg(id, &rest);
                    }
                    return;
                }
                "resume" if !multiline => {
                    if self.workspace.is_none() {
                        let msg = self
                            .say(
                                "此聊天的工作区尚未加载，请稍后再试一次 /resume",
                                "This chat's workspace isn't loaded yet. Try /resume again in a moment.",
                            )
                            .to_owned();
                        return self.complain(msg);
                    }
                    // Clear text, keep pictures.
                    self.write_in(id, |it| {
                        it.text.clear();
                        it.caret = 0;
                        it.put = (it.put.0 + 1, 0);
                    });
                    self.open_history_for(Scope::Workspace, Some(agent), rest);
                    return;
                }
                "clear" | "new" if !multiline => {
                    if !rest.is_empty() {
                        let msg = if self.chinese {
                            format!("请使用 /{cmd}，不要附带参数")
                        } else {
                            format!("Use /{cmd} without arguments.")
                        };
                        return self.complain(msg);
                    }
                    if has_attachments {
                        let msg = self
                            .say(
                                "使用聊天会话命令前，请先移除附件",
                                "Remove attachments before using a chat-session command.",
                            )
                            .to_owned();
                        return self.complain(msg);
                    }
                    if !does_clear {
                        let msg = if self.chinese {
                            format!("此聊天主机不支持 /{cmd}")
                        } else {
                            format!("/{cmd} is not supported by this chat host.")
                        };
                        return self.complain(msg);
                    }
                    let envelope = json!({ "sessionId": id, "clientOperationId": new_id() });
                    let params = json!({
                        "sessionId": id,
                        "envelope": envelope,
                        "command": "clear",
                        "instructions": "",
                    });
                    self.write_in(id, Writing::clear);
                    self.client
                        .call("agentSession.conversationCommand", params, |desk, sent| {
                            if let Err(err) = sent {
                                desk.complain(err);
                            }
                        });
                    return;
                }
                "btw" | "side" => {
                    self.write_in(id, Writing::clear);
                    self.send_btw(id, &rest);
                    return;
                }
                "goal" if !multiline => {
                    self.write_in(id, Writing::clear);
                    let arg = rest.trim();
                    match arg.to_lowercase().as_str() {
                        "" => self.open_goal_modal(id, None),
                        "stop" | "off" | "pause" => self.stop_chat_goal(id),
                        "clear" | "reset" => self.clear_chat_goal(id),
                        _ => self.enable_chat_goal(id, "", arg, 5),
                    }
                    return;
                }
                "compact" => {
                    if has_attachments {
                        let msg = self
                            .say(
                                "使用聊天会话命令前，请先移除附件",
                                "Remove attachments before using a chat-session command.",
                            )
                            .to_owned();
                        return self.complain(msg);
                    }
                    if !does_compact {
                        let msg = self
                            .say(
                                "此聊天主机不支持 /compact",
                                "/compact is not supported by this chat host.",
                            )
                            .to_owned();
                        return self.complain(msg);
                    }
                    let envelope = json!({ "sessionId": id, "clientOperationId": new_id() });
                    let params = json!({
                        "sessionId": id,
                        "envelope": envelope,
                        "command": "compact",
                        "instructions": rest,
                    });
                    self.write_in(id, Writing::clear);
                    self.client
                        .call("agentSession.conversationCommand", params, |desk, sent| {
                            if let Err(err) = sent {
                                desk.complain(err);
                            }
                        });
                    return;
                }
                _ => {}
            }
        }

        // Prepend pinned skills and append dedicated code-block drawer content if present.
        let mut full_text = String::new();
        if !pinned_skills.is_empty() {
            let prefix = if agent == "codex" { "$" } else { "/" };
            let tags: Vec<String> = pinned_skills
                .iter()
                .map(|s| format!("{prefix}{s}"))
                .collect();
            full_text.push_str(&tags.join(" "));
            if !text.is_empty() {
                full_text.push(' ');
            }
        }
        full_text.push_str(&text);
        if !code_draft.is_empty() {
            if !full_text.is_empty() {
                full_text.push_str("\n\n");
            }
            full_text.push_str(&format!("```{code_lang}\n{code_draft}\n```"));
            if let Some(c) = self.chats.get_mut(id) {
                c.code_block.code.clear();
                c.code_block.open = false;
            }
        }
        if !pasted_texts.is_empty() {
            let tokens: Vec<String> = pasted_texts.iter().map(|p| format_at_path(p)).collect();
            if !full_text.is_empty() {
                full_text.push('\n');
            }
            full_text.push_str(&tokens.join(" "));
        }

        let reply_target = self.chats.get(id).and_then(|c| c.reply_to.clone());
        let with_q = with_quotes(&quotes, &full_text);
        let final_text = match &reply_target {
            Some(target) => super::reply::format_reply(target, &with_q),
            None => with_q,
        };

        let is_global = self.is_global_chat(id);
        let src_ws = (!is_global)
            .then(|| {
                self.chat_of
                    .get(id)
                    .map(|(w, _, _)| w.clone())
                    .or_else(|| self.workspace.clone())
            })
            .flatten()
            .filter(|w| !w.is_empty() && w != crate::backend::chat::GLOBAL_WORKSPACE);
        let isolate_target = self
            .chats
            .get(id)
            .filter(|c| c.is_empty() && !c.working && c.draft_worktree)
            .and_then(|c| {
                let home = self.chat_home(id)?;
                let ok = home.git
                    && !home.project.is_empty()
                    && self
                        .projects
                        .iter()
                        .any(|p| p.id == home.project && !p.folder);
                if !ok {
                    return None;
                }
                let base = c
                    .draft_worktree_base
                    .clone()
                    .or_else(|| self.repo(&home).and_then(|r| r.branch.clone()));
                Some((home.project, base))
            });
        if let Some((project, base_branch)) = isolate_target {
            let making = super::WorktreeMaking {
                project,
                source_workspace: src_ws,
                base_branch,
                raw_text: text,
                final_text,
                pictures,
                pasted_texts,
                quotes,
                busy: true,
                error: None,
            };
            if let Some(chat) = self.chats.get_mut(id) {
                chat.reply_to = None;
                chat.worktree_making = Some(making);
            }
            self.write_in(id, Writing::clear);
            self.begin_chat_worktree_send(id);
            return;
        }

        let operation = new_id();
        let envelope = json!({ "sessionId": id, "clientOperationId": operation });
        let body = message(&final_text, &pictures);
        let mut params = json!({ "sessionId": id, "envelope": envelope, "body": body });
        params["delivery"] = json!(if waits { "queue-if-active" } else { "steer" });

        let scroll_on_send = self.settings["nativeChatScrollToLatestOnSend"] != false;
        if let Some(chat) = self.chats.get_mut(id) {
            chat.reply_to = None;
            if scroll_on_send {
                chat.go_to_end();
            }
        }
        if let Some(g) = self.global_chats.get_mut(id) {
            g.has_messages = true;
            g.status = Some("working".into());
            g.updated = crate::backend::now();
            if g.title.trim().is_empty() && !text.trim().is_empty() {
                g.title = text.trim().chars().take(60).collect();
            }
        }
        self.write_in(id, Writing::clear);
        let own = id.to_owned();
        let restore_reply = reply_target;
        self.client
            .call("agentSession.send", params, move |desk, sent| {
                let Err(error) = sent else { return };
                if let Some(target) = restore_reply {
                    if let Some(c) = desk.chats.get_mut(&own) {
                        if c.reply_to.is_none() {
                            c.reply_to = Some(target);
                        }
                    }
                }
                desk.write_in(&own, |it| {
                    if it.text.is_empty() {
                        it.text.clone_from(&text);
                        it.caret = units(&text);
                        it.put = (it.put.0 + 1, it.caret);
                    }
                    for quote in quotes {
                        it.quote(quote);
                    }
                    for p in pasted_texts {
                        if !it.pasted_texts.contains(&p) {
                            it.pasted_texts.push(p);
                        }
                    }
                });
                desk.attach(&own, &pictures);
                let told = if error == "turn_active" {
                    desk.say(
                        "它还在工作，停下来之后才能用这个命令",
                        "It is still working. Stop it before you use this command",
                    )
                    .to_owned()
                } else {
                    error
                };
                desk.complain(told);
            });
    }

    pub(in crate::desk) fn stop_chat(&mut self, id: &str) {
        let turn = self.chats.get(id).and_then(|it| {
            let book = it.book.borrow();
            book.journal.running().map(|it| it.id.clone())
        });
        if let Some(chat) = self.chats.get_mut(id) {
            chat.stopping = chat.working;
        }
        let request = json!({ "sessionId": id, "turnId": turn });
        self.client
            .call("agentSession.cancel", request, |desk, done| {
                if let Err(error) = done {
                    desk.complain(error);
                }
            });
    }

    pub(super) fn set_chat_option(&mut self, id: &str, key: &str, value: &str) {
        let known_models = self
            .chats
            .get(id)
            .map(|c| self.known_models(&c.agent).to_vec())
            .unwrap_or_default();
        if let Some(chat) = self.chats.get_mut(id) {
            chat.options_seq = chat.options_seq.wrapping_add(1);
            chat.options["current"][key] = match value {
                "true" | "false" => json!(value == "true"),
                _ => json!(value),
            };
            if key == "model" {
                let models = chat.options["models"]
                    .as_array()
                    .filter(|a| !a.is_empty())
                    .map(Vec::as_slice)
                    .unwrap_or(&known_models);
                if let Some(m) = resolve_model(models, value) {
                    let cur_e = chat.options["current"]["effort"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned);
                    let next_e =
                        crate::backend::chat::models::resolve_effort_for_model(m, cur_e.as_deref())
                            .map(ToOwned::to_owned);
                    match next_e {
                        None => {
                            if let Some(obj) = chat.options["current"].as_object_mut() {
                                obj.shift_remove("effort");
                            }
                        }
                        Some(clamped) if cur_e.is_some() && cur_e.as_deref() != Some(&clamped) => {
                            chat.options["current"]["effort"] = json!(clamped);
                        }
                        _ => {}
                    }
                }
            }
        }
        let request = json!({ "sessionId": id, "key": key, "value": value });
        let own = id.to_owned();
        self.client
            .call("agentSession.setOption", request, move |desk, done| {
                if let Err(error) = done {
                    desk.complain(error);
                }
                desk.load_chat_options(&own);
            });
    }

    // ---- what it looks like ----

    pub(super) fn composer(&self, chat: &Chat, width: f64, high: f64) -> Element {
        let theme = &self.theme;
        let writing = &chat.writing;
        let look = ChatLook::from_settings(&self.settings, theme);
        let hint = self.say(
            "随心输入，@ 引用文件，/ 使用命令",
            "Ask anything. @ for files, / for commands",
        );
        let mut text = typed(theme, &writing.text, hint);
        let id = || chat.id.clone();
        text.size = look.text_size;
        text.multiline = true;
        text.spellcheck = self.settings["nativeChatComposerSpellcheck"] != false;
        text.focused = writing.focused && chat.editing_queued.is_none();
        text.caret = Some(writing.put);
        let own = id();
        text.edited = Some(hears(move |desk: &mut Self, (text, caret)| {
            desk.typed_in_chat(&own, text, caret);
        }));
        let own = id();
        text.blurred = Some(hears(move |desk: &mut Self, ()| {
            desk.write_in(&own, |it| it.focused = false);
        }));
        let own = id();
        let existing_len = writing.text.len();
        text.pasted = Some(Rc::new(move |pasted| {
            let own = own.clone();
            match pasted {
                Pasted::Files(files) => {
                    crate::desk::enter(move |desk| desk.attach(&own, &files));
                    true
                }
                Pasted::Picture(png) => {
                    crate::desk::enter(move |desk| desk.attach_pasted(&own, &png));
                    true
                }
                Pasted::Text(s) => {
                    if s.len() >= LONG_PASTE_THRESHOLD
                        || s.encode_utf16().count() >= LONG_PASTE_THRESHOLD
                        || existing_len + s.len() > MAX_MESSAGE_BYTES
                    {
                        if s.len() > MAX_COPY_BYTES {
                            crate::desk::enter(move |desk| {
                                let msg = desk
                                    .say(
                                        "此次粘贴会使消息超过单条消息 256 KB 的上限。请缩短后再粘贴",
                                        "This paste would put your message over the 256 KB limit for one message. Shorten it, then paste again.",
                                    )
                                    .to_owned();
                                desk.complain(msg);
                            });
                        } else {
                            crate::desk::enter(move |desk| desk.attach_long_text(&own, s));
                        }
                        true
                    } else {
                        false
                    }
                }
            }
        }));
        let recalling = writing.recalling().is_some();
        let has_sent = || chat.book.borrow().journal.sent().next().is_some();
        let has_offers = self
            .offered(chat)
            .is_some_and(|(_, items)| !items.is_empty());
        let send_mode = SendMode::from_settings(&self.settings);
        text.enter_mode = Some(if has_offers {
            "enter"
        } else {
            match send_mode {
                SendMode::Enter => "enter",
                SendMode::ModEnter => "mod-enter",
                SendMode::ShiftEnter => "shift-enter",
            }
        });
        let state = State {
            offers: has_offers,
            offer_menu_open: self.asked_in(&chat.id).is_some() && writing.focused,
            works: chat.working,
            replying: chat.reply_to.is_some(),
            empty: writing.is_empty(),
            back: recalling || writing.is_blank() && has_sent(),
            forward: recalling,
            send_mode,
        };
        let own = id();
        text.key = Some(Rc::new(move |key| chat_key(&own, key, state)));

        let mut parts: Vec<Element> = Vec::new();
        if self.compact_question(chat, high) {
            text.placeholder = self.say("另发一条消息…", "Send a separate message…").into();
            let cid = id();
            let open = symbol(
                theme,
                "chevron.up",
                self.say("展开输入框并收起提问", "Expand composer and fold question"),
                on(move |desk| desk.expand_while_answering(&cid)),
            )
            .size(24.0, 24.0)
            .place(Some(5.0), Some(7.0), None, None);
            let own = id();
            let field = field(text)
                .name("composer")
                .key("composer")
                .min_height(22.0)
                .max_height(28.0);
            return column([column([field, open])
                .key(format!("composer box {}", chat.id))
                .pad(6.0, 37.0, 6.0, 12.0)
                .radius(11.0)
                .border(theme.border)
                .background(theme.card)
                .on_drop(hears(move |desk: &mut Self, files: Vec<String>| {
                    desk.attach(&own, &files)
                }))]);
        }
        // Top-edge draggable resize handle (double-click resets to auto height).
        let cid_drag = id();
        let cid_reset = id();
        let compact = high < 510.0 || width < 460.0;
        let min_height = if compact { 30.0 } else { 44.0 };
        let max_height =
            (high * if chat.waiting.is_empty() { 0.43 } else { 0.22 }).clamp(44.0, 420.0);
        let cur_h = chat.composer_height.unwrap_or(min_height).min(max_height);
        let resize_handle = row([row([]).size(28.0, 2.0).radius(1.0).background(theme.border)])
            .name("composer resize handle")
            .hint(self.say(
                "上下拖动调整输入框高度（双击恢复自动高度）",
                "Drag vertically to resize composer (double-click to reset height)",
            ))
            .justify(Align::Center)
            .height(8.0)
            .cursor(Cursor::ResizeRows)
            .on_drag(hears(move |desk: &mut Self, drag: Drag| {
                if let Some(c) = desk.chats.get_mut(&cid_drag) {
                    let from = *c.composer_drag_from.get_or_insert(cur_h);
                    // Dragging upward (negative y) increases composer height.
                    c.composer_height = Some((from - drag.y).clamp(44.0, 420.0));
                    if drag.ended {
                        c.composer_drag_from = None;
                    }
                }
            }))
            .on_click(hears(move |desk: &mut Self, click: Click| {
                if click.count >= 2 {
                    if let Some(c) = desk.chats.get_mut(&cid_reset) {
                        c.composer_height = None;
                        c.composer_drag_from = None;
                    }
                }
            }));
        parts.push(resize_handle);

        // Pinned skills strip (auto-prepended to messages until unpinned).
        if !chat.pinned_skills.is_empty() {
            let prefix = if chat.agent == "codex" { "$" } else { "/" };
            let chips: Vec<Element> = chat
                .pinned_skills
                .iter()
                .map(|sk| {
                    let (cid_rm, sk_rm) = (id(), sk.clone());
                    row([
                        icon("pin.fill", 10.0, theme.primary),
                        words(format!("{prefix}{sk}"), 11.5, theme.primary)
                            .mono()
                            .medium(),
                        symbol(
                            theme,
                            "xmark",
                            self.say("取消常驻技能", "Unpin skill"),
                            on(move |desk| desk.toggle_pin_skill(&cid_rm, &sk_rm)),
                        )
                        .size(16.0, 16.0),
                    ])
                    .name(format!("pinned skill {sk}"))
                    .gap(4.0)
                    .height(22.0)
                    .pad(0.0, 3.0, 0.0, 7.0)
                    .radius(6.0)
                    .border(theme.primary.alpha(0.35))
                    .background(theme.primary.alpha(0.10))
                })
                .collect();
            parts.push(row(chips).gap(5.0).wrap().pad(0.0, 0.0, 4.0, 0.0));
        }

        if let Some(target) = &chat.reply_to {
            let who = if target.is_user {
                self.say("正在回复你的消息", "Replying to your message")
                    .to_owned()
            } else if self.chinese {
                format!("正在回复 {}", target.author)
            } else {
                format!("Replying to {}", target.author)
            };
            let excerpt = target.first_line().to_owned();
            let (c_go, item_id) = (id(), target.item_id.clone());
            let go = on(move |desk: &mut Self| desk.scroll_message_to_top(&c_go, &item_id));
            let c_cancel = id();
            let cancel = on(move |desk: &mut Self| desk.cancel_reply(&c_cancel));
            let jump_btn = row([
                words(excerpt, 12.0, theme.muted_foreground).shrink(),
                icon("arrow.up.right", 10.0, theme.muted_foreground),
            ])
            .name(self.say("显示原消息", "Show the original message"))
            .hint(self.say("显示原消息", "Show the original message"))
            .gap(4.0)
            .grow()
            .on_click(go);
            let strip = row([
                icon("arrowshape.turn.up.left", 11.5, theme.muted_foreground),
                words(who, 12.0, theme.foreground).medium(),
                jump_btn,
                symbol(theme, "xmark", self.say("取消回复", "Cancel reply"), cancel)
                    .size(20.0, 20.0),
            ])
            .name("reply strip")
            .gap(6.0)
            .pad(4.0, 8.0, 6.0, 8.0)
            .radius(8.0)
            .background(theme.muted.alpha(0.55));
            parts.push(strip);
        }
        parts.extend(self.quote_chips(chat));
        if !writing.pasted_texts.is_empty() || writing.saving_pastes > 0 {
            let mut chips = Vec::new();
            for p in &writing.pasted_texts {
                let p_open = p.clone();
                let (own_restore, p_restore) = (id(), p.clone());
                let (own_rm, p_rm) = (id(), p.clone());
                chips.push(
                    row([
                        icon("doc.text", 12.0, theme.muted_foreground),
                        words(
                            self.say("粘贴的文本", "Pasted text"),
                            12.0,
                            theme.foreground,
                        )
                        .medium(),
                        symbol(
                            theme,
                            "arrow.uturn.down",
                            self.say("转回正文", "Restore as text"),
                            on(move |desk| {
                                desk.restore_pasted_text_to_composer(&own_restore, &p_restore)
                            }),
                        )
                        .size(16.0, 16.0),
                        symbol(
                            theme,
                            "xmark",
                            self.say("移除", "Remove"),
                            on(move |desk| {
                                desk.write_in(&own_rm, |it| {
                                    it.pasted_texts.retain(|x| x != &p_rm);
                                });
                            }),
                        )
                        .size(16.0, 16.0),
                    ])
                    .name("pasted text chip")
                    .hint(p.clone())
                    .gap(5.0)
                    .height(24.0)
                    .pad(0.0, 4.0, 0.0, 8.0)
                    .radius(7.0)
                    .border(theme.border)
                    .background(theme.muted.alpha(0.6))
                    .hover(theme.accent)
                    .on_click(on(move |desk| desk.open_pasted_preview(&p_open))),
                );
            }
            if writing.saving_pastes > 0 {
                chips.push(
                    row([
                        icon("hourglass", 11.0, theme.muted_foreground),
                        words(
                            self.say("正在保存粘贴的文本…", "Saving pasted text…"),
                            11.5,
                            theme.muted_foreground,
                        ),
                    ])
                    .gap(5.0)
                    .height(24.0)
                    .pad_x(8.0)
                    .radius(7.0)
                    .background(theme.muted.alpha(0.4)),
                );
            }
            parts.push(row(chips).gap(6.0).wrap().pad(0.0, 0.0, 6.0, 0.0));
        }
        if !writing.pictures.is_empty() {
            let total_img_bytes: u64 = writing
                .pictures
                .iter()
                .map(|p| std::fs::metadata(&p.path).map(|m| m.len()).unwrap_or(0))
                .sum();
            if total_img_bytes > 3 * 1024 * 1024 {
                let cid_sh = id();
                let mb = total_img_bytes as f64 / 1_048_576.0;
                parts.push(
                    row([
                        icon("photo.badge.arrow.down", 12.0, theme.warning),
                        words(
                            if self.chinese {
                                format!("图片总计 {mb:.1} MB，可能超出部分模型上限")
                            } else {
                                format!("Images total {mb:.1} MB — may exceed model limits")
                            },
                            11.5,
                            theme.foreground,
                        )
                        .grow(),
                        button(
                            theme,
                            self.say("一键压缩（保留原图）", "Auto-Shrink (Keep Originals)"),
                            Kind::Secondary,
                            on(move |desk| desk.shrink_chat_images(&cid_sh)),
                        )
                        .height(22.0),
                    ])
                    .name("image shrink banner")
                    .gap(6.0)
                    .pad(5.0, 8.0, 5.0, 8.0)
                    .radius(8.0)
                    .background(theme.warning.alpha(0.12)),
                );
            } else if let Some((from_b, to_b)) = chat.image_shrink_report {
                parts.push(
                    row([
                        icon("checkmark.circle.fill", 11.5, theme.success),
                        words(
                            if self.chinese {
                                format!(
                                    "已压缩至 {:.2} MB（原 {:.2} MB）",
                                    to_b as f64 / 1_048_576.0,
                                    from_b as f64 / 1_048_576.0
                                )
                            } else {
                                format!(
                                    "Shrunk to {:.2} MB (from {:.2} MB)",
                                    to_b as f64 / 1_048_576.0,
                                    from_b as f64 / 1_048_576.0
                                )
                            },
                            11.0,
                            theme.muted_foreground,
                        ),
                    ])
                    .gap(5.0)
                    .pad(0.0, 0.0, 4.0, 0.0),
                );
            }
            let shown = writing.pictures.iter().map(|it| self.attached(chat, it));
            parts.push(row(shown).gap(8.0).wrap().pad(0.0, 0.0, 8.0, 0.0));
        }
        let text = field(text).name("composer").key("composer");
        let text_el = if let Some(h) = chat.composer_height {
            text.height(h.min(max_height))
        } else {
            text.min_height(min_height)
                .max_height(220.0_f64.min(max_height))
        };
        parts.push(text_el);

        // Dedicated monospace Code Block composer drawer.
        if chat.code_block.open {
            let langs = ["rust", "ts", "python", "sql", "bash", "json", "text"];
            let mut lang_chips: Vec<Element> = langs
                .iter()
                .map(|lang| {
                    let active = chat.code_block.language.eq_ignore_ascii_case(lang);
                    let cid_l = id();
                    let l_val = (*lang).to_owned();
                    row([words(
                        *lang,
                        10.5,
                        if active {
                            theme.primary_foreground
                        } else {
                            theme.muted_foreground
                        },
                    )
                    .mono()
                    .medium()])
                    .height(20.0)
                    .pad_x(6.0)
                    .radius(5.0)
                    .background(if active {
                        theme.primary
                    } else {
                        theme.muted.alpha(0.6)
                    })
                    .hover(if active { theme.primary } else { theme.accent })
                    .on_click(on(move |desk| {
                        if let Some(c) = desk.chats.get_mut(&cid_l) {
                            c.code_block.language = l_val.clone();
                        }
                    }))
                })
                .collect();
            let languages = row(std::mem::take(&mut lang_chips)).gap(4.0).wrap();
            let line_count = chat.code_block.code.lines().count().max(1);
            let lines_lbl = if self.chinese {
                format!("{line_count} 行")
            } else {
                format!("{line_count} lines")
            };
            let cid_ins = id();
            let cid_cls = id();
            lang_chips.push(space());
            lang_chips.push(words(lines_lbl, 10.5, theme.muted_foreground).mono());
            lang_chips.push(
                button(
                    theme,
                    self.say("插入正文", "Insert"),
                    Kind::Quiet,
                    on(move |desk| desk.insert_code_block_to_composer(&cid_ins)),
                )
                .height(20.0),
            );
            lang_chips.push(
                symbol(
                    theme,
                    "xmark",
                    self.say("收起代码块", "Close code block"),
                    on(move |desk| desk.toggle_code_block_composer(&cid_cls)),
                )
                .size(18.0, 18.0),
            );
            let cid_code = id();
            let cid_tab = id();
            let mut code_f = typed(
                theme,
                &chat.code_block.code,
                self.say(
                    "输入或粘贴代码（Tab 缩进 2 空格，发送时自动包裹为代码块）…",
                    "Write or paste code (Tab inserts 2 spaces, auto-fenced on send)…",
                ),
            );
            code_f.multiline = true;
            code_f.size = look.code_size;
            code_f.changed = Some(hears(move |desk: &mut Self, txt| {
                if let Some(c) = desk.chats.get_mut(&cid_code) {
                    c.code_block.code = txt;
                }
            }));
            code_f.key = Some(Rc::new(move |key| match key {
                Key::Tab => {
                    let cid = cid_tab.clone();
                    crate::desk::enter(move |desk| {
                        if let Some(c) = desk.chats.get_mut(&cid) {
                            c.code_block.code.push_str("  ");
                        }
                    });
                    true
                }
                _ => false,
            }));
            parts.push(
                column([
                    if width < 520.0 {
                        column([languages, row(lang_chips).gap(4.0)]).gap(4.0)
                    } else {
                        row([languages, row(lang_chips).gap(4.0).grow()]).gap(4.0)
                    },
                    boxed(
                        theme,
                        field(code_f)
                            .name("code block drawer")
                            .min_height(64.0)
                            .max_height((high * 0.25).clamp(68.0, 180.0)),
                    ),
                ])
                .name("code block composer")
                .gap(6.0)
                .pad(7.0, 8.0, 7.0, 8.0)
                .radius(10.0)
                .border(theme.border)
                .background(theme.muted.alpha(0.35)),
            );
        }

        // Inline automation schedule creation bar.
        if chat.schedule.open {
            let mut sched_row: Vec<Element> = vec![
                icon("clock.arrow.2.circlepath", 12.0, theme.primary),
                words(self.say("定时周期", "Schedule"), 11.5, theme.foreground).medium(),
            ];
            for preset in SchedulePreset::ALL {
                let active = chat.schedule.preset == preset;
                let cid_p = id();
                sched_row.push(
                    row([words(
                        preset.label(self.chinese),
                        11.0,
                        if active {
                            theme.primary_foreground
                        } else {
                            theme.muted_foreground
                        },
                    )
                    .medium()])
                    .height(22.0)
                    .pad_x(7.0)
                    .radius(6.0)
                    .background(if active {
                        theme.primary
                    } else {
                        theme.muted.alpha(0.6)
                    })
                    .hover(if active { theme.primary } else { theme.accent })
                    .on_click(on(move |desk| {
                        if let Some(c) = desk.chats.get_mut(&cid_p) {
                            c.schedule.preset = preset;
                        }
                    })),
                );
            }
            sched_row.push(space());
            let cid_go = id();
            let cid_x = id();
            sched_row.push(
                button(
                    theme,
                    if chat.schedule.saving {
                        self.say("创建中…", "Creating…")
                    } else {
                        self.say("创建自动化", "Create Automation")
                    },
                    Kind::Primary,
                    on(move |desk| desk.submit_inline_schedule(&cid_go)),
                )
                .name("create inline schedule")
                .height(24.0),
            );
            sched_row.push(
                symbol(
                    theme,
                    "xmark",
                    self.say("取消定时", "Close schedule bar"),
                    on(move |desk| desk.toggle_inline_schedule(&cid_x)),
                )
                .size(18.0, 18.0),
            );
            parts.push(
                row(sched_row)
                    .name("inline schedule bar")
                    .gap(6.0)
                    .wrap()
                    .pad(6.0, 8.0, 6.0, 8.0)
                    .radius(10.0)
                    .border(theme.primary.alpha(0.35))
                    .background(theme.primary.alpha(0.08)),
            );
        }

        parts.push(self.composer_foot(chat, width));
        let own = id();
        let box_el = column(parts)
            .key(format!("composer box {}", chat.id))
            .pad(5.0, 10.0, 9.0, if compact { 10.0 } else { 14.0 })
            .radius(16.0)
            .border(if writing.focused {
                theme.muted_foreground.alpha(0.43)
            } else {
                theme.border
            })
            .background(theme.card)
            .on_drop(hears(move |desk: &mut Self, files: Vec<String>| {
                desk.attach(&own, &files);
            }));
        if let Some(details) = self.composer_details(chat) {
            column([box_el, details]).gap(4.0)
        } else {
            box_el
        }
    }

    /// 22 px line below the composer box showing context/folder picker and branch picker.
    fn composer_details(&self, chat: &Chat) -> Option<Element> {
        if self.settings["nativeChatComposerDetails"] == false || chat.editing_queued.is_some() {
            return None;
        }
        let theme = &self.theme;
        let muted = theme.muted_foreground;
        if self.is_global_chat(&chat.id) {
            let mut items: Vec<Element> = Vec::new();
            let home = self.chat_home(&chat.id);
            let ctx_label = self.chat_context_label(&chat.id);
            let cid = chat.id.clone();
            let (label, color, hint) = match (&ctx_label, &home) {
                (Some(lbl), Some(h)) => (lbl.clone(), theme.foreground, h.folder.clone()),
                (Some(lbl), None) => (lbl.clone(), theme.foreground, String::new()),
                (None, _) => (
                    self.say("无项目 · 绑定目录", "No project · Attach folder")
                        .to_owned(),
                    muted,
                    self.say(
                        "可选绑定一个项目或文件夹，让模型直接读写其中的文件",
                        "Optionally attach a project or folder for file & code context",
                    )
                    .to_owned(),
                ),
            };
            items.push(
                row([
                    icon(
                        if ctx_label.is_some() {
                            "folder.fill"
                        } else {
                            "folder.badge.plus"
                        },
                        11.0,
                        if ctx_label.is_some() {
                            theme.primary
                        } else {
                            muted
                        },
                    ),
                    words(&label, 11.5, color).shrink(),
                    icon("chevron.down", 8.0, muted),
                ])
                .name("context picker")
                .hint(hint)
                .gap(5.0)
                .height(22.0)
                .pad_x(7.0)
                .radius(6.0)
                .background_if(ctx_label.is_some(), theme.muted.alpha(0.5))
                .hover(theme.accent.alpha(0.55))
                .opens(menu(move |desk| desk.chat_context_menu(&cid))),
            );
            if let Some(home) = home {
                let can_isolate = chat.is_empty()
                    && !chat.working
                    && chat.worktree_making.is_none()
                    && home.git
                    && !home.project.is_empty()
                    && self
                        .projects
                        .iter()
                        .any(|p| p.id == home.project && !p.folder);
                if home.git {
                    let repo = self.repo(&home);
                    let repo_br = repo.and_then(|r| r.branch.clone());
                    let chosen_br = if can_isolate && chat.draft_worktree {
                        Some(
                            chat.draft_worktree_base
                                .clone()
                                .or(repo_br)
                                .unwrap_or_else(|| "HEAD".into()),
                        )
                    } else {
                        repo_br
                    };
                    if let Some(br) = chosen_br {
                        let selects_base = can_isolate && chat.draft_worktree;
                        let tip = if selects_base {
                            if self.chinese {
                                format!("选择新 Worktree 基线分支（不影响主目录）：{br}")
                            } else {
                                format!(
                                    "Choose base branch for new Worktree (keeps main checkout untouched): {br}"
                                )
                            }
                        } else if self.chinese {
                            format!("切换分支：{br}")
                        } else {
                            format!("Switch branch: {br}")
                        };
                        let working = chat.working;
                        let h = home.clone();
                        let cid_br = chat.id.clone();
                        items.push(
                            row([
                                icon("arrow.triangle.branch", 11.0, muted),
                                words(&br, 11.5, muted).shrink(),
                                icon("chevron.down", 8.0, muted),
                            ])
                            .name("switch branch")
                            .hint(tip)
                            .gap(4.0)
                            .height(22.0)
                            .pad_x(6.0)
                            .radius(6.0)
                            .hover(theme.accent.alpha(0.5))
                            .on_click(on(move |desk| {
                                if working {
                                    let msg = desk
                                        .say(
                                            "请等待此聊天回合完成",
                                            "Wait for this chat's turn to finish.",
                                        )
                                        .to_owned();
                                    return desk.tell(msg, None);
                                }
                                if selects_base {
                                    desk.choose_draft_worktree_base(&cid_br, &h);
                                } else {
                                    desk.choose_branch(&h);
                                }
                            })),
                        );
                    }
                }
                if can_isolate {
                    let active = chat.draft_worktree;
                    let cid_wt = chat.id.clone();
                    let fg = if active { theme.primary } else { muted };
                    let tip = self.say(
                        "发送首条消息时自动创建独立 Git Worktree 隔离改动（自动拷贝 .worktreeinclude）",
                        "Create an isolated Git worktree on first send (copies .worktreeinclude)",
                    );
                    items.push(space());
                    items.push(
                        row([
                            icon(
                                if active {
                                    "checkmark.square.fill"
                                } else {
                                    "square"
                                },
                                11.5,
                                fg,
                            ),
                            words(self.say("Worktree 隔离", "Worktree"), 11.5, fg).medium(),
                        ])
                        .name("worktree toggle")
                        .hint(tip)
                        .gap(4.5)
                        .height(22.0)
                        .pad_x(7.0)
                        .radius(6.0)
                        .background_if(active, theme.primary.alpha(0.14))
                        .hover(theme.accent.alpha(0.55))
                        .on_click(on(move |desk| {
                            if let Some(c) = desk.chats.get_mut(&cid_wt) {
                                c.draft_worktree = !c.draft_worktree;
                                if !c.draft_worktree {
                                    c.draft_worktree_base = None;
                                }
                            }
                        })),
                    );
                }
            }
            return Some(row(items).gap(4.0).height(22.0).pad_x(8.0));
        }
        let home = self.here()?;
        let mut items: Vec<Element> = Vec::new();
        if let Some(host) = &home.host {
            items.push(
                row([
                    icon("server.rack", 10.5, muted),
                    words(host, 11.0, muted).shrink(),
                ])
                .gap(4.0)
                .pad_x(4.0),
            );
        }
        let repo = self.repo(&home);
        let branch = repo.and_then(|r| r.branch.clone());
        let head = repo.and_then(|r| r.head.clone());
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
        let folder_label = if branch.as_deref() == Some(ws_name.as_str()) {
            self.projects
                .iter()
                .find(|p| p.id == home.project)
                .map(|p| p.name.clone())
                .unwrap_or(ws_name)
        } else {
            ws_name
        };
        let copy_name = folder_label.clone();
        let folder_btn = row([
            icon("folder", 11.0, muted),
            words(&folder_label, 11.5, muted).shrink(),
        ])
        .name(if self.chinese {
            format!("复制 {folder_label}")
        } else {
            format!("Copy {folder_label}")
        })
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
        }));
        items.push(folder_btn);

        let can_isolate = chat.is_empty()
            && !chat.working
            && chat.worktree_making.is_none()
            && home.git
            && !home.project.is_empty()
            && self
                .projects
                .iter()
                .any(|p| p.id == home.project && !p.folder);

        if home.git {
            let shown_br = if can_isolate && chat.draft_worktree {
                Some(
                    chat.draft_worktree_base
                        .clone()
                        .or(branch)
                        .unwrap_or_else(|| "HEAD".into()),
                )
            } else {
                branch
            };
            if let Some(br) = shown_br {
                let selects_base = can_isolate && chat.draft_worktree;
                let tip = if selects_base {
                    if self.chinese {
                        format!("选择新 Worktree 基线分支（不影响当前工作区）：{br}")
                    } else {
                        format!(
                            "Choose base branch for new Worktree (keeps current workspace untouched): {br}"
                        )
                    }
                } else if self.chinese {
                    format!("切换分支：{br}")
                } else {
                    format!("Switch branch: {br}")
                };
                let working = chat.working;
                let h = home.clone();
                let cid_br = chat.id.clone();
                items.push(
                    row([
                        icon("arrow.triangle.branch", 11.0, muted),
                        words(&br, 11.5, muted).shrink(),
                        icon("chevron.down", 8.0, muted),
                    ])
                    .name("switch branch")
                    .hint(tip)
                    .gap(4.0)
                    .height(22.0)
                    .pad_x(6.0)
                    .radius(6.0)
                    .hover(theme.accent.alpha(0.5))
                    .on_click(on(move |desk| {
                        if working {
                            let msg = desk
                                .say(
                                    "请等待此聊天回合完成",
                                    "Wait for this chat's turn to finish.",
                                )
                                .to_owned();
                            return desk.tell(msg, None);
                        }
                        if selects_base {
                            desk.choose_draft_worktree_base(&cid_br, &h);
                        } else {
                            desk.choose_branch(&h);
                        }
                    })),
                );
            } else if let Some(sha) = head {
                let short: String = sha.chars().take(7).collect();
                let label = if self.chinese {
                    format!("提交 {short}（非分支）")
                } else {
                    format!("Commit {short} (not a branch)")
                };
                let full_sha = sha.clone();
                items.push(
                    row([
                        icon("arrow.triangle.branch", 11.0, muted),
                        words(label, 11.5, muted).shrink(),
                    ])
                    .name("detached commit")
                    .hint(sha)
                    .gap(4.0)
                    .height(22.0)
                    .pad_x(6.0)
                    .radius(6.0)
                    .hover(theme.accent.alpha(0.5))
                    .on_click(on(move |desk| {
                        gugugaga_kit::clipboard::write(&full_sha);
                        let msg = desk.say("已复制提交编号", "Commit ID copied").to_owned();
                        desk.tell(msg, None);
                    })),
                );
            }
        }
        if can_isolate {
            let active = chat.draft_worktree;
            let cid_wt = chat.id.clone();
            let fg = if active { theme.primary } else { muted };
            let tip = self.say(
                "发送首条消息时自动创建独立 Git Worktree 隔离改动（自动拷贝 .worktreeinclude）",
                "Create an isolated Git worktree on first send (copies .worktreeinclude)",
            );
            items.push(space());
            items.push(
                row([
                    icon(
                        if active {
                            "checkmark.square.fill"
                        } else {
                            "square"
                        },
                        11.5,
                        fg,
                    ),
                    words(self.say("Worktree 隔离", "Worktree"), 11.5, fg).medium(),
                ])
                .name("worktree toggle")
                .hint(tip)
                .gap(4.5)
                .height(22.0)
                .pad_x(7.0)
                .radius(6.0)
                .background_if(active, theme.primary.alpha(0.14))
                .hover(theme.accent.alpha(0.55))
                .on_click(on(move |desk| {
                    if let Some(c) = desk.chats.get_mut(&cid_wt) {
                        c.draft_worktree = !c.draft_worktree;
                        if !c.draft_worktree {
                            c.draft_worktree_base = None;
                        }
                    }
                })),
            );
        }
        Some(row(items).gap(4.0).height(22.0).pad_x(8.0))
    }

    fn attached(&self, chat: &Chat, picture: &Picture) -> Element {
        let theme = &self.theme;
        let (own, path) = (chat.id.clone(), picture.path.clone());
        let remove = on(move |desk: &mut Self| {
            desk.write_in(&own, |it| it.pictures.retain(|it| it.path != path));
        });
        let shown = match &picture.thumb {
            Some(it) => thumb(Rc::clone(it), 56.0, 56.0),
            None => icon("photo", 20.0, theme.muted_foreground),
        };
        let cross = row([icon("xmark", 8.0, theme.foreground).semibold()])
            .name("remove picture")
            .justify(Align::Center)
            .size(16.0, 16.0)
            .radius(8.0)
            .border(theme.border)
            .background(theme.secondary)
            .on_click(remove)
            .place(Some(-5.0), Some(-5.0), None, None);
        row([row([shown]).radius(7.0).clip()])
            .key(picture.path.clone())
            .name("attached picture")
            .with(cross)
    }

    fn choose_draft_worktree_base(&mut self, chat_id: &str, home: &crate::desk::home::Home) {
        let cid = chat_id.to_owned();
        let hint = self.say(
            "新 Worktree 基于哪个分支创建",
            "Create new Worktree from which branch",
        );
        self.choose_ref(
            home,
            hint,
            |it| it.sort != crate::desk::refs::Sort::Tag,
            move |desk, chosen| {
                if let Some(c) = desk.chats.get_mut(&cid) {
                    c.draft_worktree_base = Some(chosen.name.clone());
                }
            },
        );
    }

    fn begin_chat_worktree_send(&mut self, chat_id: &str) {
        let Some((project, src_ws, base_branch, raw_text, agent)) =
            self.chats.get_mut(chat_id).and_then(|c| {
                let m = c.worktree_making.as_mut()?;
                m.busy = true;
                m.error = None;
                Some((
                    m.project.clone(),
                    m.source_workspace.clone(),
                    m.base_branch.clone(),
                    m.raw_text.clone(),
                    c.agent.clone(),
                ))
            })
        else {
            return;
        };
        let display: String = raw_text.trim().chars().take(48).collect();
        let mut req = json!({
            "repoId": project,
            "createdWithAgent": agent,
        });
        if let Some(base) = base_branch.filter(|s| !s.is_empty()) {
            req["baseBranch"] = json!(base);
        }
        if !display.is_empty() {
            req["displayName"] = json!(display);
        }
        if let Some(parent_ws) = src_ws
            .as_deref()
            .filter(|id| self.space(id).is_some_and(|s| !s.main))
        {
            req["parentWorkspace"] = json!(format!("worktree:{parent_ws}"));
        }
        let own = chat_id.to_owned();
        self.client
            .ask("worktrees:create", vec![req], move |desk, made| {
                let Ok(v) = made else {
                    let err = made.err().unwrap_or_else(|| {
                        desk.say("创建 Worktree 失败", "Failed to create worktree")
                            .to_owned()
                    });
                    if let Some(m) = desk
                        .chats
                        .get_mut(&own)
                        .and_then(|c| c.worktree_making.as_mut())
                    {
                        m.busy = false;
                        m.error = Some(err);
                    }
                    return;
                };
                let Some(ws_id) = v["worktree"]["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                else {
                    let err = desk
                        .say("创建 Worktree 失败", "Failed to create worktree")
                        .to_owned();
                    if let Some(m) = desk
                        .chats
                        .get_mut(&own)
                        .and_then(|c| c.worktree_making.as_mut())
                    {
                        m.busy = false;
                        m.error = Some(err);
                    }
                    return;
                };

                if let Some(space) = crate::desk::model::Space::read(&v["worktree"]) {
                    let proj = space.project.clone();
                    let known = desk.spaces.entry(proj.clone()).or_default();
                    if !known.iter().any(|it| it.id == space.id) {
                        known.push(space);
                    }
                    desk.load_spaces(&proj);
                }

                let Some((making, chat_agent, cur_opts)) = desk.chats.get_mut(&own).and_then(|c| {
                    let m = c.worktree_making.take()?;
                    Some((m, c.agent.clone(), c.options["current"].clone()))
                }) else {
                    return;
                };

                let new_chat_id = new_id();
                let tab_id = super::tab_of(&new_chat_id);
                let mut opts = json!({});
                for key in ["model", "effort", "permissionMode", "interactionMode"] {
                    if let Some(val) = cur_opts[key].as_str().filter(|s| !s.is_empty()) {
                        opts[key] = json!(val);
                    }
                }
                let title: String = making.raw_text.trim().chars().take(60).collect();
                let body = message(&making.final_text, &making.pictures);
                let params = json!({
                    "envelope": { "sessionId": new_chat_id, "clientOperationId": new_id() },
                    "agent": chat_agent,
                    "worktree": ws_id,
                    "surfaceTab": true,
                    "windowTabId": tab_id,
                    "options": opts,
                    "title": title,
                    "firstMessage": { "clientMessageId": new_id(), "body": body },
                });

                // Retire the temporary blank draft shell (closing its tab if opened inside a workspace)
                // and switch directly into the new worktree's structured chat tab.
                if let Some(sw) = &making.source_workspace {
                    desk.close_tabs_of(sw, &[super::tab_of(&own)]);
                    desk.chat_of.remove(&own);
                }
                desk.forget_chat(&own);
                desk.global_chats.remove(&own);
                desk.chat_names.remove(&own);
                if desk.active_chat.as_deref() == Some(own.as_str()) {
                    desk.active_chat = None;
                }
                desk.client.call(
                    "agentSession.delete",
                    json!({ "sessionId": own }),
                    |_, _| {},
                );

                desk.chat_of.insert(
                    new_chat_id.clone(),
                    (ws_id.clone(), new_chat_id.clone(), chat_agent.clone()),
                );
                desk.enter_workspace(&ws_id);
                let group = desk.current_group(&ws_id);
                desk.show_chat(&ws_id, &new_chat_id, &chat_agent, (group, None));

                let copied = v["copiedIncludeFiles"].as_u64().unwrap_or(0);
                let branch = v["worktree"]["branch"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                desk.client
                    .call("agentSession.create", params, move |desk, created| {
                        if let Err(err) = created {
                            return desk.complain(err);
                        }
                        if copied > 0 {
                            let msg = if desk.chinese {
                                format!(
                                    "已进入新 Worktree（{branch}），并从 .worktreeinclude 拷贝 {copied} 个文件"
                                )
                            } else {
                                format!(
                                    "Created worktree ({branch}) and copied {copied} files from .worktreeinclude"
                                )
                            };
                            desk.tell(msg, None);
                        }
                    });
            });
    }

    fn restore_worktree_making_to_composer(
        &mut self,
        chat_id: &str,
        disable_worktree: bool,
    ) -> bool {
        let Some(making) = self.chats.get_mut(chat_id).and_then(|c| {
            if disable_worktree {
                c.draft_worktree = false;
                c.draft_worktree_base = None;
            }
            c.worktree_making.take()
        }) else {
            return false;
        };
        let raw = making.raw_text;
        let quotes = making.quotes;
        let pasted = making.pasted_texts;
        let pictures = making.pictures;
        self.write_in(chat_id, |it| {
            it.text = raw;
            it.caret = units(&it.text);
            it.put = (it.put.0 + 1, it.caret);
            it.quotes = quotes;
            it.pasted_texts = pasted;
            it.focused = true;
        });
        self.attach(chat_id, &pictures);
        self.tree.focus("composer");
        true
    }

    /// Inline progress & 3-way failure-recovery card shown right above the composer during `☑ Worktree` first send.
    pub(super) fn worktree_making_card(&self, chat: &Chat) -> Option<Element> {
        let making = chat.worktree_making.as_ref()?;
        let theme = &self.theme;
        if making.busy {
            let mut line_items = vec![
                spinner(12.0),
                words(
                    self.say(
                        "正在创建隔离 Git Worktree 并同步环境文件…",
                        "Creating isolated Git worktree and syncing environment files…",
                    ),
                    12.5,
                    theme.foreground,
                )
                .medium(),
            ];
            if let Some(br) = making.base_branch.as_deref().filter(|s| !s.is_empty()) {
                line_items.push(space());
                line_items.push(icon("arrow.triangle.branch", 11.0, theme.muted_foreground));
                line_items.push(words(br, 11.5, theme.muted_foreground));
            }
            return Some(
                row(line_items)
                    .name("worktree creating card")
                    .gap(8.0)
                    .pad(10.0, 14.0, 10.0, 14.0)
                    .radius(12.0)
                    .border(theme.border)
                    .background(theme.card),
            );
        }
        let err = making
            .error
            .as_deref()
            .unwrap_or_else(|| self.say("创建 Worktree 失败", "Failed to create worktree"));
        let cid_retry = chat.id.clone();
        let cid_main = chat.id.clone();
        let cid_abandon = chat.id.clone();
        let fallback_label = if making.source_workspace.is_some() {
            self.say(
                "不使用 Worktree（在当前工作区发送）",
                "Send in Current Workspace",
            )
        } else {
            self.say("不使用 Worktree（在主目录发送）", "Send in Main Directory")
        };
        let actions = row([
            button(
                theme,
                self.say("重试", "Retry"),
                Kind::Primary,
                on(move |desk| desk.begin_chat_worktree_send(&cid_retry)),
            )
            .name("worktree retry")
            .height(26.0),
            button(
                theme,
                fallback_label,
                Kind::Secondary,
                on(move |desk| {
                    if desk.restore_worktree_making_to_composer(&cid_main, true) {
                        desk.send_chat(&cid_main, SendDelivery::Default);
                    }
                }),
            )
            .name("worktree fallback main")
            .height(26.0),
            button(
                theme,
                self.say("放弃（退回草稿）", "Abandon & Restore Draft"),
                Kind::Quiet,
                on(move |desk| {
                    desk.restore_worktree_making_to_composer(&cid_abandon, false);
                }),
            )
            .name("worktree abandon")
            .height(26.0),
        ])
        .gap(8.0)
        .wrap();
        Some(
            column([
                row([
                    icon("exclamationmark.triangle.fill", 13.0, theme.destructive),
                    words(
                        self.say(
                            "创建隔离 Worktree 失败，消息尚未发送：",
                            "Could not create isolated worktree — your message was not lost:",
                        ),
                        12.5,
                        theme.foreground,
                    )
                    .semibold(),
                ])
                .gap(6.0),
                words(err, 12.0, theme.muted_foreground).lines(3),
                actions,
            ])
            .name("worktree error card")
            .gap(8.0)
            .pad(11.0, 14.0, 11.0, 14.0)
            .radius(12.0)
            .border(theme.destructive.alpha(0.45))
            .background(theme.card),
        )
    }

    fn composer_plus_menu(&self, chat_id: &str) -> Vec<Item> {
        let (c_attach, c_at, c_slash, c_sched, c_goal) = (
            chat_id.to_owned(),
            chat_id.to_owned(),
            chat_id.to_owned(),
            chat_id.to_owned(),
            chat_id.to_owned(),
        );
        let sched_open = self.chats.get(chat_id).is_some_and(|c| c.schedule.open);
        let goal_active = self
            .chats
            .get(chat_id)
            .and_then(|c| c.goal.as_ref())
            .is_some_and(|g| g["enabled"] == true);
        vec![
            item(
                self.say("添加图片或文件…", "Add Pictures or Files…"),
                move |desk| desk.pick_files(&c_attach),
            )
            .symbol("paperclip")
            .into(),
            item(
                self.say("引用文件/会话/待办 (@)", "Mention File / Chat / Todo (@)"),
                move |desk| desk.trigger_composer_token(&c_at, "@"),
            )
            .symbol("at")
            .into(),
            item(
                self.say("命令与技能 (/)", "Commands & Skills (/)"),
                move |desk| desk.trigger_composer_token(&c_slash, "/"),
            )
            .symbol("slash.circle")
            .into(),
            Item::Line,
            item(
                self.say("设为定时自动化任务", "Schedule as Automation"),
                move |desk| desk.toggle_inline_schedule(&c_sched),
            )
            .symbol("clock.arrow.2.circlepath")
            .checked(sched_open)
            .into(),
            item(
                self.say("目标自动验收续跑 (/goal)…", "Goal Auto-Verify (/goal)…"),
                move |desk| desk.open_goal_modal(&c_goal, None),
            )
            .symbol("target")
            .checked(goal_active)
            .into(),
        ]
    }

    fn composer_foot(&self, chat: &Chat, width: f64) -> Element {
        let theme = &self.theme;
        let id = || chat.id.clone();
        let own = id();
        let plus_name = self.say("添加图片或文件", "Add pictures or files");
        let plus_tip = self.say(
            "添加附件、@ 引用文件、/ 命令与引用会话",
            "Attach files, @ mention files, / commands & reference chats",
        );
        let attach = row([icon("plus", 14.0, theme.muted_foreground)])
            .name(plus_name)
            .hint(plus_tip)
            .justify(Align::Center)
            .size(26.0, 26.0)
            .radius(6.0)
            .hover(theme.accent)
            .opens(menu(move |desk| desk.composer_plus_menu(&own)));
        let compact = width < 600.0;
        let split = width < 388.0 || (chat.working && width < 548.0);
        let mut parts = vec![
            attach,
            self.permission_chooser(chat, compact && !split || width < 290.0),
        ];
        // Always-accessible Plan Mode toggle chip beside the permission chooser (also Shift+Tab / /plan).
        let in_plan = chat.options["current"]["interactionMode"] == "plan";
        let own_plan = id();
        let plan_chip = if in_plan {
            let tip = self.say("退出计划模式 (Shift+Tab)", "Exit Plan mode (Shift+Tab)");
            row([
                icon("map", 12.0, theme.primary),
                words(self.say("计划", "Plan"), 12.0, theme.primary).medium(),
                icon("xmark", 9.0, theme.primary),
            ])
            .name("plan mode chip")
            .hint(tip)
            .gap(5.0)
            .height(26.0)
            .pad_x(8.0)
            .radius(7.0)
            .background(theme.primary.alpha(0.16))
            .hover(theme.primary.alpha(0.26))
            .on_click(on(move |desk| desk.toggle_plan_mode(&own_plan)))
        } else {
            let tip = self.say(
                "进入计划模式，先商量方案再执行 (Shift+Tab 或 /plan)",
                "Enter Plan mode to agree on a plan first (Shift+Tab or /plan)",
            );
            row([
                icon("map", 12.0, theme.muted_foreground),
                words(self.say("计划", "Plan"), 12.0, theme.muted_foreground),
            ])
            .name("plan mode chip")
            .hint(tip)
            .gap(5.0)
            .height(26.0)
            .pad_x(8.0)
            .radius(7.0)
            .hover(theme.accent.alpha(0.6))
            .on_click(on(move |desk| desk.toggle_plan_mode(&own_plan)))
        };
        parts.push(plan_chip);
        // Quick Code Block toggle icon button (`</>`)
        let cid_code_btn = id();
        let code_on = chat.code_block.open;
        parts.push(
            row([icon(
                "chevron.left.forwardslash.chevron.right",
                12.0,
                if code_on {
                    theme.primary
                } else {
                    theme.muted_foreground
                },
            )])
            .name("code block toggle")
            .hint(self.say("代码块编辑器", "Toggle Code Block editor"))
            .justify(Align::Center)
            .size(26.0, 26.0)
            .radius(6.0)
            .background_if(code_on, theme.primary.alpha(0.16))
            .hover(theme.accent)
            .on_click(on(move |desk| {
                desk.toggle_code_block_composer(&cid_code_btn)
            })),
        );
        let left = split.then(|| row(std::mem::take(&mut parts)).gap(4.0).wrap());
        if !split {
            parts.push(space());
        }
        parts.push(self.model_pill(chat));
        parts.extend(self.effort_pill(chat));
        parts.extend(self.context_ring(chat));
        if split {
            parts.push(space());
        }
        let empty = chat.writing.is_empty() && chat.code_block.code.trim().is_empty();
        let round = |sign: &str, hint: &str, back, front, act| {
            row([icon(sign, 14.0, front).semibold()])
                .name(hint)
                .hint(hint)
                .justify(Align::Center)
                .size(30.0, 30.0)
                .radius(15.0)
                .background(back)
                .on_click(act)
        };
        let stop_button = |small: bool| {
            let own = id();
            let hint = if chat.stopping {
                self.say(
                    "正在停止… 再点一次立刻结束",
                    "Stopping… Click once more to force stop",
                )
            } else {
                self.say("停止 (Esc)", "Stop (Esc)")
            };
            let act = on(move |desk: &mut Self| desk.stop_chat(&own));
            let side = if small { 28.0 } else { 30.0 };
            row([icon(
                "stop.fill",
                if small { 12.0 } else { 13.5 },
                theme.foreground,
            )
            .semibold()])
            .name(self.say("停止", "Stop"))
            .hint(hint)
            .justify(Align::Center)
            .size(side, side)
            .radius(side / 2.0)
            .background(theme.secondary)
            .hover(theme.accent)
            .opacity(if chat.stopping { 0.55 } else { 1.0 })
            .on_click(act)
        };
        let send_mode = SendMode::from_settings(&self.settings);
        let queues_default = self.default_send_queues(chat);
        let can_inject = chat.can_inject_steer();
        let preview = self.steer_preview && chat.working && chat.waiting.is_empty();
        if chat.working && empty {
            if preview && chat.queued_count() > 0 {
                parts.push(stop_button(true));
                let own_q = id();
                let (sign, label, tip, bg, fg) = if can_inject {
                    (
                        "arrow.turn.down.right",
                        self.say("引导排队消息", "Steer queued"),
                        self.say(
                            "立即将首条排队消息送入当前回合",
                            "Steer the active turn with the first queued message",
                        ),
                        theme.primary,
                        theme.primary_foreground,
                    )
                } else {
                    (
                        "stop.circle",
                        self.say("中断并发送排队", "Interrupt & send"),
                        self.say(
                            "中断当前回合并立即发送首条排队消息",
                            "Interrupt the active turn and send the first queued message",
                        ),
                        theme.warning,
                        theme.primary_foreground,
                    )
                };
                parts.push(
                    row([icon(sign, 12.0, fg), words(label, 12.0, fg).medium()])
                        .name(label)
                        .hint(tip)
                        .gap(5.0)
                        .height(28.0)
                        .pad_x(10.0)
                        .radius(14.0)
                        .background(bg)
                        .on_click(on(move |desk: &mut Self| desk.send_first_queued(&own_q))),
                );
            } else {
                parts.push(stop_button(false));
            }
        } else if chat.working && chat.waiting.is_empty() {
            parts.push(stop_button(true));
            let effective_queue = if preview {
                !queues_default
            } else {
                queues_default
            };
            let primary_key = send_mode.primary_key();
            let alt_key = send_mode.alternate_key();
            let hold_mod = send_mode.alternate_hold_modifier();
            let own_act = id();
            let (sign, label, tip, bg, fg, delivery) = if effective_queue {
                let tip = if self.chinese {
                    let alt_action = if can_inject {
                        "立即引导"
                    } else {
                        "中断并发送"
                    };
                    format!("当前回合结束后发送 ({primary_key}) · 按住 {hold_mod} 或 {alt_key} {alt_action}")
                } else {
                    let alt_action = if can_inject {
                        "steer now"
                    } else {
                        "interrupt & send"
                    };
                    format!("Queue until turn finishes ({primary_key}) · Hold {hold_mod} or {alt_key} to {alt_action}")
                };
                (
                    "text.line.first.and.arrowtriangle.forward",
                    self.say("排队", "Queue"),
                    tip,
                    theme.primary,
                    theme.primary_foreground,
                    SendDelivery::Queue,
                )
            } else if can_inject {
                let tip = if self.chinese {
                    format!(
                        "在智能体工作时立即引导 ({}) · 按住 {hold_mod} 切换动作",
                        if queues_default { alt_key } else { primary_key }
                    )
                } else {
                    format!(
                        "Steer now while the agent works ({}) · Hold {hold_mod} to switch",
                        if queues_default { alt_key } else { primary_key }
                    )
                };
                (
                    "arrow.turn.down.right",
                    self.say("引导", "Steer"),
                    tip,
                    theme.primary,
                    theme.primary_foreground,
                    SendDelivery::Steer,
                )
            } else {
                let tip = if self.chinese {
                    format!("中断当前回合并立即发送 ({alt_key}) · 此模型不支持无损回合内注入")
                } else {
                    format!("Interrupt active turn and send now ({alt_key}) · This agent cannot inject mid-turn")
                };
                (
                    "stop.circle",
                    self.say("中断并发送", "Interrupt & send"),
                    tip,
                    theme.warning,
                    theme.primary_foreground,
                    SendDelivery::Steer,
                )
            };
            let primary_pill = row([icon(sign, 12.0, fg), words(label, 12.0, fg).medium()])
                .name(label)
                .hint(tip)
                .gap(5.0)
                .height(28.0)
                .pad_x(11.0)
                .radius(14.0)
                .background(bg)
                .hover(bg.alpha(0.88))
                .on_click(on(move |desk: &mut Self| {
                    desk.send_chat(&own_act, delivery)
                }));
            parts.push(primary_pill);
        } else {
            if chat.working {
                parts.push(stop_button(true));
            }
            let own = id();
            let hint = self.say("发送", "Send");
            let act = on(move |desk: &mut Self| desk.send_chat(&own, SendDelivery::Default));
            let sent = round(
                "arrow.up",
                hint,
                theme.primary,
                theme.primary_foreground,
                act,
            );
            parts.push(sent.opacity(if empty { 0.4 } else { 1.0 }));
        }
        let mut controls = row(parts).gap(if compact { 3.0 } else { 6.0 });
        if width < 300.0 {
            controls = controls.wrap();
        }
        let foot = if let Some(left) = left {
            column([left, controls]).gap(3.0)
        } else {
            controls
        };
        foot.pad(6.0, 0.0, 0.0, 0.0)
    }

    fn small_chooser(
        &self,
        name: &str,
        shown: Vec<Element>,
        items: Rc<dyn Fn() -> Vec<Item>>,
    ) -> Element {
        let theme = &self.theme;
        row(shown)
            .with(icon("chevron.down", 9.0, theme.muted_foreground))
            .name(name)
            .gap(6.0)
            .height(28.0)
            .shrink()
            .pad_x(8.0)
            .radius(8.0)
            .hover(theme.accent.alpha(0.6))
            .opens(items)
    }

    /// What something an agent may do is called.
    pub(in crate::desk) fn permission_name(&self, mode: &str) -> String {
        let known = PERMISSIONS.iter().find(|it| it.0 == mode);
        known.map_or(mode, |it| self.say(it.2 .0, it.2 .1)).into()
    }

    /// Chooses what an agent may do before it starts. Nothing chosen means as in the settings.
    pub(in crate::desk) fn permission_picker(
        &self,
        name: &str,
        (agent, in_chat): (&str, bool),
        chosen: Option<&str>,
        change: impl Fn(&mut Self, Option<&'static str>) + 'static,
    ) -> Element {
        let theme = &self.theme;
        let settings = &self.settings;
        let usual = settings["agentPermissionOverrides"][agent].as_str();
        let usual = usual.or_else(|| settings["agentPermissionDefault"].as_str());
        let usual_mode = usual.unwrap_or("full-access");
        let usual = self.permission_name(usual_mode);
        let ways = if in_chat {
            chat_permissions(agent)
        } else {
            terminal_permissions(agent)
        };
        let sign = |mode: &str| PERMISSIONS.iter().find(|it| it.0 == mode).map(|it| it.1);
        let shown = vec![
            icon(
                sign(chosen.unwrap_or(usual_mode)).unwrap_or("hand.raised"),
                12.0,
                theme.muted_foreground,
            ),
            match chosen {
                Some(mode) => words(self.permission_name(mode), 12.5, theme.foreground),
                None => words(&usual, 12.5, theme.foreground),
            }
            .shrink(),
        ];
        let (chosen, change) = (chosen.map(ToOwned::to_owned), std::rc::Rc::new(change));
        let items = menu(move |desk| {
            let own = std::rc::Rc::clone(&change);
            let as_usual = item(&usual, move |desk| own(desk, None));
            let about = desk.say("和设置里的一样", "As in the settings");
            let as_usual = as_usual.about(about).checked(chosen.is_none());
            let mut items: Vec<Item> = vec![as_usual.into(), Item::Line];
            let known = PERMISSIONS.iter().filter(|it| ways.contains(&it.0));
            items.extend(known.map(|(id, sign, title, about)| {
                let own = std::rc::Rc::clone(&change);
                let choose = item(desk.say(title.0, title.1), move |desk| own(desk, Some(id)));
                let choose = choose.symbol(sign).about(desk.say(about.0, about.1));
                choose.checked(chosen.as_deref() == Some(id)).into()
            }));
            items
        });
        chooser(theme, name, shown, items)
    }

    /// Always shows the real permission mode; Plan mode is shown separately as its own chip.
    fn permission_chooser(&self, chat: &Chat, compact: bool) -> Element {
        let theme = &self.theme;
        let current = &chat.options["current"];
        let plans = current["interactionMode"] == "plan";
        let mode = current["permissionMode"].as_str().unwrap_or("full-access");
        let known = PERMISSIONS.iter().find(|it| it.0 == mode);
        let known = known.unwrap_or(&PERMISSIONS[3]);
        let shown = vec![
            icon(known.1, 13.0, theme.muted_foreground),
            words(
                self.say(known.2 .0, known.2 .1),
                12.5,
                theme.muted_foreground,
            ),
        ];
        let (own, mode) = (chat.id.clone(), known.0);
        let items = menu(move |desk| {
            PERMISSIONS
                .iter()
                .map(|(id, sign, title, about)| {
                    let own = own.clone();
                    let choose = item(desk.say(title.0, title.1), move |desk| {
                        desk.set_chat_option(&own, "permissionMode", id);
                    });
                    let choose = choose.symbol(sign).about(desk.say(about.0, about.1));
                    choose.checked(*id == mode).into()
                })
                .collect()
        });
        let el = if compact {
            row([icon(known.1, 13.0, theme.muted_foreground)])
                .name("permissions")
                .hint(self.say(known.2 .0, known.2 .1))
                .size(28.0, 28.0)
                .justify(Align::Center)
                .radius(7.0)
                .hover(theme.accent)
                .opens(items)
        } else {
            self.small_chooser("permissions", shown, items)
        };
        if plans {
            let mode_name = self.say(known.2 .0, known.2 .1);
            let tip = if self.chinese {
                format!("计划模式生效中，批准或退出后自动恢复「{mode_name}」")
            } else {
                format!("Plan mode active — {mode_name} resumes after approval or exit")
            };
            el.hint(tip)
        } else {
            el
        }
    }

    /// Pill opening the searchable model & effort popover.
    fn model_pill(&self, chat: &Chat) -> Element {
        let theme = &self.theme;
        let current = &chat.options["current"];
        let chosen = current["model"].as_str().unwrap_or_default();
        let models = chat.options["models"]
            .as_array()
            .filter(|a| !a.is_empty())
            .map(Vec::as_slice)
            .unwrap_or_else(|| self.known_models(&chat.agent));
        let known = resolve_model(models, chosen);
        let title = known
            .and_then(|it| it["label"].as_str())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                if chosen.is_empty() {
                    agents::name(&chat.agent)
                } else {
                    chosen.to_owned()
                }
            });
        let mut shown = vec![
            agents::sign(theme, &chat.agent, 14.0),
            words(&title, 12.5, theme.foreground).shrink(),
        ];
        let effort = current["effort"].as_str().unwrap_or_default();
        let efforts_count = known
            .and_then(|it| it["efforts"].as_array())
            .map_or(0, Vec::len);
        if efforts_count == 1 {
            if let Some(single) = known.and_then(|m| {
                crate::backend::chat::models::resolve_effort_for_model(
                    m,
                    (!effort.is_empty()).then_some(effort),
                )
            }) {
                shown.push(words(
                    effort_name(self, single),
                    12.5,
                    theme.muted_foreground,
                ));
            }
        }
        if known.is_some_and(|it| it["supportsFastMode"] == true) && current["fastMode"] == true {
            shown.push(icon("bolt.fill", 11.5, theme.warning));
        }
        shown.push(icon("chevron.down", 9.0, theme.muted_foreground));
        let cid = chat.id.clone();
        row(shown)
            .name("model")
            .hint(title)
            .gap(6.0)
            .height(28.0)
            .max_width(290.0)
            .shrink()
            .pad_x(8.0)
            .radius(8.0)
            .hover(theme.accent.alpha(0.6))
            .on_click(on(move |desk| {
                let open = desk.chats.get(&cid).is_some_and(|c| c.model_picker.open);
                if open {
                    desk.close_model_picker(&cid);
                } else {
                    desk.open_model_picker(&cid);
                }
            }))
    }

    /// Standalone one-click Effort pill shown next to the model pill when the model supports
    /// multiple reasoning effort levels.
    fn effort_pill(&self, chat: &Chat) -> Option<Element> {
        let theme = &self.theme;
        let current = &chat.options["current"];
        let chosen = current["model"].as_str().unwrap_or_default();
        let models = chat.options["models"]
            .as_array()
            .filter(|a| !a.is_empty())
            .map(Vec::as_slice)
            .unwrap_or_else(|| self.known_models(&chat.agent));
        let known = resolve_model(models, chosen)?;
        let efforts = known["efforts"].as_array().filter(|e| e.len() > 1)?;
        let effort_raw = current["effort"].as_str().unwrap_or_default();
        let active_effort = crate::backend::chat::models::resolve_effort_for_model(
            known,
            (!effort_raw.is_empty()).then_some(effort_raw),
        )?;
        let values: Vec<String> = efforts
            .iter()
            .filter_map(|e| e["value"].as_str().map(ToOwned::to_owned))
            .collect();
        if values.len() < 2 {
            return None;
        }
        let cur_val = active_effort.to_owned();
        let cid = chat.id.clone();
        let label = effort_name(self, active_effort);
        let tip = self.say("切换推理强度", "Change reasoning effort");
        Some(
            row([
                icon("gauge.medium", 11.5, theme.muted_foreground),
                words(label, 12.0, theme.muted_foreground).medium(),
                icon("chevron.down", 8.5, theme.muted_foreground),
            ])
            .key(format!("effort-pill-{}-{chosen}", chat.agent))
            .name("effort")
            .hint(tip)
            .gap(4.0)
            .height(26.0)
            .pad_x(7.0)
            .radius(7.0)
            .background(theme.muted.alpha(0.45))
            .hover(theme.accent.alpha(0.7))
            .opens(menu(move |desk| {
                values
                    .iter()
                    .map(|val| {
                        let cid_pick = cid.clone();
                        let v_pick = val.clone();
                        let title = effort_name(desk, val);
                        item(title, move |desk| {
                            desk.set_chat_option(&cid_pick, "effort", &v_pick);
                        })
                        .checked(cur_val == *val)
                        .into()
                    })
                    .collect()
            })),
        )
    }

    fn context_ring(&self, chat: &Chat) -> Option<Element> {
        let theme = &self.theme;
        let (used, size) = context(&chat.context)?;
        let share = used as f64 / size as f64;
        let thousands = |it: u64| {
            if it >= 1_000_000 {
                format!("{:.1}M", it as f64 / 1e6)
            } else {
                format!("{}k", it / 1000)
            }
        };
        let hint = format!(
            "{} {}/{}（{:.0}%）",
            self.say("上下文", "Context"),
            thousands(used),
            thousands(size),
            share * 100.0
        );
        let color = if share > 0.85 {
            theme.warning
        } else {
            theme.muted_foreground
        };
        let shown = ring(
            Ring {
                share,
                color,
                rest: theme.muted_foreground.alpha(0.25),
            },
            16.0,
        );
        let cid_ctx = chat.id.clone();
        Some(
            row([shown])
                .name("context")
                .hint(format!(
                    "{hint} · {}",
                    self.say("点击查看用量明细", "Click for breakdown")
                ))
                .justify(Align::Center)
                .size(26.0, 26.0)
                .radius(6.0)
                .background_if(chat.context_open, theme.accent.alpha(0.75))
                .hover(theme.accent.alpha(0.6))
                .on_click(on(move |desk| desk.toggle_context_breakdown(&cid_ctx))),
        )
    }

    /// Popover above the composer showing commands, skills, and `@` files.
    pub(in crate::desk) fn offer_layer(&self) -> Option<Element> {
        let theme = &self.theme;
        let chat = self.chats.get(&self.current_chat()?)?;
        let (asked, offered) = self.offered(chat)?;
        let (x, y, width, box_height) = self.tree.frame(&format!("composer box {}", chat.id))?;
        let is_remote = self.chat_home(&chat.id).is_some_and(|h| h.host.is_some());
        let at = if offered.is_empty() {
            0
        } else {
            chat.writing.at.min(offered.len() - 1)
        };
        let mut content: Vec<Element> = Vec::new();
        let make_row = |idx: usize, offer: &Offered| {
            let own = chat.id.clone();
            let is_chosen = idx == at;
            let name = if is_chosen { "chosen" } else { "offer" };
            let mut top = vec![
                match offer.sign {
                    Some(sign) => icon(sign, 13.0, theme.muted_foreground),
                    None => self.icons.file(theme, &offer.title, 13.0),
                },
                words(&offer.title, 12.5, theme.foreground).mono().medium(),
            ];
            if !offer.hint.is_empty() {
                top.push(words(&offer.hint, 11.5, theme.muted_foreground));
            }
            top.push(space());
            if let Some(badge) = &offer.badge {
                top.push(
                    row([words(badge, 10.0, theme.muted_foreground)])
                        .pad(1.0, 5.0, 1.0, 5.0)
                        .radius(4.0)
                        .background(theme.muted),
                );
            }
            if offer.group == OfferGroup::Skill {
                let raw_name = offer.title.trim_start_matches(['/', '$']).to_owned();
                let pinned = chat
                    .pinned_skills
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case(&raw_name));
                let cid_pin = chat.id.clone();
                top.push(
                    row([icon(
                        if pinned { "pin.fill" } else { "pin" },
                        10.5,
                        if pinned {
                            theme.primary
                        } else {
                            theme.muted_foreground
                        },
                    )])
                    .name(format!("pin skill {raw_name}"))
                    .hint(if pinned {
                        self.say("取消常驻技能", "Unpin skill")
                    } else {
                        self.say("常驻到输入框顶部", "Pin skill to composer")
                    })
                    .justify(Align::Center)
                    .size(20.0, 20.0)
                    .radius(4.0)
                    .hover(theme.accent)
                    .on_click(on(move |desk| desk.toggle_pin_skill(&cid_pin, &raw_name))),
                );
            }
            let mut col = vec![row(top).gap(6.0)];
            if !offer.about.is_empty() {
                col.push(
                    words(&offer.about, 11.5, theme.muted_foreground)
                        .lines(1)
                        .pad(0.0, 0.0, 0.0, 19.0),
                );
            }
            if let Some(extra) = &offer.extra {
                col.push(
                    words(extra, 10.5, theme.muted_foreground)
                        .lines(1)
                        .pad(0.0, 0.0, 0.0, 19.0),
                );
            }
            column(col)
                .name(format!("{name} {}", offer.title))
                .key(format!("offer {idx}"))
                .gap(2.0)
                .pad(5.0, 10.0, 5.0, 10.0)
                .radius(7.0)
                .background_if(is_chosen, theme.accent.alpha(0.85))
                .hover(theme.accent.alpha(0.5))
                .on_click(on(move |desk| desk.settle_offer(&own, Some(idx))))
        };

        match asked.offer {
            Offers::Files => {
                // Multi-category `@` mention tabs (`全部 | 文件 | 会话 | 待办`).
                let tab_btns: Vec<Element> = MentionTab::ALL
                    .iter()
                    .map(|tab| {
                        let active = chat.mention_tab == *tab;
                        let cid_t = chat.id.clone();
                        let t_val = *tab;
                        row([words(
                            tab.label(self.chinese),
                            11.0,
                            if active {
                                theme.primary_foreground
                            } else {
                                theme.muted_foreground
                            },
                        )
                        .medium()])
                        .name(format!("mention tab {:?}", tab))
                        .height(22.0)
                        .pad_x(8.0)
                        .radius(6.0)
                        .background(if active {
                            theme.primary
                        } else {
                            theme.muted.alpha(0.55)
                        })
                        .hover(if active { theme.primary } else { theme.accent })
                        .on_click(on(move |desk| {
                            if let Some(c) = desk.chats.get_mut(&cid_t) {
                                c.mention_tab = t_val;
                                c.writing.at = 0;
                            }
                        }))
                    })
                    .collect();
                content.push(row(tab_btns).gap(4.0).pad(2.0, 6.0, 6.0, 6.0));
                if offered.is_empty() {
                    content.push(
                        words(
                            self.say("当前分类下没有匹配项", "No matches in this category"),
                            11.5,
                            theme.muted_foreground,
                        )
                        .pad(6.0, 10.0, 8.0, 10.0),
                    );
                } else {
                    for (idx, offer) in offered.iter().enumerate() {
                        content.push(make_row(idx, offer));
                    }
                }
            }
            Offers::Commands { .. } | Offers::Skills => {
                let cmds: Vec<(usize, &Offered)> = offered
                    .iter()
                    .enumerate()
                    .filter(|(_, o)| o.group == OfferGroup::Command)
                    .collect();
                let skills: Vec<(usize, &Offered)> = offered
                    .iter()
                    .enumerate()
                    .filter(|(_, o)| o.group == OfferGroup::Skill)
                    .collect();

                if !cmds.is_empty() {
                    content.push(
                        words(self.say("命令", "Commands"), 11.0, theme.muted_foreground)
                            .semibold()
                            .pad(4.0, 10.0, 2.0, 10.0),
                    );
                    for (idx, o) in cmds {
                        content.push(make_row(idx, o));
                    }
                }
                let wants_skills = asked.offer == Offers::Skills || chat.agent != "codex";
                if wants_skills {
                    let show_skill_section = !skills.is_empty()
                        || chat.skills.loading
                        || chat.skills.failed
                        || is_remote;
                    if show_skill_section {
                        content.push(
                            words(self.say("技能", "Skills"), 11.0, theme.muted_foreground)
                                .semibold()
                                .pad(6.0, 10.0, 2.0, 10.0),
                        );
                        if is_remote {
                            content.push(
                                words(
                                    self.say(
                                        "SSH 聊天中无法列出技能",
                                        "Skills can't be listed in SSH chats",
                                    ),
                                    11.5,
                                    theme.muted_foreground,
                                )
                                .pad(4.0, 10.0, 6.0, 10.0),
                            );
                        } else if chat.skills.loading && skills.is_empty() {
                            content.push(
                                row([
                                    spinner(11.0),
                                    words(
                                        self.say("正在加载技能…", "Loading skills…"),
                                        11.5,
                                        theme.muted_foreground,
                                    ),
                                ])
                                .gap(6.0)
                                .pad(4.0, 10.0, 6.0, 10.0),
                            );
                        } else if chat.skills.failed && skills.is_empty() {
                            let own = chat.id.clone();
                            content.push(
                                row([
                                    words(
                                        self.say("无法加载技能", "Couldn't load skills"),
                                        11.5,
                                        theme.muted_foreground,
                                    )
                                    .grow(),
                                    button(
                                        theme,
                                        self.say("重试", "Retry"),
                                        Kind::Quiet,
                                        on(move |desk| desk.look_for_skills(&own, true)),
                                    )
                                    .height(22.0),
                                ])
                                .gap(6.0)
                                .pad(2.0, 10.0, 4.0, 10.0),
                            );
                        }
                        for (idx, o) in skills {
                            content.push(make_row(idx, o));
                        }
                    }
                }
                if offered.is_empty() && !chat.skills.loading && !is_remote {
                    let empty = match asked.offer {
                        Offers::Skills => self.say("没有匹配的技能", "No matching skills"),
                        _ if chat.agent == "codex" => {
                            self.say("没有匹配的命令", "No matching commands")
                        }
                        _ => self.say("没有匹配的命令或技能", "No matching commands or skills"),
                    };
                    content
                        .push(words(empty, 12.0, theme.muted_foreground).pad(8.0, 10.0, 8.0, 10.0));
                }
            }
        }
        if content.is_empty() {
            return None;
        }
        let below = self.size.height - y - box_height - self.status_bar_height() - 14.0;
        let above = y - 14.0;
        let under = below > above && above < OFFER_MAX_H + 12.0;
        let available = if under { below } else { above };
        let panel = column([scroll(content)
            .reveals((!offered.is_empty()).then(|| format!("offer {at}")))
            .up_to((available - 12.0).clamp(48.0, OFFER_MAX_H))])
        .name("offers")
        .key("offers card")
        .fade_in()
        .width(width)
        .padding(6.0)
        .radius(12.0)
        .border(theme.border)
        .background(theme.popover)
        .shadow()
        .place(
            under.then_some(y + box_height + 4.0),
            None,
            (!under).then_some(self.size.height - y + 4.0),
            Some(x),
        );
        Some(row([panel]).key("offers").lets_through())
    }
}

/// Matches a chosen model ID against catalog rows via the shared backend resolver.
pub(in crate::desk) fn resolve_model<'a>(models: &'a [Value], chosen: &str) -> Option<&'a Value> {
    crate::backend::chat::models::find_model(models, chosen)
}

pub(in crate::desk) fn effort_name(desk: &Desk, value: &str) -> String {
    match value {
        "none" | "off" => desk.say("关闭", "Off"),
        "minimal" => desk.say("最低", "Minimal"),
        "low" => desk.say("低", "Low"),
        "medium" => desk.say("中", "Medium"),
        "high" => desk.say("高", "High"),
        "xhigh" => desk.say("很高", "Extra High"),
        "max" => desk.say("最高", "Max"),
        "ultra" => desk.say("极致", "Ultra"),
        "persistent" => desk.say("持久", "Persistent"),
        "default" => desk.say("默认", "Default"),
        other => other,
    }
    .to_owned()
}

/// How many tokens are used, and how many there are.
fn context(value: &Value) -> Option<(u64, u64)> {
    let used = &value["used"];
    let size = value["window"]["tokens"]
        .as_u64()
        .or_else(|| used["windowTokens"].as_u64())?;
    let names = [
        "inputTokens",
        "cacheCreationInputTokens",
        "cacheReadInputTokens",
        "outputTokens",
    ];
    let sum = || {
        let all = names.iter().filter_map(|it| used["usage"][*it].as_u64());
        all.sum::<u64>()
    };
    let used = used["usedTokens"].as_u64().unwrap_or_else(sum);
    (size > 0 && used > 0).then_some((used, size))
}

/// What the keys mean in the composer right now.
#[derive(Clone, Copy)]
struct State {
    offers: bool,
    offer_menu_open: bool,
    works: bool,
    replying: bool,
    empty: bool,
    /// Whether ↑ and ↓ go through earlier messages.
    back: bool,
    forward: bool,
    send_mode: SendMode,
}

fn chat_key(chat: &str, key: Key, state: State) -> bool {
    let own = chat.to_owned();
    let State {
        offers,
        offer_menu_open,
        works,
        replying,
        empty,
        send_mode,
        ..
    } = state;
    match key {
        Key::Up if offers => crate::desk::enter(move |desk| desk.step_offer(&own, -1)),
        Key::Down if offers => crate::desk::enter(move |desk| desk.step_offer(&own, 1)),
        Key::Up if state.back => crate::desk::enter(move |desk| desk.recall(&own, true)),
        Key::Down if state.forward => crate::desk::enter(move |desk| desk.recall(&own, false)),
        Key::Enter {
            shift: false,
            option: false,
            command: false,
        } if offers => crate::desk::enter(move |desk| desk.settle_offer(&own, None)),
        Key::Tab if offers => crate::desk::enter(move |desk| desk.take_offer(&own, None)),
        Key::BackTab => crate::desk::enter(move |desk| desk.toggle_plan_mode(&own)),
        Key::Escape if offer_menu_open => crate::desk::enter(move |desk| {
            let start = desk.asked_in(&own).map(|it| it.start);
            desk.write_in(&own, |it| it.declined = start);
        }),
        // ⇧⌘↩ always sends first queued message immediately.
        Key::Enter {
            shift: true,
            option: false,
            command: true,
        } => {
            crate::desk::enter(move |desk| desk.send_first_queued(&own));
        }
        // ⌥⌘↩ always does "the other way" (or first queued on empty box).
        Key::Enter {
            shift: false,
            option: true,
            command: true,
        } => {
            crate::desk::enter(move |desk| {
                if empty {
                    desk.send_first_queued(&own);
                } else {
                    desk.send_chat(&own, SendDelivery::Alternate);
                }
            });
        }
        // ⌘↩: sends in mod-enter mode; "other way" (or first queued on empty) in enter / shift-enter.
        Key::Enter {
            shift: false,
            option: false,
            command: true,
        } => {
            let delivery = if send_mode == SendMode::ModEnter {
                SendDelivery::Default
            } else {
                SendDelivery::Alternate
            };
            crate::desk::enter(move |desk| {
                if empty {
                    desk.send_first_queued(&own);
                } else {
                    desk.send_chat(&own, delivery);
                }
            });
        }
        // ⇧↩: sends in shift-enter mode; newline otherwise.
        Key::Enter {
            shift: true,
            option: false,
            command: false,
        } if send_mode == SendMode::ShiftEnter => {
            crate::desk::enter(move |desk| desk.send_chat(&own, SendDelivery::Default));
        }
        // Plain ↩: sends in enter mode; newline otherwise.
        Key::Enter {
            shift: false,
            option: false,
            command: false,
        } if send_mode == SendMode::Enter => {
            crate::desk::enter(move |desk| desk.send_chat(&own, SendDelivery::Default));
        }
        Key::Escape if replying => crate::desk::enter(move |desk| desk.cancel_reply(&own)),
        Key::Escape if works => crate::desk::enter(move |desk| desk.stop_chat(&own)),
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_what_is_being_named() {
        let told = |text: &str, caret: usize, agent: &str| {
            asked(text, caret, agent).map(|it| (it.offer, it.start, it.letters))
        };
        assert_eq!(
            told("/re", 3, "claude"),
            Some((Offers::Commands { at_start: true }, 0, "re".into()))
        );
        assert_eq!(told("/re x", 5, "claude"), None);
        assert_eq!(
            told("看 /re", 5, "claude"),
            Some((Offers::Commands { at_start: false }, 4, "re".into()))
        );
        assert_eq!(
            told("use $my-sk", 10, "codex"),
            Some((Offers::Skills, 4, "my-sk".into()))
        );
        assert_eq!(told("use $PATH", 9, "codex"), None);
        assert_eq!(told("use $123", 8, "codex"), None);
        assert_eq!(told("use $my", 7, "claude"), None);
        assert_eq!(
            told("看@src/m", 7, "claude"),
            Some((Offers::Files, 3, "src/m".into()))
        );
        assert_eq!(told("a@b.c", 5, "claude"), None);
        assert_eq!(told("@a b", 4, "claude"), None);
        assert_eq!(
            told("😀 @ab cd", 6, "claude"),
            Some((Offers::Files, 5, "ab".into()))
        );
        assert_eq!(told("", 0, "claude"), None);
        assert_eq!(
            told("@", 9, "claude"),
            Some((Offers::Files, 0, String::new()))
        );
    }

    #[test]
    fn ranks_commands_and_splits_slash_args() {
        assert_eq!(rank_match("plan", "plan", None, ""), Some(0));
        assert_eq!(rank_match("pl", "plan", None, ""), Some(2));
        assert_eq!(rank_match("lan", "plan", None, ""), Some(4));
        assert_eq!(
            rank_match("sessions", "resume", Some("sessions"), ""),
            Some(1)
        );
        assert_eq!(
            split_slash_command("/plan do x"),
            Some(("plan", "do x", false))
        );
        assert_eq!(
            split_slash_command("/compact line1\nline2"),
            Some(("compact", "line1\nline2", true))
        );
    }

    #[test]
    fn counts_the_context() {
        let estimate = json!({
            "used": { "usage": { "inputTokens": 10, "cacheReadInputTokens": 30, "outputTokens": 2 } },
            "window": { "tokens": 200 },
        });
        assert_eq!(context(&estimate), Some((42, 200)));
        let report = json!({ "used": { "usedTokens": 5, "windowTokens": 50 } });
        assert_eq!(context(&report), Some((5, 50)));
        assert_eq!(context(&Value::Null), None);
    }

    #[test]
    fn tells_pictures_from_other_files() {
        assert!(is_picture("/a/b.PNG") && is_picture("x.jpeg"));
        assert!(!is_picture("/a/png") && !is_picture("notes.md"));
    }
}
