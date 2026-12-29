//! What a workspace shows: its tabs, the groups they sit in, and the panes of its terminal tabs.

use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};

use super::tree::Tree;

/// Tab fields this module never reads, only keeps and passes on.
const TAB_FIELDS: &[&str] = &[
    "createdAt",
    "customTitle",
    "generatedTitle",
    "aiVaultTitle",
    "quickCommandLabel",
    "color",
    "viewMode",
    "sourceControlOwnerHostId",
    "agentSessionAgent",
    "editorView",
];
const CREATION_FIELDS: &[&str] = &[
    "defaultTitle",
    "shellOverride",
    "forceHostRuntime",
    "startupCwd",
    "launchAgent",
];

#[derive(Clone, Default)]
pub struct Tab {
    pub id: String,
    pub kind: String,
    /// What the tab shows: a file, a browser tab, a chat; a terminal tab shows itself.
    pub entity: String,
    pub pinned: bool,
    pub preview: bool,
    pub fields: Map<String, Value>,
    pub panes: Option<Panes>,
}

#[derive(Clone)]
pub struct Panes {
    pub root: Tree,
    pub chat: Option<String>,
    pub creation: Map<String, Value>,
}

/// One pane's terminal and what is known of it.
#[derive(Clone, Default)]
pub struct Leaf {
    pub pty: Option<String>,
    pub incarnation: Option<String>,
    /// Rises with every terminal the pane gets.
    pub generation: u64,
    pub title: Option<String>,
    pub live_title: Option<String>,
    pub grid: Option<(u16, u16)>,
    /// Why no view may attach yet: `starting`, `failed`, `exited`.
    pub status: Option<&'static str>,
    pub reason: Option<String>,
    pub exit_code: Option<i32>,
    /// How to continue the agent that ran here.
    pub resume: Option<Value>,
}

#[derive(Clone, Default)]
pub struct Group {
    pub id: String,
    pub tabs: Vec<String>,
}

#[derive(Clone, Default)]
pub struct Workspace {
    pub tabs: Vec<Tab>,
    pub groups: Vec<Group>,
    pub tree: Option<Tree>,
    pub files: Vec<Value>,
    pub browser_tabs: Vec<Value>,
    pub leaves: HashMap<String, Leaf>,
    pub closed: Map<String, Value>,
    /// Its first tabs were opened once; an empty workspace stays empty after that.
    pub started: bool,
    pub defaults_applied: bool,
}

pub type Workspaces = BTreeMap<String, Workspace>;

fn pick(value: &Value, names: &[&str]) -> Map<String, Value> {
    names
        .iter()
        .filter_map(|name| Some(((*name).to_owned(), value.get(*name)?.clone())))
        .collect()
}

pub fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

impl Tab {
    /// The name the user gave it.
    pub fn label(&self) -> Option<&str> {
        let named = ["customTitle", "customLabel", "label"]
            .iter()
            .find_map(|name| self.fields.get(*name)?.as_str());
        named.filter(|it| !it.is_empty())
    }

    pub fn leaves(&self) -> Vec<String> {
        let panes = self.panes.iter();
        panes
            .flat_map(|panes| panes.root.leaves())
            .map(Into::into)
            .collect()
    }

    fn write(&self, leaves: &HashMap<String, Leaf>) -> Value {
        let mut tab = json!({
            "id": self.id,
            "kind": self.kind,
            "entityId": self.entity,
            "executionHostId": "local",
            "customTitle": null,
            "color": null,
        });
        for (name, value) in &self.fields {
            tab[name] = value.clone();
        }
        if self.pinned {
            tab["isPinned"] = true.into();
        }
        if self.preview {
            tab["isPreview"] = true.into();
        }
        if let Some(panes) = &self.panes {
            let mut terminal = Value::Object(panes.creation.clone());
            terminal["root"] = panes.root.write("leafId");
            terminal["panes"] = self
                .leaves()
                .iter()
                .map(|id| leaves.get(id).cloned().unwrap_or_default().write(id))
                .collect();
            if let Some(chat) = &panes.chat {
                terminal["chatLeafId"] = json!(chat);
            }
            tab["terminal"] = terminal;
        }
        tab
    }

