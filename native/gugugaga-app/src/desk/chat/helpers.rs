//! The helpers an agent called: what each one is there for, how far it is, and what it does.

use serde_json::Value;
use std::collections::HashSet;

use super::journal::{Body, Item, Role, State, Tool};
use super::tools::{self, Kind};

/// Before the name of a helper of Claude, in the number of the call it came from.
const CLAUDE: &str = "tool:claude-tool:";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Works,
    Done,
    Failed,
    Stopped,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Helper {
    /// What everything it does carries.
    pub id: String,
    /// The call it came from. Some have no other name before they do something.
    item: String,
    /// Where it was called, if that is known.
    pub call: Option<usize>,
    pub title: String,
    /// What kind of helper it is, and on which model it runs.
    pub about: Vec<String>,
    pub way: Way,
    /// What it does right now, or what came of it.
    pub news: String,
    pub started: u64,
    pub ended: u64,
    /// It was called by another helper, and that one perhaps too.
    pub depth: usize,
    /// Turn item ID that spawned or last ran this helper, if known.
    pub turn: Option<String>,
    /// Latest journal index where this helper was called or produced an item.
    pub last_at: usize,
}

/// Whether a tool calls a helper.
pub fn calls(tool: &Tool) -> bool {
    tools::kind(&tool.name) == Kind::Helper
}

pub fn any_at_work(items: &[Item]) -> bool {
    items.iter().any(|it| match &it.body {
        Body::Tool(tool) => tool.helper["state"] == "running",
        _ => false,
    })
}

/// The name of the helper that a call is about.
pub fn called<'a>(item: &'a Item, tool: &'a Tool) -> &'a str {
    let known = tool.helper["id"].as_str();
    known.unwrap_or_else(|| item.id.strip_prefix(CLAUDE).unwrap_or(&item.id))
}

fn first_line(text: &str) -> &str {
    text.trim().lines().next().unwrap_or_default()
}

fn way(tool: &Tool) -> Way {
    match (tool.helper["state"].as_str(), tool.state) {
        (Some("running"), _) | (None, State::Running) => Way::Works,
        (Some("failed"), _) | (None, State::Failed) => Way::Failed,
        (Some("stopped"), _) => Way::Stopped,
        _ => Way::Done,
    }
}

impl Helper {
    /// Whether somebody means this one, by its own name or by that of its call.
    pub fn is(&self, id: &str) -> bool {
        self.id == id || self.item == id
    }

    fn of_call(at: usize, item: &Item, tool: &Tool) -> Self {
        let text = |value: &Value| value.as_str().map(str::trim).unwrap_or_default().to_owned();
        let time = |name: &str| tool.helper[name].as_u64();
        let about = ["subagent_type", "model"].map(|it| text(&tool.input[it]));
        let title = [&tool.input["description"], &tool.input["prompt"]];
        let title = title.map(|it| first_line(it.as_str().unwrap_or_default()));
        let started = time("startedAt").unwrap_or(item.at);
        Self {
            id: called(item, tool).to_owned(),
            item: item.id.clone(),
            call: Some(at),
            title: title
                .into_iter()
                .find(|it| !it.is_empty())
                .unwrap_or_default()
                .to_owned(),
            about: about.into_iter().filter(|it| !it.is_empty()).collect(),
            way: way(tool),
            news: String::new(),
            started,
            ended: time("endedAt").unwrap_or(started),
            depth: 0,
            turn: item.turn.clone(),
            last_at: at,
        }
    }

    /// Takes in what it said and did, one thing after the other.
    fn did(&mut self, item: &Item, root: &str, chinese: bool) {
        let works = self.way == Way::Works;
        match &item.body {
            Body::Tool(tool) if works => {
                let told = tools::tell(tool, root, chinese);
                self.news = format!("{} {}", told.verb, told.what).trim().to_owned();
            }
            Body::Said {
                role: Role::Agent,
                text,
                ..
            } => self.news = first_line(text).to_owned(),
            _ => {}
        }
        if self.call.is_none() {
            self.ended = item.at;
        }
    }
}

