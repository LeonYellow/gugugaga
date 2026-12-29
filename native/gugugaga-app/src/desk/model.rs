//! What the backend says, in the shape the interface shows it.

use gugugaga_kit::theme::Rgba;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

use super::compare::Note;
use super::marks::Sign;
use super::strangers::Welcome;

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn some(value: &Value) -> Option<String> {
    value.as_str().filter(|it| !it.is_empty()).map(Into::into)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub path: String,
    /// A plain folder and not a git repository, so it has a single workspace.
    pub folder: bool,
    pub home: bool,
    /// The SSH host it is on.
    pub host: Option<String>,
    pub group: Option<String>,
    /// Where the user wants its workspaces to start, if not at the main branch.
    pub base: Option<String>,
    /// Whether the issues of a fork are taken from where it came from.
    pub source: Option<String>,
    /// How its pull requests begin, where that is not as everywhere.
    pub pulls: Value,
    /// The identity of the browser its new tabs get, if not the one of all others.
    pub identity: Option<String>,
    /// Its place among its neighbours, once the user has given it one.
    pub order: Option<f64>,
    /// The colour of its mark, and what that is, if the user chose one.
    pub color: Option<Rgba>,
    pub sign: Option<Sign>,
    /// When it came.
    pub added: u64,
    /// When the user put it away. It is not listed then, but everything in it goes on.
    pub hidden: Option<u64>,
    /// What the user decided about workspaces that were made elsewhere.
    pub welcome: Welcome,
}

/// What the backend keeps for projects without a colour.
pub const PLAIN: &str = "#737373";
/// The folder there is from the beginning, so that the app never opens to nothing.
const HOME: &str = "/gugugaga/projects/Home";

impl Project {
    pub fn read(value: &Value) -> Self {
        Self {
            id: text(&value["id"]),
            name: text(&value["displayName"]),
            path: text(&value["path"]),
            folder: value["kind"] == "folder",
            home: value["kind"] == "folder" && text(&value["path"]).ends_with(HOME),
            host: some(&value["connectionId"]),
            group: some(&value["projectGroupId"]),
            base: some(&value["worktreeBaseRef"]),
            identity: some(&value["browserProfileId"]),
            source: some(&value["issueSourcePreference"]),
            pulls: value["sourceControlAi"]["prCreationDefaults"].clone(),
            order: value["projectGroupOrder"].as_f64(),
            color: some(&value["badgeColor"])
                .filter(|it| it != PLAIN)
                .and_then(|it| Rgba::read(&it)),
            sign: Sign::read(&value["repoIcon"]),
            added: value["addedAt"].as_u64().unwrap_or(0),
            hidden: value["hiddenAt"].as_u64(),
            welcome: Welcome::read(value),
        }
    }
}

/// Projects that belong together, and perhaps the folder they are all in.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub id: String,
    pub name: String,
    pub parent: Option<String>,
    pub path: Option<String>,
    pub folded: bool,
    /// Its projects were found by looking through its folder.
    pub scanned: bool,
    /// Its place among groups, and among projects too once the user has given it one there.
    pub place: f64,
    pub order: Option<f64>,
}

impl Group {
    pub fn read(value: &Value) -> Self {
        Self {
            id: text(&value["id"]),
            name: text(&value["name"]),
            parent: some(&value["parentGroupId"]),
            path: some(&value["parentPath"]),
            folded: value["isCollapsed"] == true,
            scanned: value["createdFrom"] == "folder-scan",
            place: value["tabOrder"].as_f64().unwrap_or(0.0),
            order: value["rootProjectOrder"].as_f64(),
        }
    }
}

/// The project of a workspace that is just a folder: the group it is in.
pub fn folder_project(group: &str) -> String {
    format!("group:{group}")
}

/// Who made a workspace, if it was not the user in this window.
#[derive(Clone, Debug, PartialEq)]
pub enum Maker {
    Cli,
    Automation { id: String, name: String },
}

impl Maker {
    fn read(value: &Value) -> Option<Self> {
        if value["cliProvenance"]["kind"] == "created-by-cli" {
            return Some(Self::Cli);
        }
        let by = &value["automationProvenance"];
        (by["kind"] == "created-by-automation").then(|| Self::Automation {
            id: text(&by["automationId"]),
            name: text(&by["automationNameSnapshot"]),
        })
    }
}

/// An issue or a pull request that a workspace is for.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub is_pull: bool,
    pub number: u64,
    pub title: String,
    pub url: String,
}

