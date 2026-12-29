//! What the tools of an agent do, told in a few words.

use serde_json::Value;
use similar::{ChangeTag, TextDiff};

use super::journal::{State, Tool};
use crate::desk::files::within;

/// Lines around a change that stay as they were.
const AROUND: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Read,
    Search,
    Run,
    Edit,
    Web,
    Helper,
    Plan,
    Other,
}

/// One step in one line.
#[derive(Debug, PartialEq)]
pub struct Told {
    pub sign: &'static str,
    pub verb: String,
    pub what: String,
    /// The folder of a file, or whatever else matters less.
    pub more: String,
}

/// A file as a tool changed it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Change {
    pub path: String,
    /// The lines that differ, each after a plus, a minus or a space.
    pub lines: String,
    pub added: usize,
    pub removed: usize,
}

pub fn kind(name: &str) -> Kind {
    match name {
        "Read" | "NotebookRead" => Kind::Read,
        "Grep" | "Glob" | "LS" | "ToolSearch" => Kind::Search,
        "Bash" | "BashOutput" | "KillShell" | "Monitor" => Kind::Run,
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => Kind::Edit,
        "WebSearch" | "WebFetch" => Kind::Web,
        "Task" | "Agent" => Kind::Helper,
        "TodoWrite" | "TaskCreate" | "TaskUpdate" | "ExitPlanMode" | "update_plan"
        | "update_steps" => Kind::Plan,
        _ => Kind::Other,
    }
}

fn first_line(text: &str) -> &str {
    text.trim().lines().next().unwrap_or_default()
}

/// A file's name, and the folder it is in without what is the same for all.
pub fn split_path(path: &str, root: &str) -> (String, String) {
    let short = within(path, root).unwrap_or(path);
    match short.rsplit_once('/') {
        Some((folder, name)) => (name.to_owned(), folder.to_owned()),
        None => (short.to_owned(), String::new()),
    }
}

/// What stands for all that a tool was given.
fn main_input(input: &Value) -> &str {
    let names = [
        "description",
        "command",
        "file_path",
        "path",
        "pattern",
        "url",
        "query",
        "prompt",
        "skill",
        "title",
        "name",
    ];
    let found = names.iter().find_map(|it| input[*it].as_str());
    first_line(found.unwrap_or_default())
}

/// The step that is worked on, from a list of all, or the only one a tool is about.
fn current_step(input: &Value) -> Option<String> {
    let lists = [("todos", "content"), ("plan", "step"), ("steps", "title")];
    let found = lists.iter().find_map(|(list, title)| {
        let goes = |it: &&Value| {
            let status = it["status"].as_str();
            matches!(status, Some("in_progress" | "inProgress"))
        };
        let step = input[*list].as_array()?.iter().find(goes)?;
        step["activeForm"]
            .as_str()
            .or_else(|| step[*title].as_str())
    });
    found.or_else(|| input["subject"].as_str()).map(Into::into)
}

pub fn tell(tool: &Tool, root: &str, chinese: bool) -> Told {
    let (kind, input) = (kind(&tool.name), &tool.input);
    let doing = tool.state == State::Running;
    let say = |zh: &str, en: &str| if chinese { zh } else { en }.to_owned();
    let verb = |zh: (&str, &str), en: (&str, &str)| {
        if doing {
            say(zh.0, en.0)
        } else {
            say(zh.1, en.1)
        }
    };
    let mut told = Told {
        sign: "wrench",
        verb: String::new(),
        what: main_input(input).to_owned(),
        more: String::new(),
    };
    match kind {
        Kind::Run => {
            told.sign = "terminal";
            told.verb = verb(("正在运行", "运行了"), ("Running", "Ran"));
            if input["description"].is_string() {
                told.more = first_line(input["command"].as_str().unwrap_or_default()).into();
            }
        }
        Kind::Read | Kind::Edit => {
            let path = input["file_path"]
                .as_str()
                .or_else(|| input["notebook_path"].as_str())
                .or_else(|| input["changes"][0]["path"].as_str())
                .unwrap_or_default();
            (told.what, told.more) = split_path(path, root);
            let more = input["changes"].as_array().map_or(0, Vec::len);
            if more > 1 {
                told.what = if chinese {
                    format!("{} 等 {more} 个文件", told.what)
                } else {
                    format!("{} and {} more", told.what, more - 1)
                };
            }
            if kind == Kind::Read {
                told.sign = "eye";
                told.verb = verb(("正在读取", "读取了"), ("Reading", "Read"));
            } else {
                told.sign = "square.and.pencil";
                told.verb = match tool.name.as_str() {
                    "Write" => verb(("正在写入", "写入了"), ("Writing", "Wrote")),
                    _ => verb(("正在编辑", "编辑了"), ("Editing", "Edited")),
                };
            }
        }
        Kind::Search => {
            told.sign = "magnifyingglass";
            told.verb = verb(("正在搜索", "搜索了"), ("Searching", "Searched"));
            if let Some(pattern) = input["pattern"].as_str() {
                told.what = pattern.into();
            }
            let place = input["path"].as_str().unwrap_or_default();
            told.more = within(place, root).unwrap_or(place).into();
        }
        Kind::Web if tool.name == "WebSearch" => {
            told.sign = "globe";
            told.verb = verb(
                ("正在搜索网页", "搜索了网页"),
                ("Searching the web for", "Searched the web for"),
            );
        }
        Kind::Web => {
            told.sign = "globe";
            told.verb = verb(("正在打开", "打开了"), ("Opening", "Opened"));
            told.what = input["url"].as_str().unwrap_or(&told.what).into();
        }
        Kind::Helper => {
            told.sign = "person.2";
            told.verb = verb(
                ("正在交给助手", "交给了助手"),
                ("Handing over", "Handed over"),
            );
        }
        Kind::Plan => {
            told.sign = "checklist";
            told.verb = verb(
                ("正在更新计划", "更新了计划"),
                ("Updating the plan", "Updated the plan"),
            );
            told.what = current_step(input).unwrap_or_default();
        }
        Kind::Other => {
            // Tools of others are named after their server.
            let parts: Vec<&str> = tool.name.split("__").collect();
            told.verb = match parts[..] {
                ["mcp", server, name] => {
                    told.sign = "puzzlepiece.extension";
                    format!("{server} · {name}")
                }
                _ => tool.name.clone(),
            };
        }
    }
    told
}

