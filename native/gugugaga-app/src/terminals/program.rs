//! What programs say about their own work, so the app can tell who waits for the user.
//!
//! Most agents report it with OSC 7501, the Program Status Protocol
//! (<https://www.superlogical.com/rex/docs/build/program-status>): one record for the program and
//! one for each helper it runs. The others only show it in their window title.

use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// What a program that asks is told: the states and kinds understood here.
pub const SUPPORT: &str =
    "\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";
const MOST_RECORDS: usize = 256;
const LONGEST_BODY: usize = 4087;
const LONGEST_TEXT: usize = 400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
    Working,
    /// Waits for the user.
    Asking,
    Resting,
}

#[derive(Clone, Debug, PartialEq, Default)]
struct Record {
    /// None is the program itself; anything else a helper beneath it, as `parent/child`.
    id: Option<String>,
    state: String,
    kind: Option<String>,
    progress: Option<u64>,
    app: Option<String>,
    title: Option<String>,
    message: Option<String>,
}

/// What came of a report, in the interface's terms.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    /// An `AgentStatusPayload`, unless it reads as it did before.
    pub status: Option<Value>,
    /// The program's own words: its state, progress and message.
    pub facet: Value,
    /// Nothing is left to show.
    pub gone: bool,
    /// The program ended; this is not something it said.
    pub ended: bool,
}

#[derive(Default)]
pub struct Program {
    /// Least recently updated first.
    records: Vec<Record>,
    root: Option<(&'static str, Option<&'static str>, bool)>,
    since: u64,
    /// Helpers go on after the program finished its own turn.
    held: bool,
    told: Option<Value>,
    facet: Value,
    /// The next report comes from a new run of a program.
    starts_anew: bool,
    speaking: bool,
    helpers: HashMap<String, u64>,
}

impl Program {
    /// Takes one report. None when it says nothing new, or is malformed.
    pub fn hear(&mut self, body: &str, now: u64) -> Option<Change> {
        let (record, clear) = parse(body)?;
        self.speaking = true;
        if clear {
            let before = self.records.len();
            match &record.id {
                None => self.records.clear(),
                Some(id) => self.records.retain(|it| !beneath(it.id.as_deref(), id)),
            }
            if self.records.len() == before {
                return None;
            }
        } else {
            self.records.retain(|it| it.id != record.id);
            if self.records.len() >= MOST_RECORDS {
                self.records.remove(0);
            }
            self.records.push(record);
        }
        Some(self.changed(false, now))
    }

    /// The shell shows its prompt again: whatever ran has ended. What it finished stays to be seen.
    pub fn prompt(&mut self, now: u64) -> Option<Change> {
        let before = self.records.len();
        self.records
            .retain(|it| matches!(it.state.as_str(), "done" | "error"));
        self.end(before != self.records.len(), now)
    }

    pub fn reset(&mut self, now: u64) -> Option<Change> {
        let any = !self.records.is_empty();
        self.records.clear();
        self.end(any, now)
    }

    fn end(&mut self, changed: bool, now: u64) -> Option<Change> {
        let spoke = std::mem::take(&mut self.speaking);
        let change = changed.then(|| self.changed(true, now));
        self.starts_anew |= spoke;
        change
    }

    pub fn activity(&self) -> Option<Activity> {
        if !self.speaking {
            return None;
        }
        self.own().map(|root| match root.state.as_str() {
            "working" => Activity::Working,
            "blocked" => Activity::Asking,
            _ => Activity::Resting,
        })
    }

    /// The last state, for an app that starts while this program runs.
    pub fn describe(&self) -> Value {
        json!({ "status": self.told, "facet": self.facet })
    }

    fn own(&self) -> Option<&Record> {
        self.records.iter().find(|it| it.id.is_none())
    }

