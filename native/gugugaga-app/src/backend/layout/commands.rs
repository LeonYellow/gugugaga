//! The changes the interface asks for. Each either applies as a whole or is refused with a code.

use serde_json::{json, Map, Value};

use super::model::{root_group, text, Group, Leaf, Panes, Tab, Workspace, Workspaces};
use super::tree::Tree;
use crate::backend::{new_id, now};

/// What remains to be done with terminals once the layout has changed.
#[derive(Default, Debug)]
pub struct Effects {
    pub stop: Vec<String>,
    /// Pane keys (`tab:leaf`).
    pub start: Vec<String>,
}

pub type Applied = Result<(Value, Effects), &'static str>;

const OPENS: &[&str] = &[
    "createTerminalTab",
    "openEditorTab",
    "openBrowserTab",
    "openAgentSessionTab",
    "openSimulatorTab",
    "openRoomTab",
    "applyDefaultTabs",
    "setDefaultTabsApplied",
];

fn done(result: Value) -> Applied {
    Ok((result, Effects::default()))
}

fn optional(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.is_empty())
}

pub fn apply(all: &mut Workspaces, command: &Value) -> Applied {
    let kind = command["type"].as_str().unwrap_or_default();
    let key = text(&command["workspace"]);
    if !all.contains_key(&key) && !OPENS.contains(&kind) {
        return match kind {
            "closeTabs" => {
                done(json!({ "alreadyClosed": true, "closed": command["tabIds"], "refused": [] }))
            }
            "closePane" => done(json!({ "alreadyClosed": true })),
            _ => Err("workspace_not_found"),
        };
    }
    let taken = |id: &Value| {
        let mut others = all.values().flat_map(|it| &it.tabs);
        id.as_str().is_some_and(|id| others.any(|tab| tab.id == id))
    };
    let page_taken = |id: &str| {
        all.values().flat_map(|it| &it.browser_tabs).any(|tab| {
            tab["pageIds"]
                .as_array()
                .is_some_and(|pages| pages.iter().any(|page| page == id))
        })
    };
    let (tab_exists, new_page) = (
        taken(&command["tabId"]),
        optional(&command["pageId"]).or_else(|| optional(&command["replacement"]["newPageId"])),
    );
    let page_exists = new_page.is_some_and(page_taken);
    let before = all.get(&key).cloned();
    let workspace = all.entry(key.clone()).or_default();
    let outcome = run(workspace, &key, kind, command, tab_exists, page_exists);
    if outcome.is_err() {
        match before {
            Some(before) => *workspace = before,
            None => {
                all.remove(&key);
            }
        }
    }
    outcome
}

