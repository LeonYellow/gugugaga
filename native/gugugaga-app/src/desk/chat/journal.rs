//! What the backend tells of a chat, in the shape the page shows it.

use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    User,
    Agent,
    /// What an agent thinks before it answers.
    Thought,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Running,
    Done,
    Failed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tool {
    pub name: String,
    pub input: Value,
    pub output: String,
    pub state: State,
    /// The helper it called, as the backend tells of it.
    pub helper: Value,
}

/// Disk-level file change summary captured by Shadow Git Index checkpoints for one turn.
#[derive(Clone, Debug, PartialEq)]
pub struct TurnCheckpoint {
    pub has_git_trees: bool,
    pub files: Vec<super::tools::Change>,
}

/// Everything an agent does about what it was told, from beginning to end.
#[derive(Clone, Debug, PartialEq)]
pub struct Turn {
    pub id: String,
    pub running: bool,
    pub started: u64,
    /// How long it took, in milliseconds.
    pub took: u64,
    pub outcome: String,
    /// Which provider and model answered this turn (empty on legacy records).
    pub agent: String,
    pub model: String,
    /// The originating user message item id for this turn (if present).
    pub user_item_id: Option<String>,
    /// Context tokens used at the end of this turn (`input + cache + output`), if reported.
    pub context_used: Option<u64>,
    /// Context window size for this turn, if reported.
    pub context_window: Option<u64>,
    pub checkpoint: Option<TurnCheckpoint>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    Said {
        role: Role,
        text: String,
        images: Vec<String>,
        /// When it was all there, if that is known.
        ended: Option<u64>,
    },
    Tool(Tool),
    Turn(Turn),
    /// An approval or a question, as the backend describes it.
    Ask(Value),
    /// A structured plan document produced in Plan Mode (`presentation == "plan-document"`).
    Plan {
        text: String,
        file_path: Option<String>,
        running: bool,
    },
    Note {
        text: String,
        failed: bool,
    },
}

