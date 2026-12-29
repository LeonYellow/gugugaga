//! The helpers an agent called: what each one is there for, how far it is, and what it does.

use serde_json::Value;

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
                    Some(known) => (known.way, known.ended) = (helper.way, helper.ended),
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
            });
            all.len() - 1
        });
        all[known].did(item, root, chinese);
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
}
