//! Standalone ChatGPT/Claude-Desktop-style global chats (`Mode::Chat`): one-click new chat from
//! anywhere (`⌘N`) with optional project/folder context binding right inside the composer.

use gugugaga_kit::element::*;
use gugugaga_kit::menu::Item;
use serde_json::{json, Value};
use std::path::Path;

use super::journal::message;
use super::Chat;
use crate::backend::chat::GLOBAL_WORKSPACE;
use crate::backend::{new_id, now};
use crate::desk::agents;
use crate::desk::files::Files;
use crate::desk::home::Home;
use crate::desk::parts::*;
use crate::desk::sidebar::HEADER;
use crate::desk::{Desk, Mode};

/// Summary of one standalone global chat, kept live from `agentSession.subscribeStatus`.
#[derive(Clone, Debug, PartialEq)]
pub struct GlobalChat {
    pub id: String,
    pub agent: String,
    pub model: Option<String>,
    pub title: String,
    pub status: Option<String>,
    pub has_messages: bool,
    pub created: u64,
    pub updated: u64,
    pub context_workspace: Option<String>,
    pub context_folder: Option<String>,
}

impl GlobalChat {
    pub fn read(summary: &Value) -> Option<Self> {
        if summary["workspaceId"].as_str() != Some(GLOBAL_WORKSPACE) {
            return None;
        }
        let id = summary["sessionId"].as_str()?.to_owned();
        let text = |k: &str| {
            summary[k]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        };
        let title = text("conversationName")
            .or_else(|| text("latestPrompt"))
            .unwrap_or_default();
        let updated = summary["updatedAt"].as_u64().unwrap_or(0);
        let created = summary["createdAt"].as_u64().unwrap_or(updated);
        let has_messages = summary["hasMessages"] == true
            || !summary["latestPrompt"]
                .as_str()
                .unwrap_or_default()
                .is_empty()
            || summary["status"].is_string();
        Some(Self {
            id,
            agent: text("agent").unwrap_or_else(|| "codex".into()),
            model: text("model"),
            title,
            status: text("status"),
            has_messages,
            created,
            updated,
            context_workspace: text("contextWorkspace"),
            context_folder: text("contextFolder"),
        })
    }

    pub fn display_title(&self, chinese: bool) -> String {
        let t = self.title.trim();
        if t.is_empty() {
            if chinese { "新聊天" } else { "New Chat" }.to_owned()
        } else {
            t.to_owned()
        }
    }
}

impl Desk {
    /// Picks the best default `(agent, optional_model)` for a brand-new global chat.
    pub(in crate::desk) fn preferred_global_model(&self) -> (String, Option<String>) {
        for r in &self.recent_models {
            if self.installed.contains(&r.agent) && self.chatting.contains(&r.agent) {
                return (r.agent.clone(), Some(r.model.clone()));
            }
        }
        if let Some(def) = self.settings["defaultTuiAgent"]
            .as_str()
            .filter(|a| !a.is_empty() && *a != "blank")
        {
            if self.installed.iter().any(|it| it == def) && self.chatting.contains(def) {
                return (def.to_owned(), None);
            }
        }
        if let Some(first) = self
            .installed
            .iter()
            .find(|a| self.chatting.contains(a.as_str()))
        {
            return (first.clone(), None);
        }
        ("codex".into(), None)
    }

    /// Rebinds an untouched blank global chat if it was seeded with an uninstalled fallback
    /// (e.g. `"codex"` before detection finished, or after disabling the current agent).
    pub(in crate::desk) fn rebind_uninstalled_blank_chat(&mut self) {
        let Some(chat_id) = self.active_chat.clone() else {
            return;
        };
        let needs_rebind = self.chats.get(&chat_id).is_some_and(|c| {
            !c.working
                && c.is_empty()
                && c.writing.is_blank()
                && !self.installed.iter().any(|it| it == &c.agent)
        }) && self
            .installed
            .iter()
            .any(|a| self.chatting.contains(a.as_str()));
        if !needs_rebind {
            return;
        }
        let (agent, model) = self.preferred_global_model();
        if self.installed.iter().any(|it| it == &agent) {
            let mid = model.unwrap_or_default();
            let label = if mid.is_empty() {
                agents::name(&agent)
            } else {
                mid.clone()
            };
            self.switch_chat_model(&chat_id, &agent, &mid, &label);
        }
    }

    /// Global one-click New Chat (`⌘N`).
    pub(in crate::desk) fn new_global_chat(&mut self) {
        self.start_global_chat(None, None, None);
    }

    /// Starts a fresh structured chat session tab inside `project_id`'s main workspace (entering
    /// `Mode::Workspace` so tabs, file tree, and git panel stay together), or falls back to folder chat.
    pub(in crate::desk) fn start_project_session(&mut self, project_id: &str) -> String {
        let ws_id = self.spaces.get(project_id).and_then(|spaces| {
            spaces
                .iter()
                .find(|s| s.main)
                .or_else(|| spaces.first())
                .map(|s| s.id.clone())
        });
        if let Some(ws) = ws_id {
            return self.new_workspace_session(&ws, None);
        }
        let folder = self
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .map(|p| p.path.clone());
        self.start_global_chat(None, folder, None)
    }

