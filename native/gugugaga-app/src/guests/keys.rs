//! Names for keys, as the web's keyboard events give them.

use objc2_app_kit::{NSEvent, NSEventModifierFlags};
use serde_json::{json, Value};

/// The keyboard event as the app expects it, for keys that may be a shortcut; `None` for typing.
pub fn shortcut(event: &NSEvent) -> Option<Value> {
    let flags = event.modifierFlags();
    let has = |flag: NSEventModifierFlags| flags.contains(flag);
    let (code, name) = named(event.keyCode())?;
    let modified = has(NSEventModifierFlags::Command) || has(NSEventModifierFlags::Control);
    let function = name.starts_with('F') && name.len() > 1;
    if !modified && !function && name != "Escape" {
        return None;
    }
    let key = if name.is_empty() {
        event
            .charactersIgnoringModifiers()
            .map(|text| text.to_string())
            .unwrap_or_default()
    } else {
        name.to_owned()
    };
    Some(json!({
        "type": "keyDown",
        "key": key,
        "code": code,
        "isAutoRepeat": event.isARepeat(),
        "isComposing": false,
        "shift": has(NSEventModifierFlags::Shift),
        "control": has(NSEventModifierFlags::Control),
        "alt": has(NSEventModifierFlags::Option),
        "meta": has(NSEventModifierFlags::Command),
        "location": 0,
        "modifiers": [],
    }))
}

/// The physical key's code, and its name when that is not the character it types.
fn named(key: u16) -> Option<(&'static str, &'static str)> {
    Some(match key {
        0x00 => ("KeyA", ""),
        0x01 => ("KeyS", ""),
        0x02 => ("KeyD", ""),
        0x03 => ("KeyF", ""),
        0x04 => ("KeyH", ""),
        0x05 => ("KeyG", ""),
        0x06 => ("KeyZ", ""),
        0x07 => ("KeyX", ""),
        0x08 => ("KeyC", ""),
        0x09 => ("KeyV", ""),
        0x0B => ("KeyB", ""),
        0x0C => ("KeyQ", ""),
        0x0D => ("KeyW", ""),
        0x0E => ("KeyE", ""),
        0x0F => ("KeyR", ""),
        0x10 => ("KeyY", ""),
        0x11 => ("KeyT", ""),
        0x12 => ("Digit1", ""),
        0x13 => ("Digit2", ""),
        0x14 => ("Digit3", ""),
        0x15 => ("Digit4", ""),
        0x16 => ("Digit6", ""),
        0x17 => ("Digit5", ""),
        0x18 => ("Equal", ""),
        0x19 => ("Digit9", ""),
        0x1A => ("Digit7", ""),
        0x1B => ("Minus", ""),
        0x1C => ("Digit8", ""),
        0x1D => ("Digit0", ""),
        0x1E => ("BracketRight", ""),
        0x1F => ("KeyO", ""),
        0x20 => ("KeyU", ""),
        0x21 => ("BracketLeft", ""),
        0x22 => ("KeyI", ""),
        0x23 => ("KeyP", ""),
        0x24 => ("Enter", "Enter"),
        0x25 => ("KeyL", ""),
        0x26 => ("KeyJ", ""),
        0x27 => ("Quote", ""),
        0x28 => ("KeyK", ""),
        0x29 => ("Semicolon", ""),
        0x2A => ("Backslash", ""),
        0x2B => ("Comma", ""),
        0x2C => ("Slash", ""),
        0x2D => ("KeyN", ""),
        0x2E => ("KeyM", ""),
        0x2F => ("Period", ""),
        0x30 => ("Tab", "Tab"),
        0x31 => ("Space", " "),
        0x32 => ("Backquote", ""),
        0x33 => ("Backspace", "Backspace"),
        0x35 => ("Escape", "Escape"),
        0x4C => ("NumpadEnter", "Enter"),
        0x45 => ("NumpadAdd", "+"),
        0x4E => ("NumpadSubtract", "-"),
        0x60 => ("F5", "F5"),
        0x61 => ("F6", "F6"),
        0x62 => ("F7", "F7"),
        0x63 => ("F3", "F3"),
        0x64 => ("F8", "F8"),
        0x65 => ("F9", "F9"),
        0x67 => ("F11", "F11"),
        0x6D => ("F10", "F10"),
        0x6F => ("F12", "F12"),
        0x73 => ("Home", "Home"),
        0x74 => ("PageUp", "PageUp"),
        0x75 => ("Delete", "Delete"),
        0x76 => ("F4", "F4"),
        0x77 => ("End", "End"),
        0x78 => ("F2", "F2"),
        0x79 => ("PageDown", "PageDown"),
        0x7A => ("F1", "F1"),
        0x7B => ("ArrowLeft", "ArrowLeft"),
        0x7C => ("ArrowRight", "ArrowRight"),
        0x7D => ("ArrowDown", "ArrowDown"),
        0x7E => ("ArrowUp", "ArrowUp"),
        _ => return None,
    })
}
