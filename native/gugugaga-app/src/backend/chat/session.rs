//! One chat: what the user sends, what the agent does with it, and what the interface sees of both.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use super::super::history::History;
use super::super::{new_id, now, runtime::Stream, Answer, Backend};
use super::checkpoints;
use super::driver::{self, Driver, Hear, Message, Options, Said, Start};
use super::helpers;
use super::journal::{message, Journal};
use crate::host::lock;

/// Text that streams in is shown at most this often.
const BEAT: Duration = Duration::from_millis(32);
/// An agent started ahead of a message that never came is ended after this.
const UNUSED: Duration = Duration::from_secs(10 * 60);
/// A journal nobody looked into for so long is put away.
const UNREAD: Duration = Duration::from_secs(5 * 60);
/// A tool's output kept while it still runs.
const LONGEST_LIVE: usize = 32 << 10;
const LONGEST_NAME: usize = 60;
/// After this much silence with no running tool or pending prompt, explain the wait.
const STALL_AFTER: Duration = Duration::from_secs(45);
const STALL_STEP: u64 = 15;
/// How long an agent gets to honour a polite interrupt before its process group is terminated.
const STOP_GRACE: Duration = Duration::from_millis(2500);

pub struct Chat {
    own: Weak<Chat>,
    backend: Backend,
    id: String,
    folder: PathBuf,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct PreSlot {
    state: Mutex<Option<Option<checkpoints::Snapshot>>>,
    ready: Condvar,
}

impl PreSlot {
    fn set(&self, snap: Option<checkpoints::Snapshot>) {
        *lock(&self.state) = Some(snap);
        self.ready.notify_all();
    }

    fn wait(&self, limit: Duration) -> Option<checkpoints::Snapshot> {
        let guard = lock(&self.state);
        if let Some(done) = &*guard {
            return done.clone();
        }
        let (guard, _) = self
            .ready
            .wait_timeout_while(guard, limit, |s| s.is_none())
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.clone().flatten()
    }
}

struct Turn {
    item: String,
    id: String,
    started: u64,
    pre: Option<Arc<PreSlot>>,
}

struct HandoffPlan {
    workspace: String,
    agent: String,
    options: Value,
    new_title: String,
    old_title: String,
    pct: u64,
    handoff_prompt: String,
    submission: Value,
}

struct Inner {
    workspace: String,
    agent: String,
    created: u64,
    updated: u64,
    name: Option<String>,
    /// The user chose the name.
    named: bool,
    options: Options,
    /// The agent's own id of the conversation, to go on with it later.
    session: Option<String>,
    /// Per-agent provider session ids so switching providers preserves each backend thread.
    sessions: HashMap<String, String>,
    /// Journal head at the last turn each agent saw, used to bridge only unseen delta turns.
    last_synced: HashMap<String, u64>,
    /// Sequence watermark to bridge from when `needs_catchup` fires.
    catchup_since: Option<u64>,
    /// Optional parent chat id when this session was forked from another chat.
    forked_from: Option<String>,
    /// Optional workspace or folder bound as context for standalone global chats.
    context_workspace: Option<String>,
    context_folder: Option<String>,
    /// Long-running `/goal` auto-verification state and active verification cancel handle.
    goal: Option<super::goal::GoalState>,
    goal_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    model: Option<String>,
    /// What the agent uses unless the user chose; see [`Said::Effort`].
    effort: Option<String>,

    journal: Journal,
    submissions: Vec<Value>,
    /// Submissions changed since the last batch.
    news: Vec<String>,

    /// Counts the starts of the program, so what an old one says late is not taken for the new one's.
    fence: u64,
    driver: Option<Arc<dyn Driver>>,
    /// Custom model provider id active on `driver` (if launched against a configured provider).
    active_provider_id: Option<String>,
    starting: bool,
    ready: bool,
    /// The program was given a message.
    used: bool,
    /// Written, but the program was not there yet.
    outbox: Vec<Message>,
    turn: Option<Turn>,
    /// Approvals and questions that wait for the user: the item, and what the driver calls it.
    asks: Vec<(String, String)>,
    queue: Vec<Value>,
    commands: Option<Vec<Value>>,
    context: Value,
    activity: Option<Value>,
    stalled_bucket: u64,
    stopping: bool,
    queue_pause: Option<&'static str>,
    needs_catchup: bool,
    compacting: bool,
    handed_off: bool,
    tool: Option<(String, String)>,
    outcome: Option<&'static str>,
    status: (&'static str, u64),
    marker: (u64, String),
    beating: bool,
    /// When the user or the agent last did something here.
    active: Instant,
    /// When somebody last looked into the journal, if at all.
    read: Option<Instant>,
}

fn user_item(id: &str) -> String {
    format!("gugugaga:{id}")
}

fn short(text: &str, longest: usize) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let line = words.join(" ");
    match line.char_indices().nth(longest) {
        Some((end, _)) => format!("{}…", line[..end].trim_end()),
        None => line,
    }
}

/// The words of a message and the pictures sent with it.
fn contents(body: &Value) -> (String, Vec<String>) {
    let blocks = body["blocks"].as_array().cloned().unwrap_or_default();
    let of = |kind: &str, name: &str| -> Vec<String> {
        let found = blocks.iter().filter(|it| it["type"] == kind);
        found
            .filter_map(|it| it[name].as_str().map(Into::into))
            .collect()
    };
    (of("text", "text").join("\n\n"), of("image-ref", "path"))
}

fn payload(text: &str, truncated: bool) -> Value {
    json!({ "head": text, "byteLength": text.len(), "digest": digest(text), "truncated": truncated })
}

/// SHA-256, only to tell one output from another.
pub fn digest(text: &str) -> String {
    crate::platform::sha256_hex(text.as_bytes())
}

/// Whether `actual` matches the user's `wanted` model id (accounting for case, `[1m]` suffixes,
/// provider prefixes like `anthropic/`, and shorthand aliases such as `opus`/`sonnet`/`haiku`).
fn models_match(wanted: &str, actual: &str) -> bool {
    let norm = |s: &str| {
        s.trim()
            .to_ascii_lowercase()
            .split('[')
            .next()
            .unwrap_or_default()
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_owned()
    };
    let (w, a) = (norm(wanted), norm(actual));
    if w.is_empty() || a.is_empty() || w == a {
        return true;
    }
    a.starts_with(&format!("{w}-"))
        || a.contains(&format!("-{w}-"))
        || a.ends_with(&format!("-{w}"))
}

fn pending() -> Value {
    json!({ "state": "pending", "selectedOptionId": null, "resolvedBy": null, "resolvedAt": null })
}

/// Malformed submissions must leave the prompt available. Only an empty list
/// explicitly skips the set of questions.
fn valid_reply(questions: &[Value], answers: &[Value]) -> bool {
    let mut seen = HashSet::new();
    answers.iter().all(|answer| {
        let Some(id) = answer["questionId"].as_str() else {
            return false;
        };
        let Some(q) = questions.iter().find(|q| q["id"] == id) else {
            return false;
        };
        if !seen.insert(id) {
            return false;
        }
        let options = answer["optionIds"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let other = answer["other"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty());
        if options.is_empty() && !other {
            return false;
        }
        if q["multiSelect"] != true && options.len() + usize::from(other) > 1 {
            return false;
        }
        let mut chosen = HashSet::new();
        options.iter().all(|option| {
            option.as_str().is_some_and(|id| {
                !id.trim().is_empty()
                    && chosen.insert(id)
                    && q["options"]
                        .as_array()
                        .is_some_and(|list| list.iter().any(|o| o["id"] == id))
            })
        })
    })
}

impl Inner {
    fn working(&self) -> bool {
        self.turn.is_some() || !self.outbox.is_empty()
    }

    /// Nothing waits for the agent, and it waits for nobody.
    fn quiet(&self) -> bool {
        !self.starting && !self.working() && self.asks.is_empty() && self.queue.is_empty()
    }

    /// The agent, when it had nothing to do for so long that it can go. `limit` is for one that was
    /// given something.
    fn idle(&self, limit: Option<Duration>) -> Option<Arc<dyn Driver>> {
        let driver = self.driver.as_ref().filter(|_| {
            !self.starting
                && !self.working()
                && self.queue.is_empty()
                && self.asks.iter().all(|(id, _)| self.is_async(id))
        })?;
        let limit = if self.used {
            limit.filter(|_| driver.resumes())?
        } else {
            limit.map_or(UNUSED, |it| it.min(UNUSED))
        };
        (self.active.elapsed() >= limit).then(|| Arc::clone(driver))
    }

    fn active_model(&self) -> Option<&str> {
        self.options.get("model").or(self.model.as_deref())
    }

    fn about(&self) -> Value {
        let mut about = json!({
            "workspace": self.workspace, "agent": self.agent, "created": self.created,
            "updated": self.updated, "name": self.name, "named": self.named,
            "options": self.options.0, "session": self.session, "model": self.model,
        });
        if !self.sessions.is_empty() {
            about["sessions"] = json!(self.sessions);
        }
        if !self.last_synced.is_empty() {
            about["lastSynced"] = json!(self.last_synced);
        }
        if let Some(forked) = &self.forked_from {
            about["forkedFrom"] = json!(forked);
        }
        if let Some(ws) = &self.context_workspace {
            about["contextWorkspace"] = json!(ws);
        }
        if let Some(folder) = &self.context_folder {
            about["contextFolder"] = json!(folder);
        }
        if let Some(goal) = &self.goal {
            about["goal"] = goal.to_json();
        }
        about
    }

    /// The helpers that go on by themselves, by what their items carry. One that is waited for goes
    /// when its call does.
    fn helpers_at_work(&self) -> HashSet<String> {
        let calls = self.journal.items().iter();
        let calls = calls.filter(|it| it.body["state"] != "running");
        let calls = calls.filter_map(|it| helpers::at_work(&it.body));
        calls.map(ToOwned::to_owned).collect()
    }

    /// Ends the helpers: the program they were in is gone.
    fn end_helpers(&mut self) {
        let calls = self.journal.items().iter();
        let calls = calls.filter(|it| helpers::at_work(&it.body).is_some());
        let calls: Vec<String> = calls.map(|it| it.id.clone()).collect();
        for id in calls {
            let stopped = helpers::ends(Some("stopped"), None);
            self.journal
                .change(&id, |body| helpers::learn(body, &stopped));
        }
    }

    /// Ends what still looks as if it went on. What a helper does goes on after the turn it began in.
    fn settle(&mut self, ending: &str, keep_async: bool) {
        let at_work = self.helpers_at_work();
        let open: Vec<(String, Value)> = self
            .journal
            .items()
            .iter()
            .filter(|item| {
                let body = &item.body;
                body["state"] == "running"
                    || (body["resolution"]["state"] == "pending"
                        && !(keep_async && body["delivery"] == "async"))
            })
            .filter(|item| !item.helper().is_some_and(|it| at_work.contains(it)))
            .map(|item| (item.id.clone(), item.body.clone()))
            .collect();
        for (id, mut body) in open {
            match body["kind"].as_str() {
                Some("tool-call") => {
                    body["state"] = json!("failed");
                    body["endedAs"] = json!(ending);
                    if helpers::at_work(&body).is_some() {
                        helpers::learn(&mut body, &helpers::ends(Some(ending), None));
                    }
                }
                Some("turn") => {
                    body["state"] = json!(ending);
                    body["completedAt"] = json!(now());
                }
                Some("approval" | "question") => {
                    body["resolution"]["state"] = json!("cancelled");
                    body["resolution"]["resolvedAt"] = json!(now());
                    body["resolution"]["cancelCause"] = json!("agentEnded");
                }
                _ => {
                    body["state"] = json!("completed");
                    body["completedAt"] = json!(now());
                }
            }
            self.journal.put(&id, body, None, None);
        }
        // Async questions belong to the conversation. They survive a successful turn and
        // reopening the journal even though there is no longer an RPC waiting for an answer.
        let pending = if keep_async {
            self.journal
                .items()
                .iter()
                .filter(|it| {
                    it.body["delivery"] == "async" && it.body["resolution"]["state"] == "pending"
                })
                .map(|it| (it.id.clone(), it.id.clone()))
                .collect()
        } else {
            Vec::new()
        };
        if pending != self.asks {
            self.asks = pending;
            self.touch_marker();
        }
    }

    fn is_async(&self, id: &str) -> bool {
        self.journal
            .get(id)
            .is_some_and(|it| it.body["delivery"] == "async")
    }

    fn dismiss_async(&mut self) {
        let pending = self
            .asks
            .iter()
            .filter(|(id, _)| self.is_async(id))
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        if !pending.is_empty() {
            self.asks.retain(|(id, _)| !pending.contains(id));
            for id in pending {
                self.journal.change(&id, |body| {
                    body["resolution"] = json!({"state":"cancelled", "resolvedAt": now(), "cancelCause":"superseded"});
                });
            }
            self.touch_marker();
        }
    }

    fn touch_marker(&mut self) {
        self.marker = (self.marker.0 + 1, new_id());
    }

    fn submission(&mut self, id: &str, change: impl FnOnce(&mut Value)) {
        if let Some(found) = self
            .submissions
            .iter_mut()
            .find(|it| it["clientMessageId"] == id)
        {
            change(found);
            if !self.news.iter().any(|it| it == id) {
                self.news.push(id.to_owned());
            }
        }
    }

    fn taken(&mut self, id: &str) {
        self.submission(id, |it| {
            it["dispatchState"] = json!("accepted");
            it["providerItemId"] = json!(user_item(id));
            it["resolvedAt"] = json!(now());
        });
    }

    fn latest_turn(&self) -> Value {
        let last = self
            .journal
            .items()
            .iter()
            .rev()
            .find(|item| item.body["kind"] == "turn");
        last.map_or(Value::Null, |item| {
            let mut turn = item.body.clone();
            if let Some(turn) = turn.as_object_mut() {
                turn.shift_remove("kind");
            }
            json!({ "itemId": item.id, "observedAt": item.publish()["observedAt"], "turn": turn })
        })
    }

    fn begin_turn(&mut self, user: Option<&str>) {
        let id = new_id();
        let item = format!("turn:{id}");
        let started = now();
        let mut body = json!({
            "kind": "turn", "turnId": id, "state": "running", "startedAt": started,
            "agent": self.agent,
        });
        if let Some(model) = self.active_model() {
            body["model"] = json!(model);
        }
        if let Some(user) = user {
            body["userItemId"] = json!(user);
            body["requestedAt"] = json!(started);
        }
        self.journal.put(&item, body, None, None);
        self.turn = Some(Turn {
            item,
            id,
            started,
            pre: None,
        });
        self.activity = None;
        self.stalled_bucket = 0;
        self.stopping = false;
        self.tool = None;
        self.outcome = None;
    }

    /// Clears a live thought preview or stall hint without disturbing provider retries or compaction.
    fn clear_ephemeral_activity(&mut self) -> bool {
        let keep = self.activity.as_ref().is_some_and(|act| {
            !act["retry"].is_null() || act["text"] == super::activity::COMPACTING
        });
        if keep || self.activity.is_none() {
            return false;
        }
        self.activity = None;
        self.stalled_bucket = 0;
        true
    }

    fn state(&self) -> Option<&'static str> {
        if !self.asks.is_empty() {
            Some("attention")
        } else if self.working() {
            Some("working")
        } else {
            self.journal
                .items()
                .iter()
                .any(|it| it.body["kind"] == "message")
                .then_some("idle")
        }
    }

    fn last_text(&self, role: &str) -> Option<String> {
        let item = self
            .journal
            .items()
            .iter()
            .rev()
            .find(|item| item.body["role"] == role)?;
        // Pictures may come before the words.
        let (text, _) = contents(&item.body);
        (!text.is_empty()).then(|| short(&text, 300))
    }
}

impl Chat {
    pub fn open(backend: &Backend, id: &str, about: Value, folder: &Path) -> Arc<Self> {
        let journal = Journal::open(&folder.join(format!("{id}.jsonl")));
        let text = |name: &str| {
            about[name]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        };
        let agent = text("agent").unwrap_or_default();
        let session = text("session");
        let mut sessions: HashMap<String, String> = about["sessions"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
            .collect();
        if let Some(s) = &session {
            sessions.entry(agent.clone()).or_insert_with(|| s.clone());
        }
        let last_synced: HashMap<String, u64> = about["lastSynced"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| Some((k.clone(), v.as_u64()?)))
            .collect();
        let has_messages = journal
            .items()
            .iter()
            .any(|it| it.body["kind"] == "message");
        let unsynced = session.is_none() && !last_synced.contains_key(&agent) && has_messages;
        let mut inner = Inner {
            workspace: text("workspace").unwrap_or_default(),
            agent,
            created: about["created"].as_u64().unwrap_or_else(now),
            updated: about["updated"]
                .as_u64()
                .or_else(|| about["created"].as_u64())
                .unwrap_or_else(now),
            name: text("name"),
            named: about["named"] == true,
            options: Options(about["options"].as_object().cloned().unwrap_or_default()),
            session,
            sessions,
            last_synced,
            catchup_since: unsynced.then_some(0),
            forked_from: text("forkedFrom"),
            context_workspace: text("contextWorkspace"),
            context_folder: text("contextFolder"),
            goal: super::goal::GoalState::from_json(&about["goal"]),
            goal_cancel: None,
            model: text("model"),
            effort: None,
            journal,
            submissions: Vec::new(),
            news: Vec::new(),
            fence: 1,
            driver: None,
            active_provider_id: None,
            starting: false,
            ready: false,
            used: false,
            outbox: Vec::new(),
            turn: None,
            asks: Vec::new(),
            queue: Vec::new(),
            commands: None,
            context: Value::Null,
            activity: None,
            stalled_bucket: 0,
            stopping: false,
            queue_pause: None,
            needs_catchup: unsynced,
            compacting: false,
            handed_off: false,
            tool: None,
            outcome: None,
            status: ("idle", 0),
            marker: (1, new_id()),
            beating: false,
            active: Instant::now(),
            read: None,
        };
        // The app ended in the middle of something.
        inner.end_helpers();
        inner.settle("unverifiable", true);
        inner.journal.take_news();
        let last = inner.latest_turn();
        inner.outcome = match last["turn"]["outcome"].as_str() {
            Some("success") => Some("success"),
            Some("failure") => Some("failure"),
            Some("cancellation") => Some("cancellation"),
            _ => None,
        };
        inner.context = last["turn"]["contextUsage"].clone();
        Arc::new_cyclic(|own| Self {
            own: own.clone(),
            backend: backend.clone(),
            id: id.to_owned(),
            folder: folder.to_owned(),
            inner: Mutex::new(inner),
        })
    }

    /// The chat with all of its journal, which may have been put away.
    fn whole(&self) -> MutexGuard<'_, Inner> {
        let mut inner = lock(&self.inner);
        inner.journal.wake();
        inner.read = Some(Instant::now());
        inner
    }

