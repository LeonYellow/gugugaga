//! Transcript discovery, disk-backed metadata index, external title caches and session listing.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use super::super::document::write_whole;
use super::super::new_id;
use super::super::projects::workspace_path;
use super::actions::session_to_wire;
use super::model::{
    encode_claude_project_path, matches_scope, norm_path, normalize_line, path_variants,
    strip_context_wrapper, CachedSession, PreviewMessage, PREVIEW_LIMIT, PREVIEW_MAX_CHARS,
    PROMPT_MAX_CHARS, TITLE_MAX_CHARS,
};
use super::parse_antigravity::{load_agy_summaries, parse_antigravity_db, AgySummary};
use super::parse_claude::parse_claude;
use super::parse_codex::{parse_codex, probe_codex_cwd};
use super::parse_other::{parse_antigravity, parse_opencode_json, query_opencode_sqlite};
use super::time::{format_iso_ms, now_ms};
use crate::host::lock;

const INDEX_VERSION: u64 = 3;
const DEFAULT_LIST_LIMIT: usize = 80;

#[derive(Clone)]
pub struct Candidate {
    pub agent: &'static str,
    pub path: PathBuf,
    pub size: u64,
    pub mtime_ms: i64,
    pub codex_home: Option<String>,
}

#[derive(Default)]
struct State {
    files: HashMap<String, CachedSession>,
    opencode_dbs: HashMap<String, (u64, i64, Vec<CachedSession>)>,
    codex_titles: HashMap<String, (u64, i64, HashMap<String, String>)>,
    agy_titles: HashMap<String, (u64, i64, HashMap<String, String>)>,
    agy_summaries: HashMap<String, (u64, i64, HashMap<String, AgySummary>)>,
    dirty: bool,
    last_scan_ms: Option<i64>,
}

pub struct Index {
    home: PathBuf,
    state_dir: PathBuf,
    cache_path: PathBuf,
    state: Mutex<State>,
    /// Whoever comes second waits, and finds what the first one has read.
    turn: Mutex<()>,
    saving: AtomicBool,
    generation: AtomicU64,
}

impl Index {
    pub fn open(state_dir: &Path, home: &Path) -> Self {
        let cache_path = state_dir.join("history-index.json");
        let mut state = State::default();
        if let Ok(bytes) = fs::read(&cache_path) {
            if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
                if v["version"].as_u64() == Some(INDEX_VERSION) {
                    for entry in v["files"].as_array().into_iter().flatten() {
                        if let Some(cs) = CachedSession::from_json(entry) {
                            state.files.insert(cs.file_path.clone(), cs);
                        }
                    }
                    state.last_scan_ms = v["lastScanMs"].as_i64();
                }
            }
        }
        Self {
            home: home.to_owned(),
            state_dir: state_dir.to_owned(),
            cache_path,
            state: Mutex::new(state),
            turn: Mutex::default(),
            saving: AtomicBool::new(false),
            generation: AtomicU64::new(1),
        }
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn last_scan_ms(&self) -> Option<i64> {
        lock(&self.state).last_scan_ms
    }

    pub fn flush(&self) {
        let payload = {
            let mut st = lock(&self.state);
            if !st.dirty {
                return;
            }
            st.dirty = false;
            let files: Vec<Value> = st.files.values().map(CachedSession::to_json).collect();
            json!({ "version": INDEX_VERSION, "lastScanMs": st.last_scan_ms, "files": files })
        };
        let _ = write_whole(&self.cache_path, payload.to_string().as_bytes());
    }

    pub fn clear(&self) {
        {
            let mut st = lock(&self.state);
            st.files.clear();
            st.opencode_dbs.clear();
            st.dirty = true;
        }
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.flush();
    }

    pub fn evict(&self, file_path: &str) {
        {
            let mut st = lock(&self.state);
            if st.files.remove(file_path).is_some() {
                st.dirty = true;
            }
        }
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.save_if_dirty();
    }

    fn save_if_dirty(&self) {
        if !self.saving.swap(true, Ordering::AcqRel) {
            self.flush();
            self.saving.store(false, Ordering::Release);
        }
    }

    pub fn discover_files(&self, include_agy_ide: bool) -> Vec<Candidate> {
        let mut out = Vec::new();
        walk_gugugaga_chats(&self.state_dir.join("chats"), &mut out);
        for root in self.claude_roots() {
            walk_claude(&root, &mut out);
        }
        for (root, codex_home) in self.codex_roots() {
            walk_codex(&root, codex_home.as_deref(), &mut out);
        }
        walk_antigravity(&self.home.join(".gemini/antigravity-cli/brain"), &mut out);
        if include_agy_ide {
            walk_antigravity(&self.home.join(".gemini/antigravity/brain"), &mut out);
        }
        walk_opencode_json(
            &self.home.join(".local/share/opencode/storage/session"),
            &mut out,
        );
        out.sort_by(|a, b| {
            b.mtime_ms
                .cmp(&a.mtime_ms)
                .then_with(|| a.path.cmp(&b.path))
        });
        out
    }

