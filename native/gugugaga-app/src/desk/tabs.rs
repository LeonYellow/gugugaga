//! What can be done with the tabs of a workspace and the panes in them. The backend keeps the layout;
//! what comes of a command arrives as a new one.

use gugugaga_kit::menu::Item;
use serde_json::{json, Value};

use super::chat::quotes::QUOTE;
use super::commands::COMMANDS;
use super::model::{Split, Tab};
use super::parts::*;
use super::Desk;
use crate::backend::new_id;

/// A group of tabs, and which place among them.
pub type Place = (Option<String>, Option<usize>);

/// Stands before the path of a file that is to get the keyboard.
pub const FILE: &str = "file ";

/// How many tabs the user was in are remembered.
const VISITS: usize = 60;

impl Desk {
    /// Asks the backend to change the layout. What comes of it arrives as a new layout.
    pub fn command(&self, command: Value) {
        self.client.call(
            "layout.apply",
            json!({ "command": command }),
            |desk, answer| {
                let refused = match answer {
                    Ok(reply) if reply["ok"] == true => return,
                    Ok(reply) => reply["code"].as_str().unwrap_or("?").to_owned(),
                    Err(error) => error,
                };
                // Another window or device can change the tabs at the same moment.
                let said = desk.say(
                    "标签刚刚变了，这一步没有做成",
                    "The tabs have just changed, so this was not done",
                );
                desk.complain(format!("{said} ({refused})"));
            },
        );
    }

    pub fn new_terminal(&mut self) {
        let group = self
            .workspace
            .as_ref()
            .and_then(|it| self.current_group(it));
        self.open_terminal((group, None), None, None);
    }

    /// Opens a terminal in a group, perhaps at a place among its tabs, in a folder and with a name.
    pub(super) fn open_terminal(
        &mut self,
        (group, at): Place,
        folder: Option<String>,
        title: Option<String>,
    ) {
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        let (tab, leaf) = (new_id(), new_id());
        let create = json!({
            "type": "createTerminalTab", "workspace": workspace, "tabId": tab, "leafId": leaf,
            "groupId": group, "index": at, "title": title,
        });
        self.wanted = Some(tab.clone());
        let params = json!({
            "worktree": format!("id:{workspace}"), "windowTab": true, "cwd": folder,
            "tabId": tab, "leafId": leaf, "windowTabCreate": create,
        });
        self.client.call("terminal.create", params, |desk, made| {
            if let Err(error) = made {
                desk.complain(error);
            }
        });
    }

    pub fn split_pane(&mut self, direction: &str) {
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        let Some((tab, Some(leaf))) = self.current_pane() else {
            return;
        };
        let new = new_id();
        self.views
            .entry(workspace.clone())
            .or_default()
            .panes
            .insert(tab.clone(), new.clone());
        self.focus_wanted = Some(new.clone());
        let params = json!({
            "pane": { "worktreeId": workspace, "tabId": tab, "leafId": leaf },
            "newLeafId": new, "direction": direction,
        });
        self.client.call("terminal.split", params, |desk, made| {
            if let Err(error) = made {
                desk.complain(error);
            }
        });
    }

    pub fn show_tab(&mut self, group: &str, tab: &str) {
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        self.visited_tab(tab);
        let view = self.views.entry(workspace).or_default();
        view.group = group.to_owned();
        view.tabs.insert(group.to_owned(), tab.to_owned());
        self.want_keys();
        self.tell_views();
    }

    /// Shows a pane, wherever it is, and gives it the keyboard.
    pub fn go_to_pane(&mut self, workspace: &str, pane: &str) {
        let Some((tab, leaf)) = pane.rsplit_once(':') else {
            return;
        };
        if !self.settled {
            self.awaited = Some((workspace.to_owned(), pane.to_owned()));
            return;
        }
        self.enter_workspace(workspace);
        self.read_panes(&[pane.to_owned()]);
        let room = self.rooms.get(workspace);
        let Some(group) = room.and_then(|it| it.group_of(tab)).map(ToOwned::to_owned) else {
            return;
        };
        let view = self.views.entry(workspace.to_owned()).or_default();
        view.panes.insert(tab.to_owned(), leaf.to_owned());
        self.show_tab(&group, tab);
    }