/// Why the app itself wrote to the agent, or which sibling session sent a cross-session message.
#[derive(Clone, Debug, PartialEq)]
pub enum Cause {
    /// A new bot is to introduce itself.
    Created,
    /// The bot was given a workspace of this name.
    TookOver(String),
    /// Sent from another structured chat session (holds only `fromChatId`; title is resolved live).
    FromChat(String),
    /// Injected automatically by `/goal` after a verification command failed.
    Goal { round: u32, max_rounds: u32 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: String,
    /// The turn it belongs to.
    pub turn: Option<String>,
    /// The helper that did it, if not the agent itself.
    pub helper: Option<String>,
    pub at: u64,
    pub sequence: u64,
    pub cause: Option<Cause>,
    /// True when this user message was injected mid-turn as a steer.
    pub steered: bool,
    pub body: Body,
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

impl Item {
    pub fn read(value: &Value) -> Option<Self> {
        let body = &value["body"];
        let state = match body["state"].as_str() {
            Some("running") => State::Running,
            Some("failed") => State::Failed,
            _ => State::Done,
        };
        let given = &body["tookOver"];
        let cause = match body["origin"].as_str() {
            Some("bot-created") => Some(Cause::Created),
            Some("took-over") => Some(Cause::TookOver(text(&given["workspace"]))),
            Some("from-chat") => body["fromChat"]["chatId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|s| Cause::FromChat(s.to_owned())),
            Some("goal") => Some(Cause::Goal {
                round: body["goal"]["round"].as_u64().unwrap_or(1) as u32,
                max_rounds: body["goal"]["maxRounds"].as_u64().unwrap_or(5) as u32,
            }),
            _ => None,
        };
        let steered = body["via"].as_str() == Some("steer");
        let body = match body["kind"].as_str()? {
            "message" => {
                let blocks = || body["blocks"].as_array().into_iter().flatten();
                let of = |kind: &str, name: &str| -> Vec<String> {
                    let found = blocks().filter(|it| it["type"] == kind);
                    found.map(|it| text(&it[name])).collect()
                };
                Body::Said {
                    role: match body["role"].as_str()? {
                        "user" => Role::User,
                        "reasoning" => Role::Thought,
                        _ => Role::Agent,
                    },
                    // Of a workspace the user may have said what they want there; cross-session messages keep their own text.
                    text: match &cause {
                        Some(Cause::Created | Cause::TookOver(_)) => text(&given["goal"]),
                        _ => of("text", "text").join("\n\n"),
                    },
                    images: blocks()
                        .filter_map(crate::backend::chat::image_ref)
                        .collect(),
                    ended: body["completedAt"].as_u64(),
                }
            }
            "tool-call" => Body::Tool(Tool {
                name: text(&body["name"]),
                input: body["input"].clone(),
                output: text(&body["output"]["head"]),
                state,
                helper: body["helper"].clone(),
            }),
            "turn" => {
                let started = body["startedAt"].as_u64().unwrap_or(0);
                let ended = body["completedAt"].as_u64().unwrap_or(started);
                let checkpoint = body["checkpoint"].as_object().map(|cp| {
                    let has_git_trees = cp.get("repoRoot").is_some_and(Value::is_string)
                        && cp.get("preTree").is_some_and(Value::is_string)
                        && cp.get("postTree").is_some_and(Value::is_string);
                    let files = cp
                        .get("files")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .map(|f| super::tools::Change {
                            path: text(&f["path"]),
                            lines: text(&f["diff"]),
                            added: f["added"].as_u64().unwrap_or(0) as usize,
                            removed: f["removed"].as_u64().unwrap_or(0) as usize,
                        })
                        .collect();
                    TurnCheckpoint {
                        has_git_trees,
                        files,
                    }
                });
                let (context_used, context_window) = {
                    let cu = &body["contextUsage"];
                    let used_obj = &cu["used"];
                    let usage = &used_obj["usage"];
                    let sum = usage["inputTokens"].as_u64().unwrap_or(0)
                        + usage["cacheCreationInputTokens"].as_u64().unwrap_or(0)
                        + usage["cacheReadInputTokens"].as_u64().unwrap_or(0)
                        + usage["outputTokens"].as_u64().unwrap_or(0);
                    let used = used_obj["usedTokens"]
                        .as_u64()
                        .or((sum > 0).then_some(sum))
                        .filter(|&n| n > 0);
                    let win = cu["window"]["tokens"]
                        .as_u64()
                        .or_else(|| used_obj["windowTokens"].as_u64())
                        .filter(|&n| n > 0);
                    (used, win)
                };
                Body::Turn(Turn {
                    id: text(&body["turnId"]),
                    running: state == State::Running,
                    started,
                    took: body["durationMs"]
                        .as_u64()
                        .unwrap_or(ended.saturating_sub(started)),
                    outcome: text(&body["outcome"]),
                    agent: text(&body["agent"]),
                    model: text(&body["model"]),
                    user_item_id: body["userItemId"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned),
                    context_used,
                    context_window,
                    checkpoint,
                })
            }
            "approval" | "question" => Body::Ask(body.clone()),
            "status" if body["presentation"].as_str() == Some("plan-document") => Body::Plan {
                text: text(&body["text"]),
                file_path: body["filePath"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                running: state == State::Running,
            },
            "status" => Body::Note {
                text: text(&body["text"]),
                failed: body["tone"] == "error",
            },
            _ => return None,
        };
        Some(Self {
            id: value["itemId"].as_str()?.to_owned(),
            turn: value["turnScope"]["turnItemId"].as_str().map(Into::into),
            helper: value["agentId"].as_str().map(Into::into),
            at: value["observedAt"].as_u64().unwrap_or(0),
            sequence: value["sequence"].as_u64().unwrap_or(0),
            cause,
            steered,
            body,
        })
    }
}

#[derive(Default)]
pub struct Journal {
    pub items: Vec<Item>,
    places: HashMap<String, usize>,
    members: HashMap<String, Vec<usize>>,
    /// Questions outside the loaded page, until their original rows come into view.
    older_prompts: HashMap<String, Item>,
    /// Where older items go on, if there are any.
    pub older: Option<Value>,
    /// How far this goes, for catching up later. Null when only starting over helps.
    pub cursor: Value,
}

impl Journal {
    /// One that is only read.
    pub fn of(items: Vec<Item>) -> Self {
        let mut journal = Self {
            items,
            ..Self::default()
        };
        journal.count();
        journal
    }

    fn count(&mut self) {
        let ids = self.items.iter().enumerate();
        self.places = ids.map(|(at, it)| (it.id.clone(), at)).collect();
        self.members.clear();
        for (index, item) in self.items.iter().enumerate() {
            if let Some(turn) = &item.turn {
                self.members.entry(turn.clone()).or_default().push(index);
            }
        }
    }

    /// Tool completions from older turns may arrive after the next turn has begun.
    pub fn in_turn(&self, id: &str) -> impl Iterator<Item = &Item> {
        self.members
            .get(id)
            .into_iter()
            .flatten()
            .map(|&at| &self.items[at])
    }

    pub fn get(&self, id: &str) -> Option<&Item> {
        self.places
            .get(id)
            .map(|at| &self.items[*at])
            .or_else(|| self.older_prompts.get(id))
    }

    /// Starts over with the newest page.
    pub fn open(&mut self, page: &Value) {
        let items = page["items"].as_array().into_iter().flatten();
        self.items = items.filter_map(Item::read).collect();
        self.older_prompts = page["olderPrompts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Item::read)
            .map(|it| (it.id.clone(), it))
            .collect();
        self.older = (page["hasOlder"] == true).then(|| page["window"]["nextCursor"].clone());
        self.cursor = page["liveCursor"].clone();
        self.count();
    }

    /// Puts a page of older items before the others.
    pub fn reach_back(&mut self, page: &Value) {
        let items = page["items"].as_array().into_iter().flatten();
        let mut items: Vec<Item> = items
            .filter_map(Item::read)
            .filter(|it| !self.places.contains_key(&it.id))
            .collect();
        for item in &items {
            self.older_prompts.remove(&item.id);
        }
        items.append(&mut self.items);
        self.items = items;
        self.older = (page["hasOlder"] == true).then(|| page["window"]["nextCursor"].clone());
        self.count();
    }

    /// Takes in what is new. False when something in between was missed, and only starting over helps.
    pub fn take(&mut self, batch: &Value) -> bool {
        self.cursor = Value::Null;
        for change in batch["items"].as_array().into_iter().flatten() {
            let Some(mut item) = Item::read(change) else {
                continue;
            };
            let known = self.places.get(&item.id).copied();
            let first = self.items.first().map_or(0, |it| it.sequence);
            if known.is_none() && self.older.is_some() && item.sequence < first {
                // It comes with the older ones, once they are wanted.
                if matches!(&item.body, Body::Ask(body) if body["resolution"]["state"] == "pending")
                {
                    self.older_prompts.insert(item.id.clone(), item);
                } else {
                    self.older_prompts.remove(&item.id);
                }
                continue;
            }
            let more = &change["textAppend"];
            if more.is_object() {
                // Of a text that grows only the end comes.
                let before = known.and_then(|at| match &self.items[at].body {
                    Body::Said { text, .. } => Some(text),
                    _ => None,
                });
                let from = more["from"].as_u64().unwrap_or(0) as usize;
                let Some(before) = before.filter(|it| it.encode_utf16().count() == from) else {
                    return false;
                };
                let whole = format!("{before}{}", more["text"].as_str().unwrap_or_default());
                if let Body::Said { text, .. } = &mut item.body {
                    *text = whole;
                }
            }
            match known {
                Some(at) => {
                    let changed = self.items[at].turn != item.turn;
                    self.items[at] = item;
                    if changed {
                        self.count();
                    }
                }
                None => {
                    if let Some(turn) = &item.turn {
                        self.members
                            .entry(turn.clone())
                            .or_default()
                            .push(self.items.len());
                    }
                    self.places.insert(item.id.clone(), self.items.len());
                    self.items.push(item);
                }
            }
        }
        self.cursor = batch["cursor"].clone();
        true
    }

    /// What the user wrote, each with its item. The same words sent twice in a row count once.
    pub fn sent(&self) -> impl Iterator<Item = (&str, &str)> {
        let mut last = "";
        self.items.iter().filter_map(move |it| {
            let Body::Said { role, text, .. } = &it.body else {
                return None;
            };
            let is_own = *role == Role::User && it.helper.is_none();
            let is_new = is_own && !text.is_empty() && text != last;
            is_new.then(|| {
                last = text;
                (it.id.as_str(), text.as_str())
            })
        })
    }

    /// The turn that goes on, if one does.
    pub fn running(&self) -> Option<&Turn> {
        let turns = self.items.iter().rev().find_map(|it| match &it.body {
            Body::Turn(turn) => Some(turn),
            _ => None,
        });
        turns.filter(|it| it.running)
    }

    /// Where the item of that turn is.
    pub fn running_at(&self) -> Option<usize> {
        let is_turn = |it: &Item| matches!(it.body, Body::Turn(_));
        let last = self.items.iter().rposition(is_turn)?;
        self.running().map(|_| last)
    }

    pub fn is_running(&self, id: &str) -> bool {
        let item = self.get(id);
        item.is_some_and(|it| matches!(&it.body, Body::Turn(turn) if turn.running))
    }
}

/// Something the user wrote, as the backend takes it.
pub fn message(text: &str, images: &[String]) -> Value {
    let mut blocks: Vec<Value> = images
        .iter()
        .map(|it| json!({ "type": "image-ref", "path": it }))
        .collect();
    if !text.is_empty() || blocks.is_empty() {
        blocks.push(json!({ "type": "text", "text": text }));
    }
    json!({ "kind": "message", "role": "user", "blocks": blocks })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(id: &str, text: &str, more: Value) -> Value {
        let mut item = json!({
            "itemId": id, "sequence": 1, "observedAt": 5,
            "body": { "kind": "message", "role": "assistant", "blocks": [{ "type": "text", "text": text }] },
        });
        if more.is_object() {
            item["textAppend"] = more;
        }
        item
    }

    fn take(journal: &mut Journal, item: Value) -> bool {
        journal.take(&json!({ "items": [item], "cursor": { "sequence": 1 } }))
    }

    fn text_of(journal: &Journal, id: &str) -> String {
        match &journal.get(id).unwrap().body {
            Body::Said { text, .. } => text.clone(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn lets_text_grow() {
        let mut journal = Journal::default();
        assert!(take(&mut journal, said("a", "你好😀", Value::Null)));
        assert!(take(
            &mut journal,
            said("a", "", json!({ "from": 4, "text": "！" }))
        ));
        assert_eq!(text_of(&journal, "a"), "你好😀！");
        // The end of it comes with nothing new, and what there is stays.
        assert!(take(
            &mut journal,
            said("a", "", json!({ "from": 5, "text": "" }))
        ));
        assert_eq!(text_of(&journal, "a"), "你好😀！");
        assert!(!journal.cursor.is_null());
        assert!(!take(
            &mut journal,
            said("a", "", json!({ "from": 9, "text": "x" }))
        ));
        assert!(journal.cursor.is_null());
        assert!(!take(
            &mut journal,
            said("b", "", json!({ "from": 1, "text": "x" }))
        ));
    }

    #[test]
    fn shows_of_what_the_app_wrote_only_what_the_user_said() {
        let read = |origin: &str, more: Value| {
            let blocks = json!([{ "type": "text", "text": "[for the agent only]" }]);
            let body = json!({
                "kind": "message", "role": "user", "blocks": blocks, "origin": origin, "tookOver": more,
            });
            let item = Item::read(&json!({ "itemId": "a", "body": body })).unwrap();
            let Body::Said { text, .. } = item.body else {
                panic!("not a message");
            };
            (item.cause, text)
        };
        let given = json!({ "workspace": "cart", "goal": "merge it" });
        let took = Some(Cause::TookOver("cart".into()));
        assert_eq!(read("took-over", given), (took.clone(), "merge it".into()));
        let given = json!({ "workspace": "cart", "goal": null });
        assert_eq!(read("took-over", given), (took, String::new()));
        assert_eq!(
            read("bot-created", Value::Null),
            (Some(Cause::Created), String::new())
        );
        assert_eq!(
            read("card-answer", Value::Null),
            (None, "[for the agent only]".into())
        );
    }

    #[test]
    fn pending_card_outside_the_loaded_page_survives_until_resolution() {
        let mut journal = Journal::default();
        let question = json!({"itemId":"earlier","sequence":3,
            "body":{"kind":"question","delivery":"async","question":"Which?",
                "resolution":{"state":"pending"}}});
        let tail = json!({"itemId":"later","sequence":18,
            "body":{"kind":"message","role":"assistant","blocks":[{"type":"text","text":"done"}]}});
        journal.open(
            &json!({"hasOlder":true, "window":{"nextCursor":{"sequence":18}},
           "items":[tail],"olderPrompts":[question]}),
        );
        assert_eq!(journal.items.len(), 1);
        assert!(
            matches!(&journal.get("earlier").unwrap().body,Body::Ask(ask) if ask["delivery"]=="async")
        );
        let mut settled = question.clone();
        settled["body"]["resolution"]["state"] = json!("resolved");
        assert!(journal.take(&json!({"items":[settled]})));
        assert!(journal.get("earlier").is_none());
        journal.reach_back(&json!({"items":[settled]}));
        assert_eq!(journal.items.len(), 2);
        assert!(
            matches!(&journal.get("earlier").unwrap().body,Body::Ask(ask) if ask["resolution"]["state"]=="resolved")
        );
    }

    #[test]
    fn turn_members_stay_ordered_after_prepend_late_update_and_reassignment() {
        let mut journal = Journal::default();
        let item = |id: &str, n: u64, scope: &str| {
            json!({
                "itemId":id, "sequence":n, "turnScope":{"kind":"turn","turnItemId":scope},
                "body":{"kind":"tool-call","name":"Read","state":"completed","input":{"path":"fig.png"}}
            })
        };
        let ids = |j: &Journal, id: &str| j.in_turn(id).map(|it| it.id.clone()).collect::<Vec<_>>();
        journal.open(&json!({"items":[item("b",2,"one"),item("c",3,"two")]}));
        journal.reach_back(&json!({"items":[item("a",1,"one")]}));
        assert!(journal.take(&json!({"items":[item("late",4,"one"),item("a",1,"one")]})));
        assert_eq!(ids(&journal, "one"), ["a", "b", "late"]);
        assert!(journal.take(&json!({"items":[item("b",2,"two")]})));
        assert_eq!(ids(&journal, "one"), ["a", "late"]);
        assert_eq!(ids(&journal, "two"), ["b", "c"]);
    }

    #[test]
    fn reads_older_pages() {
        let page = |ids: &[&str], older: bool| {
            let items: Vec<Value> = ids.iter().map(|it| said(it, it, Value::Null)).collect();
            json!({ "items": items, "hasOlder": older, "window": { "nextCursor": { "sequence": 1 } } })
        };
        let mut journal = Journal::default();
        journal.open(&page(&["c", "d"], true));
        assert!(journal.older.is_some());
        // Something from before the page changed, which is not the newest for that.
        let mut old = said("a", "a", Value::Null);
        old["sequence"] = json!(0);
        assert!(take(&mut journal, old));
        assert_eq!(journal.items.len(), 2);
        journal.reach_back(&page(&["a", "b", "c"], false));
        let ids: Vec<&str> = journal.items.iter().map(|it| it.id.as_str()).collect();
        assert_eq!(ids, ["a", "b", "c", "d"]);
        assert!(journal.older.is_none());
        assert_eq!(text_of(&journal, "d"), "d");
    }

    #[test]
    fn knows_what_the_user_sent() {
        let mut journal = Journal::default();
        for (at, (role, text)) in [
            ("user", "a"),
            ("assistant", "b"),
            ("user", "a"),
            ("user", ""),
            ("user", "c"),
        ]
        .into_iter()
        .enumerate()
        {
            let mut item = said(&at.to_string(), text, Value::Null);
            item["body"]["role"] = json!(role);
            assert!(take(&mut journal, item));
        }
        let sent: Vec<(&str, &str)> = journal.sent().collect();
        assert_eq!(sent, [("0", "a"), ("4", "c")]);
    }

    #[test]
    fn keeps_embedded_and_referenced_pictures_alongside_text() {
        let item = Item::read(&json!({"itemId":"pic","body":{
            "kind":"message","role":"assistant","blocks":[
                {"type":"text","text":"preview"},
                {"type":"image","mimeType":"image/png","data":"YWJj"},
                {"type":"image-ref","path":"output.png"}
            ]
        }}))
        .unwrap();
        assert!(
            matches!(item.body, Body::Said{role:Role::Agent,text,images,..}
            if text == "preview" && images == ["data:image/png;base64,YWJj", "output.png"])
        );
    }

    #[test]
    fn writes_what_it_can_read() {
        let body = message("hi", &["/a.png".into()]);
        let item = Item::read(&json!({ "itemId": "x", "body": body })).unwrap();
        let Body::Said {
            role, text, images, ..
        } = item.body
        else {
            panic!("not a message")
        };
        assert_eq!((role, text.as_str(), images.len()), (Role::User, "hi", 1));
    }
}
