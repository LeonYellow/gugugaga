//! Workspaces that belong together: those made from another one and shown below it, and several that
//! the user picked.

use gugugaga_kit::element::*;
use gugugaga_kit::menu::Item;
use serde_json::{json, Value};
use std::collections::HashSet;

use super::agents::Work;
use super::model::Space;
use super::parts::*;
use super::Desk;

/// How long a line stands out that somebody looked for.
const SOUGHT: std::time::Duration = std::time::Duration::from_millis(1500);

impl Desk {
    /// Everything below a workspace, however deep.
    pub(super) fn descendants(&self, id: &str) -> Vec<String> {
        let mut all: Vec<String> = Vec::new();
        let mut at = vec![id.to_owned()];
        while let Some(parent) = at.pop() {
            let spaces = self.spaces.values().flatten();
            let children = spaces.filter(|it| it.parent.as_ref() == Some(&parent) && !it.main);
            for child in children {
                // Somebody may have made two of them each other's parents.
                if child.id != id && !all.contains(&child.id) {
                    all.push(child.id.clone());
                    at.push(child.id.clone());
                }
            }
        }
        all
    }

    pub(super) fn put_below(&self, id: &str, parent: Option<&str>) {
        let request = match parent {
            Some(parent) => json!({ "worktreeId": id, "parentWorktreeId": parent }),
            None => json!({ "worktreeId": id, "noParent": true }),
        };
        self.client.tell("worktrees:updateLineage", request);
    }

    /// Where a workspace comes from, and what is made from it.
    pub(super) fn family_menu(&self, space: &Space) -> Item {
        let (id, project) = (space.id.clone(), space.project.clone());
        let title = self.say("新建下级工作区…", "New Child Workspace…");
        let new = item(title, move |desk| desk.new_workspace_below(&project, &id));
        let mut items: Vec<Item> = vec![new.symbol("plus").into()];
        let below: HashSet<String> = self.descendants(&space.id).into_iter().collect();
        let others = self.spaces.get(&space.project).into_iter().flatten();
        let others = others.filter(|it| {
            !it.main
                && it.id != space.id
                && !below.contains(&it.id)
                && space.parent.as_ref() != Some(&it.id)
        });
        let mut others: Vec<&Space> = others.collect();
        others.sort_by_key(|it| self.order.iter().position(|id| *id == it.id));
        let choices = others.into_iter().map(|it| {
            let (id, parent) = (space.id.clone(), it.id.clone());
            let put = item(&it.name, move |desk| desk.put_below(&id, Some(&parent)));
            put.into()
        });
        let choices: Vec<Item> = choices.collect();
        if !choices.is_empty() {
            items.push(Item::Group {
                title: self.say("放到它下面", "Put It Below").into(),
                items: choices,
            });
        }
        if let Some(parent) = space.parent.clone().filter(|it| self.space(it).is_some()) {
            let title = self.say("打开上级工作区", "Open Its Parent");
            let open = item(title, move |desk| desk.go_to(&parent));
            let id = space.id.clone();
            let title = self.say("移出上级工作区", "Take It Out of Its Parent");
            let leave = item(title, move |desk| desk.put_below(&id, None));
            items.extend([
                open.symbol("arrow.up").into(),
                leave.symbol("arrow.up.left").into(),
            ]);
        }
        Item::Group {
            title: self.say("上级和下级", "Parent and Children").into(),
            items,
        }
    }

    pub(super) fn toggle_children(&mut self) {
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        if !self.descendants(&workspace).is_empty() {
            self.fold(&super::sidebar::family(&workspace));
        }
    }

    /// Brings the current workspace into sight, whatever it is folded away in.
    pub(super) fn reveal_current(&mut self) {
        let Some(space) = self.current_space().cloned() else {
            return;
        };
        self.sidebar_hidden = false;
        self.inbox.open = false;
        self.search.clear();
        self.folded.remove(&space.project);
        let section = self.section_of(&space);
        self.folded.remove(&section);
        let mut parent = space.parent.clone();
        let mut known = HashSet::new();
        while let Some(id) = parent.filter(|it| known.insert(it.clone())) {
            self.folded.remove(&super::sidebar::family(&id));
            parent = self.space(&id).and_then(|it| it.parent.clone());
        }
        let project = self.projects.iter().find(|it| it.id == space.project);
        let own = project.and_then(|it| it.group.clone());
        let group = own.or_else(|| space.project.strip_prefix("group:").map(Into::into));
        self.unfold_groups(group);
        self.sought = None;
        self.revealed += 1;
        self.remember();
    }

    /// Unfolds a group and all it is in.
    fn unfold_groups(&mut self, group: Option<String>) {
        let (mut group, mut known) = (group, HashSet::new());
        while let Some(id) = group.filter(|it| known.insert(it.clone())) {
            if self.groups.iter().any(|it| it.id == id && it.folded) {
                self.fold_group(&id, false);
            }
            let next = self.groups.iter().find(|it| it.id == id);
            group = next.and_then(|it| it.parent.clone());
        }
    }

