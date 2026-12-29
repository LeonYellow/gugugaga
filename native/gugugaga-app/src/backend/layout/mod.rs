//! Which tabs and panes every workspace has. The interface asks for changes; what it then shows is
//! what this module publishes.

mod commands;
mod model;
mod tree;

use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::{new_id, Backend, Document};
use crate::host::lock;
pub use commands::Effects;
pub use model::{Leaf, Workspace, Workspaces};

pub struct Layout {
    saved: Document,
    all: Mutex<Workspaces>,
    /// Told after every change, for whoever waits for a pane's terminal.
    changed: Condvar,
    epoch: String,
    sequence: AtomicU64,
}

/// Where a pane is: its workspace, tab and leaf.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub workspace: String,
    pub tab: String,
    pub leaf: String,
}

impl Place {
    pub fn key(&self) -> String {
        format!("{}:{}", self.tab, self.leaf)
    }
}

impl Layout {
    pub fn open(state: &Path) -> Self {
        let saved = Document::open(state, "layout", || json!({}));
        let all = saved
            .read()
            .as_object()
            .into_iter()
            .flatten()
            .map(|(key, workspace)| (key.clone(), Workspace::load(workspace)))
            .collect();
        Self {
            saved,
            all: Mutex::new(all),
            changed: Condvar::new(),
            epoch: new_id(),
            sequence: AtomicU64::new(0),
        }
    }

    pub fn flush(&self) {
        self.saved.flush();
    }

