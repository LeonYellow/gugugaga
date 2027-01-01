//! How a conversation is laid out: which rows there are, and what is folded away.

use std::collections::HashSet;

use super::helpers::calls;
use super::journal::{Body, Item, Role, State};

/// One row of the page. Numbers are places in the journal.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    User(usize),
    /// How long a turn took, or takes. A click shows what was done.
    Worked {
        turn: usize,
        folds: bool,
        open: bool,
    },
    /// A part of an answer: a paragraph, some code, a table.
    Answer {
        item: usize,
        part: usize,
        last: bool,
    },
    /// Tools and thoughts that follow each other, in one line.
    Run {
        items: Vec<usize>,
        open: bool,
        live: bool,
    },
    /// One of them.
    Step {
        item: usize,
        open: bool,
        last: bool,
    },
    /// What a step read, printed or changed.
    Detail(usize),
    /// A helper that was called. A click shows what that one does.
    Helper(usize),
    /// What a helper was told when it was called, and what it reported in the end.
    Order(usize),
    Report(usize),
    /// What was asked, and what the user said.
    Asked(usize),
    /// A structured plan document card (never folded away).
    Plan(usize),
    Note(usize),
    /// The files a turn changed (from tool input JSON fallback).
    Changed(Vec<usize>),
    /// Real disk-level file changes captured by Shadow Git Index checkpoints.
    TurnChanged(usize),
    /// Thumbnails stay available even when the tool run is collapsed or there is no text reply.
    Pictures {
        turn: usize,
        viewed: Vec<String>,
        delivered: Vec<String>,
    },
    /// After an answer: copy it, and when it was given.
    Ending {
        answers: Vec<usize>,
        turn: usize,
    },
    /// It works, and has nothing to show yet.
    Busy,
}

impl Row {
    pub fn reuse(&self) -> Option<&'static str> {
        match self {
            Self::User(_) => Some("user"),
            Self::Answer { .. } => Some("answer"),
            Self::Worked { .. } => Some("worked"),
            Self::Ending { .. } => Some("ending"),
            Self::Step { .. } => Some("step"),
            Self::Run { .. } => Some("run"),
            _ => None,
        }
    }

    pub fn key(&self, items: &[Item]) -> String {
        let id = |at: &usize| items[*at].id.as_str();
        match self {
            Self::User(at) => format!("user {}", id(at)),
            Self::Worked { turn, .. } => format!("worked {}", id(turn)),
            Self::Answer { item, part, .. } => format!("answer {part} {}", id(item)),
            Self::Run { items: all, .. } => format!("run {}", id(&all[0])),
            Self::Step { item, .. } => format!("step {}", id(item)),
            Self::Detail(at) => format!("detail {}", id(at)),
            Self::Helper(at) => format!("helper {}", id(at)),
            Self::Order(at) => format!("order {}", id(at)),
            Self::Report(at) => format!("report {}", id(at)),
            Self::Asked(at) => format!("asked {}", id(at)),
            Self::Plan(at) => format!("plan {}", id(at)),
            Self::Note(at) => format!("note {}", id(at)),
            Self::Changed(all) => format!("changed {}", id(&all[0])),
            Self::TurnChanged(turn) => format!("turn-changed {}", id(turn)),
            Self::Pictures { turn, .. } => format!("pictures {}", id(turn)),
            Self::Ending { turn, .. } => format!("ending {}", id(turn)),
            Self::Busy => "busy".into(),
        }
    }

    /// The first item it is about, if it is about any.
    pub fn item(&self) -> Option<usize> {
        match self {
            Self::Worked { turn: at, .. }
            | Self::Pictures { turn: at, .. }
            | Self::TurnChanged(at)
            | Self::Answer { item: at, .. }
            | Self::Step { item: at, .. }
            | Self::User(at)
            | Self::Detail(at)
            | Self::Helper(at)
            | Self::Order(at)
            | Self::Report(at)
            | Self::Asked(at)
            | Self::Plan(at)
            | Self::Note(at) => Some(*at),
            Self::Run { items: all, .. }
            | Self::Changed(all)
            | Self::Ending { answers: all, .. } => all.first().copied(),
            Self::Busy => None,
        }
    }
}

