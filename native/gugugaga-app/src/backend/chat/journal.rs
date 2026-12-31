//! What was said and done in one chat, in order. The interface reads it page by page and follows it
//! by cursor; on disk it is one JSON line per saved change, of which the last one of each item counts.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::super::{document::write_whole, new_id, now};

/// Rows a page holds unless more are asked for.
const PAGE: usize = 200;
/// Streaming text and tool stdout are checkpointed to disk at most this often.
const FLUSH_EVERY: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub struct Item {
    pub id: String,
    pub body: Value,
    /// The turn it belongs to, or none for the conversation itself.
    turn: Option<String>,
    /// The helper that produced it, if not the agent itself.
    helper: Option<String>,
    revision: u64,
    sequence: u64,
    /// The head of the journal when this last changed, for readers that catch up.
    changed: u64,
    observed: u64,
    /// Its text grew since it was saved.
    unsaved: bool,
}

pub struct Journal {
    pub epoch: String,
    pub head: u64,
    items: Vec<Item>,
    places: HashMap<String, usize>,
    file: PathBuf,
    /// Items changed since the last batch.
    news: Vec<String>,
    /// Only its end is in memory; see [`Self::rest`].
    resting: bool,
    /// Something could not be written, so the file does not have it all.
    incomplete: bool,
    last_flush: Instant,
}

impl Item {
    pub fn publish(&self) -> Value {
        let mut item = json!({
            "itemId": self.id,
            "revision": self.revision,
            "body": self.body,
            "sequence": self.sequence,
            "observedAt": self.observed,
            "turnScope": match &self.turn {
                Some(turn) => json!({ "kind": "turn", "turnItemId": turn }),
                None => json!({ "kind": "thread" }),
            },
        });
        if let Some(helper) = &self.helper {
            item["agentId"] = json!(helper);
            item["providerParentRef"] = json!(helper);
            item["producerKind"] = json!("agent");
        }
        item
    }

    pub fn helper(&self) -> Option<&str> {
        self.helper.as_deref()
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    pub fn text(&self) -> &str {
        self.body["blocks"][0]["text"].as_str().unwrap_or_default()
    }

    fn save(&self) -> Value {
        let mut saved = self.publish();
        saved["changed"] = json!(self.changed);
        saved
    }

    fn load(saved: &Value) -> Option<Self> {
        let number = |name: &str| saved[name].as_u64().unwrap_or(0);
        Some(Self {
            id: saved["itemId"].as_str()?.to_owned(),
            body: saved["body"].clone(),
            turn: saved["turnScope"]["turnItemId"].as_str().map(Into::into),
            helper: saved["agentId"].as_str().map(Into::into),
            revision: number("revision"),
            sequence: number("sequence"),
            changed: number("changed").max(number("sequence")),
            observed: number("observedAt"),
            unsaved: false,
        })
    }
}

impl Journal {
    pub fn open(file: &Path) -> Self {
        let mut journal = Self {
            epoch: new_id(),
            head: 0,
            items: Vec::new(),
            places: HashMap::new(),
            file: file.to_owned(),
            news: Vec::new(),
            resting: false,
            incomplete: false,
            last_flush: Instant::now(),
        };
        let Ok(saved) = File::open(file) else {
            return journal;
        };
        let mut lines = 0;
        for line in BufReader::new(saved).lines().map_while(Result::ok) {
            // The last line may be cut short by a crash.
            let Ok(row) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            lines += 1;
            if let Some(epoch) = row["epoch"].as_str() {
                epoch.clone_into(&mut journal.epoch);
            } else if let Some(item) = Item::load(&row) {
                journal.head = journal.head.max(item.changed);
                match journal.places.get(&item.id) {
                    Some(at) => journal.items[*at] = item,
                    None => {
                        journal.places.insert(item.id.clone(), journal.items.len());
                        journal.items.push(item);
                    }
                }
            }
        }
        if lines > journal.items.len() * 3 + 50 {
            journal.rewrite();
        }
        journal
    }

    /// Reads items from disk without rewriting or modifying the file (for cold-session inspection).
    pub fn peek(file: &Path) -> Vec<Item> {
        let Ok(saved) = File::open(file) else {
            return Vec::new();
        };
        let mut items: Vec<Item> = Vec::new();
        let mut places: HashMap<String, usize> = HashMap::new();
        for line in BufReader::new(saved).lines().map_while(Result::ok) {
            let Ok(row) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if let Some(item) = Item::load(&row) {
                match places.get(&item.id) {
                    Some(&at) => items[at] = item,
                    None => {
                        places.insert(item.id.clone(), items.len());
                        items.push(item);
                    }
                }
            }
        }
        items
    }