    pub fn claude_roots(&self) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        if let Some(custom) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|s| !s.is_empty()) {
            let p = PathBuf::from(custom).join("projects");
            if p.is_dir() {
                roots.push(p);
            }
        }
        let default = self.home.join(".claude/projects");
        if default.is_dir() && !roots.contains(&default) {
            roots.push(default);
        }
        roots
    }

    pub fn codex_roots(&self) -> Vec<(PathBuf, Option<String>)> {
        let mut roots = Vec::new();
        if let Some(custom) = std::env::var_os("CODEX_HOME").filter(|s| !s.is_empty()) {
            let home = PathBuf::from(&custom);
            let sess = home.join("sessions");
            if sess.is_dir() {
                roots.push((sess, Some(home.to_string_lossy().into_owned())));
            }
        }
        let default = self.home.join(".codex/sessions");
        if default.is_dir() && !roots.iter().any(|(p, _)| p == &default) {
            roots.push((default, None));
        }
        roots
    }

    pub fn refresh_all(
        &self,
        agents_filter: Option<&[&str]>,
        include_agy_ide: bool,
    ) -> Vec<CachedSession> {
        let candidates = self.discover_files(include_agy_ide);
        let mut filtered: Vec<Candidate> = match agents_filter {
            Some(allowed) => candidates
                .into_iter()
                .filter(|c| allowed.contains(&c.agent))
                .collect(),
            None => candidates,
        };
        if agents_filter.is_some_and(|a| a.contains(&"codex-archived")) {
            filtered.extend(self.codex_archived_candidates());
        }
        if agents_filter.is_some_and(|a| a.contains(&"antigravity-db")) {
            filtered.extend(self.antigravity_db_candidates());
        }
        let mut results = self.ensure_parsed(&filtered, agents_filter.is_none() && include_agy_ide);
        if agents_filter.is_none_or(|a| a.contains(&"opencode") || a.contains(&"opencode2")) {
            results.extend(self.read_opencode_dbs());
        }
        self.apply_external_titles(&mut results);
        self.save_if_dirty();
        results
    }

    fn codex_archived_candidates(&self) -> Vec<Candidate> {
        let mut out = Vec::new();
        let mut homes: Vec<(PathBuf, Option<String>)> = Vec::new();
        if let Some(custom) = std::env::var_os("CODEX_HOME").filter(|s| !s.is_empty()) {
            let h = PathBuf::from(custom);
            let arch = h.join("archived_sessions");
            if arch.is_dir() {
                homes.push((arch, Some(h.to_string_lossy().into_owned())));
            }
        }
        let default = self.home.join(".codex/archived_sessions");
        if default.is_dir() && !homes.iter().any(|(p, _)| p == &default) {
            homes.push((default, None));
        }
        for (root, codex_home) in homes {
            walk_codex_as(&root, codex_home.as_deref(), "codex-archived", &mut out);
        }
        out
    }

    fn antigravity_db_candidates(&self) -> Vec<Candidate> {
        let mut out = Vec::new();
        for dir in ["antigravity-cli", "antigravity"] {
            let conv = self.home.join(".gemini").join(dir).join("conversations");
            for entry in fs::read_dir(conv).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.extension().and_then(|s| s.to_str()) != Some("db") {
                    continue;
                }
                if let Ok(meta) = entry.metadata() {
                    if meta.is_file() && meta.len() > 0 {
                        out.push(Candidate {
                            agent: "antigravity-db",
                            path,
                            size: meta.len(),
                            mtime_ms: mtime_ms(&meta),
                            codex_home: None,
                        });
                    }
                }
            }
        }
        out.sort_by(|a, b| {
            b.mtime_ms
                .cmp(&a.mtime_ms)
                .then_with(|| a.path.cmp(&b.path))
        });
        out
    }

    fn load_agy_summaries(&self) -> HashMap<String, AgySummary> {
        let mut merged = HashMap::new();
        for dir in ["antigravity-cli", "antigravity"] {
            let root = self.home.join(".gemini").join(dir);
            let db = root.join("conversation_summaries.db");
            let Ok(meta) = fs::metadata(&db) else {
                continue;
            };
            let (size, mt) = (meta.len(), mtime_ms(&meta));
            let key = db.to_string_lossy().into_owned();
            let cached = lock(&self.state)
                .agy_summaries
                .get(&key)
                .filter(|(s, m, _)| *s == size && *m == mt)
                .map(|(_, _, map)| map.clone());
            let map = cached.unwrap_or_else(|| {
                let loaded = load_agy_summaries(&root);
                lock(&self.state)
                    .agy_summaries
                    .insert(key, (size, mt, loaded.clone()));
                loaded
            });
            merged.extend(map);
        }
        merged
    }

    fn ensure_parsed(&self, candidates: &[Candidate], prune_missing: bool) -> Vec<CachedSession> {
        let _turn = lock(&self.turn);
        let mut to_parse = Vec::new();
        let mut found = Vec::with_capacity(candidates.len());
        let seen_paths: HashSet<String> = candidates
            .iter()
            .map(|c| c.path.to_string_lossy().into_owned())
            .collect();
        {
            let st = lock(&self.state);
            for c in candidates {
                let key = c.path.to_string_lossy();
                if let Some(cached) = st.files.get(key.as_ref()) {
                    if cached.size == c.size && cached.mtime_ms == c.mtime_ms {
                        found.push(cached.clone());
                        continue;
                    }
                }
                to_parse.push(c.clone());
            }
        }
        let agy_summaries = if to_parse.iter().any(|c| c.agent == "antigravity-db") {
            self.load_agy_summaries()
        } else {
            HashMap::new()
        };
        let chats_meta = if to_parse.iter().any(|c| c.agent == "gugugaga-chat") {
            load_chats_meta(&self.state_dir)
        } else {
            Value::Null
        };
        let freshly_parsed: Vec<CachedSession> = if to_parse.len() <= 4 {
            to_parse
                .iter()
                .filter_map(|c| parse_candidate(c, &agy_summaries, &chats_meta))
                .collect()
        } else {
            let workers = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 4));
            let next = std::sync::atomic::AtomicUsize::new(0);
            std::thread::scope(|s| {
                let handles: Vec<_> = (0..workers)
                    .map(|_| {
                        s.spawn(|| {
                            let mut local = Vec::new();
                            loop {
                                let i = next.fetch_add(1, Ordering::Relaxed);
                                let Some(c) = to_parse.get(i) else { break };
                                if let Some(parsed) =
                                    parse_candidate(c, &agy_summaries, &chats_meta)
                                {
                                    local.push(parsed);
                                }
                            }
                            local
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .flat_map(|h| h.join().unwrap_or_default())
                    .collect()
            })
        };
        let changed = !freshly_parsed.is_empty();
        {
            let mut st = lock(&self.state);
            for item in &freshly_parsed {
                st.files.insert(item.file_path.clone(), item.clone());
            }
            if prune_missing {
                let before = st.files.len();
                st.files.retain(|p, cs| {
                    seen_paths.contains(p)
                        || matches!(cs.agent.as_str(), "codex-archived" | "antigravity-db")
                });
                if st.files.len() != before {
                    st.dirty = true;
                }
            }
            if changed {
                st.dirty = true;
            }
            st.last_scan_ms = Some(now_ms());
        }
        if changed {
            self.generation.fetch_add(1, Ordering::AcqRel);
        }
        found.extend(freshly_parsed);
        found
    }

    fn apply_external_titles(&self, sessions: &mut [CachedSession]) {
        let codex_map = self.load_codex_index_titles();
        let agy_map = self.load_agy_metadata_titles();
        for s in sessions.iter_mut() {
            if s.agent == "codex" {
                if let Some(t) = codex_map.get(&s.session_id) {
                    s.title = Some(t.clone());
                    s.title_kind = Some("named".into());
                }
            } else if s.agent == "antigravity" {
                if let Some(t) = agy_map.get(&s.session_id) {
                    s.title = Some(t.clone());
                    s.title_kind = Some("named".into());
                }
            }
        }
    }

    pub fn load_codex_index_titles(&self) -> HashMap<String, String> {
        let mut merged = HashMap::new();
        let mut paths = vec![self.home.join(".codex/session_index.jsonl")];
        if let Some(custom) = std::env::var_os("CODEX_HOME").filter(|s| !s.is_empty()) {
            let p = PathBuf::from(custom).join("session_index.jsonl");
            if !paths.contains(&p) {
                paths.push(p);
            }
        }
        for path in paths {
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            let (size, mt) = (meta.len(), mtime_ms(&meta));
            let key = path.to_string_lossy().into_owned();
            let cached = lock(&self.state)
                .codex_titles
                .get(&key)
                .filter(|(s, m, _)| *s == size && *m == mt)
                .map(|(_, _, map)| map.clone());
            let map = cached.unwrap_or_else(|| {
                let mut m = HashMap::new();
                if let Ok(f) = File::open(&path) {
                    let mut reader = BufReader::new(f);
                    let mut line = String::new();
                    while reader.read_line(&mut line).ok().unwrap_or(0) > 0 {
                        if let Ok(v) = serde_json::from_str::<Value>(&line) {
                            if let (Some(id), Some(name)) = (
                                v["id"].as_str(),
                                v["thread_name"]
                                    .as_str()
                                    .and_then(|s| normalize_line(s, 120)),
                            ) {
                                m.insert(id.to_owned(), name);
                            }
                        }
                        line.clear();
                    }
                }
                lock(&self.state)
                    .codex_titles
                    .insert(key, (size, mt, m.clone()));
                m
            });
            merged.extend(map);
        }
        merged
    }

    pub fn load_agy_metadata_titles(&self) -> HashMap<String, String> {
        let mut merged = HashMap::new();
        for dir in ["antigravity-cli", "antigravity"] {
            let path = self
                .home
                .join(".gemini")
                .join(dir)
                .join("cache/conversation_metadata.json");
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            let (size, mt) = (meta.len(), mtime_ms(&meta));
            let key = path.to_string_lossy().into_owned();
            let cached = lock(&self.state)
                .agy_titles
                .get(&key)
                .filter(|(s, m, _)| *s == size && *m == mt)
                .map(|(_, _, map)| map.clone());
            let map = cached.unwrap_or_else(|| {
                let mut m = HashMap::new();
                if let Ok(bytes) = fs::read(&path) {
                    if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
                        for (id, entry) in v.as_object().into_iter().flatten() {
                            if let Some(t) = entry["title"]
                                .as_str()
                                .or_else(|| entry["summary"].as_str())
                                .and_then(|s| normalize_line(s, 120))
                            {
                                m.insert(id.clone(), t);
                            }
                        }
                    }
                }
                lock(&self.state)
                    .agy_titles
                    .insert(key, (size, mt, m.clone()));
                m
            });
            merged.extend(map);
        }
        merged
    }

    fn read_opencode_dbs(&self) -> Vec<CachedSession> {
        let Ok(entries) = fs::read_dir(self.home.join(".local/share/opencode")) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("db") {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            let (size, mt) = (meta.len(), mtime_ms(&meta));
            let key = path.to_string_lossy().into_owned();
            if let Some((_, _, cached)) = lock(&self.state)
                .opencode_dbs
                .get(&key)
                .filter(|(s, m, _)| *s == size && *m == mt)
            {
                out.extend(cached.clone());
                continue;
            }
            let rows = query_opencode_sqlite(&path, size, mt);
            lock(&self.state)
                .opencode_dbs
                .insert(key, (size, mt, rows.clone()));
            out.extend(rows);
        }
        out
    }

    pub fn list_sessions(&self, args: &Value) -> Value {
        let unlimited = args["unlimited"] == true;
        let limit = if unlimited {
            usize::MAX
        } else {
            args["limit"]
                .as_u64()
                .map_or(DEFAULT_LIST_LIMIT, |n| (n as usize).clamp(1, 5000))
        };
        let include_agy_ide = args["includeAntigravityIdeSessions"] == true;
        let scope_paths: Vec<String> = args["scopePaths"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(norm_path)
            .filter(|s| !s.is_empty())
            .collect();
        let scope_only = args["scopeOnly"] == true && !scope_paths.is_empty();

        let mut candidates = self.discover_files(include_agy_ide);
        if scope_only {
            let claude_prefixes: Vec<String> = scope_paths
                .iter()
                .flat_map(|p| path_variants(p))
                .map(|p| encode_claude_project_path(&p))
                .collect();
            candidates.retain(|c| match c.agent {
                "claude" => c
                    .path
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|s| s.to_str())
                    .is_some_and(|b| {
                        claude_prefixes
                            .iter()
                            .any(|pre| b == pre || b.starts_with(&format!("{pre}-")))
                    }),
                "codex" => {
                    let cached_cwd = {
                        let st = lock(&self.state);
                        let key = c.path.to_string_lossy();
                        st.files
                            .get(key.as_ref())
                            .filter(|s| s.size == c.size && s.mtime_ms == c.mtime_ms)
                            .and_then(|s| s.cwd.clone())
                    };
                    cached_cwd
                        .or_else(|| probe_codex_cwd(&c.path))
                        .as_deref()
                        .is_some_and(|cwd| matches_scope(cwd, &scope_paths))
                }
                _ => true,
            });
        }

        let parse_cap = if unlimited || !scope_paths.is_empty() {
            candidates.len()
        } else {
            (limit.saturating_mul(2)).max(120).min(candidates.len())
        };
        let mut sessions = self.ensure_parsed(&candidates[..parse_cap], false);
        sessions.extend(self.read_opencode_dbs());
        self.apply_external_titles(&mut sessions);
        self.save_if_dirty();

        let owned = self.owned_provider_sessions();
        sessions.retain(|s| {
            !s.non_user_origin
                && !(s.gugugaga_chat_id.is_none()
                    && owned.contains(&(s.agent.clone(), s.session_id.clone())))
        });
        sessions.sort_by(|a, b| {
            let at = a.updated_at_ms.unwrap_or(a.mtime_ms);
            let bt = b.updated_at_ms.unwrap_or(b.mtime_ms);
            bt.cmp(&at)
                .then_with(|| b.mtime_ms.cmp(&a.mtime_ms))
                .then_with(|| a.file_path.cmp(&b.file_path))
        });

        let selected: Vec<&CachedSession> = if scope_only {
            sessions
                .iter()
                .filter(|s| {
                    s.cwd
                        .as_deref()
                        .is_some_and(|cwd| matches_scope(cwd, &scope_paths))
                })
                .take(limit)
                .collect()
        } else if !scope_paths.is_empty() {
            let mut picked = Vec::new();
            let mut seen = HashSet::new();
            for s in sessions.iter().take(limit) {
                if seen.insert(s.file_path.as_str()) {
                    picked.push(s);
                }
            }
            for s in sessions.iter().filter(|s| {
                s.cwd
                    .as_deref()
                    .is_some_and(|cwd| matches_scope(cwd, &scope_paths))
            }) {
                if seen.insert(s.file_path.as_str()) {
                    picked.push(s);
                }
            }
            picked
        } else {
            sessions.iter().take(limit).collect()
        };

        let fingerprint = fingerprint_sessions(&selected);
        if args["force"] != true
            && args["afterFingerprint"].as_str() == Some(fingerprint.as_str())
            && !unlimited
        {
            return json!({
                "scanId": new_id(),
                "fingerprint": fingerprint,
                "unchanged": true,
                "sessions": [],
                "issues": [],
                "scannedAt": format_iso_ms(now_ms()),
            });
        }

        json!({
            "scanId": new_id(),
            "fingerprint": fingerprint,
            "sessions": selected.into_iter().map(session_to_wire).collect::<Vec<_>>(),
            "issues": [],
            "scannedAt": format_iso_ms(now_ms()),
        })
    }

    pub fn find_transcript_path(&self, agent: &str, session_id: &str) -> Option<PathBuf> {
        if session_id.is_empty() {
            return None;
        }
        if let Some(p) = lock(&self.state)
            .files
            .values()
            .find(|s| s.agent == agent && s.session_id == session_id)
            .map(|s| PathBuf::from(&s.file_path))
            .filter(|p| p.is_file())
        {
            return Some(p);
        }
        self.discover_files(true)
            .into_iter()
            .find(|c| c.agent == agent && c.path.to_string_lossy().contains(session_id))
            .map(|c| c.path)
    }

    /// Provider `(agent, session_id)` pairs owned by non-empty GuguGaga chat journals so
    /// external CLI transcript fragments from cross-provider chats are deduplicated away.
    pub fn owned_provider_sessions(&self) -> HashSet<(String, String)> {
        let mut owned = HashSet::new();
        let meta = load_chats_meta(&self.state_dir);
        let chats_dir = self.state_dir.join("chats");
        let Some(all) = meta.as_object() else {
            return owned;
        };
        for (chat_id, about) in all {
            let journal_path = chats_dir.join(format!("{chat_id}.jsonl"));
            let has_content = fs::metadata(&journal_path)
                .map(|m| m.is_file() && m.len() > 0)
                .unwrap_or(false);
            if !has_content {
                continue;
            }
            if let (Some(agent), Some(sid)) = (
                about["agent"].as_str().filter(|s| !s.is_empty()),
                about["session"].as_str().filter(|s| !s.is_empty()),
            ) {
                owned.insert((agent.to_owned(), sid.to_owned()));
            }
            if let Some(sessions) = about["sessions"].as_object() {
                for (agent, sid_val) in sessions {
                    if let Some(sid) = sid_val.as_str().filter(|s| !s.is_empty()) {
                        owned.insert((agent.clone(), sid.to_owned()));
                    }
                }
            }
        }
        owned
    }

    pub fn read_or_parse_file(&self, agent: &str, path: &Path) -> Option<CachedSession> {
        let meta = fs::metadata(path).ok()?;
        let (size, mt) = (meta.len(), mtime_ms(&meta));
        let key = path.to_string_lossy().into_owned();
        if let Some(hit) = lock(&self.state)
            .files
            .get(&key)
            .filter(|s| s.size == size && s.mtime_ms == mt)
            .cloned()
        {
            return Some(hit);
        }
        let is_gugugaga = path.starts_with(self.state_dir.join("chats"));
        let agent_static = if is_gugugaga {
            "gugugaga-chat"
        } else {
            match agent {
                "claude" => "claude",
                "codex" => "codex",
                "antigravity" => "antigravity",
                "opencode" => "opencode",
                _ => return None,
            }
        };
        let chats_meta = if is_gugugaga {
            load_chats_meta(&self.state_dir)
        } else {
            Value::Null
        };
        let parsed = parse_candidate(
            &Candidate {
                agent: agent_static,
                path: path.to_owned(),
                size,
                mtime_ms: mt,
                codex_home: None,
            },
            &HashMap::new(),
            &chats_meta,
        )?;
        {
            let mut st = lock(&self.state);
            st.files.insert(key, parsed.clone());
            st.dirty = true;
        }
        Some(parsed)
    }

    pub fn find_cached_or_parse(
        &self,
        agent: &str,
        file_path: &str,
        session_id: &str,
    ) -> Option<CachedSession> {
        if let Some(hit) = lock(&self.state).files.get(file_path).cloned() {
            return Some(hit);
        }
        let p = Path::new(file_path);
        if p.is_file() {
            return self.read_or_parse_file(agent, p);
        }
        if !session_id.is_empty() {
            return self.read_or_parse_file(agent, &self.find_transcript_path(agent, session_id)?);
        }
        None
    }
}