    fn changed(&mut self, ended: bool, now: u64) -> Change {
        let facet = self.own().map_or(Value::Null, |root| facet(root, now));
        if !same_facet(&facet, &self.facet) {
            self.facet = facet;
        }
        let gone = self.records.is_empty();
        let status = self.status(now);
        Change {
            status: if gone {
                Some(status.unwrap_or_else(
                    || json!({ "state": "done", "prompt": "", "sessionBoundary": true }),
                ))
            } else {
                status
            },
            facet: self.facet.clone(),
            gone,
            ended,
        }
    }

    /// State, verdict, and whether it only says that no turn is running.
    fn verdict(&self, anew: bool) -> Option<(&'static str, Option<&'static str>, bool)> {
        let before = self.root;
        let boundary = ("done", None, true);
        let Some(root) = self.own() else {
            // A dropped record proves the program ended, not how.
            return before.filter(|it| !it.2).map(|_| boundary);
        };
        Some(match root.state.as_str() {
            "working" => ("working", None, false),
            "blocked" => (asks(root), None, false),
            "done" => ("done", Some("success"), false),
            "error" => ("done", Some("failure"), false),
            _ => match before {
                Some(it) if !anew && !it.2 && it.0 == "done" => it,
                // OpenCode ends every turn at rest and never says done.
                Some(it) if !anew && !it.2 && root.app.as_deref() == Some("opencode") => {
                    ("done", None, false)
                }
                _ => boundary,
            },
        })
    }

    fn status(&mut self, now: u64) -> Option<Value> {
        let anew = std::mem::take(&mut self.starts_anew);
        let Some(verdict) = self.verdict(anew) else {
            self.root = None;
            self.told = None;
            return None;
        };
        let (own, outcome, boundary) = verdict;
        if anew || self.root.is_none_or(|it| (it.0, it.1) != (own, outcome)) {
            self.since = now;
            self.held = false;
            self.told = None;
        }
        self.root = Some(verdict);
        let helpers = self.helpers(now);
        let any = |state: &str| helpers.iter().any(|it| it["state"] == state);
        let state = match own {
            "done" if !boundary && any("waiting") => "waiting",
            "done" if !boundary && any("working") => "working",
            _ => own,
        };
        self.held |= state != own && outcome == Some("failure");

        let mut status = json!({
            "state": state,
            "prompt": "",
            "mainAgent": { "state": own, "stateStartedAt": self.since },
        });
        if let Some(outcome) = outcome {
            status["mainAgent"]["outcome"] = json!(outcome);
        }
        let root = self.own();
        if let Some(agent) = root.and_then(|root| root.app.as_deref()).map(agent) {
            status["agentType"] = json!(agent);
        }
        if let Some(message) = root
            .and_then(|root| root.message.as_deref())
            .and_then(plain)
        {
            if own != "done" {
                status["toolInput"] = json!(message);
            } else if !boundary {
                status["lastAssistantMessage"] = json!(message);
            }
        }
        if boundary {
            status["sessionBoundary"] = json!(true);
        }
        if !helpers.is_empty() {
            status["subagents"] = json!(helpers);
        }
        if self.held {
            status["turnCompletedAt"] = json!(self.since);
        }
        if self.told.as_ref() == Some(&status) {
            return None;
        }
        self.told = Some(status.clone());
        Some(status)
    }

    fn helpers(&mut self, now: u64) -> Vec<Value> {
        let own = self.own().and_then(|root| root.app.clone());
        // OpenCode's other records are sessions of their own.
        if own.as_deref() == Some("opencode") {
            return Vec::new();
        }
        let mut started = HashMap::new();
        let mut helpers = Vec::new();
        for record in &self.records {
            let Some(id) = &record.id else { continue };
            let state = match record.state.as_str() {
                "working" => "working",
                "blocked" => asks(record),
                "idle" => "idle",
                _ => continue,
            };
            let since = self.helpers.get(id).copied().unwrap_or(now);
            started.insert(id.clone(), since);
            let mut helper = json!({ "id": id, "state": state, "startedAt": since });
            if let Some(app) = record.app.as_deref().or(own.as_deref()) {
                helper["agentType"] = json!(agent(app));
            }
            let text = record.title.as_deref().or(record.message.as_deref());
            if let Some(text) = text.and_then(plain) {
                helper["description"] = json!(text);
            }
            helpers.push(helper);
        }
        self.helpers = started;
        helpers
    }
}

