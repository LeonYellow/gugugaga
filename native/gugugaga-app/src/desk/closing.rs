//! Closes tabs and panes, after asking when something still works in them or a tab is pinned, and
//! brings back what was closed last.

use serde_json::json;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use super::agents::{self, Work};
use super::home::split;
use super::model::Tab;
use super::parts::*;
use super::Desk;

/// How long the terminals may take to say what runs in them.
const PATIENCE: Duration = Duration::from_secs(2);
/// How many closed tabs can be brought back.
const KEPT: usize = 30;

/// What the user wants to close: tabs, or a single pane of one.
#[derive(Clone)]
struct Goner {
    workspace: String,
    tabs: Vec<String>,
    pane: Option<String>,
}

/// The folders shells are in, by their panes.
type Folders = HashMap<String, String>;

#[derive(Debug, PartialEq)]
enum What {
    Terminal {
        folder: Option<String>,
        title: Option<String>,
    },
    File(String),
    Chat {
        id: String,
        agent: String,
    },
}

/// A tab that was closed, and where it was.
pub struct Closed {
    workspace: String,
    group: String,
    at: usize,
    what: What,
}

/// What it takes to open a tab again.
fn remember(tab: &Tab, folders: &Folders) -> Option<What> {
    match tab.kind.as_str() {
        "terminal" => Some(What::Terminal {
            folder: tab
                .first_pane()
                .and_then(|leaf| folders.get(&format!("{}:{leaf}", tab.id)))
                .cloned(),
            title: tab.renamed.clone(),
        }),
        "editor" => Some(What::File(tab.entity.clone())),
        "agent-session" => Some(What::Chat {
            id: tab.entity.clone(),
            agent: tab.agent.clone().unwrap_or_default(),
        }),
        _ => None,
    }
}

impl Desk {
    pub fn close_tab(&mut self, tab: &str) {
        self.close_tabs(&[tab.to_owned()]);
    }

    pub(super) fn close_tabs(&mut self, tabs: &[String]) {
        if let Some(workspace) = self.workspace.clone() {
            self.close_tabs_of(&workspace, tabs);
        }
    }

    pub(super) fn close_tabs_of(&mut self, workspace: &str, tabs: &[String]) {
        self.look_before_closing(Goner {
            workspace: workspace.to_owned(),
            tabs: tabs.to_vec(),
            pane: None,
        });
    }

    /// Closes a pane, and with the last one its tab.
    pub fn close_pane(&mut self, tab: &str, leaf: &str) {
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        let known = self.rooms.get(&workspace).and_then(|it| it.tabs.get(tab));
        let is_last = known.is_none_or(|it| it.panes.len() < 2);
        self.look_before_closing(Goner {
            workspace,
            tabs: vec![tab.to_owned()],
            pane: (!is_last).then(|| leaf.to_owned()),
        });
    }

    pub fn close_current(&mut self) {
        match self.current_pane() {
            Some((tab, Some(leaf))) => self.close_pane(&tab, &leaf),
            Some((tab, None)) => self.close_tab(&tab),
            None => {}
        }
    }

    pub(super) fn close_current_tab(&mut self) {
        if let Some((tab, _)) = self.current_pane() {
            self.close_tab(&tab);
        }
    }

    fn tabs_to_close(&self, goner: &Goner) -> Vec<&Tab> {
        let room = self.rooms.get(&goner.workspace);
        let tabs = goner.tabs.iter();
        tabs.filter_map(|it| room?.tabs.get(it)).collect()
    }

    /// Closes unpinned editor-like tabs across all groups of the workspace; terminals, chats and
    /// browsers stay open.
    pub(super) fn close_all_tabs(&mut self) {
        let workspace = self.workspace.clone().unwrap_or_default();
        let Some(room) = self.rooms.get(&workspace) else {
            return;
        };
        let is_editor_kind = |kind: &str| {
            matches!(
                kind,
                "editor" | "diff" | super::clashes::KIND | super::graph::KIND
            )
        };
        let tabs: Vec<String> = room
            .groups
            .iter()
            .flat_map(|(_, ids)| ids.iter())
            .filter(|id| {
                room.tabs
                    .get(*id)
                    .is_some_and(|it| !it.pinned && is_editor_kind(&it.kind))
            })
            .cloned()
            .collect();
        self.close_tabs(&tabs);
    }