    /// Copies prior conversation items (optionally stopping after `up_to_turn_item`) into this
    /// fresh journal, stripping turn-local git checkpoint refs so parent and fork never collide.
    pub fn seed_fork(&mut self, source_items: &[Item], up_to_turn_item: Option<&str>) {
        let stop_before_user = up_to_turn_item.and_then(|target| {
            let turn_pos = source_items.iter().position(|it| it.id == target)?;
            source_items[turn_pos + 1..]
                .iter()
                .find(|it| it.body["kind"] == "turn")
                .and_then(|next_turn| {
                    next_turn.body["userItemId"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .or_else(|| Some(next_turn.id.clone()))
                })
        });
        let later_turns: std::collections::HashSet<String> = match up_to_turn_item {
            Some(target) => {
                let mut seen_target = false;
                let mut set = std::collections::HashSet::new();
                for it in source_items {
                    if it.body["kind"] == "turn" {
                        if it.id == target {
                            seen_target = true;
                        } else if seen_target {
                            set.insert(it.id.clone());
                        }
                    }
                }
                set
            }
            None => std::collections::HashSet::new(),
        };

        self.items.clear();
        self.places.clear();
        self.head = 0;
        for src in source_items {
            if stop_before_user.as_deref() == Some(src.id.as_str()) {
                break;
            }
            if src.body["kind"] == "turn" && later_turns.contains(&src.id) {
                break;
            }
            if src.turn.as_ref().is_some_and(|t| later_turns.contains(t)) {
                continue;
            }
            let mut body = src.body.clone();
            if body["kind"] == "turn" {
                if let Some(obj) = body.as_object_mut() {
                    obj.remove("checkpoint");
                }
                if body["state"] == "running" {
                    body["state"] = json!("completed");
                }
            }
            self.head += 1;
            let cloned = Item {
                id: src.id.clone(),
                body,
                turn: src.turn.clone(),
                helper: src.helper.clone(),
                revision: 1,
                sequence: self.head,
                changed: self.head,
                observed: src.observed,
                unsaved: false,
            };
            self.places.insert(cloned.id.clone(), self.items.len());
            self.items.push(cloned);
        }
        self.news.clear();
        self.rewrite();
    }

    /// Writes the file anew with what counts only.
    fn rewrite(&self) {
        let mut text = format!("{}\n", json!({ "epoch": self.epoch }));
        for item in &self.items {
            text.push_str(&item.save().to_string());
            text.push('\n');
        }
        if let Err(error) = write_whole(&self.file, text.as_bytes()) {
            eprintln!("[chat] could not save {}: {error}", self.file.display());
        }
    }

    /// False when it could not be written.
    fn append(&self, row: &Value) -> bool {
        let write = || {
            let new = !self.file.exists();
            if let Some(folder) = self.file.parent().filter(|_| new) {
                std::fs::create_dir_all(folder)?;
            }
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.file)?;
            let mut text = String::new();
            if new {
                text = format!("{}\n", json!({ "epoch": self.epoch }));
            }
            text.push_str(&row.to_string());
            text.push('\n');
            file.write_all(text.as_bytes())
        };
        let written = write();
        if let Err(error) = &written {
            eprintln!("[chat] could not save {}: {error}", self.file.display());
        }
        written.is_ok()
    }

    /// Persists any streamed text or tool output whose turn ended or was stopped before a whole frame arrived.
    pub fn flush_unsaved(&mut self) {
        let mut batch = String::new();
        let mut indices = Vec::new();
        for (at, item) in self.items.iter().enumerate() {
            if item.unsaved {
                batch.push_str(&item.save().to_string());
                batch.push('\n');
                indices.push(at);
            }
        }
        if indices.is_empty() {
            return;
        }
        let ok = self.append_raw(&batch);
        self.incomplete |= !ok;
        for at in indices {
            self.items[at].unsaved = false;
        }
        self.last_flush = Instant::now();
    }

    /// Periodic checkpoint flush so long-running streaming turns never lose more than a few seconds.
    pub fn flush_unsaved_if_due(&mut self) {
        if self.last_flush.elapsed() < FLUSH_EVERY {
            return;
        }
        if !self.items.iter().any(|it| it.unsaved) {
            return;
        }
        self.flush_unsaved();
    }

