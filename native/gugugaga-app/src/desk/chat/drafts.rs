//! What was written to an agent and not sent. It outlasts the tab, the window and the app.

use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use super::composer::Writing;
use super::quotes::Quote;
use crate::desk::Desk;

/// How long it takes until something that is being written is put down.
const PAUSE: Duration = Duration::from_millis(400);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Draft {
    pub text: String,
    pub pictures: Vec<String>,
    pub quotes: Vec<Quote>,
    pub pasted_texts: Vec<String>,
}

impl Draft {
    fn read(value: &Value) -> Option<Self> {
        let list = |name: &str| value[name].as_array().into_iter().flatten();
        let paths = list("pictures").filter_map(|it| it.as_str().map(ToOwned::to_owned));
        let pasted = list("pastedTexts").filter_map(|it| it.as_str().map(ToOwned::to_owned));
        let draft = Self {
            text: value["text"].as_str().unwrap_or_default().to_owned(),
            pictures: paths.collect(),
            quotes: list("quotes").filter_map(Quote::read).collect(),
            pasted_texts: pasted.collect(),
        };
        (draft != Self::default()).then_some(draft)
    }

    fn keep(&self) -> Value {
        let quotes: Vec<Value> = self.quotes.iter().map(Quote::keep).collect();
        json!({
            "text": self.text,
            "pictures": self.pictures,
            "quotes": quotes,
            "pastedTexts": self.pasted_texts,
        })
    }
}

#[derive(Default)]
pub struct Drafts {
    known: HashMap<String, Draft>,
    /// The chats in which something was written since.
    changed: HashSet<String>,
    due: bool,
}

impl Drafts {
    pub fn get(&self, chat: &str) -> Option<&Draft> {
        self.known.get(chat)
    }

    /// Takes over what is written in a chat now, and says whether that is something else.
    pub fn put(&mut self, chat: &str, draft: Option<Draft>) -> bool {
        let draft = draft.filter(|it| *it != Draft::default());
        if self.known.get(chat) == draft.as_ref() {
            return false;
        }
        match draft {
            Some(draft) => self.known.insert(chat.to_owned(), draft),
            None => self.known.remove(chat),
        };
        true
    }
}

impl Desk {
    /// What was written before the app was closed is there again.
    pub(in crate::desk) fn recall_drafts(&mut self, kept: &Value) {
        for (chat, draft) in kept.as_object().into_iter().flatten() {
            if let Some(draft) = Draft::read(draft) {
                self.drafts.known.entry(chat.clone()).or_insert(draft);
            }
        }
        for (id, chat) in &mut self.chats {
            if let Some(draft) = self.drafts.known.get(id) {
                if chat.writing.is_blank() {
                    chat.writing.recall(draft);
                }
            }
        }
    }

    /// Something was written. Whether it differs is found out later, and only once for many letters.
    pub(super) fn note_draft(&mut self, chat: &str) {
        self.drafts.changed.insert(chat.to_owned());
        if !std::mem::replace(&mut self.drafts.due, true) {
            self.later(PAUSE, |desk| {
                desk.unchanged = true;
                desk.save_drafts();
            });
        }
    }

    pub(in crate::desk) fn save_drafts(&mut self) {
        self.drafts.due = false;
        let (mut set, mut remove) = (Map::new(), Vec::new());
        for id in std::mem::take(&mut self.drafts.changed) {
            let now = self.chats.get(&id).map(|it| it.writing.draft());
            if !self.drafts.put(&id, now) {
                continue;
            }
            match self.drafts.get(&id) {
                Some(draft) => {
                    set.insert(id, draft.keep());
                }
                None => remove.push(id),
            }
        }
        self.patch_drafts(set, remove);
    }

    /// Writes to a chat that was not in sight yet.
    pub(super) fn draft_in(&mut self, chat: &str, change: impl FnOnce(&mut Writing)) {
        let mut writing = Writing::default();
        if let Some(draft) = self.drafts.get(chat) {
            writing.recall(draft);
        }
        change(&mut writing);
        let draft = writing.draft();
        let kept = draft.keep();
        if self.drafts.put(chat, Some(draft)) {
            let mut set = Map::new();
            set.insert(chat.to_owned(), kept);
            self.patch_drafts(set, Vec::new());
        }
    }

    /// Nobody goes on with a chat that was deleted.
    pub(super) fn forget_draft(&mut self, chat: &str) {
        self.drafts.changed.remove(chat);
        if self.drafts.put(chat, None) {
            self.patch_drafts(Map::new(), vec![chat.to_owned()]);
        }
    }

    fn patch_drafts(&self, set: Map<String, Value>, remove: Vec<String>) {
        if !set.is_empty() || !remove.is_empty() {
            let drafts = json!({ "chatDrafts": { "set": set, "remove": remove } });
            let patch = json!({ "fields": {}, "entries": drafts });
            self.client.tell("session:patch-entries", patch);
        }
    }
}

impl Writing {
    fn draft(&self) -> Draft {
        Draft {
            text: self.text.clone(),
            pictures: self.paths(),
            quotes: self.quotes.clone(),
            pasted_texts: self.pasted_texts.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_what_was_written_until_it_is_sent() {
        let draft = Draft {
            text: "写到一半".into(),
            pictures: vec!["/a.png".into()],
            quotes: vec![Quote {
                text: "x".into(),
                source: "a.rs:1".into(),
                language: Some("rust".into()),
            }],
            pasted_texts: vec!["/tmp/gugugaga-paste-1.txt".into()],
        };
        assert_eq!(Draft::read(&draft.keep()), Some(draft.clone()));
        assert_eq!(Draft::read(&json!({ "text": "" })), None);
        let mut drafts = Drafts::default();
        assert!(!drafts.put("a", Some(Draft::default())));
        assert!(drafts.put("a", Some(draft.clone())));
        assert!(!drafts.put("a", Some(draft.clone())));
        assert_eq!(drafts.get("a"), Some(&draft));
        assert!(drafts.put("a", Some(Draft::default())));
        assert_eq!(drafts.get("a"), None);
    }
}
