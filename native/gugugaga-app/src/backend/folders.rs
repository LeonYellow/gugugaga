//! Workspaces that are a folder of their own and belong to no project. The
//! interface knows each as `folder:<id>`, and never sees the path in its name.

use serde_json::{json, Value};
use std::path::Path;

#[cfg(test)]
use super::new_id;
use super::projects::workspace_path;
use super::{now, Document};

pub struct Folders(Document);

/// How a folder is named where any workspace may stand.
#[cfg(test)]
pub fn key(id: &str) -> String {
    format!("folder:{id}")
}

impl Folders {
    pub fn open(state: &Path) -> Self {
        Self(Document::open(state, "folders", || json!([])))
    }

    pub fn flush(&self) {
        self.0.flush();
    }

    #[cfg(test)]
    pub fn add(&self, name: &str, folder: &Path, group: &str) -> String {
        let id = new_id();
        let entry = json!({
            "id": id, "projectGroupId": group, "name": name, "folderPath": folder, "connectionId": null,
            "linkedTask": null, "comment": "", "isArchived": false, "isUnread": false, "isPinned": false,
            "sortOrder": now(), "lastActivityAt": now(), "createdAt": now(), "updatedAt": now(),
        });
        self.0.change(|all| {
            if let Some(all) = all.as_array_mut() {
                all.push(entry);
            }
        });
        id
    }

    pub fn change(&self, id: &str, updates: &Value) -> Value {
        self.0.change(|all| {
            let entry = all
                .as_array_mut()
                .and_then(|all| all.iter_mut().find(|it| it["id"] == id));
            let Some(entry) = entry else {
                return Value::Null;
            };
            for (name, value) in updates.as_object().into_iter().flatten() {
                entry[name] = value.clone();
            }
            entry["updatedAt"] = json!(now());
            entry.clone()
        })
    }

    #[cfg(test)]
    pub fn remove(&self, id: &str) {
        self.0.change(|all| {
            if let Some(all) = all.as_array_mut() {
                all.retain(|it| it["id"] != id);
            }
        });
    }

    pub fn all(&self) -> Vec<Value> {
        self.0.read().as_array().cloned().unwrap_or_default()
    }

    pub fn has(&self, id: &str) -> bool {
        self.all().iter().any(|it| it["id"] == id)
    }

    fn get(&self, id: &str) -> Value {
        let all = self.0.read();
        let found = all
            .as_array()
            .and_then(|all| all.iter().find(|it| it["id"] == id));
        found.cloned().unwrap_or_default()
    }

    /// The folder of a workspace of either kind.
    pub fn path(&self, workspace: &str) -> Option<String> {
        match workspace.strip_prefix("folder:") {
            Some(id) => self.get(id)["folderPath"].as_str().map(Into::into),
            None => workspace_path(workspace).map(Into::into),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_folder_of_every_workspace() {
        let state = std::env::temp_dir().join(format!("gugugaga-test-{}", new_id()));
        let folders = Folders::open(&state);
        let id = folders.add("A", Path::new("/home/a"), "bots");
        assert_eq!(folders.path(&key(&id)).as_deref(), Some("/home/a"));
        assert_eq!(folders.path("repo::/src/x").as_deref(), Some("/src/x"));
        assert_eq!(folders.change(&id, &json!({ "name": "B" }))["name"], "B");
        folders.remove(&id);
        assert_eq!(folders.path(&key(&id)), None);
        folders.flush();
        std::fs::remove_dir_all(state).unwrap();
    }
}