/// What a row of steps did altogether.
pub fn sum_up(tools: &[&Tool], chinese: bool) -> String {
    let mut counts: Vec<(Kind, usize)> = Vec::new();
    for tool in tools {
        let own = kind(&tool.name);
        match counts.iter_mut().find(|it| it.0 == own) {
            Some(known) => known.1 += 1,
            None => counts.push((own, 1)),
        }
    }
    let part = |(kind, count): &(Kind, usize)| {
        if chinese {
            return match kind {
                Kind::Read => format!("读取 {count} 个文件"),
                Kind::Search => format!("搜索 {count} 次"),
                Kind::Run => format!("运行 {count} 条命令"),
                Kind::Edit => format!("编辑 {count} 次文件"),
                Kind::Web => format!("上网 {count} 次"),
                Kind::Helper => format!("交给助手 {count} 次"),
                Kind::Plan => "更新计划".into(),
                Kind::Other => format!("使用 {count} 次工具"),
            };
        }
        let s = if *count == 1 { "" } else { "s" };
        match kind {
            Kind::Read => format!("read {count} file{s}"),
            Kind::Search => format!("searched {count} time{s}"),
            Kind::Run => format!("ran {count} command{s}"),
            Kind::Edit => format!("made {count} edit{s}"),
            Kind::Web => format!("went online {count} time{s}"),
            Kind::Helper => format!("asked {count} helper{s}"),
            Kind::Plan => "updated the plan".into(),
            Kind::Other => format!("used {count} tool{s}"),
        }
    };
    let parts: Vec<String> = counts.iter().map(part).collect();
    let text = parts.join(if chinese { "、" } else { ", " });
    if chinese {
        return text;
    }
    let mut letters = text.chars();
    let first = letters.next().map(|it| it.to_ascii_uppercase());
    first.into_iter().chain(letters).collect()
}

/// The lines that differ between two texts.
pub fn compare(path: &str, old: &str, new: &str) -> Change {
    let mut change = Change {
        path: path.to_owned(),
        ..Change::default()
    };
    let diff = TextDiff::from_lines(old, new);
    for (at, group) in diff.grouped_ops(AROUND).iter().enumerate() {
        if at > 0 {
            change.lines.push_str("@@\n");
        }
        for line in group.iter().flat_map(|it| diff.iter_changes(it)) {
            change.lines.push(match line.tag() {
                ChangeTag::Insert => {
                    change.added += 1;
                    '+'
                }
                ChangeTag::Delete => {
                    change.removed += 1;
                    '-'
                }
                ChangeTag::Equal => ' ',
            });
            change.lines.push_str(line.value().trim_end_matches('\n'));
            change.lines.push('\n');
        }
    }
    change
}

/// What an edit did to each file it touched.
pub fn changes(tool: &Tool) -> Vec<Change> {
    let input = &tool.input;
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    if let Some(all) = input["changes"].as_array() {
        // Given as patches already.
        return all
            .iter()
            .map(|it| {
                let lines = text(&it["diff"]);
                let count = |sign: char, head: &str| {
                    let own = lines.lines().filter(|it| it.starts_with(sign));
                    own.filter(|it| !it.starts_with(head)).count()
                };
                Change {
                    path: text(&it["path"]),
                    added: count('+', "+++"),
                    removed: count('-', "---"),
                    lines,
                }
            })
            .collect();
    }
    let path = text(&input["file_path"]);
    if let Some(edits) = input["edits"].as_array() {
        let mut whole = Change {
            path: path.clone(),
            ..Change::default()
        };
        for edit in edits {
            let one = compare(
                &path,
                &text(&edit["old_string"]),
                &text(&edit["new_string"]),
            );
            if !whole.lines.is_empty() {
                whole.lines.push_str("@@\n");
            }
            whole.lines.push_str(&one.lines);
            whole.added += one.added;
            whole.removed += one.removed;
        }
        return vec![whole];
    }
    let new = input["content"]
        .as_str()
        .or_else(|| input["new_string"].as_str());
    match new {
        Some(new) => vec![compare(&path, &text(&input["old_string"]), new)],
        None => Vec::new(),
    }
}

