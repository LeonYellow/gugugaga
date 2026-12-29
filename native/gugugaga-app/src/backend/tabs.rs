//! The open tabs of each workspace as other clients see them: a phone, another computer, and the
//! parts of the interface that follow chats.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use super::layout::{Place, Workspace};
use super::{new_id, runtime::Stream, terminals, Answer, Backend};
use crate::host::lock;

/// Changes come in bursts; followers hear of a workspace once per burst.
const BURST: Duration = Duration::from_millis(30);

pub struct Tabs {
    epoch: String,
    /// What the window shows in each workspace: the active group, tabs and panes.
    views: Mutex<HashMap<String, Value>>,
    changed: Mutex<Changed>,
}

#[derive(Default)]
struct Changed {
    workspaces: HashSet<String>,
    versions: HashMap<String, u64>,
    waiting: bool,
}

impl Default for Tabs {
    fn default() -> Self {
        Self {
            epoch: format!("host:{}", new_id()),
            views: Mutex::default(),
            changed: Mutex::default(),
        }
    }
}

fn is_chat(stream: &Stream) -> bool {
    stream.params["scope"] == "agent-sessions"
}

impl Tabs {
    /// Takes what the window says it shows.
    pub fn shown(&self, backend: &Backend, views: &Value) {
        let mut touched = Vec::new();
        {
            let mut known = lock(&self.views);
            for (workspace, view) in views.as_object().into_iter().flatten() {
                if known.get(workspace) != Some(view) {
                    known.insert(workspace.clone(), view.clone());
                    touched.push(workspace.clone());
                }
            }
        }
        for workspace in touched {
            self.touch(backend, &workspace);
        }
    }

    /// Something about a workspace's tabs is new.
    pub fn touch(&self, backend: &Backend, workspace: &str) {
        let mut changed = lock(&self.changed);
        *changed.versions.entry(workspace.to_owned()).or_insert(0) += 1;
        changed.workspaces.insert(workspace.to_owned());
        if std::mem::replace(&mut changed.waiting, true) {
            return;
        }
        let own = backend.clone();
        std::thread::spawn(move || {
            std::thread::sleep(BURST);
            let workspaces = {
                let mut changed = lock(&own.tabs.changed);
                changed.waiting = false;
                std::mem::take(&mut changed.workspaces)
            };
            for workspace in workspaces {
                own.tabs.tell(&own, &workspace);
            }
        });
    }

    fn tell(&self, backend: &Backend, workspace: &str) {
        for chats in [false, true] {
            let mut piece = self.snapshot(backend, workspace, chats);
            piece["type"] = json!("updated");
            let wanted = |stream: &Stream| match stream.method.as_str() {
                "session.tabs.subscribeAll" => is_chat(stream) == chats,
                "session.tabs.subscribe" => !chats && target(&stream.params) == workspace,
                _ => false,
            };
            backend.runtime.publish_to(backend, wanted, &piece);
        }
    }