impl Link {
    /// Those on GitHub, which are the only ones that can be looked up from here.
    fn read(value: &Value) -> Option<Self> {
        let kind = value["type"].as_str()?;
        let is_known = matches!(value["provider"].as_str(), Some("github") | None);
        (is_known && matches!(kind, "pr" | "issue")).then_some(Self {
            is_pull: kind == "pr",
            number: value["number"].as_u64()?,
            title: text(&value["title"]),
            url: text(&value["url"]),
        })
    }

    pub fn write(&self) -> Value {
        let kind = if self.is_pull { "pr" } else { "issue" };
        json!({
            "provider": "github", "type": kind, "number": self.number, "title": self.title, "url": self.url,
        })
    }

    /// All of a workspace: those the user put there, and the one it was made for.
    fn all(value: &Value) -> Vec<Self> {
        let listed = value["linkedItems"].as_array().into_iter().flatten();
        let listed = listed.chain([&value["linkedWorkItem"]]);
        let mut all: Vec<Self> = Vec::new();
        for link in listed.filter_map(Self::read) {
            all.extend(Some(link).filter(|it| !all.iter().any(|known| known.is(it))));
        }
        for (name, is_pull) in [("linkedPR", true), ("linkedIssue", false)] {
            let Some(number) = value[name].as_u64() else {
                continue;
            };
            let link = Self {
                is_pull,
                number,
                title: String::new(),
                url: String::new(),
            };
            all.extend(Some(link).filter(|it| !all.iter().any(|known| known.is(it))));
        }
        all
    }

