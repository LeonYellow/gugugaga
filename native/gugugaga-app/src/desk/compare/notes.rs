//! What a user writes beside changed lines, for the agent to work through.

use gugugaga_kit::element::*;
use serde_json::{json, Value};
use std::rc::Rc;
use std::sync::Arc;

use super::Comparison;
use crate::backend::{new_id, now};
use crate::desk::home::Home;
use crate::desk::parts::*;
use crate::desk::Desk;

#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub id: String,
    pub path: String,
    /// The line it stands below, from one; zero for the whole file.
    pub line: usize,
    /// Where the lines it is about begin, when there are several.
    first: Option<usize>,
    pub body: String,
    /// An agent has it already.
    pub sent: bool,
    /// As the backend keeps it, with everything this does not know.
    raw: Value,
}

/// A note that is being written.
#[derive(Clone, Debug, PartialEq)]
pub struct Writing {
    pub path: String,
    /// The first line it is about, and the last, below which it stands.
    first: usize,
    pub line: usize,
    text: String,
    /// The one that is changed, if it is there already.
    pub note: Option<String>,
}

impl Writing {
    /// Something new about these lines.
    pub fn on_lines(path: &str, first: usize, line: usize) -> Self {
        Self {
            path: path.to_owned(),
            first,
            line,
            text: String::new(),
            note: None,
        }
    }
}

impl Note {
    pub fn read(value: &Value) -> Option<Self> {
        let number = |name: &str| value[name].as_u64().map(|it| it as usize);
        Some(Self {
            id: value["id"].as_str()?.to_owned(),
            path: value["filePath"].as_str()?.to_owned(),
            line: number("lineNumber")?,
            first: number("startLine"),
            body: value["body"].as_str().unwrap_or_default().to_owned(),
            sent: value["sentAt"].is_number(),
            raw: value.clone(),
        })
    }

    fn new(workspace: &str, path: &str, (first, line): (usize, usize), body: &str) -> Self {
        let mut raw = json!({
            "id": new_id(), "worktreeId": workspace, "filePath": path, "source": "diff",
            "lineNumber": line, "body": body, "createdAt": now(), "side": "modified",
        });
        let first = (first < line).then_some(first);
        if let Some(first) = first {
            raw["startLine"] = json!(first);
        }
        Self {
            id: raw["id"].as_str().unwrap_or_default().to_owned(),
            path: path.to_owned(),
            line,
            first,
            body: body.to_owned(),
            sent: false,
            raw,
        }
    }

    fn change(&mut self, body: &str) {
        self.body = body.to_owned();
        self.sent = false;
        self.raw["body"] = json!(body);
        self.raw["updatedAt"] = json!(now());
        // It says something else now, which no agent has heard.
        if let Some(raw) = self.raw.as_object_mut() {
            raw.remove("sentAt");
        }
    }

    /// The lines it is about, when it does not simply stand below its only one.
    fn lines(&self, chinese: bool, is_away: bool) -> Option<String> {
        let last = self.line;
        match self.first.filter(|it| *it < last) {
            Some(first) if chinese => Some(format!("第 {first}–{last} 行")),
            Some(first) => Some(format!("Lines {first}–{last}")),
            None if !is_away || last == 0 => None,
            None if chinese => Some(format!("第 {last} 行")),
            None => Some(format!("Line {last}")),
        }
    }

    /// The way agents are told, which is the same in the web interface.
    fn told(&self) -> String {
        let place = match (self.line, self.first) {
            (0, _) => "Scope: file".to_owned(),
            (line, Some(first)) if first != line => format!("Lines: {first}-{line}"),
            (line, _) => format!("Line: {line}"),
        };
        let body = self.body.replace('\\', "\\\\").replace('"', "\\\"");
        let body = body.replace('\r', "\\r").replace('\n', "\\n");
        format!("File: {}\n{place}\nUser comment: \"{body}\"", self.path)
    }
}

/// All of them, as one message.
pub fn told(notes: &[Note]) -> String {
    let all: Vec<String> = notes.iter().map(Note::told).collect();
    all.join("\n\n")
}

impl Desk {
    pub(in crate::desk) fn notes_of(&self, home: &Home) -> Arc<Vec<Note>> {
        let space = self.space(&home.workspace);
        space.map(|it| Arc::clone(&it.notes)).unwrap_or_default()
    }