fn parse_candidate(
    c: &Candidate,
    agy_summaries: &HashMap<String, AgySummary>,
    chats_meta: &Value,
) -> Option<CachedSession> {
    match c.agent {
        "gugugaga-chat" => parse_gugugaga_chat(chats_meta, &c.path, c.size, c.mtime_ms),
        "claude" => parse_claude(&c.path, c.size, c.mtime_ms),
        "codex" => parse_codex(&c.path, c.size, c.mtime_ms, c.codex_home.clone()),
        "codex-archived" => {
            let mut parsed = parse_codex(&c.path, c.size, c.mtime_ms, c.codex_home.clone())?;
            parsed.agent = "codex-archived".into();
            Some(parsed)
        }
        "antigravity" => parse_antigravity(&c.path, c.size, c.mtime_ms),
        "antigravity-db" => {
            let stem = c
                .path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            parse_antigravity_db(&c.path, c.size, c.mtime_ms, agy_summaries.get(stem))
        }
        "opencode" => parse_opencode_json(&c.path, c.size, c.mtime_ms),
        _ => None,
    }
}

fn load_chats_meta(state_dir: &Path) -> Value {
    fs::read(state_dir.join("chats.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null)
}

fn walk_gugugaga_chats(dir: &Path, out: &mut Vec<Candidate>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("jsonl") {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            if meta.is_file() && meta.len() > 0 {
                out.push(Candidate {
                    agent: "gugugaga-chat",
                    path,
                    size: meta.len(),
                    mtime_ms: mtime_ms(&meta),
                    codex_home: None,
                });
            }
        }
    }
}

fn parse_gugugaga_chat(
    chats_meta: &Value,
    path: &Path,
    size: u64,
    mtime_ms: i64,
) -> Option<CachedSession> {
    let chat_id = path.file_stem()?.to_str()?.to_owned();
    if chat_id.is_empty() {
        return None;
    }
    let file = File::open(path).ok()?;
    let mut rows: HashMap<String, (u64, Value)> = HashMap::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = v["itemId"].as_str() else {
            continue;
        };
        let seq = v["sequence"].as_u64().unwrap_or(0);
        rows.insert(id.to_owned(), (seq, v));
    }
    if rows.is_empty() {
        return None;
    }
    let mut ordered: Vec<(u64, Value)> = rows.into_values().collect();
    ordered.sort_by_key(|(seq, _)| *seq);

    let mut message_count = 0u64;
    let mut human_user_count = 0u64;
    let mut system_origin_count = 0u64;
    let mut first_user_prompt: Option<String> = None;
    let mut last_user_prompt: Option<String> = None;
    let mut previews: Vec<PreviewMessage> = Vec::new();
    let mut preview_truncated = false;
    let mut models_seen: Vec<String> = Vec::new();
    let mut created_at_ms: Option<i64> = None;
    let mut updated_at_ms: Option<i64> = None;

    for (_, row) in ordered {
        let obs = row["observedAt"].as_i64();
        if let Some(ts) = obs {
            created_at_ms = Some(created_at_ms.map_or(ts, |c| c.min(ts)));
            updated_at_ms = Some(updated_at_ms.map_or(ts, |u| u.max(ts)));
        }
        let body = &row["body"];
        match body["kind"].as_str() {
            Some("turn") => {
                if let Some(m) = body["model"].as_str().filter(|s| !s.is_empty()) {
                    if !models_seen.iter().any(|existing| existing == m) {
                        models_seen.push(m.to_owned());
                    }
                }
            }
            Some("message") => {
                let role = match body["role"].as_str() {
                    Some("user") => "user",
                    Some("assistant") => "assistant",
                    _ => continue,
                };
                if role == "user" {
                    if body["origin"].is_string() {
                        system_origin_count += 1;
                    } else {
                        human_user_count += 1;
                    }
                }
                let raw_text = body["blocks"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|b| b["type"] == "text")
                    .filter_map(|b| b["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                let cleaned = strip_context_wrapper(&raw_text).trim();
                if cleaned.is_empty() {
                    continue;
                }
                message_count += 1;
                if role == "user" && !body["origin"].is_string() {
                    if first_user_prompt.is_none() {
                        first_user_prompt = normalize_line(cleaned, PROMPT_MAX_CHARS);
                    }
                    last_user_prompt = normalize_line(cleaned, PROMPT_MAX_CHARS);
                }
                if let Some(short) = normalize_line(cleaned, PREVIEW_MAX_CHARS) {
                    if previews.len() >= PREVIEW_LIMIT {
                        previews.remove(0);
                        preview_truncated = true;
                    }
                    previews.push(PreviewMessage {
                        role: role.to_owned(),
                        text: short,
                        timestamp: obs.map(format_iso_ms),
                    });
                }
            }
            _ => {}
        }
    }

    if message_count == 0 {
        return None;
    }

    let about = &chats_meta[&chat_id];
    let agent = about["agent"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("codex")
        .to_owned();
    let session_id = about["session"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(&chat_id)
        .to_owned();
    let title = about["name"]
        .as_str()
        .and_then(|s| normalize_line(strip_context_wrapper(s), TITLE_MAX_CHARS))
        .or_else(|| {
            first_user_prompt
                .as_deref()
                .and_then(|s| normalize_line(s, TITLE_MAX_CHARS))
        });
    let title_kind = about["named"]
        .as_bool()
        .filter(|b| *b)
        .map(|_| "named".to_owned())
        .or_else(|| title.as_ref().map(|_| "prompt".to_owned()));
    let cwd = about["contextFolder"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            about["contextWorkspace"]
                .as_str()
                .and_then(workspace_path)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            about["workspace"]
                .as_str()
                .filter(|s| *s != "__global__")
                .and_then(workspace_path)
                .filter(|s| !s.is_empty())
        })
        .map(ToOwned::to_owned);
    let model = if !models_seen.is_empty() {
        let start = models_seen.len().saturating_sub(3);
        Some(models_seen[start..].join(" · "))
    } else {
        about["model"]
            .as_str()
            .or_else(|| about["options"]["model"].as_str())
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    };
    let created = about["created"].as_i64().or(created_at_ms);
    let updated = about["updated"].as_i64().or(updated_at_ms);
    let non_user_origin = human_user_count == 0 && system_origin_count > 0;

    Some(CachedSession {
        agent,
        session_id,
        file_path: path.to_string_lossy().into_owned(),
        size,
        mtime_ms,
        codex_home: None,
        title,
        title_kind,
        cwd,
        branch: None,
        model,
        created_at_ms: created,
        updated_at_ms: updated,
        message_count,
        total_tokens: 0,
        preview_messages: previews,
        preview_truncated,
        first_user_prompt,
        last_user_prompt,
        queued_message_count: 0,
        subagent_transcript_count: 0,
        non_user_origin,
        daily: Vec::new(),
        rate_limits: None,
        gugugaga_chat_id: Some(chat_id),
    })
}

pub fn mtime_ms(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as i64)
}

fn walk_claude(root: &Path, out: &mut Vec<Candidate>) {
    for bucket in fs::read_dir(root).into_iter().flatten().flatten() {
        let bpath = bucket.path();
        if !bpath.is_dir() {
            continue;
        }
        for entry in fs::read_dir(&bpath).into_iter().flatten().flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_file() && path.extension().and_then(|s| s.to_str()) == Some("jsonl") {
                out.push(Candidate {
                    agent: "claude",
                    path,
                    size: meta.len(),
                    mtime_ms: mtime_ms(&meta),
                    codex_home: None,
                });
            } else if meta.is_dir() {
                let subs = path.join("subagents");
                for sub in fs::read_dir(subs).into_iter().flatten().flatten() {
                    let spath = sub.path();
                    let sname = sub.file_name();
                    let sname = sname.to_string_lossy();
                    if !sname.starts_with("agent-") || !sname.ends_with(".jsonl") {
                        continue;
                    }
                    if let Ok(smeta) = sub.metadata() {
                        if smeta.is_file() {
                            out.push(Candidate {
                                agent: "claude",
                                path: spath,
                                size: smeta.len(),
                                mtime_ms: mtime_ms(&smeta),
                                codex_home: None,
                            });
                        }
                    }
                }
            }
        }
    }
}

fn walk_codex(dir: &Path, codex_home: Option<&str>, out: &mut Vec<Candidate>) {
    walk_codex_as(dir, codex_home, "codex", out);
}

fn walk_codex_as(
    dir: &Path,
    codex_home: Option<&str>,
    agent: &'static str,
    out: &mut Vec<Candidate>,
) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            walk_codex_as(&path, codex_home, agent, out);
        } else if meta.is_file() && path.extension().and_then(|s| s.to_str()) == Some("jsonl") {
            out.push(Candidate {
                agent,
                path,
                size: meta.len(),
                mtime_ms: mtime_ms(&meta),
                codex_home: codex_home.map(ToOwned::to_owned),
            });
        }
    }
}

