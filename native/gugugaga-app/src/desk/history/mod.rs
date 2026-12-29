//! Earlier conversations with agents, whatever they were held in. Used by both the full History
//! page (`⇧⌘Y`) and the right-panel `智能体 / Agents` tab.

mod page;
pub(super) mod read;

use gugugaga_kit::list::Place;
use gugugaga_kit::menu::Item;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use super::agents::{self, Start};
use super::files::{within, Opening};
use super::parts::*;
use super::reader::Source;
use super::{Desk, Mode};
use crate::backend::{new_id, parse_iso_ms};

/// What its reader is known by.
pub(super) const KEY: &str = "history";
/// Default number of sessions fetched per depth tier.
pub(super) const DEFAULT_DEPTH: usize = 250;
/// Words are looked for once the user pauses.
const PAUSE: Duration = Duration::from_millis(250);

#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub agent: String,
    pub id: String,
    pub title: String,
    pub folder: Option<String>,
    pub branch: Option<String>,
    pub model: Option<String>,
    /// Where it is written down. Some share a database, and are named after a `#`.
    pub file: String,
    pub codex_home: Option<String>,
    pub at: u64,
    pub created_at: u64,
    pub messages: u64,
    pub tokens: u64,
    pub queued: u64,
    pub is_empty: bool,
    /// What the user said last, or last preview message `(is_user, text)`.
    pub last: Option<String>,
    pub last_preview: Option<(bool, String)>,
    pub helpers: u64,
    /// How to go on with it in any terminal.
    pub command: String,
    /// The words around what was looked for.
    pub found: Option<String>,
    /// Owned GuguGaga chat id, when this entry represents a multi-provider chat journal.
    pub gugugaga_chat: Option<String>,
}

impl Session {
    /// One of the list, or one that was found.
    pub(super) fn read(value: &Value) -> Option<Self> {
        let text = |name: &str| {
            let text = value[name].as_str().filter(|it| !it.is_empty());
            text.map(ToOwned::to_owned)
        };
        let source = &value["source"];
        let parse_ms = |k: &str| {
            value[k]
                .as_str()
                .and_then(parse_iso_ms)
                .and_then(|it| u64::try_from(it).ok())
        };
        let modified = parse_ms("modifiedAt").unwrap_or(0);
        let at = parse_ms("updatedAt").unwrap_or(modified);
        let created_at = parse_ms("createdAt").unwrap_or(modified.max(at));
        let messages = value["messageCount"].as_u64().unwrap_or(0);
        let queued = value["queuedMessageCount"].as_u64().unwrap_or(0);
        let helpers = value["subagentTranscriptCount"].as_u64().unwrap_or(0);
        let preview_arr = value["previewMessages"].as_array();
        let has_preview = preview_arr.is_some_and(|arr| {
            arr.iter()
                .any(|m| matches!(m["role"].as_str(), Some("user" | "assistant")))
        });
        let last_preview = preview_arr
            .and_then(|arr| {
                arr.iter().rev().find_map(|m| {
                    let role = m["role"].as_str()?;
                    let txt = m["text"].as_str()?.trim();
                    if txt.is_empty() || !matches!(role, "user" | "assistant") {
                        return None;
                    }
                    Some((role == "user", txt.to_owned()))
                })
            })
            .or_else(|| text("lastUserPrompt").map(|t| (true, t)));
        let is_empty = messages == 0 && !has_preview && queued + helpers == 0;
        Some(Self {
            agent: text("agent")?,
            id: text("sessionId")?,
            title: text("title").unwrap_or_default(),
            folder: text("cwd"),
            branch: text("branch"),
            model: text("model"),
            file: text("filePath").or_else(|| source["filePath"].as_str().map(Into::into))?,
            codex_home: text("codexHome").or_else(|| source["codexHome"].as_str().map(Into::into)),
            at,
            created_at,
            messages,
            tokens: value["totalTokens"].as_u64().unwrap_or(0),
            queued,
            is_empty,
            last: text("lastUserPrompt"),
            last_preview,
            helpers,
            command: text("resumeCommand").unwrap_or_default(),
            found: value["evidence"]["snippet"].as_str().map(Into::into),
            gugugaga_chat: text("gugugagaChatId"),
        })
    }

    pub(super) fn fits(&self, words: &[String]) -> bool {
        let known = [
            Some(&self.title),
            self.folder.as_ref(),
            self.branch.as_ref(),
            self.last.as_ref(),
            Some(&self.id),
        ];
        let known: Vec<String> = known
            .into_iter()
            .flatten()
            .map(|it| it.to_lowercase())
            .collect();
        words
            .iter()
            .all(|word| known.iter().any(|it| it.contains(word)))
    }

    pub(super) fn source(&self) -> Source {
        Source {
            agent: self.agent.clone(),
            session: self.id.clone(),
            file: Some(self.file.clone()),
            folder: self.folder.clone().unwrap_or_default(),
        }
    }
}

/// Where conversations were held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    #[default]
    All,
    Project,
    Workspace,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GroupBy {
    #[default]
    Project,
    Folder,
    Agent,
    Date,
}

