//! What can be done with projects and workspaces, and how the user moves among them.

use gugugaga_kit::menu::Item;
use serde_json::{json, Value};

use super::model::{Project, Space};
use super::parts::*;
use super::settings::Page;
use super::sidebar::Line;
use super::Desk;

/// How many steps back are remembered.
const LONGEST_TRAIL: usize = 50;

/// The workspaces the user went to, one after the other, like the pages of a browser.
#[derive(Default)]
pub struct Trail {
    all: Vec<String>,
    /// How many steps from the end they are now.
    back: usize,
}

impl Trail {
    /// The user went somewhere by themselves, which ends the way forward.
    pub fn go(&mut self, workspace: &str) {
        self.all.truncate(self.all.len() - self.back);
        self.back = 0;
        if self.all.last().is_none_or(|it| it != workspace) {
            self.all.push(workspace.to_owned());
        }
        let extra = self.all.len().saturating_sub(LONGEST_TRAIL);
        self.all.drain(..extra);
    }

    /// Where `by` steps back lead, past those that are gone.
    pub fn walk(&mut self, by: isize, is_there: impl Fn(&str) -> bool) -> Option<String> {
        let (back, workspace) = self.beyond(by, is_there)?;
        let workspace = workspace.to_owned();
        self.back = back;
        Some(workspace)
    }

    /// The same, without going there: how many steps from the end that is, and where.
    pub fn beyond(&self, by: isize, is_there: impl Fn(&str) -> bool) -> Option<(usize, &str)> {
        let mut back = self.back as isize;
        loop {
            back += by;
            let at = usize::try_from(self.all.len() as isize - 1 - back).ok()?;
            let workspace = self.all.get(at).filter(|_| back >= 0)?;
            if is_there(workspace) {
                return Some((back as usize, workspace));
            }
        }
    }
}

impl Desk {
    pub(super) fn current_space(&self) -> Option<&Space> {
        self.space(self.workspace.as_deref()?)
    }

    pub(super) fn space(&self, id: &str) -> Option<&Space> {
        self.spaces.values().flatten().find(|it| it.id == id)
    }

    /// The name of the project a workspace belongs to, or of the group its folder is in.
    pub(super) fn owner_name(&self, space: &Space) -> String {
        let group = space.project.strip_prefix("group:");
        let group = group.and_then(|id| self.groups.iter().find(|it| it.id == id));
        let project = || self.projects.iter().find(|it| it.id == space.project);
        group
            .map(|it| it.name.clone())
            .or_else(|| Some(project()?.name.clone()))
            .unwrap_or_default()
    }

    /// A path the way people write it, with `~` for their own folder.
    pub(super) fn short_path(&self, path: &str) -> String {
        match std::path::Path::new(path).strip_prefix(&self.backend.home) {
            Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => path.to_owned(),
        }
    }

    // ---- moving among them ----

    /// The workspaces in the sidebar, from top to bottom.
    pub(super) fn shown_spaces(&self) -> Vec<String> {
        let lines = self.lines().into_iter();
        let mut all: Vec<String> = lines
            .filter_map(|it| match it {
                Line::Space(row) => Some(row.space.id),
                _ => None,
            })
            .collect();
        all.dedup();
        all
    }

    /// Goes to the first of the workspaces that were looked for.
    pub(super) fn take_first_found(&mut self) {
        if self.inbox.open {
            return self.take_first_entry();
        }
        let found = self.shown_spaces().into_iter().next();
        if let Some(workspace) = found.filter(|_| !self.search.trim().is_empty()) {
            self.end_search();
            self.enter_workspace(&workspace);
        }
    }

    pub(super) fn end_search(&mut self) {
        self.search.clear();
        self.want_keys();
    }

    pub(super) fn step_workspace(&mut self, by: isize) {
        let all = self.shown_spaces();
        let current = all
            .iter()
            .position(|it| Some(it) == self.workspace.as_ref());
        let count = all.len() as isize;
        if count > 0 {
            let at = current.map_or(if by > 0 { 0 } else { -1 }, |it| it as isize + by);
            // Whoever only passes through does not want a terminal in each.
            self.enter_workspace(&all[at.rem_euclid(count) as usize]);
        }
    }

    pub(super) fn pick_workspace(&mut self, at: usize) {
        if let Some(id) = self.shown_spaces().get(at) {
            self.enter_workspace(id);
        }
    }