fn walk_antigravity(brain: &Path, out: &mut Vec<Candidate>) {
    for conv in fs::read_dir(brain).into_iter().flatten().flatten() {
        let logs = conv.path().join(".system_generated/logs");
        let full = logs.join("transcript_full.jsonl");
        let compact = logs.join("transcript.jsonl");
        let chosen = if full.is_file() {
            full
        } else if compact.is_file() {
            compact
        } else {
            continue;
        };
        if let Ok(meta) = fs::metadata(&chosen) {
            if meta.is_file() {
                out.push(Candidate {
                    agent: "antigravity",
                    path: chosen,
                    size: meta.len(),
                    mtime_ms: mtime_ms(&meta),
                    codex_home: None,
                });
            }
        }
    }
}

fn walk_opencode_json(root: &Path, out: &mut Vec<Candidate>) {
    for proj in fs::read_dir(root).into_iter().flatten().flatten() {
        for entry in fs::read_dir(proj.path()).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() {
                    out.push(Candidate {
                        agent: "opencode",
                        path,
                        size: meta.len(),
                        mtime_ms: mtime_ms(&meta),
                        codex_home: None,
                    });
                }
            }
        }
    }
}

fn fingerprint_sessions(sessions: &[&CachedSession]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for s in sessions {
        for b in s
            .file_path
            .bytes()
            .chain(s.title.as_deref().unwrap_or_default().bytes())
        {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        for b in s
            .mtime_ms
            .to_le_bytes()
            .into_iter()
            .chain(s.message_count.to_le_bytes())
        {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    format!("{h:016x}:{}", sessions.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::history::actions::delete_session;
    use std::io::Write;

    #[test]
    fn caches_matches_tmp_symlink_aliases_and_deletes_safely() {
        let root = std::env::temp_dir().join(format!("ts-hist-idx-{}", crate::backend::new_id()));
        let home = root.join("home");
        let state = root.join("state");
        let bucket = home.join(".claude/projects/-tmp-proj");
        fs::create_dir_all(&bucket).unwrap();
        let file = bucket.join("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa.jsonl");
        let mut f = File::create(&file).unwrap();
        writeln!(
            f,
            "{}",
            json!({"type":"user","cwd":"/tmp/proj","timestamp":"2026-06-01T10:00:00Z","sessionId":"aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa","message":{"role":"user","content":"Hello"}})
        )
        .unwrap();
        drop(f);

        let idx = Index::open(&state, &home);
        #[cfg(not(windows))]
        let scope = "/private/tmp/proj";
        #[cfg(windows)]
        let scope = "/tmp/proj";
        // Scope path using `/private/tmp/proj` must match transcript with `/tmp/proj` on macOS.
        let listed = idx.list_sessions(&json!({ "scopePaths": [scope], "scopeOnly": true }));
        let arr = listed["sessions"].as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["title"], "Hello");
        #[cfg(not(windows))]
        assert!(arr[0]["cwdAliases"]
            .as_array()
            .unwrap()
            .contains(&json!("/private/tmp/proj")));
        idx.flush();

        let idx2 = Index::open(&state, &home);
        let fp = listed["fingerprint"].as_str().unwrap();
        let unchanged = idx2.list_sessions(
            &json!({ "scopePaths": [scope], "scopeOnly": true, "afterFingerprint": fp }),
        );
        assert_eq!(unchanged["unchanged"], true);

        assert_eq!(
            delete_session(
                &idx2,
                &json!({ "agent": "claude", "filePath": "/etc/passwd" })
            )["outcome"],
            "rejected"
        );
        assert_eq!(
            delete_session(
                &idx2,
                &json!({ "agent": "claude", "filePath": file.to_string_lossy() })
            )["outcome"],
            "deleted"
        );
        assert!(!file.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn indexes_cross_provider_gugugaga_chat_and_deduplicates_fragments() {
        let root = std::env::temp_dir().join(format!("ts-hist-own-{}", crate::backend::new_id()));
        let home = root.join("home");
        let state = root.join("state");
        let chats_dir = state.join("chats");
        let codex_dir = home.join(".codex/sessions/2026/06/01");
        fs::create_dir_all(&chats_dir).unwrap();
        fs::create_dir_all(&codex_dir).unwrap();

        let chat_id = "chat-multi-1";
        fs::write(
            state.join("chats.json"),
            serde_json::to_vec(&json!({
                chat_id: {
                    "agent": "antigravity",
                    "session": "agy-1",
                    "sessions": { "codex": "codex-1", "antigravity": "agy-1" },
                    "workspace": "__global__",
                    "contextFolder": "/tmp/demo-repo",
                    "created": 1_750_000_000_000i64,
                    "updated": 1_750_000_005_000i64,
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let mut journal = File::create(chats_dir.join(format!("{chat_id}.jsonl"))).unwrap();
        let rows = [
            json!({
                "itemId": "t1", "sequence": 1, "observedAt": 1_750_000_000_000i64,
                "body": { "kind": "turn", "model": "gpt-5.4" }
            }),
            json!({
                "itemId": "m1", "sequence": 2, "observedAt": 1_750_000_001_000i64,
                "body": {
                    "kind": "message",
                    "role": "user",
                    "blocks": [{
                        "type": "text",
                        "text": "<conversation_context>\ncontext header\n</conversation_context>\n\nBuild the multi-provider bridge"
                    }]
                }
            }),
            json!({
                "itemId": "t2", "sequence": 3, "observedAt": 1_750_000_002_000i64,
                "body": { "kind": "turn", "model": "gemini-2.5-pro" }
            }),
            json!({
                "itemId": "m2", "sequence": 4, "observedAt": 1_750_000_003_000i64,
                "body": {
                    "kind": "message",
                    "role": "assistant",
                    "blocks": [{ "type": "text", "text": "Bridge implemented cleanly." }]
                }
            }),
        ];
        for row in rows {
            writeln!(journal, "{row}").unwrap();
        }
        drop(journal);

        // External Codex fragment owned by the same chat must be deduplicated away.
        let mut codex_frag = File::create(codex_dir.join("rollout-codex-1.jsonl")).unwrap();
        writeln!(
            codex_frag,
            "{}",
            json!({
                "type": "session_meta",
                "timestamp": "2026-06-01T10:00:00Z",
                "payload": { "id": "codex-1", "cwd": "/tmp/demo-repo" }
            })
        )
        .unwrap();
        writeln!(
            codex_frag,
            "{}",
            json!({
                "type": "response_item",
                "timestamp": "2026-06-01T10:00:01Z",
                "payload": { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "fragment" }] }
            })
        )
        .unwrap();
        drop(codex_frag);

        let idx = Index::open(&state, &home);
        let owned = idx.owned_provider_sessions();
        assert!(owned.contains(&("codex".into(), "codex-1".into())));
        assert!(owned.contains(&("antigravity".into(), "agy-1".into())));

        let listed = idx.list_sessions(&json!({ "limit": 20 }));
        let arr = listed["sessions"].as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["gugugagaChatId"], chat_id);
        assert_eq!(arr[0]["title"], "Build the multi-provider bridge");
        assert_eq!(arr[0]["model"], "gpt-5.4 · gemini-2.5-pro");
        assert_eq!(arr[0]["cwd"], "/tmp/demo-repo");
        assert_eq!(arr[0]["totalTokens"], 0);
        assert!(!arr[0]["title"]
            .as_str()
            .unwrap()
            .contains("conversation_context"));

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    #[ignore]
    fn bench_real_home_readonly() {
        let home = crate::platform::home_dir();
        if !home.is_dir() {
            return;
        }
        let state =
            std::env::temp_dir().join(format!("ts-hist-bench-{}", crate::backend::new_id()));
        fs::create_dir_all(&state).unwrap();

        let t0 = std::time::Instant::now();
        let idx = Index::open(&state, &home);
        let listed = idx.list_sessions(&json!({ "limit": 80 }));
        let t_list = t0.elapsed();

        let t1 = std::time::Instant::now();
        let all = idx.refresh_all(Some(&["claude", "codex"]), false);
        let t_cold = t1.elapsed();
        idx.flush();

        let t2 = std::time::Instant::now();
        let idx2 = Index::open(&state, &home);
        let warm = idx2.refresh_all(Some(&["claude", "codex"]), false);
        let t_warm = t2.elapsed();

        let claude_n = all
            .iter()
            .filter(|s| s.agent == "claude" && !s.non_user_origin)
            .count();
        let codex_n = all
            .iter()
            .filter(|s| s.agent == "codex" && !s.non_user_origin)
            .count();
        let cache_kb = fs::metadata(state.join("history-index.json"))
            .map(|m| m.len() / 1024)
            .unwrap_or(0);
        println!(
            "list80={}ms (returned={}) | cold_all={}ms (claude={}, codex={}, total={}) | warm_reopen={}ms (total={}, cache={}KB)",
            t_list.as_millis(),
            listed["sessions"].as_array().map_or(0, Vec::len),
            t_cold.as_millis(),
            claude_n,
            codex_n,
            all.len(),
            t_warm.as_millis(),
            warm.len(),
            cache_kb,
        );
        fs::remove_dir_all(&state).unwrap();
    }
}