    /// The same for what the user or the agent does, after which the agent stays for a while.
    fn acting(&self) -> MutexGuard<'_, Inner> {
        let mut inner = self.whole();
        inner.active = Instant::now();
        if inner.stalled_bucket > 0 {
            inner.stalled_bucket = 0;
            inner.activity = None;
            let piece = self.piece(&inner, Vec::new(), Vec::new());
            let mut cleared = piece;
            cleared["activity"] = Value::Null;
            self.send_all(&cleared);
        }
        inner
    }

    pub fn workspace(&self) -> String {
        lock(&self.inner).workspace.clone()
    }

    pub fn agent(&self) -> String {
        lock(&self.inner).agent.clone()
    }

    pub fn active_provider_id(&self) -> Option<String> {
        lock(&self.inner).active_provider_id.clone()
    }

    /// Resets any idle/warmed driver and clears stale persisted thread handles after a model
    /// provider binding or credential change, preserving conversation history via catch-up bridge.
    pub fn reset_provider_driver(&self) {
        let mut inner = lock(&self.inner);
        let agent = inner.agent.clone();
        inner.session = None;
        inner.sessions.remove(&agent);
        inner.active_provider_id = None;
        if inner.working() {
            self.save(&inner);
            return;
        }
        let had_driver = inner.driver.is_some() || inner.starting;
        if had_driver {
            self.stop_locked(&mut inner);
        }
        let has_messages = inner
            .journal
            .items()
            .iter()
            .any(|it| it.body["kind"] == "message");
        if has_messages {
            inner.needs_catchup = true;
            inner.catchup_since = Some(0);
        }
        self.save(&inner);
        self.publish(&mut inner, &[]);
    }

    pub fn fence(&self) -> u64 {
        lock(&self.inner).fence
    }

    pub fn add_status_note(&self, text: &str) {
        let mut inner = self.whole();
        let note = json!({ "kind": "status", "text": text });
        inner
            .journal
            .put(&format!("note:{}", new_id()), note, None, None);
        self.save(&inner);
        self.publish(&mut inner, &[]);
    }

    /// Clones the chat's journal items without marking it read or starting any driver.
    pub fn peek_items(&self) -> Vec<super::journal::Item> {
        let inner = lock(&self.inner);
        if inner.journal.items().len() <= 4
            && self.folder.join(format!("{}.jsonl", self.id)).is_file()
        {
            let disk = Journal::peek(&self.folder.join(format!("{}.jsonl", self.id)));
            if disk.len() > inner.journal.items().len() {
                return disk;
            }
        }
        inner.journal.items().to_vec()
    }

    pub fn remove_files(&self) {
        let folder = {
            let inner = lock(&self.inner);
            self.effective_folder(&inner)
        };
        let state_dir = self.folder.parent().unwrap_or(&self.folder);
        checkpoints::cleanup_chat(state_dir, &self.id, Path::new(&folder));
        let _ = std::fs::remove_file(self.folder.join(format!("{}.jsonl", self.id)));
    }

    /// The reply to something that changed the chat.
    pub fn did(&self, value: Value) -> Value {
        let inner = lock(&self.inner);
        json!({
            "ok": true, "replayed": false, "fence": inner.fence, "cursor": inner.journal.cursor(),
            "value": value,
        })
    }

    // ---- what the interface sees ----

    fn marker(&self, inner: &Inner) -> Value {
        json!({
            "contract": "agent-session.current-requests.v1",
            "sessionId": self.id,
            "epoch": inner.journal.epoch,
            "publisher": self.backend.runtime.id(),
            "revision": inner.marker.0,
            "owner": format!("{}:{}", self.backend.runtime.id(), inner.fence),
            "version": inner.marker.1,
        })
    }

    fn piece(&self, inner: &Inner, items: Vec<Value>, submissions: Vec<Value>) -> Value {
        json!({
            "type": "batch",
            "sessionId": self.id,
            "batch": {
                "cursor": inner.journal.cursor(),
                "items": items,
                "removedItemIds": [],
                "submissions": submissions,
            },
            "fence": inner.fence,
            "latestTurn": inner.latest_turn(),
            "actionablePromptIds": inner.asks.iter().map(|it| &it.0).collect::<Vec<_>>(),
            "working": inner.working(),
            "hostNow": now(),
        })
    }

    fn send_all(&self, piece: &Value) {
        let mine = |stream: &Stream| {
            stream.method == "agentSession.subscribe"
                && stream.params["sessionId"] == self.id.as_str()
        };
        self.backend.runtime.publish_to(&self.backend, mine, piece);
    }

    /// Shows what changed, with whatever else is new beside the journal.
    fn publish(&self, inner: &mut Inner, extras: &[(&str, Value)]) {
        let items = inner.journal.take_news();
        let news = std::mem::take(&mut inner.news);
        let changed = |it: &&Value| news.iter().any(|id| it["clientMessageId"] == id.as_str());
        let submissions = inner.submissions.iter().filter(changed).cloned().collect();
        let mut piece = self.piece(inner, items, submissions);
        piece["activity"] = inner.activity.clone().unwrap_or(Value::Null);
        for (name, value) in extras {
            piece[*name] = value.clone();
        }
        self.send_all(&piece);
        self.tell_status(inner);
    }