    fn read(value: &Value) -> Option<Self> {
        let terminal = &value["terminal"];
        let panes = Tree::read(&terminal["root"], "leafId").map(|root| Panes {
            root,
            chat: terminal["chatLeafId"].as_str().map(Into::into),
            creation: pick(terminal, CREATION_FIELDS),
        });
        let kind = text(&value["kind"]);
        (kind != "terminal" || panes.is_some()).then(|| Self {
            id: text(&value["id"]),
            entity: text(&value["entityId"]),
            pinned: value["isPinned"] == true,
            preview: value["isPreview"] == true,
            fields: pick(value, TAB_FIELDS),
            panes,
            kind,
        })
    }
}

impl Leaf {
    fn write(&self, id: &str) -> Value {
        let mut pane = json!({ "leafId": id });
        let mut set = |name: &str, value: Option<Value>| {
            if let Some(value) = value {
                pane[name] = value;
            }
        };
        set("ptyId", self.pty.as_ref().map(|it| json!(it)));
        set(
            "ptyGeneration",
            (self.generation > 0).then(|| json!(self.generation)),
        );
        set("title", self.title.as_ref().map(|it| json!(it)));
        set("liveTitle", self.live_title.as_ref().map(|it| json!(it)));
        set("status", self.status.map(|it| json!(it)));
        set("statusReason", self.reason.as_ref().map(|it| json!(it)));
        set("exitCode", self.exit_code.map(|it| json!(it)));
        pane
    }
}

impl Workspace {
    pub fn tab(&self, id: &str) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.id == id)
    }
    pub fn tab_mut(&mut self, id: &str) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }
    pub fn group_of(&self, tab: &str) -> Option<usize> {
        self.groups
            .iter()
            .position(|group| group.tabs.iter().any(|it| it == tab))
    }
    pub fn group(&self, id: &str) -> Option<usize> {
        self.groups.iter().position(|group| group.id == id)
    }

    /// As the interface receives it.
    pub fn publish(&self, key: &str) -> Value {
        let order = self.groups.iter().flat_map(|group| &group.tabs);
        let mut layout = json!({
            "worktreeId": key,
            "groups": self.groups.iter()
                .map(|group| json!({ "id": group.id, "tabIds": group.tabs }))
                .collect::<Value>(),
            "tabs": order.filter_map(|id| Some(self.tab(id)?.write(&self.leaves))).collect::<Value>(),
            "editorFiles": self.files,
            "browserTabs": self.browser_tabs,
        });
        if let Some(tree) = &self.tree {
            layout["groupLayout"] = tree.write("groupId");
        }
        if !self.closed.is_empty() {
            layout["closedTerminalTabs"] = Value::Object(self.closed.clone());
        }
        layout
    }

    /// The published form and what only this process needs.
    pub fn save(&self, key: &str) -> Value {
        let mut saved = self.publish(key);
        saved["started"] = self.started.into();
        saved["defaultsApplied"] = self.defaults_applied.into();
        let mut leaves = Map::new();
        for (id, leaf) in &self.leaves {
            let mut kept = json!({ "incarnationId": leaf.incarnation, "resume": leaf.resume });
            if let Some((cols, rows)) = leaf.grid {
                kept["grid"] = json!([cols, rows]);
            }
            leaves.insert(id.clone(), kept);
        }
        saved["leaves"] = Value::Object(leaves);
        saved
    }

    pub fn load(saved: &Value) -> Self {
        let list = |name: &str| saved[name].as_array().cloned().unwrap_or_default();
        let tabs: Vec<Tab> = list("tabs").iter().filter_map(Tab::read).collect();
        let mut leaves = HashMap::new();
        for pane in list("tabs")
            .iter()
            .filter_map(|tab| tab["terminal"]["panes"].as_array())
            .flatten()
        {
            let id = text(&pane["leafId"]);
            let kept = &saved["leaves"][&id];
            let size = |index: usize| kept["grid"][index].as_u64().map(|it| it as u16);
            let leaf = Leaf {
                pty: pane["ptyId"].as_str().map(Into::into),
                incarnation: kept["incarnationId"].as_str().map(Into::into),
                generation: pane["ptyGeneration"].as_u64().unwrap_or(0),
                title: pane["title"].as_str().map(Into::into),
                grid: size(0).zip(size(1)),
                resume: Some(kept["resume"].clone()).filter(|it| !it.is_null()),
                ..Leaf::default()
            };
            leaves.insert(id, leaf);
        }
        let groups = list("groups")
            .iter()
            .map(|group| Group {
                id: text(&group["id"]),
                tabs: group["tabIds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(text)
                    .filter(|id| tabs.iter().any(|tab| &tab.id == id))
                    .collect(),
            })
            // A group is only ever empty while its first tab is being opened.
            .filter(|group: &Group| !group.tabs.is_empty())
            .collect();
        let mut workspace = Self {
            tabs,
            groups,
            tree: Tree::read(&saved["groupLayout"], "groupId"),
            files: list("editorFiles"),
            browser_tabs: list("browserTabs"),
            leaves,
            closed: Map::new(),
            started: saved["started"] == true,
            defaults_applied: saved["defaultsApplied"] == true,
        };
        let gone: Vec<String> = workspace
            .tree
            .iter()
            .flat_map(Tree::leaves)
            .filter(|id| workspace.group(id).is_none())
            .map(Into::into)
            .collect();
        for id in gone {
            workspace.tree = workspace.tree.take().and_then(|tree| tree.without(&id));
        }
        workspace
    }
}

