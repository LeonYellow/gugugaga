//! WebView2-backed declarative view tree, virtualized lists, and callback dispatcher on Windows.

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use taffy::style::{
    AlignContent, AlignItems, AlignSelf, Dimension, Display, FlexDirection, FlexWrap,
    JustifyContent, LengthPercentage, LengthPercentageAuto, Overflow, Position,
};

use crate::element::*;
use crate::list::{
    buffered, follows_after_move, place as find_place, Landing, List, Mark, Offsets, Place,
    Scrolled, AHEAD, END, NEAR, READY,
};
use crate::menu;
use crate::native::Native;
use crate::platform::{MainThread, Size, View};
use crate::win::{
    get_native, next_id, register_tree_dispatcher, unregister_tree_dispatcher, WinView, WinWindow,
};

/// One part of what a tree shows, for tests and automation.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    pub depth: usize,
    pub kind: &'static str,
    pub name: Option<String>,
    pub text: String,
    pub frame: (f64, f64, f64, f64),
    pub clicks: bool,
}

#[derive(Clone)]
struct FieldState {
    field: Field,
    last_value: String,
    last_caret: usize,
    last_sel: (usize, usize),
    last_seq: u64,
}

struct RichState {
    rich: Rich,
    last_selected: Option<Selected>,
}

struct ListSlot {
    list: List,
    offsets: Offsets,
    heights: HashMap<String, f64>,
    scroll_top: f64,
    viewport_h: f64,
    follows: bool,
    revealed: Option<u64>,
    told: Option<Scrolled>,
    marks: Vec<Mark>,
    pending_scroll: Option<f64>,
    keys: Vec<String>,
    band: (f64, f64),
}

struct NodeMeta {
    id: u64,
    kind: &'static str,
    key: Option<String>,
    name: Option<String>,
    text: String,
    acts: Acts,
    children: Vec<NodeMeta>,
    native: Option<(u64, Rc<dyn Native>)>,
    list_rows: Vec<(usize, String, f64, NodeMeta)>,
}

#[derive(Default)]
struct Registry {
    acts: HashMap<u64, Acts>,
    fields: HashMap<u64, FieldState>,
    switches: HashMap<u64, Switch>,
    riches: HashMap<u64, RichState>,
    lists: HashMap<u64, ListSlot>,
    scroll_reveals: HashMap<u64, Option<String>>,
    /// Maps `(parent_id, key)` or positional slot to stable `node_id` across frames.
    stable_ids: HashMap<(u64, String), u64>,
    natives: HashMap<u64, Rc<dyn Native>>,
    icon_urls: HashMap<usize, String>,
}

thread_local! {
    static TREES: RefCell<HashMap<u64, Weak<RefCell<TreeInner>>>> = RefCell::new(HashMap::new());
}

struct TreeInner {
    tree_id: u64,
    zone_host: Option<String>,
    window: Option<Rc<WinWindow>>,
    root: Option<NodeMeta>,
    reg: Registry,
    width: f64,
    height: Option<f64>,
}

pub struct Tree {
    inner: Rc<RefCell<TreeInner>>,
}

impl Tree {
    pub fn new(_main: MainThread, host: View) -> Self {
        let tree_id = next_id();
        let window = host.win().window();
        Self::create(tree_id, window, None)
    }

    pub(crate) fn for_zone(window: Option<Rc<WinWindow>>, zone_host: String) -> Self {
        let tree_id = next_id();
        Self::create(tree_id, window, Some(zone_host))
    }

    fn create(tree_id: u64, window: Option<Rc<WinWindow>>, zone_host: Option<String>) -> Self {
        let inner = Rc::new(RefCell::new(TreeInner {
            tree_id,
            zone_host,
            window,
            root: None,
            reg: Registry::default(),
            width: 1280.0,
            height: Some(800.0),
        }));
        let weak = Rc::downgrade(&inner);
        TREES.with_borrow_mut(|map| {
            map.insert(tree_id, Weak::clone(&weak));
        });
        register_tree_dispatcher(
            tree_id,
            Box::new(move |ev, msg| {
                if let Some(cell) = weak.upgrade() {
                    dispatch_tree_event(&cell, ev, msg);
                }
            }),
        );
        Self { inner }
    }

    pub(crate) fn set_window(&self, window: Option<Rc<WinWindow>>) {
        self.inner.borrow_mut().window = window;
    }

    /// Tears down mounted state and resets the tree after an unexpected panic.
    pub fn reset(&mut self) {
        let mut inner = self.inner.borrow_mut();
        for (nid, nat) in inner.reg.natives.drain() {
            nat.shown(false);
            if let Some(surf) = get_native(nid) {
                surf.set_mounted(None);
            }
        }
        inner.root = None;
        inner.reg = Registry::default();
    }

    /// Reconciles `element` into the tree and pushes the serialized DOM description to WebView2.
    pub fn show(&mut self, element: Element) {
        let mut inner = self.inner.borrow_mut();
        let prev_natives = std::mem::take(&mut inner.reg.natives);
        inner.reg.acts.clear();
        inner.reg.switches.clear();
        inner.reg.riches.clear();
        let prev_fields = std::mem::take(&mut inner.reg.fields);
        let prev_lists = std::mem::take(&mut inner.reg.lists);
        let tree_id = inner.tree_id;
        let window = inner.window.clone();

        let mut build = Builder {
            tree_id,
            window: window.clone(),
            reg: &mut inner.reg,
            prev_fields,
            prev_lists,
            used_lists: HashMap::new(),
        };
        let (meta, json_node) = build.build(0, 0, element);
        inner.reg.lists = build.used_lists;
        let mut live = HashSet::new();
        collect_ids(&meta, &mut live);
        inner.reg.stable_ids.retain(|_, id| live.contains(id));

        // Notify newly shown / hidden natives.
        for (nid, nat) in &inner.reg.natives {
            if !prev_natives.contains_key(nid) {
                nat.shown(true);
            }
            if let (Some(w), Some(surf)) = (&window, get_native(*nid)) {
                surf.set_mounted(Some(Rc::clone(w)));
                surf.sync_to(w);
            }
        }
        for (nid, nat) in prev_natives {
            if !inner.reg.natives.contains_key(&nid) {
                nat.shown(false);
                if let Some(surf) = get_native(nid) {
                    surf.set_mounted(None);
                }
            }
        }

        inner.root = Some(meta);
        if let Some(win) = &inner.window {
            if let Some(zone) = &inner.zone_host {
                win.post(&json!({
                    "op": "zoneTree",
                    "zone": zone,
                    "tree": tree_id,
                    "root": json_node,
                }));
            } else {
                win.post(&json!({
                    "op": "tree",
                    "tree": tree_id,
                    "root": json_node,
                }));
            }
        }
    }

    pub fn arrange(&mut self, width: f64, height: Option<f64>) -> f64 {
        let mut inner = self.inner.borrow_mut();
        inner.width = width;
        inner.height = height;
        height.unwrap_or_else(|| {
            inner
                .root
                .as_ref()
                .and_then(|r| inner.window.as_ref()?.node_rect(r.id).map(|it| it.3))
                .unwrap_or(0.0)
        })
    }

    pub fn see(&self) -> Vec<Seen> {
        let inner = self.inner.borrow();
        let mut all = Vec::new();
        if let Some(root) = &inner.root {
            collect_seen(root, inner.window.as_deref(), 0, &mut all);
        }
        all
    }

    pub fn find(&self, name: &str) -> Option<View> {
        let inner = self.inner.borrow();
        let root = inner.root.as_ref()?;
        let found = find_node(root, &|n| n.name.as_deref() == Some(name))
            .or_else(|| find_node(root, &|n| !n.text.is_empty() && n.text == name))?;
        let win = inner.window.as_ref().map(Rc::downgrade).unwrap_or_default();
        Some(View::from_win(WinView::Node {
            window: win,
            id: found,
        }))
    }

    pub fn find_last(&self, name: &str) -> Option<View> {
        let inner = self.inner.borrow();
        let root = inner.root.as_ref()?;
        let mut all = Vec::new();
        gather_nodes(root, &|n| n.name.as_deref() == Some(name), &mut all);
        let id = all.pop()?;
        let win = inner.window.as_ref().map(Rc::downgrade).unwrap_or_default();
        Some(View::from_win(WinView::Node { window: win, id }))
    }

    pub fn focus(&self, name: &str) -> bool {
        let inner = self.inner.borrow();
        let Some(root) = inner.root.as_ref() else {
            return false;
        };
        let Some(id) = find_node(root, &|n| n.name.as_deref() == Some(name)) else {
            return false;
        };
        if let Some(win) = &inner.window {
            win.post(&json!({ "op": "focus", "id": id }));
            return true;
        }
        false
    }