    pub(super) fn close_editor_tabs_in_group(&mut self, group: &str) {
        let workspace = self.workspace.clone().unwrap_or_default();
        let Some(room) = self.rooms.get(&workspace) else {
            return;
        };
        let is_editor_kind = |kind: &str| {
            matches!(
                kind,
                "editor" | "diff" | super::clashes::KIND | super::graph::KIND
            )
        };
        let tabs: Vec<String> = room
            .tabs_of(group)
            .iter()
            .filter(|id| {
                room.tabs
                    .get(*id)
                    .is_some_and(|it| !it.pinned && is_editor_kind(&it.kind))
            })
            .cloned()
            .collect();
        self.close_tabs(&tabs);
    }

    pub(super) fn close_group_tabs(&mut self, group: &str) {
        let workspace = self.workspace.clone().unwrap_or_default();
        let Some(room) = self.rooms.get(&workspace) else {
            return;
        };
        let tabs: Vec<String> = room
            .tabs_of(group)
            .iter()
            .filter(|id| room.tabs.get(*id).is_some_and(|it| !it.pinned))
            .cloned()
            .collect();
        self.close_tabs(&tabs);
    }

    /// Asks what becomes of files that were changed and not saved, before `then` goes on.
    pub(super) fn ask_to_save(
        &mut self,
        paths: Vec<String>,
        given_up: Option<fn(&mut Self)>,
        then: impl Fn(&mut Self) + Clone + Send + 'static,
    ) {
        let names: Vec<&str> = paths.iter().map(|it| split(it).1).collect();
        let title = match (names.as_slice(), self.chinese) {
            ([name], true) => format!("保存对“{name}”的修改？"),
            ([name], false) => format!("Save the changes to “{name}”?"),
            (all, true) => format!("保存这 {} 个文件的修改？", all.len()),
            (all, false) => format!("Save the changes to these {} files?", all.len()),
        };
        let lost = self.say("不保存就会丢掉。", "They are lost otherwise.");
        let detail = if names.len() > 1 {
            format!("{}\n{lost}", names.join("\n"))
        } else {
            lost.to_owned()
        };
        let (own, go_on) = (paths.clone(), then.clone());
        let mut dialog = Dialog::new(&title, self.say("保存", "Save"), move |desk, _| {
            // What to do when the user gives up no longer applies.
            desk.dialog = None;
            desk.uncover();
            let go_on = go_on.clone();
            desk.save_documents(own.clone(), move |desk, saved| {
                if saved {
                    go_on(desk);
                } else if let Some(stop) = given_up {
                    stop(desk);
                }
            });
        });
        dialog.detail = detail;
        dialog.given_up = given_up;
        dialog.other = Some((
            self.say("不保存", "Do Not Save").into(),
            Rc::new(move |desk: &mut Self| {
                desk.dialog = None;
                desk.uncover();
                desk.drop_changes(&paths);
                then(desk);
            }),
        ));
        self.open_dialog(dialog);
    }

    /// The window is about to close, which nobody wants to lose anything by.
    pub(super) fn leave(&mut self) {
        let confirm = |desk: &mut Self| desk.client.tell("window:confirm-close", json!(null));
        let unsaved = self.documents.iter().filter(|it| it.unsaved);
        let unsaved: Vec<String> = unsaved.map(|it| it.path.clone()).collect();
        if unsaved.is_empty() {
            return confirm(self);
        }
        self.client.tell("gugugaga:focus", json!(null));
        let stay: fn(&mut Self) = |desk| desk.client.tell("window:close-cancelled", json!(null));
        self.ask_to_save(unsaved, Some(stay), confirm);
    }

