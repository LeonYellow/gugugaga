//! Windows WebView2-backed code editor with pure-Rust TextMate syntax highlighting, Vim mode,
//! diff zones, side-by-side alignment, folds, sticky scroll, minimap, diagnostics, and multi-caret.

use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::rc::{Rc, Weak};

use crate::code::{Reader, Within};
use crate::editor::between::Between;
use crate::editor::carets::{Caret, Carets};
use crate::editor::folds::Folds;
use crate::editor::pair::Run;
use crate::editor::scan;
use crate::editor::sticky;
use crate::editor::vim::{Action as VimAction, Vim};
use crate::editor::zones::{Height, Zone};
use crate::editor::{
    Listener, Look, Mark, Problem, Severity, Spot, Stay, VimState, ABOVE, BEFORE, BESIDE, FOLD_W,
};
use crate::lines::Lines;
use crate::native::Native;
use crate::platform::{MainThread, View};
use crate::theme::Rgba;
use crate::tree::Tree;
use crate::typing;
use crate::win::{
    next_id, register_native, unregister_native, NativeKind, NativeSurface, WinView, WinWindow,
};

struct UndoEntry {
    text: String,
    sel: (usize, usize),
}

struct ZoneMount {
    zone: Zone,
    host_id: String,
    tree: Tree,
    height: f64,
}

#[allow(dead_code)]
struct PairLink {
    other: Weak<Inner>,
    is_left: bool,
    runs: Rc<Vec<Run>>,
    blank: Rgba,
}

type LineToken = (usize, usize, Option<String>, u8);

struct Inner {
    id: u64,
    text: RefCell<String>,
    lines: RefCell<Lines>,
    reader: RefCell<Reader>,
    language: RefCell<String>,
    look: RefCell<Look>,
    listener: RefCell<Listener>,
    editable: Cell<bool>,
    picks: Cell<bool>,
    step: RefCell<String>,
    /// Selection `(start, end)` in UTF-16 code units.
    sel: Cell<(usize, usize)>,
    carets: RefCell<Carets>,
    scroll_top: Cell<f64>,
    scroll_left: Cell<f64>,
    viewport_h: Cell<f64>,
    viewport_w: Cell<f64>,
    focused: Cell<bool>,
    between: RefCell<Between>,
    folds: RefCell<Folds>,
    zones: RefCell<Vec<ZoneMount>>,
    blanks_above: RefCell<BTreeMap<usize, f64>>,
    blank_color: Cell<Rgba>,
    marks: RefCell<HashMap<usize, Mark>>,
    found: RefCell<Vec<Range<usize>>>,
    here: Cell<Option<usize>>,
    problems: RefCell<Vec<Problem>>,
    link: RefCell<Option<Range<usize>>>,
    aside: RefCell<Option<(usize, String)>>,
    vim: RefCell<Vim>,
    undo: RefCell<Vec<UndoEntry>>,
    redo: RefCell<Vec<UndoEntry>>,
    pair: RefCell<Option<PairLink>>,
    led: Cell<bool>,
    window: RefCell<Option<Rc<WinWindow>>>,
    mounted: Cell<bool>,
    dirty_syntax: Cell<bool>,
    /// Cached tokenized lines: `line_idx -> Vec<(start_utf16, end_utf16, shade_index)>`.
    tokens: RefCell<Vec<Vec<LineToken>>>,
}

pub struct Editor(Rc<Inner>);

impl Editor {
    pub fn new(_main: MainThread, look: Look, listener: Listener) -> Rc<Self> {
        let id = next_id();
        let inner = Rc::new(Inner {
            id,
            text: RefCell::new(String::new()),
            lines: RefCell::new(lines_of("")),
            reader: RefCell::new(Reader::of("")),
            language: RefCell::new(String::new()),
            look: RefCell::new(look),
            listener: RefCell::new(listener),
            editable: Cell::new(true),
            picks: Cell::new(false),
            step: RefCell::new("    ".into()),
            sel: Cell::new((0, 0)),
            carets: RefCell::default(),
            scroll_top: Cell::new(0.0),
            scroll_left: Cell::new(0.0),
            viewport_h: Cell::new(600.0),
            viewport_w: Cell::new(800.0),
            focused: Cell::new(false),
            between: RefCell::default(),
            folds: RefCell::default(),
            zones: RefCell::default(),
            blanks_above: RefCell::default(),
            blank_color: Cell::new(Rgba::hex(0)),
            marks: RefCell::default(),
            found: RefCell::default(),
            here: Cell::new(None),
            problems: RefCell::default(),
            link: RefCell::default(),
            aside: RefCell::default(),
            vim: RefCell::default(),
            undo: RefCell::default(),
            redo: RefCell::default(),
            pair: RefCell::default(),
            led: Cell::new(false),
            window: RefCell::new(None),
            mounted: Cell::new(false),
            dirty_syntax: Cell::new(true),
            tokens: RefCell::default(),
        });
        let weak: Weak<dyn NativeSurface> = Rc::downgrade(&inner) as Weak<dyn NativeSurface>;
        register_native(id, weak);
        Rc::new(Self(inner))
    }

    pub fn style(&self, look: Look) {
        self.0.look.replace(look);
        self.0.dirty_syntax.set(true);
        self.0.sync_now();
    }

    pub fn show_between(&self, between: Between, zones: Vec<Zone>) {
        self.0.folds.borrow_mut().given = between.hidden.clone();
        self.0.folds.borrow_mut().off = !zones.is_empty() || !between.hidden.is_empty();
        self.0.between.replace(between);
        let win = self.0.window.borrow().clone();
        let mounts: Vec<ZoneMount> = zones
            .into_iter()
            .enumerate()
            .map(|(idx, zone)| {
                let host_id = format!("ed-{}-z-{idx}-{}", self.0.id, zone.key);
                let height = match zone.height {
                    Height::Fixed(h) | Height::From { height: h, .. } => h,
                    Height::Own => 28.0,
                };
                let mut tree = Tree::for_zone(win.clone(), host_id.clone());
                tree.show((zone.element)());
                ZoneMount {
                    zone,
                    host_id,
                    tree,
                    height,
                }
            })
            .collect();
        self.0.zones.replace(mounts);
        self.0.sync_now();
    }