    pub fn rewrite(&self, name: &str, change: impl FnOnce(&str) -> (String, usize)) -> bool {
        let (id, window, next_val, next_caret, edited_cb, changed_cb) = {
            let mut inner = self.inner.borrow_mut();
            let Some(root) = inner.root.as_ref() else {
                return false;
            };
            let Some(id) = find_node(root, &|n| n.name.as_deref() == Some(name)) else {
                return false;
            };
            let Some(state) = inner.reg.fields.get_mut(&id) else {
                return false;
            };
            let (sel_start, sel_end) = state.last_sel;
            let current = state.last_value.clone();
            let utf16: Vec<u16> = current.encode_utf16().collect();
            let a = sel_start.min(utf16.len());
            let b = sel_end.min(utf16.len()).max(a);
            let selected = String::from_utf16_lossy(&utf16[a..b]);
            let (inserted, after) = change(&selected);
            let mut updated_u16 = Vec::with_capacity(utf16.len() + inserted.len());
            updated_u16.extend_from_slice(&utf16[..a]);
            let ins_u16: Vec<u16> = inserted.encode_utf16().collect();
            let ins_len = ins_u16.len();
            updated_u16.extend_from_slice(&ins_u16);
            updated_u16.extend_from_slice(&utf16[b..]);
            let updated = String::from_utf16_lossy(&updated_u16);
            let caret = (a + ins_len).saturating_sub(after).min(updated_u16.len());
            state.last_value = updated.clone();
            state.last_caret = caret;
            state.last_sel = (caret, caret);
            let (edited_cb, changed_cb) = (state.field.edited.clone(), state.field.changed.clone());
            let window = inner.window.clone();
            (id, window, updated, caret, edited_cb, changed_cb)
        };
        if let Some(win) = window {
            win.post(&json!({
                "op": "setField",
                "id": id,
                "value": next_val,
                "caret": next_caret,
                "focus": true,
            }));
        }
        if let Some(edited) = edited_cb {
            edited((next_val, next_caret));
        } else if let Some(changed) = changed_cb {
            changed(next_val);
        }
        true
    }

    pub fn frame(&self, key: &str) -> Option<(f64, f64, f64, f64)> {
        let inner = self.inner.borrow();
        let win = inner.window.as_ref()?;
        if let Some(rect) = win.key_frame(key) {
            return Some(rect);
        }
        let root = inner.root.as_ref()?;
        let id = find_node(root, &|n| n.key.as_deref() == Some(key))?;
        win.node_rect(id)
    }

    pub fn zoom(&self, by: f64) -> Size {
        let inner = self.inner.borrow();
        if let Some(win) = &inner.window {
            win.set_zoom(by)
        } else {
            Size::new(inner.width / by, inner.height.unwrap_or(800.0) / by)
        }
    }

    pub fn has_keyboard(&self, key: &str) -> bool {
        let inner = self.inner.borrow();
        let Some(win) = &inner.window else {
            return false;
        };
        if win.has_focused_key(key) {
            return true;
        }
        let Some(focused) = win.focused_node() else {
            return false;
        };
        let Some(root) = inner.root.as_ref() else {
            return false;
        };
        subtree_contains_key_and_node(root, key, focused)
    }

    pub fn acts(&self, name: &str) -> Option<Acts> {
        let inner = self.inner.borrow();
        let root = inner.root.as_ref()?;
        let mut path = Vec::new();
        if !find_path_by_name(root, name, &mut path) {
            return None;
        }
        for node in path.into_iter().rev() {
            if node.acts.any() {
                return Some(node.acts.clone());
            }
        }
        None
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let tree_id = self.inner.borrow().tree_id;
        unregister_tree_dispatcher(tree_id);
        TREES.with_borrow_mut(|map| {
            map.remove(&tree_id);
        });
        let inner = self.inner.borrow();
        for (nid, nat) in &inner.reg.natives {
            nat.shown(false);
            if let Some(surf) = get_native(*nid) {
                surf.set_mounted(None);
            }
        }
    }
}

// ---- External helpers used by win::chrome, win::views, win::drive ----

pub(crate) fn tell_focused_field(node_id: u64, key: Key) -> bool {
    let handler = TREES.with_borrow(|map| {
        for weak in map.values() {
            if let Some(cell) = weak.upgrade() {
                if let Ok(inner) = cell.try_borrow() {
                    if let Some(fs) = inner.reg.fields.get(&node_id) {
                        return fs.field.key.clone();
                    }
                }
            }
        }
        None
    });
    handler.is_some_and(|h| h(key))
}

pub(crate) fn trigger_rich_offer(node_id: u64) -> bool {
    let found = TREES.with_borrow(|map| {
        for weak in map.values() {
            if let Some(cell) = weak.upgrade() {
                if let Ok(inner) = cell.try_borrow() {
                    if let Some(rs) = inner.reg.riches.get(&node_id) {
                        if let (Some(offer), Some(sel)) = (&rs.rich.offer, &rs.last_selected) {
                            return Some((Rc::clone(&offer.act), sel.clone()));
                        }
                    }
                }
            }
        }
        None
    });
    if let Some((act, sel)) = found {
        act(sel);
        true
    } else {
        false
    }
}

pub(crate) fn drive_click(node_id: u64, click: Click) -> bool {
    let action = TREES.with_borrow(|map| {
        for weak in map.values() {
            if let Some(cell) = weak.upgrade() {
                if let Ok(inner) = cell.try_borrow() {
                    if let Some(root) = &inner.root {
                        let mut path = Vec::new();
                        if find_path_by_id(root, node_id, &mut path) {
                            for node in path.into_iter().rev() {
                                if let Some(cb) = &node.acts.click {
                                    return Some(Rc::clone(cb));
                                }
                            }
                        }
                    }
                }
            }
        }
        None
    });
    if let Some(cb) = action {
        crate::views::note_click(click);
        cb(click);
        true
    } else {
        false
    }
}

pub(crate) fn drive_drag(node_id: u64, dx: f64, dy: f64, lets_go: bool) {
    let action = TREES.with_borrow(|map| {
        for weak in map.values() {
            if let Some(cell) = weak.upgrade() {
                if let Ok(inner) = cell.try_borrow() {
                    if let Some(acts) = inner.reg.acts.get(&node_id) {
                        return acts.drag.clone();
                    }
                }
            }
        }
        None
    });
    if let Some(cb) = action {
        cb(Drag {
            x: 0.0,
            y: 0.0,
            at: (0.0, 0.0),
            began: true,
            ended: false,
        });
        cb(Drag {
            x: dx * 0.5,
            y: dy * 0.5,
            at: (dx * 0.5, dy * 0.5),
            began: false,
            ended: false,
        });
        cb(Drag {
            x: dx,
            y: dy,
            at: (dx, dy),
            began: false,
            ended: lets_go,
        });
    }
}

// ---- Tree Builder & Serializer ----

struct Builder<'a> {
    #[allow(dead_code)]
    tree_id: u64,
    window: Option<Rc<WinWindow>>,
    reg: &'a mut Registry,
    prev_fields: HashMap<u64, FieldState>,
    prev_lists: HashMap<u64, ListSlot>,
    used_lists: HashMap<u64, ListSlot>,
}

impl<'a> Builder<'a> {
    fn alloc_id(&mut self, parent: u64, slot_key: String) -> u64 {
        if let Some(&existing) = self.reg.stable_ids.get(&(parent, slot_key.clone())) {
            existing
        } else {
            let id = next_id();
            self.reg.stable_ids.insert((parent, slot_key), id);
            id
        }
    }