    pub(super) fn focus_group(&mut self, group: &str) {
        if let Some(workspace) = self.workspace.clone() {
            self.views.entry(workspace).or_default().group = group.to_owned();
        }
    }

    /// What should have the keyboard in the current tab: a pane, or the file it shows.
    pub(super) fn current_keys(&self) -> Option<String> {
        let (_, leaf) = self.current_pane()?;
        leaf.or_else(|| Some(format!("{FILE}{}", self.current_file()?)))
    }

    /// Gives the keyboard to the current tab.
    pub(super) fn want_keys(&mut self) {
        self.side.has_keys = false;
        self.walk.leave();
        self.focus_wanted = self.current_keys();
    }

    /// The keyboard went to a pane.
    pub fn pane_focused(&mut self, leaf: &str) {
        self.side.has_keys = false;
        let Some(terminal) = self.terminals.get(leaf).cloned() else {
            return;
        };
        let group = self
            .rooms
            .get(&terminal.workspace)
            .and_then(|it| it.group_of(&terminal.tab));
        let group = group.map(ToOwned::to_owned);
        let view = self.views.entry(terminal.workspace.clone()).or_default();
        if let Some(group) = group {
            view.group = group;
        }
        view.panes.insert(terminal.tab.clone(), leaf.to_owned());
        self.visited_tab(&terminal.tab);
        self.tell_views();
    }

    pub(super) fn visited_tab(&mut self, tab: &str) {
        self.tab_visits.retain(|it| it != tab);
        self.tab_visits.insert(0, tab.to_owned());
        self.tab_visits.truncate(VISITS);
    }

    /// The tab the keyboard belongs to.
    pub(super) fn current_tab(&self) -> Option<&Tab> {
        let room = self.rooms.get(self.workspace.as_deref()?)?;
        room.tabs.get(&self.current_pane()?.0)
    }

    /// The tabs of the current group, and which of them is shown.
    fn current_tabs(&self) -> Option<(String, Vec<String>, usize)> {
        let workspace = self.workspace.as_deref()?;
        let group = self.current_group(workspace)?;
        let tabs = self.rooms.get(workspace)?.tabs_of(&group).to_vec();
        let shown = self.current_pane()?.0;
        let at = tabs.iter().position(|it| *it == shown)?;
        Some((group, tabs, at))
    }

    /// The tab `by` further along in the current group, or the next one that is also a terminal, a
    /// file or whatever this one is.
    pub(super) fn step_tab(&mut self, by: isize, same_kind: bool) {
        let Some((group, tabs, at)) = self.current_tabs() else {
            return;
        };
        let room = self.workspace.as_ref().and_then(|it| self.rooms.get(it));
        let kind = |id: &String| Some(room?.tabs.get(id)?.kind.as_str());
        let count = tabs.len() as isize;
        let next = (1..=count)
            .map(|step| &tabs[(at as isize + by * step).rem_euclid(count) as usize])
            .find(|it| !same_kind || kind(it) == kind(&tabs[at]))
            .cloned();
        if let Some(next) = next {
            self.show_tab(&group, &next);
        }
    }

    /// Steps through terminal tabs only in the current group, from any kind of tab.
    pub(super) fn step_terminal_tab(&mut self, by: isize) {
        let Some((group, tabs, at)) = self.current_tabs() else {
            return;
        };
        let room = self.workspace.as_ref().and_then(|it| self.rooms.get(it));
        let is_term = |id: &String| {
            room.and_then(|r| r.tabs.get(id))
                .is_some_and(|t| t.kind == "terminal")
        };
        let count = tabs.len() as isize;
        let next = (1..=count)
            .map(|step| &tabs[(at as isize + by * step).rem_euclid(count) as usize])
            .find(|it| is_term(it))
            .cloned();
        if let Some(next) = next {
            self.show_tab(&group, &next);
        }
    }

    pub(super) fn pick_tab(&mut self, at: usize) {
        if let Some((group, tabs, _)) = self.current_tabs() {
            if let Some(tab) = tabs.get(at) {
                self.show_tab(&group, tab);
            }
        }
    }