    /// Brings a project into sight. Where the sidebar does not list projects, its own checkout comes up.
    pub(super) fn reveal_project(&mut self, id: &str) {
        let Some(project) = self.projects.iter().find(|it| it.id == id).cloned() else {
            return;
        };
        if self.choices.grouping != super::sidebar::choices::Grouping::Project {
            let spaces = self.spaces.get(id).into_iter().flatten();
            let first = spaces.clone().find(|it| it.main).or(spaces.clone().next());
            if let Some(first) = first.map(|it| it.id.clone()) {
                self.go_to(&first);
            }
            return;
        }
        self.unfold_groups(project.group);
        self.seek_line(format!("project-{id}"));
    }

    pub(super) fn reveal_group(&mut self, id: &str) {
        self.unfold_groups(Some(id.to_owned()));
        self.seek_line(format!("group-{id}"));
    }

    /// Brings a line of the sidebar into sight, where it stands out for a moment.
    fn seek_line(&mut self, key: String) {
        if self.mode == super::Mode::Settings {
            self.leave_settings();
        }
        (self.sidebar_hidden, self.inbox.open) = (false, false);
        self.search.clear();
        self.sought = Some(key.clone());
        self.revealed += 1;
        self.remember();
        self.later(SOUGHT, move |desk| {
            if desk.sought.as_ref() == Some(&key) {
                desk.sought = None;
            } else {
                desk.unchanged = true;
            }
        });
    }

    // ---- putting them to sleep ----

    pub(super) fn is_at_work(&self, workspace: &str) -> bool {
        matches!(self.work_in(workspace), Some(Work::Working | Work::Waiting))
    }

    /// Whether anything in there can be stopped.
    fn is_awake(&self, workspace: &str) -> bool {
        !self.is_idle(workspace) && !self.sleeps(workspace)
    }

    /// Stops everything in some workspaces until somebody looks at them again.
    pub(super) fn sleep_spaces(&mut self, ids: Vec<String>) {
        let at_work = ids.iter().filter(|it| self.is_at_work(it)).count();
        if at_work == 0 {
            return self.put_to_sleep(&ids);
        }
        let title = match (ids.len(), self.chinese) {
            (1, true) => "里面的 Agent 还在干活，仍然休眠？".to_owned(),
            (1, false) => "An agent is still at work in there. Put it to sleep?".to_owned(),
            (_, true) => format!("有 {at_work} 个工作区里的 Agent 还在干活，仍然休眠？"),
            (_, false) => {
                format!("Agents are still at work in {at_work} of them. Put them to sleep?")
            }
        };
        let mut dialog = Dialog::new(&title, self.say("休眠", "Sleep"), move |desk, _| {
            desk.close_dialog();
            desk.put_to_sleep(&ids);
        });
        let about = self.say(
            "它会马上停下。再点开这个工作区时，接着原来的对话。",
            "It stops right away, and goes on with its conversation when you open the workspace again.",
        );
        dialog.detail = about.into();
        self.open_dialog(dialog);
    }

    pub(super) fn put_to_sleep(&mut self, ids: &[String]) {
        if ids.iter().any(|it| self.workspace.as_ref() == Some(it)) {
            // What is in sight wakes up again.
            self.workspace = None;
        }
        let targets: Vec<Value> = ids.iter().map(|it| json!({ "worktreeId": it })).collect();
        self.client
            .tell("worktrees:sleep", json!({ "targets": targets }));
        self.picks.clear();
    }

    pub(super) fn sleep_current_space(&mut self) {
        if self.picks.any {
            return self.sleep_spaces(self.picks.all().to_vec());
        }
        if let Some(workspace) = self.workspace.clone() {
            self.sleep_spaces(vec![workspace]);
        }
    }

    /// Ways to put a workspace to sleep, alone or with all below it.
    pub(super) fn sleep_items(&self, space: &Space) -> Item {
        let id = space.id.clone();
        let below = self.descendants(&id);
        let title = self.say("休眠", "Sleep");
        if below.is_empty() {
            let sleep = item(title, move |desk| desk.sleep_spaces(vec![id.clone()]));
            return sleep.symbol("moon").into();
        }
        let with = if self.chinese {
            format!("连同 {} 个下级", below.len())
        } else {
            format!("With Its {} Children", below.len())
        };
        let own = id.clone();
        let alone = item(self.say("只有它", "Only This One"), move |desk| {
            desk.sleep_spaces(vec![own.clone()]);
        });
        let all: Vec<String> = [id].into_iter().chain(below).collect();
        let all = item(with, move |desk| desk.sleep_spaces(all.clone()));
        Item::Group {
            title: title.into(),
            items: vec![alone.into(), all.into()],
        }
    }

    // ---- several at once ----

    /// Somebody clicked a workspace: to go there, or to pick it.
    pub(super) fn click_space(&mut self, id: &str, click: Click) {
        self.leave_peek();
        let shown = self.shown_spaces();
        let now = self.workspace.clone();
        if !self.picks.take(click, id, &shown, now.as_deref()) {
            self.go_to(id);
        }
    }

