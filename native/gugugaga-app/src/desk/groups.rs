//! How projects come to the sidebar, and the groups they are kept in.

use gugugaga_kit::menu::Item;
use serde_json::{json, Value};

use super::drag::Load;
use super::model::{folder_project, Group, Project};
use super::order::Slot;
use super::parts::*;
use super::Desk;
use crate::backend::new_id;

impl Desk {
    // ---- projects ----

    /// The ways a project gets here.
    pub(super) fn add_menu(&self) -> Vec<Item> {
        vec![
            item(self.say("打开文件夹…", "Open Folder…"), Self::add_project)
                .symbol("folder")
                .into(),
            item(
                self.say("克隆仓库…", "Clone Repository…"),
                Self::clone_project,
            )
            .symbol("square.and.arrow.down.on.square")
            .into(),
            item(
                self.say("新建空项目…", "New Empty Project…"),
                Self::create_project,
            )
            .symbol("shippingbox")
            .into(),
            Item::Line,
            item(self.say("新建分组…", "New Group…"), |desk| {
                desk.new_group(None)
            })
            .symbol("folder.badge.plus")
            .into(),
        ]
    }

    pub(super) fn add_project(&mut self) {
        self.client.ask(
            "shell:pickDirectory",
            vec![json!({ "multiple": true })],
            |desk, chosen| match chosen {
                Ok(paths) => {
                    let paths = paths.as_array().into_iter().flatten();
                    let paths = paths.filter_map(|it| it.as_str().map(ToOwned::to_owned));
                    desk.add_several(paths.collect());
                }
                Err(error) => desk.complain(error),
            },
        );
    }

    /// Adds what was let go over the sidebar.
    pub(super) fn add_folders(&mut self, paths: Vec<String>) {
        let is_folder = |it: &String| std::path::Path::new(it).is_dir();
        let folders: Vec<String> = paths.into_iter().filter(is_folder).collect();
        if folders.is_empty() {
            let said = self.say(
                "只能把文件夹拖到这里，它会成为一个项目",
                "Only folders can go here, where they become projects",
            );
            return self.complain(said);
        }
        self.add_several(folders);
    }

    /// Nobody can be asked about each of several folders. Those that are no repositories stay out.
    fn add_several(&mut self, mut paths: Vec<String>) {
        if paths.len() < 2 {
            return paths.pop().into_iter().for_each(|it| self.add_folder(it));
        }
        self.aside(
            move |backend| {
                let mut refused = Vec::new();
                let mut last = Value::Null;
                for path in paths {
                    let request = json!({ "path": path, "kind": "git" });
                    match backend.request("repos:add", request) {
                        Ok(mut answer) if answer["error"].is_null() => last = answer["repo"].take(),
                        _ => refused.push(path),
                    }
                }
                (last, refused)
            },
            |desk, (last, refused)| {
                desk.project_added(&last);
                if !refused.is_empty() {
                    let names: Vec<String> = refused.iter().map(|it| desk.short_path(it)).collect();
                    let said = desk.say(
                        "这些不是 Git 仓库，没有添加。要加的话一次选一个：",
                        "These are no Git repositories, and were not added. Choose them one at a time:",
                    );
                    desk.complain(format!("{said}\n{}", names.join("\n")));
                }
            },
        );
    }

    /// Adds a repository. A folder that is none may hold some, or be wanted as it is.
    pub(super) fn add_folder(&mut self, path: String) {
        let request = json!({ "path": path, "kind": "git" });
        self.client
            .ask("repos:add", vec![request], move |desk, answer| {
                let answer = answer.unwrap_or_else(|error| json!({ "error": error }));
                match answer["error"].as_str() {
                    None => desk.project_added(&answer["repo"]),
                    Some(error) => desk.look_inside(path, error.to_owned()),
                }
            });
    }

    /// Shows a project as soon as its workspaces are known. That can take a moment, so whatever the
    /// user has opened since stays open.
    pub(super) fn project_added(&mut self, project: &Value) {
        if let Some(id) = project["id"].as_str() {
            self.folded.remove(id);
            self.expected = Some(id.to_owned());
            self.load_spaces(id);
        }
    }

