//! Which workspaces the sidebar shows, how they are grouped, what comes first and what each row
//! tells: the user's own choices, under the names the web interface has for them.

use gugugaga_kit::menu::Item;
use gugugaga_kit::theme::{Rgba, Theme};
use serde_json::{json, Value};
use std::collections::HashSet;

use crate::desk::model::{Maker, Space};
use crate::desk::parts::*;
use crate::desk::Desk;

type Said = (&'static str, &'static str);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Grouping {
    #[default]
    Project,
    Status,
    Pull,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sorting {
    Urgent,
    #[default]
    Recent,
    Name,
    Project,
    Manual,
}

/// Workspaces the user can do without.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Class {
    Asleep,
    Main,
    Automated,
    Cli,
    Detached,
}

/// What a row can tell beside the name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Branch,
    Agents,
    Pull,
    Issue,
    Note,
    Ports,
    Host,
    Automated,
    Cli,
}

const GROUPINGS: [(Grouping, &str, Said); 4] = [
    (Grouping::Project, "repo", ("项目", "Project")),
    (Grouping::Status, "workspace-status", ("状态", "Status")),
    (Grouping::Pull, "pr-status", ("PR", "Pull Request")),
    (Grouping::None, "none", ("不分组", "Nothing")),
];

const SORTINGS: [(Sorting, &str, Said); 5] = [
    (
        Sorting::Urgent,
        "smart",
        ("需要你的在前", "What Needs You First"),
    ),
    (Sorting::Recent, "recent", ("最近用过", "Last Use")),
    (Sorting::Name, "name", ("名称", "Name")),
    (Sorting::Project, "repo", ("项目", "Project")),
    (Sorting::Manual, "manual", ("手动", "By Hand")),
];

const CLASSES: [(Class, &str, Said); 5] = [
    (
        Class::Asleep,
        "hideSleepingWorkspaces",
        ("休眠的", "Sleeping Ones"),
    ),
    (
        Class::Main,
        "hideDefaultBranchWorkspace",
        ("默认分支", "Default Branches"),
    ),
    (
        Class::Automated,
        "hideAutomationGeneratedWorkspaces",
        ("自动化创建的", "Made by Automations"),
    ),
    (
        Class::Cli,
        "hideCliCreatedWorkspaces",
        ("命令行创建的", "Made on the Command Line"),
    ),
    (
        Class::Detached,
        "hideDetachedHeadWorkspaces",
        ("不在分支上的", "On No Branch"),
    ),
];
const SPARES_MAIN: &str = "alwaysShowDefaultBranchWorkspace";

const MARKS: [(Mark, &str, Said); 9] = [
    (Mark::Agents, "inline-agents", ("Agent", "Agents")),
    (Mark::Branch, "branch", ("分支", "Branch")),
    (Mark::Pull, "pr", ("PR", "Pull Request")),
    (Mark::Issue, "issue", ("Issue", "Issue")),
    (Mark::Note, "comment", ("备注", "Note")),
    (Mark::Ports, "ports", ("端口", "Ports")),
    (Mark::Host, "host", ("主机", "Host")),
    (Mark::Automated, "automation", ("自动化", "Automation")),
    (Mark::Cli, "cli", ("命令行", "Command Line")),
];

/// The host of a project that is on this computer.
pub const HERE: &str = "local";

/// How far the work in a workspace is, in the user's own words.
#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub id: String,
    label: String,
    icon: String,
}

impl Status {
    fn read(value: &Value) -> Option<Self> {
        let text = |name: &str| value[name].as_str().map(ToOwned::to_owned);
        Some(Self {
            id: text("id")?,
            label: text("label")?,
            icon: text("icon").unwrap_or_default(),
        })
    }

    /// Its name, and in the user's language as long as they did not give it one of their own.
    pub fn title(&self, chinese: bool) -> String {
        let own = match self.label.as_str() {
            _ if !chinese => None,
            "Todo" => Some("待办"),
            "In progress" => Some("进行中"),
            "In review" => Some("评审中"),
            "Done" => Some("完成"),
            _ => None,
        };
        own.map_or_else(|| self.label.clone(), Into::into)
    }

