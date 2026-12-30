//! Windows WebView2 Canvas terminal view backed by pure-Rust `alacritty_terminal` [`Emulator`].

use alacritty_terminal::index::Side;
use alacritty_terminal::selection::SelectionType;
use alacritty_terminal::term::TermMode;
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use crate::glyphs::Glyphs;
use crate::keys::{self, Held, Mouse};
use crate::platform::{MainThread, Size as ViewSize, View, Window};
use crate::terminal::{Emulator, Habits, Input, Size};
use crate::theme::Palette;
use crate::win::{
    next_id, register_native, unregister_native, NativeKind, NativeSurface, WinView, WinWindow,
};

struct Inner {
    id: u64,
    emulator: Emulator,
    palette: RefCell<Palette>,
    glyphs: RefCell<Glyphs>,
    habits: Cell<Habits>,
    size: Cell<Size>,
    focused: Cell<bool>,
    dark_cursor: Cell<bool>,
    hover_cells: RefCell<HashSet<(usize, usize)>>,
    window: RefCell<Option<Rc<WinWindow>>>,
    mounted: Cell<bool>,
    owner: Box<dyn Fn(Input)>,
}

/// Cloneable handle to a Windows terminal view (matches `Retained<TerminalView>` ergonomics).
#[derive(Clone)]
pub struct TerminalView(Rc<Inner>);

impl TerminalView {
    pub fn new(
        _main: MainThread,
        emulator: Emulator,
        palette: Palette,
        glyphs: Glyphs,
        owner: impl Fn(Input) + 'static,
    ) -> Self {
        let id = next_id();
        let inner = Rc::new(Inner {
            id,
            emulator,
            palette: RefCell::new(palette),
            glyphs: RefCell::new(glyphs),
            habits: Cell::new(Habits::default()),
            size: Cell::new(Size {
                columns: 80,
                rows: 24,
            }),
            focused: Cell::new(false),
            dark_cursor: Cell::new(false),
            hover_cells: RefCell::new(HashSet::new()),
            window: RefCell::new(None),
            mounted: Cell::new(false),
            owner: Box::new(owner),
        });
        let weak: std::rc::Weak<dyn NativeSurface> =
            Rc::downgrade(&inner) as std::rc::Weak<dyn NativeSurface>;
        register_native(id, weak);
        Self(inner)
    }

    pub fn emulator(&self) -> &Emulator {
        &self.0.emulator
    }

    pub fn set_hover_link(&self, cells: Option<Vec<(usize, usize)>>) {
        let next: HashSet<(usize, usize)> = cells.into_iter().flatten().collect();
        let mut cur = self.0.hover_cells.borrow_mut();
        if *cur == next {
            return;
        }
        *cur = next;
        drop(cur);
        self.refresh();
    }

    pub fn set_palette(&self, palette: Palette) {
        self.0.palette.replace(palette);
        self.refresh();
    }

    pub fn set_glyphs(&self, glyphs: Glyphs) {
        self.0.glyphs.replace(glyphs);
        self.push_font();
        self.refresh();
    }

    pub fn set_habits(&self, habits: Habits) {
        self.0.emulator.set_cursor(habits.cursor);
        self.0.habits.set(habits);
        self.refresh();
    }

    pub fn blink(&self) {
        let next = self.0.focused.get() && !self.0.dark_cursor.get();
        self.0.dark_cursor.set(next);
        self.refresh();
    }

    pub fn stop_blinking(&self) {
        if self.0.dark_cursor.replace(false) {
            self.refresh();
        }
    }

    pub fn cell(&self) -> ViewSize {
        self.0.glyphs.borrow().cell
    }

    pub fn paste_text(&self, text: &str) {
        self.0.paste_text(text);
    }

    pub fn size(&self) -> Size {
        self.0.size.get()
    }

    pub fn refresh(&self) {
        let Some(win) = self.0.window.borrow().clone() else {
            return;
        };
        self.0.push_frame(&win);
    }

