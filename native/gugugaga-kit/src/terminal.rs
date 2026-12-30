//! A terminal's screen. `alacritty_terminal` keeps the grid on whatever thread its output arrives;
//! the view draws the rows that changed and hands typed text to its owner.

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Direction, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::search::{Match, RegexIter, RegexSearch};
use alacritty_terminal::term::{Config, Term, TermDamage, TermMode};
use alacritty_terminal::vte::ansi::{
    Color, CursorShape, CursorStyle, NamedColor, Processor, Rgb as AnsiRgb,
};
#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2::runtime::{AnyObject, NSObjectProtocol, Sel};
#[cfg(target_os = "macos")]
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadOnly, Message};
#[cfg(target_os = "macos")]
use objc2_app_kit::{
    NSBezierPath, NSCursor, NSEvent, NSEventModifierFlags, NSGraphicsContext, NSResponder,
    NSTextInputClient, NSTrackingArea, NSTrackingAreaOptions, NSView,
    NSViewLayerContentsRedrawPolicy, NSWindow,
};
#[cfg(target_os = "macos")]
use objc2_core_foundation::{CGAffineTransform, CGPoint, CGRect, CGSize};
#[cfg(target_os = "macos")]
use objc2_core_graphics::{CGColor, CGContext, CGGlyph};
#[cfg(target_os = "macos")]
use objc2_foundation::{
    NSArray, NSAttributedString, NSAttributedStringKey, NSNotFound, NSPoint, NSRange,
    NSRangePointer, NSRect, NSSize, NSString, NSTimer, NSUInteger,
};
#[cfg(target_os = "macos")]
use objc2_quartz_core::kCAContentsFormatRGBA8Uint;
#[cfg(target_os = "macos")]
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
#[cfg(any(target_os = "macos", test))]
use std::time::Duration;
use std::time::Instant;
use unicode_width::UnicodeWidthChar;

#[cfg(target_os = "macos")]
use crate::boxes;
#[cfg(target_os = "macos")]
use crate::glyphs::{Glyphs, Weight};
#[cfg(target_os = "macos")]
use crate::keys::{self, Held, Mouse};
#[cfg(target_os = "macos")]
use crate::knob::{self, Knob, BAR};
#[cfg(target_os = "macos")]
use crate::platform::{MainThread, Size as ViewSize, View, Window};
#[cfg(target_os = "macos")]
use crate::theme::Rgba;
use crate::theme::{Palette, Rgb};
#[cfg(target_os = "macos")]
use crate::zoom;

#[cfg(target_os = "windows")]
pub use crate::win::terminal::TerminalView;

/// Space around the grid, in points.
pub(crate) const MARGIN: f64 = 8.0;
/// Places of a text beyond these are not counted.
const MOST_FOUND: usize = 9999;
/// How long the scroll bar stays after somebody scrolled.
#[cfg(target_os = "macos")]
const LINGERS: Duration = Duration::from_millis(1100);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub columns: usize,
    pub rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.columns
    }
}

/// What a terminal wants from its owner.
#[derive(Clone, Debug, PartialEq)]
pub enum Said {
    /// The answer to a question of the program, to be typed for it.
    Answer(String),
    /// Text the program puts on the clipboard.
    Copied(String),
}

type Listener = Arc<dyn Fn(Said) + Send + Sync>;

/// Answers what programs ask of their terminal.
struct Voice {
    listener: Listener,
    /// While old output is read again its questions have long been answered.
    muted: Arc<AtomicBool>,
    facts: Arc<Mutex<Facts>>,
}

/// What a program may ask about.
struct Facts {
    palette: Palette,
    size: Size,
    cell: (u16, u16),
    cursor: Cursor,
    history: usize,
    word_separators: String,
}

impl EventListener for Voice {
    fn send_event(&self, event: Event) {
        if self.muted.load(Ordering::Relaxed) {
            return;
        }
        let facts = || self.facts.lock().unwrap_or_else(PoisonError::into_inner);
        let said = match event {
            Event::PtyWrite(text) => Said::Answer(text),
            Event::ColorRequest(index, format) => {
                let facts = facts();
                let color = match index {
                    0..=255 => facts.palette.indexed(index as u8),
                    257 => facts.palette.background,
                    258 => facts.palette.cursor,
                    _ => facts.palette.foreground,
                };
                Said::Answer(format(AnsiRgb {
                    r: color.0,
                    g: color.1,
                    b: color.2,
                }))
            }
            Event::TextAreaSizeRequest(format) => {
                let facts = facts();
                Said::Answer(format(WindowSize {
                    num_lines: facts.size.rows as u16,
                    num_cols: facts.size.columns as u16,
                    cell_width: facts.cell.0,
                    cell_height: facts.cell.1,
                }))
            }
            Event::ClipboardStore(_, text) => Said::Copied(text),
            _ => return,
        };
        (self.listener)(said);
    }
}

/// How often a text is there, and which of those places the user is at, counted from one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub count: usize,
    pub at: usize,
}

/// A text looked for in everything the terminal still holds.
struct Search {
    regex: RegexSearch,
    places: Vec<Match>,
    at: usize,
    /// Where that is: its line from the very first one, which stays the same while others follow.
    line: i64,
    column: usize,
}

impl Search {
    fn new(text: &str, case_sensitive: bool, regex: bool) -> Result<Self, InvalidPattern> {
        let mut pattern = String::from(if case_sensitive { "(?-i)" } else { "(?i)" });
        if regex {
            pattern.push_str(text);
        } else {
            for letter in text.chars() {
                if letter.is_ascii_punctuation() {
                    pattern.push('\\');
                }
                pattern.push(letter);
            }
        }
        Ok(Self {
            regex: RegexSearch::new(&pattern).map_err(|_| InvalidPattern)?,
            places: Vec::new(),
            at: 0,
            // The newest one comes first.
            line: i64::MAX / 2,
            column: usize::MAX / 2,
        })
    }

    fn look(&mut self, term: &Term<Voice>) {
        let first = Point::new(term.topmost_line(), Column(0));
        let last = Point::new(term.bottommost_line(), term.last_column());
        let all = RegexIter::new(first, last, Direction::Right, term, &mut self.regex);
        self.places = all.take(MOST_FOUND).collect();
        let above = term.grid().history_size() as i64;
        let distance = |place: &Match| {
            let start = place.start();
            (
                (i64::from(start.line.0) + above - self.line).abs(),
                start.column.0.abs_diff(self.column),
            )
        };
        let nearest = self
            .places
            .iter()
            .enumerate()
            .min_by_key(|it| distance(it.1));
        self.at = nearest.map_or(0, |it| it.0);
    }

    fn go(&mut self, term: &mut Term<Voice>) {
        let Some(place) = self.places.get(self.at) else {
            return;
        };
        let start = *place.start();
        self.line = i64::from(start.line.0) + term.grid().history_size() as i64;
        self.column = start.column.0;
        term.scroll_to_point(start);
        // Not right at the edge, where one cannot see what it belongs to.
        let edge = (term.screen_lines() as i32 / 4).min(3);
        if start.line.0 + (term.grid().display_offset() as i32) < edge {
            term.scroll_display(Scroll::Delta(edge));
        }
    }

    fn found(&self) -> Found {
        Found {
            count: self.places.len(),
            at: (self.at + 1).min(self.places.len()),
        }
    }
}

struct State {
    term: Term<Voice>,
    parser: Processor,
    search: Option<Search>,
    /// Rows changed since the view last asked, or all of them.
    dirty: HashSet<usize>,
    all: bool,
    #[cfg_attr(windows, allow(dead_code))]
    cursor: usize,
}

/// The grid behind a [`TerminalView`], fed from any thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidPattern;

#[derive(Clone)]
pub struct Emulator(Arc<Shared>);

struct Shared {
    state: Mutex<State>,
    /// Held while waiting for the state. Whoever feeds a flood of output has to queue here too, or
    /// the view would hardly ever get its turn.
    turn: Mutex<()>,
    listener: Listener,
    muted: Arc<AtomicBool>,
    facts: Arc<Mutex<Facts>>,
}

/// The most that is read before others get their turn: well under a millisecond's work.
const PIECE: usize = 32 << 10;

/// Soft-wrapped logical text around a hovered/clicked screen row, with cell-to-byte mapping.
#[derive(Clone, Debug, Default)]
pub struct WrappedLine {
    pub text: String,
    /// `(byte_start, byte_end, screen_row, col)` for each visible cell in `text`.
    pub cells: Vec<(usize, usize, usize, usize)>,
    /// OSC 8 hyperlink covering the queried cell, with its screen cells.
    pub osc8: Option<(String, Vec<(usize, usize)>)>,
}

impl WrappedLine {
    /// Finds the byte offset in `self.text` corresponding to `(row, col)`.
    pub fn byte_at(&self, row: usize, col: usize) -> Option<usize> {
        self.cells
            .iter()
            .find(|it| it.2 == row && it.3 == col)
            .map(|it| it.0)
    }

    /// Returns all visible `(row, col)` cells overlapping byte range `[start, end)`.
    pub fn cells_in(&self, start: usize, end: usize) -> Vec<(usize, usize)> {
        self.cells
            .iter()
            .filter(|it| it.0 < end && it.1 > start)
            .map(|it| (it.2, it.3))
            .collect()
    }
}

impl Emulator {
    /// `history` is how many lines that scrolled away are kept.
    pub fn new(
        size: Size,
        history: usize,
        listener: impl Fn(Said) + Send + Sync + 'static,
    ) -> Self {
        let listener: Listener = Arc::new(listener);
        let muted = Arc::new(AtomicBool::new(false));
        let facts = Arc::new(Mutex::new(Facts {
            palette: Palette::dark(),
            size,
            cell: (8, 16),
            cursor: Cursor::default(),
            history,
            word_separators: Config::default().semantic_escape_chars,
        }));
        let voice = Voice {
            listener: Arc::clone(&listener),
            muted: Arc::clone(&muted),
            facts: Arc::clone(&facts),
        };
        Self(Arc::new(Shared {
            state: Mutex::new(fresh(size, history, voice)),
            turn: Mutex::default(),
            listener,
            muted,
            facts,
        }))
    }