    fn queue_fields(inner: &Inner) -> [(&'static str, Value); 3] {
        let pause = inner
            .queue_pause
            .filter(|_| !inner.queue.is_empty())
            .map_or(Value::Null, |reason| json!({ "reason": reason }));
        let next = if pause.is_null() {
            inner
                .queue
                .first()
                .map(|it| it["messageId"].clone())
                .unwrap_or_default()
        } else {
            Value::Null
        };
        [
            ("queuedMessages", Value::Array(inner.queue.clone())),
            ("queuePause", pause),
            ("nextQueuedMessageId", next),
        ]
    }

    /// Everything a new reader has to know besides the rows.
    fn whole_state(&self, inner: &Inner, piece: &mut Value) {
        for (name, value) in Self::queue_fields(inner) {
            piece[name] = value;
        }
        piece["activity"] = inner.activity.clone().unwrap_or(Value::Null);
        piece["backgroundTasks"] = Value::Null;
        piece["commands"] = json!(inner.commands);
        piece["contextUsage"] = inner.context.clone();
        piece["promptSuggestion"] = Value::Null;
        piece["currentRequests"] = self.marker(inner);
        piece["goal"] = inner
            .goal
            .as_ref()
            .map_or(Value::Null, super::goal::GoalState::to_json);
    }

    pub fn follow(&self, stream: &Stream) {
        let mut inner = self.whole();
        // Others get what is new first, so that everybody stands at the same place.
        self.publish(&mut inner, &[]);
        let cursor = &stream.params["cursor"];
        let mut piece =
            if let Some(items) = inner.journal.since(cursor).filter(|_| cursor.is_object()) {
                self.piece(&inner, items, inner.submissions.clone())
            } else {
                let kind = if cursor.is_object() {
                    "reset"
                } else {
                    "snapshot"
                };
                let mut piece = json!({
                    "type": kind, "sessionId": self.id, "fence": inner.fence, "hostNow": now(),
                    "page": self.read_page(&inner, "tail", &Value::Null, None),
                });
                if kind == "reset" {
                    piece["reset"] = json!("epoch_changed");
                }
                piece
            };
        self.whole_state(&inner, &mut piece);
        self.backend.runtime.begin(&self.backend, stream, &piece);
    }

    fn read_page(
        &self,
        inner: &Inner,
        direction: &str,
        cursor: &Value,
        limit: Option<u64>,
    ) -> Value {
        let mut page = inner.journal.page(direction, cursor, limit);
        if direction == "tail" && page["hasOlder"] == true && !inner.asks.is_empty() {
            let oldest = page["window"]["oldest"]["sequence"].as_u64().unwrap_or(0);
            page["olderPrompts"] = inner
                .asks
                .iter()
                .filter_map(|(id, _)| inner.journal.get(id))
                .filter(|item| item.sequence() < oldest)
                .map(super::journal::Item::publish)
                .collect();
        }
        page["sessionId"] = json!(self.id);
        page["fence"] = json!(inner.fence);
        page["submissions"] = json!(inner.submissions);
        page["latestTurn"] = inner.latest_turn();
        page["hostNow"] = json!(now());
        page["working"] = json!(inner.working());
        page["actionablePromptIds"] = json!(inner.asks.iter().map(|it| &it.0).collect::<Vec<_>>());
        for (name, value) in Self::queue_fields(inner) {
            page[name] = value;
        }
        page
    }

    pub fn page(&self, direction: &str, cursor: &Value, limit: Option<u64>) -> Value {
        self.read_page(&self.whole(), direction, cursor, limit)
    }

    pub fn summary(&self) -> Value {
        self.read_summary(&mut lock(&self.inner))
    }

    fn read_summary(&self, inner: &mut Inner) -> Value {
        let state = inner.state();
        if let Some(state) = state.filter(|it| *it != inner.status.0 || inner.status.1 == 0) {
            inner.status = (
                state,
                if inner.status.1 == 0 {
                    inner.updated
                } else {
                    now()
                },
            );
        }
        let permission = inner
            .options
            .get("permissionMode")
            .unwrap_or("full-access")
            .to_owned();
        let interaction = inner.options.get("interactionMode").unwrap_or("default");
        let mut summary = json!({
            "sessionId": self.id,
            "workspaceId": inner.workspace,
            "agent": inner.agent,
            "status": state,
            "latestPrompt": inner.last_text("user").unwrap_or_default(),
            "runtimePermission": null,
            "permissionMode": permission,
            "interactionMode": interaction,
            "forkedFrom": inner.forked_from,
            "createdAt": inner.created,
            "updatedAt": inner.updated,
            "hasMessages": inner.journal.items().iter().any(|it| it.body["kind"] == "message"),
        });
        if let Some(ws) = &inner.context_workspace {
            summary["contextWorkspace"] = json!(ws);
        }
        if let Some(folder) = &inner.context_folder {
            summary["contextFolder"] = json!(folder);
        }
        if state.is_some() {
            summary["statusStartedAt"] = json!(inner.status.1);
        }
        if inner.driver.is_some() || inner.starting {
            summary["hostExecutionOwned"] = json!(true);
            summary["hostExecutionPhase"] = json!(if inner.ready { "ready" } else { "starting" });
            summary["runtimePermission"] = json!({ "fence": inner.fence, "mode": permission });
            summary["launchPermissionMode"] = json!(permission);
            summary["runningPermissionMode"] = json!(permission);
        }
        if let Some(model) = &inner.model {
            summary["model"] = json!(model);
        }
        if let Some(effort) = inner.options.get("effort").or(inner.effort.as_deref()) {
            summary["effort"] = json!(effort);
        }
        if let Some(name) = &inner.name {
            summary["conversationName"] = json!(name);
            if inner.named {
                summary["conversationNameSource"] = json!("user");
            }
        }
        if let Some(session) = &inner.session {
            summary["providerSession"] = json!({ "key": "session_id", "id": session });
        }
        if let Some(said) = inner.last_text("assistant") {
            summary["lastAssistantMessage"] = json!(said);
        }
        match state {
            Some("working") => {
                if inner.stopping {
                    summary["stopping"] = json!(true);
                }
                if let Some((name, input)) = &inner.tool {
                    summary["toolName"] = json!(name);
                    summary["toolInput"] = json!(input);
                }
            }
            Some("attention") => {
                let asked = inner.asks.first().and_then(|it| inner.journal.get(&it.0));
                if let Some(item) = asked {
                    if item.body["kind"] == "approval" {
                        // What it wants to do, which is not yet what it did last.
                        let detail = item.body["detail"].as_str().unwrap_or_default();
                        let detail: Value = serde_json::from_str(detail).unwrap_or_default();
                        let input = short(&main_input(&detail), 160);
                        summary["awaitsApproval"] =
                            json!({ "tool": item.body["toolName"], "input": input });
                    } else {
                        summary["awaitsBlockingQuestion"] =
                            json!({ "text": item.body["question"] });
                        summary["attentionAsksOnlyQuestions"] = json!(true);
                    }
                }
            }
            Some(_) => {
                if let Some(outcome) = inner.outcome {
                    summary["turnOutcome"] = json!(outcome);
                }
            }
            None => {}
        }
        summary
    }

    fn tell_status(&self, inner: &mut Inner) {
        let piece = json!({ "type": "status", "session": self.read_summary(inner) });
        self.backend
            .runtime
            .publish(&self.backend, "agentSession.subscribeStatus", &piece);
        super::super::steering::chat_status_changed(&self.backend, &self.id, &piece["session"]);
    }

    pub fn publish_status(&self) {
        self.tell_status(&mut lock(&self.inner));
    }

    fn save(&self, inner: &Inner) {
        self.backend.chats.save(&self.id, inner.about());
        self.backend.tabs.touch(&self.backend, &inner.workspace);
    }

    // ---- what the user does ----

    pub fn send(&self, params: &Value) -> Answer {
        let id = params["envelope"]["clientOperationId"]
            .as_str()
            .ok_or("invalid_params")?
            .to_owned();
        let body = &params["body"];
        for (name, value) in params["selection"]
            .as_object()
            .or(params["options"].as_object())
            .into_iter()
            .flatten()
        {
            if let Some(value) = value.as_str() {
                self.set_option(name, value);
            }
        }
        let mut inner = self.acting();
        if let Some(known) = inner
            .submissions
            .iter()
            .find(|it| it["clientMessageId"] == id.as_str())
        {
            return Ok(json!({ "clientMessageId": id, "submission": known }));
        }
        if let Some(plan) = self.prepare_handoff(&mut inner, &id, body, params) {
            drop(inner);
            let new_session = self.backend.chats.spawn_continuation(
                &self.backend,
                &self.id,
                &plan.workspace,
                &plan.agent,
                plan.options,
                &plan.new_title,
                &plan.old_title,
                plan.pct,
                &id,
                params,
                plan.handoff_prompt,
            )?;
            return Ok(json!({
                "clientMessageId": id,
                "submission": plan.submission,
                "continuedInSessionId": new_session,
            }));
        }
        let awaiting_reply = inner
            .driver
            .as_ref()
            .is_some_and(|it| it.awaits_prompt_reply());
        if awaiting_reply {
            let asks = std::mem::take(&mut inner.asks);
            for (item, _) in asks {
                inner.journal.change(&item, |body| {
                    body["resolution"]["state"] = json!("cancelled");
                    body["resolution"]["resolvedAt"] = json!(now());
                    body["resolution"]["cancelCause"] = json!("superseded");
                });
            }
            if let Some(prev) = inner.turn.take() {
                let ended = now();
                inner.journal.change(&prev.item, |body| {
                    body["state"] = json!("completed");
                    body["outcome"] = json!("success");
                    body["completedAt"] = json!(ended);
                    body["durationMs"] = json!(ended.saturating_sub(prev.started));
                });
            }
            inner.touch_marker();
            let marker = self.marker(&inner);
            self.publish(&mut inner, &[("currentRequests", marker)]);
            let submission = self.hand_over(&mut inner, &id, body, params);
            return Ok(json!({ "clientMessageId": id, "submission": submission }));
        }
        let steers = inner
            .driver
            .as_ref()
            .map_or_else(|| agent_steers(&inner.agent), |it| it.steers());
        let delivery = params["delivery"].as_str();
        if inner.working() {
            if delivery == Some("steer") && !steers {
                // One-step interrupt & immediate send for ACP agents without mid-turn injection.
                self.interrupt_and_queue_first(inner, &id, body);
                let queued = json!({
                    "messageId": id,
                    "position": 0,
                    "state": "waiting",
                    "steering": true,
                });
                return Ok(json!({ "clientMessageId": id, "queued": queued }));
            }
            let later = delivery == Some("queue-if-active") || !steers;
            if later {
                let position = inner.queue.len();
                inner.queue.push(json!({
                    "messageId": id, "position": position, "body": body, "state": "waiting",
                }));
                let fields = Self::queue_fields(&inner);
                self.publish(&mut inner, &fields);
                let queued = json!({ "messageId": id, "position": position, "state": "waiting" });
                return Ok(json!({ "clientMessageId": id, "queued": queued }));
            }
        }
        // An explicit message also works as a free-form reply. Do not invalidate cards
        // for a queued message or when submitting another question through its own card.
        inner.dismiss_async();
        let submission = self.hand_over(&mut inner, &id, body, params);
        Ok(json!({ "clientMessageId": id, "submission": submission }))
    }

    /// Places a message at the front of the queue and interrupts the active non-steering turn
    /// so `next_in_queue` dispatches it immediately once the cancelled turn finishes.
    fn interrupt_and_queue_first(&self, mut inner: MutexGuard<'_, Inner>, id: &str, body: &Value) {
        inner.queue_pause = None;
        inner.queue.insert(
            0,
            json!({
                "messageId": id,
                "position": 0,
                "body": body,
                "state": "waiting",
            }),
        );
        for (position, card) in inner.queue.iter_mut().enumerate() {
            card["position"] = json!(position);
        }
        let fence = inner.fence;
        let turn = inner.turn.as_ref().map(|it| it.id.clone());
        let driver = inner.driver.clone();
        if driver.is_some() {
            inner.stopping = true;
        }
        let fields = Self::queue_fields(&inner);
        self.publish(&mut inner, &fields);
        drop(inner);
        if let Some(driver) = driver {
            driver.interrupt();
            self.schedule_force_stop(fence, turn);
        }
    }

    /// Puts a message in the journal and gives it to the agent.
    fn hand_over(&self, inner: &mut Inner, id: &str, body: &Value, params: &Value) -> Value {
        let (text, images) = contents(body);
        let item = user_item(id);
        let is_steer = inner.turn.is_some();
        let active_turn_item = inner.turn.as_ref().map(|t| t.item.clone());
        let mut shown = body.clone();
        shown["typedBy"] = json!({ "by": "host" });
        if is_steer {
            shown["via"] = json!("steer");
        }
        inner
            .journal
            .put(&item, shown, active_turn_item.as_deref(), None);
        inner.updated = now();
        if inner.name.is_none() {
            let name = short(&text, LONGEST_NAME);
            inner.name = (!name.is_empty()).then_some(name);
        }
        let mut submission = json!({
            "clientMessageId": id,
            "fence": inner.fence,
            "payloadFingerprint": params["envelope"]["payloadFingerprint"].as_str().unwrap_or_default(),
            "dispatchState": "pending",
            "providerItemId": null,
            "reason": null,
            "submittedAt": now(),
            "resolvedAt": null,
            "submittedSequence": inner.journal.head,
            "acceptedSequence": inner.journal.head,
            "handoverRecorded": true,
            "handedOverAt": now(),
            "origin": "client",
            "source": { "kind": "user" },
        });
        if let Some(turn_item) = &active_turn_item {
            submission["answeredInTurn"] = json!({ "turnItemId": turn_item, "via": "steer" });
        }
        inner.submissions.push(submission.clone());
        inner.news.push(id.to_owned());
        if inner.turn.is_none() {
            self.begin_turn_with_checkpoint(inner, Some(&item));
        }
        inner.outbox.push(Message {
            id: id.into(),
            text,
            images,
            steers: is_steer,
        });
        self.save(inner);
        self.publish(inner, &[]);
        self.go_on(inner);
        submission
    }

    /// Prepares redirecting a new message in an over-threshold chat to a fresh chat tab.
    fn prepare_handoff(
        &self,
        inner: &mut Inner,
        id: &str,
        body: &Value,
        params: &Value,
    ) -> Option<HandoffPlan> {
        if !inner.quiet() || inner.handed_off {
            return None;
        }
        let tab = format!("structured-agent-session-{}", self.id);
        self.backend.layout.tab(&inner.workspace, &tab)?;
        let pct = super::overflow::should_handoff(&self.backend, &inner.agent, &inner.context)?;
        let (user_text, _) = contents(body);
        let new_title = super::overflow::continuation_title(inner.name.as_deref(), &user_text);
        let old_title = inner.name.clone().unwrap_or_else(|| "上一会话".to_owned());
        let workspace_folder = self
            .backend
            .workspace_folder(&inner.workspace)
            .unwrap_or_default();
        let handoff_prompt = super::overflow::build_handoff_prompt(
            &inner.agent,
            inner.name.as_deref(),
            &workspace_folder,
            inner.journal.items(),
            &user_text,
        );
        let workspace = inner.workspace.clone();
        let agent = inner.agent.clone();
        let options = json!(inner.options.0);

        inner.handed_off = true;
        let settled_at = now();
        let submission = json!({
            "clientMessageId": id,
            "fence": inner.fence,
            "payloadFingerprint": params["envelope"]["payloadFingerprint"].as_str().unwrap_or_default(),
            "dispatchState": "accepted",
            "providerItemId": null,
            "reason": null,
            "submittedAt": settled_at,
            "resolvedAt": settled_at,
            "submittedSequence": inner.journal.head,
            "acceptedSequence": inner.journal.head,
            "handoverRecorded": true,
            "handedOverAt": settled_at,
            "origin": "client",
            "source": { "kind": "user" },
        });
        inner.submissions.push(submission.clone());
        inner.news.push(id.to_owned());
        let note = json!({
            "kind": "status",
            "text": format!("上下文已达 {pct}%，已自动在新会话「{new_title}」中继续"),
        });
        inner
            .journal
            .put(&format!("note:{}", new_id()), note, None, None);
        self.stop_locked(inner);
        self.save(inner);
        self.publish(inner, &[]);
        Some(HandoffPlan {
            workspace,
            agent,
            options,
            new_title,
            old_title,
            pct,
            handoff_prompt,
            submission,
        })
    }

    /// Seeds a newly spawned continuation chat with the user's clean bubble and prior context prompt.
    pub fn accept_handoff(
        &self,
        id: &str,
        params: &Value,
        handoff_prompt: String,
        old_title: &str,
        pct: u64,
    ) {
        let mut inner = self.acting();
        let body = &params["body"];
        let (_, images) = contents(body);
        let note = json!({
            "kind": "status",
            "text": format!("已从上一会话「{old_title}」（上下文 {pct}%）自动交接继续"),
        });
        inner
            .journal
            .put(&format!("note:{}", new_id()), note, None, None);
        let item = user_item(id);
        let mut shown = body.clone();
        shown["typedBy"] = json!({ "by": "host" });
        inner.journal.put(&item, shown, None, None);
        inner.updated = now();
        let submission = json!({
            "clientMessageId": id,
            "fence": inner.fence,
            "payloadFingerprint": params["envelope"]["payloadFingerprint"].as_str().unwrap_or_default(),
            "dispatchState": "pending",
            "providerItemId": null,
            "reason": null,
            "submittedAt": now(),
            "resolvedAt": null,
            "submittedSequence": inner.journal.head,
            "acceptedSequence": inner.journal.head,
            "handoverRecorded": true,
            "handedOverAt": now(),
            "origin": "client",
            "source": { "kind": "user" },
        });
        inner.submissions.push(submission);
        inner.news.push(id.to_owned());
        self.begin_turn_with_checkpoint(&mut inner, Some(&item));
        inner.outbox.push(Message {
            id: id.into(),
            text: handoff_prompt,
            images,
            steers: false,
        });
        self.save(&inner);
        self.publish(&mut inner, &[]);
        self.go_on(&mut inner);
    }

    /// Publishes a gentle activity notice when a model turn produces no stream events for a long time.
    pub fn check_stall(&self) {
        let mut inner = lock(&self.inner);
        let Some((turn_item, turn_id)) =
            inner.turn.as_ref().map(|t| (t.item.clone(), t.id.clone()))
        else {
            return;
        };
        if !inner.asks.is_empty() {
            return;
        }
        if inner
            .activity
            .as_ref()
            .is_some_and(|act| !act["retry"].is_null())
        {
            return;
        }
        let tool_running = inner
            .journal
            .items()
            .iter()
            .rev()
            .take_while(|it| it.id != turn_item)
            .any(|it| it.body["kind"] == "tool-call" && it.body["state"] == "running");
        if tool_running {
            return;
        }
        let elapsed = inner.active.elapsed();
        if elapsed < STALL_AFTER {
            return;
        }
        let bucket = (elapsed.as_secs() / STALL_STEP) * STALL_STEP;
        if bucket == inner.stalled_bucket {
            return;
        }
        inner.stalled_bucket = bucket;
        let mut act = super::activity::stall_notice(bucket);
        act["turnId"] = json!(turn_id);
        inner.activity = Some(act.clone());
        self.publish(&mut inner, &[("activity", act)]);
    }

    fn begin_turn_with_checkpoint(&self, inner: &mut Inner, user: Option<&str>) {
        inner.begin_turn(user);
        if inner.compacting {
            return;
        }
        let folder = self.effective_folder(inner);
        if folder.is_empty() {
            return;
        }
        let Some(turn) = inner.turn.as_mut() else {
            return;
        };
        let slot = Arc::new(PreSlot::default());
        turn.pre = Some(Arc::clone(&slot));
        let state_dir = self.folder.parent().unwrap_or(&self.folder).to_owned();
        let chat_id = self.id.clone();
        let turn_id = turn.id.clone();
        std::thread::spawn(move || {
            let snap =
                checkpoints::capture(&state_dir, &chat_id, &turn_id, "pre", Path::new(&folder));
            slot.set(snap);
        });
    }

    fn effective_folder(&self, inner: &Inner) -> String {
        let existing_local = |folder: String| -> Option<String> {
            let p = Path::new(&folder);
            if p.is_dir() {
                return Some(folder);
            }
            None
        };
        let resolve_ws = |ws: &str| -> Option<String> {
            let folder = self.backend.workspace_folder(ws)?;
            if Path::new(&folder).is_dir() {
                return Some(folder);
            }
            // If a local folder repo (such as built-in `Home`) was re-anchored on another machine,
            // follow the repo's healed path instead of spawning inside a stale `/Users/<other>/...`.
            if let Some((repo_id, _)) = ws.split_once("::") {
                if let Ok(repo) = self.backend.projects.repo(repo_id) {
                    if repo["connectionId"].is_null() && repo["kind"] == "folder" {
                        if let Some(healed) =
                            repo["path"].as_str().filter(|p| Path::new(p).is_dir())
                        {
                            return Some(healed.to_owned());
                        }
                    }
                }
            }
            Some(folder)
        };
        if let Some(folder) = inner
            .context_folder
            .as_deref()
            .filter(|s| !s.is_empty())
            .and_then(|s| existing_local(s.to_owned()))
        {
            return folder;
        }
        if let Some(ws) = inner.context_workspace.as_deref().filter(|s| !s.is_empty()) {
            if let Some(folder) = resolve_ws(ws) {
                if Path::new(&folder).is_dir() {
                    return folder;
                }
            }
        }
        if inner.workspace != super::GLOBAL_WORKSPACE {
            if let Some(folder) = resolve_ws(&inner.workspace) {
                return folder;
            }
        }
        let dir = self.backend.data.join("global-chat-home");
        let _ = std::fs::create_dir_all(&dir);
        dir.to_string_lossy().into_owned()
    }

    /// Gives waiting messages to the program, and starts it if there is none.
    fn go_on(&self, inner: &mut Inner) {
        let Some(driver) = inner.driver.clone() else {
            if !inner.outbox.is_empty() {
                self.launch(inner);
            }
            return;
        };
        let mut taken = false;
        let mut catchup = std::mem::take(&mut inner.needs_catchup);
        let since = inner.catchup_since.take();
        for mut message in std::mem::take(&mut inner.outbox) {
            if catchup {
                catchup = false;
                let folder = self.effective_folder(inner);
                let exclude = user_item(&message.id);
                let since_seq = since.unwrap_or(0);
                let extra_images = super::overflow::collect_unseen_images(
                    inner.journal.items(),
                    since_seq,
                    Some(&exclude),
                );
                for img in extra_images {
                    if !message.images.iter().any(|existing| existing == &img) {
                        message.images.push(img);
                    }
                }
                message.text = super::overflow::build_cross_provider_prompt(
                    inner.name.as_deref(),
                    &folder,
                    inner.journal.items(),
                    since_seq,
                    Some(&exclude),
                    &message.text,
                );
            }
            inner.used = true;
            if driver.send(&message) {
                inner.taken(&message.id);
                taken = true;
            }
        }
        if taken {
            self.publish(inner, &[]);
        }
    }

    /// Starts the agent before there is anything to send, so the first answer does not wait for it.
    pub fn warm(&self) {
        let mut inner = self.acting();
        if inner.driver.is_none() && !inner.starting {
            self.launch(&mut inner);
        }
    }

    /// Gives back what nobody needs for now: the agent once it had nothing to do for `limit`, and then
    /// the journal, about which it says true. The next message starts the agent again where it was.
    pub fn rest(&self, limit: Option<Duration>) -> bool {
        let (idle, used, active) = {
            let inner = lock(&self.inner);
            (inner.idle(limit), inner.used, inner.active)
        };
        if let Some(driver) = idle {
            // What it does by itself would end with it. After that it gets the whole time again.
            let busy = used && driver.busy();
            let mut inner = lock(&self.inner);
            if busy {
                inner.active = Instant::now();
            } else if inner.active == active && inner.idle(limit).is_some() {
                self.stop_locked(&mut inner);
                if inner.state().is_none() {
                    // It keeps no conversation without a message.
                    inner.session = None;
                    self.save(&inner);
                }
                self.publish(&mut inner, &[]);
            }
            return false;
        }
        let mut inner = lock(&self.inner);
        let unread = limit.map_or(UNREAD, |it| it.min(UNREAD));
        let read = inner.read.is_some_and(|it| it.elapsed() < unread);
        inner.driver.is_none() && inner.quiet() && !read && inner.journal.rest()
    }

    /// Ends the agent whatever it does. False when there was none.
    pub fn halt(&self) -> bool {
        let mut inner = lock(&self.inner);
        if inner.driver.is_none() && !inner.starting {
            return false;
        }
        self.stop_locked(&mut inner);
        self.publish(&mut inner, &[]);
        true
    }

    fn launch(&self, inner: &mut Inner) {
        if inner.starting {
            return;
        }
        inner.starting = true;
        inner.ready = false;
        inner.used = false;
        inner.fence += 1;
        inner.touch_marker();
        let marker = self.marker(inner);
        self.publish(inner, &[("currentRequests", marker)]);
        let Some(own) = self.own.upgrade() else {
            return;
        };
        std::thread::spawn(move || own.start());
    }

    fn start(&self) {
        let (agent, folder, mut options, session, fence) = {
            let inner = lock(&self.inner);
            let folder = self.effective_folder(&inner);
            (
                inner.agent.clone(),
                folder,
                inner.options.clone(),
                inner.session.clone(),
                inner.fence,
            )
        };
        let instructions: Option<String> = None;
        let servers: Vec<Value> = Vec::new();
        let program =
            super::super::installed::own_for_model(&self.backend, &agent, options.get("model"));
        let active_provider_id = program.provider_id.clone();
        let own = self.own.clone();
        let hear: Hear = Arc::new(move |said: Said| {
            if let Some(chat) = own.upgrade() {
                chat.hear(fence, said);
            }
        });
        let begin = |options: &Options, resume: Option<&str>| {
            driver::start(&Start {
                agent: &agent,
                own: &program,
                folder: &folder,
                options,
                instructions: instructions.as_deref(),
                servers: &servers,
                resume,
                hear: Arc::clone(&hear),
            })
        };
        let mut started = begin(&options, session.as_deref());
        let forgotten = started.as_ref().is_err_and(|it| driver::is_forgotten(it));
        if forgotten {
            started = begin(&options, None);
        }
        let mut inner = loop {
            let inner = self.acting();
            if inner.fence != fence {
                // Stopped meanwhile, and perhaps started anew.
                if let Ok(driver) = started {
                    driver.stop();
                }
                return;
            }
            let Some(driver) = started.as_ref().ok().filter(|_| inner.options != options) else {
                break inner;
            };
            // Chosen while it started. It may answer at once, which needs the lock.
            let before = std::mem::replace(&mut options, inner.options.clone());
            drop(inner);
            for name in before.changed(&options) {
                driver.set(&name, &options);
            }
        };
        inner.starting = false;
        match started {
            Ok(driver) => {
                if forgotten && inner.last_text("assistant").is_some() {
                    let note = json!({ "kind": "status", "text": "智能体那边已经没有之前的对话，从这里重新开始" });
                    let id = format!("note:{}", new_id());
                    inner.journal.put(&id, note, None, None);
                }
                inner.driver = Some(driver);
                inner.active_provider_id = active_provider_id;
                self.go_on(&mut inner);
                self.publish(&mut inner, &[]);
            }
            Err(error) => {
                inner.active_provider_id = None;
                inner.outbox.clear();
                self.end_turn(&mut inner, "failure", Some(&error), None);
            }
        }
    }

    pub fn cancel(&self, params: &Value) -> Value {
        let mut inner = self.acting();
        if params["scope"] == "background-tasks" && !inner.working() {
            let had_driver = inner.driver.is_some() || inner.starting;
            if had_driver {
                self.force_stop_locked(&mut inner);
            }
            return json!({ "turnId": params["turnId"], "cancelled": had_driver });
        }
        if let Some(cancel) = inner.goal_cancel.take() {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(goal) = inner.goal.as_mut().filter(|g| g.enabled) {
            goal.enabled = false;
            goal.status = "paused".into();
            goal.updated_at = now();
            let g_val = goal.to_json();
            self.save(&inner);
            self.publish(&mut inner, &[("goal", g_val)]);
        }
        let turn = inner.turn.as_ref().map(|it| it.id.clone());
        let cancelled = turn.is_some() || inner.starting || inner.stopping;
        if !inner.queue.is_empty() {
            inner.queue_pause = Some("stopped");
        }
        if inner.stopping {
            // A second Stop insists immediately instead of waiting out the grace timer.
            self.force_stop_locked(&mut inner);
            return json!({ "turnId": params["turnId"], "cancelled": true });
        }
        if let Some(driver) = inner.driver.clone() {
            if inner.working() {
                inner.stopping = true;
                let fence = inner.fence;
                let fields = Self::queue_fields(&inner);
                self.publish(&mut inner, &fields);
                drop(inner);
                // It may answer at once, which needs the lock.
                driver.interrupt();
                self.schedule_force_stop(fence, turn);
            } else {
                let fields = Self::queue_fields(&inner);
                self.publish(&mut inner, &fields);
                drop(inner);
                driver.interrupt();
            }
        } else if inner.starting || inner.working() {
            self.force_stop_locked(&mut inner);
        }
        json!({ "turnId": params["turnId"], "cancelled": cancelled })
    }

    fn schedule_force_stop(&self, fence: u64, turn_id: Option<String>) {
        let own = self.own.clone();
        std::thread::spawn(move || {
            std::thread::sleep(STOP_GRACE);
            if let Some(chat) = own.upgrade() {
                chat.enforce_stop(fence, turn_id.as_deref());
            }
        });
    }

    fn enforce_stop(&self, fence: u64, turn_id: Option<&str>) {
        let mut inner = lock(&self.inner);
        if inner.fence != fence {
            return;
        }
        let still_stuck = match (turn_id, inner.turn.as_ref()) {
            (Some(wanted), Some(current)) => current.id == wanted,
            (None, _) => inner.stopping || inner.working(),
            _ => false,
        };
        if !still_stuck {
            return;
        }
        self.force_stop_locked(&mut inner);
        self.next_in_queue(&mut inner);
    }

    fn force_stop_locked(&self, inner: &mut Inner) {
        let loses_memory = inner.driver.as_ref().is_some_and(|d| !d.resumes());
        if loses_memory && inner.last_text("user").is_some() {
            inner.needs_catchup = true;
            inner.session = None;
            self.save(inner);
        }
        self.stop_locked(inner);
        let fields = Self::queue_fields(inner);
        self.publish(inner, &fields);
    }

    /// Settles an approval or a question once. Returns what the driver calls it.
    fn resolve(
        &self,
        inner: &mut Inner,
        item: &str,
        change: impl FnOnce(&mut Value),
    ) -> Result<(String, Value), String> {
        let at = inner
            .asks
            .iter()
            .position(|it| it.0 == item)
            .ok_or("prompt_already_resolved")?;
        let (_, key) = inner.asks.remove(at);
        inner.journal.change(item, |body| {
            let resolution = &mut body["resolution"];
            resolution["state"] = json!("resolved");
            resolution["resolvedBy"] = json!("desktop-renderer");
            resolution["resolvedAt"] = json!(now());
            resolution["resolvedByDevice"] = json!({ "kind": "current" });
            change(resolution);
        });
        inner.touch_marker();
        let marker = self.marker(inner);
        let settled = inner
            .journal
            .get(item)
            .map(super::journal::Item::publish)
            .unwrap_or_default();
        self.publish(inner, &[("currentRequests", marker)]);
        let value = json!({
            "itemId": item, "revision": settled["revision"], "resolution": settled["body"]["resolution"],
        });
        Ok((key, value))
    }

    pub fn decide(&self, item: &str, option: &str, words: Option<&str>) -> Answer {
        let exits_plan = {
            let inner = lock(&self.inner);
            inner.options.get("interactionMode") == Some("plan")
                && inner
                    .journal
                    .get(item)
                    .is_some_and(|it| approval_exits_plan(&it.body, option))
        };
        if exits_plan {
            self.set_option("interactionMode", "default");
        }
        let mut inner = self.acting();
        if !inner
            .journal
            .get(item)
            .is_some_and(|it| it.body["kind"] == "approval")
        {
            return Err("prompt_already_resolved".into());
        }
        let driver = inner.driver.clone().ok_or("The agent has ended")?;
        let (key, value) = self.resolve(&mut inner, item, |resolution| {
            resolution["selectedOptionId"] = json!(option);
            if let Some(words) = words {
                resolution["feedback"] = json!(words);
            }
        })?;
        drop(inner);
        driver.decide(&key, option, words);
        Ok(value)
    }

    pub fn reply(&self, item: &str, answers: &[Value]) -> Answer {
        let mut inner = self.acting();
        let prompt = inner
            .journal
            .get(item)
            .filter(|it| {
                it.body["kind"] == "question" && it.body["resolution"]["state"] == "pending"
            })
            .ok_or("prompt_already_resolved")?;
        let follow_up = if prompt.body["delivery"] == "async" {
            let questions = prompt.body["questions"]
                .as_array()
                .ok_or("invalid_params")?;
            if !valid_reply(questions, answers) {
                return Err("invalid_params".into());
            }
            Some(driver::format_question_reply(questions, answers))
        } else {
            None
        };
        let driver = inner.driver.clone();
        if follow_up.is_none() && driver.is_none() {
            return Err("The agent has ended".into());
        }
        let (key, value) = self.resolve(&mut inner, item, |resolution| {
            resolution["selectedOptionId"] = answers
                .first()
                .map(|it| it["optionIds"][0].clone())
                .unwrap_or_default();
            resolution["answers"] = json!(answers);
            resolution["delivered"] = json!(true);
        })?;
        if let Some(text) = follow_up {
            // Normal handover steers an active turn or resumes the thread after completion.
            // A skipped non-blocking prompt needs no message and must not start a new turn.
            if !answers.is_empty() {
                self.hand_over(&mut inner, &new_id(), &message("user", &text), &Value::Null);
            }
        } else if let Some(driver) = driver {
            drop(inner);
            driver.reply(&key, answers);
        }
        Ok(value)
    }

    pub fn set_option(&self, name: &str, value: &str) -> Value {
        let mut inner = self.acting();
        let changed = inner.options.get(name) != Some(value).filter(|it| !it.is_empty());
        if changed {
            if value.is_empty() {
                inner.options.0.shift_remove(name);
            } else {
                inner.options.0.insert(name.into(), json!(value));
            }
            let mut provider_changed = false;
            let mut effort_changed = false;
            let agent_name = inner.agent.clone();
            if name == "model" {
                inner.model = (!value.is_empty()).then(|| value.into());
                // Clamp or clear stale effort (from either `options["effort"]` or live `inner.effort`)
                // whenever the newly chosen model has different or zero effort tiers.
                if !value.is_empty() {
                    let catalog_models = self
                        .backend
                        .model_providers
                        .catalog_models_for(&self.backend, &inner.agent)
                        .or_else(|| {
                            self.backend.chats.models.peek(&inner.agent)["models"]
                                .as_array()
                                .cloned()
                        })
                        .unwrap_or_default();
                    if let Some(m) = super::models::find_model(&catalog_models, value) {
                        let prev_effort = inner
                            .options
                            .get("effort")
                            .map(ToOwned::to_owned)
                            .or_else(|| inner.effort.clone());
                        let efforts = m["efforts"].as_array();
                        match efforts {
                            Some(list) if list.is_empty() => {
                                let removed_opt = inner.options.0.shift_remove("effort").is_some();
                                let removed_live = inner.effort.take().is_some();
                                effort_changed = removed_opt || removed_live;
                            }
                            Some(list) => {
                                if let Some(cur_e) = prev_effort {
                                    if !list.iter().any(|e| e["value"] == cur_e.as_str()) {
                                        if let Some(fb) =
                                            super::models::resolve_effort_for_model(m, Some(&cur_e))
                                        {
                                            inner.options.0.insert("effort".into(), json!(fb));
                                        } else {
                                            inner.options.0.shift_remove("effort");
                                        }
                                        inner.effort = None;
                                        effort_changed = true;
                                    }
                                }
                            }
                            None => {}
                        }
                    }
                }
                let resolved_pid = self
                    .backend
                    .model_providers
                    .resolve_for(
                        &self.backend,
                        &inner.agent,
                        (!value.is_empty()).then_some(value),
                    )
                    .map(|b| b.id);
                if (inner.driver.is_some() || inner.starting)
                    && inner.active_provider_id != resolved_pid
                {
                    provider_changed = true;
                }
            }
            self.save(&inner);
            let (driver, options) = (inner.driver.clone(), inner.options.clone());
            self.tell_status(&mut inner);
            drop(inner);
            if provider_changed {
                self.reset_provider_driver();
            } else if let Some(driver) = driver {
                let kept = driver.set(name, &options);
                if !kept && name == "model" {
                    // Only a program that was started later knows this model, and so does the next one.
                    self.rest(Some(Duration::ZERO));
                } else if kept
                    && name == "model"
                    && effort_changed
                    && matches!(agent_name.as_str(), "claude" | "codex")
                {
                    let _ = driver.set("effort", &options);
                }
            }
        }
        json!({ "key": name, "value": value })
    }

    /// Switches model (and optionally provider/effort) in place inside the same chat conversation.
    pub fn switch_model(&self, agent: &str, model: Option<&str>, effort: Option<&str>) -> Answer {
        let agent = agent.trim();
        if agent.is_empty() {
            return Err("invalid_params".into());
        }
        let model_opt = model.map(str::trim).filter(|s| !s.is_empty());
        let effort_opt = effort.map(str::trim).filter(|s| !s.is_empty());

        let same_agent = {
            let inner = lock(&self.inner);
            if inner.working() {
                return Err("turn_active".into());
            }
            if inner.agent == agent {
                Some(
                    inner
                        .options
                        .get("permissionMode")
                        .unwrap_or("full-access")
                        .to_owned(),
                )
            } else {
                None
            }
        };
        if let Some(cur_perm) = same_agent {
            if let Some(m) = model_opt {
                self.set_option("model", m);
            }
            if let Some(e) = effort_opt {
                self.set_option("effort", e);
            }
            return Ok(json!({
                "agent": agent,
                "model": model_opt,
                "switchedAgent": false,
                "permissionMode": cur_perm,
                "permissionDowngraded": false,
            }));
        }

        let (workspace, next_perm, downgraded) = {
            let mut inner = self.acting();
            if inner.working() {
                return Err("turn_active".into());
            }
            let old_agent = inner.agent.clone();
            if let Some(old_session) = inner.session.take() {
                inner.sessions.insert(old_agent.clone(), old_session);
            }
            let has_messages = inner
                .journal
                .items()
                .iter()
                .any(|it| it.body["kind"] == "message");
            if has_messages {
                let head = inner.journal.head;
                inner.last_synced.insert(old_agent, head);
            }
            self.stop_locked(&mut inner);
            inner.dismiss_async();

            inner.agent = agent.to_owned();
            inner.session = inner.sessions.get(agent).cloned();
            inner.model = model_opt.map(ToOwned::to_owned);
            inner.effort = None;
            inner.commands = None;
            inner.context = Value::Null;

            // Update options for the target provider without leaking incompatible fields.
            if let Some(m) = model_opt {
                inner.options.0.insert("model".into(), json!(m));
            } else {
                inner.options.0.shift_remove("model");
            }
            if let Some(e) = effort_opt {
                inner.options.0.insert("effort".into(), json!(e));
            } else {
                inner.options.0.shift_remove("effort");
            }
            inner.options.0.shift_remove("fastMode");
            let cur_perm = inner
                .options
                .get("permissionMode")
                .unwrap_or("full-access")
                .to_owned();
            let (next_perm, downgraded) = safe_switched_permission(agent, &cur_perm);
            if downgraded {
                inner
                    .options
                    .0
                    .insert("permissionMode".into(), json!(next_perm));
                let note = json!({
                    "kind": "status",
                    "text": format!(
                        "{agent} 不支持「{}」权限档位，已安全切换为「{}」",
                        permission_label(&cur_perm),
                        permission_label(next_perm),
                    ),
                });
                inner
                    .journal
                    .put(&format!("note:{}", new_id()), note, None, None);
            }

            let synced = inner.last_synced.get(agent).copied().unwrap_or(0);
            let has_unseen = inner
                .journal
                .items()
                .iter()
                .any(|it| it.body["kind"] == "message" && it.sequence() > synced);
            inner.needs_catchup = has_unseen;
            inner.catchup_since = has_unseen.then_some(synced);

            self.save(&inner);
            let ws = inner.workspace.clone();
            self.publish(
                &mut inner,
                &[("contextUsage", Value::Null), ("commands", Value::Null)],
            );
            (ws, next_perm, downgraded)
        };

        if workspace != super::GLOBAL_WORKSPACE {
            self.backend.layout.set_chat_agent(
                &self.backend,
                &workspace,
                &format!("structured-agent-session-{}", self.id),
                agent,
            );
        }
        self.warm();
        Ok(json!({
            "agent": agent,
            "model": model_opt,
            "switchedAgent": true,
            "permissionMode": next_perm,
            "permissionDowngraded": downgraded,
        }))
    }

    /// Binds, changes, or clears the working project/folder context of a chat.
    pub fn set_context(&self, workspace_id: Option<&str>, folder_path: Option<&str>) -> Answer {
        let ws = workspace_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let fp = folder_path
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let mut inner = self.acting();
        if inner.working() {
            return Err("turn_active".into());
        }
        if inner.context_workspace == ws && inner.context_folder == fp {
            return Ok(json!({
                "changed": false,
                "contextWorkspace": inner.context_workspace,
                "contextFolder": inner.context_folder,
            }));
        }
        inner.context_workspace = ws.clone();
        inner.context_folder = fp.clone();
        self.stop_locked(&mut inner);
        // Provider CLI sessions lock their working directory on startup; start fresh in the new
        // directory while preserving the entire chat history via a transparent bridge.
        inner.session = None;
        inner.sessions.clear();
        inner.last_synced.clear();
        let has_messages = inner
            .journal
            .items()
            .iter()
            .any(|it| it.body["kind"] == "message");
        inner.needs_catchup = has_messages;
        inner.catchup_since = has_messages.then_some(0);
        self.save(&inner);
        self.publish(&mut inner, &[]);
        drop(inner);
        self.warm();
        Ok(json!({
            "changed": true,
            "contextWorkspace": ws,
            "contextFolder": fp,
        }))
    }

    /// Promotes a standalone global chat into a managed workspace (or moves between workspaces).
    /// Keeps the live agent process running uninterrupted when the underlying working directory
    /// stays identical.
    pub fn move_to_workspace(&self, workspace_id: &str) -> Answer {
        let ws = workspace_id.trim();
        if ws.is_empty() || ws == super::GLOBAL_WORKSPACE {
            return Err("invalid_workspace".into());
        }
        let Some(target_folder) = self.backend.workspace_folder(ws) else {
            return Err("workspace_not_found".into());
        };
        let mut inner = self.acting();
        if inner.workspace == ws
            && inner.context_workspace.is_none()
            && inner.context_folder.is_none()
        {
            return Ok(json!({
                "moved": false,
                "workspaceId": ws,
                "sessionId": self.id,
                "agent": inner.agent,
            }));
        }
        let old_folder = self.effective_folder(&inner);
        let folder_changed = old_folder != target_folder;
        if folder_changed && inner.working() {
            return Err("turn_active".into());
        }
        let old_workspace = inner.workspace.clone();
        inner.workspace = ws.to_owned();
        inner.context_workspace = None;
        inner.context_folder = None;
        if folder_changed {
            self.stop_locked(&mut inner);
            inner.session = None;
            inner.sessions.clear();
            inner.last_synced.clear();
            let has_messages = inner
                .journal
                .items()
                .iter()
                .any(|it| it.body["kind"] == "message");
            inner.needs_catchup = has_messages;
            inner.catchup_since = has_messages.then_some(0);
        }
        let agent = inner.agent.clone();
        self.save(&inner);
        if old_workspace != ws {
            self.backend.tabs.touch(&self.backend, &old_workspace);
        }
        self.tell_status(&mut inner);
        self.publish(&mut inner, &[]);
        drop(inner);
        if folder_changed {
            self.warm();
        }
        Ok(json!({
            "moved": true,
            "workspaceId": ws,
            "sessionId": self.id,
            "agent": agent,
            "keptDriver": !folder_changed,
        }))
    }

    pub fn rename(&self, name: Option<&str>) {
        let mut inner = lock(&self.inner);
        let name = name.map(str::trim).filter(|it| !it.is_empty());
        inner.named = name.is_some();
        inner.name = name.map(Into::into).or_else(|| inner.name.take());
        self.save(&inner);
        self.tell_status(&mut inner);
        let named = json!({
            "type": "snapshot", "sessions": [], "namingActiveSessionIds": [],
            "conversationNames": [{
                "sessionId": self.id, "conversationName": inner.name, "agent": inner.agent,
                "forkedFrom": inner.forked_from, "conversationNameSource": "user",
            }],
        });
        self.backend
            .runtime
            .publish(&self.backend, "agentSession.subscribeStatus", &named);
    }

    pub fn command(&self, command: &str, instructions: &str) -> Answer {
        let mut inner = self.acting();
        if inner.working() {
            return Err("turn_active".into());
        }
        match command {
            "compact" => {
                let driver = inner.driver.clone().ok_or("The agent is not running")?;
                inner.begin_turn(None);
                self.publish(&mut inner, &[]);
                drop(inner);
                if !driver.compact(instructions) {
                    self.end_turn(
                        &mut self.acting(),
                        "failure",
                        Some("This agent cannot do that."),
                        None,
                    );
                }
            }
            "clear" => {
                // The agent forgets; what was said stays to be read.
                self.stop_locked(&mut inner);
                inner.session = None;
                inner.sessions.clear();
                inner.last_synced.clear();
                inner.catchup_since = None;
                inner.context = Value::Null;
                inner.activity = None;
                inner.stopping = false;
                inner.queue_pause = None;
                inner.needs_catchup = false;
                inner.compacting = false;
                inner.handed_off = false;
                let note = json!({ "kind": "status", "text": "上下文已清空", "presentation": "context-cleared" });
                inner
                    .journal
                    .put(&format!("note:{}", new_id()), note, None, None);
                self.save(&inner);
                self.publish(
                    &mut inner,
                    &[("contextUsage", Value::Null), ("activity", Value::Null)],
                );
                drop(inner);
                self.warm();
            }
            _ => return Err("invalid_params".into()),
        }
        Ok(json!({ "command": command, "state": "completed" }))
    }

    pub fn queue(&self, method: &str, params: &Value) -> Answer {
        let id = params["messageId"].as_str().unwrap_or_default();
        let mut inner = self.acting();
        let at = inner.queue.iter().position(|it| it["messageId"] == id);
        let value = match (method, at) {
            ("queuedMessageDelete", Some(at)) => {
                inner.queue.remove(at);
                if inner.queue.is_empty() {
                    inner.queue_pause = None;
                }
                json!({ "deleted": true, "messageId": id })
            }
            ("queuedMessageUpdate", Some(at)) => {
                inner.queue[at]["body"] = params["body"].clone();
                json!({ "status": "updated", "messageId": id, "fingerprint": digest(&params["body"].to_string()) })
            }
            ("queuedMessageMove", Some(at)) => {
                let to = params["position"].as_u64().unwrap_or(0) as usize;
                let card = inner.queue.remove(at);
                let to = to.min(inner.queue.len());
                inner.queue.insert(to, card);
                json!({ "messageId": id, "position": to })
            }
            ("queuedMessageSend", Some(at)) => {
                let card = inner.queue.remove(at);
                if inner.queue.is_empty() {
                    inner.queue_pause = None;
                }
                let steers = inner
                    .driver
                    .as_ref()
                    .map_or_else(|| agent_steers(&inner.agent), |it| it.steers());
                if inner.working() && !steers {
                    // First again, and the running turn makes room for it.
                    let body = card["body"].clone();
                    self.interrupt_and_queue_first(inner, id, &body);
                    return Ok(json!({ "messageId": id, "state": "waiting" }));
                }
                let body = card["body"].clone();
                self.hand_over(&mut inner, id, &body, &Value::Null);
                json!({ "messageId": id, "state": "dispatched" })
            }
            ("queuedMessageEditHold", Some(at)) => {
                let print = digest(&inner.queue[at]["body"].to_string());
                json!({ "status": "held", "fingerprint": print, "leaseDurationMs": 60000, "remainingMs": 60000 })
            }
            ("queuedMessagesResume" | "queuedMessagesSendAll", _) => {
                let resumed = inner.queue_pause.take().is_some() || !inner.queue.is_empty();
                self.next_in_queue(&mut inner);
                json!({ "resumed": resumed })
            }
            _ => json!({ "status": "gone", "messageId": id, "disposition": "missing" }),
        };
        for (position, card) in inner.queue.iter_mut().enumerate() {
            card["position"] = json!(position);
        }
        let fields = Self::queue_fields(&inner);
        self.publish(&mut inner, &fields);
        Ok(value)
    }

    fn next_in_queue(&self, inner: &mut Inner) {
        if inner.working() || inner.queue.is_empty() || inner.queue_pause.is_some() {
            return;
        }
        let card = inner.queue.remove(0);
        for (position, card) in inner.queue.iter_mut().enumerate() {
            card["position"] = json!(position);
        }
        let id = card["messageId"].as_str().unwrap_or_default().to_owned();
        self.hand_over(inner, &id, &card["body"], &Value::Null);
        let fields = Self::queue_fields(inner);
        self.publish(inner, &fields);
    }

    pub fn stop(&self) {
        self.stop_locked(&mut lock(&self.inner));
    }

    fn stop_locked(&self, inner: &mut Inner) {
        inner.fence += 1;
        inner.starting = false;
        inner.ready = false;
        inner.stopping = false;
        inner.outbox.clear();
        if let Some(driver) = inner.driver.take() {
            driver.stop();
        }
        inner.active_provider_id = None;
        inner.end_helpers();
        if inner.turn.is_some() {
            self.end_turn(inner, "cancellation", None, None);
        } else {
            inner.settle("interrupted", true);
        }
    }

    // ---- what the agent does ----

    fn hear(&self, fence: u64, said: Said) {
        let mut inner = self.acting();
        if inner.fence != fence {
            return;
        }
        let turn = inner.turn.as_ref().map(|it| it.item.clone());
        let turn = turn.as_deref();
        match said {
            Said::Text {
                id,
                role,
                text,
                helper,
            } => {
                inner
                    .journal
                    .grow(&id, role, &text, turn, helper.as_deref());
                if helper.is_none() {
                    if role == "reasoning" {
                        let busy_special = inner.activity.as_ref().is_some_and(|act| {
                            !act["retry"].is_null() || act["text"] == super::activity::COMPACTING
                        });
                        if !busy_special {
                            if let (Some(turn_id), Some(preview)) = (
                                inner.turn.as_ref().map(|t| t.id.clone()),
                                inner
                                    .journal
                                    .get(&id)
                                    .and_then(|item| super::activity::thought_preview(item.text())),
                            ) {
                                let mut act = preview;
                                act["turnId"] = json!(turn_id);
                                inner.activity = Some(act);
                            }
                        }
                    } else {
                        inner.clear_ephemeral_activity();
                    }
                }
                return self.beat(&mut inner);
            }
            Said::ToolPrints { id, text } => {
                inner
                    .journal
                    .grow_tool_output(&format!("tool:{id}"), &text, LONGEST_LIVE);
                return self.beat(&mut inner);
            }
            Said::Session(session) => {
                let agent = inner.agent.clone();
                if inner.session.as_deref() == Some(&session)
                    && inner.sessions.get(&agent).map(String::as_str) == Some(&session)
                {
                    return;
                }
                inner.sessions.insert(agent, session.clone());
                inner.session = Some(session);
                self.save(&inner);
            }
            Said::Ready => inner.ready = true,
            Said::Commands(commands) => {
                inner.commands = Some(commands);
                let commands = json!(inner.commands);
                return self.publish(&mut inner, &[("commands", commands)]);
            }
            Said::Models(models) => {
                let agent = inner.agent.clone();
                // Do not let Codex/CLI default `model/list` overwrite a bound custom provider's catalog.
                if self
                    .backend
                    .model_providers
                    .catalog_models_for(&self.backend, &agent)
                    .is_none()
                {
                    self.backend
                        .chats
                        .models
                        .record_live(&self.backend, &agent, models);
                }
            }
            Said::Account(account) => {
                if inner.agent == "claude" {
                    self.backend.history.claude_account(&account);
                }
            }
            Said::Limits(limits) => {
                let agent = inner.agent.clone();
                drop(inner);
                // Reading what was used can take a moment, and needs nothing of the chat.
                match agent.as_str() {
                    "claude" => History::heard_claude(&self.backend, &limits),
                    "codex" => History::heard_codex(&self.backend, &limits),
                    _ => {}
                }
                return;
            }
            Said::Model(model) => {
                if let Some(turn_item) = inner.turn.as_ref().map(|t| t.item.clone()) {
                    inner.journal.change(&turn_item, |body| {
                        body["model"] = json!(model);
                    });
                }
                let substituted = self.backend.preferences.setting("abortTurnOnModelMismatch")
                    == true
                    && inner.turn.is_some()
                    && inner
                        .options
                        .get("model")
                        .is_some_and(|wanted| !models_match(wanted, &model));
                if substituted {
                    let wanted = inner.options.get("model").unwrap_or_default().to_owned();
                    let note_text =
                        format!("模型被替换为 {model}（预期 {wanted}），已按设置自动中断本轮");
                    let id = format!("note:{}", new_id());
                    inner.journal.put(
                        &id,
                        json!({ "kind": "status", "tone": "error", "text": note_text }),
                        None,
                        None,
                    );
                    if let Some(driver) = inner.driver.as_ref() {
                        driver.interrupt();
                    }
                    inner.model = Some(model);
                    self.save(&inner);
                    self.publish(&mut inner, &[]);
                    return;
                }
                if inner.model.as_ref() == Some(&model) {
                    return;
                }
                inner.model = Some(model);
                self.save(&inner);
            }
            Said::Effort(effort) => {
                let next = (!effort.is_empty()).then_some(effort);
                if inner.effort != next {
                    inner.effort = next;
                    self.tell_status(&mut inner);
                }
            }
            Said::PlanMode(on) => {
                let target = if on { "plan" } else { "default" };
                if inner.options.get("interactionMode").unwrap_or("default") == target {
                    return;
                }
                inner
                    .options
                    .0
                    .insert("interactionMode".into(), json!(target));
                self.save(&inner);
                let (driver, options) = (inner.driver.clone(), inner.options.clone());
                self.tell_status(&mut inner);
                drop(inner);
                if let Some(driver) = driver {
                    driver.set("interactionMode", &options);
                }
                return;
            }
            Said::Began => {
                if inner.turn.is_some() {
                    return;
                }
                self.begin_turn_with_checkpoint(&mut inner, None);
            }
            Said::Took(id) => inner.taken(&id),
            Said::Whole {
                id,
                role,
                text,
                helper,
            } => {
                let cleared = helper.is_none() && inner.clear_ephemeral_activity();
                if text.is_empty() {
                    if cleared {
                        return self.publish(&mut inner, &[("activity", Value::Null)]);
                    }
                    return;
                }
                let mut body = message(role, &text);
                if role == "reasoning" {
                    body["state"] = json!("completed");
                    body["completedAt"] = json!(now());
                }
                inner.journal.put(&id, body, turn, helper.as_deref());
                if cleared {
                    return self.publish(&mut inner, &[("activity", Value::Null)]);
                }
            }
            Said::Pictures { id, paths, helper } => {
                let mut blocks = Vec::new();
                for path in paths {
                    let path = if path.starts_with("data:image/") {
                        match super::driver::store_picture(&self.backend.data, &path) {
                            Some(file) => file,
                            None => continue,
                        }
                    } else {
                        path
                    };
                    blocks.push(json!({"type":"image-ref","path":path}));
                }
                if blocks.is_empty() {
                    return;
                }
                let body = json!({"kind":"message","role":"assistant","blocks":blocks});
                inner.journal.put(&id, body, turn, helper.as_deref());
            }
            Said::ThoughtEnded(id) => {
                let cleared = inner.clear_ephemeral_activity();
                inner.journal.change(&id, |body| {
                    if body["role"] == "reasoning" && body["state"] != "completed" {
                        body["state"] = json!("completed");
                        body["completedAt"] = json!(now());
                    }
                });
                if cleared {
                    return self.publish(&mut inner, &[("activity", Value::Null)]);
                }
            }
            Said::Activity(next) => {
                let next = next.and_then(|mut act| {
                    let turn_id = inner.turn.as_ref()?.id.clone();
                    act["turnId"] = json!(turn_id);
                    Some(act)
                });
                if inner.activity == next {
                    return;
                }
                inner.activity = next.clone();
                let published = next.unwrap_or(Value::Null);
                return self.publish(&mut inner, &[("activity", published)]);
            }
            Said::Tool {
                id,
                name,
                input,
                helper,
            } => {
                let item = format!("tool:{id}");
                let cleared = if helper.is_none() {
                    inner.tool = Some((name.clone(), short(&main_input(&input), 160)));
                    inner.clear_ephemeral_activity()
                } else {
                    false
                };
                let known = inner.journal.get(&item).map(|it| it.body.clone());
                let mut body = json!({
                    "kind": "tool-call", "name": name, "input": input, "callId": id, "state": "running",
                });
                // What came of it so far stays.
                for name in ["output", "helper"] {
                    let known = known.as_ref().map(|it| &it[name]);
                    if let Some(known) = known.filter(|it| it.is_object()) {
                        body[name] = known.clone();
                    }
                }
                if known.as_ref() == Some(&body) {
                    if cleared {
                        return self.publish(&mut inner, &[("activity", Value::Null)]);
                    }
                    return;
                }
                inner.journal.put(&item, body, turn, helper.as_deref());
                if cleared {
                    return self.publish(&mut inner, &[("activity", Value::Null)]);
                }
            }
            Said::Helper { call, news } => {
                let call = format!("tool:{call}");
                inner
                    .journal
                    .change(&call, |body| helpers::learn(body, &news));
            }
            Said::ToolEnded { id, output, failed } => {
                inner.journal.change(&format!("tool:{id}"), |body| {
                    body["state"] = json!(if failed { "failed" } else { "completed" });
                    if let Some(output) = output {
                        body["output"] = payload(&output, false);
                    }
                });
            }
            Said::Asks { id, item: mut body } => {
                let asynchronous = body["delivery"] == "async";
                // Reuse the message ID so streamed fallback text turns into one card.
                let item = if asynchronous {
                    id.clone()
                } else {
                    format!("ask:{fence}:{id}")
                };
                if inner.is_async(&item) || inner.asks.iter().any(|(key, _)| key == &item) {
                    return;
                }
                body["resolution"] = pending();
                if inner.turn.is_none() && !asynchronous {
                    inner.begin_turn(None);
                }
                let turn = inner.turn.as_ref().map(|it| it.item.clone());
                inner.journal.put(&item, body, turn.as_deref(), None);
                let at = if asynchronous {
                    inner.asks.len()
                } else {
                    inner
                        .asks
                        .iter()
                        .position(|(other, _)| inner.is_async(other))
                        .unwrap_or(inner.asks.len())
                };
                inner.asks.insert(at, (item, id));
                inner.touch_marker();
                let marker = self.marker(&inner);
                self.publish(&mut inner, &[("currentRequests", marker)]);
                return self.wants_the_user(&mut inner);
            }
            Said::AskEnded(key) => {
                let Some(at) = inner.asks.iter().position(|it| it.1 == key) else {
                    return;
                };
                let (item, _) = inner.asks.remove(at);
                inner.journal.change(&item, |body| {
                    body["resolution"]["state"] = json!("cancelled");
                    body["resolution"]["resolvedAt"] = json!(now());
                    body["resolution"]["cancelCause"] = json!("aborted");
                });
                inner.touch_marker();
                let marker = self.marker(&inner);
                return self.publish(&mut inner, &[("currentRequests", marker)]);
            }
            Said::Context(context) => {
                // A reading without the size of the window keeps the size known before.
                let window = inner.context["window"].clone();
                inner.context = context;
                if inner.context["window"].is_null() && !window.is_null() {
                    inner.context["window"] = window;
                }
                let context = inner.context.clone();
                return self.publish(&mut inner, &[("contextUsage", context)]);
            }
            Said::Plan {
                id,
                text,
                file_path,
                done,
            } => {
                if !done {
                    inner.journal.grow_plan(&id, &text, turn);
                    return self.beat(&mut inner);
                }
                if text.trim().is_empty() && file_path.is_none() {
                    return;
                }
                let mut body = json!({
                    "kind": "status",
                    "presentation": "plan-document",
                    "text": text,
                    "state": "completed",
                });
                if let Some(fp) = file_path {
                    body["filePath"] = json!(fp);
                }
                inner.journal.put(&id, body, turn, None);
            }
            Said::Note(text) => {
                let note = json!({ "kind": "status", "text": text });
                let scope = if inner.compacting { None } else { turn };
                inner
                    .journal
                    .put(&format!("note:{}", new_id()), note, scope, None);
            }
            Said::Ended {
                outcome,
                error,
                duration,
            } => {
                if outcome == "failure" && !inner.queue.is_empty() {
                    inner.queue_pause = Some("error");
                }
                let auto_compact = self.end_turn(&mut inner, outcome, error.as_deref(), duration);
                if let Some(driver) = auto_compact {
                    drop(inner);
                    if !driver.compact("") {
                        self.end_turn(
                            &mut self.acting(),
                            "failure",
                            Some("This agent cannot compact context."),
                            None,
                        );
                    }
                    return;
                }
                return self.next_in_queue(&mut inner);
            }
            Said::Gone(words) => {
                inner.driver = None;
                inner.ready = false;
                inner.end_helpers();
                if !inner.queue.is_empty() {
                    inner.queue_pause = Some("error");
                }
                let unread = !inner.outbox.is_empty();
                if inner.turn.is_some() || unread {
                    inner.outbox.clear();
                    let words = words.unwrap_or_else(|| "The agent ended unexpectedly.".into());
                    self.end_turn(&mut inner, "failure", Some(&words), None);
                    return;
                }
                if !inner.queue.is_empty() {
                    let fields = Self::queue_fields(&inner);
                    return self.publish(&mut inner, &fields);
                }
            }
        }
        self.publish(&mut inner, &[]);
    }

    /// Something happened the user may want to hear of when they look elsewhere.
    fn wants_the_user(&self, inner: &mut Inner) {
        let summary = self.read_summary(inner);
        super::super::attention::chat_turned(&self.backend, &summary);
    }

    /// Shows growing text soon, together with what else arrives until then.
    fn beat(&self, inner: &mut Inner) {
        if std::mem::replace(&mut inner.beating, true) {
            return;
        }
        let own = self.own.clone();
        std::thread::spawn(move || {
            std::thread::sleep(BEAT);
            if let Some(chat) = own.upgrade() {
                let mut inner = chat.whole();
                inner.beating = false;
                inner.journal.flush_unsaved_if_due();
                let items = inner.journal.take_news();
                if !items.is_empty() {
                    let mut piece = chat.piece(&inner, items, Vec::new());
                    piece["activity"] = inner.activity.clone().unwrap_or(Value::Null);
                    chat.send_all(&piece);
                }
            }
        });
    }

    fn end_turn(
        &self,
        inner: &mut Inner,
        outcome: &'static str,
        error: Option<&str>,
        duration: Option<u64>,
    ) -> Option<Arc<dyn Driver>> {
        let was_compacting = std::mem::replace(&mut inner.compacting, false);
        let had_activity = inner.activity.take().is_some();
        inner.stalled_bucket = 0;
        inner.stopping = false;
        inner.journal.flush_unsaved();
        let Some(turn) = inner.turn.take() else {
            let extras: &[(&str, Value)] = &[("activity", Value::Null)];
            self.publish(inner, if had_activity { extras } else { &[] });
            return None;
        };
        if let Some(error) = error {
            // Often the agent has already said so in its answer.
            let said = inner
                .last_text("assistant")
                .is_some_and(|it| it == short(error, 300));
            if !said {
                let note = json!({ "kind": "status", "text": error, "tone": "error" });
                inner
                    .journal
                    .put(&format!("note:{}", new_id()), note, Some(&turn.item), None);
            }
        }
        let ended = now();
        let context = inner.context.clone();
        let turn_agent = inner.agent.clone();
        let turn_model = inner.active_model().map(ToOwned::to_owned);
        let checkpoint = if !was_compacting {
            turn.pre.as_ref().and_then(|slot| {
                let pre = slot.wait(Duration::from_secs(5))?;
                let state_dir = self.folder.parent().unwrap_or(&self.folder);
                let post =
                    checkpoints::capture(state_dir, &self.id, &turn.id, "post", &pre.repo_root)?;
                checkpoints::diff_trees(&pre.repo_root, &pre.tree, &post.tree)
            })
        } else {
            None
        };
        inner.journal.change(&turn.item, |body| {
            body["state"] = json!(if outcome == "cancellation" {
                "interrupted"
            } else {
                "completed"
            });
            body["outcome"] = json!(outcome);
            body["completedAt"] = json!(ended);
            body["durationMs"] = json!(duration.unwrap_or(ended.saturating_sub(turn.started)));
            body["agent"] = json!(turn_agent);
            if let Some(m) = &turn_model {
                body["model"] = json!(m);
            }
            if context.is_object() {
                body["contextUsage"] = context;
            }
            if let Some(cp) = checkpoint {
                body["checkpoint"] = cp;
            }
        });
        if outcome != "failure" {
            let head = inner.journal.head;
            inner.last_synced.insert(inner.agent.clone(), head);
        }
        let asked = inner.asks.len();
        inner.settle("interrupted", outcome == "success");
        inner.outcome = Some(outcome);
        inner.updated = ended;
        let open: Vec<String> = inner
            .submissions
            .iter()
            .filter(|it| it["dispatchState"] == "pending")
            .filter_map(|it| it["clientMessageId"].as_str().map(Into::into))
            .collect();
        for id in open {
            inner.submission(&id, |it| {
                // An agent that failed before it read the message did not take it.
                let taken = outcome != "failure";
                it["dispatchState"] = json!(if taken { "accepted" } else { "rejected" });
                it["resolvedAt"] = json!(ended);
                if taken {
                    it["providerItemId"] = json!(user_item(&id));
                } else {
                    it["reason"] = json!(error);
                }
            });
        }
        self.save(inner);
        let marker = self.marker(inner);
        let mut extras: Vec<(&str, Value)> = Vec::new();
        if asked > 0 {
            extras.push(("currentRequests", marker));
        }
        if had_activity {
            extras.push(("activity", Value::Null));
        }
        if !inner.queue.is_empty() {
            extras.extend(Self::queue_fields(inner));
        }
        self.publish(inner, &extras);
        if inner.queue.is_empty() {
            self.wants_the_user(inner);
        }
        let folder = inner.workspace.starts_with("folder:")
            || self.backend.projects.is_folder(&inner.workspace);
        let kind = if folder { "folder" } else { "git-worktree" };
        let done = json!({ "type": "completion", "completion": {
            "scope": {
                "executionHostId": "local", "wslDistro": null, "workspaceId": inner.workspace,
                "workspaceKind": kind,
            },
            "sessionId": self.id,
            "turnId": turn.id,
            "outcome": outcome,
            "completedAt": ended,
            "journalCursor": inner.journal.cursor(),
        } });
        self.backend.runtime.publish(
            &self.backend,
            "agentSession.subscribeTurnCompletions",
            &done,
        );
        if !was_compacting && outcome == "success" && inner.quiet() {
            if let Some(pct) =
                super::overflow::should_compact(&self.backend, &inner.agent, &inner.context)
            {
                if let Some(driver) = inner.driver.clone() {
                    inner.compacting = true;
                    let note = json!({
                        "kind": "status",
                        "text": format!("上下文已达 {pct}%，正在自动压缩上下文…"),
                    });
                    inner
                        .journal
                        .put(&format!("note:{}", new_id()), note, None, None);
                    inner.begin_turn(None);
                    if let Some(running) = &inner.turn {
                        let mut act = super::activity::text(super::activity::COMPACTING);
                        act["turnId"] = json!(running.id);
                        inner.activity = Some(act.clone());
                        self.publish(inner, &[("activity", act)]);
                    } else {
                        self.publish(inner, &[]);
                    }
                    return Some(driver);
                }
            }
            if inner.goal.as_ref().is_some_and(|g| {
                g.enabled && g.status == "active" && !g.verify_command.trim().is_empty()
            }) {
                let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
                if let Some(prev) = inner.goal_cancel.replace(Arc::clone(&cancel)) {
                    prev.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                let verify_cmd = if let Some(goal) = inner.goal.as_mut() {
                    goal.status = "verifying".into();
                    goal.updated_at = now();
                    let g_val = goal.to_json();
                    let cmd = goal.verify_command.clone();
                    self.save(inner);
                    self.publish(inner, &[("goal", g_val)]);
                    cmd
                } else {
                    String::new()
                };
                if !verify_cmd.is_empty() {
                    let cwd = self.effective_folder(inner);
                    self.spawn_goal_verify(cwd, verify_cmd, cancel);
                }
            }
        }
        None
    }

    /// Configures or clears `/goal` auto-verification continuation for this chat.
    pub fn set_goal(&self, params: &Value) -> Answer {
        let mut inner = self.acting();
        if let Some(prev) = inner.goal_cancel.take() {
            prev.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if params["clear"] == true {
            inner.goal = None;
            self.save(&inner);
            self.publish(&mut inner, &[("goal", Value::Null)]);
            return Ok(json!({ "goal": Value::Null }));
        }
        let verify_cmd = params["verifyCommand"]
            .as_str()
            .map(str::trim)
            .unwrap_or_default()
            .to_owned();
        if verify_cmd.is_empty() {
            return Err("verify_command_required: Specify a verification command.".into());
        }
        let objective = params["objective"]
            .as_str()
            .map(str::trim)
            .unwrap_or_default()
            .to_owned();
        let max_rounds = params["maxRounds"]
            .as_u64()
            .unwrap_or(u64::from(super::goal::DEFAULT_MAX_ROUNDS))
            .clamp(1, u64::from(super::goal::MAX_ALLOWED_ROUNDS)) as u32;
        let goal = super::goal::GoalState::new(objective, verify_cmd, max_rounds);
        let g_val = goal.to_json();
        inner.goal = Some(goal);
        self.save(&inner);
        self.publish(&mut inner, &[("goal", g_val.clone())]);
        Ok(json!({ "goal": g_val }))
    }

    /// Pauses or clears an active `/goal` loop, cancelling any running verification command.
    pub fn stop_goal(&self) -> Answer {
        let mut inner = self.acting();
        if let Some(prev) = inner.goal_cancel.take() {
            prev.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let g_val = if let Some(goal) = inner.goal.as_mut() {
            goal.enabled = false;
            if matches!(goal.status.as_str(), "active" | "verifying") {
                goal.status = "paused".into();
            }
            goal.updated_at = now();
            goal.to_json()
        } else {
            Value::Null
        };
        self.save(&inner);
        self.publish(&mut inner, &[("goal", g_val.clone())]);
        Ok(json!({ "goal": g_val }))
    }

    fn spawn_goal_verify(
        &self,
        cwd: String,
        verify_cmd: String,
        cancel: Arc<std::sync::atomic::AtomicBool>,
    ) {
        let own = self.own.clone();
        std::thread::spawn(move || {
            let result = super::goal::run_verify(
                &cwd,
                &verify_cmd,
                Arc::clone(&cancel),
                super::goal::VERIFY_TIMEOUT,
            );
            let diff_fp = if !result.cancelled && result.exit_code != Some(0) {
                super::goal::workspace_fingerprint(&cwd)
            } else {
                String::new()
            };
            let Some(chat) = own.upgrade() else {
                return;
            };
            let followup: Option<(u32, u32, String, i32, String)> = {
                let mut inner = chat.whole();
                let still_ours = inner
                    .goal_cancel
                    .as_ref()
                    .is_some_and(|c| Arc::ptr_eq(c, &cancel));
                if !still_ours {
                    return;
                }
                inner.goal_cancel = None;
                let Some(goal) = inner.goal.as_mut() else {
                    return;
                };
                let decision = super::goal::decide_next(goal, &result, diff_fp);
                let g_val = goal.to_json();
                let max_rounds = goal.max_rounds;
                let cmd_name = goal.verify_command.clone();
                let note_text = match &decision {
                    super::goal::GoalDecision::Passed => Some((
                        format!(
                            "✓ 目标验收通过（第 {}/{} 轮：`{cmd_name}` 退出码 0）",
                            goal.round, max_rounds
                        ),
                        false,
                    )),
                    super::goal::GoalDecision::MaxRounds => Some((
                        format!(
                            "已达到目标续跑上限（{}/{} 轮），自动暂停",
                            goal.round, max_rounds
                        ),
                        true,
                    )),
                    super::goal::GoalDecision::CircuitBroken => Some((
                        "检测到连续两轮代码改动与报错完全一致，已触发防空转熔断并暂停".into(),
                        true,
                    )),
                    super::goal::GoalDecision::Error(err) => {
                        Some((format!("目标验收执行出错：{err}"), true))
                    }
                    super::goal::GoalDecision::Cancelled
                    | super::goal::GoalDecision::Continue { .. } => None,
                };
                if let Some((text, is_err)) = note_text {
                    let mut note = json!({ "kind": "status", "text": text });
                    if is_err {
                        note["tone"] = json!("error");
                    }
                    inner
                        .journal
                        .put(&format!("note:{}", new_id()), note, None, None);
                }
                chat.save(&inner);
                chat.publish(&mut inner, &[("goal", g_val)]);
                if matches!(
                    decision,
                    super::goal::GoalDecision::Passed
                        | super::goal::GoalDecision::MaxRounds
                        | super::goal::GoalDecision::CircuitBroken
                ) {
                    chat.wants_the_user(&mut inner);
                }
                match decision {
                    super::goal::GoalDecision::Continue {
                        next_round,
                        exit_code,
                        prompt,
                    } => Some((next_round, max_rounds, cmd_name, exit_code, prompt)),
                    _ => None,
                }
            };
            if let Some((next_round, max_rounds, cmd_name, exit_code, prompt)) = followup {
                let mut body = super::journal::message("user", &prompt);
                body["origin"] = json!("goal");
                body["goal"] = json!({
                    "round": next_round,
                    "maxRounds": max_rounds,
                    "command": cmd_name,
                    "exitCode": exit_code,
                });
                let send_req = json!({
                    "envelope": { "sessionId": chat.id, "clientOperationId": new_id() },
                    "body": body,
                });
                let _ = chat.send(&send_req);
            }
        });
    }

    // ---- reading ----

    pub fn options(&self, offered: &Value) -> Value {
        let inner = lock(&self.inner);
        let known = offered["models"].as_array().filter(|it| !it.is_empty());
        let models = known.cloned().unwrap_or_default();
        let options = &inner.options;
        let chosen = options
            .get("model")
            .map(ToOwned::to_owned)
            .or_else(|| inner.model.clone());
        let mut current = json!({
            "fastMode": options.is_on("fastMode"),
            "defaulted": [],
            "interactionMode": options.get("interactionMode").unwrap_or("default"),
            "permissionMode": options.get("permissionMode").unwrap_or("full-access"),
            "reportedPermissionMode": options.get("permissionMode").unwrap_or("full-access"),
        });
        if let Some(model) = chosen {
            current["model"] = json!(model);
            current["confirmed"] = json!(["model"]);
        }
        if let Some(effort) = options.get("effort") {
            current["effort"] = json!(effort);
        } else if let Some(effort) = &inner.effort {
            current["effort"] = json!(effort);
            if let Some(confirmed) = current["confirmed"].as_array_mut() {
                confirmed.push(json!("effort"));
            }
        }
        // Never report a stale effort value that is unsupported by the currently active model.
        let chosen_id = current["model"].as_str().unwrap_or_default();
        if let Some(m) = super::models::find_model(&models, chosen_id) {
            let cur_e = current["effort"].as_str().map(ToOwned::to_owned);
            match super::models::resolve_effort_for_model(m, cur_e.as_deref()) {
                None => {
                    if let Some(obj) = current.as_object_mut() {
                        obj.shift_remove("effort");
                    }
                }
                Some(valid) if cur_e.is_some() && cur_e.as_deref() != Some(valid) => {
                    current["effort"] = json!(valid);
                }
                _ => {}
            }
        }
        let own = matches!(inner.agent.as_str(), "claude" | "codex");
        let steers = inner
            .driver
            .as_ref()
            .map_or_else(|| agent_steers(&inner.agent), |it| it.steers());
        json!({
            "agent": inner.agent,
            "contextWorkspace": inner.context_workspace,
            "contextFolder": inner.context_folder,
            "models": models,
            "modelsKnown": known.is_some(),
            "current": current,
            "canSwitchAccount": false,
            "forkSupport": "unsupported",
            "rewind": { "supported": true },
            "conversationCommands": if own { json!(["clear", "compact"]) } else { json!(["clear"]) },
            "compactInstructions": inner.agent == "claude",
            "acceptsImages": true,
            "steering": if steers { "inject" } else { "interrupt" },
            "contextUsage": { "current": if inner.context.is_object() { inner.context.clone() } else { json!({}) } },
            "sessionNeverStarted": inner.session.is_none(),
        })
    }

    pub fn commands(&self) -> Value {
        let inner = lock(&self.inner);
        match &inner.commands {
            Some(commands) => json!({ "commands": commands }),
            None => json!({ "commandsPending": inner.starting }),
        }
    }

    pub fn current_requests(&self) -> Value {
        let inner = lock(&self.inner);
        let items = inner.asks.iter().filter_map(|it| inner.journal.get(&it.0));
        let items: Vec<Value> = items.map(super::journal::Item::publish).collect();
        json!({ "marker": self.marker(&inner), "json": json!(items).to_string(), "nextCursor": null })
    }

    pub fn item(&self, id: &str) -> Answer {
        let inner = self.whole();
        let item = inner.journal.get(id).ok_or("item_not_found")?;
        Ok(json!({ "item": item.publish() }))
    }

    pub fn outline(&self) -> Value {
        let inner = self.whole();
        let all = inner.journal.items();
        let mut entries = Vec::new();
        for (idx, it) in all.iter().enumerate() {
            if it.body["role"] != "user" || it.body["origin"].is_string() {
                continue;
            }
            let (text, images) = contents(&it.body);
            let shown = it.publish();
            let mut reply = String::new();
            for next in &all[idx + 1..] {
                if next.publish()["agentId"].is_string() {
                    continue;
                }
                if next.body["role"] == "user" {
                    break;
                }
                if next.body["kind"] == "message" && next.body["role"] == "assistant" {
                    let (ans, _) = contents(&next.body);
                    if !ans.trim().is_empty() {
                        reply = short(&ans, 200);
                    }
                }
            }
            entries.push(json!({
                "itemId": it.id,
                "timestamp": shown["observedAt"],
                "sequence": shown["sequence"],
                "preview": short(&text, 200),
                "reply": reply,
                "imageCount": images.len(),
            }));
        }
        json!({
            "sessionId": self.id, "humanMessagesOnly": true, "cursor": inner.journal.cursor(),
            "entries": entries, "omittedEntries": 0,
        })
    }

    pub fn continuation_context(&self) -> Value {
        let inner = self.whole();
        let items = inner.journal.items();
        if items.is_empty() {
            return json!({ "status": "empty" });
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
        let mut snapshot_parts: Vec<String> = Vec::new();
        let mut entries: Vec<(usize, String, bool, bool)> = Vec::new();
        for (idx, item) in items.iter().enumerate() {
            if item.publish()["agentId"].is_string() {
                continue;
            }
            let body = &item.body;
            match body["kind"].as_str() {
                Some("message") => {
                    let role = body["role"].as_str().unwrap_or_default();
                    if !matches!(role, "user" | "assistant") {
                        continue;
                    }
                    let (text, images) = contents(body);
                    let trimmed = text.trim();
                    if trimmed.is_empty() && images.is_empty() {
                        continue;
                    }
                    let mut snap = format!("[{role}] {trimmed}");
                    let mut exc = format!("[{role}] {}", clip_mid(trimmed, MAX_MSG));
                    for img in &images {
                        snap.push_str(&format!("\n[image] {img}"));
                        exc.push_str(&format!("\n[image] {img}"));
                    }
                    snapshot_parts.push(snap);
                    entries.push((idx, exc, false, role == "user"));
                }
                Some("tool-call") => {
                    let name = body["name"].as_str().unwrap_or("Tool");
                    let state = body["state"].as_str().unwrap_or("completed");
                    let input_str = body["input"].to_string();
                    let out_str = body["output"]["head"]
                        .as_str()
                        .or_else(|| body["output"]["text"].as_str())
                        .unwrap_or_default()
                        .trim();
                    let mut snap = format!("[tool {name}] {input_str}");
                    let mut exc = format!(
                        "[tool {name} {state}] call={} {}",
                        item.id,
                        clip_mid(&input_str, 1_000)
                    );
                    if !out_str.is_empty() {
                        snap.push_str(&format!("\n[tool result] {out_str}"));
                        exc.push_str(&format!(
                            "\n[tool result] call={} {}",
                            item.id,
                            clip_mid(out_str, 2_000)
                        ));
                    }
                    snapshot_parts.push(snap);
                    entries.push((idx, exc, true, false));
                }
                _ => {}
            }
        }
        if entries.is_empty() {
            return json!({ "status": "empty" });
        }
        // Choose first user, latest user, latest assistant, then newest back while >= 256 remain.
        let mut chosen: Vec<(usize, String)> = Vec::new();
        let mut picked = std::collections::HashSet::new();
        let mut total = 0usize;
        let mut tool_budget = MAX_TOOLS;
        let mut omitted = false;
        let first_user = entries.iter().position(|e| !e.2 && e.3);
        let last_user = entries.iter().rposition(|e| !e.2 && e.3);
        let last_asst = entries.iter().rposition(|e| !e.2 && !e.3);
        for priority in [first_user, last_user, last_asst].into_iter().flatten() {
            if !picked.insert(priority) {
                continue;
            }
            let (idx, ref txt, _, _) = entries[priority];
            if total + txt.len() + 2 <= MAX_TOTAL {
                total += txt.len() + 2;
                chosen.push((idx, txt.clone()));
            } else {
                omitted = true;
            }
        }
        for (pos, (idx, txt, is_tool, _)) in entries.iter().enumerate().rev() {
            if picked.contains(&pos) {
                continue;
            }
            if MAX_TOTAL.saturating_sub(total) < 256 {
                omitted = true;
                break;
            }
            if *is_tool {
                if txt.len() > tool_budget || total + txt.len() + 2 > MAX_TOTAL {
                    omitted = true;
                    continue;
                }
                tool_budget -= txt.len();
            } else if total + txt.len() + 2 > MAX_TOTAL {
                omitted = true;
                continue;
            }
            total += txt.len() + 2;
            chosen.push((*idx, txt.clone()));
            picked.insert(pos);
        }
        chosen.sort_by_key(|it| it.0);
        let mut captured = String::new();
        if omitted {
            captured.push_str(
                "[GuguGaga: some saved chat messages or tool details omitted from this excerpt]\n\n",
            );
        }
        captured.push_str(
            &chosen
                .into_iter()
                .map(|it| it.1)
                .collect::<Vec<_>>()
                .join("\n\n"),
        );

        let snap_dir = self
            .folder
            .parent()
            .unwrap_or(&self.folder)
            .join("handoff-snapshots");
        let _ = std::fs::create_dir_all(&snap_dir);
        let safe_id: String = self
            .id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let snap_path = snap_dir.join(format!("{safe_id}-{}.txt", now()));
        let transcript_path = std::fs::write(&snap_path, snapshot_parts.join("\n\n"))
            .ok()
            .map(|()| snap_path.to_string_lossy().into_owned());

        json!({
            "status": "current",
            "capturedText": captured,
            "transcriptPath": transcript_path,
        })
    }

    /// Previews file-level safety and conflicts before executing a rewind or turn file undo.
    pub fn preview_rewind(&self, params: &Value) -> Answer {
        let turn_item_id = params["turnItemId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("invalid_params")?
            .to_owned();
        let mode = params["mode"].as_str().unwrap_or("both").to_owned();
        if !matches!(mode.as_str(), "both" | "files-only" | "conversation") {
            return Err("invalid_params".into());
        }
        let (turns_to_cut, cp_meta) = {
            let inner = self.whole();
            if inner.working() {
                return Err("turn_active".into());
            }
            let turn = inner.journal.get(&turn_item_id).ok_or("item_not_found")?;
            if turn.body["kind"] != "turn" {
                return Err("invalid_params".into());
            }
            let user_item_id = turn.body["userItemId"]
                .as_str()
                .filter(|s| !s.is_empty() && inner.journal.get(s).is_some())
                .map(ToOwned::to_owned);
            let cut_from = user_item_id.unwrap_or_else(|| turn_item_id.clone());
            let items = inner.journal.items();
            let start_idx = items
                .iter()
                .position(|it| it.id == cut_from)
                .unwrap_or(items.len());
            let turns_to_cut = items[start_idx..]
                .iter()
                .filter(|it| it.body["kind"] == "turn")
                .count();
            let cp = &turn.body["checkpoint"];
            let cp_meta = if cp.is_object() {
                match (
                    cp["repoRoot"].as_str().map(PathBuf::from),
                    cp["preTree"].as_str().map(ToOwned::to_owned),
                    cp["postTree"].as_str().map(ToOwned::to_owned),
                ) {
                    (Some(r), Some(pre), Some(post)) => Some((r, pre, post)),
                    _ => None,
                }
            } else {
                None
            };
            (turns_to_cut, cp_meta)
        };
        let state_dir = self.folder.parent().unwrap_or(&self.folder);
        let mut preview = if mode == "conversation" {
            checkpoints::preview_rewind(state_dir, &self.id, Path::new(""), "conversation", "", "")?
        } else {
            let (repo_root, pre_tree, post_tree) = cp_meta.ok_or("该轮没有可用的文件快照")?;
            checkpoints::preview_rewind(
                state_dir, &self.id, &repo_root, &mode, &pre_tree, &post_tree,
            )?
        };
        preview["turnItemId"] = json!(turn_item_id);
        preview["turnsToCut"] = json!(turns_to_cut);
        Ok(preview)
    }

    /// Rewinds conversation history, restores working-tree files, or reverse-applies one turn's
    /// file diff using Shadow Git Index checkpoints.
    pub fn rewind(&self, params: &Value) -> Answer {
        let turn_item_id = params["turnItemId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("invalid_params")?
            .to_owned();
        let mode = params["mode"].as_str().unwrap_or("both").to_owned();
        if !matches!(mode.as_str(), "both" | "files-only" | "conversation") {
            return Err("invalid_params".into());
        }

        let (cut_from, restored_prompt, cp_meta) = {
            let inner = self.whole();
            if inner.working() {
                return Err("turn_active".into());
            }
            let turn = inner.journal.get(&turn_item_id).ok_or("item_not_found")?;
            if turn.body["kind"] != "turn" {
                return Err("invalid_params".into());
            }
            let user_item_id = turn.body["userItemId"]
                .as_str()
                .filter(|s| !s.is_empty() && inner.journal.get(s).is_some())
                .map(ToOwned::to_owned);
            let restored_prompt = user_item_id
                .as_deref()
                .and_then(|uid| inner.journal.get(uid))
                .map(|it| contents(&it.body).0)
                .filter(|s| !s.is_empty());
            let cp = &turn.body["checkpoint"];
            let cp_meta = if cp.is_object() {
                let repo_root = cp["repoRoot"].as_str().map(PathBuf::from);
                let pre = cp["preTree"].as_str().map(ToOwned::to_owned);
                let post = cp["postTree"].as_str().map(ToOwned::to_owned);
                match (repo_root, pre, post) {
                    (Some(r), Some(pre), Some(post)) => Some((r, pre, post)),
                    _ => None,
                }
            } else {
                None
            };
            (
                user_item_id.unwrap_or_else(|| turn_item_id.clone()),
                restored_prompt,
                cp_meta,
            )
        };

        let state_dir = self.folder.parent().unwrap_or(&self.folder);
        let files_restored = match mode.as_str() {
            "both" => {
                let (repo_root, pre_tree, _) = cp_meta.as_ref().ok_or("该轮没有可用的文件快照")?;
                checkpoints::restore_to_tree(state_dir, &self.id, repo_root, pre_tree)?
            }
            "files-only" => {
                let (repo_root, pre_tree, post_tree) =
                    cp_meta.as_ref().ok_or("该轮没有可用的文件快照")?;
                checkpoints::revert_turn_patch(repo_root, pre_tree, post_tree)?
            }
            _ => false,
        };

        if mode == "files-only" {
            let mut inner = self.acting();
            let text = if files_restored {
                "已撤销该轮文件改动（保留对话上下文）"
            } else {
                "该轮没有需要撤销的文件改动"
            };
            let note = json!({ "kind": "status", "text": text });
            inner
                .journal
                .put(&format!("note:{}", new_id()), note, None, None);
            self.save(&inner);
            self.publish(&mut inner, &[]);
            return Ok(json!({
                "mode": mode,
                "filesRestored": files_restored,
            }));
        }

        let mut inner = self.acting();
        if inner.working() {
            return Err("turn_active".into());
        }
        self.stop_locked(&mut inner);
        inner.dismiss_async();
        inner.journal.cut(&cut_from);
        inner.session = None;
        inner.sessions.clear();
        inner.last_synced.clear();
        inner.context = Value::Null;
        inner.activity = None;
        inner.stopping = false;
        inner.queue_pause = None;
        inner.compacting = false;
        inner.handed_off = false;
        let has_messages = inner
            .journal
            .items()
            .iter()
            .any(|it| it.body["kind"] == "message");
        inner.needs_catchup = has_messages;
        inner.catchup_since = has_messages.then_some(0);
        let note_text = if mode == "both" {
            "已回退对话并将工作区文件恢复至该轮之前"
        } else {
            "已回退对话至该轮之前"
        };
        let note = json!({ "kind": "status", "text": note_text });
        inner
            .journal
            .put(&format!("note:{}", new_id()), note, None, None);
        inner.updated = now();
        inner.journal.take_news();
        self.save(&inner);

        let mut reset_piece = json!({
            "type": "reset",
            "sessionId": self.id,
            "fence": inner.fence,
            "hostNow": now(),
            "reset": "epoch_changed",
            "page": self.read_page(&inner, "tail", &Value::Null, None),
        });
        self.whole_state(&inner, &mut reset_piece);
        self.send_all(&reset_piece);
        self.tell_status(&mut inner);

        Ok(json!({
            "mode": mode,
            "restoredPrompt": restored_prompt,
            "filesRestored": mode == "both",
        }))
    }

    /// Rewinds the conversation to just before `turnItemId` (keeping files intact) and immediately
    /// re-runs the turn with either the original prompt or an optional edited override.
    pub fn rerun(&self, params: &Value) -> Answer {
        let turn_item_id = params["turnItemId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("missing_turn_item_id")?;
        let override_prompt = params["prompt"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let override_images: Vec<String> = params["images"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(ToOwned::to_owned))
            .collect();

        // Capture original images from the user message before rewinding if none were overridden.
        let original_images: Vec<String> = if override_images.is_empty() {
            let inner = self.whole();
            let items = inner.journal.items();
            items
                .iter()
                .find(|it| it.id == turn_item_id)
                .and_then(|t| t.body["userItemId"].as_str())
                .and_then(|uid| items.iter().find(|it| it.id == uid))
                .map(|u| contents(&u.body).1)
                .unwrap_or_default()
        } else {
            override_images
        };

        let rewound = self.rewind(&json!({
            "turnItemId": turn_item_id,
            "mode": "conversation",
        }))?;
        let prompt = override_prompt.or_else(|| {
            rewound["restoredPrompt"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        });
        let Some(prompt) = prompt else {
            return Err("该轮没有可重跑的提问内容".into());
        };
        let mut blocks: Vec<Value> = vec![json!({ "type": "text", "text": prompt })];
        for path in &original_images {
            blocks.push(json!({ "type": "image-ref", "path": path }));
        }
        let send_params = json!({
            "sessionId": self.id,
            "envelope": { "sessionId": self.id, "clientOperationId": new_id() },
            "body": { "kind": "message", "role": "user", "blocks": blocks },
        });
        self.send(&send_params)
    }

    /// Answers a quick read-only side question (`/btw`) using the current session's agent/model
    /// without mutating the main conversation journal or interrupting an active turn.
    pub fn btw(&self, params: &Value) -> Answer {
        let question = params["question"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or("missing_question")?
            .to_owned();
        let started_at = Instant::now();
        let (agent, folder, options, recent_context) = {
            let inner = self.whole();
            let folder = self.effective_folder(&inner);
            let mut ctx_lines: Vec<String> = Vec::new();
            for item in inner.journal.items().iter().rev().take(12).rev() {
                if item.body["kind"] == "message" {
                    let role = item.body["role"].as_str().unwrap_or("user");
                    let (txt, _) = contents(&item.body);
                    let snippet: String = txt.trim().chars().take(400).collect();
                    if !snippet.is_empty() {
                        ctx_lines.push(format!("[{role}]: {snippet}"));
                    }
                }
            }
            (
                inner.agent.clone(),
                folder,
                inner.options.clone(),
                ctx_lines.join("\n"),
            )
        };
        let program =
            super::super::installed::own_for_model(&self.backend, &agent, options.get("model"));
        let servers: Vec<Value> = Vec::new();
        let side_instructions = "You are answering a brief, read-only side question (/btw) from the user while their main conversation continues separately. Do NOT modify files or run destructive commands. Answer concisely and directly in the user's language.";

        let state = Arc::new((
            Mutex::new((String::new(), Option::<String>::None, false)),
            std::sync::Condvar::new(),
        ));
        let state_cb = Arc::clone(&state);
        let hear: Hear = Arc::new(move |said: Said| {
            let (lock_m, cv) = &*state_cb;
            let mut guard = lock_m.lock().unwrap_or_else(|e| e.into_inner());
            match said {
                Said::Text {
                    role: "assistant",
                    text,
                    ..
                } => {
                    guard.0.push_str(&text);
                }
                Said::Whole {
                    role: "assistant",
                    text,
                    ..
                } => {
                    if !text.trim().is_empty()
                        && (guard.0.trim().is_empty() || text.len() > guard.0.len())
                    {
                        guard.0 = text;
                    }
                }
                Said::Ended { error, .. } => {
                    if let Some(err) = error {
                        guard.1 = Some(err);
                    }
                    guard.2 = true;
                    cv.notify_all();
                }
                Said::Gone(error) => {
                    if let Some(err) = error {
                        guard.1 = Some(err);
                    }
                    guard.2 = true;
                    cv.notify_all();
                }
                _ => {}
            }
        });

        let mut side_opts = options.clone();
        side_opts.0.insert("permissionMode".into(), json!("ask"));
        side_opts
            .0
            .insert("interactionMode".into(), json!("default"));

        let driver = driver::start(&Start {
            agent: &agent,
            own: &program,
            folder: &folder,
            options: &side_opts,
            instructions: Some(side_instructions),
            servers: &servers,
            resume: None,
            hear,
        })?;

        let prompt = if recent_context.is_empty() {
            question.clone()
        } else {
            format!(
                "Recent main conversation context (for reference only):\n{recent_context}\n\nSide question (/btw):\n{question}"
            )
        };
        let sent = driver.send(&Message {
            id: new_id(),
            text: prompt,
            images: Vec::new(),
            steers: false,
        });
        if !sent {
            driver.stop();
            return Err("无法向旁路智能体发送问题".into());
        }

        let deadline = Instant::now() + Duration::from_secs(90);
        let (answer, err) = {
            let (lock_m, cv) = &*state;
            let mut guard = lock_m.lock().unwrap_or_else(|e| e.into_inner());
            while !guard.2 {
                let now_i = Instant::now();
                if now_i >= deadline {
                    break;
                }
                let (next, res) = cv
                    .wait_timeout(guard, deadline - now_i)
                    .unwrap_or_else(|e| e.into_inner());
                guard = next;
                if res.timed_out() {
                    break;
                }
            }
            (guard.0.trim().to_owned(), guard.1.clone())
        };
        driver.stop();

        if let Some(e) = err {
            if answer.is_empty() {
                return Err(e);
            }
        }
        if answer.is_empty() {
            return Err("旁路提问超时或未返回内容".into());
        }
        Ok(json!({
            "answer": answer,
            "tookMs": started_at.elapsed().as_millis() as u64,
        }))
    }

    pub fn find(&self, params: &Value) -> Value {
        let inner = self.whole();
        let query = params["query"].as_str().unwrap_or_default().to_lowercase();
        let messages = inner
            .journal
            .items()
            .iter()
            .filter(|it| it.body["kind"] == "message");
        let found = messages.filter(|it| contents(&it.body).0.to_lowercase().contains(&query));
        let matches: Vec<Value> = found
            .map(|it| json!({ "itemId": it.id, "sequence": it.publish()["sequence"] }))
            .collect();
        json!({ "total": matches.len(), "matches": matches, "cursor": inner.journal.cursor() })
    }
}

fn agent_steers(agent: &str) -> bool {
    matches!(agent, "claude" | "codex" | "antigravity" | "codebuddy")
}

fn permission_label(mode: &str) -> &str {
    match mode {
        "ask" => "每次询问",
        "accept-edits" => "自动接受编辑",
        "auto" => "自动判断",
        "full-access" => "完全访问",
        other => other,
    }
}

/// Resolves the target provider's permission mode without ever escalating a restricted mode
/// to `"full-access"` (Fail-Closed to `"ask"`).
fn safe_switched_permission(agent: &str, current: &str) -> (&'static str, bool) {
    let allowed = super::permissions(agent);
    if let Some(&kept) = allowed.iter().find(|&&mode| mode == current) {
        return (kept, false);
    }
    let fallback = if allowed.contains(&"ask") {
        "ask"
    } else {
        allowed.first().copied().unwrap_or("ask")
    };
    (fallback, true)
}

fn approval_exits_plan(body: &Value, option: &str) -> bool {
    let is_exit_tool = body["subject"]["kind"] == "plan"
        || matches!(
            body["toolName"].as_str(),
            Some("ExitPlanMode" | "exit_plan_mode")
        );
    let refused = option == "deny"
        || body["options"].as_array().is_some_and(|opts| {
            opts.iter().any(|opt| {
                opt["id"].as_str() == Some(option)
                    && matches!(
                        opt["intent"].as_str(),
                        Some("reject_once" | "reject_always")
                    )
            })
        });
    is_exit_tool && !refused
}

fn main_input(input: &Value) -> String {
    let names = [
        "command",
        "file_path",
        "path",
        "pattern",
        "url",
        "query",
        "description",
        "prompt",
    ];
    let first = names.iter().find_map(|name| input[name].as_str());
    first.unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn async_answers_require_question_ids_and_respect_selection_mode() {
        let mut qs = vec![json!({"id":"q0","options":[{"id":"A"},{"id":"B"}]})];
        let both = [json!({"questionId":"q0","optionIds":["A","B"]})];
        assert!(valid_reply(&qs, &[]));
        assert!(!valid_reply(&qs, &[json!({"answer":"B"})]));
        assert!(!valid_reply(
            &qs,
            &[json!({"questionId":"q0","optionIds":["X"]})]
        ));
        assert!(valid_reply(
            &qs,
            &[json!({"questionId":"q0","other":"custom reply"})]
        ));
        assert!(!valid_reply(&qs, &both));
        qs[0]["multiSelect"] = json!(true);
        assert!(valid_reply(&qs, &both));
    }

    #[test]
    fn reads_what_a_message_holds() {
        let body = json!({ "blocks": [
            { "type": "text", "text": "a" }, { "type": "image-ref", "path": "/x.png" }, { "type": "text", "text": "b" },
        ] });
        assert_eq!(contents(&body), ("a\n\nb".into(), vec!["/x.png".into()]));
        assert_eq!(short("  one\n two three", 7), "one two…");
        assert_eq!(digest("abc")[..16], *"ba7816bf8f01cfea");
    }

    #[test]
    fn approval_exits_plan_only_when_approved() {
        let exit_body = json!({
            "toolName": "ExitPlanMode",
            "options": [
                { "id": "allow", "intent": "allow_once" },
                { "id": "deny", "intent": "reject_once" }
            ]
        });
        assert!(approval_exits_plan(&exit_body, "allow"));
        assert!(!approval_exits_plan(&exit_body, "deny"));

        let acp_plan = json!({
            "toolName": "exit_plan_mode",
            "subject": { "kind": "plan", "text": "Step 1" },
            "options": [
                { "id": "ok", "intent": "allow_once" },
                { "id": "keep", "intent": "reject_once" },
                { "id": "stop", "intent": "reject_always" }
            ]
        });
        assert!(approval_exits_plan(&acp_plan, "ok"));
        assert!(!approval_exits_plan(&acp_plan, "keep"));
        assert!(!approval_exits_plan(&acp_plan, "stop"));

        let normal = json!({
            "toolName": "Bash",
            "options": [{ "id": "allow", "intent": "allow_once" }]
        });
        assert!(!approval_exits_plan(&normal, "allow"));
    }

    #[test]
    fn switch_permission_fails_closed_to_ask() {
        assert_eq!(
            safe_switched_permission("codex", "accept-edits"),
            ("ask", true)
        );
        assert_eq!(
            safe_switched_permission("codex", "full-access"),
            ("full-access", false)
        );
        assert_eq!(safe_switched_permission("codex", "ask"), ("ask", false));
        assert_eq!(
            safe_switched_permission("claude", "accept-edits"),
            ("accept-edits", false)
        );
        assert_eq!(safe_switched_permission("claude", "auto"), ("auto", false));
        let non_auto_acp = super::super::acp::agents()
            .find(|agent| !super::super::permissions(agent).contains(&"auto"));
        if let Some(agent) = non_auto_acp {
            assert_eq!(safe_switched_permission(agent, "auto"), ("ask", true));
        }
    }

    #[test]
    fn knows_which_agents_inject_steer_mid_turn() {
        assert!(agent_steers("claude"));
        assert!(agent_steers("codex"));
        assert!(agent_steers("antigravity"));
        assert!(agent_steers("codebuddy"));
        assert!(!agent_steers("opencode"));
        assert!(!agent_steers("grok"));
    }
}
