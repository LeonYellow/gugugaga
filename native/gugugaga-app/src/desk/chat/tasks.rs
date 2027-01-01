//! What an agent has to do, step by step. It stays in sight above where one writes, as long as there
//! is something left or the user has not gone on.

use gugugaga_kit::element::*;
use serde_json::Value;
use std::collections::HashSet;

use super::journal::{Body, Item, Role, State, Tool};
use super::Chat;
use crate::desk::parts::*;
use crate::desk::Desk;

/// The most room the list takes; it scrolls when it is longer.
const TALLEST: f64 = 168.0;
const LINE: f64 = 24.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stand {
    Waits,
    Goes,
    Done,
    Skipped,
    Failed,
}

impl Stand {
    /// Each agent has its own words.
    fn read(status: &Value) -> Self {
        match status.as_str().unwrap_or_default() {
            "in_progress" | "inProgress" | "running" | "active" => Self::Goes,
            "completed" | "done" => Self::Done,
            "skipped" | "cancelled" | "canceled" => Self::Skipped,
            "failed" | "error" => Self::Failed,
            _ => Self::Waits,
        }
    }

    pub fn is_over(self) -> bool {
        !matches!(self, Self::Waits | Self::Goes)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    id: String,
    title: String,
    /// The same, told while it goes on.
    doing: Option<String>,
    pub stand: Stand,
}

impl Task {
    pub fn text(&self) -> &str {
        let doing = self.doing.as_ref().filter(|_| self.stand == Stand::Goes);
        doing.unwrap_or(&self.title)
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Tasks {
    pub all: Vec<Task>,
    /// Why the plan is what it is, if the agent says.
    pub about: String,
    /// Snapshot fingerprint so user dismissal auto-clears whenever a newer task update arrives.
    pub sig: String,
}

impl Tasks {
    pub fn over(&self) -> usize {
        self.all.iter().filter(|it| it.stand.is_over()).count()
    }

    /// The one that goes on, or else the next.
    pub fn current(&self) -> Option<&Task> {
        let goes = self.all.iter().find(|it| it.stand == Stand::Goes);
        goes.or_else(|| self.all.iter().find(|it| it.stand == Stand::Waits))
    }
}

fn text(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// A tool that tells the whole list each time.
fn whole(tool: &Tool) -> Option<Tasks> {
    let (entries, title) = match tool.name.as_str() {
        "TodoWrite" | "todowrite" | "todo_write" => ("todos", "content"),
        "update_plan" => ("plan", "step"),
        "update_steps" => ("steps", "title"),
        _ => return None,
    };
    // Some write their steps as a text.
    let written = tool.input[entries].as_str();
    let written = written.and_then(|it| serde_json::from_str::<Value>(it).ok());
    let entries = written.as_ref().unwrap_or(&tool.input[entries]);
    let all = entries.as_array()?.iter().filter_map(|it| {
        let label = text(&it[title])
            .or_else(|| text(&it["title"]))
            .or_else(|| text(&it["content"]))
            .or_else(|| text(&it["step"]))?;
        Some(Task {
            id: String::new(),
            title: label,
            doing: text(&it["activeForm"]),
            stand: Stand::read(&it["status"]),
        })
    });
    Some(Tasks {
        all: all.collect(),
        about: text(&tool.input["explanation"]).unwrap_or_default(),
        sig: String::new(),
    })
}

/// The number in `Task #3 created`.
fn number(output: &str) -> Option<&str> {
    let rest = output.split_once('#')?.1;
    let end = rest.find(|it: char| !it.is_ascii_digit());
    Some(&rest[..end.unwrap_or(rest.len())]).filter(|it| !it.is_empty())
}

/// The newest task list for the active/current turn.
/// Hides once the user sends a new non-steered message after the owning turn ended (or once all
/// items finished), even if an earlier turn ended with items still marked `in_progress`/`pending`.
pub fn tasks(items: &[Item]) -> Option<Tasks> {
    let mut ended_turns: HashSet<&str> = HashSet::new();
    let mut latest_turn: Option<&str> = None;
    for item in items {
        if let Body::Turn(turn) = &item.body {
            latest_turn = Some(item.id.as_str());
            if !turn.running {
                ended_turns.insert(item.id.as_str());
            }
        }
    }
    let mut list = Tasks::default();
    // Whether a non-steered user message arrived since the list last changed.
    let mut is_past = false;
    let mut newer_turn_started = false;
    let mut last_turn: Option<&str> = None;
    let mut last_item: Option<&str> = None;
    for item in items.iter().filter(|it| it.helper.is_none()) {
        let tool = match &item.body {
            Body::Said {
                role: Role::User, ..
            } => {
                if !item.steered {
                    is_past = true;
                }
                continue;
            }
            Body::Turn(_) => {
                if !list.all.is_empty() && is_past && last_turn != Some(item.id.as_str()) {
                    newer_turn_started = true;
                }
                continue;
            }
            Body::Tool(tool) if tool.state != State::Failed => tool,
            _ => continue,
        };
        if let Some(new) = whole(tool) {
            list = new;
            is_past = false;
            newer_turn_started = false;
            last_turn = item.turn.as_deref();
            last_item = Some(item.id.as_str());
            continue;
        }
        let input = &tool.input;
        match tool.name.as_str() {
            "TaskCreate" => {
                let Some(title) = text(&input["subject"]) else {
                    continue;
                };
                if list.over() == list.all.len() {
                    list = Tasks::default();
                }
                let id = number(&tool.output).map(ToOwned::to_owned);
                list.all.push(Task {
                    id: id.unwrap_or_default(),
                    title,
                    doing: text(&input["activeForm"]),
                    stand: Stand::Waits,
                });
            }
            "TaskUpdate" => {
                let id = input["taskId"].as_str().unwrap_or_default();
                let Some(at) = list.all.iter().position(|it| !id.is_empty() && it.id == id) else {
                    continue;
                };
                if input["status"] == "deleted" {
                    list.all.remove(at);
                } else {
                    let task = &mut list.all[at];
                    if input["status"].is_string() {
                        task.stand = Stand::read(&input["status"]);
                    }
                    if let Some(title) = text(&input["subject"]) {
                        task.title = title;
                    }
                    task.doing = text(&input["activeForm"]).or(task.doing.take());
                }
            }
            _ => continue,
        }
        is_past = false;
        newer_turn_started = false;
        last_turn = item.turn.as_deref();
        last_item = Some(item.id.as_str());
    }
    if list.all.is_empty() {
        return None;
    }
    let is_over = list.over() == list.all.len();
    let owned_turn_ended = last_turn.is_some_and(|tid| ended_turns.contains(tid));
    let superseded_by_newer_turn = newer_turn_started
        || (owned_turn_ended && latest_turn.is_some() && last_turn != latest_turn);
    if (is_past && (is_over || owned_turn_ended)) || superseded_by_newer_turn {
        return None;
    }
    let states: String = list
        .all
        .iter()
        .map(|t| match t.stand {
            Stand::Waits => 'w',
            Stand::Goes => 'g',
            Stand::Done => 'd',
            Stand::Skipped => 's',
            Stand::Failed => 'f',
        })
        .collect();
    list.sig = format!(
        "{}:{}:{}:{states}",
        last_item.unwrap_or_default(),
        list.all.len(),
        list.over(),
    );
    Some(list)
}

impl Desk {
    fn fold_tasks(&mut self, chat: &str, was_open: bool) {
        if let Some(chat) = self.chats.get_mut(chat) {
            chat.folds_tasks = Some(was_open);
        }
    }

    fn dismiss_tasks(&mut self, chat: &str, sig: &str) {
        if let Some(chat) = self.chats.get_mut(chat) {
            chat.dismissed_tasks = Some(sig.to_owned());
            chat.folds_tasks = None;
        }
    }

    pub(super) fn tasks_card(&self, chat: &Chat) -> Option<Element> {
        let theme = &self.theme;
        let tasks = tasks(&chat.book.borrow().journal.items)?;
        if chat.dismissed_tasks.as_deref() == Some(tasks.sig.as_str()) {
            return None;
        }
        let muted = theme.muted_foreground;
        let all_done = tasks.over() == tasks.all.len();
        let open = !chat.folds_tasks.unwrap_or(all_done && !chat.working);
        let count = format!("{}/{}", tasks.over(), tasks.all.len());
        let mut head = vec![
            if all_done {
                icon("checkmark.circle.fill", 13.0, theme.success)
            } else {
                icon("checklist", 13.0, muted)
            },
            words(self.say("任务清单", "Tasks"), 12.5, theme.foreground).medium(),
            words(count, 12.0, muted),
        ];
        let current = tasks.current().map(Task::text).unwrap_or_default();
        head.push(if open {
            words(&tasks.about, 12.0, muted).grow()
        } else {
            words(current, 12.5, muted).grow()
        });
        let sign = if open { "chevron.down" } else { "chevron.up" };
        head.push(icon(sign, 10.0, muted));
        let own = chat.id.clone();
        let cid_close = chat.id.clone();
        let sig_close = tasks.sig.clone();
        let toggle = row(head)
            .name("tasks")
            .gap(8.0)
            .height(32.0)
            .pad(0.0, 4.0, 0.0, 12.0)
            .grow()
            .on_click(on(move |desk| desk.fold_tasks(&own, open)));
        let head = row([
            toggle,
            symbol(
                theme,
                "xmark",
                self.say("关闭任务清单", "Dismiss tasks"),
                on(move |desk| desk.dismiss_tasks(&cid_close, &sig_close)),
            )
            .size(22.0, 22.0),
        ])
        .gap(2.0)
        .height(32.0)
        .pad(0.0, 6.0, 0.0, 0.0);
        let mut parts = vec![head];
        if open {
            let lines = tasks.all.iter().map(|task| {
                let (sign, color) = match task.stand {
                    Stand::Waits => ("circle", muted),
                    Stand::Goes => ("circle.inset.filled", theme.info),
                    Stand::Done => ("checkmark.circle.fill", theme.success),
                    Stand::Skipped => ("minus.circle", muted),
                    Stand::Failed => ("xmark.circle", theme.destructive),
                };
                let mut told = span(task.text());
                if matches!(task.stand, Stand::Done | Stand::Skipped) {
                    told = told.strike();
                }
                let shown = match task.stand {
                    Stand::Goes => spans(vec![told], 12.5, theme.foreground).medium(),
                    Stand::Waits => spans(vec![told], 12.5, theme.foreground),
                    _ => spans(vec![told], 12.5, muted),
                };
                let mut items = vec![icon(sign, 12.0, color), shown.grow()];
                if matches!(task.stand, Stand::Waits | Stand::Goes) {
                    let (cid_done, title_done) = (chat.id.clone(), task.title.clone());
                    let (cid_skip, title_skip) = (chat.id.clone(), task.title.clone());
                    let zh = self.chinese;
                    items.push(
                        symbol(
                            theme,
                            "checkmark",
                            self.say("告诉智能体此任务已完成", "Tell agent this task is done"),
                            on(move |desk| {
                                let msg = if zh {
                                    format!("任务看板更新：请将任务「{title_done}」标记为已完成，继续后续步骤。")
                                } else {
                                    format!("Task board update: mark \"{title_done}\" as done and continue.")
                                };
                                desk.send_task_board_guidance(&cid_done, &msg);
                            }),
                        )
                        .size(20.0, 20.0),
                    );
                    items.push(
                        symbol(
                            theme,
                            "forward.end",
                            self.say("跳过此任务", "Skip this task"),
                            on(move |desk| {
                                let msg = if zh {
                                    format!("任务看板更新：请跳过任务「{title_skip}」，直接推进下一项。")
                                } else {
                                    format!("Task board update: skip \"{title_skip}\" and move to the next task.")
                                };
                                desk.send_task_board_guidance(&cid_skip, &msg);
                            }),
                        )
                        .size(20.0, 20.0),
                    );
                }
                row(items).name("task").gap(6.0).height(LINE)
            });
            let lines = scroll([column(lines).pad(0.0, 12.0, 6.0, 12.0)]);
            parts.push(lines.up_to(TALLEST));

            // Interactive inline "Add task" bar so users can append tasks straight into the live board.
            let cid_ch = chat.id.clone();
            let cid_send = chat.id.clone();
            let cid_btn = chat.id.clone();
            let zh = self.chinese;
            let mut add_input = typed(
                theme,
                &chat.task_draft,
                self.say(
                    "新增任务，回车发送给智能体…",
                    "Add task, press Enter to send…",
                ),
            );
            add_input.size = 12.0;
            add_input.changed = Some(hears(move |desk: &mut Self, text| {
                if let Some(c) = desk.chats.get_mut(&cid_ch) {
                    c.task_draft = text;
                }
            }));
            add_input.key = Some(std::rc::Rc::new(move |key| match key {
                Key::Enter {
                    shift: false,
                    option: false,
                    command: false,
                } => {
                    let cid = cid_send.clone();
                    crate::desk::enter(move |desk| {
                        let draft = desk
                            .chats
                            .get_mut(&cid)
                            .map(|c| std::mem::take(&mut c.task_draft))
                            .unwrap_or_default();
                        let trimmed = draft.trim();
                        if !trimmed.is_empty() {
                            let msg = if zh {
                                format!("任务看板新增任务：请将「{trimmed}」加入当前任务清单并安排处理。")
                            } else {
                                format!("Task board addition: please add \"{trimmed}\" to the task list and handle it.")
                            };
                            desk.send_task_board_guidance(&cid, &msg);
                        }
                    });
                    true
                }
                _ => false,
            }));
            let has_draft = !chat.task_draft.trim().is_empty();
            let mut add_row = vec![
                icon("plus.circle", 12.0, muted),
                field(add_input).name("task board add").grow(),
            ];
            if has_draft {
                add_row.push(
                    button(
                        theme,
                        self.say("添加", "Add"),
                        Kind::Quiet,
                        on(move |desk| {
                            let draft = desk
                                .chats
                                .get_mut(&cid_btn)
                                .map(|c| std::mem::take(&mut c.task_draft))
                                .unwrap_or_default();
                            let trimmed = draft.trim();
                            if !trimmed.is_empty() {
                                let msg = if zh {
                                    format!("任务看板新增任务：请将「{trimmed}」加入当前任务清单并安排处理。")
                                } else {
                                    format!("Task board addition: please add \"{trimmed}\" to the task list and handle it.")
                                };
                                desk.send_task_board_guidance(&cid_btn, &msg);
                            }
                        }),
                    )
                    .height(22.0),
                );
            }
            parts.push(line(theme.border));
            parts.push(row(add_row).gap(6.0).height(28.0).pad_x(12.0));
        }
        let card = column(parts)
            .key("tasks card")
            .radius(14.0)
            .clip()
            .border(theme.border);
        Some(card.background(theme.card))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool(name: &str, input: Value, output: &str) -> Item {
        let output = json!({ "head": output });
        let body = json!({ "kind": "tool-call", "name": name, "input": input, "state": "completed", "output": output });
        Item::read(&json!({ "itemId": name, "body": body })).unwrap()
    }

    fn asks() -> Item {
        let body = json!({ "kind": "message", "role": "user", "blocks": [] });
        Item::read(&json!({ "itemId": "u", "body": body })).unwrap()
    }

    fn told(items: &[Item]) -> Vec<(String, Stand)> {
        let all = tasks(items).map(|it| it.all).unwrap_or_default();
        all.iter()
            .map(|it| (it.text().to_owned(), it.stand))
            .collect()
    }

    #[test]
    fn reads_the_lists_of_each_agent() {
        let goes = |title: &str| vec![(title.to_owned(), Stand::Goes)];
        let todos =
            json!({ "todos": [{ "content": "a", "activeForm": "A…", "status": "in_progress" }] });
        assert_eq!(told(&[tool("TodoWrite", todos, "")]), goes("A…"));
        let plan =
            json!({ "plan": [{ "step": "b", "status": "inProgress" }], "explanation": "why" });
        let plan = [tool("update_plan", plan, "")];
        assert_eq!(told(&plan), goes("b"));
        assert_eq!(tasks(&plan).unwrap().about, "why");
        let steps = json!({ "steps": "[{\"title\":\"c\",\"status\":\"in_progress\"}]" });
        assert_eq!(told(&[tool("update_steps", steps, "")]), goes("c"));
        assert_eq!(told(&[tool("Bash", json!({ "steps": [] }), "")]), []);
    }

    #[test]
    fn follows_single_changes() {
        let make =
            |title: &str, output: &str| tool("TaskCreate", json!({ "subject": title }), output);
        let set = |id: &str, status: &str| {
            tool("TaskUpdate", json!({ "taskId": id, "status": status }), "")
        };
        let mut items = vec![
            asks(),
            make("one", "Task #1 created successfully: one"),
            make("two", "Task #2 created successfully: two"),
            set("1", "completed"),
            set("2", "in_progress"),
            set("9", "completed"),
        ];
        let one = |stand| ("one".to_owned(), stand);
        let two = |stand| ("two".to_owned(), stand);
        assert_eq!(told(&items), [one(Stand::Done), two(Stand::Goes)]);
        // Something is left, so it stays even when the user goes on.
        items.push(asks());
        assert_eq!(told(&items), [one(Stand::Done), two(Stand::Goes)]);
        items.push(set("2", "completed"));
        assert_eq!(told(&items), [one(Stand::Done), two(Stand::Done)]);
        items.push(asks());
        assert_eq!(told(&items), []);
        // What comes next is a list of its own.
        items.push(make("three", "Task #3 created"));
        assert_eq!(told(&items), [("three".to_owned(), Stand::Waits)]);
        items.push(set("3", "deleted"));
        assert_eq!(told(&items), []);
    }

    #[test]
    fn hides_incomplete_tasks_after_owning_turn_ends_and_user_moves_on() {
        let turn = |id: &str, state: &str| -> Item {
            Item::read(&json!({
                "itemId": id,
                "body": { "kind": "turn", "turnId": id, "state": state }
            }))
            .unwrap()
        };
        let steps_in = |id: &str, tid: &str, steps: Value| -> Item {
            Item::read(&json!({
                "itemId": id,
                "turnScope": { "kind": "turn", "turnItemId": tid },
                "body": {
                    "kind": "tool-call", "name": "update_steps", "state": "completed",
                    "input": { "steps": steps }
                }
            }))
            .unwrap()
        };
        let steer = || -> Item {
            Item::read(&json!({
                "itemId": "u-steer",
                "body": { "kind": "message", "role": "user", "via": "steer", "blocks": [] }
            }))
            .unwrap()
        };

        // Turn 1 runs with an in_progress step; mid-turn steer keeps it visible.
        let mut items = vec![
            asks(),
            turn("turn:1", "running"),
            steps_in(
                "t1",
                "turn:1",
                json!([
                    { "title": "step 1", "status": "done" },
                    { "title": "step 2", "status": "in_progress" }
                ]),
            ),
            steer(),
        ];
        assert_eq!(
            told(&items),
            [
                ("step 1".to_owned(), Stand::Done),
                ("step 2".to_owned(), Stand::Goes),
            ]
        );

        // Turn 1 finishes leaving step 2 unfinished; before user moves on, card stays viewable.
        items[1] = turn("turn:1", "completed");
        assert_eq!(told(&items).len(), 2);

        // User moves on to Turn 2 -> Turn 1's stale unfinished list vanishes immediately.
        items.push(asks());
        assert_eq!(told(&items), []);
        items.push(turn("turn:2", "completed"));
        assert_eq!(told(&items), []);

        // Turn 3 emits a fresh update_steps -> immediately reappears with fresh content & new sig.
        let sig_before = tasks(&items).map(|t| t.sig);
        assert!(sig_before.is_none());
        items.push(asks());
        items.push(turn("turn:3", "running"));
        items.push(steps_in(
            "t3",
            "turn:3",
            json!([{ "title": "fresh step", "status": "in_progress" }]),
        ));
        let fresh = tasks(&items).unwrap();
        assert_eq!(fresh.all.len(), 1);
        assert_eq!(fresh.all[0].text(), "fresh step");
        assert!(fresh.sig.starts_with("t3:"));
    }
}