/// Whether a tool changes files.
pub fn edits(name: &str) -> bool {
    matches!(name, "Edit" | "MultiEdit" | "Write" | "NotebookEdit")
}

/// `open` holds what the user unfolded, by id. `parts` says how many parts an answer has. Helpers have
/// rows of their own where one can look at them, and are steps like all others elsewhere.
pub fn rows(
    items: &[Item],
    open: &HashSet<String>,
    helpers: bool,
    parts: impl Fn(usize) -> usize,
) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut at = 0;
    // A turn may have begun before the oldest item that is known.
    while at < items.len() {
        let is_turn = |at: usize| matches!(items[at].body, Body::Turn(_));
        let end = (at + 1..items.len())
            .find(|next| is_turn(*next) || is_question(items, *next))
            .unwrap_or(items.len());
        let turn = is_turn(at).then_some(at);
        // Helpers report to the agent, and not to the user.
        let shown = |at: &usize| items[*at].helper.is_none();
        let all = (turn.map_or(at, |it| it + 1)..end).filter(shown).collect();
        let how = How {
            works: false,
            helpers,
            open,
        };
        section(items, turn, all, &how, &parts, &mut rows);
        at = end;
    }
    rows
}

/// All that one helper was told, did and said. It has no turns, so nothing is folded away.
pub fn of_helper(
    items: &[Item],
    (id, call, works): (&str, Option<usize>, bool),
    open: &HashSet<String>,
    parts: impl Fn(usize) -> usize,
) -> Vec<Row> {
    let mut rows = Vec::new();
    let told = call.and_then(|at| match &items[at].body {
        Body::Tool(tool) => Some((at, tool)),
        _ => None,
    });
    let is_text = |it: &serde_json::Value| it.as_str().is_some_and(|it| !it.trim().is_empty());
    let order = told.filter(|it| is_text(&it.1.input["prompt"]));
    rows.extend(order.map(|it| Row::Order(it.0)));
    let own = |at: &usize| items[*at].helper.as_deref() == Some(id);
    let all = (0..items.len()).filter(own).collect();
    let how = How {
        works,
        helpers: true,
        open,
    };
    section(items, None, all, &how, &parts, &mut rows);
    // Most say their report themselves.
    let says = matches!(rows.last(), Some(Row::Answer { .. }));
    let report = told.filter(|it| !works && !says && is_text(&it.1.helper["report"]));
    rows.extend(report.map(|it| Row::Report(it.0)));
    rows
}

/// What the user wrote right before a turn belongs to that, and not to the one before.
/// Steered messages injected into a running turn stay scoped to their own turn.
fn is_question(items: &[Item], at: usize) -> bool {
    let is_fresh_user = |it: &Item| {
        matches!(
            it.body,
            Body::Said {
                role: Role::User,
                ..
            }
        ) && !it.steered
            && it.turn.is_none()
    };
    is_fresh_user(&items[at])
        && items[at + 1..]
            .iter()
            .find(|it| !is_fresh_user(it))
            .is_some_and(|it| matches!(it.body, Body::Turn(_)))
}

struct How<'a> {
    /// It goes on without a turn that says so.
    works: bool,
    helpers: bool,
    open: &'a HashSet<String>,
}