    /// What can be done with a workspace, or with all that are picked if it is one of them.
    pub(super) fn menu_of(&self, space: &Space) -> Vec<Item> {
        super::enter(Self::leave_peek);
        if self.picks.has(&space.id) && self.picks.all().len() > 1 {
            return self.batch_menu();
        }
        super::enter(|desk| desk.picks.clear());
        self.space_menu(space)
    }

    fn picked(&self) -> Vec<&Space> {
        let all = self.picks.all().iter();
        all.filter_map(|it| self.space(it)).collect()
    }

    fn batch_menu(&self) -> Vec<Item> {
        let picked = self.picked();
        let ids = |of: &dyn Fn(&Space) -> bool| -> Vec<String> {
            let some = picked.iter().filter(|it| of(it));
            some.map(|it| it.id.clone()).collect()
        };
        let count = |many: usize, chinese: &str, english: &str| {
            let said = if self.chinese { chinese } else { english };
            said.replace("{}", &many.to_string())
        };
        let change = |title: String, sign: &str, ids: Vec<String>, updates: Value| {
            let act = item(title, move |desk| {
                for id in &ids {
                    desk.update_space(id, updates.clone());
                }
                desk.picks.clear();
            });
            Item::from(act.symbol(sign))
        };
        let mut items = vec![
            Item::Heading(count(picked.len(), "已选 {} 个工作区", "{} Workspaces")),
            self.status_menu(&picked),
        ];
        let unread = ids(&|it| it.unread);
        if !unread.is_empty() {
            let title = count(unread.len(), "把 {} 个标为已读", "Mark {} as Read");
            let read = json!({ "isUnread": false });
            items.push(change(title, "circle.badge", unread, read));
        }
        let loose = ids(&|it| !it.pinned);
        items.push(if loose.is_empty() {
            let all = ids(&|_| true);
            let title = count(all.len(), "取消置顶 {} 个", "Unpin {}");
            change(title, "pin.slash", all, json!({ "isPinned": false }))
        } else {
            let title = count(loose.len(), "置顶 {} 个", "Pin {}");
            change(title, "pin", loose, json!({ "isPinned": true }))
        });
        let children = ids(&|it| it.parent.is_some());
        if !children.is_empty() {
            let title = count(
                children.len(),
                "把 {} 个移出上级",
                "Take {} Out of Their Parents",
            );
            let act = item(title, move |desk| {
                for id in &children {
                    desk.put_below(id, None);
                }
                desk.picks.clear();
            });
            items.push(act.symbol("arrow.up.left").into());
        }
        items.push(Item::Line);
        let awake = ids(&|it| self.is_awake(&it.id));
        let title = count(awake.len(), "休眠 {} 个", "Put {} to Sleep");
        let some = !awake.is_empty();
        let sleep = item(title, move |desk| desk.sleep_spaces(awake.clone()));
        items.push(sleep.symbol("moon").enabled(some).into());
        let gone = ids(&|it| self.can_delete(it) && !it.is_folder());
        let title = count(gone.len(), "删除 {} 个…", "Delete {}…");
        let some = !gone.is_empty();
        let delete = item(title, move |desk| desk.delete_spaces(&gone));
        items.push(delete.symbol("trash").enabled(some).into());
        items
    }

    /// Says that several are picked, and what can be done with them.
    pub(super) fn picks_bar(&self) -> Option<Element> {
        if !self.picks.any {
            return None;
        }
        let theme = &self.theme;
        let count = self.picks.all().len();
        let told = if self.chinese {
            format!("已选 {count} 个")
        } else {
            format!("{count} picked")
        };
        let ids = self.picks.all().to_vec();
        let (sleep, delete) = (ids.clone(), ids);
        let bar = row([
            words(told, 12.0, theme.foreground).medium().grow(),
            symbol(
                theme,
                "moon",
                self.say("休眠所选", "Put Them to Sleep"),
                on(move |desk| desk.sleep_spaces(sleep.clone())),
            ),
            symbol(
                theme,
                "trash",
                self.say("删除所选…", "Delete Them…"),
                on(move |desk| desk.delete_spaces(&delete)),
            ),
            row([icon("ellipsis", 15.0, theme.muted_foreground)])
                .name("more for picked")
                .hint(self.say("更多", "More"))
                .justify(Align::Center)
                .size(26.0, 26.0)
                .radius(6.0)
                .hover(theme.accent)
                .opens(menu(Self::batch_menu)),
            symbol(
                theme,
                "xmark",
                self.say("取消选择", "Pick None"),
                on(|desk| desk.picks.clear()),
            ),
        ]);
        let bar = bar
            .name("picked workspaces")
            .gap(2.0)
            .grow()
            .height(34.0)
            .pad(0.0, 4.0, 0.0, 10.0)
            .radius(8.0)
            .background(theme.sidebar_accent);
        Some(row([bar]).key("picks bar").pad(4.0, 8.0, 2.0, 8.0))
    }
}