    fn build(&mut self, parent: u64, index: usize, element: Element) -> (NodeMeta, Value) {
        let Element {
            key,
            name,
            hint,
            style,
            look,
            acts,
            content,
        } = element;

        let kind = content_kind(&content);
        let slot_key = match (&key, &name) {
            (Some(k), _) => format!("{kind}:k:{k}"),
            (None, Some(n)) => format!("{kind}:n:{n}:{index}"),
            (None, None) => format!("{kind}:i:{index}"),
        };
        let id = self.alloc_id(parent, slot_key);

        if acts.any() || acts.moves_window {
            self.reg.acts.insert(id, acts.clone());
        }

        let mut obj = serde_json::Map::new();
        obj.insert("id".into(), json!(id));
        obj.insert("k".into(), json!(kind));
        if let Some(k) = &key {
            obj.insert("key".into(), json!(k));
        }
        if let Some(n) = &name {
            obj.insert("name".into(), json!(n));
        }
        if let Some(h) = &hint {
            obj.insert("hint".into(), json!(h));
        }
        obj.insert("st".into(), style_json(&style));
        if let Some(lk) = look_json(&look) {
            obj.insert("lk".into(), lk);
        }
        if let Some(ac) = acts_json(&acts) {
            obj.insert("ac".into(), ac);
        }

        let mut children_meta = Vec::new();
        let mut text_summary = String::new();
        let mut native_meta = None;
        let mut list_rows_meta = Vec::new();

        match content {
            Content::Group(children) => {
                let mut child_vals = Vec::with_capacity(children.len());
                for (ci, child) in children.into_iter().enumerate() {
                    let (cm, cv) = self.build(id, ci, child);
                    children_meta.push(cm);
                    child_vals.push(cv);
                }
                obj.insert("ch".into(), Value::Array(child_vals));
            }
            Content::Words(words) => {
                text_summary = words.plain();
                obj.insert("w".into(), words_json(&words));
            }
            Content::Rich(rich) => {
                text_summary = rich
                    .paragraphs
                    .iter()
                    .map(|p| p.spans.iter().map(|s| s.text.as_str()).collect::<String>())
                    .collect::<Vec<_>>()
                    .join("\n");
                obj.insert("r".into(), rich_json(&rich));
                self.reg.riches.insert(
                    id,
                    RichState {
                        rich,
                        last_selected: None,
                    },
                );
            }
            Content::Icon(icon) => {
                let mut ic = serde_json::Map::new();
                ic.insert("name".into(), json!(icon.name));
                ic.insert("size".into(), json!(icon.size));
                ic.insert("wt".into(), json!(thickness_num(icon.thickness)));
                if let Some(c) = icon.color {
                    ic.insert("color".into(), json!(c.css()));
                }
                if let Some(art) = &icon.art {
                    let ptr = Rc::as_ptr(art) as usize;
                    let url = self
                        .reg
                        .icon_urls
                        .entry(ptr)
                        .or_insert_with(|| encode_art_url(art))
                        .clone();
                    ic.insert("url".into(), json!(url));
                }
                obj.insert("ic".into(), Value::Object(ic));
            }
            Content::Picture(thumb) => {
                obj.insert("pic".into(), json!(thumb.data_url));
            }
            Content::Ring(ring) => {
                obj.insert(
                    "rg".into(),
                    json!({
                        "s": ring.share.clamp(0.0, 1.0),
                        "c": ring.color.css(),
                        "r": ring.rest.css(),
                    }),
                );
            }
            Content::Sketch(strokes) => {
                obj.insert("sk".into(), strokes_json(&strokes));
            }
            Content::Field(field) => {
                text_summary = field.value.clone();
                let prev = self.prev_fields.remove(&id);
                let prev_caret_stamp = prev.as_ref().and_then(|p| p.field.caret.map(|c| c.0));
                let caret_cmd = field.caret.and_then(|(stamp, pos)| {
                    if prev_caret_stamp != Some(stamp) {
                        Some(pos)
                    } else {
                        None
                    }
                });
                let focus_now = field.focused && prev.as_ref().is_none_or(|p| !p.field.focused);
                let value_changed = prev.as_ref().is_none_or(|p| p.field.value != field.value);
                let last_seq = prev.as_ref().map_or(0, |p| p.last_seq);
                let mut fd = serde_json::Map::new();
                fd.insert("v".into(), json!(field.value));
                fd.insert("ak".into(), json!(last_seq));
                if value_changed {
                    fd.insert("vc".into(), json!(true));
                }
                fd.insert("ph".into(), json!(field.placeholder));
                fd.insert("sz".into(), json!(field.size));
                if field.mono {
                    fd.insert("mo".into(), json!(true));
                }
                fd.insert("c".into(), json!(field.color.css()));
                fd.insert("sf".into(), json!(field.soft.css()));
                if field.secret {
                    fd.insert("sec".into(), json!(true));
                }
                if !field.enabled {
                    fd.insert("dis".into(), json!(true));
                }
                if field.multiline {
                    fd.insert("ml".into(), json!(true));
                }
                if field.spellcheck {
                    fd.insert("sp".into(), json!(true));
                }
                if focus_now {
                    fd.insert("fc".into(), json!(true));
                }
                if let Some(pos) = caret_cmd {
                    fd.insert("ct".into(), json!(pos));
                }
                if let Some(chosen) = &field.chosen {
                    fd.insert("ch".into(), json!([chosen.start, chosen.end]));
                }
                if field.key.is_some() {
                    fd.insert("hk".into(), json!(true));
                }
                if let Some(em) = field.enter_mode {
                    fd.insert("em".into(), json!(em));
                }
                if field.pasted.is_some() {
                    fd.insert("hp".into(), json!(true));
                }
                obj.insert("fd".into(), Value::Object(fd));
                let last_val = field.value.clone();
                let last_sel = prev.as_ref().map_or((0, 0), |p| p.last_sel);
                let last_caret = prev.as_ref().map_or(0, |p| p.last_caret);
                self.reg.fields.insert(
                    id,
                    FieldState {
                        field,
                        last_value: last_val,
                        last_caret,
                        last_sel,
                        last_seq,
                    },
                );
            }
            Content::Switch(sw) => {
                obj.insert(
                    "sw".into(),
                    json!({
                        "on": sw.on,
                        "en": sw.enabled,
                    }),
                );
                self.reg.switches.insert(id, sw);
            }
            Content::Scroll { parts, reveal } => {
                let mut child_vals = Vec::with_capacity(parts.len());
                for (ci, child) in parts.into_iter().enumerate() {
                    let (cm, cv) = self.build(id, ci, child);
                    children_meta.push(cm);
                    child_vals.push(cv);
                }
                let prev_rev = self.reg.scroll_reveals.get(&id).cloned().flatten();
                let send_reveal = reveal
                    .as_ref()
                    .filter(|r| prev_rev.as_ref() != Some(*r))
                    .cloned();
                self.reg.scroll_reveals.insert(id, reveal);
                obj.insert("ch".into(), Value::Array(child_vals));
                if let Some(rev) = send_reveal {
                    obj.insert("rev".into(), json!(rev));
                }
            }
            Content::List(list) => {
                let mut slot = self.prev_lists.remove(&id).unwrap_or_else(|| {
                    let left = list
                        .place
                        .as_ref()
                        .and_then(|p| p.borrow().clone())
                        .unwrap_or(Place {
                            follows: true,
                            ..Place::default()
                        });
                    ListSlot {
                        list: list.clone(),
                        offsets: Offsets::default(),
                        heights: HashMap::new(),
                        scroll_top: left.top,
                        viewport_h: 640.0,
                        follows: left.follows,
                        revealed: left.revealed,
                        told: None,
                        marks: left.rows,
                        pending_scroll: if left.top > 0.0 { Some(left.top) } else { None },
                        keys: Vec::new(),
                        band: (0.0, 0.0),
                    }
                });
                if slot.list.count != list.count {
                    slot.told = None;
                }
                let reindex =
                    slot.offsets.tops.len() != list.count + 1 || !slot.list.same_geometry(&list);
                slot.list = list;
                if reindex {
                    slot.keys = (0..slot.list.count).map(|at| (slot.list.key)(at)).collect();
                    let fixed = matches!(
                        slot.list.height,
                        crate::list::RowHeight::Exactly(_) | crate::list::RowHeight::Each(_)
                    );
                    let heights = slot.keys.iter().enumerate().map(|(i, key)| {
                        let measured = (!fixed).then(|| slot.heights.get(key).copied()).flatten();
                        measured
                            .unwrap_or_else(|| slot.list.height.guess(i))
                            .max(1.0)
                    });
                    slot.offsets = Offsets::new(slot.list.margin, heights);
                }
                if let Some(win) = &self.window {
                    if let Some((_, _, _, h)) = win.node_rect(id) {
                        if h > 16.0 {
                            slot.viewport_h = h;
                        }
                    }
                }
                let (list_json, built_rows) =
                    self.materialize_list(id, &mut slot, &mut HashMap::new());
                list_rows_meta = built_rows;
                obj.insert("ls".into(), list_json);
                self.used_lists.insert(id, slot);
            }
            Content::Native(native) => {
                let nid = native.view().win().node_id().unwrap_or(id);
                let nkind = match native.view().win() {
                    WinView::Native {
                        kind: crate::win::NativeKind::Terminal,
                        ..
                    } => "terminal",
                    WinView::Native {
                        kind: crate::win::NativeKind::Editor,
                        ..
                    } => "editor",
                    _ => "native",
                };
                text_summary = native.describe();
                obj.insert("nat".into(), json!({ "id": nid, "kind": nkind }));
                self.reg.natives.insert(nid, Rc::clone(&native));
                native_meta = Some((nid, native));
            }
            Content::Spinner => {}
        }

        let meta = NodeMeta {
            id,
            kind,
            key,
            name,
            text: text_summary,
            acts,
            children: children_meta,
            native: native_meta,
            list_rows: list_rows_meta,
        };
        (meta, Value::Object(obj))
    }