    fn keep_notes(&mut self, home: &Home, notes: Vec<Note>) {
        let raw: Vec<Value> = notes.iter().map(|it| it.raw.clone()).collect();
        // Shown at once; the backend tells the same a moment later.
        let mut spaces = self.spaces.values_mut().flatten();
        if let Some(space) = spaces.find(|it| it.id == home.workspace) {
            space.notes = Arc::new(notes);
        }
        for comparison in &self.comparisons {
            comparison.change();
        }
        self.update_space(&home.workspace, json!({ "diffComments": raw }));
    }

    /// Opens a field for a note below lines, given by the first and the last of them.
    pub(super) fn begin_note(&mut self, entity: &str, path: &str, (first, line): (usize, usize)) {
        if let Some(comparison) = self.comparison_mut(entity) {
            comparison.writing = Some(Writing::on_lines(path, first, line));
            comparison.change();
        }
    }

    fn change_note(&mut self, entity: &str, note: &Note) {
        if let Some(comparison) = self.comparison_mut(entity) {
            comparison.writing = Some(Writing {
                path: note.path.clone(),
                first: note.first.unwrap_or(note.line),
                line: note.line,
                text: note.body.clone(),
                note: Some(note.id.clone()),
            });
            comparison.change();
        }
    }

    fn end_note(&mut self, entity: &str, keeps: bool) {
        let Some(comparison) = self.comparison_mut(entity) else {
            return;
        };
        let Some(writing) = comparison.writing.take() else {
            return;
        };
        comparison.change();
        let home = comparison.home.clone();
        self.window.makeFirstResponder(None);
        let text = writing.text.trim();
        if !keeps || text.is_empty() {
            return;
        }
        let mut notes = self.notes_of(&home).to_vec();
        match &writing.note {
            Some(id) => {
                if let Some(note) = notes.iter_mut().find(|it| it.id == *id) {
                    note.change(text);
                }
            }
            None => notes.push(Note::new(
                &home.workspace,
                &writing.path,
                (writing.first, writing.line),
                text,
            )),
        }
        notes.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
        self.keep_notes(&home, notes);
    }

    pub(in crate::desk) fn add_markdown_note(
        &mut self,
        home: &Home,
        path: &str,
        lines: (usize, usize),
        body: &str,
    ) {
        let mut note = Note::new(&home.workspace, path, lines, body);
        note.raw["source"] = json!("markdown");
        let mut notes = self.notes_of(home).to_vec();
        notes.push(note);
        notes.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
        self.keep_notes(home, notes);
    }

    pub(in crate::desk) fn drop_notes(&mut self, home: &Home, fits: impl Fn(&Note) -> bool) {
        let mut notes = self.notes_of(home).to_vec();
        notes.retain(|it| !fits(it));
        self.keep_notes(home, notes);
    }

    /// Hands the notes no agent has yet to the one the user works with, or to a new one.
    pub(in crate::desk) fn send_notes(&mut self, home: &Home, agent: Option<&str>) {
        let mut notes = self.notes_of(home).to_vec();
        let fresh: Vec<Note> = notes.iter().filter(|it| !it.sent).cloned().collect();
        if fresh.is_empty() {
            return;
        }
        self.give_task(&told(&fresh), agent);
        for note in &mut notes {
            if !note.sent {
                note.sent = true;
                note.raw["sentAt"] = json!(now());
            }
        }
        self.keep_notes(home, notes);
    }

    pub(in crate::desk) fn send_all_notes(&mut self) {
        if let Some(home) = self.here().and_then(|it| self.repo_home(&it)) {
            self.send_notes(&home, None);
        }
    }

    // ---- what they look like ----