/// All helpers in the order in which they were called.
pub fn helpers(items: &[Item], root: &str, chinese: bool) -> Vec<Helper> {
    let mut all: Vec<Helper> = Vec::new();
    for (at, item) in items.iter().enumerate() {
        if let Body::Tool(tool) = &item.body {
            if calls(tool) {
                let mut helper = Helper::of_call(at, item, tool);
                let by = item.helper.as_ref();
                let by = by.and_then(|by| all.iter().find(|it| it.id == *by));
                helper.depth = by.map_or(0, |it| it.depth + 1);
                // One that is called upon again stays one.
                match all.iter_mut().find(|it| it.id == helper.id) {
                    Some(known) => {
                        known.way = helper.way;
                        known.ended = helper.ended;
                        known.last_at = known.last_at.max(at);
                        if helper.turn.is_some() {
                            known.turn = helper.turn;
                        }
                    }
                    None => all.push(helper),
                }
            }
        }
        let Some(own) = &item.helper else { continue };
        let known = all.iter().position(|it| it.id == *own);
        let known = known.unwrap_or_else(|| {
            // Its call lies further back than what was read.
            all.push(Helper {
                id: own.clone(),
                item: String::new(),
                call: None,
                title: String::new(),
                about: Vec::new(),
                way: Way::Done,
                news: String::new(),
                started: item.at,
                ended: item.at,
                depth: 0,
                turn: item.turn.clone(),
                last_at: at,
            });
            all.len() - 1
        });
        all[known].did(item, root, chinese);
        all[known].last_at = all[known].last_at.max(at);
        if all[known].turn.is_none() && item.turn.is_some() {
            all[known].turn = item.turn.clone();
        }
    }
    for helper in &mut all {
        let tool = helper.call.and_then(|at| match &items[at].body {
            Body::Tool(tool) => Some(tool),
            _ => None,
        });
        let text = |name: &str| tool.and_then(|it| it.helper[name].as_str());
        if helper.news.is_empty() {
            let told = if helper.way == Way::Works {
                text("doing")
            } else {
                text("report")
            };
            helper.news = first_line(told.unwrap_or_default()).to_owned();
        }
        if helper.title.is_empty() {
            helper.title = if chinese { "助手" } else { "Helper" }.into();
        }
    }
    all
}