    /// Starts anew with what another copy of this terminal showed.
    pub fn restore(&self, size: Size, shown: &str) {
        let shared = &self.0;
        let voice = Voice {
            listener: Arc::clone(&shared.listener),
            muted: Arc::clone(&shared.muted),
            facts: Arc::clone(&shared.facts),
        };
        let history = shared
            .facts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .history;
        shared.muted.store(true, Ordering::Relaxed);
        {
            let mut state = self.state();
            let search = state.search.take();
            *state = fresh(size, history, voice);
            state.search = search;
            let State { term, parser, .. } = &mut *state;
            parser.advance(term, shown.as_bytes());
        }
        shared.muted.store(false, Ordering::Relaxed);
    }

    /// What the cursor looks like until a program says otherwise.
    pub fn set_cursor(&self, cursor: Cursor) {
        let (history, seps) = {
            let mut facts = self.0.facts.lock().unwrap_or_else(PoisonError::into_inner);
            facts.cursor = cursor;
            (facts.history, facts.word_separators.clone())
        };
        let config = config(history, cursor, &seps);
        let mut state = self.state();
        state.term.set_options(config);
        state.all = true;
    }

    /// Updates scrollback limit and double-click word separators on a live terminal.
    pub fn set_options(&self, history: usize, cursor: Cursor, word_separators: &str) {
        {
            let mut facts = self.0.facts.lock().unwrap_or_else(PoisonError::into_inner);
            facts.history = history;
            facts.cursor = cursor;
            facts.word_separators = word_separators.to_owned();
        }
        let config = config(history, cursor, word_separators);
        let mut state = self.state();
        state.term.set_options(config);
        state.all = true;
    }

    /// Forgets what is shown, to take no memory while nobody looks.
    pub fn drop_screen(&self) {
        self.restore(
            Size {
                columns: 2,
                rows: 1,
            },
            "",
        );
    }

    pub fn mode(&self) -> TermMode {
        *self.state().term.mode()
    }

    /// What is selected, as text.
    pub fn selected(&self) -> Option<String> {
        self.state()
            .term
            .selection_to_string()
            .filter(|it| !it.is_empty())
    }

    /// Begins a selection at a cell of the view.
    pub fn select(&self, kind: SelectionType, column: usize, row: usize, side: Side) {
        let mut state = self.state();
        let line = Line(row as i32 - state.term.grid().display_offset() as i32);
        state.term.selection = Some(Selection::new(kind, Point::new(line, Column(column)), side));
        state.all = true;
    }

    pub fn select_to(&self, column: usize, row: usize, side: Side) {
        let mut state = self.state();
        let line = Line(row as i32 - state.term.grid().display_offset() as i32);
        if let Some(selection) = &mut state.term.selection {
            selection.update(Point::new(line, Column(column)), side);
            state.all = true;
        }
    }

    pub fn select_all(&self) {
        let mut state = self.state();
        let (first, last) = (state.term.topmost_line(), state.term.bottommost_line());
        let mut selection = Selection::new(
            SelectionType::Simple,
            Point::new(first, Column(0)),
            Side::Left,
        );
        selection.update(Point::new(last, state.term.last_column()), Side::Right);
        state.term.selection = Some(selection);
        state.all = true;
    }

    pub fn clear_selection(&self) {
        let mut state = self.state();
        if state.term.selection.take().is_some() {
            state.all = true;
        }
    }

    /// Goes back to the very top of scrollback.
    pub fn scroll_to_top(&self) {
        let mut state = self.state();
        state.term.scroll_display(Scroll::Top);
        state.note();
    }

    /// Goes back to where output arrives.
    pub fn scroll_to_end(&self) {
        let mut state = self.state();
        state.term.scroll_display(Scroll::Bottom);
        state.note();
    }

    /// Looks for a text in everything there is, and goes to the last place it is at. An empty one
    /// ends the search.
    pub fn find(&self, text: &str) -> Found {
        let smart = text.chars().any(char::is_uppercase);
        self.find_with(text, smart, false).unwrap_or_default()
    }

    /// Looks for a text or regex with explicit case sensitivity. Returns `Err(InvalidPattern)` for invalid regex.
    pub fn find_with(
        &self,
        text: &str,
        case_sensitive: bool,
        regex: bool,
    ) -> Result<Found, InvalidPattern> {
        let mut state = self.state();
        let State { term, search, .. } = &mut *state;
        if text.is_empty() {
            *search = None;
            state.note();
            state.all = true;
            return Ok(Found::default());
        }
        match Search::new(text, case_sensitive, regex) {
            Ok(mut made) => {
                made.look(term);
                made.go(term);
                let found = made.found();
                *search = Some(made);
                state.note();
                state.all = true;
                Ok(found)
            }
            Err(InvalidPattern) => {
                *search = None;
                state.note();
                state.all = true;
                Err(InvalidPattern)
            }
        }
    }

    /// Goes on to another place, up when `by` is negative. After the last comes the first.
    pub fn find_next(&self, by: isize) -> Found {
        let mut state = self.state();
        let State { term, search, .. } = &mut *state;
        if let Some(search) = search.as_mut().filter(|it| !it.places.is_empty()) {
            let count = search.places.len() as isize;
            search.at = (search.at as isize + by).rem_euclid(count) as usize;
            search.go(term);
        }
        state.note();
        state.all = true;
        state.search.as_ref().map(Search::found).unwrap_or_default()
    }

    pub fn found(&self) -> Found {
        self.state()
            .search
            .as_ref()
            .map(Search::found)
            .unwrap_or_default()
    }

    /// Drops the lines that scrolled away.
    pub fn forget_history(&self) {
        let mut state = self.state();
        state.term.grid_mut().clear_history();
        state.note();
        state.all = true;
    }

    /// How many lines the view is above the end, and how many there are above it at all.
    pub fn scrolled(&self) -> (usize, usize) {
        let state = self.state();
        (
            state.term.grid().display_offset(),
            state.term.grid().history_size(),
        )
    }

    /// The address a program gave the text at a cell of the view, or what looks like one there.
    pub fn link(&self, column: usize, row: usize) -> Option<String> {
        let state = self.state();
        let line = Line(row as i32 - state.term.grid().display_offset() as i32);
        if line > state.term.bottommost_line() || column >= state.term.columns() {
            return None;
        }
        let cells = &state.term.grid()[line];
        if let Some(link) = cells[Column(column)].hyperlink() {
            return Some(link.uri().to_owned());
        }
        let letters: Vec<char> = (0..state.term.columns())
            .map(|at| cells[Column(at)].c)
            .collect();
        address_at(&letters, column)
    }