fn run(
    workspace: &mut Workspace,
    key: &str,
    kind: &str,
    command: &Value,
    tab_exists: bool,
    page_exists: bool,
) -> Applied {
    let tab_id = text(&command["tabId"]);
    let leaf_id = text(&command["leafId"]);
    match kind {
        "createTerminalTab" => {
            split_for_open(workspace, command, tab_exists)?;
            create_terminal(workspace, key, command, tab_exists)
        }
        "openEditorTab" => {
            split_for_open(workspace, command, tab_exists)?;
            open_editor(workspace, key, command, tab_exists)
        }
        "openBrowserTab" => {
            split_for_open(workspace, command, tab_exists)?;
            open_browser(workspace, key, command, tab_exists, page_exists)
        }
        "openAgentSessionTab" | "openRoomTab" | "openSimulatorTab" => {
            split_for_open(workspace, command, tab_exists)?;
            open_content(workspace, key, kind, command, tab_exists)
        }
        "applyDefaultTabs" => {
            if std::mem::replace(&mut workspace.defaults_applied, true) {
                return done(json!({ "createdTabs": [] }));
            }
            let mut effects = Effects::default();
            let mut created = Vec::new();
            for tab in command["tabs"].as_array().into_iter().flatten() {
                let (result, started) = create_terminal(workspace, key, tab, false)?;
                effects.start.extend(started.start);
                created.push(result);
            }
            Ok((json!({ "createdTabs": created }), effects))
        }
        "setDefaultTabsApplied" => {
            workspace.defaults_applied = true;
            done(json!({}))
        }
        "closeTabs" => close_tabs(workspace, command),
        "closePane" => close_pane(
            workspace,
            &tab_id,
            &leaf_id,
            command["userPaneClose"] == true,
        ),
        "splitPane" => {
            let new = optional(&command["newLeafId"]).map_or_else(new_id, Into::into);
            let panes = panes(workspace, &tab_id, &leaf_id)?;
            // `vertical` names the divider: the new pane goes to the right.
            let direction = command["direction"].as_str().unwrap_or("vertical");
            let ratio = command["ratio"].as_f64();
            replace(&mut panes.root, |root| {
                root.insert_beside((&leaf_id, &leaf_id), &new, (direction, false), ratio)
            });
            let pane = format!("{tab_id}:{new}");
            Ok((
                json!({ "leafId": new, "paneKey": pane }),
                Effects {
                    start: vec![pane],
                    stop: Vec::new(),
                },
            ))
        }
        "movePane" => {
            let target = text(&command["targetLeafId"]);
            if target == leaf_id {
                return Err("same_pane");
            }
            panes(workspace, &tab_id, &target)?;
            let panes = panes(workspace, &tab_id, &leaf_id)?;
            let side = pane_side(&command["side"]);
            replace(&mut panes.root, |root| {
                match root.clone().without(&leaf_id) {
                    Some(rest) => rest.insert_beside((&target, &target), &leaf_id, side, None),
                    None => root,
                }
            });
            done(json!({}))
        }
        "movePaneToTab" => move_pane_to_tab(workspace, command, &tab_id, &leaf_id),
        "movePaneToNewTab" => move_pane_to_new_tab(workspace, key, command, &tab_id, &leaf_id),
        "setPaneRatios" => {
            let panes = tab_panes(workspace, &tab_id)?;
            set_ratios(&mut panes.root, command, "root", "leafId")
                .ok_or("pane_structure_changed")?;
            done(json!({}))
        }
        "equalizePanes" => {
            tab_panes(workspace, &tab_id)?.root.equalize();
            done(json!({}))
        }
        "renamePane" => {
            panes(workspace, &tab_id, &leaf_id)?;
            let leaf = workspace.leaves.entry(leaf_id).or_default();
            leaf.title = command["title"].as_str().map(Into::into);
            done(json!({}))
        }
        "setChatPane" => {
            let chat = optional(&command["leafId"]).map(str::to_owned);
            let panes = tab_panes(workspace, &tab_id)?;
            if chat.as_ref().is_some_and(|leaf| !panes.root.has(leaf)) {
                return Err("pane_not_found");
            }
            panes.chat = chat;
            done(json!({}))
        }
        "moveTab" => {
            move_tab(workspace, command, command)?;
            done(json!({}))
        }
        "moveTabs" => {
            for step in command["moves"].as_array().into_iter().flatten() {
                move_tab(workspace, command, step)?;
            }
            done(json!({}))
        }
        "splitGroup" => split_group(workspace, command, &tab_id),
        "swapGroups" => {
            let a = text(&command["firstGroupId"]);
            let b = text(&command["secondGroupId"]);
            let ia = workspace.group(&a).ok_or("group_not_found")?;
            let ib = workspace.group(&b).ok_or("group_not_found")?;
            if ia != ib {
                workspace.groups.swap(ia, ib);
                if let Some(tree) = workspace.tree.as_mut() {
                    tree.swap_leaves(&a, &b);
                }
            }
            done(json!({}))
        }
        "createEmptyGroup" => {
            if workspace.groups.is_empty() {
                return Err("group_not_found");
            }
            let id = text(&command["groupId"]);
            add_group(workspace, &id, &command["split"])?;
            done(json!({ "groupId": id }))
        }
        "closeEmptyGroup" => {
            if let Some(index) = workspace.group(command["groupId"].as_str().unwrap_or_default()) {
                if workspace.groups[index].tabs.is_empty() {
                    remove_group(workspace, index);
                }
            }
            done(json!({}))
        }
        "setGroupRatios" => {
            let first = workspace.groups.first().map(|group| group.id.clone());
            let mut tree = workspace
                .tree
                .clone()
                .or(first.map(Tree::Leaf))
                .ok_or("group_set_changed")?;
            set_ratios(&mut tree, command, "groupLayout", "groupId").ok_or("group_set_changed")?;
            workspace.tree = Some(tree);
            done(json!({}))
        }
        "renameTab" => {
            let tab = workspace.tab_mut(&tab_id).ok_or("tab_not_found")?;
            let field = match command["kind"].as_str() {
                Some("aiVault") => "aiVaultTitle",
                Some("generated") => {
                    let has = tab.fields.get("generatedTitle").and_then(Value::as_str);
                    if has.is_some_and(|it| !it.trim().is_empty())
                        && command["replaceExisting"] != true
                    {
                        return Err("generated_title_kept");
                    }
                    "generatedTitle"
                }
                _ => "customTitle",
            };
            tab.fields.insert(field.into(), command["title"].clone());
            done(json!({}))
        }
        "setTabProps" => set_tab_props(workspace, command, &tab_id),
        "promotePreviewTab" => {
            workspace.tab_mut(&tab_id).ok_or("tab_not_found")?.preview = false;
            done(json!({}))
        }
        "clearEditorFileUntitled" => {
            for file in &mut workspace.files {
                if file["filePath"] == command["fileId"] {
                    if let Some(fields) = file.as_object_mut() {
                        fields.remove("isUntitled");
                    }
                }
            }
            done(json!({}))
        }
        "renameEditorFiles" => rename_files(workspace, command),
        "openBrowserPage" | "closeBrowserPage" | "replaceTabContent" | "setBrowserTabProfile" => {
            change_browser(workspace, kind, command, page_exists)
        }
        "startPane" | "restartPane" => start_pane(workspace, command, kind == "restartPane"),
        "sleep" => sleep(workspace, command),
        "wake" => wake(workspace, command),
        _ => Err("invalid_params"),
    }
}

/// Changes a tree in place.
fn replace(tree: &mut Tree, change: impl FnOnce(Tree) -> Tree) {
    let taken = std::mem::replace(tree, Tree::leaf(""));
    *tree = change(taken);
}