    fn materialize_list(
        &mut self,
        list_id: u64,
        slot: &mut ListSlot,
        retained: &mut HashMap<String, NodeMeta>,
    ) -> (Value, Vec<(usize, String, f64, NodeMeta)>) {
        let count = slot.list.count;
        let margin = slot.list.margin;
        let total_height = (slot.offsets.end() + margin).max(0.0);
        let max_scroll = (total_height - slot.viewport_h).max(0.0);

        // Apply reveal or follow-to-end.
        let old_top = slot.scroll_top;
        let mut scroll_cmd = slot.pending_scroll.take();
        let reveal = slot
            .list
            .reveal
            .filter(|(stamp, _)| slot.revealed != Some(*stamp));
        if let Some((stamp, target)) = reveal {
            if !slot.list.loads {
                slot.revealed = Some(stamp);
            }
            if target == END || target >= count {
                slot.scroll_top = max_scroll;
                slot.follows = true;
            } else {
                let row_top = slot.offsets.tops[target];
                let row_bot = slot.offsets.tops[target + 1];
                let next_top = match slot.list.landing {
                    Landing::Top => row_top,
                    Landing::Upper => row_bot - slot.viewport_h * 0.4,
                    Landing::Near if row_top < slot.scroll_top => row_top,
                    Landing::Near if row_bot > slot.scroll_top + slot.viewport_h => {
                        row_bot - slot.viewport_h
                    }
                    Landing::Near => slot.scroll_top,
                };
                slot.scroll_top = next_top.clamp(0.0, max_scroll);
                slot.follows = slot.scroll_top + NEAR >= max_scroll;
            }
            scroll_cmd = Some(slot.scroll_top);
        } else {
            // Reapply follow even when a reveal stamp is present but has not changed.
            // For readers above the end, preserve the visible row while images load
            // or older messages are prepended to the journal.
            let target = if slot.list.follow && slot.follows {
                max_scroll
            } else {
                slot.marks
                    .iter()
                    .find_map(|(key, was, within)| {
                        let at = if slot.keys.get(*was) == Some(key) {
                            *was
                        } else {
                            find_place(&slot.list, key, *was)?
                        };
                        Some(slot.offsets.tops[at] + within)
                    })
                    .unwrap_or(old_top)
                    .clamp(0.0, max_scroll)
            };
            slot.scroll_top = target;
            if (old_top - target).abs() > 0.5 || scroll_cmd.is_some() {
                scroll_cmd = Some(target);
            }
        }

        // Compute visible row range with overscan.
        let fixed = matches!(
            slot.list.height,
            crate::list::RowHeight::Exactly(_) | crate::list::RowHeight::Each(_)
        );
        let mut row_vals = Vec::new();
        let mut row_metas = Vec::new();
        if count > 0 {
            let start_y = (slot.scroll_top - READY).max(0.0);
            let end_y = slot.scroll_top + slot.viewport_h + READY;
            slot.band = (start_y, end_y);
            let first = slot.offsets.at(start_y);
            let last = slot.offsets.at(end_y).min(count - 1);
            // Cap visible rows to prevent accidental runaway on degenerate 1px heights.
            let last = last.min(first + 160);
            for i in first..=last {
                let row_key = slot.keys[i].clone();
                let top = slot.offsets.tops[i];
                let mut row_obj = json!({"i":i, "k":row_key,"y":top});
                // A scroll-only patch can retain the DOM, callbacks and selection for
                // rows that are still mounted, including large images and code spans.
                let rm = if let Some(known) = retained.remove(&row_key) {
                    known
                } else {
                    let mut el = (slot.list.row)(i);
                    if el.key.is_none() {
                        el.key = Some(row_key.clone());
                    }
                    let (meta, node) = self.build(list_id, i, el);
                    row_obj["n"] = node;
                    meta
                };
                if fixed {
                    row_obj["h"] = json!(slot.offsets.tops[i + 1] - top);
                }
                row_vals.push(row_obj);
                row_metas.push((i, row_key, top, rm));
            }
        }

        update_list_place(slot);

        let mut out = serde_json::Map::new();
        out.insert("h".into(), json!(total_height));
        out.insert("fix".into(), json!(fixed));
        out.insert("rows".into(), Value::Array(row_vals));
        if let Some(st) = scroll_cmd {
            out.insert("st".into(), json!(st));
            if reveal.is_none() {
                out.insert("from".into(), json!(old_top));
            }
        }
        (Value::Object(out), row_metas)
    }
}

fn update_list_place(slot: &mut ListSlot) {
    let keys = &slot.keys;
    let count = keys.len();
    let mut marks = Vec::new();
    if count > 0 {
        let first = slot.offsets.at(slot.scroll_top);
        let last = slot
            .offsets
            .at(slot.scroll_top + slot.viewport_h)
            .min(count - 1);
        let end = last.min(first + 120);
        for (i, key) in keys.iter().enumerate().take(end + 1).skip(first) {
            marks.push((key.clone(), i, slot.scroll_top - slot.offsets.tops[i]));
        }
    }
    slot.marks = marks.clone();
    if let Some(place_cell) = &slot.list.place {
        *place_cell.borrow_mut() = Some(Place {
            rows: marks,
            top: slot.scroll_top,
            follows: slot.follows,
            revealed: slot.revealed,
        });
    }
}

fn list_meta(node: &mut NodeMeta, id: u64) -> Option<&mut NodeMeta> {
    if node.id == id {
        return Some(node);
    }
    for child in &mut node.children {
        if let Some(found) = list_meta(child, id) {
            return Some(found);
        }
    }
    for (_, _, _, row) in &mut node.list_rows {
        if let Some(found) = list_meta(row, id) {
            return Some(found);
        }
    }
    None
}

fn collect_ids(node: &NodeMeta, ids: &mut HashSet<u64>) {
    ids.insert(node.id);
    for child in &node.children {
        collect_ids(child, ids);
    }
    for (_, _, _, row) in &node.list_rows {
        collect_ids(row, ids);
    }
}

fn forget_rows(reg: &mut Registry, rows: HashMap<String, NodeMeta>) {
    if rows.is_empty() {
        return;
    }
    let mut ids = HashSet::new();
    for old in rows.values() {
        collect_ids(old, &mut ids);
    }
    for id in &ids {
        reg.acts.remove(id);
        reg.fields.remove(id);
        reg.switches.remove(id);
        reg.riches.remove(id);
        reg.lists.remove(id);
        reg.scroll_reveals.remove(id);
    }
    reg.stable_ids.retain(|_, id| !ids.contains(id));
}

// ---- Incoming WebView2 Event Dispatch ----