    pub fn snapshot(&self, backend: &Backend, workspace: &str, chats: bool) -> Value {
        let view = lock(&self.views)
            .get(workspace)
            .cloned()
            .unwrap_or_default();
        let version = lock(&self.changed)
            .versions
            .get(workspace)
            .copied()
            .unwrap_or(1);
        let layout = backend.layout.read();
        let Some(layout) = layout.get(workspace) else {
            return self.nothing(backend, workspace);
        };
        let seen = Seen {
            backend,
            workspace,
            layout,
            view: &view,
            chats,
        };
        let mut tabs = Vec::new();
        let mut associations = Vec::new();
        for tab in layout.groups.iter().flat_map(|group| &group.tabs) {
            seen.tab(tab, &mut tabs, &mut associations);
        }
        let group = view["activeGroupId"].as_str();
        let active = tabs.iter().find(|tab| {
            tab["isActive"] == true && group.is_none_or(|group| seen.group_of(tab) == Some(group))
        });
        let (active, kind) = active.map_or((Value::Null, Value::Null), |tab| {
            (tab["id"].clone(), tab["type"].clone())
        });
        let listed = |id: &String| {
            tabs.iter()
                .any(|tab| tab["parentTabId"] == *id || tab["id"] == *id || tab["tab"] == *id)
        };
        let groups = layout.groups.iter().filter_map(|group| {
            let order: Vec<Value> = group
                .tabs
                .iter()
                .filter(|id| listed(id))
                .map(|id| json!(public_id(id)))
                .collect();
            if chats && order.is_empty() {
                return None;
            }
            let shown = view["activeTabByGroup"][&group.id]
                .as_str()
                .filter(|id| listed(&(*id).to_owned()));
            let recent = view["recentTabsByGroup"][&group.id]
                .as_array()
                .into_iter()
                .flatten();
            let recent = recent.filter_map(|it| {
                it.as_str()
                    .filter(|id| listed(&(*id).to_owned()))
                    .map(public_id)
            });
            Some(json!({
                "id": group.id, "activeTabId": shown.map(public_id), "tabOrder": order,
                "recentTabIds": recent.collect::<Vec<_>>(),
            }))
        });
        let groups: Vec<Value> = groups.collect();
        for tab in &mut tabs {
            if let Some(tab) = tab.as_object_mut() {
                tab.shift_remove("tab");
            }
        }
        json!({
            "worktree": workspace,
            "publicationEpoch": self.epoch,
            "snapshotVersion": version,
            "activeGroupId": if tabs.is_empty() { Value::Null } else { view["activeGroupId"].clone() },
            "activeTabId": active,
            "activeTabType": kind,
            "tabs": tabs,
            "tabGroups": groups,
            "agentSenderAssociations": self.senders(backend, associations, version),
            "clientHostedPagesUnreconciled": true,
        })
    }

    fn senders(&self, backend: &Backend, associations: Vec<Value>, version: u64) -> Value {
        json!({
            "principals": [],
            "peerFingerprint": backend.runtime.id(),
            "associations": associations,
            "attachments": [],
            "revision": { "epoch": backend.runtime.id(), "revision": version },
        })
    }

    fn nothing(&self, backend: &Backend, workspace: &str) -> Value {
        json!({
            "worktree": workspace,
            "publicationEpoch": "empty:0",
            "snapshotVersion": 0,
            "activeGroupId": null,
            "activeTabId": null,
            "activeTabType": null,
            "tabs": [],
            "agentSenderAssociations": self.senders(backend, Vec::new(), 1),
            "clientHostedPagesUnreconciled": true,
        })
    }

    fn all(&self, backend: &Backend, chats: bool) -> Value {
        let workspaces: Vec<String> = backend.layout.read().keys().cloned().collect();
        workspaces
            .iter()
            .map(|it| self.snapshot(backend, it, chats))
            .collect()
    }
}

struct Seen<'a> {
    backend: &'a Backend,
    workspace: &'a str,
    layout: &'a Workspace,
    view: &'a Value,
    chats: bool,
}

