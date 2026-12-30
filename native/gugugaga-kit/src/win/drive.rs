//! Automated UI driving for tests and headless screenshots on Windows.

use serde_json::json;

use crate::element::Click;
use crate::platform::{Modifiers, View, Window};

/// Keys by name with what they type and the shared cross-platform virtual key code (matching macOS table).
const KEYS: [(&str, &str, u16); 15] = [
    ("enter", "\r", 36),
    ("escape", "\u{1b}", 53),
    ("tab", "\t", 48),
    ("space", " ", 49),
    ("backspace", "\u{7f}", 51),
    ("delete", "\u{f728}", 117),
    ("left", "\u{f702}", 123),
    ("right", "\u{f703}", 124),
    ("down", "\u{f701}", 125),
    ("up", "\u{f700}", 126),
    ("home", "\u{f729}", 115),
    ("end", "\u{f72b}", 119),
    ("pageup", "\u{f72c}", 116),
    ("pagedown", "\u{f72d}", 121),
    ("f12", "\u{f70f}", 111),
];

/// A key with its modifiers, such as `cmd+shift+p`.
#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    pub text: String,
    pub code: u16,
    pub flags: Modifiers,
}

pub fn stroke(name: &str) -> Stroke {
    let mut flags = Modifiers::empty();
    let mut key = name;
    while let Some((modifier, rest)) = key.split_once('+').filter(|it| !it.1.is_empty()) {
        flags |= match modifier {
            "cmd" => Modifiers::COMMAND,
            "shift" => Modifiers::SHIFT,
            "alt" => Modifiers::OPTION,
            "ctrl" => Modifiers::CONTROL,
            _ => break,
        };
        key = rest;
    }
    let known = KEYS.iter().find(|it| it.0 == key);
    let shifted = flags.contains(Modifiers::SHIFT) && known.is_none();
    Stroke {
        text: known.map_or_else(
            || {
                if shifted {
                    key.to_uppercase()
                } else {
                    key.to_owned()
                }
            },
            |it| it.1.to_owned(),
        ),
        code: known.map_or(0, |it| it.2),
        flags,
    }
}

pub fn click(view: &View, place: Option<(f64, f64)>, count: isize) -> bool {
    click_with(view, place, count, Modifiers::empty())
}

pub fn click_with(view: &View, place: Option<(f64, f64)>, count: isize, flags: Modifiers) -> bool {
    let Some(id) = view.win().node_id() else {
        return false;
    };
    let (x, y) = place.unwrap_or((4.0, 4.0));
    let click = Click {
        count: count.max(1) as usize,
        command: flags.command(),
        shift: flags.shift(),
        option: flags.option(),
        control: flags.control(),
        x,
        y,
    };
    if crate::tree::drive_click(id, click) {
        return true;
    }
    if let Some(win) = view.win().window() {
        win.post(&json!({
            "op": "driveClick",
            "id": id,
            "x": x,
            "y": y,
            "count": click.count,
            "mods": {
                "cmd": flags.command(),
                "ctrl": flags.control(),
                "alt": flags.option(),
                "shift": flags.shift(),
            }
        }));
        win.pump_briefly(30);
        return true;
    }
    false
}

pub fn distance(view: &View, other: &View, share: (f64, f64)) -> (f64, f64) {
    let Some(win) = view.win().window() else {
        return (0.0, 0.0);
    };
    let rect = |v: &View| {
        v.win()
            .node_id()
            .and_then(|id| win.node_rect(id))
            .unwrap_or((0.0, 0.0, 0.0, 0.0))
    };
    let (ax, ay, aw, ah) = rect(view);
    let (bx, by, bw, bh) = rect(other);
    let from = (ax + aw * 0.5, ay + ah * 0.5);
    let to = (bx + bw * share.0, by + bh * share.1);
    (to.0 - from.0, to.1 - from.1)
}

pub fn drag(view: &View, x: f64, y: f64, lets_go: bool) {
    let Some(id) = view.win().node_id() else {
        return;
    };
    crate::tree::drive_drag(id, x, y, lets_go);
}

pub fn scroll(view: &View, (x, y): (f64, f64)) -> bool {
    let Some(id) = view.win().node_id() else {
        return false;
    };
    if let Some(win) = view.win().window() {
        win.post(&json!({ "op": "driveScroll", "id": id, "dx": x, "dy": y }));
        win.pump_briefly(20);
        return true;
    }
    false
}

pub type Glimpse = (f64, f64, f64);

pub fn swipe(view: &View, _place: Option<(f64, f64)>, moves: &[(f64, f64)]) -> bool {
    let (dx, dy) = moves
        .iter()
        .fold((0.0, 0.0), |(ax, ay), &(x, y)| (ax - x, ay - y));
    scroll(view, (dx, dy))
}

pub fn swiped() -> Option<Vec<Glimpse>> {
    Some(Vec::new())
}

pub fn press(window: &Window, stroke: &Stroke) {
    window.win().post(&json!({
        "op": "driveKey",
        "code": stroke.code,
        "text": stroke.text,
        "mods": {
            "cmd": stroke.flags.command(),
            "ctrl": stroke.flags.control(),
            "alt": stroke.flags.option(),
            "shift": stroke.flags.shift(),
        }
    }));
    window.win().pump_briefly(20);
}

pub fn enter(window: &Window, text: &str) {
    window.win().post(&json!({
        "op": "driveType",
        "text": text,
    }));
    window.win().pump_briefly(20);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_strokes() {
        let both = Modifiers::COMMAND | Modifiers::SHIFT;
        assert_eq!(
            stroke("cmd+shift+p"),
            Stroke {
                text: "P".into(),
                code: 0,
                flags: both
            }
        );
        assert_eq!(stroke("enter").code, 36);
        assert_eq!(stroke("cmd++").text, "+");
        assert_eq!(stroke("shift+tab").text, "\t");
    }
}