    pub fn show_alone(&self) {
        self.part();
        let is_alone = *self.0.between.borrow() == Between::default();
        if !is_alone || !self.0.zones.borrow().is_empty() {
            self.show_between(Between::default(), Vec::new());
        }
    }

    pub fn set_picks(&self, on: bool) {
        self.0.picks.set(on);
        self.0.sync_now();
    }

    pub fn letter(&self) -> f64 {
        (self.0.look.borrow().size * 0.6).max(6.0)
    }

    pub fn beside(&self) -> f64 {
        let count = self.line_count().max(1);
        let digits = count.to_string().len().max(2) as f64;
        let fold = if self.0.look.borrow().folds && !self.0.folds.borrow().off {
            FOLD_W
        } else {
            0.0
        };
        (BESIDE + digits * self.letter() + BEFORE + fold).ceil()
    }

    pub fn load(&self, text: &str, language: &str) {
        self.show_alone();
        self.0.language.replace(language.to_owned());
        self.0.reader.replace(Reader::of(language));
        self.0.step.replace(typing::step(text));
        self.0.text.replace(text.to_owned());
        self.0.lines.replace(lines_of(text));
        self.0.sel.set((0, 0));
        self.0.carets.borrow_mut().clear();
        self.0.undo.borrow_mut().clear();
        self.0.redo.borrow_mut().clear();
        self.0.folds.borrow_mut().closed.clear();
        self.0.scroll_top.set(0.0);
        self.0.scroll_left.set(0.0);
        self.0.dirty_syntax.set(true);
        self.0.sync_now();
    }

    pub fn speak(&self, language: &str) {
        self.0.language.replace(language.to_owned());
        self.0.reader.replace(Reader::of(language));
        self.0.dirty_syntax.set(true);
        self.0.sync_now();
    }

    pub fn renew(&self, text: &str) {
        let before = self.0.text.borrow().clone();
        if before == text {
            return;
        }
        self.0.text.replace(text.to_owned());
        self.0.lines.replace(lines_of(text));
        let len = lines_len(&self.0.lines.borrow());
        let (a, b) = self.0.sel.get();
        self.0.sel.set((a.min(len), b.min(len)));
        self.0.dirty_syntax.set(true);
        self.0.sync_now();
    }

    pub fn text(&self) -> String {
        self.0.text.borrow().clone()
    }

    pub fn length(&self) -> usize {
        lines_len(&self.0.lines.borrow())
    }

    pub fn set_editable(&self, on: bool) {
        self.0.editable.set(on);
        self.0.sync_now();
    }

    pub fn set_marks(&self, marks: Vec<(usize, Mark)>) {
        let mut map = self.0.marks.borrow_mut();
        map.clear();
        for (line, mark) in marks {
            map.insert(line, mark);
        }
        drop(map);
        self.0.sync_now();
    }

    pub fn go_to(&self, spot: Spot) {
        let line_idx = spot.line.saturating_sub(1);
        let col = spot.column.saturating_sub(1);
        let (unit, end, total_lines) = {
            let lines = self.0.lines.borrow();
            let total = lines.count().max(1);
            let clamped_line = line_idx.min(total - 1);
            let start = lines.start(clamped_line);
            let line_end = lines.end(clamped_line);
            let pos = (start + col).min(line_end);
            let end = (pos + spot.length).min(lines_len(&lines));
            (pos, end, total)
        };
        let _ = total_lines;
        // Unfold if target line is hidden.
        self.0
            .folds
            .borrow_mut()
            .closed
            .retain(|r| !r.contains(&line_idx));
        self.0.sel.set((unit, end));
        let lh = self.0.line_height();
        let target_y = (line_idx as f64 * lh - self.0.viewport_h.get() * 0.35).max(0.0);
        self.0.scroll_top.set(target_y);
        self.0.sync_now();
        if let Some(cb) = self.0.listener.borrow().moved.clone() {
            cb();
        }
    }

    pub fn stay(&self) -> Stay {
        Stay {
            selected: self.0.sel.get(),
            top: self.0.scroll_top.get(),
        }
    }

    pub fn come_back(&self, stay: Stay) {
        let max_u = self.length();
        self.0
            .sel
            .set((stay.selected.0.min(max_u), stay.selected.1.min(max_u)));
        self.0.scroll_top.set(stay.top.max(0.0));
        self.0.sync_now();
    }

    pub fn caret(&self) -> Spot {
        let (a, b) = self.0.sel.get();
        let lines = self.0.lines.borrow();
        let line = lines.at(a);
        let col = a.saturating_sub(lines.start(line));
        Spot {
            line: line + 1,
            column: col + 1,
            length: b.saturating_sub(a),
        }
    }

    pub fn caret_unit(&self) -> usize {
        self.0.sel.get().0
    }

    pub fn selection_range(&self) -> Range<usize> {
        let (a, b) = self.0.sel.get();
        a.min(b)..a.max(b)
    }

    pub fn replace_range(&self, range: Range<usize>, text: &str) {
        self.0.apply_edit(range, text, true, true);
    }

    pub fn patch_range(&self, range: Range<usize>, text: &str) {
        self.0.apply_edit(range, text, true, false);
    }

    pub fn marks(&self) -> Vec<(usize, Mark)> {
        let mut all: Vec<(usize, Mark)> = self
            .0
            .marks
            .borrow()
            .iter()
            .map(|(&line, &mark)| (line, mark))
            .collect();
        all.sort_by_key(|it| it.0);
        all
    }