    pub fn sign(&self, theme: &Theme) -> (&'static str, Rgba) {
        match self.icon.as_str() {
            "conductor-progress" => ("circle.lefthalf.filled", theme.warning),
            "conductor-review" => ("eye.circle", theme.info),
            "conductor-done" => ("checkmark.circle.fill", theme.success),
            _ => ("circle", theme.muted_foreground),
        }
    }
}

#[derive(Default)]
pub struct Choices {
    pub grouping: Grouping,
    pub sorting: Sorting,
    /// Projects come by their last use, and not in the order the user gave them.
    pub projects_by_use: bool,
    out: HashSet<Class>,
    /// The project's own checkout stays although it sleeps.
    spares_main: bool,
    /// Nothing but these, unless there are none.
    projects: Vec<String>,
    hosts: Vec<String>,
    /// As they were kept, with those that mean nothing here.
    marks: Vec<String>,
    pub statuses: Vec<Status>,
}

fn names(value: &Value) -> Vec<String> {
    let all = value.as_array().into_iter().flatten();
    all.filter_map(|it| it.as_str().map(Into::into)).collect()
}

/// Puts a name in, or takes it out.
fn flip(all: &mut Vec<String>, name: &str) {
    match all.iter().position(|it| it == name) {
        Some(at) => drop(all.remove(at)),
        None => all.push(name.to_owned()),
    }
}

impl Choices {
    pub fn restore(&mut self, ui: &Value) {
        let named = |name: &str| ui[name].as_str().unwrap_or_default().to_owned();
        let grouping = named("groupBy");
        let grouping = GROUPINGS.iter().find(|it| it.1 == grouping);
        self.grouping = grouping.map_or_else(Default::default, |it| it.0);
        let sorting = named("sortBy");
        let sorting = SORTINGS.iter().find(|it| it.1 == sorting);
        self.sorting = sorting.map_or_else(Default::default, |it| it.0);
        self.projects_by_use = ui["projectOrderBy"] == "recent";
        let out = CLASSES.iter().filter(|it| ui[it.1] == true);
        self.out = out.map(|it| it.0).collect();
        self.spares_main = ui[SPARES_MAIN] != false;
        self.projects = names(&ui["filterRepoIds"]);
        self.hosts = names(&ui["visibleWorkspaceHostIds"]);
        self.marks = names(&ui["worktreeCardProperties"]);
        let statuses = ui["workspaceStatuses"].as_array().into_iter().flatten();
        self.statuses = statuses.filter_map(Status::read).collect();
    }

    pub fn keep(&self, ui: &mut Value) {
        let grouping = GROUPINGS.iter().find(|it| it.0 == self.grouping);
        let sorting = SORTINGS.iter().find(|it| it.0 == self.sorting);
        ui["groupBy"] = json!(grouping.map(|it| it.1));
        ui["sortBy"] = json!(sorting.map(|it| it.1));
        ui["projectOrderBy"] = json!(if self.projects_by_use {
            "recent"
        } else {
            "manual"
        });
        for (class, name, _) in CLASSES {
            ui[name] = json!(self.out.contains(&class));
        }
        ui[SPARES_MAIN] = json!(self.spares_main);
        ui["filterRepoIds"] = json!(self.projects);
        ui["visibleWorkspaceHostIds"] = match self.hosts.is_empty() {
            true => Value::Null,
            false => json!(self.hosts),
        };
        ui["worktreeCardProperties"] = json!(self.marks);
    }

    pub fn shows(&self, mark: Mark) -> bool {
        let name = MARKS.iter().find(|it| it.0 == mark).map(|it| it.1);
        name.is_some_and(|name| self.marks.iter().any(|it| it == name))
    }

    /// How many choices keep something out.
    pub fn count(&self) -> usize {
        self.out.len() + self.projects.len() + self.hosts.len()
    }