fn beneath(id: Option<&str>, parent: &str) -> bool {
    id.and_then(|id| id.strip_prefix(parent))
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Approvals and questions belong to the running turn; a sign-in outlives it.
fn asks(record: &Record) -> &'static str {
    match record.kind.as_deref() {
        Some("permission" | "question") => "waiting",
        _ => "blocked",
    }
}

fn facet(root: &Record, now: u64) -> Value {
    let mut facet = json!({ "state": root.state, "observedAt": now });
    if let Some(kind) = &root.kind {
        facet["kind"] = json!(kind);
    }
    if let Some(progress) = root.progress {
        facet["progress"] = json!(progress);
    }
    if let Some(message) = root.message.as_deref().and_then(plain) {
        facet["message"] = json!(message);
    }
    facet
}

/// When it was said does not make it news.
fn same_facet(one: &Value, other: &Value) -> bool {
    let said = |facet: &Value| {
        let mut said: Map<String, Value> = facet.as_object().cloned().unwrap_or_default();
        said.remove("observedAt");
        said
    };
    one.is_null() == other.is_null() && said(one) == said(other)
}

/// The name this app knows an agent by.
fn agent(app: &str) -> &str {
    match app {
        "claude-code" => "claude",
        "dsh-tui" => "dsh",
        "grok-build" => "grok",
        "kimi-code" => "kimi",
        "kiro-cli" => "kiro",
        "mcode" => "minimax-code",
        "qodercli" => "qoder",
        "qoderclicn" => "qoder-cn",
        other => other,
    }
}