    /// Back to the tab of this workspace the user was in before this one.
    pub(super) fn last_used_tab(&mut self) {
        let shown = self.current_pane().map(|it| it.0);
        let room = self.workspace.as_ref().and_then(|it| self.rooms.get(it));
        let before = self.tab_visits.iter().find_map(|tab| {
            let group = room?.group_of(tab)?;
            (Some(tab) != shown.as_ref()).then(|| (group.to_owned(), tab.clone()))
        });
        if let Some((group, tab)) = before {
            self.show_tab(&group, &tab);
        }
    }

    /// Moves the current tab along in its group.
    pub(super) fn shift_tab(&mut self, by: isize) {
        let Some((group, tabs, at)) = self.current_tabs() else {
            return;
        };
        let to = at as isize + by;
        if (0..tabs.len() as isize).contains(&to) {
            self.move_tab(&tabs[at], &group, to as usize);
        }
    }

    /// Puts a tab at a place among those of a group, not counting itself.
    pub(super) fn move_tab(&mut self, tab: &str, group: &str, at: usize) {
        let workspace = self.workspace.clone();
        self.command(json!({
            "type": "moveTab", "workspace": workspace, "tabId": tab, "toGroupId": group, "index": at,
        }));
    }

    pub(super) fn rename_current_tab(&mut self) {
        if let Some((tab, _)) = self.current_pane() {
            self.name_tab(&tab);
        }
    }

    // ---- panes ----

    /// The pane `by` further along in the current tab.
    pub(super) fn step_pane(&mut self, by: isize) {
        let Some((tab, Some(leaf))) = self.current_pane() else {
            return;
        };
        let split = self.current_tab().and_then(|it| it.split.as_ref());
        let panes: Vec<String> = split
            .into_iter()
            .flat_map(Split::all)
            .map(Into::into)
            .collect();
        let Some(at) = panes.iter().position(|it| *it == leaf) else {
            return;
        };
        let next = &panes[(at as isize + by).rem_euclid(panes.len() as isize) as usize];
        if self.expanded.is_some() {
            self.expanded = Some((tab.clone(), next.clone()));
        }
        if let Some(workspace) = self.workspace.clone() {
            let view = self.views.entry(workspace).or_default();
            view.panes.insert(tab, next.clone());
        }
        self.focus_wanted = Some(next.clone());
        self.tell_views();
    }

    /// Gives the current pane all the room of its tab, or takes that back.
    pub(super) fn toggle_expanded(&mut self) {
        self.expanded = match (self.expanded.take(), self.current_pane()) {
            (None, Some((tab, Some(leaf)))) => {
                self.focus_wanted = Some(leaf.clone());
                Some((tab, leaf))
            }
            _ => None,
        };
    }

    pub(super) fn equalize_panes(&mut self) {
        if let Some((tab, _)) = self.current_pane() {
            let workspace = self.workspace.clone();
            self.command(json!({ "type": "equalizePanes", "workspace": workspace, "tabId": tab }));
        }
    }

    pub(super) fn clear_pane_title(&mut self) {
        let Some((tab, Some(leaf))) = self.current_pane() else {
            return;
        };
        self.set_pane_title(&tab, &leaf, None);
    }

    pub(super) fn set_pane_title(&mut self, tab: &str, leaf: &str, title: Option<&str>) {
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        let title = title.map(str::trim).filter(|it| !it.is_empty());
        self.command(json!({
            "type": "renamePane", "workspace": workspace, "tabId": tab, "leafId": leaf,
            "title": title,
        }));
    }

    pub(super) fn copy_pane_session_id(&mut self, pane_key: &str) {
        let session = self.agents.get(pane_key).and_then(|it| it.session.clone());
        match session {
            Some(id) if !id.is_empty() => {
                gugugaga_kit::clipboard::write(&id);
                let msg = self.say("已复制会话 ID", "Session ID copied").to_owned();
                self.tell(msg, None);
            }
            _ => {
                let msg = self
                    .say("没有可复制的会话 ID", "No session ID to copy")
                    .to_owned();
                self.tell(msg, None);
            }
        }
    }