    pub(super) fn offer_plain_folder(&mut self, path: String, error: &str) {
        let mut dialog = Dialog::new(
            self.say("当作普通文件夹添加？", "Add it as a plain folder?"),
            self.say("添加", "Add"),
            move |desk, _| desk.add_plain_folder(&path),
        );
        dialog.detail = format!(
            "{} {error}",
            self.say(
                "这里不是 Git 仓库，没有分支和差异功能。",
                "It is not a Git repository, so it has no branches or changes.",
            )
        );
        self.open_dialog(dialog);
    }

    pub(super) fn add_plain_folder(&mut self, path: &str) {
        let request = json!({ "path": path, "kind": "folder" });
        self.client.ask("repos:add", vec![request], |desk, answer| {
            let answer = answer.unwrap_or_else(|error| json!({ "error": error }));
            match answer["error"].as_str() {
                None => {
                    if desk.dialog.as_ref().is_some_and(|it| it.busy) {
                        desk.close_dialog();
                    }
                    desk.project_added(&answer["repo"]);
                }
                Some(error) => desk.dialog_failed(error.to_owned()),
            }
        });
    }

    // ---- groups ----

    /// Makes a group, and moves a project there if one is given.
    pub(super) fn new_group(&mut self, project: Option<&str>) {
        let project = project.map(ToOwned::to_owned);
        let mut dialog = Dialog::new(
            self.say("新建分组", "New group"),
            self.say("新建", "Create"),
            move |desk, name| {
                let project = project.clone();
                let request = json!({ "name": name.trim() });
                desk.client.ask(
                    "projectGroups:create",
                    vec![request],
                    move |desk, made| match made {
                        Ok(group) => {
                            desk.uncover();
                            if let Some(project) = &project {
                                desk.move_to_group(project, group["id"].as_str());
                            }
                        }
                        Err(error) => desk.dialog_failed(error),
                    },
                );
            },
        );
        dialog.field = Some((self.say("名称", "Name").into(), String::new()));
        dialog.required = true;
        self.open_dialog(dialog);
    }

    /// Puts a project at the end of a group, or of those in none.
    pub(super) fn move_to_group(&mut self, project: &str, group: Option<&str>) {
        let end = Slot {
            group: group.map(Into::into),
            at: usize::MAX,
        };
        self.put_in_order(&Load::Project(project.to_owned()), &end);
    }

    pub(super) fn fold_group(&mut self, id: &str, folded: bool) {
        for group in self.groups.iter_mut().filter(|it| it.id == id) {
            group.folded = folded;
        }
        self.update_group(id, json!({ "isCollapsed": folded }));
    }

    pub(super) fn update_group(&self, id: &str, updates: Value) {
        let request = json!({ "groupId": id, "updates": updates });
        self.client.tell("projectGroups:update", request);
    }

    pub(super) fn fold_project(&mut self, id: &str, folded: bool) {
        if folded {
            self.folded.insert(id.to_owned());
        } else {
            self.folded.remove(id);
        }
        self.remember();
    }

    /// Folds all projects, or unfolds them when they all are.
    pub(super) fn fold_everything(&mut self) {
        let mut all: Vec<String> = self.projects.iter().map(|it| it.id.clone()).collect();
        let sections = self.section_keys();
        if !sections.is_empty() {
            all = sections;
        }
        if all.iter().all(|it| self.folded.contains(it)) {
            self.folded.retain(|it| !all.contains(it));
        } else {
            self.folded.extend(all);
        }
        self.remember();
    }

    fn rename_group(&mut self, group: &Group) {
        let id = group.id.clone();
        let mut dialog = Dialog::new(
            self.say("重命名分组", "Rename group"),
            self.say("重命名", "Rename"),
            move |desk, name| {
                desk.close_dialog();
                if !name.trim().is_empty() {
                    desk.update_group(&id, json!({ "name": name.trim() }));
                }
            },
        );
        dialog.field = Some((self.say("名称", "Name").into(), group.name.clone()));
        self.open_dialog(dialog);
    }