fn dispatch_tree_event(cell: &Rc<RefCell<TreeInner>>, ev: &str, msg: &Value) {
    let node_id = msg["id"].as_u64().unwrap_or(0);
    match ev {
        "click" => {
            let click = parse_click(msg);
            crate::views::note_click(click);
            let (cb, menu_cb, opens) = {
                let inner = cell.borrow();
                match inner.reg.acts.get(&node_id) {
                    Some(a) => (a.click.clone(), a.menu.clone(), a.opens),
                    None => (None, None, false),
                }
            };
            if opens {
                if let Some(menu_fn) = menu_cb {
                    let items = menu_fn();
                    let win = cell.borrow().window.clone();
                    if let Some(win) = win {
                        let (x, y) = win
                            .node_rect(node_id)
                            .map(|(rx, ry, _, rh)| (rx, ry + rh + 4.0))
                            .unwrap_or((click.x, click.y));
                        crate::win::menu::open_at_window(&win, &items, x, y);
                    }
                    return;
                }
            }
            if let Some(cb) = cb {
                cb(click);
            }
        }
        "middle" => {
            let click = parse_click(msg);
            crate::views::note_click(click);
            let cb = cell
                .borrow()
                .reg
                .acts
                .get(&node_id)
                .and_then(|a| a.middle.clone());
            if let Some(cb) = cb {
                cb(click);
            }
        }
        "hover" => {
            let inside = msg["on"].as_bool().unwrap_or(false);
            let cb = cell
                .borrow()
                .reg
                .acts
                .get(&node_id)
                .and_then(|a| a.hover.clone());
            if let Some(cb) = cb {
                cb(inside);
            }
        }
        "drag" => {
            let drag = Drag {
                x: msg["x"].as_f64().unwrap_or(0.0),
                y: msg["y"].as_f64().unwrap_or(0.0),
                at: (
                    msg["ax"].as_f64().unwrap_or(0.0),
                    msg["ay"].as_f64().unwrap_or(0.0),
                ),
                began: msg["began"].as_bool().unwrap_or(false),
                ended: msg["ended"].as_bool().unwrap_or(false),
            };
            let cb = cell
                .borrow()
                .reg
                .acts
                .get(&node_id)
                .and_then(|a| a.drag.clone());
            if let Some(cb) = cb {
                cb(drag);
            }
        }
        "menu" => {
            let x = msg["x"].as_f64().unwrap_or(0.0);
            let y = msg["y"].as_f64().unwrap_or(0.0);
            let (menu_cb, win) = {
                let inner = cell.borrow();
                (
                    inner.reg.acts.get(&node_id).and_then(|a| a.menu.clone()),
                    inner.window.clone(),
                )
            };
            if let (Some(menu_fn), Some(win)) = (menu_cb, win) {
                let items = menu_fn();
                if !items.is_empty() {
                    crate::win::menu::open_at_window(&win, &items, x, y);
                }
            }
        }
        "drop" => {
            let files: Vec<String> = msg["files"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let cb = cell
                .borrow()
                .reg
                .acts
                .get(&node_id)
                .and_then(|a| a.drop.clone());
            if let Some(cb) = cb {
                cb(files);
            }
        }
        "wheel" => {
            let dx = msg["dx"].as_f64().unwrap_or(0.0);
            let cb = cell
                .borrow()
                .reg
                .acts
                .get(&node_id)
                .and_then(|a| a.wheel.clone());
            if let Some(cb) = cb {
                cb(dx);
            }
        }
        "scrolls" => {
            let dx = msg["dx"].as_f64().unwrap_or(0.0);
            let dy = msg["dy"].as_f64().unwrap_or(0.0);
            let cb = cell
                .borrow()
                .reg
                .acts
                .get(&node_id)
                .and_then(|a| a.scrolls.clone());
            if let Some(cb) = cb {
                cb((dx, dy));
            }
        }
        "pinch" => {
            let by = msg["by"].as_f64().unwrap_or(0.0);
            let cb = cell
                .borrow()
                .reg
                .acts
                .get(&node_id)
                .and_then(|a| a.pinch.clone());
            if let Some(cb) = cb {
                cb(by);
            }
        }
        "fieldChange" => {
            let value = msg["value"].as_str().unwrap_or("").to_owned();
            let caret = msg["caret"].as_u64().unwrap_or(0) as usize;
            let sel_start = msg["s0"].as_u64().unwrap_or(caret as u64) as usize;
            let sel_end = msg["s1"].as_u64().unwrap_or(caret as u64) as usize;
            let seq = msg["seq"].as_u64();
            let (edited, changed) = {
                let mut inner = cell.borrow_mut();
                if let Some(fs) = inner.reg.fields.get_mut(&node_id) {
                    fs.last_value = value.clone();
                    fs.last_caret = caret;
                    fs.last_sel = (sel_start, sel_end);
                    if let Some(seq) = seq {
                        fs.last_seq = fs.last_seq.max(seq);
                    }
                    (fs.field.edited.clone(), fs.field.changed.clone())
                } else {
                    (None, None)
                }
            };
            if let Some(cb) = edited {
                cb((value, caret));
            } else if let Some(cb) = changed {
                cb(value);
            }
        }
        "fieldSelect" => {
            let caret = msg["caret"].as_u64().unwrap_or(0) as usize;
            let s0 = msg["s0"].as_u64().unwrap_or(caret as u64) as usize;
            let s1 = msg["s1"].as_u64().unwrap_or(caret as u64) as usize;
            let edited = {
                let mut inner = cell.borrow_mut();
                if let Some(fs) = inner.reg.fields.get_mut(&node_id) {
                    fs.last_caret = caret;
                    fs.last_sel = (s0, s1);
                    fs.field
                        .edited
                        .clone()
                        .map(|cb| (cb, fs.last_value.clone()))
                } else {
                    None
                }
            };
            if let Some((cb, val)) = edited {
                cb((val, caret));
            }
        }
        "fieldKey" => {
            if let Some(key) = parse_field_key(msg) {
                let cb = cell
                    .borrow()
                    .reg
                    .fields
                    .get(&node_id)
                    .and_then(|fs| fs.field.key.clone());
                if let Some(cb) = cb {
                    let _ = cb(key);
                }
            }
        }
        "fieldBlur" => {
            let cb = cell
                .borrow()
                .reg
                .fields
                .get(&node_id)
                .and_then(|fs| fs.field.blurred.clone());
            if let Some(cb) = cb {
                cb(());
            }
        }
        "fieldPaste" => {
            let pasted = if let Some(b64) = msg["png"].as_str() {
                STANDARD.decode(b64).ok().map(Pasted::Picture)
            } else if let Some(arr) = msg["files"].as_array() {
                let files: Vec<String> = arr
                    .iter()
                    .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                    .collect();
                (!files.is_empty()).then_some(Pasted::Files(files))
            } else {
                // Check Windows native clipboard for files/pictures/text if JS saw empty text.
                let text = msg["text"].as_str().unwrap_or("");
                if text.is_empty() {
                    let files = crate::clipboard::files();
                    if !files.is_empty() {
                        Some(Pasted::Files(files))
                    } else if let Some(png) = crate::clipboard::picture() {
                        Some(Pasted::Picture(png))
                    } else {
                        let plain = crate::clipboard::read();
                        (!plain.is_empty()).then_some(Pasted::Text(plain))
                    }
                } else {
                    Some(Pasted::Text(text.to_owned()))
                }
            };
            if let Some(pasted) = pasted {
                deliver_field_paste(cell, node_id, pasted);
            }
        }
        "fieldMenu" => {
            let x = msg["x"].as_f64().unwrap_or(0.0);
            let y = msg["y"].as_f64().unwrap_or(0.0);
            let selected = msg["selected"].as_str().unwrap_or("").to_owned();
            let has_selection = msg["hasSelection"]
                .as_bool()
                .unwrap_or(!selected.is_empty());
            let can_edit = msg["canEdit"].as_bool().unwrap_or(true);
            let has_value = msg["hasValue"].as_bool().unwrap_or(false);
            let win = cell.borrow().window.clone();
            let Some(win) = win else { return };
            let win_cut = Rc::clone(&win);
            let win_all = Rc::clone(&win);
            let cell_paste = Rc::clone(cell);
            let copy_text = selected;
            let items: Vec<menu::Item> = vec![
                menu::act("剪切 / Cut", move || {
                    win_cut.post(&json!({ "op": "fieldEdit", "id": node_id, "action": "cut" }));
                })
                .shortcut("Ctrl+X")
                .enabled(can_edit && has_selection)
                .into(),
                menu::act("复制 / Copy", move || {
                    if !copy_text.is_empty() {
                        crate::clipboard::write(&copy_text);
                    }
                })
                .shortcut("Ctrl+C")
                .enabled(has_selection)
                .into(),
                menu::act("粘贴 / Paste", move || {
                    paste_clipboard_into_field(&cell_paste, node_id);
                })
                .shortcut("Ctrl+V")
                .enabled(can_edit)
                .into(),
                menu::Item::Line,
                menu::act("全选 / Select All", move || {
                    win_all
                        .post(&json!({ "op": "fieldEdit", "id": node_id, "action": "selectAll" }));
                })
                .shortcut("Ctrl+A")
                .enabled(has_value)
                .into(),
            ];
            crate::win::menu::open_at_window(&win, &items, x, y);
        }
        "switch" => {
            let on = msg["on"].as_bool().unwrap_or(false);
            let cb = cell
                .borrow()
                .reg
                .switches
                .get(&node_id)
                .and_then(|s| s.changed.clone());
            if let Some(cb) = cb {
                cb(on);
            }
        }
        "richFollow" => {
            if let Some(url) = msg["url"].as_str() {
                let cb = cell
                    .borrow()
                    .reg
                    .riches
                    .get(&node_id)
                    .and_then(|r| r.rich.follow.clone());
                if let Some(cb) = cb {
                    cb(url.to_owned());
                }
            }
        }
        "richPick" => {
            let a = msg["a"].as_u64().unwrap_or(0) as usize;
            let b = msg["b"].as_u64().unwrap_or(0) as usize;
            let cb = cell
                .borrow()
                .reg
                .riches
                .get(&node_id)
                .and_then(|r| r.rich.picked.clone());
            if let Some(cb) = cb {
                cb((a, b));
            }
        }
        "richSelect" => {
            let sel = msg["text"]
                .as_str()
                .filter(|t| !t.is_empty())
                .map(|t| Selected {
                    text: t.to_owned(),
                    first: msg["first"].as_u64().unwrap_or(0) as usize,
                    last: msg["last"].as_u64().unwrap_or(0) as usize,
                });
            if let Some(rs) = cell.borrow_mut().reg.riches.get_mut(&node_id) {
                rs.last_selected = sel;
            }
        }
        "richMenu" => {
            let x = msg["x"].as_f64().unwrap_or(0.0);
            let y = msg["y"].as_f64().unwrap_or(0.0);
            let selected = msg["text"]
                .as_str()
                .filter(|t| !t.is_empty())
                .map(|t| Selected {
                    text: t.to_owned(),
                    first: msg["first"].as_u64().unwrap_or(0) as usize,
                    last: msg["last"].as_u64().unwrap_or(0) as usize,
                });
            let link = msg["link"].as_str().map(ToOwned::to_owned);
            let (menu_cb, offer, win) = {
                let inner = cell.borrow();
                let r = inner.reg.riches.get(&node_id);
                (
                    r.and_then(|it| it.rich.menu.clone()),
                    r.and_then(|it| it.rich.offer.clone()),
                    inner.window.clone(),
                )
            };
            let Some(win) = win else { return };
            let mut items = menu_cb
                .map(|f| {
                    f(Pointed {
                        selected: selected.clone(),
                        link,
                    })
                })
                .unwrap_or_default();
            if let Some(sel) = selected {
                if !items.is_empty() {
                    items.push(menu::Item::Line);
                }
                if let Some(offer) = offer {
                    let act = Rc::clone(&offer.act);
                    let sel_clone = sel.clone();
                    items.push(
                        menu::act(offer.title, move || act(sel_clone.clone()))
                            .symbol(&offer.symbol)
                            .shortcut(offer.shortcut)
                            .into(),
                    );
                }
                let copy_text = sel.text;
                items.push(
                    menu::act("复制 / Copy", move || crate::clipboard::write(&copy_text))
                        .symbol("doc.on.doc")
                        .shortcut("Ctrl+C")
                        .into(),
                );
            }
            if !items.is_empty() {
                crate::win::menu::open_at_window(&win, &items, x, y);
            }
        }
        "listScroll" => {
            let scroll_top = msg["top"].as_f64().unwrap_or(0.0).max(0.0);
            let viewport_h = msg["vh"].as_f64().unwrap_or(640.0).max(16.0);
            let (scrolled_cb, moves_cb, scrolled_val) = {
                let mut inner = cell.borrow_mut();
                let tree_id = inner.tree_id;
                let window = inner.window.clone();
                let Some(mut slot) = inner.reg.lists.remove(&node_id) else {
                    return;
                };
                let resized = (slot.viewport_h - viewport_h).abs() > 0.5;
                let old_limit = (slot.offsets.end() + slot.list.margin - slot.viewport_h).max(0.0);
                let moved = msg["moved"] != false && (slot.scroll_top - scroll_top).abs() > 0.1;
                if moved {
                    slot.follows =
                        follows_after_move(slot.follows, slot.scroll_top, scroll_top, old_limit);
                    slot.revealed = slot.list.reveal.map(|it| it.0);
                    slot.scroll_top = scroll_top;
                }
                slot.viewport_h = viewport_h;
                update_list_place(&mut slot);
                let mut measured = Vec::new();
                if let Some(reported) = msg["heights"].as_object() {
                    // The index is a hint. Reject measurements for recycled or shifted rows.
                    for (key, pair) in reported {
                        let (Some(at), Some(h)) =
                            (pair[0].as_u64().map(|v| v as usize), pair[1].as_f64())
                        else {
                            continue;
                        };
                        if h >= 1.0 && h.is_finite() && slot.keys.get(at) == Some(key) {
                            slot.heights.insert(key.clone(), h);
                            measured.push((at, h));
                        }
                    }
                }
                measured.sort_unstable_by_key(|it| it.0);
                let changed = slot.offsets.measure(&measured);
                let total = slot.offsets.end() + slot.list.margin;
                if resized
                    || changed
                    || !buffered(slot.scroll_top, viewport_h, slot.band.0, slot.band.1, total)
                {
                    let mut old: HashMap<_, _> = inner
                        .root
                        .as_mut()
                        .and_then(|r| list_meta(r, node_id))
                        .map(|n| std::mem::take(&mut n.list_rows))
                        .unwrap_or_default()
                        .into_iter()
                        .map(|(_, key, _, row)| (key, row))
                        .collect();
                    let mut build = Builder {
                        tree_id,
                        window: window.clone(),
                        reg: &mut inner.reg,
                        prev_fields: HashMap::new(),
                        prev_lists: HashMap::new(),
                        used_lists: HashMap::new(),
                    };
                    let (list_json, rows) = build.materialize_list(node_id, &mut slot, &mut old);
                    let nested = build.used_lists;
                    forget_rows(&mut inner.reg, old);
                    inner.reg.lists.extend(nested);
                    if let Some(meta) = inner.root.as_mut().and_then(|n| list_meta(n, node_id)) {
                        meta.list_rows = rows;
                    }
                    if let Some(win) = &window {
                        win.post(
                            &json!({"op":"listPatch","tree":tree_id,"id":node_id,"ls":list_json}),
                        );
                    }
                }
                let limit = (total - viewport_h).max(0.0);
                let scrolled = Scrolled {
                    nears_start: slot.scroll_top <= viewport_h * AHEAD,
                    nears_end: limit - slot.scroll_top <= viewport_h * AHEAD,
                    at_end: limit - slot.scroll_top <= NEAR && (!slot.list.follow || slot.follows),
                };
                let notify_scrolled = if slot.told.replace(scrolled) != Some(scrolled) {
                    slot.list.scrolled.clone()
                } else {
                    None
                };
                let notify_moves = if moved { slot.list.moves.clone() } else { None };
                inner.reg.lists.insert(node_id, slot);
                (notify_scrolled, notify_moves, scrolled)
            };
            if let Some(cb) = scrolled_cb {
                cb(scrolled_val);
            }
            if let Some(cb) = moves_cb {
                cb(());
            }
        }
        _ => {}
    }
}

fn parse_click(msg: &Value) -> Click {
    Click {
        count: msg["count"].as_u64().unwrap_or(1).max(1) as usize,
        command: msg["cmd"].as_bool().unwrap_or(false),
        shift: msg["shift"].as_bool().unwrap_or(false),
        option: msg["alt"].as_bool().unwrap_or(false),
        control: msg["ctrl"].as_bool().unwrap_or(false),
        x: msg["x"].as_f64().unwrap_or(0.0),
        y: msg["y"].as_f64().unwrap_or(0.0),
    }
}

fn parse_field_key(msg: &Value) -> Option<Key> {
    Some(match msg["key"].as_str()? {
        "enter" => Key::Enter {
            command: msg["cmd"].as_bool().unwrap_or(false),
            shift: msg["shift"].as_bool().unwrap_or(false),
            option: msg["alt"].as_bool().unwrap_or(false),
        },
        "escape" => Key::Escape,
        "up" => Key::Up,
        "down" => Key::Down,
        "first" => Key::First,
        "last" => Key::Last,
        "tab" => Key::Tab,
        "backTab" => Key::BackTab,
        "backspaceAtStart" => Key::BackspaceAtStart,
        "shiftDelete" => Key::ShiftDelete,
        _ => return None,
    })
}

// ---- Tree Traversal Helpers ----

fn collect_seen(node: &NodeMeta, win: Option<&WinWindow>, depth: usize, out: &mut Vec<Seen>) {
    let frame = win
        .and_then(|w| w.node_rect(node.id))
        .unwrap_or((0.0, 0.0, 0.0, 0.0));
    let text = if let Some((_, nat)) = &node.native {
        nat.describe()
    } else {
        node.text.clone()
    };
    out.push(Seen {
        depth,
        kind: node.kind,
        name: node.name.clone(),
        text,
        frame,
        clicks: node.acts.click.is_some() || node.acts.opens,
    });
    for child in &node.children {
        collect_seen(child, win, depth + 1, out);
    }
    for (_, _, _, row) in &node.list_rows {
        collect_seen(row, win, depth + 1, out);
    }
    if let Some((_, nat)) = &node.native {
        nat.trees(&mut |sub| {
            for mut s in sub.see() {
                s.depth += depth + 1;
                out.push(s);
            }
        });
    }
}

fn find_node(node: &NodeMeta, pred: &impl Fn(&NodeMeta) -> bool) -> Option<u64> {
    if pred(node) {
        return Some(node.id);
    }
    for child in &node.children {
        if let Some(found) = find_node(child, pred) {
            return Some(found);
        }
    }
    for (_, _, _, row) in &node.list_rows {
        if let Some(found) = find_node(row, pred) {
            return Some(found);
        }
    }
    None
}

fn gather_nodes(node: &NodeMeta, pred: &impl Fn(&NodeMeta) -> bool, out: &mut Vec<u64>) {
    if pred(node) {
        out.push(node.id);
    }
    for child in &node.children {
        gather_nodes(child, pred, out);
    }
    for (_, _, _, row) in &node.list_rows {
        gather_nodes(row, pred, out);
    }
}

fn find_path_by_name<'a>(node: &'a NodeMeta, name: &str, path: &mut Vec<&'a NodeMeta>) -> bool {
    path.push(node);
    if node.name.as_deref() == Some(name) {
        return true;
    }
    for child in &node.children {
        if find_path_by_name(child, name, path) {
            return true;
        }
    }
    for (_, _, _, row) in &node.list_rows {
        if find_path_by_name(row, name, path) {
            return true;
        }
    }
    path.pop();
    false
}