/// One safe line: nothing invisible that could disguise what it says.
fn plain(text: &str) -> Option<String> {
    let hidden = |it: char| matches!(it, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
    let clean: String = text.chars().filter(|it| !hidden(*it)).collect();
    let clean = clean.trim();
    if clean.chars().count() > LONGEST_TEXT {
        let short: String = clean.chars().take(LONGEST_TEXT - 1).collect();
        return Some(short + "…");
    }
    (!clean.is_empty()).then(|| clean.to_owned())
}

/// A report, and whether it withdraws the record it names.
fn parse(body: &str) -> Option<(Record, bool)> {
    if body.len() > LONGEST_BODY {
        return None;
    }
    let named = |text: &str| {
        !text.is_empty()
            && text
                .bytes()
                .all(|it| it.is_ascii_alphanumeric() || b"_.+-".contains(&it))
    };
    let mut record = Record::default();
    let mut state = None;
    let mut kind = None;
    let mut progress = None;
    for (key, value) in body.split(':').filter_map(|pair| pair.split_once('=')) {
        let value = value.trim();
        // A broken text or id voids the whole report; anything else malformed is skipped.
        match key.trim() {
            "state" => state = Some(value),
            "kind" => kind = Some(value),
            "progress" => progress = value.parse().ok().filter(|it: &u64| *it <= 100),
            "app" if value.len() > 32 => return None,
            "app" if named(value) => record.app = Some(value.into()),
            "msg" => record.message = Some(text(value, 2048)?),
            "title" => record.title = Some(text(value, 192)?),
            "id" => {
                let parts: Vec<_> = value.split('/').collect();
                let fine = value.len() <= 128
                    && parts.len() <= 8
                    && parts.iter().all(|it| it.len() <= 32 && named(it));
                if !fine {
                    return None;
                }
                record.id = Some(value.into());
            }
            _ => {}
        }
    }
    let state = state?;
    if state == "clear" {
        return Some((record, true));
    }
    if !["idle", "working", "done", "blocked", "error"].contains(&state) {
        return None;
    }
    record.state = state.into();
    if state == "blocked" {
        let known = kind.filter(|it| ["permission", "question", "auth"].contains(it));
        record.kind = known.map(Into::into);
    }
    if matches!(state, "blocked" | "working") {
        record.progress = progress;
    }
    Some((record, false))
}

fn text(encoded: &str, longest: usize) -> Option<String> {
    let bytes = STANDARD_NO_PAD.decode(encoded.trim_end_matches('=')).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    (text.len() <= longest && !text.chars().any(char::is_control)).then_some(text)
}

fn spins(letter: char) -> bool {
    matches!(letter, '\u{2800}'..='\u{28ff}' | '\u{25d0}'..='\u{25d3}' | '✦' | '⏲')
}

/// What a title gives away after another one. Codex only takes the spinner off when it is done.
pub fn title_change(before: &str, now: &str) -> Option<Activity> {
    let bare = |title: &str| title.replace(spins, "").trim().to_owned();
    let stopped = || title_activity(before) == Some(Activity::Working) && bare(before) == bare(now);
    title_activity(now).or_else(|| stopped().then_some(Activity::Resting))
}

/// What a window title gives away. Agents turn a spinner while they work.
pub fn title_activity(title: &str) -> Option<Activity> {
    let title = title.trim();
    if title.contains(['✋']) {
        return Some(Activity::Asking);
    }
    if title.contains(spins) {
        return Some(Activity::Working);
    }
    if title.starts_with(['✳', '◇']) || title.starts_with("OC | ") {
        return Some(Activity::Resting);
    }
    const NAMES: [&str; 21] = [
        "claude",
        "codex",
        "opencode",
        "aider",
        "droid",
        "cursor",
        "copilot",
        "hermes",
        "goose",
        "qwen",
        "kimi",
        "grok",
        "amp",
        "crush",
        "auggie",
        "cline",
        "kiro",
        "qoder",
        "devin",
        "antigravity",
        "agy",
    ];
    let lower = title.to_lowercase();
    let mut words = lower.split(|it: char| !it.is_alphanumeric());
    if !words.any(|word| NAMES.contains(&word)) {
        return None;
    }
    let says = |all: &[&str]| {
        all.iter()
            .any(|it| lower.ends_with(it) || lower.contains(&format!("{it} ")))
    };
    if says(&[
        "action required",
        "permission",
        "waiting for input",
        "needs input",
    ]) {
        Some(Activity::Asking)
    } else if says(&["working", "thinking", "running"]) {
        Some(Activity::Working)
    } else if says(&["ready", "idle", "done"]) {
        Some(Activity::Resting)
    } else {
        None
    }
}

/// Follows one terminal's activity. What a program reports counts for more than its title.
#[derive(Default)]
pub struct Tracker(Option<Activity>);

/// A change of activity worth telling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    Began,
    /// The turn is over, or stopped at a question.
    Ended(Activity),
    /// The agent itself is no longer there.
    Left,
}