fn tab_panes<'a>(workspace: &'a mut Workspace, tab: &str) -> Result<&'a mut Panes, &'static str> {
    let tab = workspace.tab_mut(tab).ok_or("tab_not_found")?;
    tab.panes.as_mut().ok_or("tab_not_found")
}

fn panes<'a>(
    workspace: &'a mut Workspace,
    tab: &str,
    leaf: &str,
) -> Result<&'a mut Panes, &'static str> {
    let panes = tab_panes(workspace, tab)?;
    if panes.root.has(leaf) {
        Ok(panes)
    } else {
        Err("pane_not_found")
    }
}

/// A divider direction and whether the pane goes first.
fn pane_side(side: &Value) -> (&'static str, bool) {
    match side.as_str() {
        Some("left") => ("vertical", true),
        Some("top") => ("horizontal", true),
        Some("bottom") => ("horizontal", false),
        _ => ("vertical", false),
    }
}

fn group_side(side: &Value) -> (&'static str, bool) {
    match side.as_str() {
        Some("left") => ("horizontal", true),
        Some("up") => ("vertical", true),
        Some("down") => ("vertical", false),
        _ => ("horizontal", false),
    }
}

fn set_ratios(tree: &mut Tree, command: &Value, whole: &str, key: &str) -> Option<()> {
    if let Some(ratios) = command["ratios"].as_array() {
        let panes = key == "leafId";
        return ratios
            .iter()
            .all(|it| tree.set_ratio(it, panes))
            .then_some(());
    }
    let drawn = Tree::read(&command[whole], key)?;
    if !tree.same_shape(&drawn) {
        return None;
    }
    *tree = drawn;
    Some(())
}

// ---- tabs ----

/// Puts an id into an order, next to `after` when that is on the same side of the pinned tabs.
fn insert_in_order(
    workspace: &Workspace,
    order: &mut Vec<String>,
    id: &str,
    pinned: bool,
    after: Option<&str>,
) {
    let is_pinned = |id: &String| workspace.tab(id).is_some_and(|tab| tab.pinned);
    let pinned_end = order
        .iter()
        .position(|id| !is_pinned(id))
        .unwrap_or(order.len());
    let anchor = after.and_then(|after| order.iter().position(|id| id == after));
    let index = match anchor {
        Some(at) if is_pinned(&order[at]) == pinned => at + 1,
        Some(_) => pinned_end,
        None if pinned => pinned_end,
        None => order.len(),
    };
    order.insert(index, id.to_owned());
}

fn place(workspace: &mut Workspace, key: &str, tab: Tab, placement: &Value) {
    let after = optional(&placement["afterTabId"]);
    let wanted = optional(&placement["groupId"]);
    let index = wanted
        .and_then(|id| workspace.group(id))
        .or_else(|| after.and_then(|tab| workspace.group_of(tab)));
    let index = match index {
        Some(index) => index,
        None if workspace.groups.is_empty() => {
            workspace.groups.push(Group {
                id: wanted.map_or_else(|| root_group(key), Into::into),
                tabs: Vec::new(),
            });
            0
        }
        None => 0,
    };
    let mut order = std::mem::take(&mut workspace.groups[index].tabs);
    match placement["index"].as_u64() {
        Some(at) => order.insert((at as usize).min(order.len()), tab.id.clone()),
        None => insert_in_order(workspace, &mut order, &tab.id, tab.pinned, after),
    }
    workspace.groups[index].tabs = order;
    workspace.tabs.push(tab);
}

fn new_tab(kind: &str, entity: &str, command: &Value) -> Tab {
    let mut fields = Map::new();
    let created = command["createdAt"].as_u64().unwrap_or_else(now);
    fields.insert("createdAt".into(), created.into());
    fields.insert("customTitle".into(), command["title"].clone());
    fields.insert("color".into(), command["color"].clone());
    Tab {
        id: optional(&command["tabId"]).unwrap_or(entity).to_owned(),
        kind: kind.into(),
        entity: entity.into(),
        fields,
        ..Tab::default()
    }
}

/// `None` when the tab must be made; otherwise the answer for one that is already there.
fn already_open(
    workspace: &Workspace,
    command: &Value,
    tab_exists: bool,
    same: impl Fn(&Tab) -> bool,
) -> Option<Result<String, &'static str>> {
    let id = optional(&command["tabId"])?;
    match workspace.tab(id) {
        Some(tab) if same(tab) => Some(Ok(tab.id.clone())),
        _ if tab_exists => Some(Err("tab_exists")),
        _ => None,
    }
}