impl GroupBy {
    fn id(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Folder => "folder",
            Self::Agent => "agent",
            Self::Date => "date",
        }
    }

    fn read(s: &str) -> Option<Self> {
        match s {
            "project" => Some(Self::Project),
            "folder" => Some(Self::Folder),
            "agent" => Some(Self::Agent),
            "date" => Some(Self::Date),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortBy {
    #[default]
    Updated,
    Created,
}

impl SortBy {
    fn id(self) -> &'static str {
        match self {
            Self::Updated => "updated",
            Self::Created => "created",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchSort {
    #[default]
    Relevance,
    Newest,
}

impl SearchSort {
    fn id(self) -> &'static str {
        match self {
            Self::Relevance => "relevance",
            Self::Newest => "newest",
        }
    }
}

pub struct HistoryState {
    pub(super) all: Vec<Session>,
    pub(super) known: bool,
    pub(super) loading: bool,
    pub(super) refused: Option<String>,
    pub(super) limit: usize,
    pub(super) scope: Scope,
    pub(super) panel_scope: Scope,
    pub(super) agent: Option<String>,
    pub(super) disabled_agents: HashSet<String>,
    pub(super) group_by: GroupBy,
    pub(super) sort: SortBy,
    pub(super) search_sort: SearchSort,
    pub(super) hide_empty: bool,
    pub(super) depth: usize,
    pub(super) folded_groups: HashSet<String>,
    pub(super) query: String,
    /// Rises with every change of what is looked for, as answers can come late.
    asked: u64,
    pub(super) searching: bool,
    pub(super) search_cursor: Option<String>,
    pub(super) search_has_more: bool,
    pub(super) search_truncated: bool,
    pub(super) search_error: Option<String>,
    /// Those that hold the words somewhere.
    pub(super) found: Vec<Session>,
    pub(super) chosen: Option<String>,
    /// Expanded session id in the narrow right-panel Agents tab.
    pub(super) expanded_side: Option<String>,
    /// Cached first user prompt per session id (fetched on demand in panel details).
    pub(super) first_prompts: HashMap<String, String>,
    /// Conversations of helpers, by the one they helped in.
    pub(super) helpers: HashMap<String, Vec<Session>>,
    pub(super) helper: Option<Session>,
    pub(super) place: Rc<RefCell<Option<Place>>>,
    pub(super) steps: u64,
    /// Scope used when last loaded from backend (to re-query when switching to narrow scope).
    loaded_scope: Option<(Scope, Option<String>)>,
}

impl Default for HistoryState {
    fn default() -> Self {
        Self {
            all: Vec::new(),
            known: false,
            loading: false,
            refused: None,
            limit: DEFAULT_DEPTH,
            scope: Scope::All,
            panel_scope: Scope::Workspace,
            agent: None,
            disabled_agents: HashSet::new(),
            group_by: GroupBy::Project,
            sort: SortBy::Updated,
            search_sort: SearchSort::Relevance,
            hide_empty: false,
            depth: DEFAULT_DEPTH,
            folded_groups: HashSet::new(),
            query: String::new(),
            asked: 0,
            searching: false,
            search_cursor: None,
            search_has_more: false,
            search_truncated: false,
            search_error: None,
            found: Vec::new(),
            chosen: None,
            expanded_side: None,
            first_prompts: HashMap::new(),
            helpers: HashMap::new(),
            helper: None,
            place: Rc::default(),
            steps: 0,
            loaded_scope: None,
        }
    }
}

impl HistoryState {
    pub fn restore(&mut self, ui: &Value) {
        let h = &ui["desk"]["historyView"];
        if !h.is_object() {
            return;
        }
        if let Some(arr) = h["disabledAgents"].as_array() {
            self.disabled_agents = arr
                .iter()
                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                .collect();
        }
        if let Some(g) = h["group"].as_str().and_then(GroupBy::read) {
            self.group_by = g;
        }
        if h["sort"] == "created" {
            self.sort = SortBy::Created;
        }
        if h["searchSort"] == "newest" {
            self.search_sort = SearchSort::Newest;
        }
        self.hide_empty = h["hideEmptySessions"] == true;
        if let Some(d) = h["sessionLimit"].as_u64() {
            self.depth = d as usize;
            self.limit = if self.depth == 0 { 5000 } else { self.depth };
        }
    }

    pub fn keep(&self, ui: &mut Value) {
        let mut disabled: Vec<&String> = self.disabled_agents.iter().collect();
        disabled.sort();
        ui["desk"]["historyView"] = json!({
            "disabledAgents": disabled,
            "sort": self.sort.id(),
            "searchSort": self.search_sort.id(),
            "group": self.group_by.id(),
            "hideEmptySessions": self.hide_empty,
            "sessionLimit": self.depth,
        });
    }

    /// Number of view options differing from defaults (for the View options badge).
    pub(super) fn active_option_count(&self) -> usize {
        let mut n = 0;
        if !self.disabled_agents.is_empty() || self.agent.is_some() {
            n += 1;
        }
        if self.group_by != GroupBy::Project {
            n += 1;
        }
        if self.hide_empty {
            n += 1;
        }
        if self.depth != DEFAULT_DEPTH {
            n += 1;
        }
        n
    }

    pub(super) fn reset_view(&mut self) {
        self.agent = None;
        self.disabled_agents.clear();
        self.group_by = GroupBy::Project;
        self.hide_empty = false;
        self.depth = DEFAULT_DEPTH;
        self.limit = DEFAULT_DEPTH;
    }
}

/// The same folder can go by two names on a Mac.
pub(super) fn plain(path: &str) -> &str {
    let short = path
        .strip_prefix("/private")
        .filter(|it| it.starts_with("/tmp") || it.starts_with("/var"));
    short.unwrap_or(path).trim_end_matches('/')
}

pub(super) fn holds(folder: &str, path: &str) -> bool {
    let (folder, path) = (plain(folder), plain(path));
    folder == path || within(path, folder).is_some()
}

impl Desk {
    pub(super) fn open_history(&mut self) {
        self.mode = Mode::History;
        self.load_history_for(self.history.scope);
        if !self.readers.contains_key(KEY) {
            let helper = self.history.helper.take();
            self.read_helper(helper);
        }
    }

    /// Opens History scoped to a workspace/agent with an optional initial search (from `/resume`).
    pub(super) fn open_history_for(&mut self, scope: Scope, agent: Option<String>, query: String) {
        self.history.scope = scope;
        self.history.agent = agent;
        self.history.disabled_agents.clear();
        self.open_history();
        if !query.trim().is_empty() {
            self.look_for_history(query);
        } else {
            self.history.query.clear();
            self.history.found.clear();
            self.history.searching = false;
            self.history.search_cursor = None;
            self.history.search_has_more = false;
        }
    }

    /// Lets go of what was read once the page is left.
    pub(super) fn follow_history(&mut self) {
        if self.mode != Mode::History && self.readers.contains_key(KEY) {
            self.close_reader(KEY);
        }
    }

    fn scope_paths_for(&self, scope: Scope) -> Vec<String> {
        let Some(here) = self.here() else {
            return Vec::new();
        };
        match scope {
            Scope::All => Vec::new(),
            Scope::Workspace => vec![here.folder],
            Scope::Project => {
                let mut paths: Vec<String> = self
                    .spaces
                    .get(&here.project)
                    .into_iter()
                    .flatten()
                    .map(|s| s.path.clone())
                    .take(64)
                    .collect();
                if !paths.contains(&here.folder) && paths.len() < 64 {
                    paths.push(here.folder);
                }
                paths
            }
        }
    }

    pub(super) fn load_history(&mut self) {
        let scope = if self.mode == Mode::History {
            self.history.scope
        } else {
            self.history.panel_scope
        };
        self.load_history_for(scope);
    }

    pub(super) fn ensure_panel_history(&mut self) {
        let scope = self.history.panel_scope;
        let key = (scope, self.workspace.clone());
        if !self.history.known || self.history.loaded_scope.as_ref() != Some(&key) {
            self.load_history_for(scope);
        }
    }

    pub(super) fn load_history_for(&mut self, scope: Scope) {
        if std::mem::replace(&mut self.history.loading, true) {
            return;
        }
        let scope_paths = self.scope_paths_for(scope);
        self.history.loaded_scope = Some((scope, self.workspace.clone()));
        let depth = self.history.depth;
        let limit = if depth == 0 {
            5000
        } else {
            self.history.limit.max(depth)
        };
        let mut request = json!({ "limit": limit, "force": true });
        if depth == 0 {
            request["unlimited"] = json!(true);
        }
        if !scope_paths.is_empty() {
            request["scopePaths"] = json!(scope_paths);
            request["scopeOnly"] = json!(true);
        }
        self.client
            .ask("aiVault:listSessions", vec![request], |desk, told| {
                let own = &mut desk.history;
                (own.loading, own.known) = (false, true);
                match told {
                    Ok(told) => {
                        let all = told["sessions"].as_array().into_iter().flatten();
                        own.all = all.filter_map(Session::read).collect();
                        own.refused = None;
                    }
                    Err(error) => own.refused = Some(error),
                }
            });
    }

    pub(super) fn more_history(&mut self) {
        self.history.limit = self.history.limit.saturating_add(250);
        self.load_history();
    }

    fn active_scope(&self) -> Scope {
        if self.mode == Mode::History {
            self.history.scope
        } else {
            self.history.panel_scope
        }
    }

    pub(super) fn look_for_history(&mut self, query: String) {
        let own = &mut self.history;
        own.query = query;
        own.asked += 1;
        let (asked, words) = (own.asked, own.query.trim().to_owned());
        own.search_cursor = None;
        own.search_has_more = false;
        own.search_truncated = false;
        own.search_error = None;
        if words.is_empty() {
            own.found.clear();
            own.searching = false;
            return;
        }
        if self.settings["aiVaultSearch"]["enabled"] == false {
            own.found.clear();
            own.searching = false;
            return;
        }
        own.searching = true;
        self.later(PAUSE, move |desk| {
            if desk.history.asked != asked {
                return;
            }
            desk.run_history_search(asked, words, None);
        });
    }

    pub(super) fn load_more_history_matches(&mut self) {
        let cursor = self.history.search_cursor.clone();
        let words = self.history.query.trim().to_owned();
        if cursor.is_none() || words.is_empty() || self.history.searching {
            return;
        }
        self.history.searching = true;
        let asked = self.history.asked;
        self.run_history_search(asked, words, cursor);
    }

    fn run_history_search(&mut self, asked: u64, words: String, cursor: Option<String>) {
        let scope = self.active_scope();
        let mut filters = json!({});
        if self.history.search_sort == SearchSort::Newest {
            filters["sort"] = json!("newest");
        }
        let known_agents: Vec<String> = self.known_history_agents();
        if let Some(only) = &self.history.agent {
            filters["agents"] = json!([only]);
        } else if !self.history.disabled_agents.is_empty() && !known_agents.is_empty() {
            let allowed: Vec<&String> = known_agents
                .iter()
                .filter(|a| !self.history.disabled_agents.contains(*a))
                .collect();
            filters["agents"] = json!(allowed);
        }
        let mut request = json!({
            "query": words,
            "limit": 40,
            "filters": filters,
        });
        if let Some(c) = &cursor {
            request["cursor"] = json!(c);
        }
        if let Some(here) = self.here() {
            match scope {
                Scope::Workspace => {
                    request["within"] =
                        json!({ "kind": "workspace", "worktreeId": here.workspace });
                }
                Scope::Project => {
                    request["within"] = json!({ "kind": "project", "projectKey": format!("repo:{}", here.project) });
                }
                Scope::All => {}
            }
        }
        let appending = cursor.is_some();
        let words_retry = words;
        self.client.ask(
            "aiVault:searchSessions",
            vec![request],
            move |desk, told| {
                let own = &mut desk.history;
                if own.asked != asked {
                    return;
                }
                own.searching = false;
                match told {
                    Ok(res) => {
                        let kind = res["kind"].as_str().unwrap_or_default();
                        if matches!(kind, "stale-cursor" | "malformed-cursor") && appending {
                            own.search_cursor = None;
                            own.found.clear();
                            desk.run_history_search(asked, words_retry, None);
                            return;
                        }
                        own.search_error = None;
                        own.search_truncated = res["truncated"]["candidates"] == true
                            || res["truncated"]["snippets"] == true;
                        own.search_has_more = res["page"]["hasMore"] == true;
                        own.search_cursor = res["page"]["cursor"].as_str().map(ToOwned::to_owned);
                        let hits: Vec<Session> = res["hits"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Session::read)
                            .collect();
                        if appending {
                            for h in hits {
                                if !own.found.iter().any(|x| x.id == h.id && x.file == h.file) {
                                    own.found.push(h);
                                }
                            }
                        } else {
                            own.found = hits;
                        }
                    }
                    Err(err) => {
                        own.search_error = Some(err);
                    }
                }
            },
        );
    }

    pub(super) fn known_history_agents(&self) -> Vec<String> {
        let mut kinds: Vec<String> = self.history.all.iter().map(|it| it.agent.clone()).collect();
        kinds.sort_unstable();
        kinds.dedup();
        kinds
    }

    /// The workspace a file or folder is in, the closest one first.
    pub(super) fn space_at(&self, path: &str) -> Option<String> {
        let spaces = self.spaces.values().flatten();
        let within = spaces.filter(|it| holds(&it.path, path));
        let closest = within.max_by_key(|it| plain(&it.path).len());
        closest.map(|it| it.id.clone())
    }

    pub(super) fn is_in_scope(&self, session: &Session, scope: Scope) -> bool {
        let folder = session.folder.as_deref().unwrap_or_default();
        match (scope, self.here()) {
            (Scope::All, _) => true,
            (_, None) => false,
            (Scope::Workspace, Some(here)) => holds(&here.folder, folder),
            (Scope::Project, Some(here)) => {
                let spaces = self.spaces.get(&here.project).into_iter().flatten();
                let mut folders = spaces.map(|it| it.path.as_str());
                folders.any(|it| holds(it, folder)) || holds(&here.folder, folder)
            }
        }
    }

    /// Sessions matching filters & scope, sorted according to current sort setting.
    pub(super) fn sessions_for_scope(&self, scope: Scope) -> Vec<&Session> {
        let own = &self.history;
        let words: Vec<String> = own
            .query
            .to_lowercase()
            .split_whitespace()
            .map(Into::into)
            .collect();
        let searching = !words.is_empty();
        let is_wanted = |it: &&Session| {
            if let Some(only) = &own.agent {
                if &it.agent != only {
                    return false;
                }
            } else if own.disabled_agents.contains(&it.agent) {
                return false;
            }
            if !searching && own.hide_empty && it.is_empty {
                return false;
            }
            self.is_in_scope(it, scope)
        };
        if searching {
            let mut all: Vec<&Session> = own.found.iter().filter(is_wanted).collect();
            for s in own.all.iter().filter(is_wanted) {
                if s.fits(&words) && !all.iter().any(|x| x.id == s.id && x.file == s.file) {
                    all.push(s);
                }
            }
            if own.search_sort == SearchSort::Newest {
                all.sort_by_key(|it| std::cmp::Reverse(it.at));
            }
            return all;
        }
        let mut all: Vec<&Session> = own.all.iter().filter(is_wanted).collect();
        match own.sort {
            SortBy::Updated => all.sort_by_key(|it| std::cmp::Reverse(it.at)),
            SortBy::Created => all.sort_by_key(|it| std::cmp::Reverse(it.created_at)),
        }
        all
    }

    pub(super) fn sessions_in_sight(&self) -> Vec<&Session> {
        self.sessions_for_scope(self.history.scope)
    }

    pub(super) fn chosen_session(&self) -> Option<&Session> {
        let chosen = self.history.chosen.as_ref()?;
        let mut all = self.history.all.iter().chain(&self.history.found);
        all.find(|it| it.id == *chosen)
    }

    pub(super) fn fetch_subagents_for(&mut self, session: &Session) {
        if session.helpers == 0 || self.history.helpers.contains_key(&session.id) {
            return;
        }
        let own = session.id.clone();
        let request = json!({ "agent": session.agent, "parentFilePath": session.file });
        self.client.ask(
            "aiVault:listSubagentSessions",
            vec![request],
            move |desk, told| {
                let told = told.unwrap_or_default();
                let all = told["sessions"].as_array().into_iter().flatten();
                let all = all.filter_map(Session::read).collect();
                desk.history.helpers.insert(own, all);
            },
        );
    }

    pub(super) fn fetch_first_prompt(&mut self, session: &Session) {
        if self.history.first_prompts.contains_key(&session.id) {
            return;
        }
        let own = session.id.clone();
        let req = json!({
            "agent": session.agent,
            "filePath": session.file,
            "sessionId": session.id,
        });
        self.client
            .ask("aiVault:getFirstUserPrompt", vec![req], move |desk, ans| {
                let text = ans
                    .ok()
                    .and_then(|v| v["prompt"].as_str().map(ToOwned::to_owned))
                    .unwrap_or_default();
                desk.history.first_prompts.insert(own, text);
            });
    }

    pub(super) fn choose_session(&mut self, id: &str) {
        let own = &mut self.history;
        if own.chosen.as_deref() == Some(id) && own.helper.is_none() {
            return;
        }
        (own.chosen, own.helper) = (Some(id.to_owned()), None);
        let Some(session) = self.chosen_session().cloned() else {
            return;
        };
        self.open_reader(KEY, session.source(), false);
        self.fetch_subagents_for(&session);
    }

    /// Reads what a helper did instead, or goes back to the conversation it helped in.
    pub(super) fn read_helper(&mut self, helper: Option<Session>) {
        let source = helper
            .as_ref()
            .or(self.chosen_session())
            .map(Session::source);
        self.history.helper = helper;
        if let Some(source) = source {
            self.open_reader(KEY, source, false);
        }
    }

    pub(super) fn step_session(&mut self, by: isize) {
        let all: Vec<String> = self
            .sessions_in_sight()
            .iter()
            .map(|it| it.id.clone())
            .collect();
        let chosen = self.history.chosen.as_ref();
        let at = chosen.and_then(|id| all.iter().position(|it| it == id));
        let next = match at {
            Some(at) => (at as isize + by).clamp(0, all.len() as isize - 1) as usize,
            None => 0,
        };
        if let Some(id) = all.get(next) {
            self.history.steps += 1;
            self.choose_session(id);
        }
    }

    /// View options dropdown menu shared by History page and right-panel Agents tab.
    pub(super) fn view_options_menu(&self) -> Vec<Item> {
        let mut items: Vec<Item> = Vec::new();
        let agents_list = self.known_history_agents();
        items.push(Item::Heading(self.say("智能体", "Agents").into()));
        items.push(
            item(self.say("选择全部", "Select all"), |desk| {
                desk.history.agent = None;
                desk.history.disabled_agents.clear();
                desk.remember();
            })
            .into(),
        );
        let all_agents = agents_list.clone();
        items.push(
            item(self.say("清除", "Clear"), move |desk| {
                desk.history.agent = None;
                desk.history.disabled_agents = all_agents.iter().cloned().collect();
                desk.remember();
            })
            .into(),
        );
        for kind in &agents_list {
            let checked = if let Some(only) = &self.history.agent {
                only == kind
            } else {
                !self.history.disabled_agents.contains(kind)
            };
            let k = kind.clone();
            items.push(
                item(agents::name(kind), move |desk| {
                    if let Some(only) = desk.history.agent.take() {
                        let all = desk.known_history_agents();
                        desk.history.disabled_agents =
                            all.into_iter().filter(|a| a != &only).collect();
                    }
                    if !desk.history.disabled_agents.remove(&k) {
                        desk.history.disabled_agents.insert(k.clone());
                    }
                    desk.remember();
                })
                .art(agents::art(kind))
                .checked(checked)
                .into(),
            );
        }
        items.push(Item::Line);
        items.push(Item::Heading(self.say("分组", "Group").into()));
        for (g, zh, en) in [
            (GroupBy::Project, "项目", "Project"),
            (GroupBy::Folder, "文件夹", "Folder"),
            (GroupBy::Agent, "智能体", "Agent"),
            (GroupBy::Date, "日期", "Date"),
        ] {
            items.push(
                item(self.say(zh, en), move |desk| {
                    desk.history.group_by = g;
                    desk.remember();
                })
                .checked(self.history.group_by == g)
                .into(),
            );
        }
        items.push(Item::Line);
        items.push(
            item(self.say("隐藏空会话", "Hide empty sessions"), |desk| {
                desk.history.hide_empty = !desk.history.hide_empty;
                desk.remember();
            })
            .checked(self.history.hide_empty)
            .into(),
        );
        let depth_items: Vec<Item> = [
            (250usize, "250（推荐）", "250 (Recommended)"),
            (500, "500（可能较慢）", "500 (May be slower)"),
            (1000, "1,000", "1,000"),
            (0, "无限制（最慢）", "Unlimited (Slowest)"),
        ]
        .into_iter()
        .map(|(d, zh, en)| {
            item(self.say(zh, en), move |desk| {
                desk.history.depth = d;
                desk.history.limit = if d == 0 { 5000 } else { d };
                desk.remember();
                desk.load_history();
            })
            .checked(self.history.depth == d)
            .into()
        })
        .collect();
        let depth_lbl = if self.history.depth == 0 {
            self.say("无限制", "Unlimited").to_owned()
        } else {
            self.history.depth.to_string()
        };
        items.push(Item::Group {
            title: if self.chinese {
                format!("历史记录数量：{depth_lbl}")
            } else {
                format!("History depth: {depth_lbl}")
            },
            items: depth_items,
        });
        if self.history.active_option_count() > 0 {
            items.push(Item::Line);
            items.push(
                item(self.say("重置视图", "Reset view"), |desk| {
                    desk.history.reset_view();
                    desk.remember();
                    desk.load_history();
                })
                .symbol("arrow.counterclockwise")
                .into(),
            );
        }
        items
    }

    pub(super) fn sort_menu(&self) -> Vec<Item> {
        let searching = !self.history.query.trim().is_empty();
        if searching {
            vec![
                item(self.say("最相关", "Most relevant"), |desk| {
                    desk.history.search_sort = SearchSort::Relevance;
                    desk.remember();
                    let q = desk.history.query.clone();
                    desk.look_for_history(q);
                })
                .checked(self.history.search_sort == SearchSort::Relevance)
                .into(),
                item(self.say("最新", "Newest"), |desk| {
                    desk.history.search_sort = SearchSort::Newest;
                    desk.remember();
                    let q = desk.history.query.clone();
                    desk.look_for_history(q);
                })
                .checked(self.history.search_sort == SearchSort::Newest)
                .into(),
            ]
        } else {
            vec![
                item(self.say("最后更新", "Last updated"), |desk| {
                    desk.history.sort = SortBy::Updated;
                    desk.remember();
                })
                .checked(self.history.sort == SortBy::Updated)
                .into(),
                item(self.say("创建时间", "Created"), |desk| {
                    desk.history.sort = SortBy::Created;
                    desk.remember();
                })
                .checked(self.history.sort == SortBy::Created)
                .into(),
            ]
        }
    }

    // ---- going on with it ----

    /// The workspace to go on in, and whether the conversation was held right there.
    pub(super) fn place_of(&self, session: &Session) -> Option<(String, bool)> {
        let folder = session.folder.as_deref().unwrap_or_default();
        if let Some(id) = self.space_at(folder).filter(|_| !folder.is_empty()) {
            let same = self
                .space(&id)
                .is_some_and(|it| plain(&it.path) == plain(folder));
            return Some((id, same));
        }
        let any = self.workspace.clone();
        let any = any.or_else(|| {
            Some(
                self.spaces
                    .values()
                    .flatten()
                    .find(|it| it.main)?
                    .id
                    .clone(),
            )
        });
        any.map(|it| (it, false))
    }

    /// Whether a chat can take it over. Claude only finds what was said in the same folder.
    pub(super) fn chat_can_go_on(&self, session: &Session) -> bool {
        let there = || self.place_of(session).is_some_and(|it| it.1);
        self.chatting.contains(&session.agent)
            && match session.agent.as_str() {
                "claude" => there(),
                "codex" => session.codex_home.is_none(),
                _ => false,
            }
    }

    /// Where the conversation goes on already: its workspace, and its pane.
    pub(super) fn session_open_at(&self, id: &str) -> Option<(String, String)> {
        let mut agents = self.agents.iter();
        let agent = agents.find(|(_, it)| it.session.as_deref() == Some(id));
        agent.map(|(pane, it)| (it.workspace.clone(), pane.clone()))
    }

    /// Opens the raw `.jsonl` / `.json` log file in an editor tab of the current workspace.
    pub(super) fn open_session_log(&mut self, session: &Session) {
        if session.file.is_empty() || session.file.contains('#') {
            return;
        }
        let Some(ws) = self.workspace.clone() else {
            let msg = self
                .say(
                    "无法打开日志 — 工作区已不可用",
                    "Couldn't open log — workspace is no longer available.",
                )
                .to_owned();
            return self.complain(msg);
        };
        self.enter_workspace(&ws);
        self.open_document(&session.file, Opening::default());
    }

    fn open_gugugaga_chat(&mut self, cid: &str) -> bool {
        if self.global_chats.contains_key(cid)
            || self
                .chat_of
                .get(cid)
                .is_some_and(|(ws, _, _)| ws == crate::backend::chat::GLOBAL_WORKSPACE)
        {
            self.open_global_chat(cid);
            return true;
        }
        if let Some((ws, _, agent)) = self.chat_of.get(cid).cloned() {
            if !ws.is_empty() {
                self.enter_workspace(&ws);
                let group = self.current_group(&ws);
                self.show_chat(&ws, cid, &agent, (group, None));
                return true;
            }
        }
        false
    }

    /// Resumes a session inside the CURRENT workspace ("Resume in New Tab").
    pub(super) fn resume_session_in_current(&mut self, session: &Session, as_chat: Option<bool>) {
        if as_chat != Some(false) {
            if let Some(cid) = session.gugugaga_chat.as_deref() {
                if self.open_gugugaga_chat(cid) {
                    return;
                }
            }
            if let Some((workspace, chat, agent)) = self.chat_of.get(&session.id).cloned() {
                self.enter_workspace(&workspace);
                let group = self.current_group(&workspace);
                return self.show_chat(&workspace, &chat, &agent, (group, None));
            }
        }
        let Some(workspace) = self.workspace.clone() else {
            return self.resume_session(session, as_chat);
        };
        let same = self
            .space(&workspace)
            .zip(session.folder.as_deref())
            .is_some_and(|(sp, f)| plain(&sp.path) == plain(f));
        let likes_chat = as_chat.unwrap_or_else(|| self.prefers_chat(&session.agent));
        let can_chat = self.chatting.contains(&session.agent)
            && match session.agent.as_str() {
                "claude" => same,
                "codex" => session.codex_home.is_none(),
                _ => false,
            };
        self.enter_workspace(&workspace);
        if likes_chat && can_chat {
            return self.resume_as_chat(&workspace, session);
        }
        let folder = session.folder.as_deref().filter(|_| !same);
        let before = folder.map(|it| format!("cd '{}'", it.replace('\'', r"'\''")));
        let mut env = json!({});
        if let Some(home) = &session.codex_home {
            env["CODEX_HOME"] = json!(home);
        }
        let start = Start {
            resume: Some(&session.id),
            before: before.as_deref(),
            env,
            ..Start::default()
        };
        self.start_agent(&session.agent, start);
    }

    /// Goes on with a conversation: where it is open, or in its own workspace.
    pub(super) fn resume_session(&mut self, session: &Session, as_chat: Option<bool>) {
        if as_chat.is_none() {
            if let Some((workspace, pane)) = self.session_open_at(&session.id) {
                return self.go_to_pane(&workspace, &pane);
            }
        }
        if as_chat != Some(false) {
            if let Some(cid) = session.gugugaga_chat.as_deref() {
                if self.open_gugugaga_chat(cid) {
                    return;
                }
            }
            if let Some((workspace, chat, agent)) = self.chat_of.get(&session.id).cloned() {
                self.enter_workspace(&workspace);
                let group = self.current_group(&workspace);
                return self.show_chat(&workspace, &chat, &agent, (group, None));
            }
        }
        let Some((workspace, same)) = self.place_of(session) else {
            let said = self.say(
                "先添加一个项目，才有地方继续",
                "Add a project first to go on in",
            );
            return self.complain(said);
        };
        let likes_chat = as_chat.unwrap_or_else(|| self.prefers_chat(&session.agent));
        let as_chat = likes_chat && self.chat_can_go_on(session);
        self.enter_workspace(&workspace);
        if as_chat {
            return self.resume_as_chat(&workspace, session);
        }
        let folder = session.folder.as_deref().filter(|_| !same);
        let before = folder.map(|it| format!("cd '{}'", it.replace('\'', r"'\''")));
        let mut env = json!({});
        if let Some(home) = &session.codex_home {
            env["CODEX_HOME"] = json!(home);
        }
        let start = Start {
            resume: Some(&session.id),
            before: before.as_deref(),
            env,
            ..Start::default()
        };
        self.start_agent(&session.agent, start);
    }

    fn resume_as_chat(&mut self, workspace: &str, session: &Session) {
        let (id, agent) = (new_id(), session.agent.clone());
        let params = json!({
            "envelope": { "sessionId": id, "clientOperationId": new_id() },
            "agent": agent, "worktree": format!("id:{workspace}"), "surfaceTab": false,
            "resumeFrom": { "providerSessionId": session.id },
        });
        let (workspace, group) = (workspace.to_owned(), self.current_group(workspace));
        self.client.call(
            "agentSession.create",
            params,
            move |desk, made| match made {
                Ok(_) => desk.show_chat(&workspace, &id, &agent, (group, None)),
                Err(error) => desk.complain(error),
            },
        );
    }

    /// Lets another agent go on, which is told where to read what was said.
    pub(super) fn hand_over_session(&mut self, session: &Session, to: &str) {
        let (session, to, chinese) = (session.clone(), to.to_owned(), self.chinese);
        let request = json!({
            "agent": session.agent, "filePath": session.file, "sessionId": session.id,
        });
        let go = move |desk: &mut Self, saved: Result<Value, String>| {
            let Some((workspace, _)) = desk.place_of(&session) else {
                return;
            };
            let saved = saved.unwrap_or_default();
            let file = saved["transcriptPath"].as_str().map(ToOwned::to_owned);
            let file = file.or_else(|| (!session.file.contains('#')).then(|| session.file.clone()));
            let words = handed_over(&session, file.as_deref(), chinese);
            desk.enter_workspace(&workspace);
            let start = Start {
                prompt: &words,
                ..Start::default()
            };
            desk.open_agent(&to, start);
        };
        self.client
            .ask("aiVault:prepareSessionHandoff", vec![request], go);
    }

    fn delete_session(&mut self, session: &Session) {
        let own = session.clone();
        let mut dialog = Dialog::new(
            self.say("删除这段对话？", "Delete this conversation?"),
            self.say("删除", "Delete"),
            move |desk, _| {
                let mut request =
                    json!({ "agent": own.agent, "filePath": own.file, "sessionId": own.id });
                if let Some(cid) = &own.gugugaga_chat {
                    request["gugugagaChatId"] = json!(cid);
                }
                let id = own.id.clone();
                let hear = move |desk: &mut Self, told: Result<Value, String>| {
                    let told = told.unwrap_or_else(|error| json!({ "error": error }));
                    if told["outcome"] != "deleted" {
                        let why = told["error"].as_str().or(told["reason"].as_str());
                        return desk.dialog_failed(why.unwrap_or("?").to_owned());
                    }
                    desk.close_dialog();
                    desk.history.all.retain(|it| it.id != id);
                    desk.history.found.retain(|it| it.id != id);
                    if desk.history.chosen.as_deref() == Some(id.as_str()) {
                        (desk.history.chosen, desk.history.helper) = (None, None);
                        desk.close_reader(KEY);
                    }
                    let msg = desk.say("会话已删除", "Session deleted").to_owned();
                    desk.tell(msg, None);
                };
                desk.client
                    .ask("aiVault:deleteSession", vec![request], hear);
            },
        );
        dialog.destructive = true;
        dialog.detail = self
            .say(
                "硬盘上的记录文件会被删掉，找不回来。",
                "Its file on disk will be removed and cannot be brought back.",
            )
            .into();
        self.open_dialog(dialog);
    }

    pub(super) fn session_menu(&self, session: &Session) -> Vec<Item> {
        let own = || session.clone();
        let mut items: Vec<Item> = Vec::new();
        if let Some((ws, pane)) = self.session_open_at(&session.id) {
            items.push(
                item(
                    self.say("跳转到原始窗格", "Jump to Original Pane"),
                    move |desk| desk.go_to_pane(&ws, &pane),
                )
                .symbol("arrow.up.right.square")
                .into(),
            );
        }
        let folder = session.folder.clone().unwrap_or_default();
        if let Some(space) = self.space_at(&folder).filter(|_| !folder.is_empty()) {
            items.push(
                item(
                    self.say("跳转到工作树", "Jump to Worktree"),
                    move |desk| desk.go_to(&space),
                )
                .symbol("arrow.right.square")
                .into(),
            );
        }
        items.push(Item::Line);
        if self.workspace.is_some() {
            let s_cur = own();
            items.push(
                item(
                    self.say("在新标签页中恢复", "Resume in New Tab"),
                    move |desk| desk.resume_session_in_current(&s_cur, None),
                )
                .symbol("plus.rectangle")
                .enabled(!session.is_empty)
                .into(),
            );
        }
        items.extend(self.ways_to_resume(session));
        items.push(Item::Line);
        {
            let s_ho = own();
            items.push(
                item(
                    self.say("交接给智能体…", "Hand off to agent…"),
                    move |desk| {
                        let ws = desk
                            .place_of(&s_ho)
                            .map(|it| it.0)
                            .or_else(|| desk.workspace.clone())
                            .unwrap_or_default();
                        desk.open_history_handoff(
                            ws,
                            s_ho.agent.clone(),
                            s_ho.title.clone(),
                            s_ho.folder.clone().unwrap_or_default(),
                            s_ho.id.clone(),
                            s_ho.file.clone(),
                        );
                    },
                )
                .symbol("arrow.right.arrow.left")
                .into(),
            );
        }
        items.push(self.hand_over_menu(session));
        items.push(Item::Line);
        for (zh, en, text) in [
            (
                "复制恢复命令",
                "Copy Resume Command",
                session.command.clone(),
            ),
            ("复制会话 ID", "Copy Session ID", session.id.clone()),
        ] {
            let copy = item(self.say(zh, en), move |desk| {
                gugugaga_kit::clipboard::write(&text);
                let msg = desk.say("已复制", "Copied").to_owned();
                desk.tell(msg, None);
            });
            items.push(copy.symbol("doc.on.doc").into());
        }
        let is_file = !session.file.is_empty() && !session.file.contains('#');
        if is_file {
            let s_log = own();
            items.push(
                item(self.say("打开日志", "Open Log"), move |desk| {
                    desk.open_session_log(&s_log);
                })
                .symbol("doc.text")
                .into(),
            );
            let log_path = session.file.clone();
            items.push(
                item(
                    self.say("复制日志路径", "Copy Log Path"),
                    move |desk| {
                        gugugaga_kit::clipboard::write(&log_path);
                        let msg = desk.say("日志路径已复制", "Log path copied").to_owned();
                        desk.tell(msg, None);
                    },
                )
                .symbol("link")
                .into(),
            );
        }
        items.push(Item::Line);
        let mut open = |zh, en, channel: &'static str, path: &str, enabled: bool| {
            let path = path.to_owned();
            let open = item(self.say(zh, en), move |desk| {
                desk.client.tell(channel, json!(path))
            });
            items.push(open.symbol("folder").enabled(enabled).into());
        };
        open(
            "显示日志",
            "Reveal Log",
            "shell:openInFileManager",
            &session.file,
            is_file,
        );
        open(
            "打开工作目录",
            "Open Working Directory",
            "shell:openPath",
            &folder,
            !folder.is_empty(),
        );
        items.push(Item::Line);
        let gone = own();
        let can_delete = is_file
            && matches!(
                session.agent.as_str(),
                "claude" | "codex" | "antigravity" | "opencode" | "opencode2"
            );
        let delete = item(self.say("删除…", "Delete…"), move |desk| {
            desk.delete_session(&gone)
        });
        items.push(delete.symbol("trash").enabled(can_delete).into());
        items
    }

    pub(super) fn ways_to_resume(&self, session: &Session) -> Vec<Item> {
        let mut items = Vec::new();
        if self.chat_can_go_on(session) || self.chat_of.contains_key(&session.id) {
            let own = session.clone();
            let go = item(
                self.say("在聊天中继续", "Go On in a Chat"),
                move |desk| {
                    desk.resume_session(&own, Some(true));
                },
            );
            items.push(go.symbol("bubble.left").enabled(!session.is_empty).into());
        }
        let own = session.clone();
        let go = item(
            self.say("在终端中继续", "Go On in a Terminal"),
            move |desk| {
                desk.resume_session(&own, Some(false));
            },
        );
        items.push(go.symbol("terminal").enabled(!session.is_empty).into());
        items
    }

    pub(super) fn hand_over_menu(&self, session: &Session) -> Item {
        let others = self.installed.iter().map(|kind| {
            let (own, to) = (session.clone(), kind.clone());
            let hand = item(agents::name(kind), move |desk| {
                desk.hand_over_session(&own, &to)
            });
            hand.art(agents::art(kind)).into()
        });
        Item::Group {
            title: self
                .say("交给 Agent 接着做", "Hand Over to an Agent")
                .into(),
            items: others.collect(),
        }
    }
}

/// What the next agent is told.
fn handed_over(session: &Session, file: Option<&str>, chinese: bool) -> String {
    let mut lines = vec![if chinese {
        format!("接着之前的对话“{}”继续做。", session.title)
    } else {
        format!("Go on with the earlier conversation “{}”.", session.title)
    }];
    let mut say = |zh: &str, en: &str, what: Option<&str>| {
        if let Some(what) = what.filter(|it| !it.is_empty()) {
            lines.push(format!("{}{what}", if chinese { zh } else { en }));
        }
    };
    say("工作目录：", "Folder: ", session.folder.as_deref());
    say(
        "我最后说的是：",
        "What I said last: ",
        session.last.as_deref(),
    );
    say(
        "完整记录在这个文件里，先读最后的部分：",
        "All of it is in this file; read the end of it first: ",
        file,
    );
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_is_listed_and_what_is_found() {
        let listed = json!({
            "agent": "claude", "sessionId": "s", "title": "修登录", "cwd": "/w/a", "branch": "main",
            "filePath": "/h/s.jsonl", "updatedAt": "2026-06-01T10:00:00.000Z", "messageCount": 3,
            "resumeCommand": "claude --resume s", "lastUserPrompt": "再跑测试",
        });
        let session = Session::read(&listed).unwrap();
        assert_eq!((session.at, session.messages), (1_780_308_000_000, 3));
        assert!(!session.is_empty);
        let fits = |words: &[&str]| {
            let words: Vec<String> = words.iter().map(|it| (*it).to_owned()).collect();
            session.fits(&words)
        };
        assert!(fits(&["登录", "测试"]) && fits(&["w/a", "main"]) && !fits(&["登录", "x"]));
        let hit = json!({
            "agent": "codex", "sessionId": "t", "title": "x", "updatedAt": "",
            "source": { "filePath": "/c/t.jsonl", "codexHome": "/c" }, "evidence": { "snippet": "…y…" },
        });
        let hit = Session::read(&hit).unwrap();
        assert_eq!(
            (
                hit.file.as_str(),
                hit.codex_home.as_deref(),
                hit.found.as_deref()
            ),
            ("/c/t.jsonl", Some("/c"), Some("…y…"))
        );
        let told = handed_over(&session, Some("/h/s.jsonl"), true);
        assert!(
            told.contains("修登录") && told.contains("再跑测试") && told.ends_with("/h/s.jsonl")
        );
    }

    #[test]
    fn knows_the_two_names_of_a_folder() {
        assert!(holds("/tmp/a", "/private/tmp/a/b") && holds("/private/tmp/a/", "/tmp/a"));
        assert!(!holds("/tmp/a", "/tmp/ab") && !holds("/w/a", "/w"));
        assert_eq!(plain("/private/etc"), "/private/etc");
    }

    #[test]
    fn restores_and_keeps_view_options() {
        let mut h = HistoryState::default();
        let ui = json!({
            "desk": {
                "historyView": {
                    "disabledAgents": ["codex"],
                    "sort": "created",
                    "searchSort": "newest",
                    "group": "folder",
                    "hideEmptySessions": true,
                    "sessionLimit": 500
                }
            }
        });
        h.restore(&ui);
        assert_eq!(h.group_by, GroupBy::Folder);
        assert_eq!(h.sort, SortBy::Created);
        assert_eq!(h.search_sort, SearchSort::Newest);
        assert!(h.hide_empty);
        assert_eq!(h.depth, 500);
        assert_eq!(h.active_option_count(), 4);
        let mut out = json!({ "desk": {} });
        h.keep(&mut out);
        assert_eq!(out["desk"]["historyView"]["group"], "folder");
        assert_eq!(out["desk"]["historyView"]["sessionLimit"], 500);
    }
}
