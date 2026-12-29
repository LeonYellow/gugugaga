//! What the user has seen of what agents did, which is still known after a restart.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;

use super::agents::{Agent, Work};
use super::Desk;
use crate::backend::now;

const READ: &str = "acknowledgedAgentsByPaneKey";
const CLEARED: &str = "activityClearedAtByPaneKey";
const UNREAD: &str = "manuallyUnreadTurnsByPaneKey";
/// Marks are kept together, because looking around makes several of them.
const PAUSE: Duration = Duration::from_millis(150);

type Times = HashMap<String, u64>;

#[derive(Default)]
pub struct Seen {
    /// When the user looked at a pane last.
    read: Times,
    /// When they put away what it had said until then.
    cleared: Times,
    /// The turns they want to come back to, by when these began.
    unread: Times,
    /// What has to be kept yet.
    news: Value,
    /// Nothing was ever kept, so that what is old cannot be told from what is new.
    pub is_first: bool,
}

fn times(value: &Value) -> Times {
    let all = value.as_object().into_iter().flatten();
    all.filter_map(|it| Some((it.0.clone(), it.1.as_u64()?)))
        .collect()
}

impl Seen {
    pub fn restore(&mut self, ui: &Value) {
        self.read = times(&ui[READ]);
        self.cleared = times(&ui[CLEARED]);
        self.unread = times(&ui[UNREAD]);
        self.is_first = self.read.is_empty();
    }

    /// Whether the user has seen what came of the turn that began at `since`. None if nothing is known
    /// of this pane.
    pub fn has(&self, pane: &str, since: u64) -> Option<bool> {
        if self.awaits(pane, since) {
            return Some(false);
        }
        self.read.get(pane).map(|at| *at >= since)
    }

    /// The user said they want to come back to this turn.
    pub fn awaits(&self, pane: &str, since: u64) -> bool {
        self.unread.get(pane) == Some(&since)
    }

    pub fn is_cleared(&self, pane: &str, since: u64) -> bool {
        self.cleared.get(pane).is_some_and(|at| *at >= since)
    }

    fn set(&mut self, name: &str, pane: &str, at: Option<u64>) {
        let all = match name {
            READ => &mut self.read,
            CLEARED => &mut self.cleared,
            _ => &mut self.unread,
        };
        let changed = match at {
            Some(at) => all.insert(pane.to_owned(), at) != Some(at),
            None => all.remove(pane).is_some(),
        };
        if changed {
            self.news[name][pane] = json!(at);
        }
    }

    /// The user looked at a pane.
    fn read(&mut self, pane: &str) {
        self.set(READ, pane, Some(now()));
        self.set(UNREAD, pane, None);
    }
}

impl Desk {
    /// Keeps what was marked, a little later and all at once.
    fn keep_seen(&mut self, before: bool) {
        if before || self.seen.news.is_null() {
            return;
        }
        self.later(PAUSE, |desk| {
            desk.unchanged = true;
            let news = desk.seen.news.take();
            desk.client.tell("ui:patchActivityMarks", news);
        });
    }

    /// Whether an agent's last turn was seen, as far as anybody knows.
    pub(super) fn was_seen(&self, pane: &str, agent: &Agent) -> bool {
        self.seen.has(pane, agent.since).unwrap_or(false)
    }

    /// The user has these panes in front of them, or says that they know.
    pub(super) fn read_panes(&mut self, panes: &[String]) {
        let before = !self.seen.news.is_null();
        for pane in panes {
            let Some(agent) = self.agents.get_mut(pane) else {
                continue;
            };
            if !agent.seen || self.seen.awaits(pane, agent.since) {
                agent.seen = true;
                self.seen.read(pane);
            }
        }
        self.keep_seen(before);
    }

    /// The same by hand. A workspace has nothing new when nobody in there has.
    pub(super) fn mark_read(&mut self, panes: &[String]) {
        self.read_panes(panes);
        let read = panes.iter().filter_map(|it| self.agents.get(it));
        let mut spaces: Vec<String> = read.map(|it| it.workspace.clone()).collect();
        spaces.sort();
        spaces.dedup();
        for id in spaces {
            let is_new = |it: &Agent| it.workspace == id && it.work == Work::Done && it.is_news();
            let has_news = self.agents.values().any(is_new);
            if !has_news && self.space(&id).is_some_and(|it| it.unread) {
                self.update_space(&id, json!({ "isUnread": false }));
            }
        }
    }

    pub(super) fn mark_unread(&mut self, panes: &[String]) {
        let before = !self.seen.news.is_null();
        for pane in panes {
            if let Some(agent) = self.agents.get_mut(pane) {
                agent.seen = false;
                self.seen.set(READ, pane, None);
                self.seen.set(UNREAD, pane, Some(agent.since));
            }
        }
        self.keep_seen(before);
    }

    /// Puts away what these panes have said until now.
    pub(super) fn clear_panes(&mut self, panes: &[String]) {
        let before = !self.seen.news.is_null();
        for pane in panes {
            self.seen.set(CLEARED, pane, Some(now()));
        }
        self.keep_seen(before);
        self.mark_read(panes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_what_was_seen_of_which_turn() {
        let mut seen = Seen::default();
        seen.restore(&json!({ READ: { "a": 10 }, UNREAD: { "b": 7 }, CLEARED: { "a": 4 } }));
        assert_eq!(seen.has("a", 9), Some(true));
        assert_eq!(seen.has("a", 11), Some(false));
        assert_eq!((seen.has("b", 7), seen.has("b", 8)), (Some(false), None));
        assert!(seen.is_cleared("a", 4) && !seen.is_cleared("a", 5));
        seen.read("b");
        assert_eq!(seen.has("b", 7), Some(true));
        assert_eq!(seen.news[UNREAD]["b"], Value::Null);
        assert!(seen.news[READ]["b"].is_u64());
    }
}