/// Returns the subagent fleet relevant to the live composer dock:
/// - While any helper is running (`Way::Works`), includes all running helpers plus siblings from
///   the same turn / current turn so live counts stay accurate without mixing earlier turns.
/// - Once all helpers have finished, includes only helpers from the latest turn and hides as soon
///   as the user sends a new non-steered message or a newer turn starts.
pub fn active_fleet<'a>(items: &[Item], all: &'a [Helper]) -> Vec<&'a Helper> {
    if all.is_empty() {
        return Vec::new();
    }
    let last_user_at = items.iter().rposition(|it| {
        it.helper.is_none()
            && !it.steered
            && matches!(
                it.body,
                Body::Said {
                    role: Role::User,
                    ..
                }
            )
    });
    let latest_turn = items
        .iter()
        .enumerate()
        .rev()
        .find_map(|(at, it)| matches!(it.body, Body::Turn(_)).then_some((at, it.id.as_str())));
    let in_latest_turn = |h: &Helper| {
        let after_user = last_user_at.is_none_or(|u| h.last_at > u);
        let matches_turn = latest_turn.is_none_or(|(t_at, tid)| match h.turn.as_deref() {
            Some(ht) => ht == tid,
            None => h.last_at > t_at,
        });
        after_user && matches_turn
    };
    let running_turns: HashSet<&str> = all
        .iter()
        .filter(|h| h.way == Way::Works)
        .filter_map(|h| h.turn.as_deref())
        .collect();
    if all.iter().any(|h| h.way == Way::Works) {
        all.iter()
            .filter(|h| {
                h.way == Way::Works
                    || h.turn.as_deref().is_some_and(|t| running_turns.contains(t))
                    || in_latest_turn(h)
            })
            .collect()
    } else {
        all.iter().filter(|h| in_latest_turn(h)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(id: &str, helper: Option<&str>, body: Value) -> Item {
        let value = json!({ "itemId": id, "agentId": helper, "observedAt": 5, "body": body });
        Item::read(&value).unwrap()
    }

    fn call(id: &str, by: Option<&str>, title: &str, helper: Value) -> Item {
        let body = json!({
            "kind": "tool-call", "name": "Agent", "state": "completed", "helper": helper,
            "input": { "description": title, "subagent_type": "Explore" },
        });
        item(id, by, body)
    }

    #[test]
    fn tells_what_becomes_of_helpers() {
        let bash = json!({ "kind": "tool-call", "name": "Bash", "state": "running", "input": { "command": "ls" } });
        let said = json!({ "kind": "message", "role": "assistant", "blocks": [{ "type": "text", "text": "Found it.\nMore" }] });
        let items = [
            call(
                "tool:claude-tool:a",
                None,
                "Look",
                json!({ "id": "a", "state": "running", "startedAt": 9 }),
            ),
            item("x", Some("a"), bash),
            call(
                "tool:claude-tool:b",
                Some("a"),
                "Look closer",
                json!({ "state": "completed", "report": "Nothing" }),
            ),
            // Before anybody told more than the call itself.
            call("tool:claude-tool:c", None, "", Value::Null),
            item("y", Some("c"), said.clone()),
            item("z", Some("lost"), said),
        ];
        let all = helpers(&items, "/", false);
        let told: Vec<_> = all
            .iter()
            .map(|it| {
                (
                    it.id.as_str(),
                    it.title.as_str(),
                    it.way,
                    it.news.as_str(),
                    it.depth,
                )
            })
            .collect();
        assert_eq!(
            told,
            [
                ("a", "Look", Way::Works, "Handed over Look closer", 0),
                ("b", "Look closer", Way::Done, "Nothing", 1),
                ("c", "Helper", Way::Done, "Found it.", 0),
                ("lost", "Helper", Way::Done, "Found it.", 0),
            ]
        );
        assert_eq!(
            (all[0].started, all[0].about.join(" ")),
            (9, "Explore".into())
        );
        assert_eq!(all[3].call, None);
    }

    /// Whoever looks at one from the start goes on to see it once it has a name of its own.
    #[test]
    fn stays_the_same_when_it_gets_a_name() {
        let of = |helper: Value| {
            let items = [call("tool:acp-tool:1", None, "Look", helper)];
            helpers(&items, "/", false).remove(0)
        };
        let nameless = of(Value::Null).id;
        let named = of(json!({ "id": "11e3722a", "state": "running" }));
        assert_eq!(named.id, "11e3722a");
        assert!(named.is(&nameless) && named.is(&named.id) && !named.is("other"));
    }

    #[test]
    fn active_fleet_scopes_to_current_turn_and_hides_once_user_moves_on() {
        let user = |id: &str, steered: bool| -> Item {
            let mut v = json!({
                "itemId": id, "observedAt": 5,
                "body": { "kind": "message", "role": "user", "blocks": [{ "type": "text", "text": "hi" }] }
            });
            if steered {
                v["body"]["via"] = json!("steer");
            }
            Item::read(&v).unwrap()
        };
        let turn = |id: &str, state: &str| -> Item {
            Item::read(&json!({
                "itemId": id, "observedAt": 5,
                "body": { "kind": "turn", "turnId": id, "state": state }
            }))
            .unwrap()
        };
        let helper_in = |id: &str, t: &str, title: &str, state: &str| -> Item {
            Item::read(&json!({
                "itemId": id, "observedAt": 5,
                "turnScope": { "kind": "turn", "turnItemId": t },
                "body": {
                    "kind": "tool-call", "name": "Agent", "state": "completed",
                    "helper": { "id": id, "state": state },
                    "input": { "description": title }
                }
            }))
            .unwrap()
        };

        // Turn 1 runs 2 helpers and completes: fleet is shown right after Turn 1 finishes.
        let mut items = vec![
            user("u1", false),
            turn("turn:1", "completed"),
            helper_in("h1", "turn:1", "A", "completed"),
            helper_in("h2", "turn:1", "B", "completed"),
        ];
        let all = helpers(&items, "/", false);
        let fleet: Vec<&str> = active_fleet(&items, &all)
            .iter()
            .map(|h| h.id.as_str())
            .collect();
        assert_eq!(fleet, ["h1", "h2"]);

        // Mid-turn steer does not dismiss the current turn's fleet.
        items.push(user("u1-steer", true));
        let all = helpers(&items, "/", false);
        assert_eq!(active_fleet(&items, &all).len(), 2);

        // User sends a fresh Turn 2 message -> Turn 1's finished fleet vanishes immediately.
        items.push(user("u2", false));
        items.push(turn("turn:2", "completed"));
        let all = helpers(&items, "/", false);
        assert!(active_fleet(&items, &all).is_empty());

        // Turn 3 spawns 2 new helpers (1 done, 1 running) -> only Turn 3 appears (not Turn 1).
        items.push(user("u3", false));
        items.push(turn("turn:3", "running"));
        items.push(helper_in("h3", "turn:3", "C", "completed"));
        items.push(helper_in("h4", "turn:3", "D", "running"));
        let all = helpers(&items, "/", false);
        let fleet: Vec<&str> = active_fleet(&items, &all)
            .iter()
            .map(|h| h.id.as_str())
            .collect();
        assert_eq!(fleet, ["h3", "h4"]);

        // Even if the user sends a message while h4 is still running in the background, h3 & h4
        // (same running turn) stay visible until h4 completes.
        items.push(user("u4", false));
        let all = helpers(&items, "/", false);
        let fleet: Vec<&str> = active_fleet(&items, &all)
            .iter()
            .map(|h| h.id.as_str())
            .collect();
        assert_eq!(fleet, ["h3", "h4"]);
    }
}