    pub fn shades(&self, line: usize) -> Vec<(String, Rgba)> {
        self.0.ensure_syntax();
        let line_idx = line.saturating_sub(1);
        let text = self.0.text.borrow();
        let lines = self.0.lines.borrow();
        if line_idx >= lines.count() {
            return Vec::new();
        }
        let line_str = utf16_slice(&text, lines.start(line_idx), lines.end(line_idx));
        let default_color = self.0.look.borrow().text;
        let tokens = self.0.tokens.borrow();
        let Some(toks) = tokens.get(line_idx) else {
            return vec![(line_str, default_color)];
        };
        if toks.is_empty() {
            return vec![(line_str, default_color)];
        }
        toks.iter()
            .map(|(s, e, color, _)| {
                let part = utf16_slice(&line_str, *s, *e);
                let col = color
                    .as_deref()
                    .and_then(Rgba::read)
                    .unwrap_or(default_color);
                (part, col)
            })
            .collect()
    }

    pub fn selected(&self) -> String {
        let r = self.selection_range();
        if r.is_empty() {
            return String::new();
        }
        utf16_slice(&self.0.text.borrow(), r.start, r.end)
    }

    pub fn selected_lines(&self) -> (usize, usize) {
        let r = self.selection_range();
        let lines = self.0.lines.borrow();
        let first = lines.at(r.start) + 1;
        let last_unit = if r.end > r.start { r.end - 1 } else { r.start };
        let last = lines.at(last_unit) + 1;
        (first, last.max(first))
    }

    pub fn mark_found(&self, found: Vec<Range<usize>>, here: Option<usize>) {
        self.0.found.replace(found);
        self.0.here.set(here);
        self.0.sync_now();
    }

    pub fn show_found(&self, found: Vec<Range<usize>>, here: Option<usize>) {
        let target = here.and_then(|i| found.get(i).cloned());
        self.0.found.replace(found);
        self.0.here.set(here);
        if let Some(range) = target {
            let line = self.0.lines.borrow().at(range.start);
            let lh = self.0.line_height();
            self.0
                .scroll_top
                .set((line as f64 * lh - self.0.viewport_h.get() * 0.35).max(0.0));
        }
        self.0.sync_now();
    }

    pub fn select_found(&self) {
        let target = self
            .0
            .here
            .get()
            .and_then(|i| self.0.found.borrow().get(i).cloned());
        if let Some(r) = target {
            self.0.sel.set((r.start, r.end));
            self.0.sync_now();
        }
    }

    pub fn replace(&self, all: &[(Range<usize>, String)]) {
        if all.is_empty() || !self.0.editable.get() {
            return;
        }
        self.0.push_undo();
        let mut sorted: Vec<(Range<usize>, String)> = all.to_vec();
        sorted.sort_by_key(|item| std::cmp::Reverse(item.0.start));
        let mut text = self.0.text.borrow().clone();
        for (range, rep) in sorted {
            text = replace_utf16(&text, range.start, range.end, &rep);
        }
        self.0.text.replace(text.clone());
        self.0.lines.replace(lines_of(&text));
        let len = lines_len(&self.0.lines.borrow());
        let (a, b) = self.0.sel.get();
        self.0.sel.set((a.min(len), b.min(len)));
        self.0.dirty_syntax.set(true);
        self.0.sync_now();
        if let Some(cb) = self.0.listener.borrow().changed.clone() {
            cb();
        }
    }

    pub fn toggle_comment(&self) {
        if !self.0.editable.get() {
            return;
        }
        let lang = self.0.language.borrow().clone();
        let prefix = match lang.as_str() {
            "python" | "ruby" | "shell" | "bash" | "zsh" | "yaml" | "toml" | "dockerfile" => "# ",
            "sql" | "lua" | "haskell" => "-- ",
            _ => "// ",
        };
        let (first, last) = self.selected_lines();
        let mut text_lines: Vec<String> = self
            .0
            .text
            .borrow()
            .split('\n')
            .map(ToOwned::to_owned)
            .collect();
        let start_i = first
            .saturating_sub(1)
            .min(text_lines.len().saturating_sub(1));
        let end_i = last
            .saturating_sub(1)
            .min(text_lines.len().saturating_sub(1));
        let all_commented = (start_i..=end_i)
            .filter(|&i| !text_lines[i].trim().is_empty())
            .all(|i| text_lines[i].trim_start().starts_with(prefix.trim()));
        self.0.push_undo();
        for line in &mut text_lines[start_i..=end_i] {
            if all_commented {
                if let Some(pos) = line.find(prefix) {
                    line.replace_range(pos..pos + prefix.len(), "");
                } else if let Some(pos) = line.find(prefix.trim()) {
                    line.replace_range(pos..pos + prefix.trim().len(), "");
                }
            } else if !line.trim().is_empty() {
                let indent = line.len() - line.trim_start().len();
                line.insert_str(indent, prefix);
            }
        }
        let next = text_lines.join("\n");
        self.0.text.replace(next.clone());
        self.0.lines.replace(lines_of(&next));
        self.0.dirty_syntax.set(true);
        self.0.sync_now();
        if let Some(cb) = self.0.listener.borrow().changed.clone() {
            cb();
        }
    }

    pub fn fold_here(&self) {
        let line = self.0.lines.borrow().at(self.0.sel.get().0);
        let regions = self.0.regions();
        let mut folds = self.0.folds.borrow_mut();
        if folds.off {
            return;
        }
        let nearest = regions
            .iter()
            .filter(|r| r.start <= line && r.end > line && !folds.is_closed(r.start))
            .max_by_key(|r| r.start)
            .cloned();
        if let Some(r) = nearest {
            let range = r.start + 1..r.end;
            if !folds.closed.contains(&range) {
                folds.closed.push(range);
            }
            drop(folds);
            self.0.sync_now();
        }
    }

    pub fn unfold_here(&self) {
        let line = self.0.lines.borrow().at(self.0.sel.get().0);
        self.0
            .folds
            .borrow_mut()
            .closed
            .retain(|r| r.start != line + 1);
        self.0.sync_now();
    }