    /// Finds out what still runs in there, which the terminals have to be asked.
    fn look_before_closing(&mut self, goner: Goner) {
        let tabs = self.tabs_to_close(&goner).into_iter();
        let mut unsaved: Vec<String> = tabs
            .filter(|it| self.is_unsaved(it))
            .filter_map(|it| self.file_of(it))
            .collect();
        // What another tab still has is not lost.
        let others = self.rooms.values().flat_map(|it| it.tabs.values());
        let others = others.filter(|it| !goner.tabs.contains(&it.id));
        let kept: Vec<String> = others.filter_map(|it| self.file_of(it)).collect();
        unsaved.retain(|it| !kept.contains(it));
        unsaved.sort_unstable();
        unsaved.dedup();
        if !unsaved.is_empty() {
            return self.ask_to_save(unsaved, None, move |desk| {
                desk.look_before_closing(goner.clone());
            });
        }
        let mut shells = Vec::new();
        for tab in self.tabs_to_close(&goner) {
            for (leaf, pane) in &tab.panes {
                let goes = goner.pane.as_ref().is_none_or(|it| it == leaf);
                if let Some(terminal) = pane.terminal.clone().filter(|_| goes) {
                    shells.push((format!("{}:{leaf}", tab.id), terminal));
                }
            }
        }
        if shells.is_empty() {
            return self.close_or_ask(goner, &[], Folders::new());
        }
        let (panes, terminals): (Vec<_>, Vec<_>) = shells.into_iter().unzip();
        let decided = Arc::new(AtomicBool::new(false));
        let (late, own, all) = (Arc::clone(&decided), goner.clone(), panes.clone());
        self.later(PATIENCE, move |desk| {
            // What cannot be told is asked about.
            if !late.swap(true, Ordering::Relaxed) {
                desk.close_or_ask(own, &all, Folders::new());
            }
        });
        self.aside(
            move |backend| {
                let (mut busy, mut folders) = (Vec::new(), Folders::new());
                let found = backend.terminals.activity(backend, &terminals);
                for (pane, (runs, folder)) in panes.into_iter().zip(found) {
                    if let Some(folder) = folder {
                        folders.insert(pane.clone(), folder);
                    }
                    if runs {
                        busy.push(pane);
                    }
                }
                (busy, folders)
            },
            move |desk, (busy, folders)| {
                if !decided.swap(true, Ordering::Relaxed) {
                    desk.close_or_ask(goner, &busy, folders);
                }
            },
        );
    }

    fn close_or_ask(&mut self, goner: Goner, busy: &[String], folders: Folders) {
        let works = |tab: &&Tab| {
            tab.pane_keys().iter().any(|pane| {
                let agent = self.agents.get(pane).map(|it| it.work);
                busy.contains(pane)
                    || tab.kind == "agent-session" && agent.is_some_and(|it| it != Work::Done)
            })
        };
        let tabs = self.tabs_to_close(&goner);
        let working: Vec<&Tab> = tabs.iter().copied().filter(works).collect();
        let is_pinned = goner.pane.is_none() && tabs.len() == 1 && tabs[0].pinned;
        let asks_when_busy = self.settings["skipCloseTerminalWithRunningProcessConfirm"] != true;
        let (title, detail, action, setting) = if asks_when_busy && !working.is_empty() {
            let names: Vec<String> = working.iter().map(|it| self.tab_title(it)).collect();
            (
                self.stop_question(&goner, &working, busy),
                names.join(if self.chinese { "、" } else { ", " }),
                self.say("停止并关闭", "Stop and Close"),
                json!({ "skipCloseTerminalWithRunningProcessConfirm": true }),
            )
        } else if is_pinned && self.settings["confirmClosePinnedTab"] != false {
            (
                self.say("关闭固定的标签？", "Close pinned tab?").to_owned(),
                self.tab_title(tabs[0]),
                self.say("关闭", "Close"),
                json!({ "confirmClosePinnedTab": false }),
            )
        } else {
            return self.close_now(&goner, &folders);
        };
        let folders = Rc::new(folders);
        let (own, known) = (goner.clone(), Rc::clone(&folders));
        let mut dialog = Dialog::new(&title, action, move |desk, _| {
            desk.close_dialog();
            desk.close_now(&own, &known);
        });
        dialog.detail = detail;
        dialog.destructive = true;
        let always = self.say("关闭，以后不再问", "Close and Do Not Ask Again");
        dialog.other = Some((
            always.into(),
            Rc::new(move |desk| {
                desk.close_dialog();
                desk.change_settings(setting.clone());
                desk.close_now(&goner, &folders);
            }),
        ));
        self.open_dialog(dialog);
    }

