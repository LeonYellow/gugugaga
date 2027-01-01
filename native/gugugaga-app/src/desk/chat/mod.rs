//! Chats: conversations with an agent that are drawn here instead of in a terminal. The backend keeps
//! them and runs the agents; a chat is followed for as long as it is in sight.

mod asks;
mod composer;
pub(super) mod distribute;
mod drafts;
pub(super) mod export;
pub(super) mod extras;
pub(super) mod global;
pub(super) mod helpers;
pub(super) mod journal;
pub(in crate::desk) mod models;
pub(super) mod overview;
pub(super) mod page;
pub(super) mod pictures;
pub(super) mod quotes;
pub(super) mod rail;
pub(super) mod reply;
pub(super) mod rows;
mod search;
mod sheet;
mod tasks;
pub mod tools;

pub(super) use composer::{effort_name, PastedPreview};
pub(super) use drafts::Drafts;
pub(super) use extras::ForkPromptModal;
pub(super) use global::GlobalChat;
use gugugaga_kit::element::*;
use gugugaga_kit::list::{Landing, List, Place, RowHeight, Scrolled, END};
pub(super) use models::RecentModel;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use self::asks::Reply;
use self::composer::Writing;
use self::helpers::Helper;
use self::journal::message;
pub use self::page::moment;
use self::page::{row_of, Book, Page};
pub use self::search::Sayings;
use self::sheet::Watched;
use super::agents::{self, Runs};
use super::files::{linked, linked_spot, Files, Opening};
use super::model::Tab;
use super::parts::*;
use super::reader::READER;
use super::tabs::Place as TabPlace;
use super::Desk;
use crate::backend::{chat_pane, new_id, now};

/// What one reads is not wider than this in helper sheets.
const WIDEST: f64 = 740.0;
/// Whoever waits longer than this is told so.
const SOON: Duration = Duration::from_millis(300);
/// How many older items are read at once.
const PAGE: usize = 200;

/// Modal precheck dialog showing safe vs. conflicting files before rewinding or undoing a turn.
pub struct RewindPreviewModal {
    pub chat_id: String,
    pub turn_item_id: String,
    pub mode: &'static str,
    pub loading: bool,
    pub preview: Option<Value>,
    pub error: Option<String>,
}

/// Modal dialog configuring `/goal` auto-verification continuation for a chat.
pub struct GoalModal {
    pub chat_id: String,
    pub objective: String,
    pub verify_command: String,
    pub max_rounds: u32,
    pub error: Option<String>,
}

/// Pending isolated worktree creation triggered when sending the first message with `☑ Worktree`.
#[derive(Clone)]
pub(super) struct WorktreeMaking {
    pub project: String,
    pub source_workspace: Option<String>,
    pub base_branch: Option<String>,
    pub raw_text: String,
    pub final_text: String,
    pub pictures: Vec<String>,
    pub pasted_texts: Vec<String>,
    pub quotes: Vec<quotes::Quote>,
    pub busy: bool,
    pub error: Option<String>,
}

/// Something that waits until the agent is done with what it does.
struct Queued {
    id: String,
    text: String,
    pictures: Vec<String>,
    locked_model: Option<String>,
    locked_effort: Option<String>,
}

pub struct Chat {
    id: String,
    pub(super) agent: String,
    /// True while `agentSession.create` is still in flight for a newly opened global chat.
    pub(super) creating: bool,
    /// Optional project workspace or plain local folder bound as context.
    pub(super) context_workspace: Option<String>,
    pub(super) context_folder: Option<String>,
    /// On-demand worktree isolation toggle for a fresh draft session (`☐/☑ Worktree`).
    pub(super) draft_worktree: bool,
    /// Base branch chosen for the new worktree (without switching the main checkout's HEAD).
    pub(super) draft_worktree_base: Option<String>,
    /// In-flight or failed worktree creation state for the first message.
    pub(super) worktree_making: Option<WorktreeMaking>,
    /// Active or recent `/goal` auto-verification state pushed by the backend.
    pub(super) goal: Option<Value>,
    /// What it is followed by, while it is in sight.
    stream: Option<String>,
    pub(in crate::desk) book: Rc<RefCell<Book>>,
    /// Its newest page has come, or never will.
    known: bool,
    /// When it was asked for that.
    asked: u64,
    missing: Option<String>,
    working: bool,
    /// What keeps it waiting, or what it thinks about, as the backend tells it.
    activity: Value,
    /// The user wants it to stop, and it has not yet.
    stopping: bool,
    /// It was stopped or failed, so what is queued waits for a word.
    paused: bool,
    pause_reason: Option<String>,
    /// Approvals and questions nobody has answered.
    waiting: Vec<String>,
    /// Which request the user chose when more than one is actionable.
    selected_ask: Option<String>,
    queue: Vec<Queued>,
    commands: Vec<Value>,
    context: Value,
    pub(in crate::desk) options: Value,
    /// Monotonic counter guarding `load_chat_options` against stale out-of-order responses
    /// during rapid model/provider switches.
    pub(super) options_seq: u64,
    writing: Writing,
    replies: HashMap<String, Reply>,
    /// The files of its workspace, and when they were listed.
    files: (u64, Files),
    at_end: bool,
    /// Where its list was left.
    place: Rc<RefCell<Option<Place>>>,
    /// Rises with every wish to go to the end.
    steps: u64,
    /// Older items are on their way, and perhaps one the user wants to see.
    reaching_back: bool,
    /// There is little left above what is in sight.
    nears_start: bool,
    heading: Option<String>,
    /// For how many more times it is drawn it stays where it is, even at the end.
    holds: u8,
    /// Where a text was found that is looked for, and which of these places is shown.
    found: Vec<Spot>,
    at: Option<usize>,
    /// The helper the user looks at.
    watched: Option<Watched>,
    /// User override for folding the task checklist (`None` = auto: expanded while active/incomplete, collapsed once all done & idle).
    folds_tasks: Option<bool>,
    /// Snapshot signature of the task list the user explicitly dismissed.
    dismissed_tasks: Option<String>,
    /// Snapshot signature of the completed subagent fleet the user explicitly dismissed.
    dismissed_fleet: Option<String>,
    /// Active reply target pinned above the composer.
    reply_to: Option<reply::ReplyTarget>,
    /// Where the next `reveal` should land (`Near` or `Top`).
    landing: Landing,
    /// Occurrence index within the currently highlighted search row.
    active_occ: Option<usize>,
    /// Last find text entered in this chat, restored when ⌘F reopens.
    pub(in crate::desk) last_find: String,
    /// Right-side user-message navigation rail state.
    rail: rail::RailState,
    /// Searchable model/effort picker popover state.
    model_picker: models::ModelPicker,
    /// Discovered skills cache for `/` and `$` autocomplete.
    skills: composer::SkillCache,
    /// Queue UI state: collapsed card, showing all rows, expanded individual rows, inline edit.
    queue_folded: bool,
    queue_expanded: bool,
    queue_open_rows: HashSet<String>,
    editing_queued: Option<(String, String, Vec<String>)>,
    /// `/btw` non-interrupting side-question cards floating above the composer.
    pub(super) btw: Vec<extras::BtwEntry>,
    /// Per-turn user rating (`1` = thumbs up, `-1` = thumbs down).
    pub(super) turn_ratings: HashMap<String, i8>,
    /// Per-turn inline side comments (`chatComment`) with handoff to agent.
    pub(super) turn_comments: HashMap<String, Vec<extras::TurnComment>>,
    pub(super) open_comment_turn: Option<String>,
    pub(super) comment_draft: String,
    /// Pinned skills auto-prepended to subsequent messages in this chat.
    pub(super) pinned_skills: Vec<String>,
    /// Optional user-resized composer height (px); `None` = auto-fit.
    pub(super) composer_height: Option<f64>,
    pub(super) composer_drag_from: Option<f64>,
    /// Dedicated monospace code-block editing drawer inside the composer.
    pub(super) code_block: extras::CodeBlockDraft,
    /// Inline automation schedule bar inside the composer.
    pub(super) schedule: extras::ScheduleDraft,
    /// Whether the clickable Context Usage Breakdown popover is currently open.
    pub(super) context_open: bool,
    /// Active category tab inside the `@` mention popover.
    pub(super) mention_tab: extras::MentionTab,
    /// Draft text for adding a new task inline inside the Task Board.
    pub(super) task_draft: String,
    /// Compaction summary note IDs expanded by the user.
    pub(super) expanded_compactions: HashSet<String>,
    /// 4-facet Conversation Overview popover state.
    pub(super) overview_open: bool,
    pub(super) overview_tab: overview::OverviewTab,
    /// Expanded file paths inside the Overview -> Products edit-history accordion.
    pub(super) expanded_overview_files: HashSet<String>,
    /// Cached live egress diagnostic probe result (`net:diagnoseEgress`).
    pub(super) egress_probe: Option<Value>,
    pub(super) egress_probing: bool,
    /// Last multi-image auto-shrink savings report `(from_bytes, to_bytes)`.
    pub(super) image_shrink_report: Option<(u64, u64)>,
}

/// A matched occurrence inside a conversation: `(item_id, block_part, occurrence_index)`.
type Spot = (String, usize, usize);

impl Chat {
    pub(super) fn new(id: &str, agent: &str) -> Self {
        Self {
            id: id.to_owned(),
            agent: agent.to_owned(),
            creating: false,
            context_workspace: None,
            context_folder: None,
            draft_worktree: false,
            draft_worktree_base: None,
            worktree_making: None,
            goal: None,
            stream: None,
            book: Rc::default(),
            known: false,
            asked: 0,
            missing: None,
            working: false,
            activity: Value::Null,
            stopping: false,
            paused: false,
            pause_reason: None,
            waiting: Vec::new(),
            selected_ask: None,
            queue: Vec::new(),
            commands: Vec::new(),
            context: Value::Null,
            options: Value::Null,
            options_seq: 0,
            writing: Writing::default(),
            replies: HashMap::new(),
            files: (0, Files::default()),
            at_end: true,
            place: Rc::default(),
            steps: 0,
            reaching_back: false,
            nears_start: false,
            heading: None,
            holds: 0,
            found: Vec::new(),
            at: None,
            watched: None,
            folds_tasks: None,
            dismissed_tasks: None,
            dismissed_fleet: None,
            reply_to: None,
            landing: Landing::Near,
            active_occ: None,
            last_find: String::new(),
            rail: rail::RailState::default(),
            model_picker: models::ModelPicker::default(),
            skills: composer::SkillCache::default(),
            queue_folded: false,
            queue_expanded: false,
            queue_open_rows: HashSet::new(),
            editing_queued: None,
            btw: Vec::new(),
            turn_ratings: HashMap::new(),
            turn_comments: HashMap::new(),
            open_comment_turn: None,
            comment_draft: String::new(),
            pinned_skills: Vec::new(),
            composer_height: None,
            composer_drag_from: None,
            code_block: extras::CodeBlockDraft::default(),
            schedule: extras::ScheduleDraft::default(),
            context_open: false,
            mention_tab: extras::MentionTab::All,
            task_draft: String::new(),
            expanded_compactions: HashSet::new(),
            overview_open: false,
            overview_tab: overview::OverviewTab::Turns,
            expanded_overview_files: HashSet::new(),
            egress_probe: None,
            egress_probing: false,
            image_shrink_report: None,
        }
    }

    pub(super) fn queued_count(&self) -> usize {
        self.queue.len()
    }

    pub(super) fn is_working(&self) -> bool {
        self.working
    }

    pub(in crate::desk) fn waiting_ids(&self) -> &[String] {
        &self.waiting
    }

    pub(super) fn is_writing_focused(&self) -> bool {
        self.writing.focused
    }

    /// Whether this chat's agent supports non-interrupting mid-turn steering.
    pub(super) fn can_inject_steer(&self) -> bool {
        match self.options["steering"].as_str() {
            Some("inject") => true,
            Some(_) => false,
            None => matches!(
                self.agent.as_str(),
                "claude" | "codex" | "antigravity" | "codebuddy"
            ),
        }
    }

    /// Whether a command is carried out by the app, and not by the agent.
    fn does(&self, command: &str) -> bool {
        let all = self.options["conversationCommands"].as_array();
        all.is_some_and(|all| all.iter().any(|it| it == command))
    }

    fn go_to_end(&mut self) {
        self.at = None;
        self.steps += 1;
        self.at_end = true;
    }

    pub(in crate::desk) fn is_empty(&self) -> bool {
        self.book.borrow().journal.items.is_empty()
    }

    /// The turn that goes on, when this brings news of it and the user reads something in the middle of it.
    fn turn_being_read(&self, batch: &Value) -> Option<String> {
        let mut book = self.book.borrow_mut();
        let at = book.journal.running_at().filter(|_| !self.at_end)?;
        let id = book.journal.items[at].id.clone();
        let mut news = batch["items"].as_array().into_iter().flatten();
        news.find(|it| it["itemId"] == *id)?;
        let last = self.place.borrow().as_ref()?.last_row()?;
        let counts = book.parts();
        let rows = rows::rows(&book.journal.items, &book.open, true, |at| counts[at]);
        let shown = rows.get(last)?.item();
        shown.is_none_or(|it| it > at).then_some(id)
    }

    /// Whether something goes on in it whose seconds are counted. Helpers can outlast their agent.
    fn counts_time(&self) -> bool {
        self.working || helpers::any_at_work(&self.book.borrow().journal.items)
    }
}

/// The tab a chat is shown in, wherever it is opened from.
fn tab_of(chat: &str) -> String {
    format!("structured-agent-session-{chat}")
}

impl Desk {
    pub(super) fn current_chat(&self) -> Option<String> {
        if self.mode == super::Mode::Chat {
            return self.active_chat.clone();
        }
        if self.mode != super::Mode::Workspace {
            return None;
        }
        let tab = self.current_tab()?;
        (tab.kind == "agent-session").then(|| tab.entity.clone())
    }