fn create_terminal(
    workspace: &mut Workspace,
    key: &str,
    command: &Value,
    tab_exists: bool,
) -> Applied {
    let first = !std::mem::replace(&mut workspace.started, true);
    match command["initial"].as_str() {
        Some(_) if !workspace.tabs.is_empty() => return done(json!({})),
        Some("restore") if !first => return done(json!({})),
        _ => {}
    }
    if let Some(open) = already_open(workspace, command, tab_exists, |tab| tab.kind == "terminal") {
        let id = open?;
        let leaf = workspace
            .tab(&id)
            .map(Tab::leaves)
            .unwrap_or_default()
            .swap_remove(0);
        return done(json!({ "tabId": id, "leafId": leaf, "paneKey": format!("{id}:{leaf}") }));
    }
    let id = optional(&command["tabId"]).map_or_else(new_id, Into::into);
    let leaf = optional(&command["leafId"]).map_or_else(new_id, Into::into);
    let mut tab = new_tab("terminal", &id, command);
    for field in ["quickCommandLabel", "viewMode"] {
        if let Some(value) = command.get(field) {
            tab.fields.insert(field.into(), value.clone());
        }
    }
    let mut creation = Map::new();
    creation.insert("defaultTitle".into(), next_title(workspace).into());
    if let Some(given) = command["creation"].as_object() {
        creation.extend(given.clone());
    }
    tab.panes = Some(Panes {
        root: Tree::leaf(leaf.as_str()),
        chat: None,
        creation,
    });
    place(workspace, key, tab, command);
    let pane = format!("{id}:{leaf}");
    let mut effects = Effects::default();
    if let Some(pty) = optional(&command["adopt"]["ptyId"]) {
        // Its terminal already runs.
        let bound = Leaf {
            pty: Some(pty.into()),
            generation: 1,
            ..Leaf::default()
        };
        workspace.leaves.insert(leaf.clone(), bound);
    } else {
        effects.start.push(pane.clone());
    }
    Ok((
        json!({ "tabId": id, "leafId": leaf, "paneKey": pane }),
        effects,
    ))
}

/// The lowest free `Terminal N`.
fn next_title(workspace: &Workspace) -> String {
    let taken = |name: &str| {
        let mut tabs = workspace.tabs.iter().filter_map(|tab| tab.panes.as_ref());
        tabs.any(|panes| {
            panes
                .creation
                .get("defaultTitle")
                .is_some_and(|it| it == name)
        })
    };
    (1..)
        .map(|number| format!("Terminal {number}"))
        .find(|name| !taken(name))
        .unwrap_or_default()
}

fn owner(file: &Value) -> (&Value, &Value) {
    (&file["filePath"], &file["runtimeEnvironmentId"])
}

fn open_editor(workspace: &mut Workspace, key: &str, command: &Value, tab_exists: bool) -> Applied {
    let kind = command["contentType"].as_str().unwrap_or("editor");
    let file = command.get("file");
    let entity = optional(&command["fileId"])
        .or_else(|| optional(&command["file"]["filePath"]))
        .ok_or("invalid_params")?;
    let same = |tab: &Tab| tab.entity == entity && tab.kind == kind;
    let group = optional(&command["groupId"]);
    let has_tabs = workspace.groups.iter().any(|group| !group.tabs.is_empty());
    let mut shown = match already_open(workspace, command, tab_exists, same) {
        Some(open) => Some(open?),
        None => None,
    };
    if shown.is_none() {
        if group.is_some_and(|id| has_tabs && workspace.group(id).is_none()) {
            return Err("group_not_found");
        }
        let index = group.and_then(|id| workspace.group(id)).unwrap_or(0);
        let tabs = workspace
            .groups
            .get(index)
            .map(|group| group.tabs.clone())
            .unwrap_or_default();
        shown = tabs
            .into_iter()
            .find(|id| workspace.tab(id).is_some_and(same));
        if let (Some(id), false) = (&shown, command["preview"] == true) {
            if let Some(tab) = workspace.tab_mut(id) {
                tab.preview = false;
            }
        }
    }
    let mut refused = json!([]);
    let id = match shown {
        Some(id) => id,
        None => {
            let mut tab = new_tab(kind, entity, command);
            tab.id = optional(&command["tabId"]).map_or_else(new_id, Into::into);
            tab.preview = command["preview"] == true;
            let id = tab.id.clone();
            refused = place_content(workspace, key, tab, command);
            id
        }
    };
    if let Some(file) = file {
        workspace.files.retain(|it| owner(it) != owner(file));
        workspace.files.push(file.clone());
    }
    if let (Some(view), Some(tab)) = (command.get("view"), workspace.tab_mut(&id)) {
        tab.fields.insert("editorView".into(), view.clone());
    }
    done(json!({ "tabId": id, "refused": refused }))
}

fn replaces_preview(new: &str, old: &str) -> bool {
    const EDITORS: &[&str] = &[
        "editor",
        "diff",
        "conflict-review",
        "check-details",
        "git-graph",
    ];
    if EDITORS.contains(&new) {
        EDITORS.contains(&old)
    } else {
        new == old
    }
}

/// Opens a tab, in place of the group's preview if it is one itself.
fn place_content(workspace: &mut Workspace, key: &str, tab: Tab, command: &Value) -> Value {
    let group = optional(&command["groupId"])
        .and_then(|id| workspace.group(id))
        .unwrap_or(0);
    let mut order = workspace
        .groups
        .get(group)
        .map(|it| it.tabs.clone())
        .unwrap_or_default()
        .into_iter();
    let preview = order.find(|id| {
        tab.preview
            && workspace.tab(id).is_some_and(|old| {
                old.preview && !old.pinned && replaces_preview(&tab.kind, &old.kind)
            })
    });
    place(workspace, key, tab, command);
    let Some(preview) = preview else {
        return json!([]);
    };
    let closing = json!({ "tabIds": [preview], "dirtyTabIds": command["dirtyTabIds"] });
    match close_tabs(workspace, &closing) {
        Ok((result, _)) => result["refused"].clone(),
        Err(_) => json!([]),
    }
}