    /// Names the one agent there is, if it is only one.
    fn stop_question(&self, goner: &Goner, working: &[&Tab], busy: &[String]) -> String {
        if working.len() > 1 {
            let said = self.say("停止这些标签里的工作？", "Stop the work in these tabs?");
            return said.into();
        }
        let is_chat = working[0].kind == "agent-session";
        let panes = working[0].pane_keys();
        let panes = panes.iter().filter(|it| is_chat || busy.contains(it));
        let mut names: Vec<String> = panes
            .filter_map(|it| self.agents.get(it))
            .map(|it| agents::name(&it.kind))
            .collect();
        names.dedup();
        let space = self.space(&goner.workspace).map(|it| it.name.clone());
        match (names.as_slice(), is_chat) {
            ([agent], true) if self.chinese => format!("停止这个聊天里的 {agent}？"),
            ([agent], true) => format!("Stop {agent} in this chat?"),
            ([agent], false) if self.chinese => {
                format!("停止“{}”里的 {agent}？", space.unwrap_or_default())
            }
            ([agent], false) => format!("Stop {agent} in “{}”?", space.unwrap_or_default()),
            ([], false) => self
                .say("停止正在运行的命令？", "Stop the running command?")
                .into(),
            _ => self
                .say("停止里面的 Agent？", "Stop the agents in it?")
                .into(),
        }
    }

    fn close_now(&mut self, goner: &Goner, folders: &Folders) {
        let workspace = &goner.workspace;
        if let Some(leaf) = &goner.pane {
            return self.command(json!({
                "type": "closePane", "workspace": workspace, "tabId": goner.tabs[0], "leafId": leaf,
                "userPaneClose": true,
            }));
        }
        let mut closed = Vec::new();
        for tab in self.tabs_to_close(goner) {
            let room = &self.rooms[workspace];
            let group = room.group_of(&tab.id).unwrap_or_default();
            let at = room.tabs_of(group).iter().position(|it| *it == tab.id);
            let what = remember(tab, folders);
            if let Some(what) = what {
                closed.push(Closed {
                    workspace: workspace.clone(),
                    group: group.to_owned(),
                    at: at.unwrap_or(0),
                    what,
                });
            }
        }
        for one in &closed {
            if let What::Chat { id, .. } = &one.what {
                // What was said stays, but its agent need not go on.
                let request = json!({ "sessionId": id });
                self.client.call("agentSession.close", request, |_, _| {});
                self.forget_chat(id);
            }
        }
        self.closed.append(&mut closed);
        let extra = self.closed.len().saturating_sub(KEPT);
        self.closed.drain(..extra);
        self.command(json!({ "type": "closeTabs", "workspace": workspace, "tabIds": goner.tabs }));
    }

    /// Brings back the tab of this workspace that was closed last, where it was.
    pub(super) fn reopen_tab(&mut self) {
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        while let Some(last) = self.closed.iter().rposition(|it| it.workspace == workspace) {
            let Closed {
                group, at, what, ..
            } = self.closed.remove(last);
            let room = self.rooms.get(&workspace);
            let is_there = room.is_some_and(|it| it.groups.iter().any(|it| it.0 == group));
            let group = is_there.then_some(group);
            let place = (group.or_else(|| self.current_group(&workspace)), Some(at));
            match what {
                What::Terminal { folder, title } => self.open_terminal(place, folder, title),
                What::File(path) => self.open_file_at(&path, place),
                What::Chat { id, agent } => {
                    let mut tabs = room.into_iter().flat_map(|it| it.tabs.values());
                    if tabs.any(|it| it.kind == "agent-session" && it.entity == id) {
                        continue;
                    }
                    self.show_chat(&workspace, &id, &agent, place);
                }
            }
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::model::Room;

    #[test]
    fn remembers_what_a_tab_was() {
        let room = Room::read(&json!({
            "groups": [{ "id": "g", "tabIds": ["a", "b", "c", "d"] }],
            "tabs": [
                { "id": "a", "kind": "terminal", "customTitle": "构建", "terminal": {
                    "root": { "type": "leaf", "leafId": "x" }, "panes": [{ "leafId": "x", "ptyId": "p" }],
                } },
                { "id": "b", "kind": "editor", "entityId": "/w/a.rs" },
                { "id": "c", "kind": "agent-session", "entityId": "s", "agentSessionAgent": "codex" },
                { "id": "d", "kind": "browser", "entityId": "u" },
            ],
        }));
        let folders = Folders::from([("a:x".into(), "/w/src".into())]);
        let what = |tab: &str| remember(&room.tabs[tab], &folders);
        assert_eq!(
            what("a"),
            Some(What::Terminal {
                folder: Some("/w/src".into()),
                title: Some("构建".into()),
            })
        );
        assert_eq!(what("b"), Some(What::File("/w/a.rs".into())));
        assert_eq!(
            what("c"),
            Some(What::Chat {
                id: "s".into(),
                agent: "codex".into(),
            })
        );
        assert_eq!(what("d"), None);
    }
}