    /// Whether the choices leave a workspace in. Plain folders are only a matter of their host.
    pub fn admit(&self, space: &Space, host: &str, sleeps: bool) -> bool {
        if !self.hosts.is_empty() && !self.hosts.iter().any(|it| it == host) {
            return false;
        }
        if space.is_folder() {
            return true;
        }
        if !self.projects.is_empty() && !self.projects.contains(&space.project) {
            return false;
        }
        let is = |class: &Class| match class {
            Class::Asleep => sleeps && !(space.main && self.spares_main),
            Class::Main => space.main && !(space.branch.is_empty() && space.head.is_empty()),
            Class::Automated => matches!(space.maker, Some(Maker::Automation { .. })),
            Class::Cli => matches!(space.maker, Some(Maker::Cli)),
            Class::Detached => space.branch.is_empty() && !space.head.is_empty(),
        };
        !self.out.iter().any(is)
    }

    /// Whether anything of a project can be shown.
    pub fn admits_project(&self, project: &str) -> bool {
        self.projects.is_empty() || self.projects.iter().any(|it| it == project)
    }

    /// Makes room in what is chosen for a project the user wants to see.
    pub fn admit_also(&mut self, project: &str, host: &str) {
        let join = |all: &mut Vec<String>, id: &str| {
            if !all.is_empty() && !all.iter().any(|it| it == id) {
                all.push(id.to_owned());
            }
        };
        join(&mut self.projects, project);
        join(&mut self.hosts, host);
    }

    pub fn status_of(&self, space: &Space) -> Option<&Status> {
        let own = self.statuses.iter().find(|it| it.id == space.status);
        own.or_else(|| self.statuses.iter().find(|it| it.id == "in-progress"))
            .or(self.statuses.first())
    }
}

impl Desk {
    /// Changes what the sidebar shows, for now and for the next start.
    pub(in crate::desk) fn arrange_by(&mut self, change: impl FnOnce(&mut Choices)) {
        change(&mut self.choices);
        self.sort_spaces(false);
        self.remember();
    }

    /// Puts workspaces in another order. What the user arranges by hand begins as it is.
    pub(in crate::desk) fn sort_by(&mut self, sorting: Sorting) {
        if sorting == Sorting::Manual && self.choices.sorting != sorting {
            self.keep_order();
        }
        self.arrange_by(|it| it.sorting = sorting);
    }

    pub(in crate::desk) fn toggle_sleeping(&mut self) {
        self.arrange_by(|it| {
            if !it.out.remove(&Class::Asleep) {
                it.out.insert(Class::Asleep);
            }
        });
        let said = if self.choices.out.contains(&Class::Asleep) {
            self.say("休眠的工作区先不显示", "Sleeping workspaces are hidden")
        } else {
            self.say(
                "休眠的工作区又显示了",
                "Sleeping workspaces are shown again",
            )
        };
        self.tell(said.into(), None);
    }

    pub(in crate::desk) fn clear_choices(&mut self) {
        self.arrange_by(|it| {
            it.out.clear();
            it.projects.clear();
            it.hosts.clear();
        });
    }