    /// Extracts the soft-wrapped logical line around `(column, row)` (up to 200 rows / 20,000 chars),
    /// plus any OSC 8 hyperlink directly on that cell.
    pub fn wrapped_line(&self, column: usize, row: usize) -> Option<WrappedLine> {
        let state = self.state();
        let grid = state.term.grid();
        let cols = state.term.columns();
        let screen_rows = state.term.screen_lines();
        if row >= screen_rows || column >= cols {
            return None;
        }
        let offset = grid.display_offset() as i32;
        let line = Line(row as i32 - offset);
        let top = state.term.topmost_line();
        let bottom = state.term.bottommost_line();
        if line < top || line > bottom {
            return None;
        }
        // Check OSC 8 hyperlink at the exact cell first.
        let osc8 = grid[line][Column(column)].hyperlink().map(|hl| {
            let uri = hl.uri().to_owned();
            let mut spans = Vec::new();
            let row_cells = &grid[line];
            for c in 0..cols {
                if row_cells[Column(c)]
                    .hyperlink()
                    .is_some_and(|other| other.uri() == uri)
                {
                    spans.push((row, c));
                }
            }
            (uri, spans)
        });
        // Walk up while the previous line soft-wrapped into this one.
        let mut first_line = line;
        let mut steps = 0usize;
        while first_line > top && steps < 100 {
            let prev = Line(first_line.0 - 1);
            if grid[prev][Column(cols - 1)].flags.contains(Flags::WRAPLINE) {
                first_line = prev;
                steps += 1;
            } else {
                break;
            }
        }
        // Walk down while the current line soft-wraps into the next.
        let mut last_line = line;
        steps = 0;
        while last_line < bottom && steps < 100 {
            if grid[last_line][Column(cols - 1)]
                .flags
                .contains(Flags::WRAPLINE)
            {
                last_line = Line(last_line.0 + 1);
                steps += 1;
            } else {
                break;
            }
        }
        let mut text = String::new();
        let mut cells = Vec::new();
        let mut cur = first_line;
        while cur <= last_line && text.len() < 20_000 {
            let srow = cur.0 + offset;
            let row_cells = &grid[cur];
            // Trim trailing spaces on the very last non-wrapped line.
            let end_col = if cur == last_line {
                let mut e = cols;
                while e > 0 && row_cells[Column(e - 1)].c == ' ' {
                    e -= 1;
                }
                e
            } else {
                cols
            };
            let spacer = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
            for c in 0..end_col {
                let cell = &row_cells[Column(c)];
                if cell.flags.intersects(spacer) {
                    continue;
                }
                let start = text.len();
                text.push(cell.c);
                for extra in cell.zerowidth().into_iter().flatten() {
                    text.push(*extra);
                }
                let end = text.len();
                if srow >= 0 && (srow as usize) < screen_rows {
                    cells.push((start, end, srow as usize, c));
                    if cell.flags.contains(Flags::WIDE_CHAR) && c + 1 < cols {
                        cells.push((start, end, srow as usize, c + 1));
                    }
                }
            }
            cur = Line(cur.0 + 1);
        }
        Some(WrappedLine { text, cells, osc8 })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        let _turn = self.0.turn.lock().unwrap_or_else(PoisonError::into_inner);
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes output. True when the view has something new to draw.
    pub fn feed(&self, bytes: &[u8]) -> bool {
        let mut news = false;
        for piece in bytes.chunks(PIECE) {
            let mut state = self.state();
            news |= state.flush_expired_sync();
            let State { term, parser, .. } = &mut *state;
            parser.advance(term, piece);
            if parser.sync_timeout().sync_timeout().is_none() {
                news |= state.note();
            }
        }
        news
    }

    /// When an active synchronized-update frame (`CSI ? 2026 h`) should be force-flushed.
    pub fn sync_deadline(&self) -> Option<Instant> {
        self.state().parser.sync_timeout().sync_timeout()
    }

    /// Flushes a buffered Mode 2026 frame if its timeout has elapsed.
    pub fn flush_expired_sync(&self) -> bool {
        self.state().flush_expired_sync()
    }

    pub fn resize(&self, size: Size) {
        self.0
            .facts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .size = size;
        let mut state = self.state();
        if state.parser.sync_timeout().sync_timeout().is_some() {
            let State { term, parser, .. } = &mut *state;
            parser.stop_sync(term);
        }
        state.term.resize(size);
        state.note();
    }

    pub fn scroll(&self, lines: i32) {
        let mut state = self.state();
        state.term.scroll_display(Scroll::Delta(lines));
        state.note();
    }

    /// Goes to where so many lines are below what is seen.
    pub fn scroll_to(&self, below: usize) {
        let now = self.scrolled().0;
        self.scroll(below as i32 - now as i32);
    }

    /// What is on the screen, for tests and for programs that read the interface.
    pub fn text(&self) -> String {
        let mut state = self.state();
        state.flush_expired_sync();
        let mut rows = vec![String::new(); state.term.screen_lines()];
        let content = state.term.renderable_content();
        let offset = content.display_offset as i32;
        for cell in content.display_iter {
            let spacer = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
            if let Some(row) = rows.get_mut((cell.point.line.0 + offset) as usize) {
                if !cell.flags.intersects(spacer) {
                    row.push(cell.c);
                    row.extend(cell.zerowidth().into_iter().flatten());
                }
            }
        }
        let rows: Vec<_> = rows.iter().map(|it| it.trim_end()).collect();
        rows.join("\n").trim_end().to_owned()
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn snapshot_for_win(
        &self,
        palette: &Palette,
        habits: &Habits,
        focused: bool,
        dark_cursor: bool,
        hover_cells: &HashSet<(usize, usize)>,
    ) -> serde_json::Value {
        use serde_json::json;
        let mut state = self.state();
        state.all = false;
        state.dirty.clear();
        let grid_rows = state.term.grid().screen_lines();
        let grid_cols = state.term.grid().columns();
        let history = state.term.grid().history_size();
        let display_offset = state.term.grid().display_offset();
        let content = state.term.renderable_content();
        let offset = content.display_offset as i32;
        let bold_bright = habits.bold_bright;
        let resolve = |color: Color, bold: bool| match color {
            Color::Spec(it) => Rgb(it.r, it.g, it.b),
            Color::Indexed(index) => palette.indexed(index),
            Color::Named(NamedColor::Background) => palette.background,
            Color::Named(name) if (name as usize) < 8 && bold && bold_bright => {
                palette.ansi[name as usize + 8]
            }
            Color::Named(name) if (name as usize) < 16 => palette.ansi[name as usize],
            Color::Named(NamedColor::DimForeground) => {
                palette.foreground.towards(palette.background)
            }
            Color::Named(_) => palette.foreground,
        };
        let mut contrast_cache: std::collections::HashMap<(Rgb, Rgb, bool), Rgb> =
            std::collections::HashMap::new();
        let places_ref = state.search.as_ref();
        let current_match = places_ref.map_or(0, |it| it.at);
        let mut places = places_ref
            .map(|it| it.places.iter().enumerate())
            .into_iter()
            .flatten()
            .skip_while(|it| it.1.end().line.0 + offset < 0)
            .peekable();

        let mut rows: Vec<Vec<serde_json::Value>> = vec![Vec::new(); grid_rows];
        for cell in content.display_iter {
            let row_i = cell.point.line.0 + offset;
            if row_i < 0 || row_i as usize >= grid_rows {
                continue;
            }
            let row = row_i as usize;
            let col = cell.point.column.0;
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let bold = cell.flags.contains(Flags::BOLD);
            let mut front = resolve(cell.fg, bold);
            let mut back = resolve(cell.bg, false);
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut front, &mut back);
            }
            let dim = cell.flags.contains(Flags::DIM);
            if dim {
                front = front.towards(back);
            }
            if habits.min_contrast > 1.0 && !is_graphic_glyph(cell.c) {
                let wanted = if dim {
                    (habits.min_contrast * 0.5).max(1.0)
                } else {
                    habits.min_contrast
                };
                front = *contrast_cache
                    .entry((back, front, dim))
                    .or_insert_with(|| adjust_contrast(back, front, wanted));
            }
            while places.peek().is_some_and(|it| *it.1.end() < cell.point) {
                places.next();
            }
            if let Some((at, _)) = places.peek().filter(|it| it.1.contains(&cell.point)) {
                (front, back) = palette.found(*at == current_match);
            }
            if content.selection.is_some_and(|it| it.contains(cell.point)) {
                back = palette.selection;
            }
            let hidden = cell.flags.contains(Flags::HIDDEN);
            let hovered = hover_cells.contains(&(row, col));
            let underline = cell.flags.intersects(Flags::ALL_UNDERLINES) || hovered;
            let italic = cell.flags.contains(Flags::ITALIC);
            let strike = cell.flags.contains(Flags::STRIKEOUT);
            let wide = cell.flags.contains(Flags::WIDE_CHAR) || is_wide(cell.c);
            let ch = if hidden { ' ' } else { cell.c };
            let bg_non_default = back != palette.background;
            if ch == ' ' && !bg_non_default && !underline && !strike {
                continue;
            }
            let mut bits: u8 = 0;
            if bold {
                bits |= 1;
            }
            if italic {
                bits |= 2;
            }
            if underline {
                bits |= 4;
            }
            if strike {
                bits |= 8;
            }
            if wide {
                bits |= 16;
            }
            let bg_str = if bg_non_default {
                serde_json::Value::String(back.css())
            } else {
                serde_json::Value::Null
            };
            rows[row].push(json!([col, ch.to_string(), front.css(), bg_str, bits]));
        }

        let cur = content.cursor;
        let cur_row = cur.point.line.0 + offset;
        let cur_shape = match cur.shape {
            CursorShape::Hidden => "hidden",
            CursorShape::Beam => "beam",
            CursorShape::Underline => "underline",
            CursorShape::HollowBlock => "hollow",
            CursorShape::Block => {
                if !focused {
                    "hollow"
                } else {
                    match habits.cursor {
                        Cursor::Block => "block",
                        Cursor::Beam => "beam",
                        Cursor::Underline => "underline",
                    }
                }
            }
        };
        let show_cursor = cur_shape != "hidden"
            && cur_row >= 0
            && (cur_row as usize) < grid_rows
            && (!dark_cursor || !focused);
        json!({
            "cols": grid_cols,
            "rows": grid_rows,
            "bg": palette.background.css(),
            "fg": palette.foreground.css(),
            "curColor": palette.cursor.css(),
            "cursor": if show_cursor {
                json!({ "c": cur.point.column.0, "r": cur_row, "s": cur_shape })
            } else {
                serde_json::Value::Null
            },
            "hist": history,
            "off": display_offset,
            "pad": [habits.padding.0, habits.padding.1],
            "grid": rows,
        })
    }
}

fn config(history: usize, cursor: Cursor, word_separators: &str) -> Config {
    let shape = match cursor {
        Cursor::Block => CursorShape::Block,
        Cursor::Beam => CursorShape::Beam,
        Cursor::Underline => CursorShape::Underline,
    };
    let mut made = Config {
        scrolling_history: history,
        kitty_keyboard: true,
        default_cursor_style: CursorStyle {
            shape,
            blinking: false,
        },
        ..Config::default()
    };
    if !word_separators.is_empty() {
        made.semantic_escape_chars = word_separators.to_owned();
    }
    made
}

fn fresh(size: Size, history: usize, voice: Voice) -> State {
    let (cursor, seps) = {
        let facts = voice.facts.lock().unwrap_or_else(PoisonError::into_inner);
        (facts.cursor, facts.word_separators.clone())
    };
    State {
        term: Term::new(config(history, cursor, &seps), &size, voice),
        parser: Processor::new(),
        search: None,
        dirty: HashSet::new(),
        all: true,
        cursor: 0,
    }
}

/// The web address a row has at a column.
fn address_at(letters: &[char], column: usize) -> Option<String> {
    let ends =
        |it: char| it.is_whitespace() || it.is_control() || "\"'`<>|（），。；、".contains(it);
    if letters.get(column).is_none_or(|it| ends(*it)) {
        return None;
    }
    let start = letters[..column]
        .iter()
        .rposition(|it| ends(*it))
        .map_or(0, |at| at + 1);
    let end = letters[column..]
        .iter()
        .position(|it| ends(*it))
        .map_or(letters.len(), |at| column + at);
    let word: String = letters[start..end].iter().collect();
    let at = ["https://", "http://", "file://"]
        .iter()
        .filter_map(|it| word.find(it))
        .min()?;
    let mut address = word[at..]
        .trim_end_matches(['.', ',', ':', ';', '!', '?'])
        .to_owned();
    // A bracket at the end belongs to the address only when it was opened in there.
    while address.ends_with(')') && address.matches(')').count() > address.matches('(').count() {
        address.pop();
    }
    (address.len() > 8).then_some(address)
}

impl State {
    /// Lines have moved since the last search, and new ones may have the text too.
    #[cfg_attr(windows, allow(dead_code))]
    fn look_again(&mut self) {
        if let Some(search) = &mut self.search {
            search.look(&self.term);
            self.all = true;
        }
    }

    fn flush_expired_sync(&mut self) -> bool {
        let expired = self
            .parser
            .sync_timeout()
            .sync_timeout()
            .is_some_and(|deadline| Instant::now() >= deadline);
        if !expired {
            return false;
        }
        let State { term, parser, .. } = self;
        parser.stop_sync(term);
        self.note()
    }