fn open_browser(
    workspace: &mut Workspace,
    key: &str,
    command: &Value,
    tab_exists: bool,
    page_exists: bool,
) -> Applied {
    let entity = optional(&command["browserTabId"])
        .or_else(|| optional(&command["pageId"]))
        .map_or_else(new_id, Into::into);
    let page = optional(&command["pageId"]).map_or_else(new_id, Into::into);
    if let Some(open) = already_open(workspace, command, tab_exists, |tab| tab.entity == entity) {
        return done(json!({ "tabId": open?, "pageId": page }));
    }
    if page_exists {
        return Err("page_exists");
    }
    let tab = new_tab("browser", &entity, command);
    let id = tab.id.clone();
    let created = tab.fields["createdAt"].clone();
    place_content(workspace, key, tab, command);
    let mut record = json!({
        "id": entity,
        "sessionProfileId": command["profileId"],
        "pageIds": [page],
        "createdAt": command.get("browserCreatedAt").unwrap_or(&created),
    });
    for field in ["sessionPartition", "clientHost"] {
        if !command[field].is_null() {
            record[field] = command[field].clone();
        }
    }
    workspace.browser_tabs.push(record);
    done(json!({ "tabId": id, "pageId": page }))
}

fn open_content(
    workspace: &mut Workspace,
    key: &str,
    command_kind: &str,
    command: &Value,
    tab_exists: bool,
) -> Applied {
    let (kind, entity) = match command_kind {
        "openAgentSessionTab" => ("agent-session", text(&command["sessionId"])),
        "openRoomTab" => ("room", text(&command["botGroupId"])),
        _ => ("simulator", text(&command["tabId"])),
    };
    if command["initial"].is_string() {
        workspace.started = true;
        if !workspace.tabs.is_empty() {
            return done(json!({}));
        }
    }
    let same = |tab: &Tab| tab.kind == kind && tab.entity == entity;
    if let Some(open) = already_open(workspace, command, tab_exists, same) {
        return done(json!({ "tabId": open? }));
    }
    // One chat, one tab.
    if let Some(shown) = workspace.tabs.iter().find(|tab| same(tab)) {
        return done(json!({ "tabId": shown.id }));
    }
    let mut tab = new_tab(kind, &entity, command);
    tab.id = optional(&command["tabId"]).map_or_else(new_id, Into::into);
    if let Some(agent) = command.get("agent") {
        tab.fields.insert("agentSessionAgent".into(), agent.clone());
    }
    let id = tab.id.clone();
    place_content(workspace, key, tab, command);
    done(json!({ "tabId": id }))
}

fn close_tabs(workspace: &mut Workspace, command: &Value) -> Applied {
    let mut effects = Effects::default();
    let (mut closed, mut refused) = (Vec::new(), Vec::new());
    let force = command["force"] == true;
    let dirty: Vec<&str> = command["dirtyTabIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    for id in command["tabIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        let Some(tab) = workspace.tab(id).cloned() else {
            closed.push(id);
            continue;
        };
        let other_view = |other: &Tab| {
            other.id != tab.id && other.kind == "editor" && other.entity == tab.entity
        };
        let refusal = if force {
            None
        } else if command["refusePinned"] == true && tab.pinned {
            Some("tab_pinned")
        } else if dirty.contains(&id)
            && !(tab.kind == "editor" && workspace.tabs.iter().any(other_view))
        {
            Some("editor_tab_has_unsaved_draft")
        } else {
            None
        };
        if let Some(code) = refusal {
            refused.push(json!({ "tabId": id, "code": code }));
            continue;
        }
        for leaf in tab.leaves() {
            effects
                .stop
                .extend(workspace.leaves.remove(&leaf).and_then(|leaf| leaf.pty));
        }
        remove_tab(workspace, id);
        if tab.kind == "terminal" && command["recordClose"].is_string() {
            let record = json!({ "reason": command["recordClose"], "closedAt": now() });
            workspace.closed.insert(tab.entity.clone(), record);
        }
        closed.push(id);
    }
    Ok((json!({ "closed": closed, "refused": refused }), effects))
}

/// Takes a tab out of its group, and the group with it when that was its last.
fn remove_tab(workspace: &mut Workspace, id: &str) {
    if let Some(index) = workspace.group_of(id) {
        workspace.groups[index].tabs.retain(|tab| tab != id);
        if workspace.groups[index].tabs.is_empty() {
            remove_group(workspace, index);
        }
    }
    let Some(at) = workspace.tabs.iter().position(|tab| tab.id == id) else {
        return;
    };
    let tab = workspace.tabs.remove(at);
    if !workspace
        .tabs
        .iter()
        .any(|other| other.entity == tab.entity)
    {
        match tab.kind.as_str() {
            "editor" => workspace
                .files
                .retain(|file| file["filePath"] != tab.entity.as_str()),
            "browser" => workspace
                .browser_tabs
                .retain(|it| it["id"] != tab.entity.as_str()),
            _ => {}
        }
    }
}