impl Seen<'_> {
    fn group_of(&self, tab: &Value) -> Option<&str> {
        let id = tab["tab"].as_str()?;
        self.layout
            .group_of(id)
            .map(|at| self.layout.groups[at].id.as_str())
    }

    fn tab(&self, id: &str, tabs: &mut Vec<Value>, associations: &mut Vec<Value>) {
        let Some(tab) = self.layout.tab(id) else {
            return;
        };
        let group = self
            .layout
            .group_of(id)
            .map(|at| &self.layout.groups[at].id);
        let is_active = group.is_some_and(|group| self.view["activeTabByGroup"][group] == id);
        let named = |own: &str| tab.label().unwrap_or(own).to_owned();
        let mut shown = match tab.kind.as_str() {
            "terminal" => {
                let focused = self.view["focusedLeafByTab"][id].as_str();
                let leaves = tab.leaves();
                for leaf in &leaves {
                    let place = Place {
                        workspace: self.workspace.into(),
                        tab: id.into(),
                        leaf: leaf.clone(),
                    };
                    associations.push(json!({
                        "identity": terminals::handle(&place), "paneKey": place.key(), "worktreeId": self.workspace,
                    }));
                    if self.chats {
                        continue;
                    }
                    let known = self.layout.leaves.get(leaf);
                    let title =
                        known.and_then(|it| it.title.clone().or_else(|| it.live_title.clone()));
                    let is_front = focused.map_or(leaves.first() == Some(leaf), |it| it == leaf);
                    tabs.push(json!({
                        "type": "terminal",
                        "id": format!("{id}::{leaf}"),
                        "tab": id,
                        "parentTabId": id,
                        "leafId": leaf,
                        "title": title.unwrap_or_else(|| named("Terminal")),
                        "customTitle": tab.label(),
                        "ptyId": known.and_then(|it| it.pty.clone()),
                        "incarnationId": known.and_then(|it| it.incarnation.clone()),
                        "isActive": is_active && is_front,
                        "status": if known.is_some_and(|it| it.pty.is_some()) { "ready" } else { "pending-handle" },
                        "terminal": terminals::handle(&place),
                    }));
                }
                return;
            }
            "agent-session" => {
                associations.push(json!({
                    "identity": format!("gugugaga_session_id:{}", tab.entity),
                    "paneKey": format!("{id}:{}", tab.entity), "worktreeId": self.workspace, "sessionId": tab.entity,
                }));
                let chat = self.backend.chats.about(&tab.entity);
                let agent = chat["agent"].as_str().unwrap_or("claude").to_owned();
                json!({
                    "type": "agent-session", "id": public_id(id), "title": chat["name"].as_str().map_or_else(|| named("Chat"), Into::into),
                    "sessionId": tab.entity, "agent": agent,
                })
            }
            _ if self.chats => return,
            "editor" => {
                let file = self
                    .layout
                    .files
                    .iter()
                    .find(|it| it["id"] == tab.entity.as_str());
                let path = file
                    .and_then(|it| it["filePath"].as_str())
                    .unwrap_or(&tab.entity);
                let name = path.rsplit('/').next().unwrap_or(path);
                json!({
                    "type": "file", "id": id, "title": named(name), "filePath": path,
                    "relativePath": file.map(|it| it["relativePath"].clone()), "isDirty": false,
                    "language": file.map(|it| it["language"].clone()),
                })
            }
            "browser" => json!({
                "type": "browser", "id": id, "title": named("Browser"), "browserWorkspaceId": tab.entity,
                "browserPageId": null, "url": "about:blank", "loading": false, "canGoBack": false, "canGoForward": false,
            }),
            _ => return,
        };
        shown["tab"] = json!(id);
        shown["isActive"] = json!(is_active);
        tabs.push(shown);
    }
}

/// The name a tab has outside this window.
fn public_id(id: &str) -> String {
    match id.strip_prefix("structured-agent-session-") {
        Some(session) => format!("agent-session:{session}"),
        None => id.to_owned(),
    }
}

/// Reverses `public_id`, splitting out a terminal pane's leaf when addressed as `tab::leaf`.
fn internal_id(id: &str) -> (String, Option<String>) {
    if let Some(session) = id.strip_prefix("agent-session:") {
        return (format!("structured-agent-session-{session}"), None);
    }
    if let Some((tab, leaf)) = id.split_once("::") {
        return (tab.to_owned(), Some(leaf.to_owned()));
    }
    (id.to_owned(), None)
}

fn resolve_tab_in_layout(
    layout: &Workspace,
    raw_id: &str,
    explicit_leaf: Option<&str>,
) -> Option<(String, String, Option<String>, Option<String>)> {
    let (candidate_id, split_leaf) = internal_id(raw_id);
    let wanted_session = raw_id.strip_prefix("agent-session:");
    let tab = layout.tab(&candidate_id).or_else(|| {
        let session = wanted_session?;
        layout
            .tabs
            .iter()
            .find(|it| it.kind == "agent-session" && it.entity == session)
    })?;
    let group = layout
        .group_of(&tab.id)
        .map(|at| layout.groups[at].id.clone());
    let leaf = explicit_leaf.map(str::to_owned).or(split_leaf).or_else(|| {
        (tab.kind == "terminal")
            .then(|| tab.leaves().into_iter().next())
            .flatten()
    });
    Some((tab.id.clone(), tab.kind.clone(), group, leaf))
}