    /// The chats in front of the user, each with its agent.
    fn chats_in_sight(&self) -> Vec<(String, String)> {
        if self.mode == super::Mode::Chat {
            return self
                .active_chat
                .as_ref()
                .map(|id| {
                    let agent = self
                        .chats
                        .get(id)
                        .map(|c| c.agent.clone())
                        .or_else(|| self.global_chats.get(id).map(|g| g.agent.clone()))
                        .unwrap_or_else(|| "codex".into());
                    vec![(id.clone(), agent)]
                })
                .unwrap_or_default();
        }
        if self.mode != super::Mode::Workspace {
            return Vec::new();
        }
        let workspace = self.workspace.as_deref().unwrap_or_default();
        let Some(room) = self.rooms.get(workspace) else {
            return Vec::new();
        };
        let shown = room.groups.iter();
        shown
            .filter_map(|it| self.shown_tab(workspace, &it.0))
            .filter(|it| it.kind == "agent-session")
            .map(|it| (it.entity.clone(), it.agent.clone().unwrap_or_default()))
            .collect()
    }

    /// A pending question belongs to the island as well as the chat. Keep one
    /// subscription for both, without starting a background agent just to read it.
    pub(super) fn follow_chats(&mut self) {
        let mut shown = self.chats_in_sight();
        let foreground = shown.len();
        if !self.stage.island_hidden {
            for (pane, agent) in &self.agents {
                if agent.work == agents::Work::Waiting
                    && *pane == chat_pane(&agent.handle)
                    && !shown.iter().any(|(id, _)| id == &agent.handle)
                {
                    shown.push((agent.handle.clone(), agent.kind.clone()));
                }
            }
        }
        for chat in self.chats.values_mut() {
            chat.holds = chat.holds.saturating_sub(1);
        }
        for reader in self.readers.values_mut() {
            reader.holds = reader.holds.saturating_sub(1);
        }
        for (index, (id, agent)) in shown.iter().enumerate() {
            let visible = index < foreground;
            let draft = self.drafts.get(id);
            let chat = self.chats.entry(id.clone()).or_insert_with(|| {
                let mut chat = Chat::new(id, agent);
                if let Some(g) = self.global_chats.get(id) {
                    chat.context_workspace.clone_from(&g.context_workspace);
                    chat.context_folder.clone_from(&g.context_folder);
                }
                if let Some(draft) = draft {
                    chat.writing.recall(draft);
                }
                chat
            });
            if chat.creating {
                continue;
            }
            if chat.stream.is_some() {
                if visible && !chat.options.is_object() && !chat.writing.focused {
                    chat.writing.focused = true;
                    self.load_chat_options(id);
                    self.load_chat_outline(id);
                }
                continue;
            }
            chat.writing.focused = visible;
            let own = id.clone();
            let cursor = chat.book.borrow().journal.cursor.clone();
            chat.at_end |= !chat.known;
            let params = json!({ "sessionId": id, "cursor": cursor });
            let stream = self.subscribe("agentSession.subscribe", params, move |desk, piece| {
                desk.hear_chat(&own, piece);
            });
            if let Some(chat) = self.chats.get_mut(id) {
                chat.stream = Some(stream);
                chat.asked = now();
                if !chat.known {
                    self.later(SOON, |_| {});
                }
            }
            if !visible {
                continue;
            }
            // The agent gets ready while the user reads.
            let hold = json!({ "sessionId": id, "envelope": { "sessionId": id } });
            self.client.call("agentSession.hold", hold, |_, _| {});
            self.load_chat_options(id);
            self.load_chat_outline(id);
        }
        let mut gone = Vec::new();
        for chat in self.chats.values_mut() {
            if shown.iter().any(|it| it.0 == chat.id) {
                continue;
            }
            if let Some(stream) = chat.stream.take() {
                gone.push(stream);
                chat.known &= !chat.at_end;
                chat.book.borrow_mut().close(chat.known);
                chat.files = (0, Files::default());
            }
        }
        let had_gone = !gone.is_empty();
        for stream in gone {
            self.streams.remove(&stream);
            let request = json!({ "subscriptionId": stream });
            self.client.tell("runtime:unsubscribe", request);
        }
        if had_gone {
            self.reclaim = true;
        }
        let works = shown
            .iter()
            .take(foreground)
            .any(|it| self.chats.get(&it.0).is_some_and(Chat::counts_time));
        if works && !std::mem::replace(&mut self.ticking, true) {
            // How long it works is counted in seconds.
            self.later(Duration::from_secs(1), |desk| desk.ticking = false);
        }
    }

    /// A stream was refused, so what it was for will never come.
    pub(super) fn stream_refused(&mut self, stream: &str, reason: &str) {
        let mut chats = self.chats.values_mut();
        if let Some(chat) = chats.find(|it| it.stream.as_deref() == Some(stream)) {
            (chat.known, chat.missing) = (true, Some(reason.to_owned()));
        }
    }

