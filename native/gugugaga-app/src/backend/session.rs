//! What each workspace showed last: the open files, the active tab, the scroll positions. The
//! interface keeps these fields up to date itself; tabs and panes live in the layout instead.

use serde_json::{json, Value};
use std::path::Path;

use super::{Backend, Call, Document, Reply};

pub struct Session(Document);

impl Session {
    pub fn open(state: &Path) -> Self {
        Self(Document::open(state, "session", || {
            json!({
                "activeRepoId": null,
                "activeWorktreeId": null,
                "activeTabId": null,
                "tabsByWorktree": {},
                "terminalLayoutsByTabId": {},
                "openFilesByWorktree": {},
                "markdownFrontmatterVisible": {},
                "browserTabsByWorktree": {},
                "browserPagesByWorkspace": {},
                "activeBrowserTabIdByWorktree": {},
                "activeFileIdByWorktree": {},
                "activeTabTypeByWorktree": {},
                "browserUrlHistory": [],
                "defaultTerminalTabsAppliedByWorktreeId": {},
                "chatDrafts": {},
            })
        }))
    }

    pub fn read(&self) -> Value {
        self.0.read().clone()
    }

    pub fn flush(&self) {
        self.0.flush();
    }

    /// Sets whole fields, and single entries of fields that are maps. True if anything changed.
    pub fn patch(&self, fields: &Value, entries: &Value) -> bool {
        self.0.change(|session| {
            let before = session.clone();
            for (name, value) in fields.as_object().into_iter().flatten() {
                session[name] = value.clone();
            }
            for (name, change) in entries.as_object().into_iter().flatten() {
                if !session[name].is_object() {
                    session[name] = json!({});
                }
                for (key, value) in change["set"].as_object().into_iter().flatten() {
                    session[name][key] = value.clone();
                }
                if let Some(map) = session[name].as_object_mut() {
                    for key in change["remove"].as_array().into_iter().flatten() {
                        map.remove(key.as_str().unwrap_or_default());
                    }
                }
            }
            before != *session
        })
    }
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let applied =
        |changed: bool| json!({ "status": if changed { "applied" } else { "unchanged" } });
    // The second argument names another machine's session; only this one's is kept here.
    let remote = call.arg(1).as_str().is_some_and(|host| host != "local");
    Reply::ok(match call.channel.as_str() {
        "session:get" => backend.session.read(),
        "session:patch-entries" | "session:patch" | "session:set" if remote => {
            json!({ "status": "skipped" })
        }
        "session:patch-entries" => {
            let patch = call.arg(0);
            applied(backend.session.patch(&patch["fields"], &patch["entries"]))
        }
        "session:patch" | "session:set" => {
            applied(backend.session.patch(call.arg(0), &Value::Null))
        }
        "session:flush" => {
            backend.flush();
            return Reply::done();
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patches_fields_and_entries() {
        let folder = std::env::temp_dir().join(format!("gugugaga-test-{}", super::super::new_id()));
        let session = Session::open(&folder);
        let entries = json!({ "a": { "set": { "x": 1, "y": 2 }, "remove": [] } });
        assert!(session.patch(&json!({ "activeTabId": "t" }), &entries));
        assert!(!session.patch(&json!({ "activeTabId": "t" }), &Value::Null));
        assert!(session.patch(
            &Value::Null,
            &json!({ "a": { "set": {}, "remove": ["x"] } })
        ));
        assert_eq!(session.read()["a"], json!({ "y": 2 }));
        assert_eq!(session.read()["activeTabId"], "t");
        session.flush();
        std::fs::remove_dir_all(folder).unwrap();
    }
}