fn find_path_by_id<'a>(node: &'a NodeMeta, id: u64, path: &mut Vec<&'a NodeMeta>) -> bool {
    path.push(node);
    if node.id == id {
        return true;
    }
    for child in &node.children {
        if find_path_by_id(child, id, path) {
            return true;
        }
    }
    for (_, _, _, row) in &node.list_rows {
        if find_path_by_id(row, id, path) {
            return true;
        }
    }
    path.pop();
    false
}

fn subtree_contains_key_and_node(node: &NodeMeta, key: &str, target: u64) -> bool {
    if node.key.as_deref() == Some(key) {
        return contains_id(node, target);
    }
    for child in &node.children {
        if subtree_contains_key_and_node(child, key, target) {
            return true;
        }
    }
    for (_, _, _, row) in &node.list_rows {
        if subtree_contains_key_and_node(row, key, target) {
            return true;
        }
    }
    false
}

fn contains_id(node: &NodeMeta, target: u64) -> bool {
    if node.id == target {
        return true;
    }
    if let Some((nid, _)) = &node.native {
        if *nid == target {
            return true;
        }
    }
    node.children.iter().any(|c| contains_id(c, target))
        || node
            .list_rows
            .iter()
            .any(|(_, _, _, r)| contains_id(r, target))
}