fn remove_group(workspace: &mut Workspace, index: usize) {
    let group = workspace.groups.remove(index);
    workspace.tree = workspace
        .tree
        .take()
        .and_then(|tree| tree.without(&group.id));
}

fn set_tab_props(workspace: &mut Workspace, command: &Value, id: &str) -> Applied {
    let tab = workspace.tab_mut(id).ok_or("tab_not_found")?;
    if tab.panes.is_none()
        && (command["clearLaunchAgent"] == true || !command["viewMode"].is_null())
    {
        return Err("invalid_params");
    }
    for field in ["color", "viewMode"] {
        if let Some(value) = command.get(field) {
            tab.fields.insert(field.into(), value.clone());
        }
    }
    if let (true, Some(panes)) = (command["clearLaunchAgent"] == true, tab.panes.as_mut()) {
        panes.creation.remove("launchAgent");
    }
    if let Some(pinned) = command["isPinned"].as_bool().filter(|it| *it != tab.pinned) {
        tab.pinned = pinned;
        // It moves to the edge of the pinned tabs.
        if let Some(index) = workspace.group_of(id) {
            let mut order = std::mem::take(&mut workspace.groups[index].tabs);
            order.retain(|tab| tab != id);
            let edge = order
                .iter()
                .filter(|id| workspace.tab(id).is_some_and(|tab| tab.pinned))
                .count();
            order.insert(edge, id.to_owned());
            workspace.groups[index].tabs = order;
        }
    }
    done(json!({}))
}

fn move_tab(workspace: &mut Workspace, command: &Value, step: &Value) -> Result<(), &'static str> {
    let id = text(&step["tabId"]);
    let source = workspace.group_of(&id).ok_or("tab_not_found")?;
    let target = workspace
        .group(command["toGroupId"].as_str().unwrap_or_default())
        .ok_or("group_not_found")?;
    if source != target {
        let moved = workspace.tab(&id).cloned().unwrap_or_default();
        let shows_it = |other: &String| {
            workspace.tab(other).is_some_and(|tab| {
                tab.kind == moved.kind && tab.entity == moved.entity && tab.kind == "editor"
            })
        };
        if workspace.groups[target].tabs.iter().any(shows_it) {
            return Err("tab_exists");
        }
    }
    workspace.groups[source].tabs.retain(|tab| *tab != id);
    let order = &mut workspace.groups[target].tabs;
    let after = match &step.get("afterTabId") {
        Some(Value::Null) => Some(0),
        Some(after) => order.iter().position(|tab| *after == tab).map(|at| at + 1),
        None => None,
    };
    let index = after.unwrap_or(step["index"].as_u64().unwrap_or(0) as usize);
    order.insert(index.min(order.len()), id.clone());
    if workspace.groups[source].tabs.is_empty() {
        remove_group(workspace, source);
    }
    if let (Some(pinned), Some(tab)) = (step["isPinned"].as_bool(), workspace.tab_mut(&id)) {
        tab.pinned = pinned;
    }
    Ok(())
}

// ---- groups ----

/// Makes the new group an open asks for. Nothing if the tab or the group is already there.
fn split_for_open(
    workspace: &mut Workspace,
    command: &Value,
    tab_exists: bool,
) -> Result<(), &'static str> {
    if command["split"].is_null() || tab_exists {
        return Ok(());
    }
    let id = optional(&command["groupId"]).ok_or("invalid_params")?;
    if workspace.group(id).is_some() {
        return Ok(());
    }
    add_group(workspace, id, &command["split"])
}

fn add_group(workspace: &mut Workspace, id: &str, split: &Value) -> Result<(), &'static str> {
    if workspace.group(id).is_some() {
        return Err("group_exists");
    }
    let beside = text(&split["besideGroupId"]);
    let last = optional(&split["besideLastGroupId"])
        .unwrap_or(&beside)
        .to_owned();
    if workspace.group(&beside).is_some() && workspace.group(&last).is_some() {
        let tree = workspace
            .tree
            .take()
            .unwrap_or_else(|| Tree::leaf(beside.as_str()));
        let side = group_side(&split["direction"]);
        workspace.tree = Some(tree.insert_beside((&beside, &last), id, side, Some(0.5)));
    } else if !workspace.groups.is_empty() {
        return Err("group_not_found");
    }
    workspace.groups.push(Group {
        id: id.into(),
        tabs: Vec::new(),
    });
    Ok(())
}

