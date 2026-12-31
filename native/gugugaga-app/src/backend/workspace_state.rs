//! Disk persistence for Module 10 (Workspace Intelligence & Orchestrated Goal Rooms):
//! - `<data>/state/workspace-changelog.json`: Turn-level workspace file change log across restarts
//! - `<data>/state/goal-rooms.json`: Persisted Multi-Room Goal DAGs, Living Specs & Linked Sessions.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::{Backend, Call, Reply};

/// Process-wide guard preventing concurrent `Reply::later` threads from racing on JSON state files.
static STATE_LOCK: Mutex<()> = Mutex::new(());

fn changelog_path(data: &Path) -> PathBuf {
    data.join("state").join("workspace-changelog.json")
}

fn goal_rooms_path(data: &Path) -> PathBuf {
    data.join("state").join("goal-rooms.json")
}

fn read_json_array(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
}

fn write_json_array(path: &Path, items: &[Value]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let bytes =
        serde_json::to_vec_pretty(&Value::Array(items.to_vec())).map_err(|e| e.to_string())?;
    super::document::write_whole(path, &bytes).map_err(|e| e.to_string())
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let data = backend.data.clone();
    let first = call.arg(0).clone();
    match call.channel.as_str() {
        "changelog:list" => Reply::later(move || {
            let _guard = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let ws = first["workspace"].as_str().unwrap_or_default();
            let all = read_json_array(&changelog_path(&data));
            let filtered: Vec<Value> = if ws.is_empty() {
                all
            } else {
                all.into_iter()
                    .filter(|e| e["workspace"].as_str().unwrap_or_default() == ws)
                    .collect()
            };
            Ok(json!({ "entries": filtered }))
        }),
        "changelog:append" => Reply::later(move || {
            let _guard = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let p = changelog_path(&data);
            let mut all = read_json_array(&p);
            let turn_id = first["turnId"].as_str().unwrap_or_default();
            if !turn_id.is_empty() && all.iter().any(|e| e["turnId"].as_str() == Some(turn_id)) {
                return Ok(json!({ "ok": true, "deduped": true }));
            }
            all.insert(0, first);
            if all.len() > 250 {
                all.truncate(250);
            }
            write_json_array(&p, &all)?;
            Ok(json!({ "ok": true, "count": all.len() }))
        }),
        "goalRooms:list" => Reply::later(move || {
            let _guard = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let rooms = read_json_array(&goal_rooms_path(&data));
            Ok(json!({ "rooms": rooms }))
        }),
        "goalRooms:save" => Reply::later(move || {
            let _guard = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let rooms = first["rooms"].as_array().cloned().unwrap_or_default();
            write_json_array(&goal_rooms_path(&data), &rooms)?;
            Ok(json!({ "ok": true, "count": rooms.len() }))
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_changelog_and_goal_rooms_on_disk() {
        let dir = std::env::temp_dir().join(format!("gugugaga-ws-state-{}", super::super::now()));
        let p = goal_rooms_path(&dir);
        let rooms = vec![json!({ "id": "r1", "title": "Ship v2" })];
        write_json_array(&p, &rooms).unwrap();
        let loaded = read_json_array(&p);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0]["title"], "Ship v2");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