    pub(super) fn can_walk(&self, by: isize) -> bool {
        let is_there = |id: &str| self.space(id).is_some();
        self.trail.beyond(by, is_there).is_some()
    }

    pub(super) fn walk_back(&mut self, by: isize) {
        let mut trail = std::mem::take(&mut self.trail);
        let is_there = |id: &str| self.space(id).is_some();
        let to = trail.walk(by, is_there);
        if let Some(workspace) = to {
            self.enter_workspace(&workspace);
        }
        // Going there was no step of its own.
        self.trail = trail;
    }

    // ---- projects ----

    pub(super) fn rename_project(&mut self, project: &Project) {
        let id = project.id.clone();
        let mut dialog = Dialog::new(
            self.say("重命名项目", "Rename project"),
            self.say("重命名", "Rename"),
            move |desk, name| {
                desk.close_dialog();
                if !name.trim().is_empty() {
                    let updates = json!({ "displayName": name.trim() });
                    let request = json!({ "repoId": id, "updates": updates });
                    desk.client.tell("repos:update", request);
                }
            },
        );
        dialog.detail = self
            .say(
                "只改显示的名字，文件夹不变。",
                "Only the name shown; the folder keeps its own.",
            )
            .into();
        dialog.field = Some((self.say("名称", "Name").into(), project.name.clone()));
        self.open_dialog(dialog);
    }

    pub(super) fn remove_project(&mut self, project: &Project) {
        let id = project.id.clone();
        let mut dialog = Dialog::new(
            self.say("移除项目？", "Remove this project?"),
            self.say("移除", "Remove"),
            move |desk, _| {
                let request = json!({ "repoId": id });
                desk.client.ask(
                    "repos:remove",
                    vec![request],
                    move |desk, done| match done {
                        Ok(_) => {
                            desk.close_dialog();
                        }
                        Err(error) => desk.dialog_failed(error),
                    },
                );
            },
        );
        dialog.detail = self
            .say(
                "只从咕咕嘎嘎里移除，磁盘上的文件都还在。",
                "Only from GuguGaga. Its files stay on disk.",
            )
            .into();
        dialog.destructive = true;
        self.open_dialog(dialog);
    }

    // ---- workspaces ----

    /// Notifications of a workspace are the only thing this turns off; it is still marked as unread.
    pub(super) fn mute(&mut self, workspace: &str, muted: bool) {
        if muted {
            self.muted.insert(workspace.to_owned());
        } else {
            self.muted.remove(workspace);
        }
        let all: serde_json::Map<_, _> = self
            .muted
            .iter()
            .map(|it| (it.clone(), json!(true)))
            .collect();
        self.client
            .tell("ui:set", json!({ "notificationsMutedByWorktree": all }));
    }

    /// Changes what the user set for a workspace: `displayName`, `isPinned` or `isUnread`.
    pub(super) fn update_space(&self, id: &str, mut updates: Value) {
        if let Some(folder) = id.strip_prefix("folder:") {
            if let Some(all) = updates.as_object_mut() {
                if let Some(name) = all.shift_remove("displayName") {
                    all.insert("name".into(), name);
                }
            }
            let request = json!({ "folderWorkspaceId": folder, "updates": updates });
            // The list comes again by itself.
            return self.client.tell("folderWorkspaces:update", request);
        }
        let project = id.split("::").next().unwrap_or_default().to_owned();
        let is_mark = updates.get("isUnread").is_some();
        let request = json!({ "worktreeId": id, "updates": updates });
        if is_mark {
            // Everyone is told of this one by itself.
            return self.client.tell("worktrees:updateMeta", request);
        }
        self.client
            .ask("worktrees:updateMeta", vec![request], move |desk, done| {
                if let Err(error) = done {
                    desk.complain(error);
                }
                desk.load_spaces(&project);
            });
    }

    pub(super) fn rename_space(&mut self, space: &Space) {
        let id = space.id.clone();
        let mut dialog = Dialog::new(
            self.say("重命名工作区", "Rename workspace"),
            self.say("重命名", "Rename"),
            move |desk, name| {
                desk.close_dialog();
                if !name.trim().is_empty() {
                    desk.update_space(&id, json!({ "displayName": name.trim() }));
                }
            },
        );
        if !space.is_folder() {
            dialog.detail = self
                .say(
                    "只改显示的名字，分支不变。",
                    "Only the name shown; the branch keeps its own.",
                )
                .into();
        }
        dialog.field = Some((self.say("名称", "Name").into(), space.name.clone()));
        self.open_dialog(dialog);
    }