    /// Opens or creates a standalone global chat, optionally bound to a project/folder and seeded
    /// with an initial message (used by `⌘N`, sidebar `+`, and Todos "交给 AI").
    pub(in crate::desk) fn start_global_chat(
        &mut self,
        context_ws: Option<String>,
        context_folder: Option<String>,
        first_prompt: Option<&str>,
    ) -> String {
        self.start_global_chat_with_agent(None, context_ws, context_folder, first_prompt)
    }

    /// Opens or creates a standalone global chat targeting a specific agent (e.g., Goal Room DAG dispatch).
    pub(in crate::desk) fn start_global_chat_with_agent(
        &mut self,
        agent_override: Option<String>,
        context_ws: Option<String>,
        context_folder: Option<String>,
        first_prompt: Option<&str>,
    ) -> String {
        let agent_override = agent_override.filter(|s| !s.is_empty());
        let context_ws = context_ws.filter(|s| !s.is_empty());
        let context_folder = context_folder.filter(|s| !s.is_empty());
        let first_trimmed = first_prompt.map(str::trim).filter(|s| !s.is_empty());

        // Reuse an already-blank active global chat if no prompt/agent override was supplied and context matches.
        if first_trimmed.is_none() && agent_override.is_none() {
            if let Some(cur) = self.active_chat.clone() {
                let reusable = self.global_chats.get(&cur).is_some_and(|g| {
                    !g.has_messages
                        && g.status.is_none()
                        && g.context_workspace == context_ws
                        && g.context_folder == context_folder
                }) && self
                    .chats
                    .get(&cur)
                    .is_none_or(|c| !c.working && c.is_empty() && c.writing.is_blank());
                if reusable {
                    self.mode = Mode::Chat;
                    self.uncover();
                    if let Some(c) = self.chats.get_mut(&cur) {
                        c.writing.focused = true;
                    }
                    self.tree.focus("composer");
                    return cur;
                }
            }
        }

        self.cleanup_unused_global_chat(None);

        let (pref_agent, pref_model) = self.preferred_global_model();
        let (agent, model) = match agent_override {
            Some(ag) if ag != pref_agent => (ag, None),
            Some(ag) => (ag, pref_model),
            None => (pref_agent, pref_model),
        };
        let id = new_id();
        let mut options = json!({});
        if let Some(m) = &model {
            options["model"] = json!(m);
        }
        let mut params = json!({
            "envelope": { "sessionId": id, "clientOperationId": new_id() },
            "agent": agent,
            "worktree": GLOBAL_WORKSPACE,
            "surfaceTab": false,
            "options": options,
        });
        if let Some(ws) = &context_ws {
            params["contextWorkspace"] = json!(ws);
        }
        if let Some(folder) = &context_folder {
            params["contextFolder"] = json!(folder);
        }
        if let Some(prompt) = first_trimmed {
            let body = message(prompt, &[]);
            params["firstMessage"] = json!({ "clientMessageId": new_id(), "body": body });
        }

        let ts = now();
        let mut chat = Chat::new(&id, &agent);
        chat.creating = true;
        chat.known = true;
        chat.context_workspace.clone_from(&context_ws);
        chat.context_folder.clone_from(&context_folder);
        chat.writing.focused = true;
        self.chats.insert(id.clone(), chat);
        self.global_chats.insert(
            id.clone(),
            GlobalChat {
                id: id.clone(),
                agent: agent.clone(),
                model: model.clone(),
                title: first_trimmed.unwrap_or_default().to_owned(),
                status: first_trimmed.map(|_| "working".to_owned()),
                has_messages: first_trimmed.is_some(),
                created: ts,
                updated: ts,
                context_workspace: context_ws,
                context_folder,
            },
        );
        self.active_chat = Some(id.clone());
        self.mode = Mode::Chat;
        self.uncover();
        self.tree.focus("composer");

        let made = id.clone();
        self.client
            .call("agentSession.create", params, move |desk, answer| {
                if let Some(c) = desk.chats.get_mut(&made) {
                    c.creating = false;
                }
                if let Err(error) = answer {
                    desk.complain(error);
                }
            });
        id
    }

    /// Opens an existing standalone global chat in `Mode::Chat`.
    pub(in crate::desk) fn open_global_chat(&mut self, id: &str) {
        self.cleanup_unused_global_chat(Some(id));
        self.active_chat = Some(id.to_owned());
        self.mode = Mode::Chat;
        self.uncover();
        if let Some(c) = self.chats.get_mut(id) {
            c.writing.focused = true;
        }
        self.tree.focus("composer");
    }

    /// Quietly deletes a blank, untouched global chat when switching away so empty shells never pile up.
    pub(in crate::desk) fn cleanup_unused_global_chat(&mut self, keeping: Option<&str>) {
        let Some(prev) = self.active_chat.clone() else {
            return;
        };
        if keeping == Some(prev.as_str()) {
            return;
        }
        let is_empty_global = self
            .global_chats
            .get(&prev)
            .is_some_and(|g| !g.has_messages && g.status.is_none())
            && self.chats.get(&prev).is_none_or(|c| {
                !c.creating
                    && !c.working
                    && c.worktree_making.is_none()
                    && c.is_empty()
                    && c.writing.is_blank()
            });
        if !is_empty_global {
            return;
        }
        self.forget_chat(&prev);
        self.global_chats.remove(&prev);
        self.chat_names.remove(&prev);
        self.client.call(
            "agentSession.delete",
            json!({ "sessionId": prev }),
            |_, _| {},
        );
    }