    pub(super) fn copy_current_session_id(&mut self) {
        if let Some((tab, Some(leaf))) = self.current_pane() {
            self.copy_pane_session_id(&format!("{tab}:{leaf}"));
        } else if let Some(chat) = self.current_chat() {
            let session = self
                .agents
                .get(&crate::backend::chat_pane(&chat))
                .and_then(|it| it.session.clone());
            match session {
                Some(id) if !id.is_empty() => {
                    gugugaga_kit::clipboard::write(&id);
                    let msg = self.say("已复制会话 ID", "Session ID copied").to_owned();
                    self.tell(msg, None);
                }
                _ => {
                    let msg = self
                        .say("没有可复制的会话 ID", "No session ID to copy")
                        .to_owned();
                    self.tell(msg, None);
                }
            }
        }
    }

    pub(super) fn rename_pane(&mut self) {
        let Some((tab, Some(leaf))) = self.current_pane() else {
            return;
        };
        let workspace = self.workspace.clone();
        let known = self.current_tab().and_then(|it| it.panes.get(&leaf));
        let title = known.and_then(|it| it.title.clone()).unwrap_or_default();
        let mut dialog = Dialog::new(
            self.say("重命名窗格", "Rename pane"),
            self.say("重命名", "Rename"),
            move |desk, title| {
                desk.close_dialog();
                let title = title.trim();
                desk.command(json!({
                    "type": "renamePane", "workspace": workspace, "tabId": tab, "leafId": leaf,
                    "title": (!title.is_empty()).then_some(title),
                }));
            },
        );
        dialog.detail = self
            .say(
                "留空就跟着里面的程序走。",
                "Leave it empty to follow the program in it.",
            )
            .into();
        dialog.field = Some((self.say("名称", "Name").into(), title));
        self.open_dialog(dialog);
    }

    pub(super) fn terminal_has_keyboard(&self) -> bool {
        let holder = self.window.firstResponder();
        holder.is_some_and(|it| {
            it.downcast_ref::<gugugaga_kit::terminal::TerminalView>()
                .is_some()
        })
    }

    pub(super) fn open_terminal_menu(&mut self, leaf: &str, x: f64, y: f64) {
        let Some(terminal) = self.terminals.get(leaf).cloned() else {
            return;
        };
        let items = self.pane_menu(leaf);
        self.outside.push(Box::new(move || {
            use gugugaga_kit::native::Native;
            gugugaga_kit::menu::open(&items, &terminal.view(), x, y);
        }));
    }