// ---- JSON Serializers for Element / Style / Look / Acts / Words / Rich / Sketch ----

fn content_kind(content: &Content) -> &'static str {
    match content {
        Content::Group(_) => "pane",
        Content::Words(_) => "label",
        Content::Rich(_) => "rich",
        Content::Icon(_) => "icon",
        Content::Picture(_) => "picture",
        Content::Ring(_) => "ring",
        Content::Sketch(_) => "sketch",
        Content::Field(f) if f.multiline => "area",
        Content::Field(_) => "field",
        Content::Switch(_) => "switch",
        Content::Scroll { .. } => "scroll",
        Content::List(_) => "list",
        Content::Native(_) => "native",
        Content::Spinner => "spinner",
    }
}

fn encode_art_url(bytes: &[u8]) -> String {
    let head = std::str::from_utf8(&bytes[..bytes.len().min(64)]).unwrap_or("");
    let mime = if head.trim_start().starts_with('<') {
        "image/svg+xml"
    } else {
        "image/png"
    };
    format!("data:{mime};base64,{}", STANDARD.encode(bytes))
}

fn thickness_num(t: Thickness) -> u16 {
    match t {
        Thickness::Regular => 400,
        Thickness::Medium => 500,
        Thickness::Semibold => 600,
        Thickness::Bold => 700,
    }
}

fn align_str(a: Align) -> &'static str {
    match a {
        Align::Start => "left",
        Align::Center => "center",
        Align::End => "right",
    }
}

fn compact_css(raw: taffy::CompactLength) -> Option<String> {
    match raw.tag() {
        taffy::CompactLength::LENGTH_TAG => Some(format!("{}px", raw.value())),
        taffy::CompactLength::PERCENT_TAG => Some(format!("{}%", raw.value() * 100.0)),
        _ => None,
    }
}

fn dim_css(d: Dimension) -> Option<String> {
    if d.is_auto() {
        return None;
    }
    compact_css(d.into_raw())
}

fn lp_css(v: LengthPercentage) -> String {
    compact_css(v.into_raw()).unwrap_or_else(|| "0px".into())
}

fn lpa_css(v: LengthPercentageAuto) -> Option<String> {
    if v.is_auto() {
        return None;
    }
    compact_css(v.into_raw())
}

fn align_items_css(ai: AlignItems) -> Option<&'static str> {
    if ai == AlignItems::START || ai == AlignItems::FLEX_START {
        Some("flex-start")
    } else if ai == AlignItems::END || ai == AlignItems::FLEX_END {
        Some("flex-end")
    } else if ai == AlignItems::CENTER {
        Some("center")
    } else if ai == AlignItems::BASELINE {
        Some("baseline")
    } else if ai == AlignItems::STRETCH {
        Some("stretch")
    } else {
        None
    }
}

fn align_content_css(ac: AlignContent) -> Option<&'static str> {
    if ac == AlignContent::START || ac == AlignContent::FLEX_START {
        Some("flex-start")
    } else if ac == AlignContent::END || ac == AlignContent::FLEX_END {
        Some("flex-end")
    } else if ac == AlignContent::CENTER {
        Some("center")
    } else if ac == AlignContent::STRETCH {
        Some("stretch")
    } else if ac == AlignContent::SPACE_BETWEEN {
        Some("space-between")
    } else if ac == AlignContent::SPACE_EVENLY {
        Some("space-evenly")
    } else if ac == AlignContent::SPACE_AROUND {
        Some("space-around")
    } else {
        None
    }
}

fn overflow_css(o: Overflow) -> &'static str {
    match o {
        Overflow::Visible => "visible",
        Overflow::Clip | Overflow::Hidden => "hidden",
        Overflow::Scroll => "auto",
    }
}

fn style_json(st: &taffy::Style) -> Value {
    let mut m = serde_json::Map::new();
    match st.display {
        Display::None => {
            m.insert("display".into(), json!("none"));
        }
        _ => {
            m.insert("display".into(), json!("flex"));
        }
    }
    m.insert(
        "position".into(),
        json!(match st.position {
            Position::Absolute => "absolute",
            Position::Fixed => "fixed",
            Position::Sticky => "sticky",
            Position::Static => "static",
            Position::Relative => "relative",
        }),
    );
    m.insert(
        "flexDirection".into(),
        json!(match st.flex_direction {
            FlexDirection::Row => "row",
            FlexDirection::Column => "column",
            FlexDirection::RowReverse => "row-reverse",
            FlexDirection::ColumnReverse => "column-reverse",
        }),
    );
    if st.flex_wrap != FlexWrap::NoWrap {
        m.insert(
            "flexWrap".into(),
            json!(match st.flex_wrap {
                FlexWrap::Wrap | FlexWrap::Balance => "wrap",
                FlexWrap::WrapReverse | FlexWrap::BalanceReverse => "wrap-reverse",
                FlexWrap::NoWrap => "nowrap",
            }),
        );
    }
    if let Some(s) = align_items_css(st.align_items) {
        m.insert("alignItems".into(), json!(s));
    }
    if let Some(aself) = st.align_self.and_then(|v: AlignSelf| align_items_css(v)) {
        m.insert("alignSelf".into(), json!(aself));
    }
    if let Some(s) = align_content_css(st.align_content) {
        m.insert("alignContent".into(), json!(s));
    }
    if let Some(s) = align_content_css(st.justify_content) {
        m.insert("justifyContent".into(), json!(s));
    }
    if st.flex_grow != 0.0 {
        m.insert("flexGrow".into(), json!(st.flex_grow));
    }
    // Always send flexShrink because element.rs defaults to 0.0 (unlike CSS default 1.0).
    m.insert("flexShrink".into(), json!(st.flex_shrink));
    if let Some(fb) = dim_css(st.flex_basis) {
        m.insert("flexBasis".into(), json!(fb));
    }
    if let Some(w) = dim_css(st.size.width) {
        m.insert("width".into(), json!(w));
    }
    if let Some(h) = dim_css(st.size.height) {
        m.insert("height".into(), json!(h));
    }
    if let Some(w) = lpa_css(st.min_size.width) {
        m.insert("minWidth".into(), json!(w));
    }
    if let Some(h) = lpa_css(st.min_size.height) {
        m.insert("minHeight".into(), json!(h));
    }
    if let Some(w) = lpa_css(st.max_size.width) {
        m.insert("maxWidth".into(), json!(w));
    }
    if let Some(h) = lpa_css(st.max_size.height) {
        m.insert("maxHeight".into(), json!(h));
    }
    let pt = lp_css(st.padding.top);
    let pr = lp_css(st.padding.right);
    let pb = lp_css(st.padding.bottom);
    let pl = lp_css(st.padding.left);
    if pt != "0px" || pr != "0px" || pb != "0px" || pl != "0px" {
        m.insert("padding".into(), json!(format!("{pt} {pr} {pb} {pl}")));
    }
    if let Some(v) = lpa_css(st.margin.top) {
        m.insert("marginTop".into(), json!(v));
    }
    if let Some(v) = lpa_css(st.margin.right) {
        m.insert("marginRight".into(), json!(v));
    }
    if let Some(v) = lpa_css(st.margin.bottom) {
        m.insert("marginBottom".into(), json!(v));
    }
    if let Some(v) = lpa_css(st.margin.left) {
        m.insert("marginLeft".into(), json!(v));
    }
    if let Some(v) = lpa_css(st.inset.top) {
        m.insert("top".into(), json!(v));
    }
    if let Some(v) = lpa_css(st.inset.right) {
        m.insert("right".into(), json!(v));
    }
    if let Some(v) = lpa_css(st.inset.bottom) {
        m.insert("bottom".into(), json!(v));
    }
    if let Some(v) = lpa_css(st.inset.left) {
        m.insert("left".into(), json!(v));
    }
    let gx = lp_css(st.gap.width);
    let gy = lp_css(st.gap.height);
    if gx != "0px" {
        m.insert("columnGap".into(), json!(gx));
    }
    if gy != "0px" {
        m.insert("rowGap".into(), json!(gy));
    }
    if st.overflow.x != Overflow::Visible {
        m.insert("overflowX".into(), json!(overflow_css(st.overflow.x)));
    }
    if st.overflow.y != Overflow::Visible {
        m.insert("overflowY".into(), json!(overflow_css(st.overflow.y)));
    }
    if let Some(ar) = st.aspect_ratio {
        m.insert("aspectRatio".into(), json!(ar));
    }
    let _ = JustifyContent::CENTER;
    Value::Object(m)
}

fn look_json(look: &Look) -> Option<Value> {
    if *look == Look::default() {
        return None;
    }
    let mut m = serde_json::Map::new();
    if let Some(c) = look.background {
        m.insert("bg".into(), json!(c.css()));
    }
    if let Some(c) = look.hover {
        m.insert("hv".into(), json!(c.css()));
    }
    if let Some(c) = look.pressed {
        m.insert("pr".into(), json!(c.css()));
    }
    if let Some(c) = look.border {
        m.insert("bd".into(), json!(c.css()));
    }
    if look.radius > 0.0 {
        m.insert("r".into(), json!(look.radius));
    }
    if (look.opacity - 1.0).abs() > 0.001 {
        m.insert("op".into(), json!(look.opacity));
    }
    if look.fade_in {
        m.insert("fade".into(), json!(true));
    }
    if look.shadow {
        m.insert("sh".into(), json!(true));
    }
    if look.clips {
        m.insert("cl".into(), json!(true));
    }
    Some(Value::Object(m))
}