    pub fn read(&self) -> MutexGuard<'_, Workspaces> {
        lock(&self.all)
    }

    /// Hands over the whole layout while nothing can change it, so a new stream misses nothing.
    pub fn begin_stream(&self, stream: impl FnOnce(Value)) {
        let all = self.read();
        stream(json!({
            "type": "snapshot",
            "subscriptionId": "layout",
            "workspaces": all.iter()
                .map(|(key, it)| json!({ "key": key, "layout": it.publish(key) }))
                .collect::<Value>(),
            "seq": self.sequence.load(Ordering::Acquire),
            "epoch": self.epoch,
        }));
    }

    /// Changes the layout, saves it and tells every page. Pages get changes in the order made,
    /// because they are sent while the layout is held.
    fn change<T>(
        &self,
        backend: &Backend,
        workspace: &str,
        change: impl FnOnce(&mut Workspaces) -> T,
    ) -> T {
        let mut all = lock(&self.all);
        let before = all.get(workspace).map(|it| it.publish(workspace));
        let result = change(&mut all);
        let after = all.get(workspace);
        let published = after.map(|it| it.publish(workspace));
        if published != before {
            let sequence = self.sequence.fetch_add(1, Ordering::AcqRel) + 1;
            let change = match &published {
                Some(layout) => json!({ "key": workspace, "change": "layout", "layout": layout }),
                None => json!({ "key": workspace, "change": "removed" }),
            };
            backend.runtime.publish(
                backend,
                "layout.subscribe",
                &json!({
                    "type": "records",
                    "epoch": self.epoch,
                    "seq": sequence,
                    "workspaces": [change],
                }),
            );
            backend.tabs.touch(backend, workspace);
        }
        let saved = after.map(|it| it.save(workspace));
        self.saved.change(|document| match saved {
            Some(saved) => document[workspace] = saved,
            None => {
                if let Some(fields) = document.as_object_mut() {
                    fields.remove(workspace);
                }
            }
        });
        self.changed.notify_all();
        result
    }

    /// Applies a command of the interface. The effects are left to the caller.
    pub fn apply(&self, backend: &Backend, command: &Value) -> (Value, Effects) {
        let workspace = command["workspace"].as_str().unwrap_or_default();
        let outcome = self.change(backend, workspace, |all| commands::apply(all, command));
        let sequence = self.sequence.load(Ordering::Acquire);
        match outcome {
            Ok((result, effects)) => (
                json!({ "ok": true, "result": result, "frameSeq": sequence }),
                effects,
            ),
            Err(code) => (
                json!({ "ok": false, "code": code, "frameSeq": sequence }),
                Effects::default(),
            ),
        }
    }

    /// Changes what is known of one pane's terminal. Nothing happens to a pane that is gone.
    pub fn change_leaf(&self, backend: &Backend, place: &Place, change: impl FnOnce(&mut Leaf)) {
        self.change(backend, &place.workspace, |all| {
            let Some(workspace) = all.get_mut(&place.workspace) else {
                return;
            };
            if commands::locate(workspace, &place.key()).is_some() {
                change(workspace.leaves.entry(place.leaf.clone()).or_default());
            }
        });
    }

    pub fn leaf(&self, place: &Place) -> Option<Leaf> {
        let all = self.read();
        let workspace = all.get(&place.workspace)?;
        commands::locate(workspace, &place.key())?;
        Some(
            workspace
                .leaves
                .get(&place.leaf)
                .cloned()
                .unwrap_or_default(),
        )
    }

    /// Where the pane is that a program knows as `<tab>:<leaf>`.
    pub fn pane(&self, key: &str) -> Option<Place> {
        let (tab, leaf) = key.rsplit_once(':')?;
        let all = self.read();
        let (workspace, _) = all.iter().find(|(_, it)| {
            it.tab(tab)
                .is_some_and(|tab| tab.leaves().iter().any(|it| it == leaf))
        })?;
        Some(Place {
            workspace: workspace.clone(),
            tab: tab.into(),
            leaf: leaf.into(),
        })
    }

    /// What kind of tab has this id, if there is one.
    pub fn tab(&self, workspace: &str, id: &str) -> Option<String> {
        self.read()
            .get(workspace)?
            .tab(id)
            .map(|tab| tab.kind.clone())
    }

    /// Updates the recorded agent of an agent-session tab after an in-place cross-provider switch.
    pub fn set_chat_agent(&self, backend: &Backend, workspace: &str, tab_id: &str, agent: &str) {
        self.change(backend, workspace, |all| {
            let Some(ws) = all.get_mut(workspace) else {
                return;
            };
            if let Some(tab) = ws.tabs.iter_mut().find(|it| it.id == tab_id) {
                tab.fields.insert("agentSessionAgent".into(), json!(agent));
            }
        });
    }

    /// What a terminal tab was made with: its folder, its shell, its agent.
    pub fn creation(&self, place: &Place) -> Map<String, Value> {
        let all = self.read();
        let tab = all.get(&place.workspace).and_then(|it| it.tab(&place.tab));
        tab.and_then(|tab| tab.panes.as_ref())
            .map(|panes| panes.creation.clone())
            .unwrap_or_default()
    }

    /// The pane a terminal is shown in.
    pub fn find(&self, terminal: &str) -> Option<Place> {
        self.read().iter().find_map(|(key, workspace)| {
            let (leaf, _) = workspace
                .leaves
                .iter()
                .find(|(_, leaf)| leaf.pty.as_deref() == Some(terminal))?;
            let tab = workspace
                .tabs
                .iter()
                .find(|tab| tab.leaves().contains(leaf))?;
            Some(Place {
                workspace: key.clone(),
                tab: tab.id.clone(),
                leaf: leaf.clone(),
            })
        })
    }

    /// Every pane that has a terminal.
    pub fn bound(&self) -> Vec<(Place, String)> {
        let all = self.read();
        all.iter()
            .flat_map(|(key, workspace)| {
                workspace.tabs.iter().flat_map(move |tab| {
                    tab.leaves().into_iter().filter_map(move |leaf| {
                        let pty = workspace.leaves.get(&leaf)?.pty.clone()?;
                        let place = Place {
                            workspace: key.clone(),
                            tab: tab.id.clone(),
                            leaf,
                        };
                        Some((place, pty))
                    })
                })
            })
            .collect()
    }

    /// Waits until `ready` finds what it needs in a pane, for at most `limit`.
    pub fn wait_for<T>(
        &self,
        place: &Place,
        limit: Duration,
        ready: impl Fn(Option<&Leaf>) -> Option<T>,
    ) -> Option<T> {
        let until = std::time::Instant::now() + limit;
        let mut all = lock(&self.all);
        loop {
            let leaf = all.get(&place.workspace).and_then(|workspace| {
                commands::locate(workspace, &place.key())?;
                workspace.leaves.get(&place.leaf)
            });
            if let Some(found) = ready(leaf) {
                return Some(found);
            }
            let left = until.checked_duration_since(std::time::Instant::now())?;
            all = self
                .changed
                .wait_timeout(all, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Forgets a workspace that no longer exists. Returns the terminals it had.
    pub fn remove(&self, backend: &Backend, workspace: &str) -> Vec<String> {
        self.change(backend, workspace, |all| {
            let gone = all.remove(workspace);
            gone.into_iter()
                .flat_map(|it| it.leaves.into_values())
                .filter_map(|leaf| leaf.pty)
                .collect()
        })
    }
}