    fn delete_group(&mut self, group: &Group) {
        let id = group.id.clone();
        let mut dialog = Dialog::new(
            self.say("删除分组？", "Delete this group?"),
            self.say("删除", "Delete"),
            move |desk, _| {
                desk.close_dialog();
                desk.client
                    .tell("projectGroups:delete", json!({ "groupId": id }));
            },
        );
        let folders = self.spaces.get(&folder_project(&group.id));
        let folders = folders.map_or(0, Vec::len);
        dialog.detail = self
            .say(
                "里面的项目会移到分组外面，磁盘上的文件都还在。",
                "Its projects stay, outside of any group. All files stay on disk.",
            )
            .into();
        if folders > 0 {
            dialog.detail.push_str(&if self.chinese {
                format!("它的 {folders} 个文件夹工作区会关掉。")
            } else {
                format!(" Its {folders} folder workspaces will be closed.")
            });
        }
        dialog.destructive = true;
        self.open_dialog(dialog);
    }

    /// Adds the repositories that have come to a group's folder since it was made.
    fn rescan_group(&mut self, group: &Group) {
        let Some(path) = group.path.clone() else {
            return;
        };
        let scan = new_id();
        let request = json!({ "path": path, "scanId": scan });
        let name = group.name.clone();
        self.client.ask(
            "projectGroups:scanNested",
            vec![request],
            move |desk, found| {
                let found = found.unwrap_or_default();
                let paths: Vec<Value> = found["repos"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|it| it["path"].clone())
                    .collect();
                let request = json!({
                    "parentPath": path, "mode": "group", "groupName": name, "projectPaths": paths,
                    "scanId": scan,
                });
                desk.client
                    .ask("projectGroups:importNested", vec![request], |desk, done| {
                        if let Err(error) = done {
                            desk.complain(error);
                        }
                    });
            },
        );
    }

    pub(super) fn group_menu(&self, group: &Group) -> Vec<Item> {
        let own = || group.clone();
        let (create, rename, scan, delete) = (own(), own(), own(), own());
        let mut items: Vec<Item> = vec![item(
            self.say("新建文件夹工作区…", "New Folder Workspace…"),
            move |desk| desk.new_workspace(&folder_project(&create.id), ""),
        )
        .symbol("plus")
        .into()];
        if group.scanned && group.path.is_some() {
            items.push(
                item(
                    self.say("重新扫描仓库", "Look for New Repositories"),
                    move |desk| desk.rescan_group(&scan),
                )
                .symbol("arrow.clockwise")
                .into(),
            );
        }
        items.extend([
            item(self.say("重命名…", "Rename…"), move |desk| {
                desk.rename_group(&rename)
            })
            .symbol("pencil")
            .into(),
            Item::Line,
            item(self.say("删除分组…", "Delete Group…"), move |desk| {
                desk.delete_group(&delete)
            })
            .symbol("trash")
            .into(),
        ]);
        items
    }

    /// Where a project can go: another group, a new one, or outside of all.
    pub(super) fn group_choices(&self, project: &Project) -> Item {
        let mut items: Vec<Item> = self
            .groups
            .iter()
            .map(|group| {
                let (id, own) = (group.id.clone(), project.id.clone());
                item(&group.name, move |desk| desk.move_to_group(&own, Some(&id)))
                    .checked(project.group.as_ref() == Some(&group.id))
                    .into()
            })
            .collect();
        if !items.is_empty() {
            items.push(Item::Line);
        }
        let own = project.id.clone();
        items.push(
            item(self.say("新建分组…", "New Group…"), move |desk| {
                desk.new_group(Some(&own));
            })
            .symbol("folder.badge.plus")
            .into(),
        );
        if project.group.is_some() {
            let own = project.id.clone();
            items.push(
                item(self.say("移出分组", "Out of the Group"), move |desk| {
                    desk.move_to_group(&own, None);
                })
                .symbol("arrow.up.left")
                .into(),
            );
        }
        Item::Group {
            title: self.say("移到分组", "Move to Group").into(),
            items,
        }
    }
}