fn split_group(workspace: &mut Workspace, command: &Value, tab: &str) -> Applied {
    let source = workspace.group_of(tab).ok_or("tab_not_found")?;
    let beside = text(&command["besideGroupId"]);
    workspace.group(&beside).ok_or("group_not_found")?;
    let side = group_side(&command["direction"]);
    let from = workspace.groups[source].id.clone();
    let tree = workspace
        .tree
        .take()
        .unwrap_or_else(|| Tree::leaf(from.as_str()));
    if workspace.groups[source].tabs.len() == 1 {
        if from == beside {
            workspace.tree = Some(tree);
            return Err("invalid_params");
        }
        // The group itself moves, and keeps its id.
        let rest = tree
            .without(&from)
            .unwrap_or_else(|| Tree::leaf(beside.as_str()));
        workspace.tree = Some(rest.insert_beside((&beside, &beside), &from, side, Some(0.5)));
        return done(json!({ "groupId": from }));
    }
    let id = new_id();
    workspace.tree = Some(tree.insert_beside((&beside, &beside), &id, side, Some(0.5)));
    workspace.groups[source].tabs.retain(|it| it != tab);
    workspace.groups.push(Group {
        id: id.clone(),
        tabs: vec![tab.to_owned()],
    });
    done(json!({ "groupId": id }))
}

// ---- panes ----

fn close_pane(workspace: &mut Workspace, tab: &str, leaf: &str, keep_last: bool) -> Applied {
    let Ok(panes) = panes(workspace, tab, leaf) else {
        return done(json!({ "alreadyClosed": true }));
    };
    let rest = panes.root.clone().without(leaf);
    if rest.is_none() && keep_last {
        return Err("last_pane");
    }
    let closes = rest.is_none();
    if let Some(rest) = rest {
        panes.root = rest;
        if panes.chat.as_deref() == Some(leaf) {
            panes.chat = None;
        }
    } else {
        remove_tab(workspace, tab);
    }
    let stop = workspace.leaves.remove(leaf).and_then(|leaf| leaf.pty);
    Ok((
        json!({ "tabClosed": closes }),
        Effects {
            stop: stop.into_iter().collect(),
            start: Vec::new(),
        },
    ))
}

fn move_pane_to_tab(workspace: &mut Workspace, command: &Value, tab: &str, leaf: &str) -> Applied {
    let (target_tab, target) = (
        text(&command["targetTabId"]),
        text(&command["targetLeafId"]),
    );
    if target_tab == tab || target == leaf {
        return Err("same_pane");
    }
    panes(workspace, &target_tab, &target)?;
    let source = panes(workspace, tab, leaf)?;
    let rest = source.root.clone().without(leaf);
    let was_chat = source.chat.as_deref() == Some(leaf);
    let bound = workspace.leaves.get(leaf).and_then(|leaf| leaf.pty.clone());
    if bound.is_none() || bound.as_deref() != command["expectedPtyId"].as_str() {
        return Err("pty_mismatch");
    }
    let closes = rest.is_none();
    match rest {
        Some(rest) => {
            let source = tab_panes(workspace, tab)?;
            source.root = rest;
            if was_chat {
                source.chat = None;
            }
        }
        None => remove_tab(workspace, tab),
    }
    let side = pane_side(&command["side"]);
    let panes = tab_panes(workspace, &target_tab)?;
    replace(&mut panes.root, |root| {
        root.insert_beside((&target, &target), leaf, side, None)
    });
    done(json!({ "tabId": target_tab, "leafId": leaf, "ptyId": bound, "tabClosed": closes }))
}

fn move_pane_to_new_tab(
    workspace: &mut Workspace,
    key: &str,
    command: &Value,
    tab: &str,
    leaf: &str,
) -> Applied {
    let source = panes(workspace, tab, leaf)?;
    let detach = &command["windowDetach"];
    let Some(rest) = source.root.clone().without(leaf) else {
        return Err("last_pane");
    };
    source.root = rest;
    let was_chat = source.chat.as_deref() == Some(leaf);
    if was_chat {
        source.chat = None;
    }
    let mut creation = source.creation.clone();
    creation.remove("launchAgent");
    if let Some(folder) = optional(&detach["startupCwd"]) {
        creation.insert("startupCwd".into(), folder.into());
    }
    creation.insert("defaultTitle".into(), next_title(workspace).into());
    let id = optional(&detach["tabId"]).map_or_else(new_id, Into::into);
    let mut moved = new_tab("terminal", &id, &json!({}));
    if was_chat {
        moved.fields.insert("viewMode".into(), "chat".into());
    }
    moved.panes = Some(Panes {
        root: Tree::leaf(leaf),
        chat: was_chat.then(|| leaf.to_owned()),
        creation,
    });
    let mut placement = json!({ "groupId": command["groupId"], "index": command["index"] });
    if command["index"].is_null() {
        placement["afterTabId"] = json!(tab);
    }
    place(workspace, key, moved, &placement);
    let pty = workspace.leaves.get(leaf).and_then(|leaf| leaf.pty.clone());
    done(json!({ "tabId": id, "ptyId": pty }))
}

/// The tab and leaf of a pane key.
pub fn locate(workspace: &Workspace, pane: &str) -> Option<(String, String)> {
    let (tab, leaf) = pane.rsplit_once(':')?;
    let panes = workspace.tab(tab)?.panes.as_ref()?;
    panes
        .root
        .has(leaf)
        .then(|| (tab.to_owned(), leaf.to_owned()))
}