    pub fn toggle_fold_here(&self) {
        let line = self.0.lines.borrow().at(self.0.sel.get().0);
        if self.0.folds.borrow().is_closed(line) {
            self.unfold_here();
        } else {
            self.fold_here();
        }
    }

    pub fn fold_all(&self, on: bool) {
        if !on {
            self.0.folds.borrow_mut().closed.clear();
        } else if !self.0.folds.borrow().off {
            let regions = self.0.regions();
            let mut folds = self.0.folds.borrow_mut();
            for r in regions {
                let range = r.start + 1..r.end;
                if !folds.closed.contains(&range) {
                    folds.closed.push(range);
                }
            }
        }
        self.0.sync_now();
    }

    pub fn add_next_occurrence(&self) {
        let r = self.selection_range();
        let word = if !r.is_empty() {
            Some((
                utf16_slice(&self.0.text.borrow(), r.start, r.end),
                r.clone(),
            ))
        } else {
            self.word_range_at(r.start)
        };
        let Some((needle, first_range)) = word else {
            return;
        };
        if needle.is_empty() {
            return;
        }
        if r.is_empty() {
            self.0.sel.set((first_range.start, first_range.end));
            self.0.sync_now();
            return;
        }
        let text = self.0.text.borrow().clone();
        let places = scan::places(&text, &needle, true);
        let mut carets = self.0.carets.borrow_mut();
        let primary = Caret {
            anchor: r.start,
            head: r.end,
        };
        let after = carets.all().last().map_or(primary.end(), |c| c.end());
        if let Some(next) = places
            .iter()
            .find(|p| p.start >= after && *p != &r)
            .or_else(|| places.iter().find(|p| *p != &r))
        {
            carets.add(
                primary,
                Caret {
                    anchor: next.start,
                    head: next.end,
                },
            );
        }
        drop(carets);
        self.0.sync_now();
    }

    pub fn select_all_occurrences(&self) {
        let r = self.selection_range();
        let word = if !r.is_empty() {
            Some((
                utf16_slice(&self.0.text.borrow(), r.start, r.end),
                r.clone(),
            ))
        } else {
            self.word_range_at(r.start)
        };
        let Some((needle, first_range)) = word else {
            return;
        };
        let text = self.0.text.borrow().clone();
        let places = scan::places(&text, &needle, true);
        self.0.sel.set((first_range.start, first_range.end));
        let seed = Caret {
            anchor: first_range.start,
            head: first_range.end,
        };
        let mut carets = self.0.carets.borrow_mut();
        carets.clear();
        for p in places {
            if p != first_range {
                carets.add(
                    seed,
                    Caret {
                        anchor: p.start,
                        head: p.end,
                    },
                );
            }
        }
        drop(carets);
        self.0.sync_now();
    }

    pub fn add_caret_line(&self, by: isize) {
        let (a, _) = self.0.sel.get();
        let lines = self.0.lines.borrow();
        let cur_line = lines.at(a);
        let col = a.saturating_sub(lines.start(cur_line));
        let target =
            (cur_line as isize + by).clamp(0, lines.count().saturating_sub(1) as isize) as usize;
        if target == cur_line {
            return;
        }
        let pos = (lines.start(target) + col).min(lines.end(target));
        drop(lines);
        self.0.carets.borrow_mut().add(Caret::at(a), Caret::at(pos));
        self.0.sync_now();
    }

    pub fn clear_carets(&self) {
        self.0.carets.borrow_mut().clear();
        self.0.sync_now();
    }

    pub fn caret_count(&self) -> usize {
        1 + self.0.carets.borrow().all().len()
    }

    pub fn set_problems(&self, problems: Vec<Problem>) {
        self.0.problems.replace(problems);
        self.0.sync_now();
    }

    pub fn set_link(&self, link: Option<Range<usize>>) {
        self.0.link.replace(link);
        self.0.sync_now();
    }

    pub fn set_aside(&self, aside: Option<(usize, String)>) {
        self.0.aside.replace(aside);
        self.0.sync_now();
    }

    pub fn vim_state(&self) -> Option<VimState> {
        if self.0.look.borrow().vim {
            Some(self.0.vim.borrow().state())
        } else {
            None
        }
    }

    pub fn caret_rect(&self) -> (f64, f64, f64) {
        let Spot { line, column, .. } = self.caret();
        let lh = self.0.line_height();
        let x = self.beside() + (column.saturating_sub(1) as f64) * self.letter()
            - self.0.scroll_left.get();
        let y = ABOVE + (line.saturating_sub(1) as f64) * lh - self.0.scroll_top.get();
        (x.max(0.0), y.max(0.0), lh)
    }

    pub fn word_range_at(&self, unit: usize) -> Option<(String, Range<usize>)> {
        let lines = self.0.lines.borrow();
        let line = lines.at(unit);
        let start = lines.start(line);
        let end = lines.end(line);
        let line_str = utf16_slice(&self.0.text.borrow(), start, end);
        let local = unit.saturating_sub(start);
        let local_range = scan::word_at(&line_str, local)?;
        let word = utf16_slice(&line_str, local_range.start, local_range.end);
        Some((word, (start + local_range.start)..(start + local_range.end)))
    }

    pub fn unit_at_point(&self, x: f64, y: f64) -> usize {
        let lh = self.0.line_height();
        let line = (((y + self.0.scroll_top.get() - ABOVE) / lh)
            .floor()
            .max(0.0)) as usize;
        let col = (((x + self.0.scroll_left.get() - self.beside()) / self.letter())
            .round()
            .max(0.0)) as usize;
        let lines = self.0.lines.borrow();
        let line = line.min(lines.count().saturating_sub(1));
        (lines.start(line) + col).min(lines.end(line))
    }

    pub fn line_count(&self) -> usize {
        self.0.lines.borrow().count()
    }

    pub fn has_keyboard(&self) -> bool {
        self.0.focused.get()
    }