    /// A note. One that is away from its line says which that is.
    pub(super) fn note_card(&self, comparison: &Comparison, note: &Note, is_away: bool) -> Element {
        let theme = &self.theme;
        let entity = || comparison.entity.clone();
        let (own, changed) = (entity(), note.clone());
        let (home, id) = (comparison.home.clone(), note.id.clone());
        let mut said = vec![words(&note.body, 13.0, theme.foreground).lines(0)];
        if let Some(lines) = note.lines(self.chinese, is_away) {
            said.insert(0, words(lines, 11.5, theme.muted_foreground));
        }
        let mut parts = vec![
            icon("text.bubble", 13.0, theme.info),
            column(said).gap(2.0).grow(),
        ];
        if note.sent {
            parts.push(words(
                self.say("已交给 Agent", "Sent"),
                11.5,
                theme.muted_foreground,
            ));
        }
        parts.extend([
            self.small_symbol(
                "pencil",
                self.say("修改意见", "Edit note"),
                move |desk| {
                    desk.change_note(&own, &changed);
                },
            ),
            self.small_symbol(
                "trash",
                self.say("删除意见", "Delete note"),
                move |desk| {
                    desk.drop_notes(&home, |it| it.id == id);
                },
            ),
        ]);
        row(parts)
            .name("note")
            .align(Align::Start)
            .gap(8.0)
            .pad(8.0, 8.0, 8.0, 12.0)
            .radius(8.0)
            .border(theme.border)
            .background(theme.card)
    }

    pub(super) fn note_field(&self, comparison: &Comparison) -> Element {
        let theme = &self.theme;
        let Some(writing) = &comparison.writing else {
            return space();
        };
        let entity = || comparison.entity.clone();
        let hint = self.say("写给 Agent 的意见", "A note for the agent");
        let about = (writing.first < writing.line).then(|| {
            if self.chinese {
                format!("关于第 {}–{} 行", writing.first, writing.line)
            } else {
                format!("About lines {}–{}", writing.first, writing.line)
            }
        });
        let about = about.map(|it| words(it, 11.5, theme.muted_foreground));
        let mut text = typed(theme, &writing.text, hint);
        text.multiline = true;
        text.focused = true;
        let own = entity();
        text.changed = Some(hears(move |desk: &mut Self, text: String| {
            let comparison = desk.comparison_mut(&own);
            if let Some(writing) = comparison.and_then(|it| it.writing.as_mut()) {
                writing.text = text;
            }
        }));
        let own = entity();
        text.key = Some(Rc::new(move |key| {
            let own = own.clone();
            match key {
                Key::Enter {
                    shift: false,
                    option: false,
                    ..
                } => {
                    crate::desk::enter(move |desk| desk.end_note(&own, true));
                }
                Key::Escape => crate::desk::enter(move |desk| desk.end_note(&own, false)),
                _ => return false,
            }
            true
        }));
        let (keep, drop) = (entity(), entity());
        let below = [
            row([field(text).name("note")]).max_height(160.0),
            row([
                words(
                    self.say("↩ 保存，⇧↩ 换行", "↩ to save, ⇧↩ for a new line"),
                    11.5,
                    theme.muted_foreground,
                )
                .grow(),
                button(
                    theme,
                    self.say("取消", "Cancel"),
                    Kind::Quiet,
                    on(move |desk| desk.end_note(&drop, false)),
                )
                .height(24.0),
                button(
                    theme,
                    self.say("保存意见", "Save note"),
                    Kind::Primary,
                    on(move |desk| desk.end_note(&keep, true)),
                )
                .height(24.0),
            ])
            .gap(6.0),
        ];
        column(about.into_iter().chain(below))
            .name("writing a note")
            .gap(8.0)
            .pad(10.0, 10.0, 8.0, 12.0)
            .radius(8.0)
            .border(theme.ring)
            .background(theme.card)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_agents_what_was_noted() {
        let raw = json!({
            "id": "a", "filePath": "src/a.rs", "lineNumber": 12, "startLine": 10, "sentAt": 5,
            "body": "用 \"map\"\n好些", "scope": "unstaged",
        });
        let mut note = Note::read(&raw).unwrap();
        assert!(note.sent);
        let other = Note::new("w", "b.rs", (3, 3), "x");
        let several = Note::new("w", "b.rs", (3, 5), "x");
        assert_eq!(several.raw["startLine"], 3);
        assert_eq!(Note::read(&several.raw), Some(several));
        assert_eq!(
            told(&[note.clone(), other]),
            "File: src/a.rs\nLines: 10-12\nUser comment: \"用 \\\"map\\\"\\n好些\"\n\n\
             File: b.rs\nLine: 3\nUser comment: \"x\""
        );
        // What it does not know stays as it is.
        note.change("y");
        assert_eq!(note.raw["scope"], "unstaged");
        assert!(!note.sent && note.raw.get("sentAt").is_none());
    }
}