fn activate(backend: &Backend, params: &Value) -> Value {
    let workspace = target(params);
    let raw_tab = params["tabId"].as_str().unwrap_or_default();
    let explicit_leaf = params["leafId"].as_str().filter(|it| !it.is_empty());
    let navigation = params["navigation"].as_str();
    let notify_clients = params["notifyClients"] != json!(false);
    let targets_host = !matches!(navigation, Some("caller" | "clients"))
        && (navigation.is_some() || notify_clients);

    let resolved = backend
        .layout
        .read()
        .get(workspace)
        .and_then(|layout| resolve_tab_in_layout(layout, raw_tab, explicit_leaf));

    if let Some((ref tab_id, ref kind, ref group, ref leaf)) = resolved {
        if targets_host {
            {
                let mut views = lock(&backend.tabs.views);
                let view = views
                    .entry(workspace.to_owned())
                    .or_insert_with(|| json!({}));
                if let Some(group) = group {
                    view["activeGroupId"] = json!(group);
                    view["activeTabByGroup"][group] = json!(tab_id);
                }
                if let Some(leaf) = leaf {
                    view["focusedLeafByTab"][tab_id] = json!(leaf);
                }
            }
            if kind == "terminal" {
                if let Some(leaf) = leaf {
                    backend.emit_all(
                        "ui:focusTerminal",
                        &json!([{ "tabId": tab_id, "worktreeId": workspace, "leafId": leaf }]),
                    );
                }
            } else {
                backend.emit_all(
                    "ui:focusEditorTab",
                    &json!([{ "tabId": public_id(tab_id), "worktreeId": workspace }]),
                );
            }
        }
        if notify_clients && navigation != Some("caller") {
            backend.tabs.touch(backend, workspace);
        }
    }

    let mut snap = backend.tabs.snapshot(backend, workspace, false);
    if !targets_host {
        let wanted_public = resolved
            .as_ref()
            .map(|(tab_id, kind, _, leaf)| {
                if kind == "terminal" {
                    leaf.as_ref()
                        .map_or_else(|| tab_id.clone(), |leaf| format!("{tab_id}::{leaf}"))
                } else {
                    public_id(tab_id)
                }
            })
            .unwrap_or_else(|| raw_tab.to_owned());
        let mut matched_type = None;
        if let Some(tabs) = snap["tabs"].as_array_mut() {
            let exists = tabs.iter().any(|it| it["id"] == wanted_public.as_str());
            if exists {
                for tab in tabs.iter_mut() {
                    let active = tab["id"] == wanted_public.as_str();
                    tab["isActive"] = json!(active);
                    if active {
                        matched_type = Some(tab["type"].clone());
                    }
                }
            }
        }
        if let Some(kind) = matched_type {
            snap["activeTabId"] = json!(wanted_public);
            snap["activeTabType"] = kind;
        }
    }
    snap
}

