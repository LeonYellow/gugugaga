//! Themed floating context menus rendered inside the Windows WebView2 surface.

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;

use crate::menu::{Art, Item};
use crate::win::{WinView, WinWindow};

thread_local! {
    static OPEN_ACTS: RefCell<Vec<Rc<dyn Fn()>>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn open(items: &[Item], view: &WinView, x: f64, y: f64) {
    let Some(win) = view.window() else { return };
    let (wx, wy) = view.convert_to_window(x, y, &win);
    open_at_window(&win, items, wx, wy);
}

pub(crate) fn open_at_window(window: &WinWindow, items: &[Item], x: f64, y: f64) {
    let mut acts = Vec::new();
    let payload = serialize_items(items, &mut acts);
    OPEN_ACTS.with_borrow_mut(|slot| *slot = acts);
    window.post(&json!({
        "op": "menuOpen",
        "x": x,
        "y": y,
        "items": payload,
    }));
}

pub(crate) fn choose_open(index: usize) {
    let action = OPEN_ACTS.with_borrow_mut(|acts| {
        let act = acts.get(index).cloned();
        acts.clear();
        act
    });
    if let Some(act) = action {
        crate::views::let_go();
        act();
    }
}

pub(crate) fn clear_open() {
    OPEN_ACTS.with_borrow_mut(|acts| acts.clear());
}

fn serialize_items(items: &[Item], acts: &mut Vec<Rc<dyn Fn()>>) -> Vec<Value> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Item::Line => out.push(json!({ "k": "line" })),
            Item::Heading(title) => out.push(json!({ "k": "heading", "title": title })),
            Item::Group { title, items } => {
                let children = serialize_items(items, acts);
                out.push(json!({ "k": "group", "title": title, "items": children }));
            }
            Item::Act(act) => {
                let index = acts.len();
                acts.push(Rc::clone(&act.run));
                let art = act.art.as_ref().map(|Art { data, plain }| {
                    let is_svg = data
                        .get(..64)
                        .and_then(|b| std::str::from_utf8(b).ok())
                        .is_some_and(|s| s.trim_start().starts_with('<'));
                    let mime = if is_svg { "image/svg+xml" } else { "image/png" };
                    json!({
                        "url": format!("data:{mime};base64,{}", STANDARD.encode(data.as_slice())),
                        "plain": plain,
                    })
                });
                out.push(json!({
                    "k": "act",
                    "i": index,
                    "title": act.title,
                    "symbol": act.symbol,
                    "color": act.color.map(|c| c.css()),
                    "art": art,
                    "checked": act.checked,
                    "enabled": act.enabled,
                    "shortcut": format_shortcut(&act.shortcut),
                    "about": act.about,
                }));
            }
        }
    }
    out
}

fn format_shortcut(shortcut: &str) -> String {
    if shortcut.is_empty() {
        return String::new();
    }
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut rest = String::new();
    for ch in shortcut.chars() {
        match ch {
            '⌘' | '⌃' => ctrl = true,
            '⌥' => alt = true,
            '⇧' => shift = true,
            '↩' => rest.push_str("Enter"),
            '⌫' => rest.push_str("Backspace"),
            '⎋' => rest.push_str("Esc"),
            '⇥' => rest.push_str("Tab"),
            other => rest.push(other),
        }
    }
    let mut parts: Vec<&str> = Vec::new();
    if ctrl {
        parts.push("Ctrl");
    }
    if alt {
        parts.push("Alt");
    }
    if shift {
        parts.push("Shift");
    }
    if !rest.is_empty() {
        parts.push(&rest);
    }
    parts.join("+")
}
