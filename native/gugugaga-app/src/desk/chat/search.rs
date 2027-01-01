//! Finds places in a conversation: by a text, or among what the user said in it. What is older than
//! what is shown gets read on the way.

use gugugaga_kit::element::icon;
use gugugaga_kit::list::Landing;
use gugugaga_kit::prose::count_matches;
use gugugaga_kit::terminal::Found;
use serde_json::{json, Value};
use std::rc::Rc;
use std::time::Duration;

use super::journal::{Body, Role};
use super::page;
use super::Chat;
use crate::backend::now;
use crate::desk::palette::{Goal, Palette};
use crate::desk::sidebar::ago;
use crate::desk::Desk;

/// How many older items are read at once by somebody who wants to see all of them.
const MANY: usize = 1000;

struct Saying {
    item: String,
    text: String,
    pictures: u64,
    at: u64,
}

/// What the user said in a chat, to go back to it.
#[derive(Default)]
pub struct Sayings {
    chat: String,
    pub loading: bool,
    all: Vec<Saying>,
}

impl Sayings {
    fn read(chat: &str, outline: &Value) -> Self {
        let entries = outline["entries"].as_array().into_iter().flatten();
        let all = entries.filter_map(|it| {
            Some(Saying {
                item: it["itemId"].as_str()?.to_owned(),
                text: it["preview"].as_str().unwrap_or_default().trim().to_owned(),
                pictures: it["imageCount"].as_u64().unwrap_or(0),
                at: it["timestamp"].as_u64().unwrap_or(0),
            })
        });
        Self {
            chat: chat.to_owned(),
            loading: false,
            all: all.collect(),
        }
    }
}

/// Every occurrence of `text` in user messages, answers, code blocks, and tool commands/outputs.
/// Each entry is `(item_id, block_part_index, occurrence_index_in_part)`.
fn look(chat: &Chat, text: &str) -> Vec<super::Spot> {
    let q = text.trim();
    let mut found = Vec::new();
    if q.is_empty() {
        return found;
    }
    let mut book = chat.book.borrow_mut();
    for at in 0..book.journal.items.len() {
        let item_id = book.journal.items[at].id.clone();
        let said = page::parts_of(&mut book, at);
        if !said.is_empty() {
            for (part, chunk) in said.iter().enumerate() {
                let n = count_matches(chunk, q);
                for occ in 0..n {
                    found.push((item_id.clone(), part, occ));
                }
            }
            continue;
        }
        // Also search tool commands / descriptions and unfolded thoughts.
        match &book.journal.items[at].body {
            Body::Tool(tool) => {
                let cmd = tool.input["command"]
                    .as_str()
                    .or_else(|| tool.input["file_path"].as_str())
                    .or_else(|| tool.input["pattern"].as_str())
                    .unwrap_or_default();
                let n = count_matches(cmd, q);
                for occ in 0..n {
                    found.push((item_id.clone(), 0, occ));
                }
            }
            Body::Said {
                role: Role::Thought,
                text: thought,
                ..
            } if book.open.contains(&format!("step {item_id}")) => {
                let n = count_matches(thought, q);
                for occ in 0..n {
                    found.push((item_id.clone(), 0, occ));
                }
            }
            _ => {}
        }
    }
    found
}

fn count(chat: &Chat) -> Found {
    Found {
        count: chat.found.len(),
        at: chat.at.map_or(0, |it| it + 1),
    }
}

impl Desk {
    /// Looks for a text in all that was said. None when that is no chat.
    pub(in crate::desk) fn look_in_chat(&mut self, id: &str, text: &str) -> Option<Found> {
        let chat = self.chats.get_mut(id)?;
        chat.last_find = text.to_owned();
        chat.found = look(chat, text);
        // Start at the first match in chat reading order (top to bottom).
        chat.at = if chat.found.is_empty() { None } else { Some(0) };
        chat.landing = Landing::Near;
        if !text.trim().is_empty() {
            self.reach_back(id, MANY);
        }
        self.show_found(id)
    }

    /// More was said or read, and what is looked for can be in there too.
    pub(super) fn look_again(&mut self, id: &str) {
        let Some(find) = self.find.as_mut().filter(|it| it.leaf == id) else {
            return;
        };
        let Some(chat) = self.chats.get_mut(id).filter(|_| !find.text.is_empty()) else {
            return;
        };
        let shown = chat.at.and_then(|at| chat.found.get(at).cloned());
        chat.found = look(chat, &find.text);
        chat.at = shown.and_then(|it| chat.found.iter().position(|spot| *spot == it));
        if chat.at.is_none() {
            chat.at = (!chat.found.is_empty()).then_some(0);
            self.show_found(id);
        }
        if let (Some(find), Some(chat)) = (self.find.as_mut(), self.chats.get(id)) {
            find.found = count(chat);
        }
        self.reach_back(id, MANY);
    }

    pub(in crate::desk) fn look_further_in_chat(&mut self, id: &str, by: isize) -> Option<Found> {
        let chat = self.chats.get_mut(id)?;
        let total = chat.found.len() as isize;
        chat.at = chat
            .at
            .map(|at| (at as isize + by).rem_euclid(total.max(1)) as usize);
        chat.landing = Landing::Near;
        self.show_found(id)
    }