    pub fn act(&self, what: &str) {
        match what {
            "undo" if self.0.editable.get() => {
                if let Some(prev) = self.0.undo.borrow_mut().pop() {
                    self.0.redo.borrow_mut().push(UndoEntry {
                        text: self.0.text.borrow().clone(),
                        sel: self.0.sel.get(),
                    });
                    self.0.text.replace(prev.text.clone());
                    self.0.lines.replace(lines_of(&prev.text));
                    self.0.sel.set(prev.sel);
                    self.0.dirty_syntax.set(true);
                    self.0.sync_now();
                    if let Some(cb) = self.0.listener.borrow().changed.clone() {
                        cb();
                    }
                }
            }
            "redo" if self.0.editable.get() => {
                if let Some(next) = self.0.redo.borrow_mut().pop() {
                    self.0.undo.borrow_mut().push(UndoEntry {
                        text: self.0.text.borrow().clone(),
                        sel: self.0.sel.get(),
                    });
                    self.0.text.replace(next.text.clone());
                    self.0.lines.replace(lines_of(&next.text));
                    self.0.sel.set(next.sel);
                    self.0.dirty_syntax.set(true);
                    self.0.sync_now();
                    if let Some(cb) = self.0.listener.borrow().changed.clone() {
                        cb();
                    }
                }
            }
            "copy" => {
                let s = self.selected();
                if !s.is_empty() {
                    crate::clipboard::write(&s);
                }
            }
            "cut" if self.0.editable.get() => {
                let r = self.selection_range();
                if !r.is_empty() {
                    let s = self.selected();
                    crate::clipboard::write(&s);
                    self.replace_range(r, "");
                }
            }
            "paste" if self.0.editable.get() => {
                let s = crate::clipboard::read();
                if !s.is_empty() {
                    self.replace_range(self.selection_range(), &s);
                }
            }
            "selectAll" => {
                let len = self.length();
                self.0.sel.set((0, len));
                self.0.sync_now();
            }
            _ => {}
        }
    }

    pub fn pair(left: &Self, right: &Self, runs: Vec<Run>, blank: Rgba) {
        let runs = Rc::new(runs);
        left.0.pair.replace(Some(PairLink {
            other: Rc::downgrade(&right.0),
            is_left: true,
            runs: Rc::clone(&runs),
            blank,
        }));
        right.0.pair.replace(Some(PairLink {
            other: Rc::downgrade(&left.0),
            is_left: false,
            runs: Rc::clone(&runs),
            blank,
        }));
        align_pair(&left.0, &right.0, &runs, blank);
        left.0.sync_now();
        right.0.sync_now();
    }

    pub fn part(&self) {
        if self.0.pair.take().is_some() {
            self.0.blanks_above.borrow_mut().clear();
            self.0.sync_now();
        }
    }
}

fn align_pair(left: &Inner, right: &Inner, runs: &[Run], blank: Rgba) {
    let lh_l = left.line_height();
    let lh_r = right.line_height();
    let zone_sum = |inner: &Inner| -> BTreeMap<usize, f64> {
        let mut map = BTreeMap::new();
        for z in inner.zones.borrow().iter() {
            *map.entry(z.zone.line).or_default() += z.height;
        }
        map
    };
    let zl = zone_sum(left);
    let zr = zone_sum(right);
    let added = crate::editor::pair::added(runs, |is_left, line| {
        if is_left {
            let h = if left.between.borrow().is_hidden(line) {
                0.0
            } else {
                lh_l
            };
            (h, zl.get(&line).copied().unwrap_or(0.0))
        } else {
            let h = if right.between.borrow().is_hidden(line) {
                0.0
            } else {
                lh_r
            };
            (h, zr.get(&line).copied().unwrap_or(0.0))
        }
    });
    left.blanks_above.replace(added.above.0);
    left.blank_color.set(blank);
    right.blanks_above.replace(added.above.1);
    right.blank_color.set(blank);
}

impl Inner {
    fn line_height(&self) -> f64 {
        let look = self.look.borrow();
        let mul = if look.line_height > 0.5 {
            look.line_height
        } else {
            1.55
        };
        (look.size * mul).round().max(12.0)
    }

    fn push_undo(&self) {
        let mut stack = self.undo.borrow_mut();
        stack.push(UndoEntry {
            text: self.text.borrow().clone(),
            sel: self.sel.get(),
        });
        if stack.len() > 200 {
            stack.remove(0);
        }
        self.redo.borrow_mut().clear();
    }

    fn apply_edit(&self, range: Range<usize>, replacement: &str, record_undo: bool, notify: bool) {
        if !self.editable.get() {
            return;
        }
        if record_undo {
            self.push_undo();
        }
        let next = replace_utf16(&self.text.borrow(), range.start, range.end, replacement);
        let rep_u16 = replacement.encode_utf16().count();
        let new_caret = range.start + rep_u16;
        self.text.replace(next.clone());
        self.lines.replace(lines_of(&next));
        self.sel.set((new_caret, new_caret));
        self.dirty_syntax.set(true);
        self.sync_now();
        if notify {
            if let Some(cb) = self.listener.borrow().changed.clone() {
                cb();
            }
            if let Some(cb) = self.listener.borrow().moved.clone() {
                cb();
            }
        }
    }

    fn regions(&self) -> Vec<Range<usize>> {
        scan::regions(&self.text.borrow())
    }

    fn ensure_syntax(&self) {
        if !self.dirty_syntax.replace(false) {
            return;
        }
        let text = self.text.borrow();
        let ink = self.look.borrow().ink.clone();
        let reader = self.reader.borrow();
        let mut within = Within::Nothing;
        let mut all = Vec::new();
        for line_text in text.split('\n') {
            let mut row = Vec::new();
            within = reader.line(line_text, &within, |kind, range| {
                let shade = ink.shade(kind);
                let mut bits = 0u8;
                if shade.bold {
                    bits |= 1;
                }
                if shade.italic {
                    bits |= 2;
                }
                if shade.underline {
                    bits |= 4;
                }
                if shade.strike {
                    bits |= 8;
                }
                row.push((range.start, range.end, shade.color.map(|c| c.css()), bits));
            });
            all.push(row);
        }
        self.tokens.replace(all);
    }