    /// Takes a workspace out of the sidebar. It can be put back from its project's settings.
    fn forget_space(&mut self, space: &Space) {
        let title = if self.chinese {
            format!("把“{}”移出侧栏？", space.name)
        } else {
            format!("Take “{}” out of the sidebar?", space.name)
        };
        let (id, project) = (space.id.clone(), space.project.clone());
        let path = space.path.clone();
        let mut dialog = Dialog::new(&title, self.say("移出", "Take Out"), move |desk, _| {
            desk.put_to_sleep(std::slice::from_ref(&id));
            desk.expect_stranger(&project, &path);
            let request = json!({ "worktreeId": id });
            let project = project.clone();
            let forget = "worktrees:forgetLocal";
            desk.client
                .ask(forget, vec![request], move |desk, done| match done {
                    Ok(_) => {
                        desk.close_dialog();
                        desk.load_spaces(&project);
                    }
                    Err(error) => desk.dialog_failed(error),
                });
        });
        let about = self.say(
            "文件都留着，里面的终端会停下。想放回来，去这个项目的设置。",
            "Its files stay, and its terminals stop. Put it back in the settings of its project.",
        );
        dialog.detail = about.into();
        if self.is_at_work(&space.id) {
            let said = self.say(
                "里面的 Agent 还在干活，也会停下。",
                "An agent is still at work in there, and stops too.",
            );
            dialog.detail = format!("{about}\n{said}");
        }
        self.open_dialog(dialog);
    }

    pub(super) fn edit_current_details(&mut self) {
        if let Some(space) = self.current_space().cloned() {
            self.edit_details(&space);
        }
    }

    pub(super) fn rename_current_space(&mut self) {
        if let Some(space) = self.current_space().cloned() {
            self.rename_space(&space);
        }
    }

    /// Other programs that a folder can be opened in.
    fn open_with_menu(&self, folder: &str) -> Vec<Item> {
        let programs = self.programs().into_iter().map(|(name, command)| {
            let folder = folder.to_owned();
            let open = item(name, move |desk| {
                let request = vec![json!(folder), json!(command)];
                let open = "shell:openInExternalEditor";
                desk.client.ask(open, request, |desk, opened| {
                    if let Err(error) = opened {
                        desk.complain(error);
                    }
                });
            });
            open.into()
        });
        let mut items: Vec<Item> = programs.collect();
        let more = item(self.say("添加程序…", "Add a Program…"), |desk| {
            desk.open_settings(Page::General)
        });
        items.extend([Item::Line, more.into()]);
        items
    }

    /// Ways to a name that says what is done in a workspace.
    fn naming_menu(&self, space: &Space) -> Vec<Item> {
        let id = space.id.clone();
        let title = self.say("按工作内容起名", "Name It After Its Work");
        let name = item(title, move |desk| {
            let request = json!({ "worktreeId": id });
            let name = "worktrees:retryBranchAutoRename";
            desk.client.ask(name, vec![request], |desk, done| {
                let outcome = done.map(|it| it["outcome"].clone());
                let said = match outcome.as_ref().map(|it| it["reason"].as_str()) {
                    Ok(Some("first-message-unavailable")) => desk.say(
                        "里面还没有和 Agent 说过话，不知道叫什么",
                        "No agent was told anything in there, so there is nothing to go by",
                    ),
                    Ok(Some("no-distinct-name")) => {
                        desk.say("现在的名字就很合适", "Its name fits already")
                    }
                    Ok(Some(_)) => desk.say("这个工作区不能改名", "This one cannot be renamed"),
                    // The reason comes with the list of workspaces.
                    _ => return,
                };
                desk.tell(said.into(), None);
            });
        });
        let mut items: Vec<Item> = vec![name.symbol("wand.and.stars").into()];
        if space.nameless.is_some() {
            let id = space.id.clone();
            let title = self.say("不用再起名了", "Leave Its Name Alone");
            let leave = item(title, move |desk| {
                let request = json!({ "worktreeId": id });
                desk.client
                    .tell("worktrees:dismissBranchAutoRename", request);
            });
            items.push(leave.into());
        }
        items
    }