fn start_pane(workspace: &mut Workspace, command: &Value, again: bool) -> Applied {
    let pane = text(&command["paneKey"]);
    let (_, leaf) = locate(workspace, &pane).ok_or("pane_not_found")?;
    let leaf = workspace.leaves.entry(leaf).or_default();
    if !again {
        if leaf.pty.is_some() && leaf.status.is_none() || leaf.status == Some("starting") {
            return done(json!({}));
        }
        if leaf.status == Some("exited") {
            return done(json!({ "exited": true }));
        }
    }
    let stop = leaf.pty.take().into_iter().collect();
    leaf.incarnation = None;
    leaf.exit_code = None;
    leaf.status = None;
    Ok((
        json!({}),
        Effects {
            stop,
            start: vec![pane],
        },
    ))
}

fn pane_keys(workspace: &Workspace, wanted: &Value) -> Vec<(String, String)> {
    let wanted: Option<Vec<&str>> = wanted
        .as_array()
        .map(|keys| keys.iter().filter_map(Value::as_str).collect());
    workspace
        .tabs
        .iter()
        .flat_map(|tab| {
            tab.leaves()
                .into_iter()
                .map(|leaf| (format!("{}:{leaf}", tab.id), leaf))
        })
        .filter(|(key, _)| {
            wanted
                .as_ref()
                .is_none_or(|all| all.contains(&key.as_str()))
        })
        .collect()
}

fn sleep(workspace: &mut Workspace, command: &Value) -> Applied {
    let mut effects = Effects::default();
    let panes = pane_keys(workspace, &command["paneKeys"]);
    for (key, leaf) in &panes {
        let leaf = workspace.leaves.entry(leaf.clone()).or_default();
        let mut records = command["records"].as_array().into_iter().flatten();
        if let Some(record) = records.find(|record| record["paneKey"] == key.as_str()) {
            leaf.resume = Some(record.clone());
        }
        if command["recordOnly"] != true {
            effects.stop.extend(leaf.pty.take());
        }
    }
    let slept: Vec<_> = panes.into_iter().map(|(key, _)| key).collect();
    Ok((json!({ "slept": slept }), effects))
}

fn wake(workspace: &mut Workspace, command: &Value) -> Applied {
    let mut woken = Vec::new();
    for (key, leaf) in pane_keys(workspace, &command["paneKeys"]) {
        let leaf = workspace.leaves.entry(leaf).or_default();
        if leaf.resume.is_some() {
            if command["recordOnly"] == true {
                leaf.resume = None;
            }
            woken.push(key);
        }
    }
    let start = if command["recordOnly"] == true {
        Vec::new()
    } else {
        woken.clone()
    };
    Ok((
        json!({ "woken": woken }),
        Effects {
            start,
            stop: Vec::new(),
        },
    ))
}

// ---- files and pages ----

fn rename_files(workspace: &mut Workspace, command: &Value) -> Applied {
    let mut renamed = Map::new();
    for rename in command["renames"].as_array().into_iter().flatten() {
        let (from, to) = (text(&rename["fileId"]), text(&rename["newFileId"]));
        for tab in workspace.tabs.iter_mut().filter(|tab| tab.entity == from) {
            tab.entity.clone_from(&to);
            if tab.id == from {
                tab.id.clone_from(&to);
                renamed.insert(from.clone(), json!(to));
            }
            if let Some(view) = rename.get("view") {
                tab.fields.insert("editorView".into(), view.clone());
            }
        }
        if let Some(record) = rename["record"].as_object() {
            let old = &record["fromFilePath"];
            workspace.files.retain(|file| file["filePath"] != *old);
            workspace.files.push(record["file"].clone());
        }
    }
    for id in workspace
        .groups
        .iter_mut()
        .flat_map(|group| &mut group.tabs)
    {
        if let Some(to) = renamed.get(id).and_then(Value::as_str) {
            *id = to.to_owned();
        }
    }
    done(json!({ "renamedTabIds": renamed }))
}

fn change_browser(
    workspace: &mut Workspace,
    kind: &str,
    command: &Value,
    page_exists: bool,
) -> Applied {
    let id = optional(&command["browserTabId"])
        .or_else(|| optional(&command["replacement"]["browserTabId"]))
        .unwrap_or_default()
        .to_owned();
    let record = workspace
        .browser_tabs
        .iter_mut()
        .find(|tab| tab["id"] == id.as_str())
        .ok_or("tab_not_found")?;
    let mut pages: Vec<Value> = record["pageIds"].as_array().cloned().unwrap_or_default();
    match kind {
        "openBrowserPage" if pages.contains(&command["pageId"]) => {}
        "openBrowserPage" if page_exists => return Err("page_exists"),
        "openBrowserPage" => pages.push(command["pageId"].clone()),
        "closeBrowserPage" => pages.retain(|page| *page != command["pageId"]),
        "replaceTabContent" => {
            let (old, new) = (
                &command["replacement"]["pageId"],
                &command["replacement"]["newPageId"],
            );
            if !pages.contains(new) {
                if page_exists {
                    return Err("page_exists");
                }
                match pages.iter().position(|page| page == old) {
                    Some(at) => pages[at] = new.clone(),
                    None => pages.push(new.clone()),
                }
            }
        }
        _ => {
            record["sessionProfileId"] = command["profileId"].clone();
            record["sessionPartition"] = command["sessionPartition"].clone();
        }
    }
    record["pageIds"] = pages.into();
    done(json!({ "tabId": id }))
}