    fn append_raw(&self, payload: &str) -> bool {
        let write = || {
            let new = !self.file.exists();
            if let Some(folder) = self.file.parent().filter(|_| new) {
                std::fs::create_dir_all(folder)?;
            }
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.file)?;
            if new {
                let header = format!("{}\n", json!({ "epoch": self.epoch }));
                file.write_all(header.as_bytes())?;
            }
            file.write_all(payload.as_bytes())
        };
        let written = write();
        if let Err(error) = &written {
            eprintln!("[chat] could not save {}: {error}", self.file.display());
        }
        written.is_ok()
    }

    /// Puts it away, but for what a list of chats shows: what each side said last, and the last turn.
    /// Nothing may be done with the rest before [`Self::wake`]. False when there was nothing to do.
    pub fn rest(&mut self) -> bool {
        if self.resting {
            return false;
        }
        self.flush_unsaved();
        if self.incomplete || !self.news.is_empty() || !self.file.exists() {
            return false;
        }
        let last = |name: &str, value: &str| {
            let wanted = |it: &Item| it.body[name] == value;
            self.items.iter().rposition(wanted)
        };
        let kept = [
            last("role", "user"),
            last("role", "assistant"),
            last("kind", "message"),
            last("kind", "turn"),
        ];
        let mut at = 0;
        self.items.retain(|_| {
            at += 1;
            kept.contains(&Some(at - 1))
        });
        self.items.shrink_to_fit();
        let places = self.items.iter().enumerate();
        self.places = places.map(|(at, it)| (it.id.clone(), at)).collect();
        self.resting = true;
        true
    }

    /// Reads all of it again after [`Self::rest`].
    pub fn wake(&mut self) {
        if !std::mem::take(&mut self.resting) {
            return;
        }
        let whole = Self::open(&self.file);
        if !whole.items.is_empty() {
            (self.items, self.places) = (whole.items, whole.places);
        }
    }