/// The id of a workspace's first tab group. The interface derives the same one before it hears of it.
pub fn root_group(workspace: &str) -> String {
    let name: Vec<u16> = format!("group:{workspace}").encode_utf16().collect();
    let hex: String = [0x811c_9dc5_u32, 0x0100_0193, 0x9e37_79b9, 0x85eb_ca6b]
        .iter()
        .zip(0_u32..)
        .map(|(offset, lane)| {
            let hash = name.iter().fold(offset ^ lane, |hash, unit| {
                (hash ^ u32::from(*unit)).wrapping_mul(0x0100_0193)
            });
            format!("{hash:08x}")
        })
        .collect();
    let variant = (u8::from_str_radix(&hex[16..17], 16).unwrap_or(0) & 0x3) | 0x8;
    format!(
        "{}-{}-5{}-{variant:x}{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[13..16],
        &hex[17..20],
        &hex[20..32]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_the_interfaces_group_id() {
        let key = "0b08a1b0-d053-4b7b-af91-e49c0dce4120::/tmp/ts-rec-CutMRn/gugugaga/projects/Home";
        assert_eq!(root_group(key), "5259778b-cdaf-595e-a18c-d101be0e6c34");
    }

    #[test]
    fn saves_what_it_loads() {
        let mut workspace = Workspace {
            started: true,
            groups: vec![Group {
                id: "g".into(),
                tabs: vec!["t".into()],
            }],
            ..Workspace::default()
        };
        workspace.tabs.push(Tab {
            id: "t".into(),
            kind: "terminal".into(),
            entity: "t".into(),
            pinned: true,
            panes: Some(Panes {
                root: Tree::leaf("l"),
                chat: None,
                creation: Map::new(),
            }),
            ..Tab::default()
        });
        workspace.leaves.insert(
            "l".into(),
            Leaf {
                pty: Some("p".into()),
                generation: 2,
                grid: Some((90, 30)),
                ..Leaf::default()
            },
        );
        let saved = workspace.save("k");
        let loaded = Workspace::load(&saved);
        assert_eq!(loaded.save("k"), saved);
        assert_eq!(loaded.leaves["l"].grid, Some((90, 30)));
    }
}