/// What belongs to a turn, or to a helper.
fn section(
    items: &[Item],
    turn: Option<usize>,
    all: Vec<usize>,
    how: &How,
    parts: &impl Fn(usize) -> usize,
    rows: &mut Vec<Row>,
) {
    let about = turn.and_then(|at| match &items[at].body {
        Body::Turn(turn) => Some(turn),
        _ => None,
    });
    let open = how.open;
    let running = how.works || about.is_some_and(|it| it.running);
    let does = |at: &usize| match &items[*at].body {
        Body::Tool(_) => true,
        Body::Said { role, .. } => *role == Role::Thought,
        _ => false,
    };
    let is_answer = |at: &usize| {
        matches!(
            items[*at].body,
            Body::Said {
                role: Role::Agent,
                ..
            }
        )
    };
    let last_deed = all.iter().rposition(does);
    let folds = about.is_some() && !running && last_deed.is_some();
    let unfolded = turn.is_some_and(|at| open.contains(&items[at].id));
    if let Some(turn) = turn {
        rows.push(Row::Worked {
            turn,
            folds,
            open: unfolded,
        });
    }
    // Preserve the last assistant explanation before every mid-turn steer (`Row::User`) and before
    // every settled prompt (`Row::Asked`), so folding a finished turn never hides context the user
    // replied to.
    let mut kept_answers: HashSet<usize> = HashSet::new();
    if folds && !unfolded {
        let mut last_agent_place: Option<usize> = None;
        for (place, at) in all.iter().enumerate() {
            match &items[*at].body {
                Body::Said {
                    role: Role::Agent, ..
                } => last_agent_place = Some(place),
                Body::Said {
                    role: Role::User, ..
                } => {
                    if let Some(prev) = last_agent_place.take() {
                        kept_answers.insert(prev);
                    }
                }
                Body::Ask(ask)
                    if ask["resolution"]["state"] != "pending"
                        && ask["resolution"]["cancelCause"] != "superseded" =>
                {
                    if let Some(prev) = last_agent_place.take() {
                        kept_answers.insert(prev);
                    }
                }
                _ => {}
            }
        }
    }
    // Once it is done, only what it says at the end (and context right before steers/asks) is shown;
    // the rest is a click away.
    let hides = |place: usize| {
        folds
            && !unfolded
            && !kept_answers.contains(&place)
            && last_deed.is_some_and(|last| place <= last)
    };
    let mut run: Vec<usize> = Vec::new();
    let mut last_answer = None;
    for (place, at) in all.iter().enumerate() {
        if does(at) {
            let helps = how.helpers && matches!(&items[*at].body, Body::Tool(tool) if calls(tool));
            if hides(place) {
                continue;
            }
            if helps {
                end_run(items, &mut run, open, false, rows);
                rows.push(Row::Helper(*at));
            } else {
                run.push(*at);
            }
            continue;
        }
        end_run(items, &mut run, open, false, rows);
        match &items[*at].body {
            Body::Said {
                role: Role::User, ..
            } => rows.push(Row::User(*at)),
            Body::Said { text, images, .. }
                if hides(place) && images.is_empty() && !text.contains("![") => {}
            Body::Said {
                role: Role::Agent,
                text,
                images,
                ..
            } if text.is_empty() && images.len() > 1 => {
                rows.push(Row::Pictures {
                    turn: *at,
                    viewed: Vec::new(),
                    delivered: images.clone(),
                });
                last_answer = Some(place);
            }
            Body::Said { .. } => {
                let count = parts(*at);
                rows.extend((0..count).map(|part| Row::Answer {
                    item: *at,
                    part,
                    last: part + 1 == count,
                }));
                last_answer = Some(place);
            }
            // One that waits for the user is shown where they answer it.
            Body::Ask(ask)
                if ask["resolution"]["state"] != "pending"
                    && ask["resolution"]["cancelCause"] != "superseded"
                    && !(ask["delivery"] == "async"
                        && ask["resolution"]["answers"]
                            .as_array()
                            .is_some_and(|a| !a.is_empty())) =>
            {
                // Async answers are already visible as the user's follow-up message.
                rows.push(Row::Asked(*at));
            }
            Body::Plan { .. } => rows.push(Row::Plan(*at)),
            Body::Note { .. } => rows.push(Row::Note(*at)),
            _ => {}
        }
    }
    let ends_in_deed = !run.is_empty();
    end_run(items, &mut run, open, running, rows);
    if let Some(turn) = turn {
        let mut viewed = Vec::new();
        let mut delivered = Vec::new();
        let mut seen = HashSet::new();
        let mut include = |paths: &mut Vec<String>, raw: &str| {
            let path = raw.trim();
            if super::pictures::is_image(path) && seen.insert(path.replace('\\', "/")) {
                paths.push(path.to_owned());
            }
        };
        if let Some(checkpoint) = about.and_then(|t| t.checkpoint.as_ref()) {
            for f in &checkpoint.files {
                include(&mut delivered, &f.path);
            }
        }
        for &at in &all {
            if let Body::Tool(tool) = &items[at].body {
                if tool.state == State::Done && edits(&tool.name) {
                    for key in ["file_path", "path"] {
                        if let Some(p) = tool.input[key].as_str() {
                            include(&mut delivered, p);
                        }
                    }
                    for ch in tool.input["changes"].as_array().into_iter().flatten() {
                        if let Some(p) = ch["path"].as_str() {
                            include(&mut delivered, p);
                        }
                    }
                }
            }
        }
        for &at in &all {
            if let Body::Tool(tool) = &items[at].body {
                if let Some(path) = super::extras::viewed_image(tool) {
                    include(&mut viewed, path);
                }
            }
        }
        if !viewed.is_empty() || !delivered.is_empty() {
            let repeated = |path: &String| {
                all.iter().any(|&at| {
                    matches!(&items[at].body,
                Body::Said{role:Role::Agent,images,text,..} if images.contains(path)
                    || text.contains(&format!("]({path})")))
                })
            };
            viewed.retain(|p| !repeated(p));
            delivered.retain(|p| !repeated(p));
            if !viewed.is_empty() || !delivered.is_empty() {
                rows.push(Row::Pictures {
                    turn,
                    viewed,
                    delivered,
                });
            }
        }
    }
    if running {
        // Text that comes in shows by itself that something goes on.
        let writes = last_answer.is_some_and(|it| it + 1 == all.len());
        if !writes && !ends_in_deed {
            rows.push(Row::Busy);
        }
        return;
    }
    let Some(turn) = turn else { return };
    match about.and_then(|t| t.checkpoint.as_ref()) {
        Some(cp) => {
            if !cp.files.is_empty() {
                rows.push(Row::TurnChanged(turn));
            }
        }
        None => {
            let changed: Vec<usize> = all
                .iter()
                .copied()
                .filter(|at| {
                    matches!(&items[*at].body, Body::Tool(it) if edits(&it.name) && it.state == State::Done)
                })
                .collect();
            if !changed.is_empty() {
                rows.push(Row::Changed(changed));
            }
        }
    }
    let after = last_deed.map_or(0, |it| it + 1);
    let answers: Vec<usize> = all[after..].iter().copied().filter(is_answer).collect();
    if !answers.is_empty() {
        rows.push(Row::Ending { answers, turn });
    }
}