    fn note(&mut self) -> bool {
        match self.term.damage() {
            TermDamage::Full => self.all = true,
            TermDamage::Partial(lines) => self.dirty.extend(lines.map(|it| it.line)),
        }
        self.term.reset_damage();
        self.all || !self.dirty.is_empty()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cursor {
    #[default]
    Block,
    Beam,
    Underline,
}

/// Which Option key stands for the Meta key of old terminals. The other types a letter's variant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Meta {
    #[default]
    None,
    Both,
    Left,
    Right,
}

/// How the user likes their terminals, beside colours and letters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Habits {
    /// What the cursor looks like until a program says otherwise.
    pub cursor: Cursor,
    pub meta: Meta,
    /// How far a turn of the wheel goes, compared to what is usual, and how far in programs that
    /// scroll by themselves.
    pub wheel: f64,
    pub program_wheel: f64,
    /// How many times as far it goes with Option or Shift held.
    pub fast: f64,
    /// Typing leads back to where output arrives.
    pub returns: bool,
    /// The pointer goes away while one types.
    pub hides_pointer: bool,
    /// The terminal under the pointer has the keyboard.
    pub follows_pointer: bool,
    /// The key for ¥ types a backslash.
    pub yen: bool,
    /// Use bright ANSI variants for bold text in the base 8 colors.
    pub bold_bright: bool,
    /// Minimum WCAG contrast ratio (<= 1.0 disables adjustment).
    pub min_contrast: f64,
    /// Horizontal and vertical padding around the cell grid, in points.
    pub padding: (f64, f64),
}

impl Default for Habits {
    fn default() -> Self {
        Self {
            cursor: Cursor::default(),
            meta: Meta::default(),
            wheel: 1.0,
            program_wheel: 1.0,
            fast: 5.0,
            returns: true,
            hides_pointer: false,
            follows_pointer: false,
            yen: false,
            bold_bright: true,
            min_contrast: 0.0,
            padding: (MARGIN, MARGIN),
        }
    }
}

/// What the user does in a terminal.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    /// To be sent as it is: typed, put together by an input method, or a key's sequence.
    Text(String),
    /// An address was clicked with the command key held.
    Link(String),
    /// The grid has another size now.
    Resized(Size),
    /// It has the keyboard, or lost it.
    Focused(bool),
    /// Something was selected, and the button let go.
    Selected,
    /// What is on the clipboard is wanted here.
    Paste,
    /// The button in the middle was clicked, where nothing leads anywhere.
    Middle,
    /// The right button was clicked at this point of the view, perhaps with Control held.
    Menu(f64, f64, bool),
    /// The pointer moved over a cell `(column, row, view_x, view_y)`, or left the view.
    Hover(Option<(usize, usize, f64, f64)>),
    /// A click landed on a cell without dragging a selection (`button`: 0 = left, 2 = middle).
    ClickCell {
        column: usize,
        row: usize,
        x: f64,
        y: f64,
        button: u8,
        command: bool,
        shift: bool,
    },
}

/// The scroll bar, which is there only while it is of use.
#[cfg(target_os = "macos")]
#[derive(Default)]
struct Bar {
    until: Cell<Option<Instant>>,
    /// Somebody looks after a while whether it can go.
    waits: Cell<bool>,
    /// The pointer is on it.
    hovered: Cell<bool>,
    /// How far below its upper end the knob is held.
    grabbed: Cell<Option<f64>>,
}

#[cfg(target_os = "macos")]
impl Bar {
    fn is_shown(&self) -> bool {
        let lingers = self.until.get().is_some_and(|it| it > Instant::now());
        lingers || self.hovered.get() || self.grabbed.get().is_some()
    }
}

#[cfg(target_os = "macos")]
pub struct Ivars {
    emulator: Emulator,
    bar: Bar,
    glyphs: RefCell<Glyphs>,
    palette: RefCell<Palette>,
    /// What an input method is still putting together.
    marked: RefCell<String>,
    size: Cell<Size>,
    focused: Cell<bool>,
    habits: Cell<Habits>,
    /// The cursor is not drawn for a moment, as it blinks.
    dark: Cell<bool>,
    /// The part of a line a trackpad has scrolled so far.
    wheel: Cell<f64>,
    /// The mouse button a program was told of, until it is let go.
    held: Cell<Option<u8>>,
    /// Cells currently underlined as a hovered link.
    hover_cells: RefCell<HashSet<(usize, usize)>>,
    hover_at: Cell<Option<(usize, usize)>>,
    press_origin: Cell<Option<(f64, f64)>>,
    had_selection: Cell<bool>,
    owner: Box<dyn Fn(Input)>,
}

#[cfg(target_os = "macos")]
define_class!(
    /// Shows an [`Emulator`].
    // SAFETY: NSView has no subclassing requirements, and this adds no Drop.
    #[unsafe(super(NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    pub struct TerminalView;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for TerminalView {}

    impl TerminalView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(isOpaque))]
        fn is_opaque(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, dirty: NSRect) {
            if let Some(context) = NSGraphicsContext::currentContext() {
                self.draw(&context.CGContext(), dirty);
            }
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            // SAFETY: the superclass takes the same size.
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            self.fit(size);
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(becomeFirstResponder))]
        fn become_first(&self) -> bool {
            self.focus(true);
            true
        }

        #[unsafe(method(resignFirstResponder))]
        fn resign_first(&self) -> bool {
            self.focus(false);
            true
        }

        /// Views that are taken out of a window lose the keyboard without being told.
        #[unsafe(method(viewWillMoveToWindow:))]
        fn will_move(&self, window: Option<&NSWindow>) {
            // SAFETY: the superclass takes the same window.
            let _: () = unsafe { msg_send![super(self), viewWillMoveToWindow: window] };
            if window.is_none() {
                self.focus(false);
                if let Some(layer) = self.layer() {
                    // Release the backing IOSurface immediately when hidden or closed.
                    // SAFETY: setting CALayer.contents to nil is always safe on the main thread.
                    unsafe { layer.setContents(None) };
                }
            } else {
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            if self.ivars().habits.get().hides_pointer {
                NSCursor::setHiddenUntilMouseMoves(true);
            }
            // While an input method puts letters together every key is its own.
            if self.ivars().marked.borrow().is_empty() {
                let letter = event.charactersIgnoringModifiers();
                let letter = letter.map(|it| it.to_string()).unwrap_or_default();
                let flags = event.modifierFlags();
                if self.key(event.keyCode(), &letter, held(flags), self.is_meta(flags)) {
                    return;
                }
            }
            self.interpretKeyEvents(&NSArray::from_slice(&[event]));
        }

        #[unsafe(method(copy:))]
        fn copy(&self, _sender: Option<&AnyObject>) {
            if let Some(text) = self.ivars().emulator.selected() {
                crate::clipboard::write(&text);
            }
        }

        #[unsafe(method(paste:))]
        fn paste(&self, _sender: Option<&AnyObject>) {
            (self.ivars().owner)(Input::Paste);
        }

        #[unsafe(method(selectAll:))]
        fn select_all(&self, _sender: Option<&AnyObject>) {
            self.ivars().emulator.select_all();
            self.refresh();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if let Some(window) = self.window() {
                window.makeFirstResponder(Some(self));
            }
            self.pressed(event);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            self.dragged(event);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            self.released(event);
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let at = self.convertPoint_fromView(event.locationInWindow(), None);
            let on_bar = self.is_on_bar(at);
            self.hover_bar(on_bar);
            if on_bar {
                if self.ivars().hover_at.take().is_some() {
                    self.set_hover_link(None);
                    (self.ivars().owner)(Input::Hover(None));
                }
                return;
            }
            let (col, row, _) = self.cell_at(event);
            if self.ivars().hover_at.replace(Some((col, row))) != Some((col, row)) {
                (self.ivars().owner)(Input::Hover(Some((col, row, at.x, at.y))));
            }
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.pointer_came();
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.hover_bar(false);
            if self.ivars().hover_at.take().is_some() {
                self.set_hover_link(None);
                (self.ivars().owner)(Input::Hover(None));
            }
        }

        #[unsafe(method(otherMouseDown:))]
        fn other_mouse_down(&self, event: &NSEvent) {
            if event.buttonNumber() == 2 {
                self.pressed_middle(event);
            }
        }

        #[unsafe(method(otherMouseUp:))]
        fn other_mouse_up(&self, event: &NSEvent) {
            if self.ivars().held.get() == Some(1) {
                self.released(event);
            }
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            let at = self.convertPoint_fromView(event.locationInWindow(), None);
            let control = event
                .modifierFlags()
                .contains(NSEventModifierFlags::Control);
            (self.ivars().owner)(Input::Menu(at.x, at.y, control));
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            self.wheeled(event);
        }
    }

    // SAFETY: every required method is here with the types AppKit passes.
    unsafe impl NSTextInputClient for TerminalView {
        #[unsafe(method(insertText:replacementRange:))]
        fn insert_text(&self, text: &AnyObject, _range: NSRange) {
            self.mark(String::new());
            let mut text = plain(text);
            if self.ivars().habits.get().yen {
                text = text.replace('¥', "\\");
            }
            if !text.is_empty() {
                self.send(text);
            }
        }

        #[unsafe(method(doCommandBySelector:))]
        fn do_command(&self, command: Sel) {
            // What a key means in a text comes here only from tests, which have no real keyboard.
            let codes = [
                (sel!(insertNewline:), 36),
                (sel!(cancelOperation:), 53),
                (sel!(insertTab:), 48),
                (sel!(deleteBackward:), 51),
                (sel!(moveUp:), 126),
                (sel!(moveDown:), 125),
                (sel!(moveLeft:), 123),
                (sel!(moveRight:), 124),
            ];
            if let Some((_, code)) = codes.iter().find(|it| it.0 == command) {
                self.key(*code, "", Held::default(), false);
            }
        }

        #[unsafe(method(setMarkedText:selectedRange:replacementRange:))]
        fn set_marked_text(&self, text: &AnyObject, _selected: NSRange, _range: NSRange) {
            self.mark(plain(text));
        }

        #[unsafe(method(unmarkText))]
        fn unmark_text(&self) {
            self.mark(String::new());
        }

        #[unsafe(method(selectedRange))]
        fn selected_range(&self) -> NSRange {
            NSRange::new(0, 0)
        }

        #[unsafe(method(markedRange))]
        fn marked_range(&self) -> NSRange {
            let length = self.ivars().marked.borrow().encode_utf16().count();
            if length == 0 {
                NSRange::new(NSNotFound as usize, 0)
            } else {
                NSRange::new(0, length)
            }
        }

        #[unsafe(method(hasMarkedText))]
        fn has_marked_text(&self) -> bool {
            !self.ivars().marked.borrow().is_empty()
        }

        #[unsafe(method_id(attributedSubstringForProposedRange:actualRange:))]
        fn substring(
            &self,
            _range: NSRange,
            _actual: NSRangePointer,
        ) -> Option<Retained<NSAttributedString>> {
            None
        }

        #[unsafe(method_id(validAttributesForMarkedText))]
        fn valid_attributes(&self) -> Retained<NSArray<NSAttributedStringKey>> {
            NSArray::new()
        }

        /// Where the candidates belong: at the cursor.
        #[unsafe(method(firstRectForCharacterRange:actualRange:))]
        fn first_rect(&self, _range: NSRange, _actual: NSRangePointer) -> NSRect {
            let own = self.convertRect_toView(self.cursor_rect(), None);
            self.window().map_or(own, |window| window.convertRectToScreen(own))
        }

        #[unsafe(method(characterIndexForPoint:))]
        fn character_index(&self, _point: NSPoint) -> NSUInteger {
            0
        }
    }
);