    pub(super) fn space_menu(&self, space: &Space) -> Vec<Item> {
        let own = || space.clone();
        let muted = self.muted.contains(&space.id);
        let (ws_chat, ws_term) = (space.id.clone(), space.id.clone());
        let (rename, edit, pin, unread, mute) = (own(), own(), own(), own(), own());
        let (reveal, copied, branch, delete) = (own(), own(), own(), own());
        let mut items: Vec<Item> = vec![
            item(self.say("新建会话", "New Session"), move |desk| {
                desk.new_workspace_session(&ws_chat, None);
            })
            .symbol("square.and.pencil")
            .into(),
            item(self.say("新建终端", "New Terminal"), move |desk| {
                desk.enter_workspace(&ws_term);
                desk.new_terminal();
            })
            .symbol("terminal")
            .into(),
            Item::Line,
            item(self.say("重命名…", "Rename…"), move |desk| {
                desk.rename_space(&rename)
            })
            .symbol("pencil")
            .into(),
            item(self.say("编辑详情…", "Edit Details…"), move |desk| {
                desk.edit_details(&edit)
            })
            .symbol("note.text")
            .into(),
            self.status_menu(&[space]),
            item(
                if space.pinned {
                    self.say("取消置顶", "Unpin")
                } else {
                    self.say("置顶", "Pin")
                },
                move |desk| desk.update_space(&pin.id, json!({ "isPinned": !pin.pinned })),
            )
            .symbol("pin")
            .into(),
            item(
                if space.unread {
                    self.say("标为已读", "Mark as Read")
                } else {
                    self.say("标为未读", "Mark as Unread")
                },
                move |desk| desk.update_space(&unread.id, json!({ "isUnread": !unread.unread })),
            )
            .symbol("circle.badge")
            .into(),
            item(self.say("静音通知", "Mute Notifications"), move |desk| {
                desk.mute(&mute.id, !muted)
            })
            .symbol("bell.slash")
            .checked(muted)
            .into(),
            self.sleep_items(space),
            Item::Line,
            Item::Group {
                title: self.say("打开方式", "Open With").into(),
                items: self.open_with_menu(&space.path),
            },
            item(
                self.say("在访达中显示", "Reveal in Finder"),
                move |desk| {
                    desk.client
                        .tell("shell:openInFileManager", json!(reveal.path));
                },
            )
            .symbol("folder")
            .into(),
            item(self.say("复制路径", "Copy Path"), move |_| {
                gugugaga_kit::clipboard::write(&copied.path)
            })
            .symbol("doc.on.doc")
            .into(),
        ];
        if !space.branch.is_empty() {
            items.push(
                item(self.say("复制分支名", "Copy Branch Name"), move |_| {
                    gugugaga_kit::clipboard::write(&branch.branch)
                })
                .into(),
            );
        }
        let in_git = !space.is_folder() && self.home_of(&space.id).is_some_and(|it| it.git);
        if in_git && !space.main {
            items.push(self.family_menu(space));
        }
        if !space.main && !space.is_folder() {
            items.extend(self.naming_menu(space));
        }
        if self.can_delete(space) {
            items.push(Item::Line);
            if !space.is_folder() {
                let own = own();
                let title = self.say("移出侧栏…", "Take Out of the Sidebar…");
                let forget = item(title, move |desk| desk.forget_space(&own));
                items.push(forget.symbol("eye.slash").into());
            }
            let below = self.descendants(&space.id);
            items.push(
                item(self.say("删除…", "Delete…"), move |desk| {
                    desk.delete_space(&delete)
                })
                .symbol("trash")
                .into(),
            );
            if !below.is_empty() {
                let title = if self.chinese {
                    format!("连同 {} 个下级一起删除…", below.len())
                } else {
                    format!("Delete With Its {} Children…", below.len())
                };
                let all = [space.id.clone()].into_iter().chain(below);
                let all: Vec<String> = all.collect();
                let act = item(title, move |desk| desk.delete_spaces(&all));
                items.push(act.symbol("trash").into());
            }
        }
        items
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walks_back_and_forward() {
        let mut trail = Trail::default();
        for workspace in ["a", "b", "b", "gone", "c"] {
            trail.go(workspace);
        }
        let there = |it: &str| it != "gone";
        assert_eq!(trail.walk(1, there).as_deref(), Some("b"));
        assert_eq!(trail.walk(1, there).as_deref(), Some("a"));
        assert_eq!(trail.walk(1, there), None);
        assert_eq!(trail.walk(-1, there).as_deref(), Some("b"));
        trail.go("d");
        assert_eq!(trail.walk(-1, there), None);
        assert_eq!(trail.walk(1, there).as_deref(), Some("b"));
        assert_eq!(trail.walk(-1, there).as_deref(), Some("d"));
    }
}