    fn hear_chat(&mut self, id: &str, piece: &Value) {
        let Some(chat) = self.chats.get_mut(id) else {
            return;
        };
        let page = &piece["page"];
        let whole = page.is_object();
        let reads = chat.turn_being_read(&piece["batch"]);
        let missed = {
            let mut book = chat.book.borrow_mut();
            let missed = !book.receive(if whole { page } else { &piece["batch"] }, whole);
            chat.known |= whole;
            // What somebody reads is not folded away under their eyes when the agent is done.
            if let Some(turn) = reads.filter(|it| !book.journal.is_running(it)) {
                book.open.insert(turn);
            }
            missed
        };
        let source = if whole { page } else { piece };
        if let Some(working) = source["working"].as_bool() {
            chat.working = working;
            chat.stopping &= working;
        }
        if let Some(activity) = piece.get("activity") {
            chat.activity = activity.clone();
        }
        if let Some(pause) = piece.get("queuePause") {
            chat.paused = pause.is_object();
            chat.pause_reason = pause["reason"].as_str().map(ToOwned::to_owned);
        }
        if let Some(waiting) = source["actionablePromptIds"].as_array() {
            let ids = waiting.iter().filter_map(Value::as_str);
            chat.waiting = ids.map(Into::into).collect();
            if let Some(ask) = &chat.selected_ask {
                if let Some(at) = chat.waiting.iter().position(|id| id == ask) {
                    chat.waiting.rotate_left(at);
                } else {
                    chat.selected_ask = None;
                }
            }
            chat.replies.retain(|key, _| chat.waiting.contains(key));
        }
        let sent = if whole {
            &page["submissions"]
        } else {
            &piece["batch"]["submissions"]
        };
        for one in sent.as_array().into_iter().flatten() {
            let id = one["clientMessageId"].as_str().unwrap_or_default();
            let item = format!("gugugaga:{id}");
            let mut book = chat.book.borrow_mut();
            if one["dispatchState"] == "rejected" {
                let reason = one["reason"].as_str().unwrap_or_default();
                book.refused.insert(item, reason.to_owned());
            } else {
                book.refused.remove(&item);
            }
        }
        let mut displaced_edit: Option<(String, Vec<String>)> = None;
        if let Some(queue) = piece["queuedMessages"].as_array() {
            let cur_m = chat.options["current"]["model"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let cur_e = chat.options["current"]["effort"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let prev: HashMap<String, (Option<String>, Option<String>)> = chat
                .queue
                .iter()
                .map(|q| {
                    (
                        q.id.clone(),
                        (q.locked_model.clone(), q.locked_effort.clone()),
                    )
                })
                .collect();
            chat.queue = queue
                .iter()
                .map(|v| {
                    let mut q = read_queued(v);
                    if let Some((pm, pe)) = prev.get(&q.id) {
                        q.locked_model = pm.clone();
                        q.locked_effort = pe.clone();
                    } else {
                        q.locked_model = q.locked_model.or_else(|| cur_m.clone());
                        q.locked_effort = q.locked_effort.or_else(|| cur_e.clone());
                    }
                    q
                })
                .collect();
            if chat.queue.is_empty() {
                chat.queue_folded = false;
                chat.queue_expanded = false;
                chat.queue_open_rows.clear();
            }
            if let Some((eid, _, _)) = &chat.editing_queued {
                if !chat.queue.iter().any(|m| &m.id == eid) {
                    if let Some((_, txt, pics)) = chat.editing_queued.take() {
                        displaced_edit = Some((txt, pics));
                    }
                }
            }
        }
        if let Some(commands) = piece["commands"].as_array() {
            chat.commands.clone_from(commands);
        }
        if let Some(context) = piece.get("contextUsage") {
            chat.context = context.clone();
        }
        if let Some(goal) = piece.get("goal") {
            chat.goal = goal.is_object().then(|| goal.clone());
        }
        if missed {
            // Something got lost, so it starts over.
            if let Some(stream) = chat.stream.take() {
                self.streams.remove(&stream);
                let request = json!({ "subscriptionId": stream });
                self.client.tell("runtime:unsubscribe", request);
            }
        }
        let items = piece["batch"]["items"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let turn_changed = whole || items.iter().any(|i| i["body"]["kind"] == "turn");
        let posted = items.iter().any(|i| i["body"]["role"] == "user");
        let wrote = items.iter().any(|i| i["body"]["role"] == "assistant");
        if let Some(chat) = self.chats.get_mut(id) {
            let book = chat.book.borrow();
            if turn_changed || posted {
                chat.rail.sync_from_items(&book.journal.items);
            } else if wrote {
                chat.rail.refresh_latest(&book.journal.items);
            }
        }
        if let Some((txt, pics)) = displaced_edit {
            self.insert_in_chat(id, &txt);
            self.attach(id, &pics);
            let msg = self
                .say(
                    "此消息已发送或移除，你编辑的内容已放入聊天输入框",
                    "This message was already sent or removed. Your edit is in the chat box.",
                )
                .to_owned();
            self.tell(msg, None);
        }
        if whole
            || (wrote
                && items.iter().any(|i| {
                    i["body"]["blocks"][0]["text"].as_str().is_some_and(|text| {
                        text.contains("$$") || text.contains("```") || text.contains("~~~")
                    })
                }))
        {
            self.ensure_chat_diagrams(id);
        }
        if turn_changed {
            self.record_chat_changelog(id);
        }
        if whole || !items.is_empty() {
            self.look_again(id);
        }
    }

    /// Lets go of a chat whose tab was closed. What was not sent yet waits for it to be reopened.
    pub(super) fn forget_chat(&mut self, id: &str) {
        let Some(mut chat) = self.chats.remove(id) else {
            return;
        };
        if let Some(stream) = chat.stream.take() {
            self.streams.remove(&stream);
            let request = json!({ "subscriptionId": stream });
            self.client.tell("runtime:unsubscribe", request);
        }
        if !chat.writing.is_blank() {
            let mut kept = Chat::new(id, &chat.agent);
            kept.writing = std::mem::take(&mut chat.writing);
            self.chats.insert(id.to_owned(), kept);
        }
        self.reclaim = true;
    }

    pub(super) fn load_chat_options(&mut self, id: &str) {
        let seq = match self.chats.get_mut(id) {
            Some(chat) => {
                chat.options_seq = chat.options_seq.wrapping_add(1);
                chat.options_seq
            }
            None => return,
        };
        let own = id.to_owned();
        let request = json!({ "sessionId": id });
        self.client
            .call("agentSession.options", request, move |desk, options| {
                let mut missing_agent = None;
                if let (Some(chat), Ok(options)) = (desk.chats.get_mut(&own), options) {
                    if chat.options_seq != seq {
                        return;
                    }
                    if let Some(agent) = options["agent"].as_str().filter(|s| !s.is_empty()) {
                        chat.agent = agent.to_owned();
                    }
                    if options.get("contextWorkspace").is_some() {
                        chat.context_workspace = options["contextWorkspace"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned);
                    }
                    if options.get("contextFolder").is_some() {
                        chat.context_folder = options["contextFolder"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned);
                    }
                    if options["modelsKnown"] != true
                        && options["models"].as_array().is_none_or(Vec::is_empty)
                    {
                        missing_agent = Some(chat.agent.clone());
                    }
                    chat.options = options;
                }
                if let Some(agent) = missing_agent {
                    desk.need_models(&agent);
                }
            });
    }

    /// What all chats do, whether they are shown or not.
    pub(super) fn hear_chats(&mut self, piece: &Value) {
        let list = |name: &str| piece[name].as_array().cloned().unwrap_or_default();
        for named in list("conversationNames") {
            self.name_chat(&named);
        }
        for summary in list("sessions").iter().chain([&piece["session"]]) {
            let Some(id) = summary["sessionId"].as_str() else {
                continue;
            };
            self.name_chat(summary);
            self.hear_chat_state(id, summary);
        }
        for id in list("sessionIds").iter().filter_map(Value::as_str) {
            self.agents.remove(&chat_pane(id));
            self.chat_names.remove(id);
            self.chats.remove(id);
            self.global_chats.remove(id);
            self.forget_draft(id);
        }
    }

    fn name_chat(&mut self, about: &Value) {
        let id = about["sessionId"].as_str();
        let name = about["conversationName"].as_str();
        if let (Some(id), Some(name)) = (id, name) {
            self.chat_names.insert(id.to_owned(), name.to_owned());
        }
    }

    fn hear_chat_state(&mut self, id: &str, summary: &Value) {
        if let Some(global) = GlobalChat::read(summary) {
            self.global_chats.insert(id.to_owned(), global);
        } else if summary["workspaceId"]
            .as_str()
            .is_some_and(|w| !w.is_empty() && w != crate::backend::chat::GLOBAL_WORKSPACE)
        {
            self.global_chats.remove(id);
        }
        let text = |name: &str| summary[name].as_str().unwrap_or_default().to_owned();
        let held = (text("workspaceId"), id.to_owned(), text("agent"));
        if !held.0.is_empty() {
            self.chat_of.insert(id.to_owned(), held.clone());
        }
        if let Some(session) = summary["providerSession"]["id"].as_str() {
            self.chat_of.insert(session.to_owned(), held);
        }
        self.hear_chat_agent(&chat_pane(id), summary);
        let mut agent_changed = false;
        if let Some(chat) = self.chats.get_mut(id) {
            if let Some(agent) = summary["agent"].as_str().filter(|s| !s.is_empty()) {
                if chat.agent != agent {
                    chat.agent = agent.to_owned();
                    agent_changed = true;
                }
            }
            if summary.get("contextWorkspace").is_some() {
                chat.context_workspace = summary["contextWorkspace"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
            }
            if summary.get("contextFolder").is_some() {
                chat.context_folder = summary["contextFolder"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
            }
        }
        // What it runs on can have changed, and then the choices are others too.
        let is_new = self.chats.get(id).is_some_and(|it| {
            let current = &it.options["current"];
            let differs = |own: &str, name: &str| {
                let said = &summary[name];
                said.is_string() && current[own] != *said
            };
            let ready =
                summary["hostExecutionPhase"] == "ready" && it.options["modelsKnown"] != true;
            it.stream.is_some()
                && (agent_changed
                    || ready
                    || differs("model", "model")
                    || differs("effort", "effort")
                    || differs("permissionMode", "permissionMode")
                    || differs("interactionMode", "interactionMode"))
        });
        if is_new {
            self.load_chat_options(id);
            self.load_chat_outline(id);
        }
    }

    fn chat_scrolled(&mut self, id: &str, to: Scrolled) {
        let Some(chat) = self.chats.get_mut(id) else {
            return;
        };
        let change = chat.at_end != to.at_end;
        (chat.at_end, chat.nears_start) = (to.at_end, to.nears_start);
        if to.nears_start {
            self.reach_back(id, PAGE);
        }
        // The list has already moved. Rebuilding the whole window in its bounds
        // notification stalls the first wheel event. Only the return-to-end
        // button needs a refresh, after the current event is delivered.
        self.unchanged = true;
        if change {
            self.later(Duration::from_millis(16), |_| {});
        }
    }

    // ---- what the user does ----

    /// Opens a chat in the current workspace, perhaps with something to begin with.
    pub(super) fn new_chat(
        &mut self,
        agent: &str,
        first: &str,
        index: Option<usize>,
    ) -> Option<String> {
        self.new_chat_with(agent, first, index, &Runs::default())
    }

    /// The same, on another model than usual.
    pub(super) fn new_chat_with(
        &mut self,
        agent: &str,
        first: &str,
        index: Option<usize>,
        runs: &Runs,
    ) -> Option<String> {
        let workspace = self.workspace.clone()?;
        Some(self.new_chat_in(&workspace, agent, first, index, runs))
    }

    /// The same in any workspace.
    pub(super) fn new_chat_in(
        &mut self,
        workspace: &str,
        agent: &str,
        first: &str,
        index: Option<usize>,
        runs: &Runs,
    ) -> String {
        let workspace = workspace.to_owned();
        let id = new_id();
        let mut params = json!({
            "envelope": { "sessionId": id, "clientOperationId": new_id() },
            "agent": agent, "worktree": format!("id:{workspace}"), "surfaceTab": false,
            "options": {},
        });
        runs.write(&mut params["options"]);
        if !first.trim().is_empty() {
            let body = message(first.trim(), &[]);
            params["firstMessage"] = json!({ "clientMessageId": new_id(), "body": body });
        }
        let (agent, group) = (agent.to_owned(), self.current_group(&workspace));
        let made = id.clone();
        self.client.call(
            "agentSession.create",
            params,
            move |desk, answer| match answer {
                Ok(_) => desk.show_chat(&workspace, &made, &agent, (group, index)),
                Err(error) => desk.complain(error),
            },
        );
        id
    }

    /// Opens the tab of a chat that is there already.
    pub(super) fn show_chat(
        &mut self,
        workspace: &str,
        id: &str,
        agent: &str,
        (group, index): TabPlace,
    ) {
        let tab = tab_of(id);
        self.command(json!({
            "type": "openAgentSessionTab", "workspace": workspace, "tabId": tab, "sessionId": id,
            "agent": agent, "groupId": group, "index": index,
        }));
        if self.workspace.as_deref() == Some(workspace) {
            self.wanted = Some(tab);
        }
    }

    /// Starts a fresh structured chat session tab inside `workspace` (entering `Mode::Workspace`),
    /// honoring the user's remembered `(agent, model)` preference and optional tab `group`.
    pub(in crate::desk) fn new_workspace_session(
        &mut self,
        workspace: &str,
        group: Option<&str>,
    ) -> String {
        self.leave_peek();
        self.uncover();
        self.enter_workspace(workspace);
        if let Some(g) = group.filter(|s| !s.is_empty()) {
            self.focus_group(g);
        }
        let (agent, model) = self.preferred_global_model();
        let runs = Runs {
            model,
            in_chat: Some(true),
            ..Runs::default()
        };
        self.new_chat_in(workspace, &agent, "", None, &runs)
    }

    /// Opens a fresh structured chat session tab in the active workspace (or global chat if none).
    pub(in crate::desk) fn new_workspace_session_here(&mut self) {
        if self.mode == super::Mode::Workspace {
            if let Some(ws) = self.workspace.clone() {
                self.new_workspace_session(&ws, None);
                return;
            }
        }
        if let Some(ws) = self.workspace.clone() {
            self.new_workspace_session(&ws, None);
        } else {
            self.new_global_chat();
        }
    }

    /// Navigates to any structured chat session (`Mode::Chat` for global chats, or its workspace tab).
    pub(in crate::desk) fn jump_to_chat(&mut self, chat_id: &str) {
        if self.global_chats.contains_key(chat_id)
            || self
                .chat_of
                .get(chat_id)
                .is_some_and(|(ws, _, _)| ws == crate::backend::chat::GLOBAL_WORKSPACE)
        {
            self.open_global_chat(chat_id);
            return;
        }
        if let Some((ws, _, agent)) = self.chat_of.get(chat_id).cloned() {
            if !ws.is_empty() {
                self.enter_workspace(&ws);
                let group = self.current_group(&ws);
                self.show_chat(&ws, chat_id, &agent, (group, None));
                return;
            }
        }
        self.open_global_chat(chat_id);
    }

    /// Whether `chat_id` is backed by (or bound to) a Git project that supports creating a new worktree.
    pub(in crate::desk) fn can_fork_chat_to_worktree(&self, chat_id: &str) -> bool {
        self.chat_home(chat_id).is_some_and(|home| {
            home.git
                && !home.project.is_empty()
                && self
                    .projects
                    .iter()
                    .any(|p| p.id == home.project && !p.folder)
        })
    }

    /// Forks a chat session (optionally truncated at `turn_item_id`) either in the current directory
    /// or into a brand-new Git worktree carrying uncommitted changes.
    pub(in crate::desk) fn fork_chat_session(
        &mut self,
        chat_id: &str,
        turn_item_id: Option<&str>,
        in_new_worktree: bool,
    ) {
        if in_new_worktree {
            let progress = self
                .say(
                    "正在分叉会话并创建隔离 Worktree…",
                    "Forking session into new worktree…",
                )
                .to_owned();
            self.tell(progress, None);
        }
        let mut params = json!({
            "id": chat_id,
            "focus": false,
            "surfaceTab": true,
        });
        if let Some(tid) = turn_item_id.filter(|s| !s.is_empty()) {
            params["turnItemId"] = json!(tid);
        }
        if in_new_worktree {
            params["newWorktree"] = json!("fork");
            params["carryChanges"] = json!(true);
        }
        let src_id = chat_id.to_owned();
        self.client
            .call("agentSession.fork", params, move |desk, done| match done {
                Ok(res) => {
                    let Some(new_id) = res["id"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                    else {
                        return;
                    };
                    let agent = res["agent"].as_str().unwrap_or("codex").to_owned();
                    let ws = res["worktree"]
                        .as_str()
                        .unwrap_or(crate::backend::chat::GLOBAL_WORKSPACE)
                        .to_owned();
                    if let Some(wt) = res.get("newWorktree").filter(|v| v.is_object()) {
                        if let Some(space) = crate::desk::model::Space::read(wt) {
                            let proj = space.project.clone();
                            let known = desk.spaces.entry(proj.clone()).or_default();
                            if !known.iter().any(|it| it.id == space.id) {
                                known.push(space);
                            }
                            desk.load_spaces(&proj);
                        }
                    }
                    if ws == crate::backend::chat::GLOBAL_WORKSPACE {
                        let ts = now();
                        let src_title = desk
                            .global_chats
                            .get(&src_id)
                            .map(|g| g.display_title(desk.chinese))
                            .or_else(|| desk.chat_names.get(&src_id).cloned())
                            .unwrap_or_else(|| desk.say("会话", "Chat").to_owned());
                        let fork_title = if desk.chinese {
                            format!("{src_title} (分叉)")
                        } else {
                            format!("{src_title} (Fork)")
                        };
                        let ctx_ws = res["contextWorkspace"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned);
                        let ctx_folder = desk
                            .global_chats
                            .get(&src_id)
                            .and_then(|g| g.context_folder.clone());
                        desk.global_chats
                            .entry(new_id.clone())
                            .or_insert_with(|| GlobalChat {
                                id: new_id.clone(),
                                agent: agent.clone(),
                                model: None,
                                title: fork_title,
                                status: None,
                                has_messages: true,
                                created: ts,
                                updated: ts,
                                context_workspace: ctx_ws,
                                context_folder: ctx_folder,
                            });
                    } else {
                        desk.chat_of
                            .insert(new_id.clone(), (ws.clone(), new_id.clone(), agent));
                    }
                    desk.jump_to_chat(&new_id);
                    let carried = res["carriedChanges"].as_u64().unwrap_or(0);
                    let msg = if in_new_worktree {
                        if carried > 0 {
                            if desk.chinese {
                                format!("已在新 Worktree 中分叉会话（带入 {carried} 处未提交改动）")
                            } else {
                                format!(
                                    "Forked session in new worktree ({carried} uncommitted changes carried)"
                                )
                            }
                        } else {
                            desk.say("已在新 Worktree 中分叉会话", "Forked session in new worktree")
                                .to_owned()
                        }
                    } else {
                        desk.say("已分叉会话", "Forked session").to_owned()
                    };
                    desk.tell(msg, None);
                }
                Err(error) => desk.complain(error),
            });
    }

    pub(super) fn rename_chat(&mut self, chat: &str, name: &str) {
        let request = json!({ "sessionId": chat, "name": name });
        self.client
            .call("agentSession.rename", request, |desk, done| {
                if let Err(error) = done {
                    desk.complain(error);
                }
            });
    }

    /// The conversation something was clicked in. What was clicked stays under the pointer.
    fn clicked_in(&mut self, chat: &str) -> Option<Rc<RefCell<Book>>> {
        if let Some(key) = chat.strip_prefix(READER) {
            let reader = self.readers.get_mut(key)?;
            reader.holds = 2;
            return Some(Rc::clone(&reader.book));
        }
        let chat = self.chats.get_mut(chat)?;
        chat.holds = 2;
        Some(Rc::clone(&chat.book))
    }

    pub(super) fn unfold(&mut self, chat: &str, what: &str) {
        if let Some(book) = self.clicked_in(chat) {
            let open = &mut book.borrow_mut().open;
            if !open.remove(what) {
                open.insert(what.to_owned());
            }
        }
    }

    pub(super) fn toggle_code_wrap(&mut self, chat: &str, what: &str) {
        if let Some(book) = self.clicked_in(chat) {
            let wrapped = &mut book.borrow_mut().wrapped;
            if !wrapped.remove(what) {
                wrapped.insert(what.to_owned());
            }
        }
    }

    pub(super) fn reply_to_message(&mut self, chat: &str, target: reply::ReplyTarget) {
        if let Some(c) = self.chats.get_mut(chat) {
            c.reply_to = Some(target);
            c.writing.focused = true;
        }
        self.tree.focus("composer");
    }

    pub(super) fn cancel_reply(&mut self, chat: &str) {
        if let Some(c) = self.chats.get_mut(chat) {
            c.reply_to = None;
        }
    }

    pub(super) fn open_rewind_preview(
        &mut self,
        chat_id: &str,
        turn_item_id: &str,
        mode: &'static str,
    ) {
        self.uncover();
        self.rewind_preview = Some(RewindPreviewModal {
            chat_id: chat_id.to_owned(),
            turn_item_id: turn_item_id.to_owned(),
            mode,
            loading: true,
            preview: None,
            error: None,
        });
        let req = json!({
            "sessionId": chat_id,
            "turnItemId": turn_item_id,
            "mode": mode,
        });
        let (own_c, own_t) = (chat_id.to_owned(), turn_item_id.to_owned());
        self.client
            .call("agentSession.previewRewind", req, move |desk, done| {
                let Some(modal) = desk.rewind_preview.as_mut() else {
                    return;
                };
                if modal.chat_id != own_c || modal.turn_item_id != own_t || modal.mode != mode {
                    return;
                }
                modal.loading = false;
                match done {
                    Ok(res) => modal.preview = Some(res),
                    Err(err) => modal.error = Some(err),
                }
            });
    }

    pub(in crate::desk) fn rewind_preview_layer(&self) -> Option<Element> {
        let modal = self.rewind_preview.as_ref()?;
        let theme = &self.theme;
        let is_both = modal.mode == "both";
        let title = if is_both {
            self.say(
                "预检：回退对话与工作区文件",
                "Precheck: Rewind Chat & Workspace Files",
            )
        } else {
            self.say(
                "预检：仅撤销此轮文件改动",
                "Precheck: Undo This Turn's File Changes",
            )
        };
        let close_btn = symbol(
            theme,
            "xmark",
            self.say("关闭", "Close"),
            on(|desk| desk.rewind_preview = None),
        );
        let header = row([
            icon("arrow.uturn.backward", 14.0, theme.primary),
            words(title, 14.0, theme.foreground).semibold().grow(),
            close_btn,
        ])
        .gap(8.0)
        .pad(12.0, 14.0, 10.0, 14.0);

        let mut body_col: Vec<Element> = Vec::new();
        let mut can_apply = false;

        if modal.loading {
            body_col.push(
                row([
                    spinner(13.0),
                    words(
                        self.say("正在对比工作区文件安全状态…", "Checking workspace files…"),
                        12.5,
                        theme.muted_foreground,
                    ),
                ])
                .gap(8.0)
                .pad(16.0, 4.0, 16.0, 4.0),
            );
        } else if let Some(err) = &modal.error {
            body_col.push(
                words(err, 12.5, theme.destructive)
                    .lines(4)
                    .pad(8.0, 4.0, 8.0, 4.0),
            );
        } else if let Some(preview) = &modal.preview {
            can_apply = preview["canApply"] == true;
            let safe = preview["safeFiles"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let conflicts = preview["conflictFiles"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let turns_cut = preview["turnsToCut"].as_u64().unwrap_or(1);
            let later_cnt = preview["laterModifiedCount"].as_u64().unwrap_or(0);

            let summary = if is_both {
                if self.chinese {
                    format!(
                        "将回退 {turns_cut} 轮对话，并恢复 {} 个工作区文件{}",
                        safe.len(),
                        if later_cnt > 0 {
                            format!("（含 {later_cnt} 个在此轮后继续改过的文件）")
                        } else {
                            String::new()
                        }
                    )
                } else {
                    format!(
                        "Will rewind {turns_cut} turn(s) and restore {} file(s){}",
                        safe.len(),
                        if later_cnt > 0 {
                            format!(" ({later_cnt} also modified after this turn)")
                        } else {
                            String::new()
                        }
                    )
                }
            } else if self.chinese {
                format!(
                    "将逆向撤销此轮涉及的 {} 个文件改动（保留全部对话记录）",
                    safe.len() + conflicts.len()
                )
            } else {
                format!(
                    "Will reverse {} file change(s) from this turn (keeping chat history)",
                    safe.len() + conflicts.len()
                )
            };
            body_col.push(words(summary, 12.5, theme.muted_foreground).lines(2));

            let action_badge = |act: &str| -> (&str, gugugaga_kit::theme::Rgba) {
                match act {
                    "delete" => (self.say("删除新增", "Delete"), theme.destructive),
                    "recreate" => (self.say("找回已删", "Recreate"), theme.success),
                    _ => (self.say("恢复内容", "Restore"), theme.info),
                }
            };

            let render_file_row = |f: &Value, is_conflict: bool| -> Element {
                let rel = f["relativePath"].as_str().unwrap_or_default();
                let abs = f["path"].as_str().unwrap_or_default().to_owned();
                let act = f["action"].as_str().unwrap_or("restore");
                let add = f["added"].as_u64().unwrap_or(0);
                let rem = f["removed"].as_u64().unwrap_or(0);
                let later = f["modifiedAfterTurn"] == true;
                let (act_lbl, act_col) = action_badge(act);

                let mut line_parts: Vec<Element> = vec![
                    row([words(act_lbl, 10.5, act_col).medium()])
                        .pad(1.0, 6.0, 1.0, 6.0)
                        .radius(4.0)
                        .background(act_col.alpha(0.14)),
                    words(rel, 12.0, theme.foreground).mono().shrink(),
                ];
                if later && !is_conflict {
                    line_parts.push(
                        row([words(
                            self.say("此轮后有改动", "Edited later"),
                            10.0,
                            theme.warning,
                        )])
                        .pad(1.0, 5.0, 1.0, 5.0)
                        .radius(4.0)
                        .background(theme.warning.alpha(0.14)),
                    );
                }
                if is_conflict {
                    line_parts.push(words(
                        self.say("外部或后续改动冲突", "Modified externally"),
                        11.0,
                        theme.destructive,
                    ));
                }
                line_parts.push(space());
                if add > 0 || rem > 0 {
                    line_parts.push(words(format!("+{add}"), 11.0, theme.success).mono());
                    line_parts.push(words(format!("−{rem}"), 11.0, theme.destructive).mono());
                }
                row(line_parts)
                    .name(format!("rewind file {rel}"))
                    .hint(self.say("点击在编辑器中查看文件", "Click to open file in editor"))
                    .gap(6.0)
                    .height(28.0)
                    .pad_x(8.0)
                    .radius(6.0)
                    .hover(theme.accent.alpha(0.5))
                    .on_click(on(move |desk| {
                        if !abs.is_empty() {
                            desk.rewind_preview = None;
                            desk.open_document(&abs, Opening::default());
                        }
                    }))
            };

            if !conflicts.is_empty() {
                body_col.push(
                    row([
                        icon("exclamationmark.triangle.fill", 12.5, theme.destructive),
                        words(
                            self.say(
                                "以下文件在此轮之后已被修改，为防丢代码已阻止自动覆盖（点击可打开检查）：",
                                "These files were modified after this turn; automatic overwrite is blocked (click to inspect):",
                            ),
                            12.0,
                            theme.destructive,
                        )
                        .medium()
                        .lines(2)
                        .grow(),
                    ])
                    .gap(6.0)
                    .pad(8.0, 10.0, 8.0, 10.0)
                    .radius(7.0)
                    .background(theme.destructive.alpha(0.12)),
                );
                let c_rows: Vec<Element> =
                    conflicts.iter().map(|f| render_file_row(f, true)).collect();
                body_col.push(
                    column(c_rows)
                        .gap(2.0)
                        .padding(4.0)
                        .radius(7.0)
                        .border(theme.destructive.alpha(0.35)),
                );
            }

            if !safe.is_empty() {
                body_col.push(
                    words(
                        if self.chinese {
                            format!("可安全处理的文件（{}）", safe.len())
                        } else {
                            format!("Safe files ({})", safe.len())
                        },
                        11.5,
                        theme.muted_foreground,
                    )
                    .semibold()
                    .pad(4.0, 2.0, 0.0, 2.0),
                );
                let s_rows: Vec<Element> = safe.iter().map(|f| render_file_row(f, false)).collect();
                body_col.push(
                    column(s_rows)
                        .gap(2.0)
                        .padding(4.0)
                        .radius(7.0)
                        .border(theme.border),
                );
            } else if conflicts.is_empty() {
                body_col.push(
                    words(
                        self.say(
                            "工作区文件已处于目标状态，无需修改磁盘文件。",
                            "Workspace files already match the target state.",
                        ),
                        12.0,
                        theme.muted_foreground,
                    )
                    .pad(6.0, 2.0, 6.0, 2.0),
                );
            }
        }

        let max_h = (self.size.height * 0.72).clamp(240.0, 560.0);
        let body = scroll([column(body_col).gap(8.0).pad(12.0, 14.0, 12.0, 14.0)]).up_to(max_h);

        let mut foot: Vec<Element> = vec![
            space(),
            button(
                theme,
                self.say("取消", "Cancel"),
                Kind::Quiet,
                on(|desk| desk.rewind_preview = None),
            ),
        ];
        if !modal.loading && !can_apply && is_both {
            let (c_conv, t_conv) = (modal.chat_id.clone(), modal.turn_item_id.clone());
            foot.push(button(
                theme,
                self.say("仅回退对话（保留文件）", "Rewind Chat Only"),
                Kind::Secondary,
                on(move |desk| {
                    desk.rewind_preview = None;
                    desk.rewind_chat_turn(&c_conv, &t_conv, "conversation");
                }),
            ));
        }
        let confirm_label = if is_both {
            self.say("确认回退对话与文件", "Rewind Chat & Files")
        } else {
            self.say("确认撤销文件改动", "Undo File Changes")
        };
        if can_apply {
            let (c_go, t_go, m_go) = (
                modal.chat_id.clone(),
                modal.turn_item_id.clone(),
                modal.mode,
            );
            foot.push(button(
                theme,
                confirm_label,
                if is_both {
                    Kind::Destructive
                } else {
                    Kind::Primary
                },
                on(move |desk| {
                    desk.rewind_preview = None;
                    desk.rewind_chat_turn(&c_go, &t_go, m_go);
                }),
            ));
        } else {
            foot.push(button(theme, confirm_label, Kind::Secondary, on(|_| {})).opacity(0.45));
        }

        let footer = row(foot).gap(8.0).pad(10.0, 14.0, 12.0, 14.0);
        let panel = column([header, line(theme.border), body, line(theme.border), footer])
            .width((self.size.width - 80.0).clamp(440.0, 620.0));
        Some(floating(theme, "rewind preview", panel))
    }

    pub(in crate::desk) fn open_goal_modal(&mut self, chat_id: &str, preset_cmd: Option<&str>) {
        let existing = self.chats.get(chat_id).and_then(|c| c.goal.clone());
        let objective = existing
            .as_ref()
            .and_then(|g| g["objective"].as_str())
            .unwrap_or_default()
            .to_owned();
        let verify_command = preset_cmd
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                existing
                    .as_ref()
                    .and_then(|g| g["verifyCommand"].as_str())
                    .map(ToOwned::to_owned)
            })
            .unwrap_or_default();
        let max_rounds = existing
            .as_ref()
            .and_then(|g| g["maxRounds"].as_u64())
            .unwrap_or(5) as u32;
        self.uncover();
        self.goal_modal = Some(GoalModal {
            chat_id: chat_id.to_owned(),
            objective,
            verify_command,
            max_rounds,
            error: None,
        });
    }

    pub(in crate::desk) fn enable_chat_goal(
        &mut self,
        chat_id: &str,
        objective: &str,
        verify_command: &str,
        max_rounds: u32,
    ) {
        let cmd = verify_command.trim();
        if cmd.is_empty() {
            let err = self
                .say(
                    "请输入验收命令（例如 cargo test 或 node gugugaga/gugugaga.mjs check）",
                    "Enter a verification command (e.g. cargo test).",
                )
                .to_owned();
            if let Some(m) = self.goal_modal.as_mut() {
                m.error = Some(err);
            }
            return;
        }
        let req = json!({
            "sessionId": chat_id,
            "objective": objective.trim(),
            "verifyCommand": cmd,
            "maxRounds": max_rounds,
        });
        let own = chat_id.to_owned();
        self.goal_modal = None;
        self.client
            .call("agentSession.setGoal", req, move |desk, done| match done {
                Ok(v) => {
                    let g = if v["goal"].is_object() {
                        &v["goal"]
                    } else {
                        &v["value"]["goal"]
                    };
                    if let Some(c) = desk.chats.get_mut(&own) {
                        c.goal = g.is_object().then(|| g.clone());
                    }
                    let msg = desk
                        .say(
                            "已开启目标自动验收续跑（本轮回复结束后将自动验收）",
                            "Goal auto-verification enabled (runs after each turn)",
                        )
                        .to_owned();
                    desk.tell(msg, None);
                }
                Err(err) => desk.complain(err),
            });
    }

    pub(in crate::desk) fn stop_chat_goal(&mut self, chat_id: &str) {
        let own = chat_id.to_owned();
        self.client.call(
            "agentSession.stopGoal",
            json!({ "sessionId": chat_id }),
            move |desk, done| match done {
                Ok(v) => {
                    let g = if v["goal"].is_object() {
                        &v["goal"]
                    } else {
                        &v["value"]["goal"]
                    };
                    if let Some(c) = desk.chats.get_mut(&own) {
                        c.goal = g.is_object().then(|| g.clone());
                    }
                }
                Err(err) => desk.complain(err),
            },
        );
    }

    pub(in crate::desk) fn clear_chat_goal(&mut self, chat_id: &str) {
        let own = chat_id.to_owned();
        self.client.call(
            "agentSession.setGoal",
            json!({ "sessionId": chat_id, "clear": true }),
            move |desk, done| match done {
                Ok(_) => {
                    if let Some(c) = desk.chats.get_mut(&own) {
                        c.goal = None;
                    }
                }
                Err(err) => desk.complain(err),
            },
        );
    }

    pub(in crate::desk) fn goal_modal_layer(&self) -> Option<Element> {
        let modal = self.goal_modal.as_ref()?;
        let theme = &self.theme;
        let head = row([
            icon("target", 15.0, theme.primary),
            words(
                self.say("目标自动验收续跑 (/goal)", "Goal Auto-Verify (/goal)"),
                14.5,
                theme.foreground,
            )
            .semibold()
            .grow(),
            symbol(
                theme,
                "xmark",
                self.say("关闭", "Close"),
                on(|desk| desk.goal_modal = None),
            ),
        ])
        .gap(8.0);

        let desc = words(
            self.say(
                "每轮回复结束后在后台自动执行验收命令；未通过则附带错误尾部续跑下一轮，连续两轮无进展自动熔断。",
                "Runs the verify command after each turn; auto-continues on failure and circuit-breaks after 2 identical rounds.",
            ),
            12.0,
            theme.muted_foreground,
        )
        .lines(2);

        let mut cmd_field = typed(
            theme,
            &modal.verify_command,
            self.say(
                "例如：cargo test 或 node gugugaga/gugugaga.mjs check",
                "e.g. cargo test or npm test",
            ),
        );
        cmd_field.focused = true;
        cmd_field.changed = Some(hears(|desk: &mut Self, text| {
            if let Some(m) = desk.goal_modal.as_mut() {
                m.verify_command = text;
                m.error = None;
            }
        }));
        cmd_field.key = Some(Rc::new(|key| match key {
            Key::Escape => {
                crate::desk::enter(|desk| desk.goal_modal = None);
                true
            }
            Key::Enter { .. } => {
                crate::desk::enter(|desk| {
                    if let Some(m) = desk.goal_modal.as_ref() {
                        let (cid, obj, cmd, max) = (
                            m.chat_id.clone(),
                            m.objective.clone(),
                            m.verify_command.clone(),
                            m.max_rounds,
                        );
                        desk.enable_chat_goal(&cid, &obj, &cmd, max);
                    }
                });
                true
            }
            _ => false,
        }));

        let presets = [
            "cargo test",
            "pnpm test",
            "node gugugaga/gugugaga.mjs check",
        ]
        .into_iter()
        .map(|preset| {
            let p = preset.to_owned();
            row([words(preset, 11.0, theme.muted_foreground).mono()])
                .name(format!("goal preset {preset}"))
                .height(22.0)
                .pad_x(8.0)
                .radius(5.0)
                .border(theme.border)
                .hover(theme.accent)
                .on_click(on(move |desk| {
                    if let Some(m) = desk.goal_modal.as_mut() {
                        m.verify_command = p.clone();
                        m.error = None;
                    }
                }))
        });

        let mut obj_field = typed(
            theme,
            &modal.objective,
            self.say(
                "可选目标说明（附在每轮续跑提示中）",
                "Optional objective note",
            ),
        );
        obj_field.changed = Some(hears(|desk: &mut Self, text| {
            if let Some(m) = desk.goal_modal.as_mut() {
                m.objective = text;
            }
        }));

        let round_pills = [3_u32, 5, 8, 12].into_iter().map(|n| {
            let active = modal.max_rounds == n;
            row([words(
                if self.chinese {
                    format!("{n} 轮")
                } else {
                    format!("{n} rounds")
                },
                11.5,
                if active {
                    theme.primary
                } else {
                    theme.muted_foreground
                },
            )
            .medium()])
            .name(format!("goal rounds {n}"))
            .height(24.0)
            .pad_x(10.0)
            .radius(6.0)
            .background_if(active, theme.primary.alpha(0.14))
            .border(if active {
                theme.primary.alpha(0.5)
            } else {
                theme.border
            })
            .hover(theme.accent)
            .on_click(on(move |desk| {
                if let Some(m) = desk.goal_modal.as_mut() {
                    m.max_rounds = n;
                }
            }))
        });

        let mut parts = vec![
            head,
            desc,
            words(
                self.say(
                    "验收命令（退出码 0 视为通过）",
                    "Verification command (exit 0 = pass)",
                ),
                12.0,
                theme.foreground,
            )
            .medium(),
            boxed(
                theme,
                field(cmd_field).name("goal verify command").height(28.0),
            ),
            row(presets).gap(6.0).wrap(),
            words(
                self.say("目标说明（可选）", "Objective (optional)"),
                12.0,
                theme.foreground,
            )
            .medium(),
            boxed(theme, field(obj_field).name("goal objective").height(28.0)),
            row([
                words(
                    self.say("最大续跑轮数", "Max rounds"),
                    12.0,
                    theme.foreground,
                )
                .medium(),
                space(),
                row(round_pills).gap(6.0),
            ])
            .gap(8.0),
        ];

        if let Some(err) = &modal.error {
            parts.push(words(err, 12.0, theme.destructive).lines(2));
        }

        let (cid, obj, cmd, max) = (
            modal.chat_id.clone(),
            modal.objective.clone(),
            modal.verify_command.clone(),
            modal.max_rounds,
        );
        parts.push(
            row([
                space(),
                button(
                    theme,
                    self.say("取消", "Cancel"),
                    Kind::Quiet,
                    on(|desk| desk.goal_modal = None),
                ),
                button(
                    theme,
                    self.say("开启目标续跑", "Enable Goal Loop"),
                    Kind::Primary,
                    on(move |desk| desk.enable_chat_goal(&cid, &obj, &cmd, max)),
                )
                .name("goal enable confirm"),
            ])
            .gap(8.0)
            .pad(4.0, 0.0, 0.0, 0.0),
        );

        let panel = column(parts)
            .name("goal modal")
            .gap(9.0)
            .width(480.0)
            .padding(18.0);
        Some(floating(theme, "goal modal", panel))
    }

    /// Compact banner right above the composer showing `/goal` round progress & controls.
    fn goal_card(&self, chat: &Chat) -> Option<Element> {
        let g = chat.goal.as_ref()?;
        let status = g["status"].as_str().unwrap_or("paused");
        let cmd = g["verifyCommand"].as_str().unwrap_or_default();
        if cmd.is_empty() {
            return None;
        }
        let round = g["round"].as_u64().unwrap_or(1);
        let max_rounds = g["maxRounds"].as_u64().unwrap_or(5);
        let summary = g["lastSummary"].as_str().unwrap_or_default();
        let theme = &self.theme;

        let (lead, status_text, border_color) = match status {
            "verifying" => (
                spinner(12.0),
                if self.chinese {
                    format!("目标验收中 · 第 {round}/{max_rounds} 轮")
                } else {
                    format!("Verifying goal · Round {round}/{max_rounds}")
                },
                theme.primary.alpha(0.5),
            ),
            "active" => (
                icon("target", 12.5, theme.primary),
                if self.chinese {
                    format!("目标自动续跑中 · 第 {round}/{max_rounds} 轮")
                } else {
                    format!("Goal loop active · Round {round}/{max_rounds}")
                },
                theme.primary.alpha(0.4),
            ),
            "passed" => (
                icon("checkmark.circle.fill", 12.5, theme.success),
                if self.chinese {
                    format!("目标验收通过 · 第 {round}/{max_rounds} 轮")
                } else {
                    format!("Goal verified · Round {round}/{max_rounds}")
                },
                theme.success.alpha(0.45),
            ),
            "circuit_broken" => (
                icon(
                    "bolt.trianglebadge.exclamationmark.fill",
                    12.5,
                    theme.warning,
                ),
                self.say(
                    "目标已熔断（连续两轮无进展）",
                    "Goal circuit-broken (no progress)",
                )
                .to_owned(),
                theme.warning.alpha(0.55),
            ),
            "max_rounds" => (
                icon("exclamationmark.circle.fill", 12.5, theme.warning),
                if self.chinese {
                    format!("已达目标轮数上限（{round}/{max_rounds}）")
                } else {
                    format!("Goal reached max rounds ({round}/{max_rounds})")
                },
                theme.warning.alpha(0.5),
            ),
            "error" => (
                icon("exclamationmark.triangle.fill", 12.5, theme.destructive),
                self.say("目标验收执行出错", "Goal verification error")
                    .to_owned(),
                theme.destructive.alpha(0.45),
            ),
            _ => (
                icon("pause.circle", 12.5, theme.muted_foreground),
                if self.chinese {
                    format!("目标已暂停 · 第 {round}/{max_rounds} 轮")
                } else {
                    format!("Goal paused · Round {round}/{max_rounds}")
                },
                theme.border,
            ),
        };

        let cid_edit = chat.id.clone();
        let cid_act = chat.id.clone();
        let cid_close = chat.id.clone();
        let running = matches!(status, "active" | "verifying");
        let mut head = vec![
            lead,
            words(status_text, 12.0, theme.foreground).semibold(),
            row([words(cmd, 11.0, theme.muted_foreground).mono().shrink()])
                .height(20.0)
                .pad_x(6.0)
                .radius(5.0)
                .background(theme.muted.alpha(0.6)),
            space(),
            button(
                theme,
                self.say("配置", "Edit"),
                Kind::Quiet,
                on(move |desk| desk.open_goal_modal(&cid_edit, None)),
            )
            .height(22.0),
        ];
        if matches!(status, "circuit_broken" | "max_rounds" | "error") {
            let obj_up = g["objective"].as_str().unwrap_or_default().to_owned();
            let cmd_up = cmd.to_owned();
            let title_up = self
                .chat_names
                .get(&chat.id)
                .cloned()
                .unwrap_or_else(|| self.say("升级目标空间", "Escalated Goal Room").to_owned());
            head.push(
                button(
                    theme,
                    self.say("升级为编排目标空间", "Escalate to Goal Room"),
                    Kind::Primary,
                    on(move |desk| {
                        desk.escalate_chat_goal_to_room(&title_up, &obj_up, &cmd_up);
                    }),
                )
                .name("escalate goal to room")
                .height(22.0),
            );
        }
        if running {
            head.push(
                button(
                    theme,
                    self.say("停止", "Stop"),
                    Kind::Secondary,
                    on(move |desk| desk.stop_chat_goal(&cid_act)),
                )
                .name("goal stop")
                .height(22.0),
            );
        } else {
            head.push(symbol(
                theme,
                "xmark",
                self.say("关闭目标条", "Dismiss goal"),
                on(move |desk| desk.clear_chat_goal(&cid_close)),
            ));
        }
        let mut rows = vec![row(head).gap(6.0)];
        if !summary.is_empty() {
            rows.push(words(summary, 11.5, theme.muted_foreground).lines(2));
        }
        Some(
            column(rows)
                .name("goal banner")
                .gap(4.0)
                .pad(8.0, 12.0, 8.0, 12.0)
                .radius(10.0)
                .border(border_color)
                .background(theme.card),
        )
    }

    pub(super) fn rewind_chat_turn(
        &mut self,
        chat_id: &str,
        turn_item_id: &str,
        mode: &'static str,
    ) {
        let req = json!({
            "sessionId": chat_id,
            "turnItemId": turn_item_id,
            "mode": mode,
        });
        let own = chat_id.to_owned();
        self.client
            .call("agentSession.rewind", req, move |desk, done| match done {
                Ok(res) => {
                    let restored = res["value"]["restoredPrompt"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned);
                    if let Some(prompt) = restored {
                        if let Some(chat) = desk.chats.get_mut(&own) {
                            if chat.writing.is_blank() {
                                chat.writing.replace_text(prompt);
                            }
                        }
                    }
                    let msg = match mode {
                        "both" => desk.say(
                            "已回退对话并恢复工作区文件",
                            "Rewound chat and restored workspace files",
                        ),
                        "files-only" => {
                            if res["value"]["filesRestored"] == true {
                                desk.say("已撤销该轮文件改动", "Undid this turn's file changes")
                            } else {
                                desk.say("该轮没有可撤销的文件改动", "No file changes to undo")
                            }
                        }
                        _ => desk.say("已回退对话", "Rewound chat"),
                    }
                    .to_owned();
                    desk.tell(msg, None);
                }
                Err(error) => desk.complain(error),
            });
    }

    pub(super) fn scroll_message_to_top(&mut self, chat: &str, item_id: &str) {
        if let Some(c) = self.chats.get_mut(chat) {
            c.landing = Landing::Top;
        }
        self.go_to_message(chat, item_id);
    }

    /// Formats a bounded excerpt of the chat transcript (<= 36,000 chars) for Copy Context / handoff.
    pub(super) fn build_chat_context_text(&self, chat_id: &str) -> Option<String> {
        let chat = self.chats.get(chat_id)?;
        let book = chat.book.borrow();
        let items = &book.journal.items;
        if items.is_empty() {
            return None;
        }
        const MAX_TOTAL: usize = 36_000;
        const MAX_MSG: usize = 8_000;
        const MAX_TOOLS: usize = 8_000;
        let clip_mid = |text: &str, limit: usize| -> String {
            let chars: Vec<char> = text.chars().collect();
            if chars.len() <= limit {
                return text.to_owned();
            }
            let half = limit / 2;
            let head: String = chars[..half].iter().collect();
            let tail: String = chars[chars.len() - half..].iter().collect();
            format!("{head}\n[GuguGaga: middle omitted]\n{tail}")
        };
        let mut entries: Vec<(usize, String, bool)> = Vec::new();
        for (idx, item) in items.iter().enumerate() {
            if item.helper.is_some() {
                continue;
            }
            match &item.body {
                journal::Body::Said {
                    role: journal::Role::User,
                    text,
                    images,
                    ..
                } => {
                    let mut s = format!("[user] {}", clip_mid(text.trim(), MAX_MSG));
                    for img in images {
                        s.push_str(&format!("\n[image] {img}"));
                    }
                    entries.push((idx, s, false));
                }
                journal::Body::Said {
                    role: journal::Role::Agent,
                    text,
                    ..
                } if !text.trim().is_empty() => {
                    entries.push((
                        idx,
                        format!("[assistant] {}", clip_mid(text.trim(), MAX_MSG)),
                        false,
                    ));
                }
                journal::Body::Tool(tool) => {
                    let state = match tool.state {
                        journal::State::Running => "running",
                        journal::State::Done => "done",
                        journal::State::Failed => "failed",
                    };
                    let input = clip_mid(&tool.input.to_string(), 1_000);
                    let mut s =
                        format!("[tool {} {}] call={} {}", tool.name, state, item.id, input);
                    if !tool.output.trim().is_empty() {
                        s.push_str(&format!(
                            "\n[tool result] call={} {}",
                            item.id,
                            clip_mid(tool.output.trim(), 2_000)
                        ));
                    }
                    entries.push((idx, s, true));
                }
                _ => {}
            }
        }
        if entries.is_empty() {
            return None;
        }
        let mut tool_budget = MAX_TOOLS;
        let mut chosen: Vec<(usize, String)> = Vec::new();
        let mut total = 0usize;
        let mut omitted = false;
        // Include newest entries first while respecting tool and total budgets, plus always first user message.
        let first_user = entries.iter().position(|e| e.1.starts_with("[user]"));
        let mut picked = std::collections::HashSet::new();
        if let Some(fu) = first_user {
            let (idx, ref txt, _) = entries[fu];
            if total + txt.len() <= MAX_TOTAL {
                total += txt.len() + 2;
                chosen.push((idx, txt.clone()));
                picked.insert(fu);
            }
        }
        for (pos, (idx, txt, is_tool)) in entries.iter().enumerate().rev() {
            if picked.contains(&pos) {
                continue;
            }
            if *is_tool {
                if txt.len() > tool_budget || total + txt.len() > MAX_TOTAL {
                    omitted = true;
                    continue;
                }
                tool_budget -= txt.len();
            } else if total + txt.len() > MAX_TOTAL {
                omitted = true;
                continue;
            }
            total += txt.len() + 2;
            chosen.push((*idx, txt.clone()));
            picked.insert(pos);
        }
        chosen.sort_by_key(|it| it.0);
        let mut out = String::new();
        if omitted {
            out.push_str(
                "[GuguGaga: some saved chat messages or tool details omitted from this excerpt]\n\n",
            );
        }
        out.push_str(
            &chosen
                .into_iter()
                .map(|it| it.1)
                .collect::<Vec<_>>()
                .join("\n\n"),
        );
        Some(out)
    }

    pub(super) fn copy_chat_context(&mut self, chat_id: &str) {
        match self.build_chat_context_text(chat_id) {
            Some(text) => {
                gugugaga_kit::clipboard::write(&text);
                let msg = self.say("已复制上下文", "Context copied").to_owned();
                self.tell(msg, None);
            }
            None => {
                let msg = self
                    .say("没有可用的聊天上下文", "No chat context is available.")
                    .to_owned();
                self.tell(msg, None);
            }
        }
    }

    pub(super) fn copy_chat_provider_session_id(&mut self, chat_id: &str) {
        let sid = self
            .agents
            .get(&chat_pane(chat_id))
            .and_then(|it| it.session.clone());
        match sid {
            Some(id) if !id.is_empty() => {
                gugugaga_kit::clipboard::write(&id);
                let msg = self.say("已复制会话 ID", "Session ID copied").to_owned();
                self.tell(msg, None);
            }
            _ => {
                let msg = self
                    .say("没有可复制的会话 ID", "No session ID to copy")
                    .to_owned();
                self.tell(msg, None);
            }
        }
    }

    /// Current project's GitHub issue source (unavailable when GitHub integration is trimmed).
    pub(super) fn current_gh_source(&self) -> Option<(String, String, String)> {
        None
    }

    pub(super) fn show_whole(&mut self, chat: &str, what: &str) {
        if let Some(book) = self.clicked_in(chat) {
            book.borrow_mut().whole.insert(what.to_owned());
        }
    }

    pub(super) fn open_with_its_program(&mut self, path: &str) {
        self.client.tell("shell:openPath", json!(path));
    }

    /// The folder of the workspace a chat is shown in, or the one where a conversation was held.
    fn chat_folder(&self, chat: &str) -> String {
        let reader = chat.strip_prefix(READER);
        if let Some(reader) = reader.and_then(|it| self.readers.get(it)) {
            return reader.source.folder.clone();
        }
        self.chat_home(chat).map(|it| it.folder).unwrap_or_default()
    }

    /// The lightbox walks the same loaded pictures as the conversation, in reading order.
    fn chat_pictures(&self, chat: &str) -> Vec<String> {
        let (book, host) = if let Some(key) = chat.strip_prefix(READER) {
            (
                self.readers.get(key).map(|it| Rc::clone(&it.book)),
                self.here().and_then(|h| h.host),
            )
        } else {
            (
                self.chats.get(chat).map(|it| Rc::clone(&it.book)),
                self.chat_home(chat).and_then(|h| h.host),
            )
        };
        let Some(book) = book else {
            return Vec::new();
        };
        let root = self.chat_folder(chat);
        let mut all = Vec::new();
        let mut seen = HashSet::new();
        let mut push = |raw: &str, attachment: bool| {
            let host = host.clone().filter(|_| !attachment);
            if let Some(file) = pictures::address(&root, raw, host.is_some())
                .and_then(|file| self.chat_images.local(file, host))
            {
                if seen.insert(pictures::identity(&file)) {
                    all.push(file);
                }
            }
        };
        let mut book = book.borrow_mut();
        let counts = book.parts();
        let rows = rows::rows(&book.journal.items, &book.open, true, |at| counts[at]);
        for row in rows {
            match row {
                rows::Row::User(at) => {
                    if let journal::Body::Said { images, .. } = &book.journal.items[at].body {
                        for path in images {
                            push(path, true);
                        }
                    }
                }
                rows::Row::Answer { item, part, .. } => {
                    if let Some(block) = book.blocks(item).get(part) {
                        pictures::each_address(block, &mut |address| push(address, false));
                    }
                }
                rows::Row::Pictures {
                    viewed, delivered, ..
                } => {
                    for path in viewed.iter().chain(&delivered) {
                        push(path, false);
                    }
                }
                _ => {}
            }
        }
        all
    }

    pub(super) fn view_chat_picture(&mut self, chat: &str, path: &str) {
        let all = self.chat_pictures(chat);
        let live =
            (!chat.starts_with(READER) && self.chats.contains_key(chat)).then(|| chat.to_owned());
        let key = pictures::identity(path);
        let original = all
            .iter()
            .find(|file| pictures::identity(file) == key)
            .cloned();
        self.view_picture(original.as_deref().unwrap_or(path), all, live);
    }

    /// Goes where a link in an answer leads: to a page, a terminal, or to a file of the workspace.
    pub(super) fn follow_link(&mut self, chat: &str, link: &str) {
        let held = gugugaga_kit::views::held();
        let gesture = if held.command && held.shift {
            super::links::LinkGesture::ShiftCommand
        } else if held.command {
            super::links::LinkGesture::Command
        } else {
            super::links::LinkGesture::Plain
        };
        if let Some(handle) = link.strip_prefix("gugugaga-term://") {
            self.click_resolved_link(
                super::links::ResolvedLink::Terminal(handle.to_owned()),
                gesture,
                super::links::LinkSource::Chat,
                None,
            );
            return;
        }
        if !link.contains("://") || link.starts_with("file://") {
            let path = linked(link);
            if !path.is_empty() {
                let root = self.chat_folder(chat);
                let host = self.chat_home(chat).and_then(|h| h.host);
                let full = pictures::address(&root, link, host.is_some()).unwrap_or(path);
                if pictures::is_image(&full) && gesture == super::links::LinkGesture::Plain {
                    if let Some(local) = self.chat_images.local(full.clone(), host.clone()) {
                        return self.view_chat_picture(chat, &local);
                    }
                }
                let resolved = self.resolve_file_link(full, linked_spot(link), host);
                self.click_resolved_link(resolved, gesture, super::links::LinkSource::Chat, None);
                return;
            }
        }
        if link.contains("://") || link.starts_with("mailto:") {
            self.click_resolved_link(
                super::links::ResolvedLink::Web(link.to_owned()),
                gesture,
                super::links::LinkSource::Chat,
                None,
            );
            return;
        }
        self.follow_link_from(&self.chat_folder(chat), link);
    }

    /// The same for what was written somewhere else. Paths begin at `root` there.
    pub(super) fn follow_link_from(&mut self, root: &str, link: &str) {
        if link.contains("://") && !link.starts_with("file://") || link.starts_with("mailto:") {
            return self.open_url(link);
        }
        let path = linked(link);
        let opening = Opening {
            spot: linked_spot(link),
            ..Opening::default()
        };
        if path.is_empty() {
            return;
        }
        let path = if path.starts_with('/') {
            path
        } else {
            format!("{root}/{path}")
        };
        if self.mode != super::Mode::Workspace {
            // Files open in a workspace. One that is in none goes to its own program.
            let Some(workspace) = self.space_at(&path) else {
                return self.open_with_its_program(&path);
            };
            self.enter_workspace(&workspace);
        }
        self.open_document(&path, opening);
    }

    /// Does something with a message that waits, such as moving it to another place in the queue.
    fn queued(&mut self, chat: &str, message: &str, method: &str, place: Option<usize>) {
        let params = json!({ "sessionId": chat, "messageId": message, "position": place });
        self.client.call(method, params, |desk, done| {
            if let Err(error) = done {
                desk.complain(error);
            }
        });
    }

    pub(super) fn send_first_queued(&mut self, chat: &str) {
        self.cancel_steer_preview();
        let first = self
            .chats
            .get(chat)
            .and_then(|it| it.queue.first().map(|m| m.id.clone()));
        if let Some(id) = first {
            self.queued(chat, &id, "agentSession.queuedMessageSend", None);
        }
    }

    fn clear_queue(&mut self, chat: &str) {
        let ids: Vec<String> = self
            .chats
            .get(chat)
            .map(|it| it.queue.iter().map(|m| m.id.clone()).collect())
            .unwrap_or_default();
        for id in ids {
            self.queued(chat, &id, "agentSession.queuedMessageDelete", None);
        }
    }

    /// Begins editing a queued message in place (preserving its queue position).
    fn edit_queued(&mut self, chat: &str, message_id: &str) {
        if let Some(own) = self.chats.get_mut(chat) {
            if let Some(m) = own.queue.iter().find(|it| it.id == message_id) {
                own.editing_queued = Some((m.id.clone(), m.text.clone(), m.pictures.clone()));
            }
        }
    }

    fn cancel_edit_queued(&mut self, chat: &str) {
        if let Some(own) = self.chats.get_mut(chat) {
            own.editing_queued = None;
        }
        self.tree.focus("composer");
    }

    fn save_edit_queued(&mut self, chat: &str) {
        let Some((msg_id, text, pictures)) =
            self.chats.get(chat).and_then(|c| c.editing_queued.clone())
        else {
            return;
        };
        let trimmed = text.trim();
        if trimmed.is_empty() && pictures.is_empty() {
            return;
        }
        if trimmed.starts_with('/') {
            let msg = self
                .say(
                    "排队的消息中无法保存命令",
                    "Commands can't be saved in a queued message.",
                )
                .to_owned();
            return self.complain(msg);
        }
        if trimmed.len() > 256 * 1024 {
            let msg = self
                .say(
                    "内容太长，无法保存。请缩短内容。",
                    "Too long to save. Shorten it.",
                )
                .to_owned();
            return self.complain(msg);
        }
        let body = message(trimmed, &pictures);
        let params = json!({
            "sessionId": chat,
            "messageId": msg_id,
            "body": body,
        });
        let own = chat.to_owned();
        let fallback_text = trimmed.to_owned();
        let fallback_pics = pictures;
        self.client.call(
            "agentSession.queuedMessageUpdate",
            params,
            move |desk, done| {
                if let Some(c) = desk.chats.get_mut(&own) {
                    c.editing_queued = None;
                }
                match done {
                    Ok(v) if v["status"] == "gone" => {
                        desk.insert_in_chat(&own, &fallback_text);
                        desk.attach(&own, &fallback_pics);
                        let msg = desk
                            .say(
                                "此消息已发送或移除，你编辑的内容已放入聊天输入框",
                                "This message was already sent or removed. Your edit is in the chat box.",
                            )
                            .to_owned();
                        desk.tell(msg, None);
                    }
                    Err(error) => desk.complain(error),
                    Ok(_) => {}
                }
            },
        );
    }

    /// Combines all queued messages into one turn and sends it now, deleting the cards on success.
    fn send_all_queued(&mut self, chat: &str) {
        let items: Vec<(String, String, Vec<String>)> = self
            .chats
            .get(chat)
            .map(|c| {
                c.queue
                    .iter()
                    .map(|m| (m.id.clone(), m.text.clone(), m.pictures.clone()))
                    .collect()
            })
            .unwrap_or_default();
        if items.is_empty() {
            return;
        }
        if items.len() == 1 {
            return self.queued(chat, &items[0].0, "agentSession.queuedMessageSend", None);
        }
        if items
            .iter()
            .any(|(_, t, _)| t.trim_start().starts_with('/'))
        {
            let msg = self
                .say(
                    "排队的斜杠命令必须单独发送。",
                    "Queued slash commands must be sent on their own.",
                )
                .to_owned();
            return self.complain(msg);
        }
        let mut sections = Vec::with_capacity(items.len());
        let mut all_pics = Vec::new();
        let mut ids = Vec::with_capacity(items.len());
        for (idx, (id, text, pics)) in items.into_iter().enumerate() {
            ids.push(id);
            all_pics.extend(pics);
            let n = idx + 1;
            sections.push(format!("Queued {n}\n\n{}", text.trim()));
        }
        let combined = sections.join("\n\n---\n\n");
        if combined.len() > 256 * 1024 {
            let msg = self
                .say(
                    "队列中的消息合在一起超出了单条消息的限制。",
                    "The queued messages exceed the limits for one message.",
                )
                .to_owned();
            return self.complain(msg);
        }
        let working = self.chats.get(chat).is_some_and(|c| c.working);
        let envelope = json!({ "sessionId": chat, "clientOperationId": new_id() });
        let body = message(&combined, &all_pics);
        let mut params = json!({ "sessionId": chat, "envelope": envelope, "body": body });
        if working {
            params["delivery"] = json!("steer");
        }
        let own = chat.to_owned();
        self.client
            .call("agentSession.send", params, move |desk, done| match done {
                Ok(_) => {
                    for id in ids {
                        desk.queued(&own, &id, "agentSession.queuedMessageDelete", None);
                    }
                }
                Err(error) => desk.complain(error),
            });
    }

    // ---- what it looks like ----

    pub(super) fn chat_page(&self, tab: &Tab, size: (f64, f64)) -> Element {
        let Some(chat) = self.chats.get(&tab.entity) else {
            return space();
        };
        self.chat_surface(chat, size)
    }

    /// Shared chat surface used both inside workspace tabs and standalone global chats (`Mode::Chat`).
    pub(super) fn chat_surface(&self, chat: &Chat, (across, high): (f64, f64)) -> Element {
        let theme = &self.theme;
        let look = page::ChatLook::from_settings(&self.settings, theme);
        let width = look.column_width(across);
        let fresh = chat.known && chat.missing.is_none() && chat.is_empty() && !chat.working;
        let centered = fresh
            && high >= 360.0
            && !chat.code_block.open
            && !chat.schedule.open
            && chat.composer_height.is_none()
            && chat.writing.pictures.is_empty()
            && chat.writing.pasted_texts.is_empty()
            && chat.writing.text.lines().count() < 5
            && chat.queue.is_empty()
            && chat.waiting.is_empty();
        let helpers = self.helpers_of(chat);
        let content = match &chat.missing {
            Some(reason) => self.chat_message(
                "bubble.left.and.exclamationmark.bubble.right",
                self.say("这个对话打不开", "This chat cannot be opened"),
                reason,
            ),
            // It is there right away most of the time, and nothing should flicker then.
            None if !chat.known && now() < chat.asked + SOON.as_millis() as u64 => space(),
            None if !chat.known => {
                let wait = self.say("正在读取对话…", "Reading the conversation…");
                column([row([spinner(13.0), words(wait, 13.0, theme.muted_foreground)]).gap(8.0)])
                    .align(Align::Center)
                    .justify(Align::Center)
            }
            None if fresh => self.chat_beginning(chat, width, high, centered),
            None => self.transcript(chat, &helpers, width),
        };
        let own = chat.id.clone();
        let content = content.on_drop(hears(move |desk: &mut Self, files: Vec<String>| {
            desk.attach(&own, &files)
        }));
        let mut dock = Vec::new();
        dock.extend(self.tasks_card(chat));
        dock.extend(self.helpers_line(chat, &helpers));
        dock.extend(self.btw_cards(chat));
        dock.extend(self.context_breakdown_card(chat));
        if !chat.queue.is_empty() {
            dock.push(self.queue_card(chat, high));
        }
        {
            let book = chat.book.borrow();
            if let Some(item) = chat.waiting.iter().find_map(|it| book.journal.get(it)) {
                dock.push(self.ask_card(chat, item, high));
            }
        }
        dock.extend(self.holdup(chat));
        dock.extend(self.goal_card(chat));
        dock.extend(self.worktree_making_card(chat));
        if chat.missing.is_none() {
            dock.push(self.composer(chat, width, high));
        }
        let dock = column(dock).gap(if high < 500.0 { 4.0 } else { 8.0 });
        let dock = row_of(dock, width + if across < 460.0 { 8.0 } else { 16.0 }).pad(
            4.0,
            0.0,
            if high < 480.0 { 6.0 } else { 14.0 },
            0.0,
        );
        // In a fresh chat the starting points and the field form one group. Once
        // messages arrive the field stays pinned below the scrollable conversation.
        let top = (!self.is_global_chat(&chat.id)).then(|| self.chat_corner_controls(chat));
        let mut layers = if centered {
            column(top.into_iter().chain([
                space().share(0.85),
                content,
                dock,
                row([self.chat_starters(chat, width)]).justify(Align::Center),
                space().share(1.15),
            ]))
        } else {
            let max_dock = (high - if top.is_some() { 42.0 } else { 10.0 }).max(70.0);
            let dock = if high < 410.0
                || !chat.waiting.is_empty()
                || chat.code_block.open
                || chat.schedule.open
                || chat.writing.pictures.len() > 3
            {
                scroll([dock]).up_to(max_dock)
            } else {
                dock
            };
            column(top.into_iter().chain([content.grow(), dock]))
        }
        .shares_wheel();
        if let Some(rail) = self.message_rail(chat, (across, high)) {
            layers = layers.with(rail);
        }
        if let Some(bar) = self.find_bar(&chat.id) {
            layers = layers.with(bar);
        }
        if let Some(sheet) = self.helper_sheet(chat, &helpers, (across, high)) {
            layers = layers.with(sheet);
        }
        if let Some(ov) = self.chat_overview_popover(chat, across, high) {
            layers = layers.with(ov);
        }
        layers
            .key(format!("chat {}", chat.id))
            .background(theme.background)
    }

    /// Subtle top-right buttons on a live chat pane: Continue in terminal (if enabled), Hand off, Chat settings.
    fn chat_corner_controls(&self, chat: &Chat) -> Element {
        let theme = &self.theme;
        let mut btns = Vec::new();
        btns.extend(self.session_overview_pills(chat));
        if self.settings["nativeChatContinueInTerminalButton"] == true
            && matches!(chat.agent.as_str(), "claude" | "codex")
        {
            let id = chat.id.clone();
            btns.push(symbol(
                theme,
                "terminal",
                self.say("在终端中继续", "Continue in terminal"),
                on(move |desk| desk.continue_chat_in_terminal(&id)),
            ));
        }
        if !chat.is_empty() {
            let id = chat.id.clone();
            btns.push(symbol(
                theme,
                "arrow.right.arrow.left",
                self.say("交接给智能体", "Hand off to agent"),
                on(move |desk| desk.open_chat_handoff(&id)),
            ));
        }
        let cid_more = chat.id.clone();
        let more_hint = self.say("会话操作与设置", "Session actions & settings");
        btns.push(
            row([icon("ellipsis", 13.0, theme.muted_foreground)])
                .name(more_hint)
                .hint(more_hint)
                .justify(Align::Center)
                .size(24.0, 24.0)
                .radius(6.0)
                .hover(theme.accent)
                .opens(menu(move |desk| {
                    let mut items = desk.session_header_extra_menu_items(&cid_more);
                    items.push(gugugaga_kit::menu::Item::Line);
                    items.push(gugugaga_kit::menu::Item::Heading(
                        desk.say("聊天设置", "Chat Settings").into(),
                    ));
                    items.extend(desk.chat_settings_menu());
                    items
                })),
        );
        row(btns)
            .gap(4.0)
            .justify(Align::End)
            .pad_x(10.0)
            .height(32.0)
    }

    pub(super) fn chat_settings_menu(&self) -> Vec<gugugaga_kit::menu::Item> {
        let app = &self.settings["nativeChatAppearance"];
        let match_term = app["matchTerminalInterface"] == true;
        let size = app["fontSize"].as_f64().unwrap_or(13.0);
        let width = app["width"].as_str().unwrap_or("comfortable");
        let size_head = if self.chinese {
            format!("文字大小  {size:.0} px")
        } else {
            format!("Text size  {size:.0} px")
        };
        let width_item = |key: &'static str, zh: &'static str, en: &'static str| {
            item(self.say(zh, en), move |desk| {
                desk.set_chat_appearance("width", json!(key));
            })
            .checked(width == key)
            .into()
        };
        vec![
            gugugaga_kit::menu::Item::Heading(size_head),
            item(
                self.say("增大字体大小", "Increase font size"),
                |desk| {
                    desk.zoom_chat("in");
                },
            )
            .shortcut(crate::desk::keys::shortcut("Mod+Equal"))
            .enabled(!match_term && size < 28.0)
            .into(),
            item(
                self.say("减小字体大小", "Decrease font size"),
                |desk| {
                    desk.zoom_chat("out");
                },
            )
            .shortcut(crate::desk::keys::shortcut("Mod+Minus"))
            .enabled(!match_term && size > 12.0)
            .into(),
            item(self.say("重置", "Reset"), |desk| {
                desk.zoom_chat("reset");
            })
            .shortcut(crate::desk::keys::shortcut("Mod+0"))
            .enabled(!match_term && (size - 13.0).abs() > 0.1)
            .into(),
            gugugaga_kit::menu::Item::Line,
            gugugaga_kit::menu::Item::Heading(self.say("宽度", "Width").into()),
            width_item("comfortable", "舒适", "Comfortable"),
            width_item("wide", "宽", "Wide"),
            width_item("full", "全宽", "Full"),
            gugugaga_kit::menu::Item::Line,
            item(
                self.say("更多聊天设置…", "More chat settings…"),
                |desk| desk.open_settings(super::settings::Page::Chat),
            )
            .symbol("gearshape")
            .into(),
        ]
    }

    pub(super) fn set_chat_appearance(&mut self, field: &str, value: Value) {
        let mut app = self.settings["nativeChatAppearance"].clone();
        if !app.is_object() {
            app = json!({});
        }
        app[field] = value;
        self.change_settings(json!({ "nativeChatAppearance": app }));
    }

    pub(super) fn zoom_chat(&mut self, direction: &str) {
        let app = &self.settings["nativeChatAppearance"];
        if app["matchTerminalInterface"] == true {
            return;
        }
        let cur = app["fontSize"].as_f64().unwrap_or(13.0);
        let next = match direction {
            "in" => (cur + 1.0).clamp(12.0, 28.0),
            "out" => (cur - 1.0).clamp(12.0, 28.0),
            _ => 13.0,
        };
        self.set_chat_appearance("fontSize", json!(next as i64));
    }

    pub(super) fn toggle_plan_mode(&mut self, id: &str) {
        let in_plan = self
            .chats
            .get(id)
            .is_some_and(|c| c.options["current"]["interactionMode"] == "plan");
        let next = if in_plan { "default" } else { "plan" };
        self.set_chat_option(id, "interactionMode", next);
        self.tree.focus("composer");
    }

    pub(super) fn approve_plan_card(&mut self, id: &str) {
        self.set_chat_option(id, "interactionMode", "default");
        let text = self.say(
            "批准该计划，请按计划开始实现。",
            "Plan approved. Go ahead and implement it.",
        );
        let operation = new_id();
        let envelope = json!({ "sessionId": id, "clientOperationId": operation });
        let body = message(text, &[]);
        let params = json!({
            "sessionId": id,
            "envelope": envelope,
            "body": body,
            "selection": { "interactionMode": "default" },
        });
        if let Some(chat) = self.chats.get_mut(id) {
            if self.settings["nativeChatScrollToLatestOnSend"] != false {
                chat.go_to_end();
            }
        }
        self.client.call("agentSession.send", params, |desk, sent| {
            if let Err(err) = sent {
                desk.complain(err);
            }
        });
    }

    /// What draws these rows, and what each of them is known by.
    fn page_of(
        &self,
        chat: &Chat,
        helpers: &Rc<Vec<Helper>>,
        rows: Rc<Vec<rows::Row>>,
        width: f64,
    ) -> Page {
        let (latest_plan, latest_turn_id) = {
            let book = chat.book.borrow();
            let latest_plan = book
                .journal
                .items
                .iter()
                .rev()
                .find(|it| matches!(it.body, journal::Body::Plan { .. }))
                .map(|it| it.id.clone());
            let latest_turn_id = book
                .journal
                .items
                .iter()
                .rev()
                .find(|it| matches!(it.body, journal::Body::Turn(ref t) if !t.running))
                .map(|it| it.id.clone());
            (latest_plan, latest_turn_id)
        };
        let needle = self
            .find
            .as_ref()
            .filter(|f| f.leaf == chat.id && !f.text.trim().is_empty())
            .map(|f| f.text.clone());
        let mut live_titles = self.chat_names.clone();
        for (gid, g) in &self.global_chats {
            live_titles
                .entry(gid.clone())
                .or_insert_with(|| g.display_title(self.chinese));
        }
        let diagrams = Rc::new(self.chat_diagram_entries(chat));
        Page {
            icons: Rc::clone(&self.icons),
            theme: self.theme.clone(),
            chinese: self.chinese,
            chat: chat.id.clone(),
            agent: chat.agent.clone(),
            root: self.chat_folder(&chat.id),
            remote: self.chat_home(&chat.id).is_some_and(|h| h.host.is_some()),
            pictures: self.chat_images.clone(),
            picture_host: self.chat_home(&chat.id).and_then(|h| h.host),
            gh_source: self.current_gh_source(),
            is_live: true,
            is_global: self.is_global_chat(&chat.id),
            in_plan_mode: chat.options["current"]["interactionMode"] == "plan",
            working: chat.working,
            latest_plan,
            show_turn_diff_summary: self.settings["nativeChatTurnDiffSummary"] != false,
            chat_names: Rc::new(live_titles),
            model_labels: Rc::new(self.all_model_labels()),
            diagrams,
            turn_ratings: Rc::new(chat.turn_ratings.clone()),
            turn_comments: Rc::new(chat.turn_comments.clone()),
            open_comment_turn: chat.open_comment_turn.clone(),
            comment_draft: chat.comment_draft.clone(),
            expanded_compactions: Rc::new(chat.expanded_compactions.clone()),
            egress_probe: chat.egress_probe.clone(),
            egress_probing: chat.egress_probing,
            latest_turn_id,
            look: page::ChatLook::from_settings(&self.settings, &self.theme),
            width,
            now: now(),
            book: Rc::clone(&chat.book),
            rows,
            helpers: Rc::clone(helpers),
            doing: None,
            marked: None,
            needle,
            active_occ: chat.active_occ,
            offer: self.quoting(quotes::plainly),
        }
    }

    fn transcript(&self, chat: &Chat, helpers: &Rc<Vec<Helper>>, width: f64) -> Element {
        let blocking = chat.waiting.iter().any(|id| {
            let book=chat.book.borrow();
            matches!(book.journal.get(id).map(|it|&it.body),Some(journal::Body::Ask(body)) if body["delivery"]!="async")
        });
        let (rows, keys) = chat.book.borrow_mut().prepared(true, blocking);
        let count = rows.len();
        let found = chat.at.and_then(|at| chat.found.get(at));
        let marked = found.and_then(|(id, part, _)| {
            let book = chat.book.borrow();
            let is_it = |at: usize| book.journal.items[at].id == *id;
            rows.iter().position(|it| match it {
                rows::Row::User(at) => is_it(*at),
                rows::Row::Answer {
                    item, part: own, ..
                } => is_it(*item) && own == part,
                rows::Row::Step { item, .. } | rows::Row::Detail(item) => is_it(*item),
                _ => false,
            })
        });
        let doing = chat.activity["text"].as_str().map(str::trim);
        let doing = doing.filter(|it| !it.is_empty() && self.holdup(chat).is_none());
        let mut page = self.page_of(chat, helpers, rows, width);
        (page.doing, page.marked) = (doing.map(ToOwned::to_owned), marked);
        let own = chat.id.clone();
        let reuse = Rc::clone(&page.rows);
        let list = list(List {
            margin: 18.0,
            reuse: Some(Rc::new(move |at| reuse.get(at)?.reuse())),
            follow: chat.holds == 0,
            place: Some(Rc::clone(&chat.place)),
            reveal: Some((chat.steps, marked.unwrap_or(END))),
            landing: chat.landing,
            scrolled: Some(hears(move |desk: &mut Self, to| {
                desk.chat_scrolled(&own, to);
            })),
            ..List::with_keys(count, RowHeight::About(46.0), keys, move |at| page.row(at))
        })
        .name("conversation");
        let mut layers = column([list]);
        if !chat.at_end {
            let own = chat.id.clone();
            layers = layers.with(self.to_the_end(on(move |desk| {
                if let Some(chat) = desk.chats.get_mut(&own) {
                    chat.go_to_end();
                }
            })));
        }
        layers
    }

    /// The button that leads back to the end of a conversation.
    pub(super) fn to_the_end(&self, go: Handler<Click>) -> Element {
        let theme = &self.theme;
        let hint = self.say("回到最新", "To the end");
        let down = row([icon("arrow.down", 14.0, theme.foreground)])
            .name(hint)
            .hint(hint)
            .justify(Align::Center)
            .size(32.0, 32.0)
            .radius(16.0)
            .border(theme.border)
            .background(theme.popover)
            .shadow()
            .on_click(go);
        let place = row([down]).justify(Align::Center).lets_through();
        place
            .place(None, Some(0.0), Some(8.0), Some(0.0))
            .key("to the end")
    }

    fn chat_message(&self, sign: &str, title: &str, detail: &str) -> Element {
        let theme = &self.theme;
        column([
            icon(sign, 26.0, theme.muted_foreground),
            words(title, 15.0, theme.foreground).semibold(),
            words(detail, 13.0, theme.muted_foreground).lines(4),
        ])
        .gap(8.0)
        .align(Align::Center)
        .justify(Align::Center)
    }

    fn chat_beginning(&self, chat: &Chat, width: f64, high: f64, centered: bool) -> Element {
        let theme = &self.theme;
        let small = high < 480.0 || width < 460.0;
        let greeting = super::stage::time_greeting(now(), self.chinese);
        let title = if self.is_global_chat(&chat.id) {
            greeting.to_owned()
        } else {
            let name = agents::name(&chat.agent);
            if self.chinese {
                format!("和 {name} 聊聊")
            } else {
                format!("Chat with {name}")
            }
        };
        let size = if small { 17.0 } else { 21.0 };
        let heading = row([
            agents::sign(theme, &chat.agent, if small { 22.0 } else { 28.0 }),
            words(title, size, theme.foreground)
                .semibold()
                .lines(2)
                .shrink(),
        ])
        .gap(10.0)
        .justify(Align::Center)
        .max_width(width);
        let mut parts = vec![heading];
        if chat.draft_worktree {
            parts.push(
                words(
                    self.say(
                        "首条消息会在新的 Worktree 中执行",
                        "Your first message will run in a new worktree",
                    ),
                    12.5,
                    theme.muted_foreground,
                )
                .lines(2)
                .max_width(width),
            );
        }
        if !centered {
            parts.push(self.chat_starters(chat, width));
        }
        let welcome = column(parts)
            .fade_in()
            .gap(14.0)
            .align(Align::Center)
            .justify(Align::Center)
            .pad_y(if small { 10.0 } else { 18.0 });
        if centered {
            welcome
        } else {
            scroll([welcome]).shares_wheel()
        }
    }

    /// Why nothing seems to happen, right above where one writes.
    fn holdup(&self, chat: &Chat) -> Option<Element> {
        let theme = &self.theme;
        let told = if chat.stopping {
            let told = self.say(
                "正在停止… 再按一次停止就立刻结束它",
                "Stopping… Stop once more to end it at once",
            );
            told.to_owned()
        } else if chat.working {
            page::holdup(&chat.activity, now(), self.chinese)?
        } else {
            return None;
        };
        let line = row([
            icon("hourglass", 12.0, theme.warning),
            words(told, 12.5, theme.muted_foreground).lines(2).grow(),
        ]);
        Some(line.name("holdup").gap(8.0).pad_x(12.0))
    }

    fn queue_card(&self, chat: &Chat, pane_height: f64) -> Element {
        let theme = &self.theme;
        let count = chat.queue.len();
        let title = if chat.queue_folded {
            if self.chinese {
                format!("{count} 条排队中")
            } else {
                format!("{count} queued")
            }
        } else if chat.paused {
            match chat.pause_reason.as_deref() {
                Some("error") => self
                    .say("因上一轮出错已暂停", "Paused after error")
                    .to_owned(),
                _ => self.say("因停止已暂停", "Paused after stop").to_owned(),
            }
        } else {
            self.say("已排队", "Queued").to_owned()
        };
        let cid_fold = chat.id.clone();
        let fold_btn = row([
            icon(
                if chat.queue_folded {
                    "chevron.right"
                } else {
                    "chevron.down"
                },
                10.0,
                theme.muted_foreground,
            ),
            words(title, 12.0, theme.muted_foreground).medium(),
        ])
        .name("toggle queue")
        .gap(5.0)
        .height(24.0)
        .pad_x(4.0)
        .radius(6.0)
        .hover(theme.accent.alpha(0.5))
        .on_click(on(move |desk: &mut Self| {
            if let Some(c) = desk.chats.get_mut(&cid_fold) {
                c.queue_folded = !c.queue_folded;
            }
        }));
        let mut head = vec![fold_btn];
        let cur_model = chat.options["current"]["model"]
            .as_str()
            .unwrap_or_default();
        let cur_effort = chat.options["current"]["effort"]
            .as_str()
            .unwrap_or_default();
        if !cur_model.is_empty() {
            let pin_txt = if cur_effort.is_empty() {
                cur_model.to_owned()
            } else {
                format!("{cur_model} · {}", effort_name(self, cur_effort))
            };
            head.push(
                row([
                    icon("pin.fill", 9.0, theme.muted_foreground),
                    words(pin_txt, 10.5, theme.muted_foreground).shrink(),
                ])
                .hint(self.say(
                    "排队消息将按当前选定的模型与推理强度发送",
                    "Queued messages will run with the active model & effort",
                ))
                .gap(3.0)
                .height(18.0)
                .pad_x(6.0)
                .radius(4.0)
                .background(theme.muted.alpha(0.5)),
            );
        }
        head.push(space());
        if chat.paused {
            let own = chat.id.clone();
            let clear_all = on(move |desk: &mut Self| desk.clear_queue(&own));
            head.push(
                button(
                    theme,
                    self.say("全部清除", "Clear all"),
                    Kind::Quiet,
                    clear_all,
                )
                .height(24.0),
            );
            let own = chat.id.clone();
            let go_on = on(move |desk: &mut Self| {
                desk.queued(&own, "", "agentSession.queuedMessagesResume", None);
            });
            head.push(
                button(theme, self.say("继续", "Resume"), Kind::Primary, go_on)
                    .name("resume queue")
                    .height(24.0),
            );
        } else if count > 1 {
            let own = chat.id.clone();
            let send_all = on(move |desk: &mut Self| desk.send_all_queued(&own));
            head.push(
                button(
                    theme,
                    self.say("全部发送", "Send all"),
                    Kind::Quiet,
                    send_all,
                )
                .height(24.0),
            );
            let own = chat.id.clone();
            let clear_all = on(move |desk: &mut Self| desk.clear_queue(&own));
            head.push(
                button(
                    theme,
                    self.say("全部清除", "Clear all"),
                    Kind::Quiet,
                    clear_all,
                )
                .height(24.0),
            );
        }
        let mut card_parts = vec![row(head).gap(4.0).pad(2.0, 6.0, 2.0, 8.0)];
        if chat.queue_folded {
            return column(card_parts)
                .key("queue")
                .pad_y(4.0)
                .radius(12.0)
                .border(theme.border)
                .background(theme.card);
        }
        let limit = if pane_height < 660.0 {
            1
        } else if !chat.waiting.is_empty() {
            3
        } else {
            6
        };
        let shown_count = if chat.queue_expanded {
            count
        } else {
            count.min(limit)
        };
        let mut rows_ui = Vec::new();
        for (at, message) in chat.queue.iter().take(shown_count).enumerate() {
            if let Some((eid, etext, epics)) =
                chat.editing_queued.as_ref().filter(|e| e.0 == message.id)
            {
                let cid_ch = chat.id.clone();
                let cid_key = chat.id.clone();
                let mut f = typed(
                    theme,
                    etext,
                    self.say("编辑排队消息…", "Edit queued message…"),
                );
                f.multiline = true;
                f.focused = true;
                f.changed = Some(hears(move |desk: &mut Self, text| {
                    if let Some(c) = desk.chats.get_mut(&cid_ch) {
                        if let Some(ed) = &mut c.editing_queued {
                            ed.1 = text;
                        }
                    }
                }));
                f.key = Some(Rc::new(move |key| match key {
                    Key::Escape => {
                        let cid = cid_key.clone();
                        crate::desk::enter(move |desk| desk.cancel_edit_queued(&cid));
                        true
                    }
                    Key::Enter {
                        shift: false,
                        option: false,
                        ..
                    } => {
                        let cid = cid_key.clone();
                        crate::desk::enter(move |desk| desk.save_edit_queued(&cid));
                        true
                    }
                    _ => false,
                }));
                let cid_cancel = chat.id.clone();
                let cid_save = chat.id.clone();
                let mut foot = Vec::new();
                if !epics.is_empty() {
                    let lbl = if self.chinese {
                        format!("{} 张图片", epics.len())
                    } else {
                        format!("{} images", epics.len())
                    };
                    foot.push(words(lbl, 11.0, theme.muted_foreground));
                }
                foot.push(space());
                foot.push(
                    button(
                        theme,
                        self.say("取消", "Cancel"),
                        Kind::Quiet,
                        on(move |desk| desk.cancel_edit_queued(&cid_cancel)),
                    )
                    .height(24.0),
                );
                foot.push(
                    button(
                        theme,
                        self.say("保存", "Save"),
                        Kind::Primary,
                        on(move |desk| desk.save_edit_queued(&cid_save)),
                    )
                    .height(24.0),
                );
                rows_ui.push(
                    column([
                        boxed(
                            theme,
                            field(f)
                                .name("edit queued")
                                .min_height(32.0)
                                .max_height(120.0),
                        ),
                        row(foot).gap(6.0),
                    ])
                    .key(format!("edit {eid}"))
                    .gap(6.0)
                    .pad(6.0, 10.0, 6.0, 10.0),
                );
                continue;
            }
            let act = |method: &'static str| {
                let (own, id) = (chat.id.clone(), message.id.clone());
                on(move |desk: &mut Self| desk.queued(&own, &id, method, None))
            };
            let (own, id) = (chat.id.clone(), message.id.clone());
            let moves = menu(move |desk| {
                let to = |place: usize| {
                    let (own, id) = (own.clone(), id.clone());
                    move |desk: &mut Self| {
                        let method = "agentSession.queuedMessageMove";
                        desk.queued(&own, &id, method, Some(place));
                    }
                };
                vec![
                    item(desk.say("上移", "Move Up"), to(at.saturating_sub(1)))
                        .symbol("arrow.up")
                        .enabled(at > 0)
                        .into(),
                    item(desk.say("下移", "Move Down"), to(at + 1))
                        .symbol("arrow.down")
                        .enabled(at + 1 < count)
                        .into(),
                ]
            });
            let (own, id) = (chat.id.clone(), message.id.clone());
            let edit = on(move |desk: &mut Self| desk.edit_queued(&own, &id));
            let is_long = message.text.contains('\n') || message.text.chars().count() > 72;
            let is_open = chat.queue_open_rows.contains(&message.id);
            let first_line = message.text.lines().next().unwrap_or_default();
            let pics = message.pictures.len();
            let pic_names = message
                .pictures
                .iter()
                .map(|p| {
                    std::path::Path::new(p)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(p)
                })
                .collect::<Vec<_>>()
                .join(", ");
            let shown = if first_line.is_empty() {
                if pics == 1 {
                    pic_names.clone()
                } else if self.chinese {
                    format!("{pics} 张图片")
                } else {
                    format!("{pics} images")
                }
            } else {
                first_line.to_owned()
            };
            let (send_label, mut send_tip) = if !chat.working {
                (
                    self.say("发送", "Send"),
                    self.say("立即发送此消息", "Send this message now")
                        .to_owned(),
                )
            } else if !chat.can_inject_steer() {
                (
                    self.say("中断并发送", "Interrupt & send"),
                    self.say(
                        "中断当前这一轮，并立即发送这条消息（此模型不支持回合内注入）",
                        "Interrupt the current turn and send this message now",
                    )
                    .to_owned(),
                )
            } else {
                (
                    self.say("引导", "Steer"),
                    self.say(
                        "在智能体工作时立即引导",
                        "Steer now, while the agent keeps working",
                    )
                    .to_owned(),
                )
            };
            if at == 0 {
                send_tip.push_str(if cfg!(windows) {
                    "  Ctrl+Shift+Enter"
                } else {
                    "  ⇧⌘↩"
                });
            }
            let mut row_items = Vec::new();
            if is_long {
                let (cid_exp, mid_exp) = (chat.id.clone(), message.id.clone());
                let tip = if is_open {
                    self.say("收起", "Show less")
                } else {
                    self.say("显示完整消息", "Show full message")
                };
                row_items.push(
                    symbol(
                        theme,
                        if is_open {
                            "chevron.down"
                        } else {
                            "chevron.right"
                        },
                        tip,
                        on(move |desk| {
                            if let Some(c) = desk.chats.get_mut(&cid_exp) {
                                if !c.queue_open_rows.remove(&mid_exp) {
                                    c.queue_open_rows.insert(mid_exp.clone());
                                }
                            }
                        }),
                    )
                    .size(20.0, 20.0),
                );
            } else {
                row_items.push(icon(
                    "text.line.first.and.arrowtriangle.forward",
                    12.5,
                    theme.muted_foreground,
                ));
            }
            row_items.push(words(shown, 12.5, theme.foreground).grow());
            if let Some(ref lm) = message.locked_model {
                let badge = match message.locked_effort.as_deref() {
                    Some(ef) if !ef.is_empty() => format!("{lm} · {}", effort_name(self, ef)),
                    _ => lm.clone(),
                };
                row_items.push(
                    row([
                        icon("lock.fill", 8.5, theme.muted_foreground),
                        words(badge, 10.0, theme.muted_foreground).shrink(),
                    ])
                    .gap(3.0)
                    .height(17.0)
                    .pad_x(5.0)
                    .radius(4.0)
                    .background(theme.muted.alpha(0.55)),
                );
            }
            if pics > 0 && !first_line.is_empty() {
                row_items.push(
                    row([
                        icon("photo", 11.0, theme.muted_foreground),
                        words(pics.to_string(), 11.0, theme.muted_foreground),
                    ])
                    .gap(3.0)
                    .hint(pic_names),
                );
            }
            row_items.push(
                button(
                    theme,
                    send_label,
                    Kind::Quiet,
                    act("agentSession.queuedMessageSend"),
                )
                .hint(send_tip)
                .height(24.0),
            );
            row_items.push(symbol(
                theme,
                "pencil",
                self.say("编辑消息", "Edit message"),
                edit,
            ));
            row_items.push(symbol(
                theme,
                "trash",
                self.say("删除", "Delete"),
                act("agentSession.queuedMessageDelete"),
            ));
            let top_row = row(row_items)
                .name("queued message")
                .on_menu(moves)
                .gap(5.0)
                .height(30.0)
                .pad(0.0, 6.0, 0.0, 10.0);
            if is_open {
                let full_box = scroll([words(&message.text, 12.5, theme.foreground)
                    .lines(50)
                    .pad(4.0, 10.0, 6.0, 28.0)])
                .up_to(240.0);
                rows_ui.push(column([top_row, full_box]).key(message.id.clone()));
            } else {
                rows_ui.push(top_row.key(message.id.clone()));
            }
        }
        if count > limit {
            let cid_more = chat.id.clone();
            let more_lbl = if chat.queue_expanded {
                self.say("收起", "Show less").to_owned()
            } else if self.chinese {
                format!("还有 {} 条", count - limit)
            } else {
                format!("+{} more", count - limit)
            };
            rows_ui.push(
                row([words(more_lbl, 11.5, theme.muted_foreground)])
                    .height(24.0)
                    .pad_x(12.0)
                    .hover(theme.accent.alpha(0.5))
                    .on_click(on(move |desk: &mut Self| {
                        if let Some(c) = desk.chats.get_mut(&cid_more) {
                            c.queue_expanded = !c.queue_expanded;
                        }
                    })),
            );
        }
        let max_h = if chat.editing_queued.is_some() {
            288.0
        } else {
            160.0
        };
        card_parts.push(scroll(rows_ui).up_to(max_h));
        column(card_parts)
            .key("queue")
            .pad_y(5.0)
            .radius(14.0)
            .border(theme.border)
            .background(theme.card)
    }
}

fn read_queued(value: &Value) -> Queued {
    let blocks = value["body"]["blocks"].as_array();
    let blocks = blocks.into_iter().flatten();
    let of = |kind: &str, name: &str| -> Vec<String> {
        let found = blocks.clone().filter(|it| it["type"] == kind);
        let found = found.filter_map(|it| it[name].as_str());
        found.map(Into::into).collect()
    };
    Queued {
        id: value["messageId"].as_str().unwrap_or_default().to_owned(),
        text: of("text", "text").join("\n\n"),
        pictures: of("image-ref", "path"),
        locked_model: value["model"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        locked_effort: value["effort"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
    }
}