    fn sync_now(&self) {
        let Some(win) = self.window.borrow().clone() else {
            return;
        };
        self.push_state(&win);
    }

    fn push_state(&self, win: &Rc<WinWindow>) {
        self.ensure_syntax();
        let look = self.look.borrow();
        let lines_ref = self.lines.borrow();
        let text = self.text.borrow();
        let total = lines_ref.count().max(1);
        let lh = self.line_height();
        let hidden = self.folds.borrow().hidden();
        let is_hidden = |idx: usize| hidden.iter().any(|r| r.contains(&idx));
        let between = self.between.borrow();
        let marks = self.marks.borrow();
        let tokens = self.tokens.borrow();
        let blanks = self.blanks_above.borrow();
        let zones = self.zones.borrow();
        let scroll_top = self.scroll_top.get();
        let vh = self.viewport_h.get().max(200.0);

        let top_line = ((scroll_top / lh).floor() as usize).saturating_sub(15);
        let bot_line = (((scroll_top + vh) / lh).ceil() as usize + 20).min(total);

        let mut visible_lines = Vec::new();
        let regions = if look.folds && !self.folds.borrow().off {
            self.regions()
        } else {
            Vec::new()
        };
        let folds_ref = self.folds.borrow();
        for idx in top_line..bot_line {
            if is_hidden(idx) {
                continue;
            }
            let start = lines_ref.start(idx);
            let end = lines_ref.end(idx);
            let raw = utf16_slice(&text, start, end);
            let tint = between
                .tints
                .iter()
                .find(|t| t.lines.contains(&idx))
                .map(|t| t.color.css());
            let mark = marks.get(&idx).map(|m| match m {
                Mark::Added => "a",
                Mark::Changed => "c",
                Mark::Removed => "r",
            });
            let foldable = regions.iter().any(|r| r.start == idx);
            let folded = folds_ref.is_closed(idx);
            let spans: Vec<Value> = tokens
                .get(idx)
                .map(|toks| {
                    toks.iter()
                        .map(|(s, e, c, b)| json!([s, e, c, b]))
                        .collect()
                })
                .unwrap_or_default();
            let blank_h = blanks.get(&idx).copied().unwrap_or(0.0);
            visible_lines.push(json!({
                "i": idx,
                "st": start,
                "t": raw,
                "sp": spans,
                "bg": tint,
                "mk": mark,
                "fd": if folded { 2 } else if foldable { 1 } else { 0 },
                "bl": blank_h,
            }));
        }

        let sticky_lines: Vec<Value> = if look.sticky && !folds_ref.off {
            let cur_top = (scroll_top / lh).floor().max(0.0) as usize;
            sticky::scopes(&regions, cur_top, |l| l)
                .into_iter()
                .filter(|&l| l < total)
                .map(|l| {
                    let raw = utf16_slice(&text, lines_ref.start(l), lines_ref.end(l));
                    json!({ "i": l, "t": raw })
                })
                .collect()
        } else {
            Vec::new()
        };

        let zone_list: Vec<Value> = zones
            .iter()
            .map(|z| {
                json!({
                    "id": z.host_id,
                    "line": z.zone.line,
                    "h": z.height,
                    "bg": z.zone.back.map(|c| c.css()),
                })
            })
            .collect();

        let (s0, s1) = self.sel.get();
        let found: Vec<Value> = self
            .found
            .borrow()
            .iter()
            .enumerate()
            .map(|(idx, r)| json!([r.start, r.end, self.here.get() == Some(idx)]))
            .collect();
        let problems: Vec<Value> = self
            .problems
            .borrow()
            .iter()
            .map(|p| {
                json!([
                    p.place.start,
                    p.place.end,
                    match p.severity {
                        Severity::Error => "e",
                        Severity::Warning => "w",
                    },
                    p.message
                ])
            })
            .collect();
        let carets: Vec<Value> = self
            .carets
            .borrow()
            .all()
            .iter()
            .map(|c| json!([c.start(), c.end()]))
            .collect();

        win.post(&json!({
            "op": "edState",
            "id": self.id,
            "total": total,
            "lh": lh,
            "font": if look.font.is_empty() { "Cascadia Mono, Consolas, monospace" } else { look.font.as_str() },
            "size": look.size,
            "weight": if look.weight == 0 { 400 } else { look.weight },
            "wraps": look.wraps,
            "minimap": look.minimap,
            "guides": look.guides,
            "editable": self.editable.get(),
            "picks": self.picks.get(),
            "colors": {
                "text": look.text.css(),
                "bg": look.background.css(),
                "nums": look.numbers.css(),
                "line": look.line.css(),
                "found": look.found.css(),
                "here": look.here.css(),
                "added": look.added.css(),
                "changed": look.changed.css(),
                "removed": look.removed.css(),
                "warning": look.warning.css(),
                "error": look.error.css(),
                "accent": look.accent.css(),
                "border": look.border.css(),
                "blank": self.blank_color.get().css(),
            },
            "sel": [s0, s1],
            "carets": carets,
            "scrollTop": scroll_top,
            "scrollLeft": self.scroll_left.get(),
            "lines": visible_lines,
            "sticky": sticky_lines,
            "zones": zone_list,
            "found": found,
            "problems": problems,
            "link": self.link.borrow().as_ref().map(|r| json!([r.start, r.end])),
            "aside": self.aside.borrow().as_ref().map(|(l, t)| json!([l, t])),
        }));

        drop(folds_ref);
        drop(zones);
        drop(blanks);
        drop(tokens);
        drop(marks);
        drop(between);
        drop(look);
        drop(lines_ref);
        drop(text);

        // Ensure mounted zone subtrees also have this window and are synced.
        for z in self.zones.borrow_mut().iter_mut() {
            z.tree.set_window(Some(Rc::clone(win)));
            z.tree.show((z.zone.element)());
        }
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
        self.push_state(window);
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
            "edFocus" => {
                let on = msg["on"].as_bool().unwrap_or(false);
                self.focused.set(on);
                if let Some(cb) = self.listener.borrow().focused.clone() {
                    cb(on);
                }
            }
            "edScroll" => {
                let top = msg["top"].as_f64().unwrap_or(0.0).max(0.0);
                let left = msg["left"].as_f64().unwrap_or(0.0).max(0.0);
                if let Some(vh) = msg["vh"].as_f64().filter(|v| *v > 10.0) {
                    self.viewport_h.set(vh);
                }
                if let Some(vw) = msg["vw"].as_f64().filter(|v| *v > 10.0) {
                    self.viewport_w.set(vw);
                }
                self.scroll_top.set(top);
                self.scroll_left.set(left);
                // Sync paired diff editor if linked.
                if !self.led.get() {
                    let other = self.pair.borrow().as_ref().and_then(|p| p.other.upgrade());
                    if let Some(other) = other {
                        other.led.set(true);
                        other.scroll_top.set(top);
                        other.scroll_left.set(left);
                        other.sync_now();
                        other.led.set(false);
                    }
                }
                self.sync_now();
            }
            "edSelect" => {
                let a = msg["a"].as_u64().unwrap_or(0) as usize;
                let b = msg["b"].as_u64().unwrap_or(a as u64) as usize;
                let max = lines_len(&self.lines.borrow());
                self.sel.set((a.min(max), b.min(max)));
                self.sync_now();
                if let Some(cb) = self.listener.borrow().moved.clone() {
                    cb();
                }
            }
            "edInput" => {
                if !self.editable.get() {
                    return;
                }
                if let Some(inserted) = msg["text"].as_str() {
                    let (a, b) = self.sel.get();
                    let range = a.min(b)..a.max(b);
                    self.apply_edit(range, inserted, true, true);
                }
            }
            "edKey" => {
                let key = msg["key"].as_str().unwrap_or("");
                let shift = msg["shift"].as_bool().unwrap_or(false);
                let ctrl = msg["ctrl"].as_bool().unwrap_or(false);
                let alt = msg["alt"].as_bool().unwrap_or(false);
                // Vim mode dispatch when active.
                if self.look.borrow().vim {
                    let actions = {
                        let lines = self.lines.borrow();
                        let text = self.text.borrow();
                        let (a, _) = self.sel.get();
                        self.vim
                            .borrow_mut()
                            .press(key, key, ctrl, &text, &lines, a, None)
                    };
                    if let Some(cb) = self.listener.borrow().vim.clone() {
                        cb(self.vim.borrow().state());
                    }
                    let mut handled = false;
                    for action in actions {
                        match action {
                            VimAction::None => {}
                            VimAction::Move(pos) => {
                                self.sel.set((pos, pos));
                                self.sync_now();
                                if let Some(cb) = self.listener.borrow().moved.clone() {
                                    cb();
                                }
                                handled = true;
                            }
                            VimAction::Select(a, b) => {
                                self.sel.set((a, b));
                                self.sync_now();
                                if let Some(cb) = self.listener.borrow().moved.clone() {
                                    cb();
                                }
                                handled = true;
                            }
                            VimAction::Edit { range, text, caret } => {
                                self.apply_edit(range, &text, true, true);
                                let len = lines_len(&self.lines.borrow());
                                self.sel.set((caret.min(len), caret.min(len)));
                                self.sync_now();
                                handled = true;
                            }
                            VimAction::Save => {
                                if let Some(cb) = self.listener.borrow().save.clone() {
                                    cb();
                                }
                                handled = true;
                            }
                            VimAction::Close => {
                                if let Some(cb) = self.listener.borrow().close.clone() {
                                    cb();
                                }
                                handled = true;
                            }
                            VimAction::SaveAndClose => {
                                if let Some(cb) = self.listener.borrow().save.clone() {
                                    cb();
                                }
                                if let Some(cb) = self.listener.borrow().close.clone() {
                                    cb();
                                }
                                handled = true;
                            }
                            _ => handled = true,
                        }
                    }
                    if handled {
                        return;
                    }
                }
                if ctrl && key == " " {
                    if let Some(cb) = self.listener.borrow().complete.clone() {
                        cb(true);
                    }
                    return;
                }
                if !self.editable.get() {
                    return;
                }
                let (a, b) = self.sel.get();
                let (lo, hi) = (a.min(b), a.max(b));
                match key {
                    "Backspace" if !ctrl && !alt => {
                        if lo != hi {
                            self.apply_edit(lo..hi, "", true, true);
                        } else if lo > 0 {
                            self.apply_edit((lo - 1)..lo, "", true, true);
                        }
                    }
                    "Delete" if !ctrl && !alt => {
                        let len = lines_len(&self.lines.borrow());
                        if lo != hi {
                            self.apply_edit(lo..hi, "", true, true);
                        } else if hi < len {
                            self.apply_edit(hi..(hi + 1), "", true, true);
                        }
                    }
                    "Enter" if !ctrl && !alt => {
                        let indent = {
                            let lines = self.lines.borrow();
                            let line = lines.at(lo);
                            let line_str = utf16_slice(
                                &self.text.borrow(),
                                lines.start(line),
                                lines.end(line),
                            );
                            line_str
                                .chars()
                                .take_while(|c| *c == ' ' || *c == '\t')
                                .collect::<String>()
                        };
                        self.apply_edit(lo..hi, &format!("\n{indent}"), true, true);
                    }
                    "Tab" if !ctrl && !alt => {
                        let step = self.step.borrow().clone();
                        self.apply_edit(lo..hi, &step, true, true);
                    }
                    "ArrowLeft" => {
                        let next = if shift {
                            b.saturating_sub(1)
                        } else if lo != hi {
                            lo
                        } else {
                            lo.saturating_sub(1)
                        };
                        self.sel.set(if shift { (a, next) } else { (next, next) });
                        self.sync_now();
                        if let Some(cb) = self.listener.borrow().moved.clone() {
                            cb();
                        }
                    }
                    "ArrowRight" => {
                        let len = lines_len(&self.lines.borrow());
                        let next = if shift {
                            (b + 1).min(len)
                        } else if lo != hi {
                            hi
                        } else {
                            (hi + 1).min(len)
                        };
                        self.sel.set(if shift { (a, next) } else { (next, next) });
                        self.sync_now();
                        if let Some(cb) = self.listener.borrow().moved.clone() {
                            cb();
                        }
                    }
                    "ArrowUp" | "ArrowDown" => {
                        let lines = self.lines.borrow();
                        let cur = lines.at(b);
                        let col = b.saturating_sub(lines.start(cur));
                        let target = if key == "ArrowUp" {
                            cur.saturating_sub(1)
                        } else {
                            (cur + 1).min(lines.count().saturating_sub(1))
                        };
                        let next = (lines.start(target) + col).min(lines.end(target));
                        drop(lines);
                        self.sel.set(if shift { (a, next) } else { (next, next) });
                        self.sync_now();
                        if let Some(cb) = self.listener.borrow().moved.clone() {
                            cb();
                        }
                    }
                    "Home" => {
                        let lines = self.lines.borrow();
                        let cur = lines.at(b);
                        let next = lines.start(cur);
                        drop(lines);
                        self.sel.set(if shift { (a, next) } else { (next, next) });
                        self.sync_now();
                    }
                    "End" => {
                        let lines = self.lines.borrow();
                        let cur = lines.at(b);
                        let next = lines.end(cur);
                        drop(lines);
                        self.sel.set(if shift { (a, next) } else { (next, next) });
                        self.sync_now();
                    }
                    _ => {}
                }
            }
            "edMenu" => {
                let x = msg["x"].as_f64().unwrap_or(0.0);
                let y = msg["y"].as_f64().unwrap_or(0.0);
                if let Some(cb) = self.listener.borrow().menu.clone() {
                    cb(x, y);
                }
            }
            "edNumber" => {
                let a = msg["a"].as_u64().unwrap_or(1) as usize;
                let b = msg["b"].as_u64().unwrap_or(a as u64) as usize;
                if let Some(cb) = self.listener.borrow().number.clone() {
                    cb(a, b);
                }
            }
            "edBeside" => {
                let line = msg["line"].as_u64().unwrap_or(1) as usize;
                let x = msg["x"].as_f64().unwrap_or(0.0);
                let y = msg["y"].as_f64().unwrap_or(0.0);
                if let Some(cb) = self.listener.borrow().beside.clone() {
                    cb(line, x, y);
                }
            }
            "edHover" => {
                if let Some(unit) = msg["unit"].as_u64() {
                    let x = msg["x"].as_f64().unwrap_or(0.0);
                    let y = msg["y"].as_f64().unwrap_or(0.0);
                    let cmd = msg["cmd"].as_bool().unwrap_or(false);
                    if cmd {
                        if let Some(cb) = self.listener.borrow().command_hover.clone() {
                            cb(Some(unit as usize));
                        }
                    } else if let Some(cb) = self.listener.borrow().hover.clone() {
                        cb(unit as usize, x, y);
                    }
                } else if let Some(cb) = self.listener.borrow().command_hover.clone() {
                    cb(None);
                }
            }
            "edFollow" => {
                if let Some(unit) = msg["unit"].as_u64() {
                    if let Some(cb) = self.listener.borrow().follow.clone() {
                        cb(unit as usize);
                    }
                }
            }
            "edFold" => {
                let line = msg["line"].as_u64().unwrap_or(0) as usize;
                let mut folds = self.folds.borrow_mut();
                if folds.is_closed(line) {
                    folds.closed.retain(|r| r.start != line + 1);
                } else if !folds.off {
                    drop(folds);
                    let regions = self.regions();
                    if let Some(r) = regions.into_iter().find(|r| r.start == line) {
                        self.folds.borrow_mut().closed.push(r.start + 1..r.end);
                    }
                }
                self.sync_now();
            }
            _ => {}
        }
    }
}