    /// Sorted list of global chats to show in the sidebar (newest first, omitting empty non-active shells).
    pub(in crate::desk) fn listed_global_chats(&self) -> Vec<&GlobalChat> {
        let active = self.active_chat.as_deref();
        let mut all: Vec<&GlobalChat> = self
            .global_chats
            .values()
            .filter(|g| g.has_messages || active == Some(g.id.as_str()))
            .collect();
        all.sort_by(|a, b| b.updated.cmp(&a.updated).then(b.created.cmp(&a.created)));
        all
    }

    pub(in crate::desk) fn is_global_chat(&self, chat_id: &str) -> bool {
        self.global_chats.contains_key(chat_id)
            || (self.mode == Mode::Chat && self.active_chat.as_deref() == Some(chat_id))
    }

    /// Resolves the effective workspace/folder `Home` for a given chat (global or workspace-bound).
    pub(in crate::desk) fn chat_home(&self, chat_id: &str) -> Option<Home> {
        if let Some(chat) = self.chats.get(chat_id) {
            if let Some(ws) = chat.context_workspace.as_deref().filter(|s| !s.is_empty()) {
                if let Some(home) = self.home_of(ws) {
                    return Some(home);
                }
            }
            if let Some(folder) = chat.context_folder.as_deref().filter(|s| !s.is_empty()) {
                return Some(Home {
                    workspace: GLOBAL_WORKSPACE.into(),
                    project: String::new(),
                    folder: folder.to_owned(),
                    host: None,
                    git: Path::new(folder).join(".git").exists(),
                });
            }
        }
        if let Some(g) = self.global_chats.get(chat_id) {
            if let Some(ws) = g.context_workspace.as_deref().filter(|s| !s.is_empty()) {
                if let Some(home) = self.home_of(ws) {
                    return Some(home);
                }
            }
            if let Some(folder) = g.context_folder.as_deref().filter(|s| !s.is_empty()) {
                return Some(Home {
                    workspace: GLOBAL_WORKSPACE.into(),
                    project: String::new(),
                    folder: folder.to_owned(),
                    host: None,
                    git: Path::new(folder).join(".git").exists(),
                });
            }
            return None;
        }
        if self.mode == Mode::Chat {
            return None;
        }
        self.here()
    }

    /// Human-readable label for a global chat's bound project/folder context, if any.
    pub(in crate::desk) fn chat_context_label(&self, chat_id: &str) -> Option<String> {
        let (ws, folder) = self
            .chats
            .get(chat_id)
            .map(|c| (c.context_workspace.as_deref(), c.context_folder.as_deref()))
            .or_else(|| {
                self.global_chats
                    .get(chat_id)
                    .map(|g| (g.context_workspace.as_deref(), g.context_folder.as_deref()))
            })?;
        if let Some(ws) = ws.filter(|s| !s.is_empty()) {
            if let Some(space) = self.space(ws) {
                let owner = self.owner_name(space);
                if space.main || space.name == owner || owner.is_empty() {
                    return Some(if owner.is_empty() {
                        space.name.clone()
                    } else {
                        owner
                    });
                }
                return Some(format!("{owner} / {}", space.name));
            }
        }
        if let Some(folder) = folder.filter(|s| !s.is_empty()) {
            let name = Path::new(folder)
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(folder);
            return Some(name.to_owned());
        }
        None
    }

    /// Binds, switches, or clears the working project/folder context of a chat.
    pub(in crate::desk) fn set_chat_context(
        &mut self,
        chat_id: &str,
        workspace_id: Option<String>,
        folder_path: Option<String>,
    ) {
        if self.chats.get(chat_id).is_some_and(|c| c.working) {
            let msg = self
                .say(
                    "请等当前回复完成后再切换目录上下文",
                    "Wait for the current reply to finish before changing folder context.",
                )
                .to_owned();
            self.tell(msg, None);
            return;
        }
        let ws = workspace_id.filter(|s| !s.is_empty());
        let fp = folder_path.filter(|s| !s.is_empty());
        let can_git_worktree = ws
            .as_deref()
            .and_then(|id| self.home_of(id))
            .is_some_and(|h| {
                h.git
                    && !h.project.is_empty()
                    && self.projects.iter().any(|p| p.id == h.project && !p.folder)
            });
        if let Some(chat) = self.chats.get_mut(chat_id) {
            chat.context_workspace.clone_from(&ws);
            chat.context_folder.clone_from(&fp);
            chat.draft_worktree_base = None;
            if !can_git_worktree {
                chat.draft_worktree = false;
            }
            chat.files = (0, Files::default());
        }
        if let Some(g) = self.global_chats.get_mut(chat_id) {
            g.context_workspace.clone_from(&ws);
            g.context_folder.clone_from(&fp);
        }
        let own = chat_id.to_owned();
        let req = json!({
            "sessionId": chat_id,
            "workspaceId": ws,
            "folderPath": fp,
        });
        self.client
            .call("agentSession.setContext", req, move |desk, done| {
                if let Err(error) = done {
                    desk.complain(error);
                }
                desk.load_chat_options(&own);
            });
    }

    pub(in crate::desk) fn pick_chat_context_folder(&mut self, chat_id: &str) {
        let own = chat_id.to_owned();
        self.client
            .ask("shell:pickDirectory", vec![], move |desk, chosen| {
                if let Some(path) = chosen
                    .ok()
                    .and_then(|v| v.as_str().map(ToOwned::to_owned))
                    .filter(|s| !s.is_empty())
                {
                    desk.set_chat_context(&own, None, Some(path));
                }
            });
    }