    /// Goes to what was found, unfolds the turn/run it is hidden in, and expands cut messages/code blocks.
    fn show_found(&mut self, id: &str) -> Option<Found> {
        let chat = self.chats.get_mut(id)?;
        chat.active_occ = None;
        if let Some((item, part, occ)) = chat.at.and_then(|at| chat.found.get(at)).cloned() {
            chat.active_occ = Some(occ);
            let mut book = chat.book.borrow_mut();
            let turn = book.journal.get(&item).and_then(|it| it.turn.clone());
            let mut latest = book.journal.items.iter().rev();
            let is_last = latest.find(|it| page::is_answer(it));
            if let Some(turn) = turn.filter(|_| is_last.is_none_or(|it| it.id != item)) {
                book.open.insert(turn);
            }
            // Auto-expand cut user message or cut code block so the match is visible.
            book.whole.insert(item.clone());
            book.whole.insert(format!("{part} {item}"));
            chat.steps += 1;
        }
        Some(count(chat))
    }

    /// Reads what was said before, at most so many items of it.
    pub(super) fn reach_back(&mut self, id: &str, most: usize) {
        let Some(chat) = self.chats.get_mut(id) else {
            return;
        };
        let older = chat.book.borrow().journal.older.clone();
        let Some(cursor) = older.filter(|_| !chat.reaching_back) else {
            return;
        };
        chat.reaching_back = true;
        let own = id.to_owned();
        let request = json!({
            "sessionId": id, "direction": "before", "cursor": cursor, "limit": most,
        });
        self.client
            .call("agentSession.history", request, move |desk, answer| {
                let Some(chat) = desk.chats.get_mut(&own) else {
                    return;
                };
                chat.reaching_back = false;
                let heading = chat.heading.take();
                let Ok(answer) = answer else { return };
                {
                    let mut book = chat.book.borrow_mut();
                    book.journal.reach_back(&answer["page"]);
                    book.overview.take();
                }
                desk.look_again(&own);
                if let Some(item) = heading {
                    desk.go_to_message(&own, &item);
                }
                // All of it can be folded into what was there, which leaves as little above as before.
                desk.later(Duration::from_millis(50), move |desk| {
                    if desk.chats.get(&own).is_some_and(|it| it.nears_start) {
                        desk.reach_back(&own, super::PAGE);
                    }
                });
            });
    }

    /// Shows something that was said, however long ago.
    pub(super) fn go_to_message(&mut self, id: &str, item: &str) {
        let Some(chat) = self.chats.get_mut(id) else {
            return;
        };
        let is_known = chat.book.borrow().journal.get(item).is_some();
        if !is_known {
            let goes_on = chat.book.borrow().journal.older.is_some();
            chat.heading = goes_on.then(|| item.to_owned());
            return self.reach_back(id, MANY);
        }
        let spot = (item.to_owned(), 0, 0);
        (chat.found, chat.at) = (vec![spot.clone()], Some(0));
        self.find = self.find.take().filter(|it| it.leaf != id);
        self.show_found(id);
        // It is marked just long enough to be noticed.
        let own = id.to_owned();
        self.later(Duration::from_millis(1600), move |desk| {
            let Some(chat) = desk.chats.get_mut(&own) else {
                return;
            };
            if chat.found == [spot] && desk.find.as_ref().is_none_or(|it| it.leaf != own) {
                chat.at = None;
            }
        });
    }

    /// Offers all the user said in the current chat.
    pub(in crate::desk) fn open_sayings(&mut self) {
        let Some(id) = self.current_chat() else {
            return;
        };
        self.uncover();
        self.palette = Some(Palette::of_sayings(Sayings {
            chat: id.clone(),
            loading: true,
            all: Vec::new(),
        }));
        let request = json!({ "sessionId": id });
        let method = "agentSession.conversationOutline";
        self.client.call(method, request, move |desk, outline| {
            if let Some(palette) = desk.palette.as_mut() {
                palette.take_sayings(Sayings::read(&id, &outline.unwrap_or_default()));
            }
        });
    }

    /// The latest first.
    pub(in crate::desk) fn saying_goals(&self, sayings: &Sayings) -> Vec<Goal> {
        let all = sayings.all.iter().rev();
        all.map(|it| {
            let (chat, item) = (sayings.chat.clone(), it.item.clone());
            let title = match it.text.lines().next() {
                Some(line) => line.to_owned(),
                None if self.chinese => format!("{} 张图片", it.pictures),
                None => format!("{} pictures", it.pictures),
            };
            Goal {
                key: format!("saying-{}", it.item),
                sign: icon("text.bubble", 14.0, self.theme.muted_foreground),
                title,
                detail: String::new(),
                words: it.text.clone(),
                tail: ago(self.chinese, it.at, now()),
                go: Rc::new(move |desk| desk.go_to_message(&chat, &item)),
            }
        })
        .collect()
    }
}