fn end_run(
    items: &[Item],
    run: &mut Vec<usize>,
    open: &HashSet<String>,
    live: bool,
    rows: &mut Vec<Row>,
) {
    if run.is_empty() {
        return;
    }
    let all = std::mem::take(run);
    let is_open = |at: usize, what: &str| open.contains(&format!("{what} {}", items[at].id));
    let unfolded = is_open(all[0], "run");
    rows.push(Row::Run {
        items: all.clone(),
        open: unfolded,
        live,
    });
    if !unfolded {
        return;
    }
    let last = all.last().copied();
    for item in all {
        let open = is_open(item, "step");
        rows.push(Row::Step {
            item,
            open,
            last: last == Some(item),
        });
        if open {
            rows.push(Row::Detail(item));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::chat::journal::Item;
    use serde_json::{json, Value};

    /// Items in short: `u` a message of the user, `t` a turn that is over and `T` one that goes on,
    /// `a` an answer, `h` a thought, `x` a tool, `e` an edit, `n` a note, `q` a settled question.
    fn items(short: &str) -> Vec<Item> {
        let one = |(at, letter): (usize, char)| {
            let said = |role: &str| json!({ "kind": "message", "role": role, "blocks": [] });
            let body: Value = match letter {
                'u' => said("user"),
                'a' => said("assistant"),
                'h' => said("reasoning"),
                't' => json!({ "kind": "turn", "state": "completed" }),
                'T' => json!({ "kind": "turn", "state": "running" }),
                'x' => json!({ "kind": "tool-call", "name": "Bash", "state": "completed" }),
                'e' => json!({ "kind": "tool-call", "name": "Edit", "state": "completed" }),
                'q' => json!({ "kind": "question", "resolution": { "state": "resolved" } }),
                _ => json!({ "kind": "status", "text": "" }),
            };
            Item::read(&json!({ "itemId": format!("{letter}{at}"), "body": body })).unwrap()
        };
        short.chars().enumerate().map(one).collect()
    }

    fn told(short: &str, open: &[&str]) -> String {
        let items = items(short);
        let open = open.iter().map(|it| (*it).to_owned()).collect();
        let all = rows(&items, &open, true, |_| 1);
        let keys = all.iter().map(|it| match it {
            Row::Run {
                items: all, live, ..
            } => {
                format!("run{}{}", all.len(), if *live { "!" } else { "" })
            }
            other => other.key(&items).replace("answer 0 ", ""),
        });
        keys.collect::<Vec<_>>().join(", ")
    }

    #[test]
    fn images_remain_visible_without_a_text_reply_or_expanded_tools() {
        use serde_json::json;
        let mut feed = items("ut");
        let turn = feed.last().unwrap().id.clone();
        for (i, name) in ["Read", "view_image", "Write"].iter().enumerate() {
            let path = if *name == "Write" {
                "output.png"
            } else {
                "seen.png"
            };
            feed.push(
                Item::read(&json!({"itemId":format!("t{i}"), "sequence":i+3,
                "turnScope":{"kind":"turn","turnItemId":turn},
                "body":{"kind":"tool-call","name":name,"input":{"path":path},"state":"completed"}}))
                .unwrap(),
            );
        }
        let list = rows(&feed, &HashSet::new(), true, |_| 0);
        assert!(
            list.iter()
                .any(|it| matches!(it,Row::Pictures{viewed,delivered,..}
            if viewed==&["seen.png"] && delivered==&["output.png"])),
            "{list:?}"
        );
    }

    #[test]
    fn folds_what_is_done() {
        assert_eq!(
            told("uthxaxea", &[]),
            "user u0, worked t1, a7, changed e6, ending t1"
        );
        assert_eq!(
            told("uthxaxea", &["t1"]),
            "user u0, worked t1, run2, a4, run2, a7, changed e6, ending t1"
        );
        assert_eq!(
            told("utxa", &["t1", "run x2", "step x2"]),
            "user u0, worked t1, run1, step x2, detail x2, a3, ending t1"
        );
        // Without anything to fold there is nothing to unfold either.
        assert_eq!(told("uta", &[]), "user u0, worked t1, a2, ending t1");
        assert_eq!(told("utn", &[]), "user u0, worked t1, note n2");
    }

    #[test]
    fn shows_what_goes_on() {
        assert_eq!(told("uT", &[]), "user u0, worked T1, busy");
        assert_eq!(told("uThx", &[]), "user u0, worked T1, run2!");
        assert_eq!(told("uTxa", &[]), "user u0, worked T1, run1, a3");
        assert_eq!(
            told("uTxq", &[]),
            "user u0, worked T1, run1, asked q3, busy"
        );
    }

    #[test]
    fn shows_helpers_by_themselves() {
        let call = json!({
            "kind": "tool-call", "name": "Agent", "state": "completed", "input": { "prompt": "Look" },
            "helper": { "id": "h", "state": "completed", "report": "Found" },
        });
        let mut all = items("uTx");
        all.push(Item::read(&json!({ "itemId": "c3", "body": call })).unwrap());
        for mut it in items("xa") {
            (it.helper, it.id) = (Some("h".into()), format!("h{}", it.id));
            all.push(it);
        }
        let open = HashSet::new();
        let keys = |rows: Vec<Row>| {
            let keys = rows.iter().map(|it| it.key(&all));
            keys.collect::<Vec<_>>().join(", ")
        };
        // What it says in there is not said to the user.
        let told = keys(rows(&all, &open, true, |_| 1));
        assert_eq!(told, "user u0, worked T1, run x2, helper c3, busy");
        let told = keys(rows(&all, &open, false, |_| 1));
        assert_eq!(told, "user u0, worked T1, run x2");
        let of = |works| keys(of_helper(&all, ("h", Some(3), works), &open, |_| 1));
        assert_eq!(of(false), "order c3, run hx0, answer 0 ha1");
        assert_eq!(of(true), "order c3, run hx0, answer 0 ha1");
        all.pop();
        let keys = |rows: Vec<Row>| {
            let keys = rows.iter().map(|it| it.key(&all));
            keys.collect::<Vec<_>>().join(", ")
        };
        let of = |works| keys(of_helper(&all, ("h", Some(3), works), &open, |_| 1));
        assert_eq!(of(false), "order c3, run hx0, report c3");
        assert_eq!(of(true), "order c3, run hx0");
    }

    #[test]
    fn hides_superseded_questions() {
        let mut all = items("ut");
        all.push(
            Item::read(&json!({
                "itemId": "q2",
                "body": { "kind": "question", "resolution": { "state": "cancelled", "cancelCause": "superseded" } }
            }))
            .unwrap(),
        );
        all.push(
            Item::read(&json!({
                "itemId": "q3",
                "body": { "kind": "question", "resolution": { "state": "resolved" } }
            }))
            .unwrap(),
        );
        let open = HashSet::new();
        let keys: Vec<String> = rows(&all, &open, true, |_| 1)
            .iter()
            .map(|r| r.key(&all))
            .collect();
        assert_eq!(keys.join(", "), "user u0, worked t1, asked q3");
    }

    #[test]
    fn keeps_questions_with_their_turns() {
        assert_eq!(
            told("utauta", &[]),
            "user u0, worked t1, a2, ending t1, user u3, worked t4, a5, ending t4"
        );
        // One that was put in while it worked stays where it was.
        assert_eq!(
            told("utxua", &[]),
            "user u0, worked t1, user u3, a4, ending t1"
        );
        // The page may begin in the middle of a turn.
        assert_eq!(told("xa", &[]), "run1, a1");
    }

    #[test]
    fn preserves_pre_steer_and_pre_question_prose_and_keeps_plan_cards_visible() {
        // Pre-steer prose (`a3`) before a mid-turn steer (`u4`) is kept even when folded.
        assert_eq!(
            told("utxauxa", &[]),
            "user u0, worked t1, a3, user u4, a6, ending t1"
        );
        // Pre-question prose (`a3`) before a settled question (`q4`) is kept even when folded.
        assert_eq!(
            told("utxaqxa", &[]),
            "user u0, worked t1, a3, asked q4, a6, ending t1"
        );
        // Steered user message right before a new turn is NOT stolen by the next turn.
        let mut all = items("utxt");
        all.insert(
            3,
            Item::read(&json!({
                "itemId": "s3",
                "turnScope": { "kind": "turn", "turnItemId": "t1" },
                "body": { "kind": "message", "role": "user", "via": "steer", "blocks": [] }
            }))
            .unwrap(),
        );
        // Also insert a plan document card before a tool inside the turn: never folded away.
        all.insert(
            2,
            Item::read(&json!({
                "itemId": "p2",
                "body": { "kind": "status", "presentation": "plan-document", "text": "# Plan" }
            }))
            .unwrap(),
        );
        let open = HashSet::new();
        let keys: Vec<String> = rows(&all, &open, true, |_| 1)
            .iter()
            .map(|r| r.key(&all))
            .collect();
        assert_eq!(
            keys.join(", "),
            "user u0, worked t1, plan p2, user s3, worked t3"
        );
    }
}