    /// Context menu for binding/switching/clearing a project or local folder on a global chat.
    pub(in crate::desk) fn chat_context_menu(&self, chat_id: &str) -> Vec<Item> {
        let cur_ws = self
            .chats
            .get(chat_id)
            .and_then(|c| c.context_workspace.clone())
            .or_else(|| {
                self.global_chats
                    .get(chat_id)
                    .and_then(|g| g.context_workspace.clone())
            });
        let cur_folder = self
            .chats
            .get(chat_id)
            .and_then(|c| c.context_folder.clone())
            .or_else(|| {
                self.global_chats
                    .get(chat_id)
                    .and_then(|g| g.context_folder.clone())
            });
        let unbound = cur_ws.is_none() && cur_folder.is_none();
        let cid_none = chat_id.to_owned();
        let mut items: Vec<Item> = vec![item(
            self.say("无项目（纯聊天）", "No Project (General Chat)"),
            move |desk| desk.set_chat_context(&cid_none, None, None),
        )
        .symbol("bubble.left")
        .checked(unbound)
        .into()];

        let projects: Vec<_> = self.shown_projects().filter(|p| !p.home).collect();
        if !projects.is_empty() {
            items.push(Item::Line);
            items.push(Item::Heading(self.say("绑定项目", "Attach Project").into()));
            for project in projects {
                let spaces = self
                    .spaces
                    .get(&project.id)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                if spaces.len() <= 1 {
                    let target_ws = spaces.first().map(|s| s.id.clone());
                    let target_folder = target_ws.is_none().then(|| project.path.clone());
                    let is_cur = target_ws.is_some() && cur_ws == target_ws
                        || target_folder.is_some() && cur_folder == target_folder;
                    let cid = chat_id.to_owned();
                    items.push(
                        item(&project.name, move |desk| {
                            desk.set_chat_context(&cid, target_ws.clone(), target_folder.clone());
                        })
                        .symbol(if project.folder {
                            "folder"
                        } else {
                            "shippingbox"
                        })
                        .checked(is_cur)
                        .into(),
                    );
                } else {
                    let sub: Vec<Item> = spaces
                        .iter()
                        .map(|sp| {
                            let ws_id = sp.id.clone();
                            let is_cur = cur_ws.as_deref() == Some(ws_id.as_str());
                            let cid = chat_id.to_owned();
                            let label = if sp.main {
                                format!("{} ({})", sp.name, self.say("主目录", "main"))
                            } else {
                                sp.name.clone()
                            };
                            item(label, move |desk| {
                                desk.set_chat_context(&cid, Some(ws_id.clone()), None);
                            })
                            .checked(is_cur)
                            .into()
                        })
                        .collect();
                    items.push(Item::Group {
                        title: project.name.clone(),
                        items: sub,
                    });
                }
            }
        }

        items.push(Item::Line);
        let cid_pick = chat_id.to_owned();
        items.push(
            item(
                self.say("选择任意本地文件夹…", "Choose Any Folder…"),
                move |desk| desk.pick_chat_context_folder(&cid_pick),
            )
            .symbol("folder.badge.plus")
            .into(),
        );
        if let Some(ws) = cur_ws.as_deref().and_then(|id| self.space(id)) {
            let proj_id = ws.project.clone();
            if self.projects.iter().any(|p| p.id == proj_id && !p.folder) {
                items.push(
                    item(
                        self.say(
                            "为此项目新建分支工作区…",
                            "New Branch Workspace for Project…",
                        ),
                        move |desk| desk.new_workspace(&proj_id, ""),
                    )
                    .symbol("arrow.triangle.branch")
                    .into(),
                );
            }
        }
        items
    }

    pub(in crate::desk) fn rename_global_chat_dialog(&mut self, chat_id: &str) {
        let current = self
            .global_chats
            .get(chat_id)
            .map(|g| g.title.clone())
            .or_else(|| self.chat_names.get(chat_id).cloned())
            .unwrap_or_default();
        let own = chat_id.to_owned();
        let title = self.say("重命名聊天", "Rename Chat");
        let action = self.say("保存", "Save");
        let mut dialog = Dialog::new(title, action, move |desk, typed| {
            let trimmed = typed.trim();
            if !trimmed.is_empty() {
                desk.rename_chat(&own, trimmed);
                if let Some(g) = desk.global_chats.get_mut(&own) {
                    g.title = trimmed.to_owned();
                }
            }
            desk.close_dialog();
        });
        dialog.field = Some((self.say("输入聊天标题", "Enter chat title").into(), current));
        dialog.required = true;
        self.open_dialog(dialog);
    }

    pub(in crate::desk) fn delete_global_chat(&mut self, chat_id: &str) {
        let own = chat_id.to_owned();
        let was_active = self.active_chat.as_deref() == Some(chat_id);
        self.forget_chat(chat_id);
        self.global_chats.remove(chat_id);
        self.chat_names.remove(chat_id);
        self.client.call(
            "agentSession.delete",
            json!({ "sessionId": own }),
            |desk, done| {
                if let Err(error) = done {
                    desk.complain(error);
                }
            },
        );
        if was_active {
            let next = self.listed_global_chats().first().map(|g| g.id.clone());
            if let Some(next_id) = next {
                self.active_chat = Some(next_id);
            } else {
                self.active_chat = None;
                if self.mode == Mode::Chat {
                    self.new_global_chat();
                }
            }
        }
    }