    /// Commands as menu items, with the user's own shortcuts. An empty name is a line.
    pub(super) fn command_items(&self, ids: &[&'static str]) -> Vec<Item> {
        let mut items = Vec::new();
        for id in ids {
            let Some(command) = COMMANDS.iter().find(|it| it.id == *id) else {
                items.push(Item::Line);
                continue;
            };
            let id = *id;
            let act = item(self.say(command.names.0, command.names.1), move |desk| {
                desk.run_command(id);
            });
            let act = act.symbol(command.symbol).shortcut(self.keymap.of(id));
            items.push(act.enabled(self.can(command)).into());
        }
        items
    }

    pub(super) fn pane_menu(&self, leaf: &str) -> Vec<Item> {
        let (copy, paste, all, reset) = (
            leaf.to_owned(),
            leaf.to_owned(),
            leaf.to_owned(),
            leaf.to_owned(),
        );
        let tab_id = self
            .terminals
            .get(leaf)
            .map(|it| it.tab.clone())
            .or_else(|| self.current_pane().map(|it| it.0))
            .unwrap_or_default();
        let pane_key = format!("{tab_id}:{leaf}");
        let has_custom_title = self
            .workspace
            .as_deref()
            .and_then(|ws| self.rooms.get(ws))
            .and_then(|r| r.tabs.get(&tab_id))
            .and_then(|t| t.panes.get(leaf))
            .is_some_and(|p| p.title.is_some());
        let mut items = vec![
            item(self.say("复制", "Copy"), move |desk| {
                desk.copy_from_terminal(&copy);
            })
            .symbol("doc.on.doc")
            .shortcut("⌘C")
            .into(),
            item(self.say("粘贴", "Paste"), move |desk| {
                desk.paste_into_terminal(&paste);
            })
            .symbol("clipboard")
            .shortcut("⌘V")
            .into(),
            item(self.say("全选", "Select All"), move |desk| {
                desk.select_all_in_terminal(&all);
            })
            .symbol("selection.pin.in.out")
            .shortcut("⌘A")
            .into(),
            Item::Line,
        ];
        if let Some(quote) = self.quote_of_pane(leaf) {
            let title = self.say("引用到聊天", "Quote in Chat");
            let act = item(title, move |desk| desk.quote_to_agent(quote.clone()));
            let act = act.symbol("text.quote").shortcut(self.keymap.of(QUOTE));
            items.insert(1, act.into());
        }
        items.extend(self.command_items(&["terminal.search", "terminal.clear"]));
        items.push(
            item(self.say("重置终端", "Reset Terminal"), move |desk| {
                desk.reset_terminal(&reset);
            })
            .symbol("arrow.counterclockwise")
            .into(),
        );
        items.push(Item::Group {
            title: self.say("快捷命令", "Quick Commands").into(),
            items: self.quick_pane_menu(leaf),
        });
        items.extend(self.command_items(&["terminal.toggleNativeChat"]));
        let pane_agent = self.agents.get(&pane_key);
        let (t_ho, l_ho) = (tab_id.clone(), leaf.to_owned());
        items.push(
            item(
                self.say("交接给智能体", "Hand off to agent"),
                move |desk| {
                    desk.open_terminal_handoff(&t_ho, &l_ho);
                },
            )
            .symbol("arrow.right.arrow.left")
            .into(),
        );
        if let Some(ag) = pane_agent {
            if self.chatting.contains(&ag.kind) && ag.session.is_some() {
                let (t_c, l_c) = (tab_id.clone(), leaf.to_owned());
                items.push(
                    item(
                        self.say("在聊天中继续", "Continue in chat"),
                        move |desk| {
                            desk.continue_terminal_in_chat(&t_c, &l_c);
                        },
                    )
                    .symbol("bubble.left")
                    .into(),
                );
            }
            if self.here().is_some_and(|h| h.git) {
                let (t_f, l_f) = (tab_id.clone(), leaf.to_owned());
                items.push(
                    item(
                        self.say("派生智能体会话…", "Fork Agent Session…"),
                        move |desk| desk.open_terminal_fork(&t_f, &l_f),
                    )
                    .symbol("tuningfork")
                    .into(),
                );
            }
        }
        let l_ctx = leaf.to_owned();
        items.push(
            item(self.say("复制上下文", "Copy Context"), move |desk| {
                desk.copy_terminal_context(&l_ctx);
            })
            .symbol("doc.on.clipboard")
            .into(),
        );
        items.extend(self.command_items(&[
            "",
            "terminal.splitRight",
            "terminal.splitDown",
            "terminal.expandPane",
            "terminal.equalizePaneSizes",
            "",
            "terminal.setTitle",
        ]));
        if has_custom_title {
            let (t, l) = (tab_id.clone(), leaf.to_owned());
            items.push(
                item(
                    self.say("清除窗格标题", "Clear Pane Title"),
                    move |desk| desk.set_pane_title(&t, &l, None),
                )
                .symbol("xmark.circle")
                .into(),
            );
        }
        items.push(Item::Line);
        if self
            .agents
            .get(&pane_key)
            .and_then(|it| it.session.as_deref())
            .is_some_and(|it| !it.is_empty())
        {
            let key = pane_key.clone();
            items.push(
                item(self.say("复制会话 ID", "Copy Session ID"), move |desk| {
                    desk.copy_pane_session_id(&key)
                })
                .symbol("number")
                .into(),
            );
        }
        if let Some(handle) = self.live_pty_of(leaf) {
            items.push(
                item(
                    self.say("复制终端 ID", "Copy Terminal ID"),
                    move |desk| {
                        gugugaga_kit::clipboard::write(&handle);
                        let msg = desk.say("已复制终端 ID", "Terminal ID copied").to_owned();
                        desk.tell(msg, None);
                    },
                )
                .symbol("terminal")
                .into(),
            );
        }
        let pid = pane_key.clone();
        items.push(
            item(self.say("复制窗格 ID", "Copy Pane ID"), move |desk| {
                gugugaga_kit::clipboard::write(&pid);
                let msg = desk.say("已复制窗格 ID", "Pane ID copied").to_owned();
                desk.tell(msg, None);
            })
            .symbol("rectangle")
            .into(),
        );
        items.push(Item::Line);
        items.extend(self.command_items(&["terminal.closePane"]));
        items
    }

    fn tab_color_items(&self, tab: &str, current: Option<gugugaga_kit::theme::Rgba>) -> Item {
        const SWATCHES: &[(&str, &str, Option<&str>, Option<u32>)] = &[
            ("无", "None", None, None),
            ("蓝色", "Blue", Some("#3b82f6"), Some(0x3b82f6)),
            ("紫色", "Purple", Some("#a855f7"), Some(0xa855f7)),
            ("粉色", "Pink", Some("#ec4899"), Some(0xec4899)),
            ("红色", "Red", Some("#ef4444"), Some(0xef4444)),
            ("橙色", "Orange", Some("#f97316"), Some(0xf97316)),
            ("黄色", "Yellow", Some("#eab308"), Some(0xeab308)),
            ("绿色", "Green", Some("#22c55e"), Some(0x22c55e)),
            ("青色", "Teal", Some("#14b8a6"), Some(0x14b8a6)),
            ("灰色", "Gray", Some("#9ca3af"), Some(0x9ca3af)),
        ];
        let items: Vec<Item> = SWATCHES
            .iter()
            .map(|&(zh, en, hex, rgb)| {
                let id = tab.to_owned();
                let color = rgb.map(gugugaga_kit::theme::Rgba::hex);
                let checked = current == color;
                let mut act = item(self.say(zh, en), move |desk| {
                    let workspace = desk.workspace.clone();
                    desk.command(json!({
                        "type": "setTabProps", "workspace": workspace, "tabId": id, "color": hex,
                    }));
                })
                .checked(checked);
                if let Some(rgba) = color {
                    act = act.symbol("circle.fill").color(rgba);
                } else {
                    act = act.symbol("circle.slash");
                }
                act.into()
            })
            .collect();
        Item::Group {
            title: self.say("标签颜色", "Tab Color").into(),
            items,
        }
    }

    fn tab_id_payload(&self, tab: &Tab) -> String {
        let mut lines = vec![
            format!("gugugagaTabId: {}", tab.id),
            format!(
                "tabKind: {}",
                match tab.kind.as_str() {
                    "agent-session" => "chat",
                    other => other,
                }
            ),
        ];
        match tab.kind.as_str() {
            "terminal" => lines.push(format!("terminalTabId: {}", tab.id)),
            "agent-session" => lines.push(format!("gugugagaSessionId: {}", tab.entity)),
            "editor" | "diff" => lines.push(format!("filePath: {}", tab.entity)),
            "browser" => lines.push(format!("browserPageId: {}", tab.entity)),
            _ => {}
        }
        lines.join("\n")
    }

    pub(super) fn tab_menu(&self, tab: &str) -> Vec<Item> {
        let room = self.workspace.as_ref().and_then(|it| self.rooms.get(it));
        let Some((room, known)) = room.and_then(|it| Some((it, it.tabs.get(tab)?))) else {
            return Vec::new();
        };
        let group = room.group_of(tab).unwrap_or_default().to_owned();
        let tabs = room.tabs_of(&group);
        let at = tabs.iter().position(|it| it == tab).unwrap_or(0);
        // Pinned tabs only close by themselves.
        let loose = |it: &&String| room.tabs.get(*it).is_some_and(|it| !it.pinned);
        let others: Vec<String> = tabs
            .iter()
            .filter(loose)
            .filter(|it| *it != tab)
            .cloned()
            .collect();
        let after: Vec<String> = tabs[at + 1..].iter().filter(loose).cloned().collect();
        let own = || tab.to_owned();
        let (rename, pin, close, pinned) = (own(), own(), own(), known.pinned);
        let file = (known.kind == "editor").then(|| known.entity.clone());
        let beside = |zh, en, sign: &str, direction: &'static str| -> Item {
            let (tab, group) = (own(), group.clone());
            item(self.say(zh, en), move |desk| {
                let workspace = desk.workspace.clone();
                desk.wanted = Some(tab.clone());
                desk.command(json!({
                    "type": "splitGroup", "workspace": workspace, "tabId": tab,
                    "besideGroupId": group, "direction": direction,
                }));
            })
            .symbol(sign)
            .enabled(tabs.len() > 1)
            .into()
        };
        let closing = |zh, en, all: Vec<String>| -> Item {
            let some = !all.is_empty();
            item(self.say(zh, en), move |desk| desk.close_tabs(&all))
                .enabled(some)
                .into()
        };
        let mut items = vec![
            item(self.say("重命名…", "Rename…"), move |desk| {
                desk.name_tab(&rename);
            })
            .symbol("pencil")
            .shortcut("⌘R")
            .into(),
            item(
                if pinned {
                    self.say("取消固定", "Unpin")
                } else {
                    self.say("固定", "Pin")
                },
                move |desk| {
                    let workspace = desk.workspace.clone();
                    desk.command(json!({
                        "type": "setTabProps", "workspace": workspace, "tabId": pin, "isPinned": !pinned,
                    }));
                },
            )
            .symbol("pin")
            .into(),
        ];
        if matches!(known.kind.as_str(), "terminal" | "agent-session") {
            items.push(self.tab_color_items(tab, known.color));
        }
        if known.kind == "agent-session"
            && matches!(known.agent.as_deref(), Some("claude" | "codex"))
        {
            let cid = known.entity.clone();
            items.push(
                item(
                    self.say("在终端中继续", "Continue in terminal"),
                    move |desk| desk.continue_chat_in_terminal(&cid),
                )
                .symbol("terminal")
                .into(),
            );
        }
        if known.kind == "terminal" {
            if let Some(leaf) = known.first_pane() {
                let pk = format!("{}:{leaf}", known.id);
                if let Some(ag) = self.agents.get(&pk) {
                    if self.chatting.contains(&ag.kind) && ag.session.is_some() {
                        let (t_c, l_c) = (known.id.clone(), leaf.to_owned());
                        items.push(
                            item(
                                self.say("在聊天中继续", "Continue in chat"),
                                move |desk| {
                                    desk.continue_terminal_in_chat(&t_c, &l_c);
                                },
                            )
                            .symbol("bubble.left")
                            .into(),
                        );
                    }
                }
            }
            let (t1, g1, t2, g2) = (own(), group.clone(), own(), group.clone());
            items.push(Item::Group {
                title: self.say("拆分终端", "Split Terminal").into(),
                items: vec![
                    item(
                        self.say("向右拆分终端", "Split Terminal Right"),
                        move |desk| {
                            desk.show_tab(&g1, &t1);
                            desk.split_pane("vertical");
                        },
                    )
                    .symbol("rectangle.split.2x1")
                    .shortcut("⌘D")
                    .into(),
                    item(
                        self.say("向下拆分终端", "Split Terminal Down"),
                        move |desk| {
                            desk.show_tab(&g2, &t2);
                            desk.split_pane("horizontal");
                        },
                    )
                    .symbol("rectangle.split.1x2")
                    .shortcut("⇧⌘D")
                    .into(),
                ],
            });
        }
        items.push(Item::Line);
        items.push(Item::Group {
            title: self.say("将标签页移至拆分", "Move Tab to Split").into(),
            items: vec![
                beside("右", "Right", "rectangle.righthalf.inset.filled", "right"),
                beside("左", "Left", "rectangle.lefthalf.inset.filled", "left"),
                beside("下", "Down", "rectangle.bottomhalf.inset.filled", "down"),
                beside("上", "Up", "rectangle.tophalf.inset.filled", "up"),
            ],
        });
        let tab_id_text = self.tab_id_payload(known);
        items.push(
            item(self.say("复制标签页 ID", "Copy Tab ID"), move |desk| {
                gugugaga_kit::clipboard::write(&tab_id_text);
                let msg = desk.say("已复制标签页 ID", "Tab ID copied").to_owned();
                desk.tell(msg, None);
            })
            .symbol("number")
            .into(),
        );
        items.push(Item::Line);
        items.push(
            item(self.say("关闭", "Close"), move |desk| {
                desk.close_tab(&close)
            })
            .symbol("xmark")
            .shortcut("⌘W")
            .into(),
        );
        items.push(closing("关闭其他标签", "Close Others", others));
        items.push(closing("关闭右侧标签", "Close Tabs to the Right", after));
        if room.groups.len() > 1 {
            let g = group.clone();
            items.push(
                item(
                    self.say("关闭拆分窗格", "Close Split Pane"),
                    move |desk| desk.close_group_tabs(&g),
                )
                .symbol("rectangle.badge.xmark")
                .into(),
            );
        }
        if let Some(path) = file {
            // Editor tab renames the file on disk rather than the tab label.
            items.remove(0);
            let rename_path = path.clone();
            items.insert(
                0,
                item(self.say("重命名", "Rename"), move |desk| {
                    desk.rename_file_by_path(&rename_path);
                })
                .symbol("pencil")
                .shortcut("⌘R")
                .into(),
            );
            let g_close = group.clone();
            items.push(
                item(
                    self.say("关闭所有编辑器标签页", "Close All Editor Tabs"),
                    move |desk| desk.close_editor_tabs_in_group(&g_close),
                )
                .shortcut("⌥⌘W")
                .into(),
            );
            let (show, copied, reveal) = (path.clone(), path.clone(), path.clone());
            let root = self.here().map(|it| it.folder).unwrap_or_default();
            let rel = path
                .strip_prefix(&root)
                .map(|it| it.trim_start_matches('/').to_owned())
                .unwrap_or_else(|| path.clone());
            items.push(Item::Line);
            if super::editor::is_markdown(&path) {
                let (t_md, g_md) = (own(), group.clone());
                items.push(
                    item(
                        self.say("打开 Markdown 预览", "Open Markdown Preview"),
                        move |desk| {
                            desk.show_tab(&g_md, &t_md);
                            desk.toggle_reading();
                        },
                    )
                    .symbol("eye")
                    .into(),
                );
            }
            items.extend([
                item(
                    self.say("在文件列表里显示", "Show in the File List"),
                    move |desk| {
                        desk.show_in_tree(&show);
                    },
                )
                .symbol("list.bullet.indent")
                .into(),
                item(
                    self.say("在访达中显示", "Reveal in Finder"),
                    move |desk| {
                        desk.client.tell("shell:openInFileManager", json!(reveal));
                    },
                )
                .symbol("folder")
                .into(),
                item(self.say("复制路径", "Copy Path"), move |desk| {
                    gugugaga_kit::clipboard::write(&copied);
                    let msg = desk.say("已复制", "Copied").to_owned();
                    desk.tell(msg, None);
                })
                .symbol("doc.on.doc")
                .into(),
                item(
                    self.say("复制相对路径", "Copy Relative Path"),
                    move |desk| {
                        gugugaga_kit::clipboard::write(&rel);
                        let msg = desk.say("已复制", "Copied").to_owned();
                        desk.tell(msg, None);
                    },
                )
                .symbol("doc.on.doc")
                .into(),
            ]);
        }
        items
    }

    /// Gives a tab another name, or its own again when there is none.
    pub(super) fn give_tab_name(&mut self, tab: &str, name: &str) {
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        let room = self.rooms.get(&workspace);
        let Some(known) = room.and_then(|it| it.tabs.get(tab)) else {
            return;
        };
        if known.kind == "agent-session" {
            // It goes by this name wherever it is listed.
            let chat = known.entity.clone();
            return self.rename_chat(&chat, name);
        }
        if known.renamed.as_deref().unwrap_or_default() == name
            || (!name.is_empty() && self.tab_title(known) == name)
        {
            return;
        }
        let title = if name.is_empty() {
            Value::Null
        } else {
            json!(name)
        };
        self.command(json!({
            "type": "renameTab", "workspace": workspace, "tabId": tab, "title": title,
        }));
    }
}