fn close(backend: &Backend, params: &Value) -> Value {
    let workspace = target(params);
    let raw_tab = params["tabId"].as_str().unwrap_or_default();
    let explicit_leaf = params["leafId"].as_str().filter(|it| !it.is_empty());
    let (_, split_leaf) = internal_id(raw_tab);
    let leaf_to_close = explicit_leaf.map(str::to_owned).or(split_leaf);

    let found = backend.layout.read().get(workspace).and_then(|layout| {
        let (tab_id, kind, _, _) =
            resolve_tab_in_layout(layout, raw_tab, leaf_to_close.as_deref())?;
        let tab = layout.tab(&tab_id)?;
        Some((tab_id, kind, tab.entity.clone(), tab.leaves().len()))
    });

    if let Some((tab_id, kind, entity, leaf_count)) = found {
        if kind == "agent-session" {
            let _ = super::chat::answer(
                backend,
                "agentSession.close",
                &json!({ "sessionId": entity }),
            );
        }
        let command = if kind == "terminal" && leaf_count > 1 && leaf_to_close.is_some() {
            json!({
                "type": "closePane",
                "workspace": workspace,
                "tabId": tab_id,
                "leafId": leaf_to_close,
                "userPaneClose": params["reason"] == "user",
            })
        } else {
            backend.emit_all(
                "ui:closeSessionTab",
                &json!([{ "tabId": tab_id, "worktreeId": workspace }]),
            );
            json!({
                "type": "closeTabs",
                "workspace": workspace,
                "tabIds": [tab_id],
            })
        };
        let (_, effects) = backend.layout.apply(backend, &command);
        backend.terminals.carry_out(backend, effects);
        backend.tabs.touch(backend, workspace);
    } else if let Some(session) = raw_tab.strip_prefix("agent-session:") {
        let _ = super::chat::answer(
            backend,
            "agentSession.close",
            &json!({ "sessionId": session }),
        );
    }
    json!({ "closed": true, "retirementConfirmed": true })
}

fn target(params: &Value) -> &str {
    params["worktree"]
        .as_str()
        .unwrap_or_default()
        .trim_start_matches("id:")
}

pub fn subscribe(backend: &Backend, stream: &Stream) -> Option<Result<(), String>> {
    let tabs = &backend.tabs;
    let piece = match stream.method.as_str() {
        "session.tabs.subscribeAll" => {
            json!({ "type": "snapshots", "snapshots": tabs.all(backend, is_chat(stream)) })
        }
        "session.tabs.subscribe" => {
            let mut piece = tabs.snapshot(backend, target(&stream.params), false);
            piece["type"] = json!("snapshot");
            piece
        }
        _ => return None,
    };
    backend.runtime.begin(backend, stream, &piece);
    Some(Ok(()))
}

pub fn focus_chat_tab(backend: &Backend, workspace: &str, tab_id: &str) {
    let group = backend
        .layout
        .read()
        .get(workspace)
        .and_then(|layout| resolve_tab_in_layout(layout, tab_id, None))
        .and_then(|(_, _, group, _)| group);
    {
        let mut views = lock(&backend.tabs.views);
        let view = views
            .entry(workspace.to_owned())
            .or_insert_with(|| json!({}));
        if let Some(group) = &group {
            view["activeGroupId"] = json!(group);
            view["activeTabByGroup"][group] = json!(tab_id);
        }
    }
    backend.emit_all(
        "ui:focusEditorTab",
        &json!([{
            "tabId": public_id(tab_id),
            "worktreeId": workspace,
            "userInitiated": true,
        }]),
    );
    backend.tabs.touch(backend, workspace);
}

pub fn call(backend: &Backend, method: &str, params: &Value) -> Option<Answer> {
    Some(Ok(match method {
        "session.tabs.list" => backend.tabs.snapshot(backend, target(params), false),
        "session.tabs.listAll" => json!({ "snapshots": backend.tabs.all(backend, false) }),
        "session.tabs.activate" => activate(backend, params),
        "session.tabs.close" | "session.tabs.closeLifecycle" => close(backend, params),
        "session.tabs.terminalShellChoices" => json!({ "shells": [] }),
        _ => return None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_public_and_internal_tab_ids() {
        assert_eq!(
            public_id("structured-agent-session-abc"),
            "agent-session:abc"
        );
        assert_eq!(public_id("tab-1"), "tab-1");
        assert_eq!(
            internal_id("agent-session:abc"),
            ("structured-agent-session-abc".into(), None)
        );
        assert_eq!(
            internal_id("tab-1::leaf-2"),
            ("tab-1".into(), Some("leaf-2".into()))
        );
        assert_eq!(internal_id("editor-9"), ("editor-9".into(), None));
    }
}