    pub(in crate::desk) fn global_chat_menu(&self, chat_id: &str) -> Vec<Item> {
        let own_rn = chat_id.to_owned();
        let own_del = chat_id.to_owned();
        let mut items: Vec<Item> = vec![item(self.say("重命名…", "Rename…"), move |desk| {
            desk.rename_global_chat_dialog(&own_rn);
        })
        .symbol("pencil")
        .into()];
        let has_turns = self
            .global_chats
            .get(chat_id)
            .is_some_and(|g| g.has_messages)
            || self.chats.get(chat_id).is_some_and(|c| !c.is_empty());
        if has_turns {
            items.extend(self.session_header_extra_menu_items(chat_id));
            items.push(Item::Line);
            let cid_fork = chat_id.to_owned();
            items.push(
                item(
                    self.say("分叉会话（当前目录）", "Fork Session (Current Directory)"),
                    move |desk| desk.fork_chat_session(&cid_fork, None, false),
                )
                .symbol("doc.on.doc")
                .into(),
            );
            if self.can_fork_chat_to_worktree(chat_id) {
                let cid_fork_wt = chat_id.to_owned();
                items.push(
                    item(
                        self.say(
                            "在新 Worktree 中分叉（带入改动）",
                            "Fork in New Worktree (Carry Changes)",
                        ),
                        move |desk| desk.fork_chat_session(&cid_fork_wt, None, true),
                    )
                    .symbol("arrow.triangle.branch")
                    .into(),
                );
            }
        }
        if self.chat_home(chat_id).is_some() {
            let cid_open = chat_id.to_owned();
            items.push(
                item(
                    self.say("在工作区中打开", "Open in Workspace"),
                    move |desk| desk.promote_global_chat_to_workspace(&cid_open, None),
                )
                .symbol("macwindow")
                .into(),
            );
        }
        items.push(Item::Line);
        items.push(Item::Heading(self.say("聊天设置", "Chat Settings").into()));
        items.extend(self.chat_settings_menu());
        if !has_turns {
            items.push(Item::Line);
            items.push(
                item(self.say("删除聊天", "Delete Chat"), move |desk| {
                    desk.delete_global_chat(&own_del);
                })
                .symbol("trash")
                .into(),
            );
        }
        items
    }

    /// Smoothly promotes a standalone global chat into its bound project/folder workspace,
    /// carrying the live agent conversation into a workspace tab (and optionally opening a file).
    pub(in crate::desk) fn promote_global_chat_to_workspace(
        &mut self,
        chat_id: &str,
        open_file: Option<(String, crate::desk::files::Opening)>,
    ) {
        let bound_ws = self
            .chats
            .get(chat_id)
            .and_then(|c| c.context_workspace.clone())
            .or_else(|| {
                self.global_chats
                    .get(chat_id)
                    .and_then(|g| g.context_workspace.clone())
            })
            .filter(|ws| self.space(ws).is_some());
        if let Some(ws) = bound_ws {
            self.finish_promote_chat(chat_id, &ws, open_file);
            return;
        }
        let bound_folder = self
            .chats
            .get(chat_id)
            .and_then(|c| c.context_folder.clone())
            .or_else(|| {
                self.global_chats
                    .get(chat_id)
                    .and_then(|g| g.context_folder.clone())
            })
            .filter(|f| !f.is_empty());
        let Some(folder) = bound_folder else {
            return;
        };
        if let Some(existing) = self.space_at(&folder) {
            self.finish_promote_chat(chat_id, &existing, open_file);
            return;
        }
        let kind = if Path::new(&folder).join(".git").exists() {
            "git"
        } else {
            "folder"
        };
        let cid = chat_id.to_owned();
        let req = json!({ "path": folder, "kind": kind });
        self.client
            .ask("repos:add", vec![req], move |desk, answer| {
                let answer = answer.unwrap_or_else(|e| json!({ "error": e }));
                if let Some(err) = answer["error"].as_str() {
                    return desk.complain(err.to_owned());
                }
                let repo = &answer["repo"];
                let Some(repo_id) = repo["id"].as_str().filter(|s| !s.is_empty()) else {
                    return;
                };
                let repo_path = repo["path"].as_str().unwrap_or(&folder).to_owned();
                let repo_id_owned = repo_id.to_owned();
                desk.folded.remove(repo_id);
                let list_req = json!({ "repoId": repo_id_owned, "executionHostId": "local" });
                desk.client.ask(
                    "worktrees:listDetected",
                    vec![list_req],
                    move |desk, listed| {
                        let fallback_ws = crate::backend::workspace_id(&repo_id_owned, &repo_path);
                        let mut target_ws = fallback_ws;
                        if let Ok(val) = listed {
                            if let Some(all) = val["worktrees"].as_array() {
                                let spaces: Vec<crate::desk::model::Space> = all
                                    .iter()
                                    .filter_map(crate::desk::model::Space::read)
                                    .collect();
                                if let Some(first) =
                                    spaces.iter().find(|it| it.main).or(spaces.first())
                                {
                                    target_ws = first.id.clone();
                                }
                                desk.spaces.insert(repo_id_owned.clone(), spaces);
                            }
                        }
                        desk.finish_promote_chat(&cid, &target_ws, open_file);
                    },
                );
            });
    }