/// The same for several edits, each file once.
pub fn all_changes<'a>(tools: impl Iterator<Item = &'a Tool>) -> Vec<Change> {
    let mut all: Vec<Change> = Vec::new();
    for change in tools.flat_map(changes) {
        match all.iter_mut().find(|it| it.path == change.path) {
            Some(known) => {
                known.added += change.added;
                known.removed += change.removed;
                known.lines.push_str("@@\n");
                known.lines.push_str(&change.lines);
            }
            None => all.push(change),
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool(name: &str, input: Value) -> Tool {
        Tool {
            name: name.into(),
            input,
            output: String::new(),
            state: State::Done,
            helper: Value::Null,
        }
    }

    #[test]
    fn tells_steps_in_a_few_words() {
        let told = |name: &str, input: Value| {
            let told = tell(&tool(name, input), "/w", true);
            format!("{}|{}|{}", told.verb, told.what, told.more)
        };
        assert_eq!(
            told(
                "Bash",
                json!({ "command": "npm test\n--x", "description": "跑测试" })
            ),
            "运行了|跑测试|npm test"
        );
        assert_eq!(told("Bash", json!({ "command": "ls" })), "运行了|ls|");
        assert_eq!(
            told("Read", json!({ "file_path": "/w/src/a.rs" })),
            "读取了|a.rs|src"
        );
        assert_eq!(
            told("Read", json!({ "file_path": "/etc/hosts" })),
            "读取了|hosts|/etc"
        );
        assert_eq!(
            told("Grep", json!({ "pattern": "fn main", "path": "/w/src" })),
            "搜索了|fn main|src"
        );
        assert_eq!(
            told(
                "Edit",
                json!({ "changes": [{ "path": "/w/a" }, { "path": "/w/b" }] })
            ),
            "编辑了|a 等 2 个文件|"
        );
        assert_eq!(
            told("mcp__github__list", json!({ "query": "x" })),
            "github · list|x|"
        );
        let todos = json!({ "todos": [{ "content": "a", "status": "completed" }, { "content": "b", "status": "in_progress" }] });
        assert_eq!(told("TodoWrite", todos), "更新了计划|b|");
        // Whatever comes, it is only shown.
        assert_eq!(told("Read", json!(null)), "读取了||");
    }

    #[test]
    fn sums_up_a_run() {
        let all = [
            tool("Read", json!({})),
            tool("Bash", json!({})),
            tool("Read", json!({})),
        ];
        let all: Vec<&Tool> = all.iter().collect();
        assert_eq!(sum_up(&all, true), "读取 2 个文件、运行 1 条命令");
        assert_eq!(sum_up(&all, false), "Read 2 files, ran 1 command");
    }

    #[test]
    fn finds_what_an_edit_changed() {
        let edit =
            json!({ "file_path": "/w/a", "old_string": "a\nb\nc", "new_string": "a\nB\nC\nc" });
        let change = &changes(&tool("Edit", edit))[0];
        assert_eq!((change.added, change.removed), (2, 1));
        assert_eq!(change.lines, " a\n-b\n+B\n+C\n c\n");
        let write = json!({ "file_path": "/w/n", "content": "x\ny\n" });
        assert_eq!(changes(&tool("Write", write))[0].added, 2);
        let patch = json!({ "changes": [{ "path": "/w/a", "diff": "--- a\n+++ b\n@@ -1 +1 @@\n-x\n+y\n+z\n" }] });
        let change = &changes(&tool("Edit", patch))[0];
        assert_eq!((change.added, change.removed), (2, 1));
        let far = compare(
            "p",
            &"l\n".repeat(30),
            &format!("x\n{}y\n", "l\n".repeat(29)),
        );
        assert!(far.lines.contains("@@\n") && far.lines.lines().count() < 20);
    }

    #[test]
    fn counts_each_file_once() {
        let edit = |path: &str| {
            tool(
                "Edit",
                json!({ "file_path": path, "old_string": "a", "new_string": "b" }),
            )
        };
        let all = [edit("/a"), edit("/b"), edit("/a")];
        let found = all_changes(all.iter());
        let told: Vec<(&str, usize)> = found
            .iter()
            .map(|it| (it.path.as_str(), it.added))
            .collect();
        assert_eq!(told, [("/a", 2), ("/b", 1)]);
    }
}
