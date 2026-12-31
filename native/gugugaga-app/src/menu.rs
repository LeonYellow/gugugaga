//! The menu bar and context menus, built from the backend's description.

use muda::accelerator::{Accelerator, KeyAccelerator};
#[cfg(target_os = "macos")]
use muda::accelerator::{Key, Modifiers};
use muda::{
    AboutMetadata, CheckMenuItem, ContextMenu, IsMenuItem, Menu, MenuItem, PredefinedMenuItem,
    Submenu,
};
use serde_json::Value;
use tao::dpi::LogicalPosition;

use crate::windows::Windows;

#[derive(Default)]
pub struct Menus {
    // A native menu stops working once these are dropped.
    bar: Option<Menu>,
    popup: Option<Submenu>,
}

impl Menus {
    pub fn handle(&mut self, op: &str, message: &Value, windows: &Windows) -> Option<Value> {
        let items = message["items"].as_array()?;
        match op {
            "menu.set" => {
                let bar = Menu::new();
                for item in items {
                    let submenu = submenu(item);
                    let _ = bar.append(&submenu);
                }
                #[cfg(target_os = "macos")]
                {
                    bar.init_for_nsapp();
                    for (item, kind) in items.iter().zip(bar.items()) {
                        match (item["role"].as_str(), kind.as_submenu()) {
                            (Some("window" | "windowMenu"), Some(menu)) => {
                                menu.set_as_windows_menu_for_nsapp();
                            }
                            (Some("help"), Some(menu)) => menu.set_as_help_menu_for_nsapp(),
                            _ => {}
                        }
                    }
                }
                self.bar = Some(bar);
            }
            "menu.popup" => {
                let menu = Submenu::new("", true);
                fill(&menu, items);
                let position = message["x"].is_number().then(|| {
                    LogicalPosition::new(
                        message["x"].as_f64().unwrap_or(0.0),
                        message["y"].as_f64().unwrap_or(0.0),
                    )
                    .into()
                });
                #[cfg(target_os = "macos")]
                {
                    let view = windows.page_view(&message["win"])?;
                    // SAFETY: the view belongs to an open window, which outlives this blocking call.
                    unsafe { menu.show_context_menu_for_nsview(view, position) };
                }
                #[cfg(windows)]
                {
                    let hwnd = windows.hwnd(&message["win"])?;
                    // SAFETY: `hwnd` belongs to an open window owned by the UI thread.
                    unsafe { menu.show_context_menu_for_hwnd(hwnd, position) };
                }
                self.popup = Some(menu);
            }
            _ => return None,
        }
        Some(Value::Null)
    }
}

fn submenu(item: &Value) -> Submenu {
    let menu = Submenu::new(
        item["label"].as_str().unwrap_or_default(),
        item["enabled"].as_bool().unwrap_or(true),
    );
    fill(
        &menu,
        item["submenu"].as_array().map_or(&[][..], |items| items),
    );
    menu
}

fn fill(menu: &Submenu, items: &[Value]) {
    for item in items
        .iter()
        .filter(|item| item["visible"] != Value::Bool(false))
    {
        if let Some(entry) = entry(item) {
            let _ = menu.append(entry.as_ref());
        }
    }
}