/// Input methods hand over plain or attributed strings.
#[cfg(target_os = "macos")]
fn plain(text: &AnyObject) -> String {
    text.downcast_ref::<NSString>()
        .map(NSString::to_string)
        .or_else(|| {
            Some(
                text.downcast_ref::<NSAttributedString>()?
                    .string()
                    .to_string(),
            )
        })
        .unwrap_or_default()
}

/// Neighbouring characters of one row that look the same.
#[cfg(target_os = "macos")]
struct Run {
    font: usize,
    color: Rgb,
    glyphs: Vec<CGGlyph>,
    points: Vec<CGPoint>,
}

#[cfg(target_os = "macos")]
impl TerminalView {
    pub fn new(
        main: MainThread,
        emulator: Emulator,
        palette: Palette,
        glyphs: Glyphs,
        owner: impl Fn(Input) + 'static,
    ) -> Retained<Self> {
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));
        let this = Self::alloc(main.marker()).set_ivars(Ivars {
            emulator,
            bar: Bar::default(),
            glyphs: RefCell::new(glyphs),
            palette: RefCell::new(palette),
            marked: RefCell::default(),
            size: Cell::new(Size {
                columns: 0,
                rows: 0,
            }),
            focused: Cell::new(false),
            habits: Cell::default(),
            dark: Cell::new(false),
            wheel: Cell::new(0.0),
            held: Cell::new(None),
            hover_cells: RefCell::default(),
            hover_at: Cell::new(None),
            press_origin: Cell::new(None),
            had_selection: Cell::new(false),
            owner: Box::new(owner),
        });
        // SAFETY: NSView's designated initializer.
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        view.setLayerContentsRedrawPolicy(NSViewLayerContentsRedrawPolicy::OnSetNeedsDisplay);
        // Otherwise macOS keeps a picture as large as the window, in twice the depth.
        view.setClipsToBounds(true);
        if let Some(layer) = view.layer() {
            // SAFETY: a constant Core Animation defines.
            layer.setContentsFormat(unsafe { kCAContentsFormatRGBA8Uint });
        }
        let what = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveInKeyWindow
            | NSTrackingAreaOptions::InVisibleRect;
        // SAFETY: the owner is the view itself, and there is nothing to tell besides.
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                frame,
                what,
                Some(&view),
                None,
            )
        };
        view.addTrackingArea(&area);
        view
    }

    pub fn emulator(&self) -> &Emulator {
        &self.ivars().emulator
    }

    /// Underlines the given screen `(row, col)` cells as a hovered link, or clears it.
    pub fn set_hover_link(&self, cells: Option<Vec<(usize, usize)>>) {
        let next: HashSet<(usize, usize)> = cells.into_iter().flatten().collect();
        let mut cur = self.ivars().hover_cells.borrow_mut();
        if *cur == next {
            return;
        }
        let had = !cur.is_empty();
        let has = !next.is_empty();
        let rows: HashSet<usize> = cur.iter().chain(next.iter()).map(|it| it.0).collect();
        *cur = next;
        drop(cur);
        for row in rows {
            self.setNeedsDisplayInRect(self.row_rect(row));
        }
        if has && !had {
            NSCursor::pointingHandCursor().set();
        } else if !has && had {
            NSCursor::IBeamCursor().set();
        }
    }

    pub fn set_palette(&self, palette: Palette) {
        let facts = &self.ivars().emulator.0.facts;
        facts.lock().unwrap_or_else(PoisonError::into_inner).palette = palette.clone();
        self.ivars().palette.replace(palette);
        self.setNeedsDisplay(true);
    }

    pub fn set_glyphs(&self, glyphs: Glyphs) {
        let cell = glyphs.cell;
        // Programs reckon in the points of the screen, of which there are two to one of these.
        let facts = &self.ivars().emulator.0.facts;
        facts.lock().unwrap_or_else(PoisonError::into_inner).cell =
            ((cell.width * 2.0) as u16, (cell.height * 2.0) as u16);
        self.ivars().glyphs.replace(glyphs);
        self.fit(self.frame().size);
        self.setNeedsDisplay(true);
    }

    pub fn set_habits(&self, habits: Habits) {
        let before = self.ivars().habits.replace(habits);
        if before.cursor != habits.cursor {
            self.ivars().emulator.set_cursor(habits.cursor);
            self.setNeedsDisplay(true);
        }
        if before.padding != habits.padding {
            self.fit(self.frame().size);
            self.setNeedsDisplay(true);
        } else if before.bold_bright != habits.bold_bright
            || (before.min_contrast - habits.min_contrast).abs() > 0.01
        {
            self.setNeedsDisplay(true);
        }
    }

    /// Whether Option is held on a side where it stands for Meta.
    fn is_meta(&self, flags: NSEventModifierFlags) -> bool {
        // Which of two equal keys it is stands in bits that only the hardware's own flags name.
        let side = |bit: usize| flags.0 & bit != 0;
        match self.ivars().habits.get().meta {
            Meta::None => false,
            Meta::Both => true,
            Meta::Left => side(0x20),
            Meta::Right => side(0x40),
        }
    }

    /// Shows the cursor if it was hidden, and the other way round, while it has the keyboard.
    pub fn blink(&self) {
        let dark = &self.ivars().dark;
        dark.set(self.ivars().focused.get() && !dark.get());
        self.setNeedsDisplayInRect(self.row_rect(self.ivars().emulator.state().cursor));
    }

    /// Shows the cursor for good.
    pub fn stop_blinking(&self) {
        if self.ivars().dark.replace(false) {
            self.setNeedsDisplayInRect(self.row_rect(self.ivars().emulator.state().cursor));
        }
    }

    /// The size of a cell in points.
    pub fn cell(&self) -> ViewSize {
        ViewSize::from(self.ivars().glyphs.borrow().cell)
    }

    pub fn view(&self) -> View {
        let view: &NSView = self;
        View::from_ns(view.retain())
    }

    pub fn has_keyboard(&self, window: &Window) -> bool {
        let view: *const Self = self;
        window
            .ns()
            .firstResponder()
            .is_some_and(|it| Retained::as_ptr(&it).cast() == view)
    }

    /// Types text as if it had been pasted.
    pub fn paste_text(&self, text: &str) {
        let text = text.replace("\r\n", "\n");
        if self
            .ivars()
            .emulator
            .mode()
            .contains(TermMode::BRACKETED_PASTE)
        {
            // Nothing in the text may end the paste early.
            let inside = text.replace('\u{1b}', "");
            self.send(format!("\u{1b}[200~{inside}\u{1b}[201~"));
        } else {
            self.send(text.replace('\n', "\r"));
        }
    }

    fn send(&self, text: String) {
        // Whoever types wants to see where.
        self.ivars().dark.set(false);
        let emulator = &self.ivars().emulator;
        emulator.clear_selection();
        if self.ivars().habits.get().returns {
            emulator.scroll_to_end();
        }
        self.refresh();
        (self.ivars().owner)(Input::Text(text));
    }

    fn key(&self, code: u16, letter: &str, held: Held, is_meta: bool) -> bool {
        if held.command && !held.control && !held.option && !held.shift {
            if code == 126 {
                self.ivars().emulator.scroll_to_top();
                self.refresh();
                return true;
            }
            if code == 125 {
                self.ivars().emulator.scroll_to_end();
                self.refresh();
                return true;
            }
        }
        let sent = keys::encode(code, letter, held, is_meta, self.ivars().emulator.mode());
        let known = sent.is_some();
        if let Some(sent) = sent {
            self.send(sent);
        }
        known
    }

    fn focus(&self, focused: bool) {
        if self.ivars().focused.replace(focused) == focused {
            return;
        }
        if self.window().is_some() {
            self.setNeedsDisplay(true);
        }
        let owner = &self.ivars().owner;
        if self
            .ivars()
            .emulator
            .mode()
            .contains(TermMode::FOCUS_IN_OUT)
        {
            owner(Input::Text(
                if focused { "\u{1b}[I" } else { "\u{1b}[O" }.into(),
            ));
        }
        owner(Input::Focused(focused));
    }

    // ---- the scroll bar ----

    fn knob(&self) -> Option<Knob> {
        let (below, past) = self.ivars().emulator.scrolled();
        let rows = self.ivars().size.get().rows;
        knob::knob(below, past, rows, self.bounds().size.height)
    }

    fn is_on_bar(&self, at: NSPoint) -> bool {
        at.x >= self.bounds().size.width - BAR && self.knob().is_some()
    }

    fn bar_rect(&self) -> NSRect {
        let size = self.bounds().size;
        NSRect::new(
            NSPoint::new(size.width - BAR, 0.0),
            NSSize::new(BAR, size.height),
        )
    }

    fn hover_bar(&self, on: bool) {
        if self.ivars().bar.hovered.replace(on) != on {
            self.setNeedsDisplayInRect(self.bar_rect());
        }
    }

    /// Shows the bar for a while, after somebody scrolled.
    fn show_bar(&self) {
        let bar = &self.ivars().bar;
        bar.until.set(Some(Instant::now() + LINGERS));
        self.setNeedsDisplayInRect(self.bar_rect());
        if bar.waits.replace(true) {
            return;
        }
        let view = self.retain();
        let look = block2::RcBlock::new(move |timer: std::ptr::NonNull<NSTimer>| {
            let bar = &view.ivars().bar;
            if bar.until.get().is_none_or(|it| it <= Instant::now()) {
                bar.waits.set(false);
                view.setNeedsDisplayInRect(view.bar_rect());
                // SAFETY: the timer is alive while it fires.
                unsafe { timer.as_ref() }.invalidate();
            }
        });
        // SAFETY: the block stays on this thread, where the timer fires.
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.4, true, &look) };
    }

    /// Takes hold of the bar. A press beside the knob brings it there.
    fn grab_bar(&self, at: NSPoint) -> bool {
        let Some(knob) = self.knob().filter(|_| self.is_on_bar(at)) else {
            return false;
        };
        let is_on = (knob.y..knob.y + knob.height).contains(&at.y);
        let held = if is_on {
            at.y - knob.y
        } else {
            knob.height / 2.0
        };
        self.ivars().bar.grabbed.set(Some(held));
        self.pull_bar(at);
        true
    }

    fn pull_bar(&self, at: NSPoint) {
        let (Some(held), Some(knob)) = (self.ivars().bar.grabbed.get(), self.knob()) else {
            return;
        };
        let emulator = &self.ivars().emulator;
        let past = emulator.scrolled().1;
        let room = self.bounds().size.height;
        emulator.scroll_to(knob::below(at.y - held, knob, past, room));
        self.show_bar();
        self.refresh();
    }

    fn draw_bar(&self, palette: &Palette) {
        let bar = &self.ivars().bar;
        let Some(knob) = self.knob().filter(|_| bar.is_shown()) else {
            return;
        };
        let is_held = bar.hovered.get() || bar.grabbed.get().is_some();
        let (wide, strength) = if is_held { (7.0, 0.5) } else { (5.0, 0.35) };
        let color = Rgba {
            rgb: palette.foreground,
            alpha: strength,
        };
        color.color().setFill();
        let place = NSRect::new(
            NSPoint::new(self.bounds().size.width - wide - 3.0, knob.y + 2.0),
            NSSize::new(wide, knob.height - 4.0),
        );
        let round = wide / 2.0;
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(place, round, round).fill();
    }

    // ---- the mouse ----

    /// The cell under the pointer, and which half of it.
    fn cell_at(&self, event: &NSEvent) -> (usize, usize, Side) {
        let at = self.convertPoint_fromView(event.locationInWindow(), None);
        let (cell, size) = (self.cell(), self.ivars().size.get());
        let (pad_x, pad_y) = self.ivars().habits.get().padding;
        let x = ((at.x - pad_x) / cell.width).max(0.0);
        let row = ((at.y - pad_y) / cell.height).clamp(0.0, size.rows.saturating_sub(1) as f64);
        let column = (x as usize).min(size.columns.saturating_sub(1));
        let past = x as usize > column || x.fract() >= 0.5;
        (
            column,
            row as usize,
            if past { Side::Right } else { Side::Left },
        )
    }

    /// Whether the program wants the mouse for itself. Shift gives it back to the user.
    fn is_reported(&self, event: &NSEvent) -> bool {
        self.ivars()
            .emulator
            .mode()
            .intersects(TermMode::MOUSE_MODE)
            && !event.modifierFlags().contains(NSEventModifierFlags::Shift)
    }

    fn tell_mouse(&self, mouse: Mouse, event: &NSEvent) {
        let (column, row, _) = self.cell_at(event);
        let mode = self.ivars().emulator.mode();
        let report = keys::report(mouse, column, row, held(event.modifierFlags()), mode);
        (self.ivars().owner)(Input::Text(report));
    }

    fn pressed(&self, event: &NSEvent) {
        let ivars = self.ivars();
        let at = self.convertPoint_fromView(event.locationInWindow(), None);
        if self.grab_bar(at) {
            return;
        }
        let (column, row, side) = self.cell_at(event);
        let flags = event.modifierFlags();
        let command = flags.contains(NSEventModifierFlags::Command);
        let shift = flags.contains(NSEventModifierFlags::Shift);
        if command && !flags.contains(NSEventModifierFlags::Option) {
            crate::views::note(event);
            ivars.press_origin.set(None);
            return (ivars.owner)(Input::ClickCell {
                column,
                row,
                x: at.x,
                y: at.y,
                button: 0,
                command: true,
                shift,
            });
        }
        if self.is_reported(event) {
            if event.clickCount() == 1 && !ivars.hover_cells.borrow().is_empty() {
                crate::views::note(event);
                ivars.press_origin.set(None);
                return (ivars.owner)(Input::ClickCell {
                    column,
                    row,
                    x: at.x,
                    y: at.y,
                    button: 0,
                    command: false,
                    shift,
                });
            }
            ivars.held.set(Some(0));
            return self.tell_mouse(Mouse::Press(0), event);
        }
        ivars.had_selection.set(ivars.emulator.selected().is_some());
        ivars
            .press_origin
            .set((event.clickCount() == 1).then_some((at.x, at.y)));
        let kind = match event.clickCount() {
            0 | 1 if flags.contains(NSEventModifierFlags::Option) => SelectionType::Block,
            0 | 1 => SelectionType::Simple,
            2 => SelectionType::Semantic,
            _ => SelectionType::Lines,
        };
        ivars.emulator.select(kind, column, row, side);
        self.refresh();
    }

    fn pressed_middle(&self, event: &NSEvent) {
        let ivars = self.ivars();
        let at = self.convertPoint_fromView(event.locationInWindow(), None);
        if self.is_reported(event) && !event.modifierFlags().contains(NSEventModifierFlags::Option)
        {
            ivars.held.set(Some(1));
            return self.tell_mouse(Mouse::Press(1), event);
        }
        if let Some(window) = self.window() {
            window.makeFirstResponder(Some(self));
        }
        let (column, row, _) = self.cell_at(event);
        let flags = event.modifierFlags();
        crate::views::note(event);
        (ivars.owner)(Input::ClickCell {
            column,
            row,
            x: at.x,
            y: at.y,
            button: 2,
            command: flags.contains(NSEventModifierFlags::Command),
            shift: flags.contains(NSEventModifierFlags::Shift),
        });
    }

    /// Takes the keyboard from another terminal, for those who want it to follow the pointer.
    fn pointer_came(&self) {
        let window = self.window().filter(|it| it.isKeyWindow());
        let Some(window) = window.filter(|_| self.ivars().habits.get().follows_pointer) else {
            return;
        };
        let holder = window.firstResponder();
        if holder.is_some_and(|it| it.downcast_ref::<Self>().is_some()) {
            window.makeFirstResponder(Some(self));
        }
    }

    fn dragged(&self, event: &NSEvent) {
        let ivars = self.ivars();
        if ivars.bar.grabbed.get().is_some() {
            return self.pull_bar(self.convertPoint_fromView(event.locationInWindow(), None));
        }
        if let Some(button) = ivars.held.get() {
            let wanted = TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION;
            if ivars.emulator.mode().intersects(wanted) {
                self.tell_mouse(Mouse::Move(Some(button)), event);
            }
            return;
        }
        let y = self.convertPoint_fromView(event.locationInWindow(), None).y;
        if y < 0.0 {
            ivars.emulator.scroll(1);
        } else if y > self.bounds().size.height {
            ivars.emulator.scroll(-1);
        }
        let (column, row, side) = self.cell_at(event);
        ivars.emulator.select_to(column, row, side);
        self.refresh();
    }

    fn released(&self, event: &NSEvent) {
        let ivars = self.ivars();
        if ivars.bar.grabbed.take().is_some() {
            return self.show_bar();
        }
        if let Some(button) = ivars.held.take() {
            return self.tell_mouse(Mouse::Release(button), event);
        }
        let origin = ivars.press_origin.take();
        let had = ivars.had_selection.replace(false);
        if ivars.emulator.selected().is_some() {
            (ivars.owner)(Input::Selected);
        } else {
            ivars.emulator.clear_selection();
            self.refresh();
            if let Some((ox, oy)) = origin.filter(|_| !had) {
                let at = self.convertPoint_fromView(event.locationInWindow(), None);
                if (at.x - ox).hypot(at.y - oy) <= 4.0 {
                    let (column, row, _) = self.cell_at(event);
                    let flags = event.modifierFlags();
                    crate::views::note(event);
                    (ivars.owner)(Input::ClickCell {
                        column,
                        row,
                        x: at.x,
                        y: at.y,
                        button: 0,
                        command: flags.contains(NSEventModifierFlags::Command),
                        shift: flags.contains(NSEventModifierFlags::Shift),
                    });
                }
            }
        }
    }

    fn wheeled(&self, event: &NSEvent) {
        let ivars = self.ivars();
        let habits = ivars.habits.get();
        let flags = event.modifierFlags();
        let shift = flags.contains(NSEventModifierFlags::Shift);
        // With Shift held the system turns a wheel sideways.
        let points = match event.scrollingDeltaY() {
            0.0 if shift => event.scrollingDeltaX(),
            points => points,
        };
        let moved = if event.hasPreciseScrollingDeltas() {
            points / self.cell().height
        } else {
            points
        };
        let own = ivars.emulator.mode();
        let is_own = own.intersects(TermMode::MOUSE_MODE | TermMode::ALT_SCREEN);
        let mut speed = if is_own {
            habits.program_wheel
        } else {
            habits.wheel
        };
        if shift || flags.contains(NSEventModifierFlags::Option) {
            speed *= habits.fast;
        }
        let sum = ivars.wheel.get() + moved * speed;
        let lines = sum.trunc();
        ivars.wheel.set(sum - lines);
        let count = lines.abs() as usize;
        if count == 0 {
            return;
        }
        let up = lines > 0.0;
        let mode = ivars.emulator.mode();
        if self.is_reported(event) {
            for _ in 0..count.min(20) {
                self.tell_mouse(if up { Mouse::WheelUp } else { Mouse::WheelDown }, event);
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            let key = keys::encode(if up { 126 } else { 125 }, "", Held::default(), false, mode);
            (ivars.owner)(Input::Text(key.unwrap_or_default().repeat(count.min(20))));
        } else {
            ivars.emulator.scroll(lines as i32);
            self.show_bar();
            self.refresh();
        }
    }

    /// Gives the grid as many rows and columns as there is room for.
    fn fit(&self, size: NSSize) {
        let cell = self.ivars().glyphs.borrow().cell;
        let (pad_x, pad_y) = self.ivars().habits.get().padding;
        let count =
            |room: f64, pad: f64, each: f64| ((room - 2.0 * pad) / each).floor().max(1.0) as usize;
        let size = Size {
            columns: count(size.width, pad_x, cell.width).max(2),
            rows: count(size.height, pad_y, cell.height),
        };
        if self.ivars().size.replace(size) != size {
            self.ivars().emulator.resize(size);
            self.setNeedsDisplay(true);
            (self.ivars().owner)(Input::Resized(size));
        }
    }

    pub fn size(&self) -> Size {
        self.ivars().size.get()
    }

    fn mark(&self, text: String) {
        if *self.ivars().marked.borrow() != text {
            self.ivars().marked.replace(text);
            self.setNeedsDisplayInRect(self.row_rect(self.ivars().emulator.state().cursor));
        }
    }

    /// Marks what changed since the last call for drawing.
    pub fn refresh(&self) {
        let (all, rows) = {
            let mut state = self.ivars().emulator.state();
            if state.all || !state.dirty.is_empty() {
                state.look_again();
            }
            let cursor = state.term.grid().cursor.point.line.0.max(0) as usize
                + state.term.grid().display_offset();
            let before = std::mem::replace(&mut state.cursor, cursor);
            state.dirty.extend([before, cursor]);
            (
                std::mem::take(&mut state.all),
                std::mem::take(&mut state.dirty),
            )
        };
        if all {
            self.setNeedsDisplay(true);
        } else {
            for row in rows {
                self.setNeedsDisplayInRect(self.row_rect(row));
            }
        }
    }

    fn row_rect(&self, row: usize) -> NSRect {
        let height = self.ivars().glyphs.borrow().cell.height;
        let width = self.bounds().size.width;
        let (_, pad_y) = self.ivars().habits.get().padding;
        NSRect::new(
            NSPoint::new(0.0, pad_y + row as f64 * height),
            NSSize::new(width, height),
        )
    }

    fn cursor_rect(&self) -> NSRect {
        let cell = self.ivars().glyphs.borrow().cell;
        let (pad_x, pad_y) = self.ivars().habits.get().padding;
        let state = self.ivars().emulator.state();
        let point = state.term.grid().cursor.point;
        NSRect::new(
            NSPoint::new(
                pad_x + point.column.0 as f64 * cell.width,
                pad_y + f64::from(point.line.0) * cell.height,
            ),
            cell,
        )
    }

    fn draw(&self, context: &CGContext, dirty: NSRect) {
        let ivars = self.ivars();
        let (mut glyphs, palette) = (ivars.glyphs.borrow_mut(), ivars.palette.borrow());
        let CGSize { width, height } = glyphs.cell;
        fill(context, palette.background, dirty);
        // Text is drawn upwards, and this view counts down.
        CGContext::set_text_matrix(
            Some(context),
            CGAffineTransform {
                a: 1.0,
                b: 0.0,
                c: 0.0,
                d: -1.0,
                tx: 0.0,
                ty: 0.0,
            },
        );
        let state = ivars.emulator.state();
        let habits = ivars.habits.get();
        let (pad_x, pad_y) = habits.padding;
        let first = ((dirty.origin.y - pad_y) / height).floor().max(0.0) as i32;
        let last = ((dirty.origin.y + dirty.size.height - pad_y) / height).ceil() as i32;
        let content = state.term.renderable_content();
        let offset = content.display_offset as i32;
        let bold_bright = habits.bold_bright;
        let resolve = |color: Color, bold: bool| match color {
            Color::Spec(it) => Rgb(it.r, it.g, it.b),
            Color::Indexed(index) => palette.indexed(index),
            Color::Named(NamedColor::Background) => palette.background,
            Color::Named(name) if (name as usize) < 8 && bold && bold_bright => {
                palette.ansi[name as usize + 8]
            }
            Color::Named(name) if (name as usize) < 16 => palette.ansi[name as usize],
            Color::Named(NamedColor::DimForeground) => {
                palette.foreground.towards(palette.background)
            }
            Color::Named(_) => palette.foreground,
        };
        let mut contrast_cache: std::collections::HashMap<(Rgb, Rgb, bool), Rgb> =
            std::collections::HashMap::new();
        let mut runs: Vec<Run> = Vec::new();
        // Places come in the order of the cells, so each is passed once.
        let places = state.search.as_ref();
        let current = places.map_or(0, |it| it.at);
        let mut places = places
            .map(|it| it.places.iter().enumerate())
            .into_iter()
            .flatten()
            .skip_while(|it| it.1.end().line.0 + offset < 0)
            .peekable();
        for cell in content.display_iter {
            let row = cell.point.line.0 + offset;
            if row < first || row >= last {
                continue;
            }
            let bold = cell.flags.contains(Flags::BOLD);
            let mut front = resolve(cell.fg, bold);
            let mut back = resolve(cell.bg, false);
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut front, &mut back);
            }
            let dim = cell.flags.contains(Flags::DIM);
            if dim {
                front = front.towards(back);
            }
            if habits.min_contrast > 1.0 && !is_graphic_glyph(cell.c) {
                let wanted = if dim {
                    (habits.min_contrast * 0.5).max(1.0)
                } else {
                    habits.min_contrast
                };
                front = *contrast_cache
                    .entry((back, front, dim))
                    .or_insert_with(|| adjust_contrast(back, front, wanted));
            }
            while places.peek().is_some_and(|it| *it.1.end() < cell.point) {
                places.next();
            }
            if let Some((at, _)) = places.peek().filter(|it| it.1.contains(&cell.point)) {
                (front, back) = palette.found(*at == current);
            }
            if content.selection.is_some_and(|it| it.contains(cell.point)) {
                back = palette.selection;
            }
            let x = pad_x + cell.point.column.0 as f64 * width;
            let y = pad_y + f64::from(row) * height;
            let place = cell_at(x, y, glyphs.cell);
            if back != palette.background {
                fill(context, back, place);
            }
            let spacer = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER | Flags::HIDDEN;
            if cell.flags.intersects(spacer) {
                continue;
            }
            let hover_underlined = row >= 0
                && ivars
                    .hover_cells
                    .borrow()
                    .contains(&(row as usize, cell.point.column.0));
            if cell.flags.intersects(Flags::ALL_UNDERLINES) || hover_underlined {
                line(context, front, x, y + glyphs.baseline + 2.0, width);
            }
            if cell.flags.contains(Flags::STRIKEOUT) {
                line(context, front, x, y + glyphs.baseline - 4.0, width);
            }
            if cell.c == ' ' || cell.c == '\t' {
                continue;
            }
            if let Some(shape) = boxes::shape(cell.c, place) {
                shape.draw(context, front, back);
                continue;
            }
            let weight = Weight {
                bold,
                italic: cell.flags.contains(Flags::ITALIC),
            };
            let Some(glyph) = glyphs.find(cell.c, weight) else {
                continue;
            };
            let point = CGPoint::new(x, -(y + glyphs.baseline));
            match runs
                .last_mut()
                .filter(|it| it.font == glyph.font && it.color == front)
            {
                Some(run) => {
                    run.glyphs.push(glyph.glyph);
                    run.points.push(point);
                }
                None => runs.push(Run {
                    font: glyph.font,
                    color: front,
                    glyphs: vec![glyph.glyph],
                    points: vec![point],
                }),
            }
        }
        let cursor = content.cursor;
        let under = state.term.grid()[cursor.point].c;
        drop(state);
        for run in &runs {
            ink(context, run.color);
            glyphs.draw(context, run.font, &run.glyphs, &run.points);
        }
        let row = cursor.point.line.0 + offset;
        let is_dark = ivars.dark.get() && ivars.focused.get();
        if cursor.shape != CursorShape::Hidden && !is_dark && row >= first && row < last {
            let at = CGPoint::new(
                pad_x + cursor.point.column.0 as f64 * width,
                pad_y + f64::from(row) * height,
            );
            self.draw_cursor(context, &mut glyphs, &palette, at, cursor.shape, under);
        }
        drop(glyphs);
        self.draw_bar(&palette);
    }

    /// The cursor, or what an input method is putting together where it stands.
    fn draw_cursor(
        &self,
        context: &CGContext,
        glyphs: &mut Glyphs,
        palette: &Palette,
        at: CGPoint,
        shape: CursorShape,
        under: char,
    ) {
        let CGSize { width, height } = glyphs.cell;
        let marked = self.ivars().marked.borrow();
        let mut x = at.x;
        for letter in marked.chars() {
            let wide = if is_wide(letter) { 2.0 * width } else { width };
            fill(
                context,
                palette.background,
                CGRect::new(CGPoint::new(x, at.y), CGSize::new(wide, height)),
            );
            if let Some(glyph) = glyphs.find(letter, Weight::default()) {
                ink(context, palette.foreground);
                let point = CGPoint::new(x, -(at.y + glyphs.baseline));
                glyphs.draw(context, glyph.font, &[glyph.glyph], &[point]);
            }
            line(context, palette.foreground, x, at.y + height - 2.0, wide);
            x += wide;
        }
        let whole = cell_at(x, at.y, glyphs.cell);
        let shape = if marked.is_empty() {
            shape
        } else {
            CursorShape::Beam
        };
        let color = palette.cursor;
        match shape {
            CursorShape::Beam => {
                let bar = CGRect::new(whole.origin, CGSize::new(2.0, height));
                fill(context, color, bar);
            }
            CursorShape::Underline => line(context, color, x, at.y + height - 2.0, width),
            _ if self.ivars().focused.get() && shape == CursorShape::Block => {
                fill(context, color, whole);
                if let Some(glyph) = glyphs
                    .find(under, Weight::default())
                    .filter(|_| under != ' ')
                {
                    ink(context, palette.background);
                    let point = CGPoint::new(x, -(at.y + glyphs.baseline));
                    glyphs.draw(context, glyph.font, &[glyph.glyph], &[point]);
                }
            }
            // Hollow while another view has the keyboard.
            _ => {
                line(context, color, x, at.y, width);
                line(context, color, x, at.y + height - 1.0, width);
                for x in [x, x + width - 1.0] {
                    fill(
                        context,
                        color,
                        CGRect::new(CGPoint::new(x, at.y), CGSize::new(1.0, height)),
                    );
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn held(flags: NSEventModifierFlags) -> Held {
    Held {
        shift: flags.contains(NSEventModifierFlags::Shift),
        option: flags.contains(NSEventModifierFlags::Option),
        control: flags.contains(NSEventModifierFlags::Control),
        command: flags.contains(NSEventModifierFlags::Command),
    }
}

/// Whether a letter takes two cells.
pub(crate) fn is_wide(letter: char) -> bool {
    letter.width() == Some(2)
}

#[cfg(target_os = "macos")]
fn ink(context: &CGContext, color: Rgb) {
    let (red, green, blue) = color.parts();
    // Colours of the screen's own space would double the depth of what macOS keeps of the view.
    let color = CGColor::new_srgb(red, green, blue, 1.0);
    CGContext::set_fill_color_with_color(Some(context), Some(&color));
}

#[cfg(target_os = "macos")]
fn fill(context: &CGContext, color: Rgb, rect: CGRect) {
    ink(context, color);
    CGContext::fill_rect(Some(context), rect);
}

/// A cell with its edges on dots of the screen, so that nothing shines through between two of them.
#[cfg(target_os = "macos")]
fn cell_at(x: f64, y: f64, size: CGSize) -> CGRect {
    let (left, top) = (zoom::pixel(x), zoom::pixel(y));
    let (right, bottom) = (zoom::pixel(x + size.width), zoom::pixel(y + size.height));
    CGRect::new(
        CGPoint::new(left, top),
        CGSize::new(right - left, bottom - top),
    )
}

#[cfg(target_os = "macos")]
fn line(context: &CGContext, color: Rgb, x: f64, y: f64, width: f64) {
    fill(context, color, cell_at(x, y, CGSize::new(width, 1.0)));
}

pub(crate) fn is_graphic_glyph(ch: char) -> bool {
    matches!(ch, '\u{2500}'..='\u{259F}' | '\u{E0A4}'..='\u{E0D6}')
}

fn luminance(color: Rgb) -> f64 {
    let channel = |v: u8| {
        let v = f64::from(v) / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(color.0) + 0.7152 * channel(color.1) + 0.0722 * channel(color.2)
}

pub fn contrast_ratio(a: Rgb, b: Rgb) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Nudges `fg` lighter or darker until its WCAG contrast against `bg` reaches `wanted`.
pub fn adjust_contrast(bg: Rgb, fg: Rgb, wanted: f64) -> Rgb {
    if wanted <= 1.0 || contrast_ratio(bg, fg) >= wanted {
        return fg;
    }
    let step = |mut c: Rgb, lighter: bool| -> Rgb {
        for _ in 0..48 {
            if contrast_ratio(bg, c) >= wanted {
                break;
            }
            let next = if lighter {
                Rgb(
                    c.0.saturating_add(((255 - c.0) as f64 * 0.1).ceil() as u8),
                    c.1.saturating_add(((255 - c.1) as f64 * 0.1).ceil() as u8),
                    c.2.saturating_add(((255 - c.2) as f64 * 0.1).ceil() as u8),
                )
            } else {
                Rgb(
                    c.0.saturating_sub((c.0 as f64 * 0.1).ceil() as u8),
                    c.1.saturating_sub((c.1 as f64 * 0.1).ceil() as u8),
                    c.2.saturating_sub((c.2 as f64 * 0.1).ceil() as u8),
                )
            };
            if next == c {
                break;
            }
            c = next;
        }
        c
    };
    let prefer_light = luminance(fg) >= luminance(bg);
    let first = step(fg, prefer_light);
    if contrast_ratio(bg, first) >= wanted {
        return first;
    }
    let second = step(fg, !prefer_light);
    if contrast_ratio(bg, second) > contrast_ratio(bg, first) {
        second
    } else {
        first
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emulator(columns: usize, rows: usize) -> (Emulator, Arc<Mutex<Vec<Said>>>) {
        let said: Arc<Mutex<Vec<Said>>> = Arc::default();
        let heard = Arc::clone(&said);
        let emulator = Emulator::new(Size { columns, rows }, 100, move |it| {
            heard.lock().unwrap().push(it)
        });
        (emulator, said)
    }

    #[test]
    fn keeps_a_screen() {
        let (emulator, _) = emulator(10, 3);
        assert!(emulator.feed("a\u{1b}[31mb\u{1b}[0m\r\n中文\r\n".as_bytes()));
        assert_eq!(emulator.text(), "ab\n中文");
        emulator.feed(b"1\r\n2\r\n3");
        assert_eq!(emulator.text(), "1\n2\n3");
        emulator.scroll(2);
        assert_eq!(emulator.text(), "ab\n中文\n1");
        emulator.resize(Size {
            columns: 4,
            rows: 3,
        });
        emulator.scroll_to_end();
        emulator.feed(b"\r\nabcdef");
        assert_eq!(emulator.text(), "3\nabcd\nef");
    }

    #[test]
    fn answers_programs_but_not_old_questions() {
        let (emulator, said) = emulator(10, 3);
        emulator.feed(b"ab\x1b[6n\x1b]11;?\x07\x1b]52;c;aGk=\x07");
        let answers = std::mem::take(&mut *said.lock().unwrap());
        assert_eq!(answers[0], Said::Answer("\u{1b}[1;3R".into()));
        assert_eq!(
            answers[1],
            Said::Answer("\u{1b}]11;rgb:0a0a/0a0a/0a0a\u{7}".into())
        );
        assert_eq!(answers[2], Said::Copied("hi".into()));
        emulator.restore(
            Size {
                columns: 20,
                rows: 2,
            },
            "back\u{1b}[6n",
        );
        assert_eq!(emulator.text(), "back");
        assert!(said.lock().unwrap().is_empty());
        emulator.feed(b"\x1b[6n");
        assert_eq!(said.lock().unwrap().len(), 1);
    }

    #[test]
    fn selects_text() {
        let (emulator, _) = emulator(20, 3);
        emulator.feed("one two\r\n中文 three".as_bytes());
        emulator.select(SelectionType::Semantic, 5, 0, Side::Left);
        assert_eq!(emulator.selected().as_deref(), Some("two"));
        emulator.select(SelectionType::Simple, 4, 0, Side::Left);
        emulator.select_to(3, 1, Side::Right);
        assert_eq!(emulator.selected().as_deref(), Some("two\n中文"));
        emulator.clear_selection();
        assert_eq!(emulator.selected(), None);
    }

    #[test]
    fn looks_for_text() {
        let (emulator, _) = emulator(20, 3);
        emulator.feed("Foo (a)\r\n中文 foo\r\nx\r\ny\r\nz\r\nfoo foo".as_bytes());
        let found = |count, at| Found { count, at };
        // The newest comes first, and the way up leads around to it again.
        assert_eq!(emulator.find("foo"), found(4, 4));
        assert_eq!(emulator.find_next(-1), found(4, 3));
        assert_eq!(emulator.text(), "y\nz\nfoo foo");
        assert_eq!(emulator.find_next(-1), found(4, 2));
        assert!(emulator.text().contains("中文 foo"));
        // More output moves the lines, but not the place.
        emulator.feed(b"\r\nfoo\r\nfoo");
        emulator.state().look_again();
        assert_eq!(emulator.found(), found(6, 2));
        assert_eq!(emulator.find_next(-2), found(6, 6));
        for (text, count) in [("Foo", 1), ("(a)", 1), ("中文", 1), ("a|x", 0), ("", 0)] {
            assert_eq!(emulator.find(text).count, count, "{text}");
        }
        assert_eq!(emulator.find_with("foo", true, false).unwrap().count, 5);
        assert_eq!(emulator.find_with("foo", false, false).unwrap().count, 6);
        assert_eq!(emulator.find_with("f.o|Foo", true, true).unwrap().count, 6);
        assert!(emulator.find_with("[unclosed", false, true).is_err());
        emulator.forget_history();
        assert_eq!(emulator.find("foo").count, 4);
    }

    #[test]
    fn finds_addresses() {
        let (emulator, _) = emulator(60, 2);
        emulator.feed(
            "见 (https://a.b/c_(d)?e=1). \u{1b}]8;;file:///x\u{7}here\u{1b}]8;;\u{7}".as_bytes(),
        );
        let row = emulator.text();
        let at = |text: &str| {
            let before = &row[..row.find(text).unwrap()];
            before
                .chars()
                .map(|it| if is_wide(it) { 2 } else { 1 })
                .sum::<usize>()
        };
        assert_eq!(
            emulator.link(at("a.b"), 0).as_deref(),
            Some("https://a.b/c_(d)?e=1")
        );
        assert_eq!(emulator.link(at("here"), 0).as_deref(), Some("file:///x"));
        assert_eq!(emulator.link(0, 0), None);
        assert_eq!(emulator.link(59, 1), None);
    }

    #[test]
    fn enforces_minimum_contrast() {
        let dark = Rgb(18, 18, 20);
        let low = Rgb(45, 45, 50);
        let fixed = adjust_contrast(dark, low, 4.5);
        assert!(contrast_ratio(dark, fixed) >= 4.5);
        let bright = Rgb(240, 240, 240);
        assert_eq!(adjust_contrast(dark, bright, 4.5), bright);
        assert!(is_graphic_glyph('─') && !is_graphic_glyph('A'));
    }

    #[test]
    fn buffers_mode_2026_updates_and_flushes_on_timeout() {
        let (emulator, _) = emulator(20, 3);
        let clear_drawn = || {
            let mut state = emulator.state();
            state.all = false;
            state.dirty.clear();
        };
        emulator.feed(b"old frame");
        assert_eq!(emulator.text(), "old frame");
        clear_drawn();

        // Inside BSU..ESU the frame is held back so partial clears never flash.
        let news = emulator.feed(b"\x1b[?2026h\x1b[H\x1b[2Jhalf");
        assert!(!news);
        assert!(emulator.sync_deadline().is_some());
        assert_eq!(emulator.text(), "old frame");

        let news = emulator.feed(b" frame\x1b[?2026l");
        assert!(news);
        assert!(emulator.sync_deadline().is_none());
        assert_eq!(emulator.text(), "half frame");
        clear_drawn();

        // An unclosed frame expires automatically instead of wedging the terminal.
        assert!(!emulator.feed(b"\x1b[?2026h\x1b[H\x1b[2Jstuck"));
        assert!(emulator.sync_deadline().is_some());
        assert_eq!(emulator.text(), "half frame");
        std::thread::sleep(Duration::from_millis(180));
        assert!(emulator.flush_expired_sync());
        assert!(emulator.sync_deadline().is_none());
        assert_eq!(emulator.text(), "stuck");
    }
}