    pub fn view(&self) -> View {
        View::from_win(WinView::Native {
            id: self.0.id,
            kind: NativeKind::Terminal,
        })
    }

    pub fn has_keyboard(&self, window: &Window) -> bool {
        window.win().focused_node() == Some(self.0.id)
    }

    fn push_font(&self) {
        if let Some(win) = self.0.window.borrow().clone() {
            let g = self.0.glyphs.borrow();
            win.post(&json!({
                "op": "termFont",
                "id": self.0.id,
                "family": g.family,
                "size": g.size,
                "spacing": g.spacing,
            }));
        }
    }
}

impl Inner {
    fn paste_text(&self, text: &str) {
        let text = text.replace("\r\n", "\n");
        if self.emulator.mode().contains(TermMode::BRACKETED_PASTE) {
            let inside = text.replace('\u{1b}', "");
            self.send(format!("\u{1b}[200~{inside}\u{1b}[201~"));
        } else {
            self.send(text.replace('\n', "\r"));
        }
    }

    fn send(&self, text: String) {
        self.dark_cursor.set(false);
        self.emulator.clear_selection();
        if self.habits.get().returns {
            self.emulator.scroll_to_end();
        }
        if let Some(win) = self.window.borrow().clone() {
            self.push_frame(&win);
        }
        (self.owner)(Input::Text(text));
    }

    fn push_frame(&self, win: &WinWindow) {
        let palette = self.palette.borrow();
        let habits = self.habits.get();
        let hover = self.hover_cells.borrow();
        let g = self.glyphs.borrow();
        let snap = self.emulator.snapshot_for_win(
            &palette,
            &habits,
            self.focused.get(),
            self.dark_cursor.get(),
            &hover,
        );
        win.post(&json!({
            "op": "termFrame",
            "id": self.id,
            "family": g.family,
            "fontSize": g.size,
            "spacing": g.spacing,
            "cell": [g.cell.width, g.cell.height],
            "hover": !hover.is_empty(),
            "snap": snap,
        }));
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        unregister_native(self.id);
    }
}

impl NativeSurface for Inner {
    fn sync_to(&self, window: &Rc<WinWindow>) {
        self.window.replace(Some(Rc::clone(window)));
        self.push_frame(window);
    }

    fn set_mounted(&self, window: Option<Rc<WinWindow>>) {
        self.mounted.set(window.is_some());
        if let Some(w) = window {
            self.window.replace(Some(w));
        }
    }

    fn is_mounted(&self) -> bool {
        self.mounted.get()
    }

    fn mounted_window(&self) -> Option<Rc<WinWindow>> {
        self.window.borrow().clone()
    }