    fn finish_promote_chat(
        &mut self,
        chat_id: &str,
        workspace: &str,
        open_file: Option<(String, crate::desk::files::Opening)>,
    ) {
        let agent = self
            .chats
            .get(chat_id)
            .map(|c| c.agent.clone())
            .or_else(|| self.global_chats.get(chat_id).map(|g| g.agent.clone()))
            .unwrap_or_else(|| "codex".into());
        let cid = chat_id.to_owned();
        let ws = workspace.to_owned();
        let ag = agent.clone();
        self.client.call(
            "agentSession.moveToWorkspace",
            json!({ "sessionId": cid, "workspaceId": ws }),
            move |desk, res| {
                if let Err(err) = res {
                    return desk.complain(err);
                }
                desk.global_chats.remove(&cid);
                if desk.active_chat.as_deref() == Some(cid.as_str()) {
                    desk.active_chat = None;
                }
                if let Some(c) = desk.chats.get_mut(&cid) {
                    c.context_workspace = None;
                    c.context_folder = None;
                }
                desk.chat_of
                    .insert(cid.clone(), (ws.clone(), cid.clone(), ag.clone()));
                desk.enter_workspace(&ws);
                let group = desk.current_group(&ws);
                desk.show_chat(&ws, &cid, &ag, (group, None));
                if let Some((path, opening)) = open_file {
                    desk.open_document(&path, opening);
                }
            },
        );
    }

    fn chat_change_totals(&self, chat_id: &str) -> (usize, usize) {
        let Some(chat) = self.chats.get(chat_id) else {
            return (0, 0);
        };
        let book = chat.book.borrow();
        let mut added = 0usize;
        let mut removed = 0usize;
        for item in &book.journal.items {
            if let super::journal::Body::Turn(turn) = &item.body {
                if let Some(cp) = &turn.checkpoint {
                    for f in &cp.files {
                        added += f.added;
                        removed += f.removed;
                    }
                }
            }
        }
        (added, removed)
    }

    fn ship_chat_menu(&self, chat_id: &str) -> Vec<Item> {
        let bound_ws = self
            .chats
            .get(chat_id)
            .and_then(|c| c.context_workspace.clone())
            .or_else(|| {
                self.global_chats
                    .get(chat_id)
                    .and_then(|g| g.context_workspace.clone())
            })
            .filter(|ws| self.space(ws).is_some());
        let (cid_rev, cid_push) = (chat_id.to_owned(), chat_id.to_owned());
        vec![
            item(
                self.say("查看所有改动", "Review All Changes"),
                move |desk| {
                    if let Some(ws) = bound_ws.clone() {
                        desk.enter_workspace(&ws);
                        desk.look_at_all_changes();
                    } else if desk.chat_home(&cid_rev).is_some() {
                        desk.show_side_page(crate::desk::side::Page::Changes);
                    } else {
                        let msg = desk
                            .say(
                                "请先绑定到项目工作区再查看差异总览",
                                "Bind to a project workspace first to review all changes",
                            )
                            .to_owned();
                        desk.tell(msg, None);
                    }
                },
            )
            .symbol("doc.text.magnifyingglass")
            .into(),
            Item::Line,
            item(
                self.say("一键生成提交并推送", "Generate Commit & Push"),
                move |desk| desk.ship_chat_changes(&cid_push),
            )
            .symbol("arrow.up.circle")
            .into(),
        ]
    }

