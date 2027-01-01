//! Lets tests look at the native interface and use it. See `gugugaga/lib/app.mjs`.

use gugugaga_kit::drive::{
    click_with, distance, drag, enter as type_text, press, scroll, stroke, swipe, swiped,
};
use gugugaga_kit::menu;
use serde_json::{json, Value};

use super::keys::Chord;
use super::{Desk, DESK};
use crate::host::caught;

/// Carries out one request on the main thread: what is shown for `desk.tree`, a step for `desk.do`.
///
/// Steps: `{resize: [width, height]}` for the hidden window, `{click, count, last, at: [x, y], held: "cmd"}` in points from the corner, `{hover, leaves}`,
/// `{drag, x, y}`, `{drag, onto, at: [x, y]}` with shares of the other part,
/// `{scroll, y}`, where several distances follow each other without anything else in between,
/// `{swipe, x, y, at}` with a distance for each event of a trackpad; `{swiped: true}` tells afterwards what was
/// seen as `[top, moved, milliseconds]` for each frame, and nothing before it is over,
/// `{drop, files}`, `{menu, choose}` on a part by its name; `{type}` and `{press: "cmd+t"}` where the keyboard is;
/// `{add: folder}` a project; `{settings}` to change; `{ask: channel, with}` the backend;
/// `{notice: id}` clicks a notification; `{bar: id}` an item of the menu bar, or tells what is in it
/// when that is empty; `{shades: line}` the colours in a line of the editor. With `held` a drag does not
/// let go.
pub fn handle(op: &str, message: &Value) -> Value {
    if op == "desk.tree" {
        return with(|desk| json!(desk.describe())).unwrap_or_default();
    }
    if op == "desk.width" {
        return with(|desk| json!(desk.size.width)).unwrap_or_default();
    }
    if op == "desk.key" {
        let taken = Chord::from_guest(&message["key"]).is_some_and(|it| super::take_key(&it));
        return json!(taken);
    }
    let done = caught(|| step(&message["step"])).and_then(|it| it);
    // Whatever was asked of the desk while it was looked at.
    super::enter(|_| {});
    match done {
        Ok(value) => json!({ "ok": true, "value": value }),
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

fn with<T>(look: impl FnOnce(&mut Desk) -> T) -> Option<T> {
    DESK.with(|desk| desk.try_borrow_mut().ok()?.as_mut().map(look))
}

fn step(step: &Value) -> Result<Value, String> {
    if let Some([w, h]) = step["resize"].as_array().map(Vec::as_slice) {
        let (Some(width), Some(height)) = (w.as_u64(), h.as_u64()) else {
            return Err("Window dimensions must be positive integers".into());
        };
        if !(320..=4096).contains(&width) || !(240..=4096).contains(&height) {
            return Err("Window size out of range".into());
        }
        return with(|desk| {
            if !desk.backend.background { return Err("Only hidden test windows can be resized".into()); }
            desk.backend.tell_shell(json!({"op":"window.bounds","win":crate::backend::MAIN,"width":width, "height":height}));
            Ok(Value::Null)
        }).unwrap_or_else(|| Err("Window unavailable".into()));
    }
    let text = |name: &str| step[name].as_str();
    let nothing = |name: &str| format!("Nothing here is called {name}");
    let find = |name: &str| {
        with(|desk| desk.tree.find(name))
            .flatten()
            .ok_or_else(|| nothing(name))
    };
    // Events must not come while the desk is in use, so everything is looked up before.
    if let Some(name) = text("click") {
        let last = || with(|desk| desk.tree.find_last(name)).flatten();
        let view = if step["last"] == true {
            last().ok_or_else(|| nothing(name))?
        } else {
            find(name)?
        };
        let count = step["count"].as_i64().unwrap_or(1) as isize;
        let at = step["at"][0].as_f64().zip(step["at"][1].as_f64());
        let held = text("held").map(|it| format!("{it}+")).unwrap_or_default();
        let flags = stroke(&format!("{held}a")).flags;
        return if click_with(&view, at, count, flags) {
            Ok(Value::Null)
        } else {
            Err(format!("{name} is covered or out of sight"))
        };
    }
    if let Some(name) = text("hover") {
        let acts = with(|desk| desk.tree.acts(name)).flatten();
        let hover = acts.and_then(|it| it.hover);
        let inside = step["leaves"] != true;
        hover.ok_or_else(|| format!("{name} does not mind the pointer"))?(inside);
        return Ok(Value::Null);
    }
    if let Some(name) = text("drag") {
        let number = |value: &Value, other: f64| value.as_f64().unwrap_or(other);
        let view = find(name)?;
        let (mut x, mut y) = (number(&step["x"], 0.0), number(&step["y"], 0.0));
        if let Some(other) = text("onto") {
            let at = &step["at"];
            let share = (number(&at[0], 0.5), number(&at[1], 0.5));
            let other = find(other)?;
            (x, y) = distance(&view, &other, share);
        }
        drag(&view, x, y, step["held"] != true);
        return Ok(Value::Null);
    }
    if let Some(name) = text("scroll") {
        let several = step["y"].as_array().cloned();
        let several = several.unwrap_or_else(|| vec![step["y"].clone()]);
        let view = find(name)?;
        let x = step["x"].as_f64().unwrap_or(0.0);
        let mut by = several.iter().map(|it| it.as_f64().unwrap_or(0.0));
        return if by.all(|by| scroll(&view, (x, by))) {
            Ok(Value::Null)
        } else {
            Err(format!("{name} does not scroll"))
        };
    }
    if let Some(name) = text("swipe") {
        let (x, y) = (&step["x"], &step["y"]);
        let number = |value: &Value| value.as_f64().unwrap_or(0.0);
        let length = |all: &Value| all.as_array().map_or(0, Vec::len);
        let count = length(x).max(length(y));
        let moves: Vec<_> = (0..count)
            .map(|at| (number(&x[at]), number(&y[at])))
            .collect();
        let at = step["at"][0].as_f64().zip(step["at"][1].as_f64());
        let view = find(name)?;
        return if swipe(&view, at, &moves) {
            Ok(Value::Null)
        } else {
            Err(format!("{name} does not scroll"))
        };
    }
    if step["swiped"] == true {
        return Ok(json!(swiped()));
    }
    if let Some(name) = text("wheel") {
        let acts = with(|desk| desk.tree.acts(name)).flatten();
        let act = acts.and_then(|it| it.wheel).ok_or_else(|| nothing(name))?;
        act(step["x"].as_f64().unwrap_or(0.0));
        return Ok(Value::Null);
    }
    if let Some(name) = text("drop") {
        let acts = with(|desk| desk.tree.acts(name))
            .flatten()
            .ok_or_else(|| nothing(name))?;
        let drop = acts.drop.ok_or_else(|| format!("{name} takes no files"))?;
        drop(serde_json::from_value(step["files"].clone()).unwrap_or_default());
        return Ok(Value::Null);
    }
    if let Some(name) = text("menu") {
        let acts = with(|desk| desk.tree.acts(name))
            .flatten()
            .ok_or_else(|| nothing(name))?;
        let items = acts.menu.ok_or_else(|| format!("{name} has no menu"))?();
        return match text("choose") {
            Some(title) if menu::choose(&items, title) => Ok(Value::Null),
            Some(title) => Err(format!("The menu of {name} has no {title}")),
            None => Ok(json!(menu::describe(&items))),
        };
    }
    // The panel that picks a folder belongs to the system, and would wait for somebody.
    if let Some(folder) = text("add") {
        let folder = folder.to_owned();
        super::enter(move |desk| desk.add_folder(folder));
        return Ok(Value::Null);
    }
    if step["settings"].is_object() {
        with(|desk| desk.change_settings(step["settings"].clone()));
        return Ok(Value::Null);
    }
    if let Some(line) = step["shades"].as_u64() {
        let editor = with(|desk| desk.current_editor()).flatten();
        let editor = editor.ok_or("There is no editor")?;
        let shades = editor.shades(line.max(1) as usize).into_iter();
        let written =
            |it: gugugaga_kit::theme::Rgb| format!("#{:02x}{:02x}{:02x}", it.0, it.1, it.2);
        return Ok(shades.map(|it| json!([it.0, written(it.1.rgb)])).collect());
    }
    if let Some(channel) = text("ask") {
        let backend = with(|desk| desk.backend.clone()).ok_or("There is no window")?;
        return backend.request(channel, step["with"].clone());
    }
    if let Some(id) = text("notice") {
        let backend = with(|desk| desk.backend.clone()).ok_or("There is no window")?;
        backend.event(&json!({ "ev": "notification", "id": id }));
        return Ok(Value::Null);
    }
    if let Some(item) = text("bar") {
        if item.is_empty() {
            return with(|desk| desk.menu.clone()).ok_or_else(|| "There is no window".into());
        }
        let backend = with(|desk| desk.backend.clone()).ok_or("There is no window")?;
        backend.event(&json!({ "ev": "menu", "item": item }));
        return Ok(Value::Null);
    }
    let window = with(|desk| desk.window.clone()).ok_or("There is no window")?;
    if let Some(words) = text("type") {
        type_text(&window, words);
        return Ok(Value::Null);
    }
    if text("release").is_some() {
        super::held_changed(&Chord::pressed(0, "", stroke("a").flags));
        return Ok(Value::Null);
    }
    if let Some(keys) = text("press") {
        let stroke = stroke(keys);
        let chord = Chord::pressed(stroke.code, &stroke.text, stroke.flags);
        let taken = super::take_key(&chord);
        if !taken {
            press(&window, &stroke);
        }
        return Ok(json!(taken));
    }
    Err(format!("Unknown step {step}"))
}

impl Desk {
    /// Everything shown, one part to a line.
    fn describe(&self) -> String {
        let mut all = String::new();
        if let Some(first) = self.window.focused_class() {
            all.push_str(&format!("keyboard: {first}\n"));
        }
        for part in self.tree.see() {
            let (x, y, width, height) = part.frame;
            let name = part.name.map(|it| format!(" [{it}]")).unwrap_or_default();
            let text = part.text.replace('\n', "⏎");
            all.push_str(&"  ".repeat(part.depth));
            all.push_str(&format!(
                "{}{name} {text} ({x:.0},{y:.0} {width:.0}×{height:.0})\n",
                part.kind
            ));
        }
        all
    }
}