impl Native for Editor {
    fn view(&self) -> View {
        View::from_win(WinView::Native {
            id: self.0.id,
            kind: NativeKind::Editor,
        })
    }

    fn describe(&self) -> String {
        let lines = self.0.lines.borrow();
        let text = self.0.text.borrow();
        let total = lines.count();
        let shown: Vec<String> = (0..total.min(40))
            .map(|i| utf16_slice(&text, lines.start(i), lines.end(i)))
            .collect();
        let Spot { line, column, .. } = self.caret();
        format!("{line}:{column} {}", shown.join("⏎"))
    }

    fn trees(&self, hear: &mut dyn FnMut(&Tree)) {
        for z in self.0.zones.borrow().iter() {
            hear(&z.tree);
        }
    }
}

fn lines_of(text: &str) -> Lines {
    let mut lines = Lines::default();
    if !text.is_empty() {
        lines.edit(0, 0, text);
    }
    lines
}

fn lines_len(lines: &Lines) -> usize {
    lines.end(lines.count().saturating_sub(1))
}

fn utf16_to_byte(text: &str, unit: usize) -> usize {
    let mut u = 0;
    for (idx, ch) in text.char_indices() {
        if u >= unit {
            return idx;
        }
        u += ch.len_utf16();
    }
    text.len()
}

fn utf16_slice(text: &str, start: usize, end: usize) -> String {
    let a = utf16_to_byte(text, start);
    let b = utf16_to_byte(text, end.max(start));
    text[a..b].to_owned()
}

fn replace_utf16(text: &str, start: usize, end: usize, replacement: &str) -> String {
    let a = utf16_to_byte(text, start);
    let b = utf16_to_byte(text, end.max(start));
    let mut out = String::with_capacity(text.len() - (b - a) + replacement.len());
    out.push_str(&text[..a]);
    out.push_str(replacement);
    out.push_str(&text[b..]);
    out
}