fn acts_json(acts: &Acts) -> Option<Value> {
    let mut m = serde_json::Map::new();
    if acts.click.is_some() || acts.opens {
        m.insert("ck".into(), json!(true));
    }
    if acts.menu.is_some() {
        m.insert("mn".into(), json!(true));
    }
    if acts.drag.is_some() {
        m.insert("dg".into(), json!(true));
    }
    if acts.hover.is_some() {
        m.insert("hv".into(), json!(true));
    }
    if acts.middle.is_some() {
        m.insert("md".into(), json!(true));
    }
    if acts.moves_window {
        m.insert("mw".into(), json!(true));
    }
    if acts.drop.is_some() {
        m.insert("dp".into(), json!(true));
    }
    if acts.wheel.is_some() {
        m.insert("wh".into(), json!(true));
    }
    if acts.scrolls.is_some() {
        m.insert("sc".into(), json!(true));
    }
    if acts.shares_wheel {
        m.insert("sw".into(), json!(true));
    }
    if acts.pinch.is_some() {
        m.insert("pn".into(), json!(true));
    }
    if let Some(cur) = acts.cursor {
        m.insert(
            "cu".into(),
            json!(match cur {
                Cursor::Arrow => "default",
                Cursor::Hand => "pointer",
                Cursor::Text => "text",
                Cursor::ResizeColumns => "col-resize",
                Cursor::ResizeRows => "row-resize",
            }),
        );
    }
    if acts.through {
        m.insert("th".into(), json!(true));
    }
    if m.is_empty() {
        None
    } else {
        Some(Value::Object(m))
    }
}

fn spans_json(spans: &[Span]) -> Value {
    Value::Array(
        spans
            .iter()
            .map(|s| {
                let mut m = serde_json::Map::new();
                m.insert("t".into(), json!(s.text));
                if let Some(c) = s.color {
                    m.insert("c".into(), json!(c.css()));
                }
                if let Some(bg) = s.background {
                    m.insert("bg".into(), json!(bg.css()));
                }
                if let Some(wt) = s.thickness {
                    m.insert("wt".into(), json!(thickness_num(wt)));
                }
                if s.mono {
                    m.insert("mo".into(), json!(true));
                }
                if s.italic {
                    m.insert("it".into(), json!(true));
                }
                if s.strike {
                    m.insert("st".into(), json!(true));
                }
                if s.underline {
                    m.insert("ul".into(), json!(true));
                }
                if let Some(link) = &s.link {
                    m.insert("lk".into(), json!(link));
                }
                Value::Object(m)
            })
            .collect(),
    )
}

fn words_json(w: &Words) -> Value {
    json!({
        "sp": spans_json(&w.spans),
        "sz": w.size,
        "wt": thickness_num(w.thickness),
        "mo": w.mono,
        "c": w.color.css(),
        "ln": w.lines,
        "al": align_str(w.align),
    })
}

fn rich_json(r: &Rich) -> Value {
    let ps: Vec<Value> = r
        .paragraphs
        .iter()
        .map(|p| {
            let mut m = serde_json::Map::new();
            m.insert("sp".into(), spans_json(&p.spans));
            m.insert("sz".into(), json!(p.size));
            m.insert("lh".into(), json!(p.line_height));
            m.insert("wt".into(), json!(thickness_num(p.thickness)));
            if let Some(mk) = &p.marker {
                m.insert("mk".into(), json!(mk));
            }
            if p.inset != 0.0 {
                m.insert("in".into(), json!(p.inset));
            }
            if p.above != 0.0 {
                m.insert("ab".into(), json!(p.above));
            }
            if p.align != Align::Start {
                m.insert("al".into(), json!(align_str(p.align)));
            }
            if let Some(code) = &p.code {
                m.insert("cd".into(), json!(code.as_ref()));
            }
            if let Some(mg) = &p.margin {
                m.insert(
                    "mg".into(),
                    json!({
                        "bk": mg.back.map(|c| c.css()),
                        "bs": mg.beside.map(|c| c.css()),
                        "c": mg.color.css(),
                        "nt": mg.notes,
                    }),
                );
            }
            Value::Object(m)
        })
        .collect();
    json!({
        "ps": ps,
        "c": r.color.css(),
        "lk": r.links.css(),
        "wr": r.wraps,
        "pk": r.picked.is_some(),
        "mn": r.menu.is_some() || r.offer.is_some(),
    })
}

fn deliver_field_paste(cell: &Rc<RefCell<TreeInner>>, node_id: u64, pasted: Pasted) {
    let fallback_text = match &pasted {
        Pasted::Text(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    };
    let (cb, win) = {
        let inner = cell.borrow();
        (
            inner
                .reg
                .fields
                .get(&node_id)
                .and_then(|fs| fs.field.pasted.clone()),
            inner.window.clone(),
        )
    };
    let taken = cb.is_some_and(|cb| cb(pasted));
    if !taken {
        if let (Some(text), Some(win)) = (fallback_text, win) {
            win.post(&json!({ "op": "fieldInsert", "id": node_id, "text": text }));
        }
    }
}

fn is_image_metadata_text(plain: &str) -> bool {
    let trimmed = plain.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.contains(['\n', '\r', '\t']) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if (lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("file://"))
        && !trimmed.contains(' ')
    {
        return true;
    }
    [
        ".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".heic", ".tiff", ".tif", ".svg",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

fn paste_clipboard_into_field(cell: &Rc<RefCell<TreeInner>>, node_id: u64) {
    let files = crate::clipboard::files();
    if !files.is_empty() {
        deliver_field_paste(cell, node_id, Pasted::Files(files));
        return;
    }
    let plain = crate::clipboard::read();
    if is_image_metadata_text(&plain) {
        if let Some(png) = crate::clipboard::picture() {
            deliver_field_paste(cell, node_id, Pasted::Picture(png));
            return;
        }
    }
    if !plain.is_empty() {
        deliver_field_paste(cell, node_id, Pasted::Text(plain));
    }
}

/// Pastes from the Windows clipboard into the focused `Field` node if one is registered in any tree.
pub(crate) fn paste_into_focused_field(node_id: u64) -> bool {
    let found = TREES.with_borrow(|map| {
        for weak in map.values() {
            if let Some(cell) = weak.upgrade() {
                if cell.borrow().reg.fields.contains_key(&node_id) {
                    return Some(cell);
                }
            }
        }
        None
    });
    if let Some(cell) = found {
        paste_clipboard_into_field(&cell, node_id);
        true
    } else {
        false
    }
}

fn strokes_json(strokes: &[Stroke]) -> Value {
    Value::Array(
        strokes
            .iter()
            .map(|s| match s {
                Stroke::Line {
                    points,
                    color,
                    width,
                    round,
                } => {
                    json!({ "k": "line", "pts": points, "c": color.css(), "w": width, "r": round })
                }
                Stroke::Dot { at, radius, color } => {
                    json!({ "k": "dot", "at": at, "r": radius, "c": color.css() })
                }
                Stroke::Ink {
                    points,
                    color,
                    width,
                } => json!({ "k": "ink", "pts": points, "c": color.css(), "w": width }),
                Stroke::Outline {
                    from,
                    to,
                    color,
                    width,
                    oval,
                } => json!({
                    "k": if *oval { "oval" } else { "rect" },
                    "a": from, "b": to, "c": color.css(), "w": width
                }),
                Stroke::Letters {
                    at,
                    text,
                    size,
                    color,
                } => json!({ "k": "text", "at": at, "t": text, "sz": size, "c": color.css() }),
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::element::row;

    #[test]
    fn serializes_taffy_dimensions_padding_and_gaps() {
        let el = row([])
            .width(240.0)
            .height(32.0)
            .min_width(120.0)
            .max_width(480.0)
            .pad(4.0, 8.0, 6.0, 12.0)
            .gap(10.0);
        let st = style_json(&el.style);
        assert_eq!(st["width"], "240px");
        assert_eq!(st["height"], "32px");
        assert_eq!(st["minWidth"], "120px");
        assert_eq!(st["maxWidth"], "480px");
        assert_eq!(st["padding"], "4px 8px 6px 12px");
        assert_eq!(st["columnGap"], "10px");
        assert_eq!(st["rowGap"], "10px");

        let covered = row([]).cover().full_width();
        let cov = style_json(&covered.style);
        assert_eq!(cov["position"], "absolute");
        assert_eq!(cov["top"], "0px");
        assert_eq!(cov["right"], "0px");
        assert_eq!(cov["bottom"], "0px");
        assert_eq!(cov["left"], "0px");
        assert_eq!(cov["width"], "100%");
    }
}