    /// Remote SSH hosts are not included in this build.
    fn known_hosts(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    /// Everything about how the list looks.
    pub(super) fn choices_menu(&self) -> Vec<Item> {
        let own = &self.choices;
        let told = |it: Said| self.say(it.0, it.1);
        let groupings = GROUPINGS.iter().map(|(grouping, _, said)| {
            let grouping = *grouping;
            let act = item(told(*said), move |desk| {
                desk.arrange_by(|it| it.grouping = grouping);
            });
            act.checked(own.grouping == grouping).into()
        });
        let is_grouped = own.grouping == Grouping::Project;
        let sortings = SORTINGS
            .iter()
            .filter(|it| !(is_grouped && it.0 == Sorting::Project));
        let sortings = sortings.map(|(sorting, _, said)| {
            let sorting = *sorting;
            let act = item(told(*said), move |desk| desk.sort_by(sorting));
            act.checked(own.sorting == sorting).into()
        });
        let mut items = vec![
            Item::Group {
                title: self.say("分组依据", "Group By").into(),
                items: groupings.collect(),
            },
            Item::Group {
                title: self.say("工作区排序", "Sort Workspaces By").into(),
                items: sortings.collect(),
            },
        ];
        if is_grouped {
            let ways = [
                (false, ("手动", "By Hand")),
                (true, ("最近用过", "Last Use")),
            ];
            let ways = ways.map(|(by_use, said)| {
                let act = item(told(said), move |desk| {
                    desk.arrange_by(|it| it.projects_by_use = by_use);
                });
                act.checked(own.projects_by_use == by_use).into()
            });
            items.push(Item::Group {
                title: self.say("项目排序", "Sort Projects By").into(),
                items: ways.into(),
            });
        }
        items.push(Item::Line);
        items.extend(self.filter_items());
        items.push(Item::Line);
        let marks = MARKS.iter().map(|(mark, name, said)| {
            let act = item(told(*said), move |desk| {
                desk.arrange_by(|it| flip(&mut it.marks, name));
            });
            act.checked(own.shows(*mark)).into()
        });
        items.push(Item::Group {
            title: self.say("每行显示", "Show in Each Row").into(),
            items: marks.collect(),
        });
        items
    }

    fn filter_items(&self) -> Vec<Item> {
        let own = &self.choices;
        let mut kinds: Vec<Item> = Vec::new();
        for (class, _, said) in CLASSES {
            let act = item(self.say(said.0, said.1), move |desk| {
                desk.arrange_by(|it| {
                    if !it.out.remove(&class) {
                        it.out.insert(class);
                    }
                });
            });
            kinds.push(act.checked(own.out.contains(&class)).into());
            if class == Class::Asleep && own.out.contains(&class) {
                let title = self.say("　默认分支除外", "   Except Default Branches");
                let spare = item(title, |desk| {
                    desk.arrange_by(|it| it.spares_main = !it.spares_main);
                });
                kinds.push(spare.checked(own.spares_main).into());
            }
        }
        let mut items = vec![Item::Group {
            title: self.say("隐藏", "Hide").into(),
            items: kinds,
        }];
        // Choosing one of several shows only that one, and more can join it.
        let only = |title: &str, all: Vec<(String, String)>, chosen: &[String], of: Of| {
            let everything = item(self.say("全部", "All"), move |desk| {
                desk.arrange_by(|it| of(it).clear());
            });
            let mut items = vec![everything.checked(chosen.is_empty()).into(), Item::Line];
            items.extend(all.into_iter().map(|(id, name)| {
                let checked = chosen.contains(&id);
                let one = item(name, move |desk| {
                    desk.arrange_by(|it| flip(of(it), &id));
                });
                one.checked(checked).into()
            }));
            Item::Group {
                title: title.to_owned(),
                items,
            }
        };
        type Of = fn(&mut Choices) -> &mut Vec<String>;
        if self.shown_projects().nth(1).is_some() {
            let all = self.shown_projects();
            let all = all.map(|it| (it.id.clone(), it.name.clone())).collect();
            let title = self.say("只看项目", "Only Projects");
            items.push(only(title, all, &own.projects, |it| &mut it.projects));
        }
        let hosts = self.known_hosts();
        if !hosts.is_empty() {
            let title = self.say("只看主机", "Only Hosts");
            items.push(only(title, hosts, &own.hosts, |it| &mut it.hosts));
        }
        let count = own.count();
        if count > 0 {
            let title = if self.chinese {
                format!("清除 {count} 个筛选条件")
            } else {
                format!("Clear {count} Filters")
            };
            items.push(item(title, Self::clear_choices).symbol("xmark").into());
        }
        items
    }

    /// Ways to say how far the work in some workspaces is.
    pub(in crate::desk) fn status_menu(&self, spaces: &[&Space]) -> Item {
        let all = self.choices.statuses.iter().map(|status| {
            let is_at = |it: &&Space| self.choices.status_of(it).map(|it| &it.id);
            let checked = spaces.iter().all(|it| is_at(it) == Some(&status.id));
            let ids: Vec<String> = spaces.iter().map(|it| it.id.clone()).collect();
            let id = status.id.clone();
            let act = item(status.title(self.chinese), move |desk| {
                for space in &ids {
                    desk.set_status(space, &id);
                }
            });
            let (sign, _) = status.sign(&self.theme);
            act.symbol(sign).checked(checked).into()
        });
        Item::Group {
            title: self.say("移至状态", "Move to Status").into(),
            items: all.collect(),
        }
    }

    pub(in crate::desk) fn set_status(&mut self, space: &str, status: &str) {
        let mut spaces = self.spaces.values_mut().flatten();
        let Some(own) = spaces.find(|it| it.id == space && it.status != status) else {
            return;
        };
        status.clone_into(&mut own.status);
        self.update_space(space, json!({ "workspaceStatus": status }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn space(more: Value) -> Space {
        let mut value = json!({ "id": "p::/w", "repoId": "p", "branch": "refs/heads/x" });
        if let (Some(all), Some(more)) = (value.as_object_mut(), more.as_object()) {
            all.extend(more.clone());
        }
        Space::read(&value).unwrap()
    }

    #[test]
    fn keeps_choices_under_the_names_the_web_interface_has() {
        let mut own = Choices::default();
        let kept = json!({
            "groupBy": "pr-status", "sortBy": "smart", "projectOrderBy": "recent",
            "hideSleepingWorkspaces": true, "hideDefaultBranchWorkspace": false,
            "hideAutomationGeneratedWorkspaces": false, "hideCliCreatedWorkspaces": true,
            "hideDetachedHeadWorkspaces": false, "alwaysShowDefaultBranchWorkspace": false,
            "filterRepoIds": ["p"], "visibleWorkspaceHostIds": null,
            "worktreeCardProperties": ["status", "pr"],
        });
        own.restore(&kept);
        assert_eq!(
            (own.grouping, own.sorting),
            (Grouping::Pull, Sorting::Urgent)
        );
        assert_eq!(own.count(), 3);
        assert!(own.shows(Mark::Pull) && !own.shows(Mark::Note));
        let mut out = json!({});
        own.keep(&mut out);
        assert_eq!(out, kept);
        own.restore(&json!({ "groupBy": "something new" }));
        assert_eq!(own.grouping, Grouping::Project);
    }

    #[test]
    fn leaves_out_what_the_user_can_do_without() {
        let admits = |choice: &str, more: Value, sleeps: bool| {
            let mut own = Choices::default();
            own.restore(&json!({ choice: true }));
            own.admit(&space(more), HERE, sleeps)
        };
        let asleep = "hideSleepingWorkspaces";
        assert!(!admits(asleep, json!({}), true));
        assert!(admits(asleep, json!({}), false));
        assert!(admits(asleep, json!({ "isMainWorktree": true }), true));
        let main = "hideDefaultBranchWorkspace";
        assert!(!admits(main, json!({ "isMainWorktree": true }), false));
        // A plain folder has no branch to be the default.
        let folder = json!({ "isMainWorktree": true, "branch": "" });
        assert!(admits(main, folder, false));
        let detached = json!({ "branch": "", "head": "abc" });
        assert!(!admits("hideDetachedHeadWorkspaces", detached, false));
        let cli = json!({ "cliProvenance": { "kind": "created-by-cli" } });
        assert!(!admits("hideCliCreatedWorkspaces", cli.clone(), false));
        assert!(admits("hideAutomationGeneratedWorkspaces", cli, false));
        let mut own = Choices::default();
        own.restore(&json!({ "filterRepoIds": ["q"] }));
        assert!(!own.admit(&space(json!({})), HERE, false));
        own.restore(&json!({ "visibleWorkspaceHostIds": ["ssh:a"] }));
        assert!(!own.admit(&space(json!({})), HERE, false));
        assert!(own.admit(&space(json!({})), "ssh:a", false));
    }
}