    fn ship_chat_changes(&mut self, chat_id: &str) {
        let Some(home) = self.chat_home(chat_id).filter(|h| h.git) else {
            let msg = self
                .say(
                    "当前聊天未绑定 Git 仓库",
                    "No Git repository bound to this chat",
                )
                .to_owned();
            return self.complain(msg);
        };
        let progress = self
            .say("正在生成提交说明并推送…", "Generating commit and pushing…")
            .to_owned();
        self.tell(progress, None);

        let status_req = home.of_git(json!({}));
        let home_c = home.clone();
        self.client
            .ask("git:status", vec![status_req], move |desk, ans| {
                let status = match ans {
                    Ok(v) => v,
                    Err(err) => return desk.complain(err),
                };
                if let Some(err) = status["readError"].as_str().filter(|s| !s.is_empty()) {
                    return desk.complain(err.to_owned());
                }
                let paths: Vec<String> = status["entries"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|e| e["path"].as_str().map(ToOwned::to_owned))
                    .collect();
                if paths.is_empty() {
                    let msg = desk
                        .say("工作区没有需要提交的改动", "No changes to commit")
                        .to_owned();
                    return desk.tell(msg, None);
                }

                let gen_req = home_c.of_git(json!({ "whenNothingIsStaged": "all" }));
                let home_g = home_c.clone();
                desk.client.ask(
                    "git:generateCommitMessage",
                    vec![gen_req],
                    move |desk, made| {
                        let made = made.unwrap_or_else(|err| json!({ "error": err }));
                        let Some(message) = made["message"]
                            .as_str()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned)
                        else {
                            let err = made["error"]
                                .as_str()
                                .unwrap_or("无法生成提交说明")
                                .to_owned();
                            return desk.complain(err);
                        };
                        let stage_req = home_g.of_git(json!({ "filePaths": paths }));
                        let home_s = home_g.clone();
                        desk.client
                            .ask("git:bulkStage", vec![stage_req], move |desk, staged| {
                                if let Err(err) = staged {
                                    return desk.complain(err);
                                }
                                let commit_req = home_s.of_git(json!({ "message": message }));
                                let home_p = home_s.clone();
                                desk.client.ask(
                                    "git:commit",
                                    vec![commit_req],
                                    move |desk, committed| {
                                        if let Err(err) = committed {
                                            return desk.complain(err);
                                        }
                                        let push_req =
                                            home_p.of_git(json!({ "forceWithLease": false }));
                                        desk.client.ask(
                                            "git:push",
                                            vec![push_req],
                                            move |desk, pushed| {
                                                if let Err(err) = pushed {
                                                    return desk.complain(err);
                                                }
                                                let ok_msg = desk
                                                    .say("已提交并推送", "Committed and pushed")
                                                    .to_owned();
                                                desk.tell(ok_msg, None);
                                            },
                                        );
                                    },
                                );
                            });
                    },
                );
            });
    }

    /// Standalone ChatGPT/Claude-Desktop-style center surface (`Mode::Chat`).
    pub(in crate::desk) fn global_chat_page(&self) -> Element {
        let theme = &self.theme;
        let Some(chat_id) = self.active_chat.as_deref() else {
            return column([
                words(
                    self.say(
                        "点击左侧「新聊天」开始对话",
                        "Click “New Chat” to start a conversation",
                    ),
                    14.0,
                    theme.muted_foreground,
                ),
                button(
                    theme,
                    self.say("新聊天", "New Chat"),
                    Kind::Primary,
                    on(Desk::new_global_chat),
                ),
            ])
            .gap(12.0)
            .align(Align::Center)
            .justify(Align::Center)
            .background(theme.background);
        };

        let title = self
            .global_chats
            .get(chat_id)
            .map(|g| g.display_title(self.chinese))
            .or_else(|| self.chat_names.get(chat_id).cloned())
            .unwrap_or_else(|| self.say("新聊天", "New Chat").to_owned());
        let ctx_label = self.chat_context_label(chat_id);
        let has_home = self.chat_home(chat_id).is_some();
        let has_turns = self.chats.get(chat_id).is_some_and(|c| !c.is_empty());

        let mut head: Vec<Element> = Vec::new();
        if self.sidebar_hidden {
            let show = on(|desk: &mut Self| desk.sidebar_hidden = false);
            let hint = self.say("显示侧栏", "Show sidebar");
            head.push(row([symbol(theme, "sidebar.left", hint, show)]).pad(
                0.0,
                4.0,
                0.0,
                self.lights(),
            ));
        }
        let cid_rn = chat_id.to_owned();
        head.push(
            row([
                icon("bubble.left.and.bubble.right", 13.0, theme.muted_foreground),
                words(&title, 13.0, theme.foreground).semibold().shrink(),
            ])
            .name("global chat title")
            .hint(self.say("点击重命名", "Click to rename"))
            .gap(6.0)
            .height(26.0)
            .pad_x(8.0)
            .radius(6.0)
            .hover(theme.accent.alpha(0.5))
            .on_click(on(move |desk| desk.rename_global_chat_dialog(&cid_rn))),
        );
        if let Some(ctx) = ctx_label {
            let cid_ctx = chat_id.to_owned();
            head.push(
                row([
                    icon("folder", 11.0, theme.muted_foreground),
                    words(ctx, 11.5, theme.muted_foreground).shrink(),
                ])
                .name("header context chip")
                .gap(4.0)
                .height(22.0)
                .pad_x(7.0)
                .radius(6.0)
                .background(theme.muted.alpha(0.5))
                .hover(theme.accent.alpha(0.7))
                .opens(menu(move |desk| desk.chat_context_menu(&cid_ctx))),
            );
        }
        head.push(space().drags_window());
        if let Some(chat_ref) = self.chats.get(chat_id) {
            head.extend(self.session_overview_pills(chat_ref));
        }
        let is_glide = self.stage.layout == crate::desk::stage::LayoutMode::Glide;
        head.push(
            row([
                icon(
                    if is_glide {
                        "sparkles.rectangle.stack"
                    } else {
                        "rectangle.split.3x1"
                    },
                    11.0,
                    if is_glide {
                        theme.primary
                    } else {
                        theme.muted_foreground
                    },
                ),
                words(
                    if is_glide {
                        self.say("灵动", "Glide")
                    } else {
                        self.say("经典", "Classic")
                    },
                    11.0,
                    if is_glide {
                        theme.primary
                    } else {
                        theme.muted_foreground
                    },
                )
                .medium(),
            ])
            .name("layout mode toggle")
            .hint(self.say(
                "切换经典 / 灵动布局模式（右键顶栏可自定义工具栏）",
                "Toggle Classic / Glide layout mode (right-click titlebar to customize tools)",
            ))
            .gap(4.0)
            .height(22.0)
            .pad_x(7.0)
            .radius(6.0)
            .background_if(is_glide, theme.primary.alpha(0.14))
            .hover(theme.accent.alpha(0.7))
            .on_click(on(Desk::toggle_layout_mode)),
        );
        if self.chat_home(chat_id).is_some_and(|h| h.git) {
            let (add, rem) = self.chat_change_totals(chat_id);
            let mut pill_parts = vec![
                icon("arrow.triangle.pull", 11.0, theme.muted_foreground),
                words(self.say("交付…", "Ship…"), 11.5, theme.foreground).medium(),
            ];
            if add > 0 || rem > 0 {
                pill_parts.push(words(format!("+{add}"), 11.0, theme.success));
                pill_parts.push(words(format!("−{rem}"), 11.0, theme.destructive));
            }
            let cid_ship = chat_id.to_owned();
            head.push(
                row(pill_parts)
                    .name("chat ship menu")
                    .gap(5.0)
                    .height(24.0)
                    .pad_x(8.0)
                    .radius(6.0)
                    .background(theme.muted.alpha(0.55))
                    .hover(theme.accent.alpha(0.75))
                    .opens(menu(move |desk| desk.ship_chat_menu(&cid_ship))),
            );
        }
        if has_home {
            let cid_open = chat_id.to_owned();
            head.push(
                button(
                    theme,
                    self.say("在工作区打开", "Open Workspace"),
                    Kind::Quiet,
                    on(move |desk| desk.promote_global_chat_to_workspace(&cid_open, None)),
                )
                .height(24.0),
            );
        }
        if has_turns {
            let cid_handoff = chat_id.to_owned();
            head.push(symbol(
                theme,
                "arrow.right.arrow.left",
                self.say("交接给智能体", "Hand off to agent"),
                on(move |desk| desk.open_chat_handoff(&cid_handoff)),
            ));
        }
        let cid_menu = chat_id.to_owned();
        head.push(
            row([icon("ellipsis", 13.0, theme.muted_foreground)])
                .name(self.say("更多", "More"))
                .hint(self.say("更多", "More"))
                .justify(Align::Center)
                .size(26.0, 26.0)
                .radius(6.0)
                .hover(theme.accent)
                .opens(menu(move |desk| desk.global_chat_menu(&cid_menu))),
        );
        if has_home && !self.side_is_open() {
            head.push(self.side_button("显示右侧栏", "Show the panel"));
        }

        let top = row(head)
            .key("global chat header")
            .height(HEADER)
            .gap(4.0)
            .pad_x(10.0)
            .drags_window()
            .background(theme.background);

        let across = (self.size.width
            - if self.sidebar_hidden {
                0.0
            } else {
                self.sidebar_width
            }
            - self.side_width())
        .max(320.0);
        let high = (self.size.height - HEADER).max(240.0);
        let body = match self.chats.get(chat_id) {
            Some(chat) => self.chat_surface(chat, (across, high)),
            None => space(),
        };

        column([top, line(theme.border), body.grow()])
            .key(format!("global-chat-view-{chat_id}"))
            .background(theme.background)
    }

    /// Inviting Greeting Starter Home shown inside a fresh global chat.
    pub(super) fn global_chat_beginning(&self, chat: &Chat) -> Element {
        let theme = &self.theme;
        let heading = crate::desk::stage::time_greeting(now(), self.chinese);
        let model_name = {
            let cur = chat.options["current"]["model"]
                .as_str()
                .unwrap_or_default();
            let models = chat.options["models"]
                .as_array()
                .filter(|a| !a.is_empty())
                .map(Vec::as_slice)
                .unwrap_or_else(|| self.known_models(&chat.agent));
            let known = models
                .iter()
                .find(|m| m["id"] == cur || m["resolvedModel"] == cur)
                .or_else(|| models.iter().find(|m| m["isDefault"] == true));
            known
                .and_then(|m| m["label"].as_str())
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| {
                    if cur.is_empty() {
                        agents::name(&chat.agent)
                    } else {
                        cur.to_owned()
                    }
                })
        };
        let subtitle = match self.chat_context_label(&chat.id) {
            Some(ctx) if chat.draft_worktree => {
                if self.chinese {
                    format!("{model_name}  ·  {ctx}  ·  首条消息将在新 Worktree 中隔离执行")
                } else {
                    format!("{model_name}  ·  {ctx}  ·  First message runs in an isolated Worktree")
                }
            }
            Some(ctx) => format!("{model_name}  ·  {ctx}"),
            None => {
                if self.chinese {
                    format!("{model_name}  ·  未绑定项目（可在下方随时切换模型或绑定目录）")
                } else {
                    format!("{model_name}  ·  No project attached (switch models or attach a folder below)")
                }
            }
        };
        let starter_chips: Vec<Element> = crate::desk::stage::starter_templates(self.chinese)
            .into_iter()
            .map(|(sym, label, prompt)| {
                let cid = chat.id.clone();
                let p_txt = prompt.to_owned();
                row([
                    icon(sym, 12.0, theme.primary),
                    words(label, 12.0, theme.foreground).medium(),
                ])
                .name(format!("starter {label}"))
                .gap(6.0)
                .height(30.0)
                .pad_x(12.0)
                .radius(15.0)
                .border(theme.border)
                .background(theme.card)
                .hover(theme.accent)
                .on_click(on(move |desk| {
                    desk.reuse_user_message(&cid, &p_txt, &[]);
                }))
            })
            .collect();
        column([
            agents::sign(theme, &chat.agent, 34.0),
            words(heading, 20.0, theme.foreground).semibold(),
            words(subtitle, 12.5, theme.muted_foreground),
            row(starter_chips)
                .name("starter templates")
                .gap(8.0)
                .wrap()
                .justify(Align::Center)
                .pad(10.0, 20.0, 0.0, 20.0),
        ])
        .gap(8.0)
        .align(Align::Center)
        .justify(Align::Center)
    }
}
