//! The open tabs of each workspace as tracked by the local backend.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;

use super::layout::Workspace;
use super::Backend;
use crate::host::lock;

#[derive(Default)]
pub struct Tabs {
    /// What the window shows in each workspace: the active group, tabs and panes.
    views: Mutex<HashMap<String, Value>>,
    versions: Mutex<HashMap<String, u64>>,
}

impl Tabs {
    /// Takes what the window says it shows.
    pub fn shown(&self, _backend: &Backend, views: &Value) {
        let mut known = lock(&self.views);
        let mut versions = lock(&self.versions);
        for (workspace, view) in views.as_object().into_iter().flatten() {
            if known.get(workspace) != Some(view) {
                known.insert(workspace.clone(), view.clone());
                *versions.entry(workspace.clone()).or_insert(0) += 1;
            }
        }
    }

    /// Bumps a workspace's tab snapshot revision.
    pub fn touch(&self, _backend: &Backend, workspace: &str) {
        *lock(&self.versions)
            .entry(workspace.to_owned())
            .or_insert(0) += 1;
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
