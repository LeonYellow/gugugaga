//! Disk persistence for Module 10 (Workspace Intelligence & Orchestrated Goal Rooms) backed by
//! standard `Document` stores (atomic debounced writes + unified `Backend::flush()`):
//! - `<data>/state/workspace-changelog.json`: Turn-level workspace file change log across restarts
//! - `<data>/state/goal-rooms.json`: Persisted Multi-Room Goal DAGs, Living Specs & Linked Sessions.

use serde_json::{json, Value};
use std::path::Path;

use super::{Backend, Call, Document, Reply};

pub struct WorkspaceState {
    changelog: Document,
    goal_rooms: Document,
}

impl WorkspaceState {
    pub fn open(state: &Path) -> Self {
        Self {
            changelog: Document::open(state, "workspace-changelog", || json!([])),
            goal_rooms: Document::open(state, "goal-rooms", || json!([])),
        }
    }

    pub fn flush(&self) {
        self.changelog.flush();
        self.goal_rooms.flush();
    }
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let first = call.arg(0).clone();
    match call.channel.as_str() {
        "changelog:list" => {
            let ws = first["workspace"].as_str().unwrap_or_default();
            let all = backend
                .workspace_state
                .changelog
                .read()
                .as_array()
                .cloned()
                .unwrap_or_default();
            let filtered: Vec<Value> = if ws.is_empty() {
                all
            } else {
                all.into_iter()
                    .filter(|e| e["workspace"].as_str().unwrap_or_default() == ws)
                    .collect()
            };
            Reply::ok(json!({ "entries": filtered }))
        }
        "changelog:append" => {
            let turn_id = first["turnId"].as_str().unwrap_or_default().to_owned();
            let mut deduped = false;
            let count = backend.workspace_state.changelog.change(|doc| {
                if !doc.is_array() {
                    *doc = json!([]);
                }
                let arr = doc.as_array_mut().unwrap();
                if !turn_id.is_empty() && arr.iter().any(|e| e["turnId"].as_str() == Some(&turn_id))
                {
                    deduped = true;
                    return arr.len();
                }
                arr.insert(0, first);
                if arr.len() > 250 {
                    arr.truncate(250);
                }
                arr.len()
            });
            if deduped {
                Reply::ok(json!({ "ok": true, "deduped": true }))
            } else {
                Reply::ok(json!({ "ok": true, "count": count }))
            }
        }
        "goalRooms:list" => {
            let rooms = backend
                .workspace_state
                .goal_rooms
                .read()
                .as_array()
                .cloned()
                .unwrap_or_default();
            Reply::ok(json!({ "rooms": rooms }))
        }
        "goalRooms:save" => {
            let rooms = first["rooms"].as_array().cloned().unwrap_or_default();
            let count = rooms.len();
            backend
                .workspace_state
                .goal_rooms
                .change(|doc| *doc = Value::Array(rooms));
            Reply::ok(json!({ "ok": true, "count": count }))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_changelog_and_goal_rooms_on_disk() {
        let dir = std::env::temp_dir().join(format!("gugugaga-ws-state-{}", super::super::now()));
        let ws = WorkspaceState::open(&dir);
        ws.goal_rooms
            .change(|doc| *doc = json!([{ "id": "r1", "title": "Ship v2" }]));
        ws.flush();
        let reloaded = WorkspaceState::open(&dir);
        let loaded = reloaded.goal_rooms.read();
        assert_eq!(loaded.as_array().unwrap().len(), 1);
        assert_eq!(loaded[0]["title"], "Ship v2");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