fn entry(item: &Value) -> Option<Box<dyn IsMenuItem>> {
    let text = item["label"].as_str();
    // The system runs these itself, on whatever has the keyboard.
    let role_name = item["role"].as_str().unwrap_or_default();
    let role: Option<PredefinedMenuItem> = match role_name {
        "undo" => Some(PredefinedMenuItem::undo(text)),
        "redo" => Some(PredefinedMenuItem::redo(text)),
        "cut" => Some(PredefinedMenuItem::cut(text)),
        "copy" => Some(PredefinedMenuItem::copy(text)),
        "paste" => Some(PredefinedMenuItem::paste(text)),
        "selectAll" => Some(PredefinedMenuItem::select_all(text)),
        "minimize" => Some(PredefinedMenuItem::minimize(text)),
        "zoom" => Some(PredefinedMenuItem::maximize(text)),
        "togglefullscreen" => Some(PredefinedMenuItem::fullscreen(text)),
        #[cfg(target_os = "macos")]
        "hide" => Some(PredefinedMenuItem::hide(text)),
        #[cfg(target_os = "macos")]
        "hideOthers" => Some(PredefinedMenuItem::hide_others(text)),
        #[cfg(target_os = "macos")]
        "unhide" => Some(PredefinedMenuItem::show_all(text)),
        #[cfg(target_os = "macos")]
        "front" => Some(PredefinedMenuItem::bring_all_to_front(text)),
        #[cfg(target_os = "macos")]
        "services" => Some(PredefinedMenuItem::services(text)),
        #[cfg(not(target_os = "macos"))]
        "hide" | "hideOthers" | "unhide" | "front" | "services" => return None,
        "about" => Some(PredefinedMenuItem::about(
            text,
            Some(AboutMetadata {
                name: Some("GuguGaga".into()),
                version: item["version"].as_str().map(Into::into),
                ..Default::default()
            }),
        )),
        _ => None,
    };
    if let Some(role) = role {
        return Some(Box::new(role));
    }
    if item["type"] == "separator" {
        return Some(Box::new(PredefinedMenuItem::separator()));
    }
    if item["submenu"].is_array() {
        return Some(Box::new(submenu(item)));
    }
    let id = item["id"].as_str().unwrap_or_default();
    let text = text.unwrap_or_default();
    let enabled = item["enabled"].as_bool().unwrap_or(true);
    let accelerator = item["accelerator"].as_str().and_then(accelerator);
    if matches!(item["type"].as_str(), Some("checkbox" | "radio")) {
        let checked = item["checked"].as_bool().unwrap_or(false);
        let menu_item = CheckMenuItem::with_id(id, text, enabled, checked, None);
        if let Some(accel) = accelerator {
            let _ = menu_item.set_key_accelerator(Some(key_accelerator(accel)));
        }
        Some(Box::new(menu_item))
    } else {
        let menu_item = MenuItem::with_id(id, text, enabled, None);
        if let Some(accel) = accelerator {
            let _ = menu_item.set_key_accelerator(Some(key_accelerator(accel)));
        }
        Some(Box::new(menu_item))
    }
}

/// Converts a parsed `Accelerator` into a `KeyAccelerator`, uppercasing shifted ASCII letters on
/// macOS so AppKit's `NSMenu.performKeyEquivalent:` does not spuriously match unshifted `Cmd+x`
/// against `Shift+Cmd+X` menu items (such as `Shift+Cmd+K` when `Cmd+K` is unbound).
fn key_accelerator(accel: Accelerator) -> KeyAccelerator {
    let key_accel = KeyAccelerator::from(accel);
    #[cfg(target_os = "macos")]
    if key_accel.modifiers().contains(Modifiers::SHIFT) {
        if let Key::Character(ch) = key_accel.key() {
            if ch.len() == 1 && ch.as_bytes()[0].is_ascii_lowercase() {
                return KeyAccelerator::new(
                    Some(key_accel.modifiers()),
                    Key::Character(ch.to_ascii_uppercase()),
                );
            }
        }
    }
    key_accel
}

/// The backend writes shortcuts as `CmdOrCtrl+Shift+P`; a few key names differ here.
fn accelerator(text: &str) -> Option<Accelerator> {
    let (modifiers, key) = match text.rsplit_once('+') {
        // `CmdOrCtrl++` is the plus key itself.
        Some((modifiers, "")) => (Some(modifiers.trim_end_matches('+')), "Plus"),
        Some((modifiers, key)) => (Some(modifiers), key),
        None => (None, text),
    };
    let key = match key {
        "Plus" => "=",
        "Return" => "Enter",
        "Esc" => "Escape",
        "Left" => "ArrowLeft",
        "Right" => "ArrowRight",
        "Up" => "ArrowUp",
        "Down" => "ArrowDown",
        key => key,
    };
    modifiers
        .map_or_else(|| key.to_owned(), |modifiers| format!("{modifiers}+{key}"))
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_hosts_shortcuts() {
        for text in [
            "Cmd+C",
            "Cmd+V",
            "Cmd+X",
            "Cmd+A",
            "Cmd+Z",
            "Shift+Cmd+Z",
            "CmdOrCtrl+Shift+P",
            "CmdOrCtrl+,",
            "CmdOrCtrl+Plus",
            "CmdOrCtrl++",
            "CmdOrCtrl+-",
            "CmdOrCtrl+0",
            "Alt+Cmd+I",
            "Ctrl+Cmd+F",
            "Shift+CmdOrCtrl+Left",
            "Cmd+Comma",
            "Shift+Cmd+BracketRight",
            "Alt+Cmd+ArrowLeft",
            "Shift+Cmd+Backspace",
            "Cmd+Minus",
            "Shift+Cmd+Enter",
            "Cmd+NumpadAdd",
            "Ctrl+Tab",
            "F11",
        ] {
            assert!(accelerator(text).is_some(), "{text}");
        }
        assert!(accelerator("Hyper+Q").is_none());
    }
}