    pub fn get(&self, id: &str) -> Option<&Item> {
        self.places.get(id).map(|at| &self.items[*at])
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// Adds or replaces an item and saves it.
    pub fn put(&mut self, id: &str, body: Value, turn: Option<&str>, helper: Option<&str>) {
        self.head += 1;
        let at = match self.places.get(id) {
            Some(at) => *at,
            None => {
                self.places.insert(id.to_owned(), self.items.len());
                self.items.push(Item {
                    id: id.to_owned(),
                    body: Value::Null,
                    turn: turn.map(Into::into),
                    helper: helper.map(Into::into),
                    revision: 0,
                    sequence: self.head,
                    changed: 0,
                    observed: now(),
                    unsaved: false,
                });
                self.items.len() - 1
            }
        };
        let item = &mut self.items[at];
        item.body = body;
        item.revision += 1;
        item.changed = self.head;
        item.unsaved = false;
        self.incomplete |= !self.append(&self.items[at].save());
        self.mark(id);
    }

    /// Changes an item that is there already.
    pub fn change(&mut self, id: &str, change: impl FnOnce(&mut Value)) {
        let Some(item) = self.get(id) else { return };
        let mut body = item.body.clone();
        change(&mut body);
        if body != item.body {
            self.put(id, body, None, None);
        }
    }

    /// Lets the text of a message grow, bumping its revision so paced renderers and reconnecting
    /// readers always advance immediately instead of waiting for turn end.
    pub fn grow(
        &mut self,
        id: &str,
        role: &str,
        text: &str,
        turn: Option<&str>,
        helper: Option<&str>,
    ) {
        if self.get(id).is_none() {
            let mut body = message(role, text);
            if role == "reasoning" {
                body["state"] = json!("running");
            }
            self.put(id, body, turn, helper);
            return;
        }
        if text.is_empty() {
            return;
        }
        let Some(at) = self.places.get(id).copied() else {
            return;
        };
        self.head += 1;
        let item = &mut self.items[at];
        if let Some(Value::String(whole)) = item.body["blocks"][0].get_mut("text") {
            whole.push_str(text);
            item.revision += 1;
            item.changed = self.head;
            item.unsaved = true;
        }
        self.mark(id);
    }

    /// Lets the text of a plan document grow during streaming without rewriting disk on every token.
    pub fn grow_plan(&mut self, id: &str, text: &str, turn: Option<&str>) {
        if self.get(id).is_none() {
            let body = json!({
                "kind": "status",
                "presentation": "plan-document",
                "text": text,
                "state": "running",
            });
            self.put(id, body, turn, None);
            return;
        }
        if text.is_empty() {
            return;
        }
        let Some(at) = self.places.get(id).copied() else {
            return;
        };
        self.head += 1;
        let item = &mut self.items[at];
        if let Some(Value::String(whole)) = item.body.get_mut("text") {
            whole.push_str(text);
            item.revision += 1;
            item.changed = self.head;
            item.unsaved = true;
        }
        self.mark(id);
    }

    /// Appends live tool stdout in memory without re-hashing or writing the whole file on every chunk.
    pub fn grow_tool_output(&mut self, id: &str, chunk: &str, max_bytes: usize) -> bool {
        if chunk.is_empty() {
            return false;
        }
        let Some(at) = self.places.get(id).copied() else {
            return false;
        };
        let cur_len = self.items[at].body["output"]["head"]
            .as_str()
            .map_or(0, str::len);
        if cur_len >= max_bytes {
            return false;
        }
        let room = max_bytes - cur_len;
        let mut end = chunk.len().min(room);
        while end > 0 && !chunk.is_char_boundary(end) {
            end -= 1;
        }
        if end == 0 {
            return false;
        }
        let added = &chunk[..end];
        self.head += 1;
        let item = &mut self.items[at];
        let mut head = item.body["output"]["head"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        head.push_str(added);
        let new_len = head.len();
        item.body["output"] = json!({
            "head": head,
            "byteLength": new_len,
            "truncated": true,
        });
        item.revision += 1;
        item.changed = self.head;
        item.unsaved = true;
        self.mark(id);
        true
    }

    fn mark(&mut self, id: &str) {
        if !self.news.iter().any(|it| it == id) {
            self.news.push(id.to_owned());
        }
    }

    /// Drops everything after an item, and the item too, to take a conversation back to before it.
    pub fn cut(&mut self, id: &str) -> Vec<String> {
        let Some(at) = self.places.get(id).copied() else {
            return Vec::new();
        };
        let gone: Vec<String> = self.items.drain(at..).map(|item| item.id).collect();
        self.places.retain(|_, place| *place < at);
        self.news.retain(|it| !gone.contains(it));
        self.head += 1;
        // Readers cannot follow a history that changed behind them.
        self.epoch = new_id();
        self.rewrite();
        gone
    }

    pub fn cursor(&self) -> Value {
        json!({ "epoch": self.epoch, "sequence": self.head })
    }

    /// What changed since the last call, for readers that follow.
    pub fn take_news(&mut self) -> Vec<Value> {
        let news = std::mem::take(&mut self.news);
        let mut published = Vec::with_capacity(news.len());
        for id in news {
            let Some(at) = self.places.get(&id) else {
                continue;
            };
            published.push(self.items[*at].publish());
        }
        published
    }

    /// Whole items changed after a cursor, for a reader that was away. None when it must start over.
    pub fn since(&self, cursor: &Value) -> Option<Vec<Value>> {
        if cursor["epoch"] != self.epoch.as_str() {
            return None;
        }
        let sequence = cursor["sequence"].as_u64().filter(|it| *it <= self.head)?;
        let changed = self
            .items
            .iter()
            .filter(|it| it.changed > sequence || self.news.contains(&it.id));
        Some(changed.map(Item::publish).collect())
    }

    /// The newest items, or those before a cursor, or those after one.
    pub fn page(&self, direction: &str, cursor: &Value, limit: Option<u64>) -> Value {
        let limit = limit.map_or(PAGE, |it| it.clamp(1, 1000) as usize);
        let at = cursor["sequence"].as_u64().unwrap_or(0);
        let items: Vec<&Item> = match direction {
            "after" => self.items.iter().filter(|it| it.changed > at).collect(),
            "before" => self.items.iter().filter(|it| it.sequence < at).collect(),
            _ => self.items.iter().collect(),
        };
        let skipped = items.len().saturating_sub(limit);
        let (shown, more) = if direction == "after" {
            (&items[..items.len().min(limit)], items.len() > limit)
        } else {
            (&items[skipped..], skipped > 0)
        };
        let point = |item: Option<&&Item>| {
            item.map(|it| json!({ "epoch": self.epoch, "sequence": it.sequence }))
        };
        let next = match direction {
            "after" => shown
                .last()
                .map(|it| json!({ "epoch": self.epoch, "sequence": it.changed })),
            _ => point(shown.first()),
        };
        json!({
            "epoch": self.epoch,
            "direction": direction,
            "items": shown.iter().map(|it| it.publish()).collect::<Value>(),
            "removedItemIds": [],
            "window": {
                "oldest": point(shown.first()),
                "newest": point(shown.last()),
                "nextCursor": next.unwrap_or_else(|| if cursor.is_object() { cursor.clone() } else { self.cursor() }),
            },
            "liveCursor": self.cursor(),
            "hasOlder": direction != "after" && more,
            "hasNewer": direction == "after" && more,
        })
    }
}

pub fn message(role: &str, text: &str) -> Value {
    json!({ "kind": "message", "role": role, "blocks": [{ "type": "text", "text": text }] })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file() -> PathBuf {
        std::env::temp_dir().join(format!("gugugaga-test-{}/chat.jsonl", new_id()))
    }

    #[test]
    fn sends_growing_text_with_advancing_revisions_and_whole_bodies() {
        let mut journal = Journal::open(&file());
        journal.grow("a", "assistant", "你好", Some("t"), None);
        let first = &journal.take_news()[0];
        assert_eq!(first["revision"], json!(1));
        assert_eq!(first["body"]["blocks"][0]["text"], "你好");

        let mid_cursor = journal.cursor();
        journal.grow("a", "assistant", "😀!", Some("t"), None);
        let second = &journal.take_news()[0];
        assert_eq!(second["revision"], json!(2));
        assert_eq!(second["body"]["blocks"][0]["text"], "你好😀!");
        assert_eq!(second["turnScope"]["turnItemId"], "t");
        // Reconnecting after chunk 1 catches up to chunk 2 even before put() runs.
        assert_eq!(
            journal.since(&mid_cursor).unwrap()[0]["body"]["blocks"][0]["text"],
            "你好😀!"
        );

        journal.put("a", message("assistant", "你好😀!"), None, None);
        let saved = &journal.take_news()[0];
        assert_eq!(
            (&saved["revision"], &saved["body"]["blocks"][0]["text"]),
            (&json!(3), &json!("你好😀!"))
        );
        let start = json!({ "epoch": journal.epoch, "sequence": 0 });
        assert_eq!(
            journal.since(&start).unwrap()[0]["body"]["blocks"][0]["text"],
            "你好😀!"
        );
        assert!(journal
            .since(&json!({ "epoch": "x", "sequence": 0 }))
            .is_none());
    }

    #[test]
    fn outlasts_a_restart() {
        let file = file();
        let mut journal = Journal::open(&file);
        journal.put("a", message("user", "one"), None, None);
        journal.put("b", message("assistant", "two"), Some("t"), Some("helper"));
        journal.change("b", |body| body["blocks"][0]["text"] = json!("three"));
        std::fs::write(
            &file,
            std::fs::read_to_string(&file).unwrap() + "{\"itemId\":\"c",
        )
        .unwrap();
        let again = Journal::open(&file);
        assert_eq!(
            (again.epoch.as_str(), again.head),
            (journal.epoch.as_str(), 3)
        );
        assert_eq!(again.get("b").unwrap().text(), "three");
        assert_eq!(
            again.get("b").unwrap().publish(),
            journal.get("b").unwrap().publish()
        );
        std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    #[test]
    fn comes_back_whole_after_a_rest() {
        let file = file();
        let mut journal = Journal::open(&file);
        for at in 0..30 {
            let role = if at % 2 == 0 { "user" } else { "assistant" };
            journal.put(
                &format!("m{at}"),
                message(role, &format!("text {at}")),
                None,
                None,
            );
        }
        // The turn was stopped before this became whole.
        journal.grow("half", "assistant", "only so ", None, None);
        journal.grow("half", "assistant", "far", None, None);
        journal.put(
            "turn",
            json!({ "kind": "turn", "state": "interrupted" }),
            None,
            None,
        );
        assert!(!journal.rest(), "readers have yet to hear of it");
        journal.take_news();
        let page = journal.page("tail", &Value::Null, None);
        let cursor = json!({ "epoch": journal.epoch, "sequence": 20 });
        let since = journal.since(&cursor);

        assert!(journal.rest());
        let kept: Vec<&str> = journal.items().iter().map(|it| it.id.as_str()).collect();
        assert_eq!(kept, ["m28", "half", "turn"]);
        journal.wake();
        assert_eq!(journal.page("tail", &Value::Null, None), page);
        assert_eq!(journal.since(&cursor), since);
        journal.put("m30", message("user", "more"), None, None);
        assert_eq!(journal.take_news().len(), 1);

        // What could not be written is not thrown away.
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        journal.put("m31", message("user", "lost?"), None, None);
        journal.take_news();
        assert!(!journal.rest());
        assert_eq!(journal.items().len(), 34);
        std::fs::remove_dir(file).unwrap();
    }

    #[test]
    fn pages_backwards_and_catches_up() {
        let mut journal = Journal::open(&file());
        for number in 0..5 {
            journal.put(&number.to_string(), message("user", "x"), None, None);
        }
        let page = journal.page("tail", &Value::Null, Some(2));
        assert_eq!(
            (page["items"][0]["itemId"].as_str(), &page["hasOlder"]),
            (Some("3"), &json!(true))
        );
        let page = journal.page("before", &page["window"]["nextCursor"], Some(9));
        assert_eq!(
            (page["items"].as_array().unwrap().len(), &page["hasOlder"]),
            (3, &json!(false))
        );
        journal.change("0", |body| body["role"] = json!("assistant"));
        let page = journal.page("after", &json!({ "sequence": 5 }), None);
        assert_eq!(page["items"][0]["itemId"], "0");
        let gone = journal.cut("3");
        assert_eq!(gone, ["3", "4"]);
        assert!(journal.get("4").is_none() && journal.get("2").is_some());
        std::fs::remove_dir_all(journal.file.parent().unwrap()).unwrap();
    }

    #[test]
    fn batches_tool_output_in_memory_and_flushes_periodically() {
        let path = file();
        let mut journal = Journal::open(&path);
        journal.put(
            "tool:1",
            json!({ "kind": "tool-call", "name": "Bash", "input": {}, "state": "running" }),
            None,
            None,
        );
        let size_after_put = std::fs::metadata(&path).unwrap().len();
        let mut grown = 0;
        let mut stopped = false;
        for i in 0..50 {
            if journal.grow_tool_output("tool:1", &format!("line {i}\n"), 128) {
                grown += 1;
            } else {
                stopped = true;
            }
        }
        assert!(grown > 0 && stopped);
        // No synchronous file write happened per stdout chunk.
        assert_eq!(std::fs::metadata(&path).unwrap().len(), size_after_put);
        let head = journal.get("tool:1").unwrap().body["output"]["head"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(head.len() == 128 && head.starts_with("line 0\n"));

        // Due flush persists all unsaved state in a single batch append.
        journal.last_flush = Instant::now() - FLUSH_EVERY - Duration::from_millis(10);
        journal.flush_unsaved_if_due();
        assert!(std::fs::metadata(&path).unwrap().len() > size_after_put);

        let reopened = Journal::open(&path);
        assert_eq!(
            reopened.get("tool:1").unwrap().body["output"]["head"]
                .as_str()
                .unwrap(),
            head
        );
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn peeks_cold_and_seeds_fork_up_to_selected_turn() {
        let path = file();
        let fork_path = path.with_file_name("fork.jsonl");
        let mut journal = Journal::open(&path);
        journal.put("u1", message("user", "first question"), None, None);
        journal.put(
            "t1",
            json!({
                "kind": "turn",
                "userItemId": "u1",
                "state": "completed",
                "checkpoint": { "repoRoot": "/tmp/r", "preTree": "aaa", "postTree": "bbb" }
            }),
            None,
            None,
        );
        journal.put("a1", message("assistant", "first answer"), Some("t1"), None);
        journal.put("u2", message("user", "second question"), None, None);
        journal.put(
            "t2",
            json!({ "kind": "turn", "userItemId": "u2", "state": "completed" }),
            None,
            None,
        );
        journal.put(
            "a2",
            message("assistant", "second answer"),
            Some("t2"),
            None,
        );

        let peeked = Journal::peek(&path);
        assert_eq!(peeked.len(), 6);

        let mut forked = Journal::open(&fork_path);
        forked.seed_fork(&peeked, Some("t1"));
        assert_eq!(forked.items().len(), 3);
        assert!(forked.get("a1").is_some() && forked.get("u2").is_none());
        assert!(forked.get("t1").unwrap().body.get("checkpoint").is_none());

        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