impl Tracker {
    pub fn follow(&mut self, now: Option<Activity>) -> Option<Turn> {
        let before = self.0;
        match (before, now) {
            // A shell's title in the middle of a turn may pass; after one the agent is gone.
            (Some(Activity::Working), None) | (None, None) => None,
            (Some(_), None) => {
                self.0 = None;
                Some(Turn::Left)
            }
            (_, Some(now)) => {
                self.0 = Some(now);
                match (before == Some(Activity::Working), now == Activity::Working) {
                    (false, true) => Some(Turn::Began),
                    (true, false) => Some(Turn::Ended(now)),
                    _ => None,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(text: &str) -> String {
        STANDARD_NO_PAD.encode(text)
    }

    #[test]
    fn follows_a_turn() {
        let mut program = Program::default();
        let first = program.hear("state=idle:app=claude-code", 1).unwrap();
        let status = first.status.unwrap();
        assert_eq!(
            (&status["state"], &status["sessionBoundary"]),
            (&json!("done"), &json!(true))
        );

        let body = format!("state=working:app=claude-code:msg={}", said("改文件"));
        let status = program.hear(&body, 2).unwrap().status.unwrap();
        assert_eq!(status["agentType"], "claude");
        assert_eq!(status["toolInput"], "改文件");
        assert_eq!(status["mainAgent"]["stateStartedAt"], 2);
        assert_eq!(program.activity(), Some(Activity::Working));
        // The same again is no news.
        assert_eq!(program.hear(&body, 3).unwrap().status, None);

        let ask = program
            .hear("state=blocked:kind=permission:app=claude-code", 4)
            .unwrap();
        assert_eq!(ask.status.unwrap()["state"], "waiting");
        assert_eq!(ask.facet["kind"], "permission");
        let done = program
            .hear("state=done:app=claude-code", 5)
            .unwrap()
            .status
            .unwrap();
        assert_eq!(done["mainAgent"]["outcome"], "success");
        // A finished turn stays when its program ends; a running one goes.
        assert_eq!(program.prompt(6), None);
        assert_eq!(program.activity(), None);
        program.hear("state=working:app=codex", 7);
        let end = program.prompt(8).unwrap();
        assert!(end.gone && end.ended);
    }

    #[test]
    fn helpers_hold_a_finished_turn_open() {
        let mut program = Program::default();
        program.hear("state=working:app=pi", 1);
        program.hear("id=a/b:state=working", 2);
        let status = program
            .hear("state=done:app=pi", 3)
            .unwrap()
            .status
            .unwrap();
        assert_eq!(
            (&status["state"], &status["mainAgent"]["state"]),
            (&json!("working"), &json!("done"))
        );
        assert_eq!(status["subagents"][0]["startedAt"], 2);
        let status = program.hear("id=a:state=clear", 4).unwrap().status.unwrap();
        assert_eq!(status["state"], "done");
        assert!(status.get("subagents").is_none());
    }

    #[test]
    fn refuses_what_is_malformed() {
        for body in [
            "",
            "kind=auth",
            "state=new",
            "state=idle:id=a//b",
            "state=idle:msg=!!",
            "state=idle:msg=BwcH",
        ] {
            assert_eq!(parse(body), None, "{body}");
        }
        let (record, _) = parse("state=idle:Weird=1:progress=30:app=x y").unwrap();
        assert_eq!((record.progress, record.app), (None, None));
    }

    #[test]
    fn reads_titles() {
        for (title, activity) in [
            ("⠂ Fix the tests", Some(Activity::Working)),
            ("✳ Claude Code", Some(Activity::Resting)),
            ("✋ Action Required (demo)", Some(Activity::Asking)),
            ("codex ready", Some(Activity::Resting)),
            ("~/ready", None),
            ("zsh", None),
        ] {
            assert_eq!(title_activity(title), activity, "{title}");
        }
        assert_eq!(title_change("⠋ demo", "demo"), Some(Activity::Resting));
        assert_eq!(title_change("⠋ demo", "⠙ demo"), Some(Activity::Working));
        assert_eq!(title_change("⠋ demo", "vim"), None);
        assert_eq!(title_change("demo", "~"), None);
        let mut tracker = Tracker::default();
        let turns: Vec<_> = [
            Some(Activity::Resting),
            Some(Activity::Working),
            None,
            Some(Activity::Asking),
            None,
        ]
        .into_iter()
        .map(|it| tracker.follow(it))
        .collect();
        assert_eq!(
            turns,
            [
                None,
                Some(Turn::Began),
                None,
                Some(Turn::Ended(Activity::Asking)),
                Some(Turn::Left)
            ]
        );
    }
}