    fn on_event(&self, event: &str, msg: &Value) {
        match event {
            "termCell" => {
                if let (Some(w), Some(h)) = (msg["cw"].as_f64(), msg["ch"].as_f64()) {
                    if w >= 2.0 && h >= 4.0 {
                        let mut g = self.glyphs.borrow_mut();
                        g.cell = ViewSize::new(w, h);
                        g.baseline = (h * 0.78).round();
                    }
                }
            }
            "termResize" => {
                let cols = msg["cols"].as_u64().unwrap_or(80).clamp(2, 500) as usize;
                let rows = msg["rows"].as_u64().unwrap_or(24).clamp(1, 200) as usize;
                let next = Size {
                    columns: cols,
                    rows,
                };
                if self.size.get() != next {
                    self.size.set(next);
                    self.emulator.resize(next);
                    (self.owner)(Input::Resized(next));
                    if let Some(win) = self.window.borrow().clone() {
                        self.push_frame(&win);
                    }
                }
            }
            "termFocus" => {
                let on = msg["on"].as_bool().unwrap_or(false);
                self.focused.set(on);
                self.dark_cursor.set(false);
                let mode = self.emulator.mode();
                if mode.contains(TermMode::FOCUS_IN_OUT) {
                    (self.owner)(Input::Text(if on { "\x1b[I" } else { "\x1b[O" }.into()));
                }
                (self.owner)(Input::Focused(on));
                if let Some(win) = self.window.borrow().clone() {
                    self.push_frame(&win);
                }
            }
            "termInput" => {
                if let Some(text) = msg["text"].as_str() {
                    if !text.is_empty() {
                        self.send(text.to_owned());
                    }
                }
            }
            "termKey" => {
                let code = msg["code"].as_u64().unwrap_or(0) as u16;
                let key = msg["key"].as_str().unwrap_or("");
                let held = Held {
                    shift: msg["shift"].as_bool().unwrap_or(false),
                    option: msg["alt"].as_bool().unwrap_or(false),
                    control: msg["ctrl"].as_bool().unwrap_or(false),
                    command: msg["cmd"].as_bool().unwrap_or(false),
                };
                // Ctrl+Shift+V or Shift+Insert pastes; Ctrl+Shift+C copies selection.
                if held.control && held.shift && key.eq_ignore_ascii_case("v") {
                    (self.owner)(Input::Paste);
                    return;
                }
                if held.control && held.shift && key.eq_ignore_ascii_case("c") {
                    if let Some(sel) = self.emulator.selected() {
                        crate::clipboard::write(&sel);
                    }
                    return;
                }
                // Ctrl+Home / Ctrl+End scrollback jump.
                if held.control && code == 115 {
                    self.emulator.scroll_to_top();
                    if let Some(win) = self.window.borrow().clone() {
                        self.push_frame(&win);
                    }
                    return;
                }
                if held.control && code == 119 {
                    self.emulator.scroll_to_end();
                    if let Some(win) = self.window.borrow().clone() {
                        self.push_frame(&win);
                    }
                    return;
                }
                // Shift+PageUp / Shift+PageDown scroll history.
                if held.shift && (code == 116 || code == 121) {
                    let rows = self.size.get().rows.max(1) as i32;
                    let delta = if code == 116 { rows } else { -rows };
                    self.emulator.scroll(delta);
                    if let Some(win) = self.window.borrow().clone() {
                        self.push_frame(&win);
                    }
                    return;
                }
                let mode = self.emulator.mode();
                let encoded = keys::encode(code, key, held, held.option, mode);
                if let Some(seq) = encoded {
                    self.send(seq);
                } else if !held.control && !held.command && !held.option && key.chars().count() == 1
                {
                    self.send(key.to_owned());
                } else if held.option && !held.control && !held.command && key.chars().count() == 1
                {
                    self.send(format!("\x1b{key}"));
                }
            }
            "termPaste" => {
                if let Some(text) = msg["text"].as_str() {
                    self.paste_text(text);
                } else {
                    (self.owner)(Input::Paste);
                }
            }
            "termWheel" => {
                let lines = msg["lines"].as_i64().unwrap_or(0) as i32;
                let col = msg["col"].as_u64().unwrap_or(0) as usize;
                let row = msg["row"].as_u64().unwrap_or(0) as usize;
                let mode = self.emulator.mode();
                if mode.intersects(TermMode::MOUSE_MODE) {
                    let event = if lines > 0 {
                        Mouse::WheelUp
                    } else {
                        Mouse::WheelDown
                    };
                    let count = lines.unsigned_abs().clamp(1, 5);
                    for _ in 0..count {
                        let seq = keys::report(event, col, row, Held::default(), mode);
                        (self.owner)(Input::Text(seq));
                    }
                } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
                    let key_seq = if lines > 0 { "\x1bOA" } else { "\x1bOB" };
                    let count = lines.unsigned_abs().clamp(1, 8);
                    (self.owner)(Input::Text(key_seq.repeat(count as usize)));
                } else {
                    self.emulator.scroll(lines);
                    if let Some(win) = self.window.borrow().clone() {
                        self.push_frame(&win);
                    }
                }
            }
            "termSelect" => {
                let kind = match msg["kind"].as_str().unwrap_or("simple") {
                    "word" => SelectionType::Semantic,
                    "line" => SelectionType::Lines,
                    "drag" => {
                        let col = msg["col"].as_u64().unwrap_or(0) as usize;
                        let row = msg["row"].as_u64().unwrap_or(0) as usize;
                        let side = if msg["right"].as_bool().unwrap_or(false) {
                            Side::Right
                        } else {
                            Side::Left
                        };
                        self.emulator.select_to(col, row, side);
                        if let Some(win) = self.window.borrow().clone() {
                            self.push_frame(&win);
                        }
                        return;
                    }
                    "end" => {
                        if self.emulator.selected().is_some() {
                            (self.owner)(Input::Selected);
                        }
                        return;
                    }
                    "clear" => {
                        self.emulator.clear_selection();
                        if let Some(win) = self.window.borrow().clone() {
                            self.push_frame(&win);
                        }
                        return;
                    }
                    _ => SelectionType::Simple,
                };
                let col = msg["col"].as_u64().unwrap_or(0) as usize;
                let row = msg["row"].as_u64().unwrap_or(0) as usize;
                let side = if msg["right"].as_bool().unwrap_or(false) {
                    Side::Right
                } else {
                    Side::Left
                };
                self.emulator.select(kind, col, row, side);
                if let Some(win) = self.window.borrow().clone() {
                    self.push_frame(&win);
                }
            }
            "termHover" => {
                if msg["leave"].as_bool().unwrap_or(false) {
                    (self.owner)(Input::Hover(None));
                } else {
                    let col = msg["col"].as_u64().unwrap_or(0) as usize;
                    let row = msg["row"].as_u64().unwrap_or(0) as usize;
                    let x = msg["x"].as_f64().unwrap_or(0.0);
                    let y = msg["y"].as_f64().unwrap_or(0.0);
                    (self.owner)(Input::Hover(Some((col, row, x, y))));
                }
            }
            "termClick" => {
                let col = msg["col"].as_u64().unwrap_or(0) as usize;
                let row = msg["row"].as_u64().unwrap_or(0) as usize;
                let x = msg["x"].as_f64().unwrap_or(0.0);
                let y = msg["y"].as_f64().unwrap_or(0.0);
                let button = msg["button"].as_u64().unwrap_or(0) as u8;
                let cmd = msg["cmd"].as_bool().unwrap_or(false);
                let shift = msg["shift"].as_bool().unwrap_or(false);
                let mode = self.emulator.mode();
                if mode.intersects(TermMode::MOUSE_MODE) && !shift {
                    let held = Held {
                        shift,
                        option: false,
                        control: false,
                        command: cmd,
                    };
                    let b = match button {
                        1 => 2,
                        2 => 1,
                        _ => 0,
                    };
                    let seq_down = keys::report(Mouse::Press(b), col, row, held, mode);
                    (self.owner)(Input::Text(seq_down));
                    let seq_up = keys::report(Mouse::Release(b), col, row, held, mode);
                    (self.owner)(Input::Text(seq_up));
                    return;
                }
                if button == 0 && cmd {
                    if let Some(link) = self.emulator.link(col, row) {
                        (self.owner)(Input::Link(link));
                        return;
                    }
                }
                if button == 2 {
                    (self.owner)(Input::Middle);
                }
                (self.owner)(Input::ClickCell {
                    column: col,
                    row,
                    x,
                    y,
                    button,
                    command: cmd,
                    shift,
                });
            }
            "termMenu" => {
                let x = msg["x"].as_f64().unwrap_or(0.0);
                let y = msg["y"].as_f64().unwrap_or(0.0);
                let ctrl = msg["ctrl"].as_bool().unwrap_or(false);
                (self.owner)(Input::Menu(x, y, ctrl));
            }
            _ => {}
        }
    }
}