    pub fn is(&self, other: &Self) -> bool {
        (self.is_pull, self.number) == (other.is_pull, other.number)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Space {
    pub id: String,
    pub project: String,
    pub path: String,
    pub name: String,
    pub branch: String,
    /// The commit it is at.
    pub head: String,
    /// What the user wrote about it.
    pub comment: String,
    pub links: Vec<Link>,
    /// The pull request of its branch that the user does not want to see here.
    pub suppressed: Option<u64>,
    pub maker: Option<Maker>,
    /// The project's own checkout, which cannot be deleted.
    pub main: bool,
    pub pinned: bool,
    pub unread: bool,
    pub status: String,
    pub active_at: u64,
    pub created: u64,
    /// Its place among those the user put in order. The highest comes first.
    pub order: Option<u64>,
    /// The branch it began from, if somebody said so.
    pub base: Option<String>,
    /// The workspace it was made from, which it is shown below.
    pub parent: Option<String>,
    /// The folder it was put below instead, such as that of the bot it was given to.
    pub keeper: Option<String>,
    /// Why it has not got a name that says what is done in it.
    pub nameless: Option<String>,
    /// What the user wrote beside its changes.
    pub notes: Arc<Vec<Note>>,
}

/// The notes of a workspace.
fn notes(value: &Value) -> Arc<Vec<Note>> {
    let all = value["diffComments"].as_array().into_iter().flatten();
    Arc::new(all.filter_map(Note::read).collect())
}

impl Space {
    /// None for those that are put away.
    pub fn read(value: &Value) -> Option<Self> {
        if value["isArchived"] == true || value["visible"] == false {
            return None;
        }
        Some(Self {
            id: some(&value["id"])?,
            project: text(&value["repoId"]),
            path: text(&value["path"]),
            name: text(&value["displayName"]),
            branch: text(&value["branch"])
                .trim_start_matches("refs/heads/")
                .to_owned(),
            head: text(&value["head"]),
            comment: text(&value["comment"]),
            links: Link::all(value),
            suppressed: value["suppressedGitHubPR"].as_u64(),
            maker: Maker::read(value),
            main: value["isMainWorktree"] == true,
            pinned: value["isPinned"] == true,
            unread: value["isUnread"] == true,
            status: text(&value["workspaceStatus"]),
            active_at: value["lastActivityAt"].as_u64().unwrap_or(0),
            created: value["createdAt"].as_u64().unwrap_or(0),
            order: value["manualOrder"].as_u64(),
            base: some(&value["compareBaseRef"]).or_else(|| some(&value["baseRef"])),
            parent: some(&value["parentWorktreeId"]),
            keeper: value["workspaceLineage"]["parentWorkspaceKey"]
                .as_str()
                .and_then(|it| it.strip_prefix("folder:"))
                .map(Into::into),
            nameless: some(&value["firstAgentMessageRenameError"]),
            notes: notes(value),
        })
    }
}

impl Space {
    /// A folder of a group that is a workspace of its own.
    pub fn of_folder(value: &Value) -> Option<Self> {
        if value["isArchived"] == true {
            return None;
        }
        Some(Self {
            id: format!("folder:{}", some(&value["id"])?),
            project: folder_project(value["projectGroupId"].as_str()?),
            path: text(&value["folderPath"]),
            name: text(&value["name"]),
            branch: String::new(),
            head: String::new(),
            comment: text(&value["comment"]),
            links: Vec::new(),
            suppressed: None,
            maker: Maker::read(value),
            main: false,
            pinned: value["isPinned"] == true,
            unread: value["isUnread"] == true,
            status: text(&value["workspaceStatus"]),
            active_at: value["lastActivityAt"].as_u64().unwrap_or(0),
            created: value["createdAt"].as_u64().unwrap_or(0),
            order: None,
            base: None,
            parent: None,
            keeper: None,
            nameless: some(&value["firstAgentMessageRenameError"]),
            notes: notes(value),
        })
    }

    pub fn is_folder(&self) -> bool {
        self.id.starts_with("folder:")
    }

    /// Whether these small letters are in its name or in that of its branch.
    pub fn is_called(&self, wanted: &str) -> bool {
        let has = |name: &str| name.to_lowercase().contains(wanted);
        has(&self.name) || has(&self.branch)
    }
}

/// How parts share a room.
#[derive(Clone, Debug, PartialEq)]
pub enum Split {
    One(String),
    Two {
        /// Side by side, and not one above the other.
        across: bool,
        first: Box<Split>,
        second: Box<Split>,
        /// The first one's part of the room.
        ratio: f64,
    },
}

impl Split {
    fn read(value: &Value, key: &str) -> Option<Self> {
        if value["type"] == "leaf" {
            return Some(Self::One(value[key].as_str()?.to_owned()));
        }
        // Panes name the line between them, groups the way they go on.
        let across = if key == "leafId" {
            "vertical"
        } else {
            "horizontal"
        };
        Some(Self::Two {
            across: value["direction"].as_str()? == across,
            first: Box::new(Self::read(&value["first"], key)?),
            second: Box::new(Self::read(&value["second"], key)?),
            ratio: value["ratio"].as_f64().unwrap_or(0.5),
        })
    }

    pub fn all(&self) -> Vec<&str> {
        match self {
            Self::One(id) => vec![id],
            Self::Two { first, second, .. } => {
                let mut all = first.all();
                all.extend(second.all());
                all
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pane {
    pub terminal: Option<String>,
    /// Why it has no terminal: `starting`, `failed` or `exited`.
    pub status: Option<String>,
    pub reason: Option<String>,
    pub exit_code: Option<i64>,
    pub title: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tab {
    pub id: String,
    pub kind: String,
    /// The file, chat or page it shows.
    pub entity: String,
    pub title: Option<String>,
    /// The name the user gave it.
    pub renamed: Option<String>,
    pub pinned: bool,
    pub preview: bool,
    pub color: Option<Rgba>,
    pub agent: Option<String>,
    pub split: Option<Split>,
    pub panes: HashMap<String, Pane>,
}

impl Tab {
    fn read(value: &Value) -> Option<Self> {
        let terminal = &value["terminal"];
        let named = [
            "customTitle",
            "generatedTitle",
            "aiVaultTitle",
            "quickCommandLabel",
        ];
        let mut panes = HashMap::new();
        for pane in terminal["panes"].as_array().into_iter().flatten() {
            let title = some(&pane["title"]).or_else(|| some(&pane["liveTitle"]));
            panes.insert(
                text(&pane["leafId"]),
                Pane {
                    terminal: some(&pane["ptyId"]),
                    status: some(&pane["status"]),
                    reason: some(&pane["statusReason"]),
                    exit_code: pane["exitCode"].as_i64(),
                    title,
                },
            );
        }
        Some(Self {
            id: some(&value["id"])?,
            kind: text(&value["kind"]),
            entity: text(&value["entityId"]),
            title: named.iter().find_map(|name| some(&value[*name])),
            renamed: some(&value["customTitle"]),
            pinned: value["isPinned"] == true,
            preview: value["isPreview"] == true,
            color: value["color"].as_str().and_then(Rgba::read),
            agent: some(&terminal["launchAgent"]).or_else(|| some(&value["agentSessionAgent"])),
            split: Split::read(&terminal["root"], "leafId"),
            panes,
        })
    }

    /// The agent it was opened for. Which pane that is in is not known once there are several.
    pub fn started(&self) -> Option<&str> {
        self.agent.as_deref().filter(|_| self.panes.len() < 2)
    }

    /// What agents in it are known by.
    pub fn pane_keys(&self) -> Vec<String> {
        if self.kind == "agent-session" {
            return vec![crate::backend::chat_pane(&self.entity)];
        }
        let panes = self.panes.keys();
        panes.map(|leaf| format!("{}:{leaf}", self.id)).collect()
    }

    pub fn first_pane(&self) -> Option<&str> {
        self.split.as_ref()?.all().first().copied()
    }
}

/// What a browser tab in the layout knows of its page and profile.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BrowserTab {
    pub id: String,
    pub page_id: String,
    pub profile_id: Option<String>,
    pub partition: Option<String>,
}

impl BrowserTab {
    fn read(value: &Value) -> Option<Self> {
        let id = some(&value["id"])?;
        let page_id = value["pageIds"]
            .as_array()
            .and_then(|it| it.first())
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| id.clone());
        Some(Self {
            id,
            page_id,
            profile_id: some(&value["sessionProfileId"]),
            partition: some(&value["sessionPartition"]),
        })
    }
}

/// The tabs of a workspace and how they are arranged.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Room {
    pub groups: Vec<(String, Vec<String>)>,
    pub tabs: HashMap<String, Tab>,
    pub browser_tabs: HashMap<String, BrowserTab>,
    pub split: Option<Split>,
}

impl Room {
    pub fn read(value: &Value) -> Self {
        let list = |name: &str| value[name].as_array().into_iter().flatten();
        let ids = |value: &Value| value.as_array().into_iter().flatten().map(text).collect();
        Self {
            groups: list("groups")
                .map(|it| (text(&it["id"]), ids(&it["tabIds"])))
                .collect(),
            tabs: list("tabs")
                .filter_map(Tab::read)
                .map(|it| (it.id.clone(), it))
                .collect(),
            browser_tabs: list("browserTabs")
                .filter_map(BrowserTab::read)
                .map(|it| (it.id.clone(), it))
                .collect(),
            split: Split::read(&value["groupLayout"], "groupId"),
        }
    }

    pub fn group_of(&self, tab: &str) -> Option<&str> {
        let group = self
            .groups
            .iter()
            .find(|it| it.1.iter().any(|it| it == tab))?;
        Some(&group.0)
    }

    pub fn tabs_of(&self, group: &str) -> &[String] {
        self.groups
            .iter()
            .find(|it| it.0 == group)
            .map_or(&[], |it| &it.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_a_room() {
        let room = Room::read(&json!({
            "groups": [{ "id": "g", "tabIds": ["a", "b"] }],
            "groupLayout": { "type": "split", "direction": "horizontal",
                "first": { "type": "leaf", "groupId": "g" }, "second": { "type": "leaf", "groupId": "h" } },
            "tabs": [
                { "id": "a", "kind": "terminal", "customTitle": null, "terminal": {
                    "root": { "type": "split", "direction": "vertical", "ratio": 0.3,
                        "first": { "type": "leaf", "leafId": "x" }, "second": { "type": "leaf", "leafId": "y" } },
                    "panes": [{ "leafId": "x", "ptyId": "p" }, { "leafId": "y", "status": "exited", "exitCode": 2 }],
                } },
                { "id": "b", "kind": "editor", "entityId": "/f", "isPreview": true },
            ],
        }));
        let beside = |split: &Split| matches!(split, Split::Two { across: true, .. });
        assert!(beside(room.split.as_ref().unwrap()));
        assert!(beside(room.tabs["a"].split.as_ref().unwrap()));
        assert_eq!(room.group_of("b"), Some("g"));
        assert_eq!(room.tabs_of("g"), ["a", "b"]);
        let tab = &room.tabs["a"];
        assert_eq!(tab.split.as_ref().unwrap().all(), ["x", "y"]);
        assert_eq!(tab.panes["x"].terminal.as_deref(), Some("p"));
        assert_eq!(tab.panes["y"].exit_code, Some(2));
        assert!(room.tabs["b"].preview && room.tabs["b"].split.is_none());
    }

    #[test]
    fn reads_folders_of_groups() {
        let folder = json!({ "id": "f", "projectGroupId": "g", "name": "n", "folderPath": "/x" });
        let space = Space::of_folder(&folder).unwrap();
        assert_eq!(
            (space.id.as_str(), space.project.as_str()),
            ("folder:f", "group:g")
        );
        assert!(space.is_folder() && space.branch.is_empty());
    }

    #[test]
    fn leaves_out_archived_workspaces() {
        let space =
            json!({ "id": "p::/x", "repoId": "p", "branch": "refs/heads/a/b", "displayName": "n" });
        assert_eq!(Space::read(&space).unwrap().branch, "a/b");
        let mut gone = space;
        gone["isArchived"] = json!(true);
        assert_eq!(Space::read(&gone), None);
    }
}
