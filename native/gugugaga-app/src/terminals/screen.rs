//! A terminal's screen, kept so a window that opens later sees what is already there.
//!
//! Lines that scroll away are stored as the text and colors that draw them again, which takes far
//! less memory than their cells. [`Screen::snapshot`] writes everything out the same way.

use serde_json::Value;
use std::collections::VecDeque;
use std::fmt::Write;
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthChar;
use vte::{Params, Parser, Perform};

use super::program::{self, title_change, Activity, Change, Program, Tracker, Turn};
use crate::backend::now;

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum Color {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

/// Bits of [`Style::flags`] in the order of their SGR numbers.
const FLAGS: [(u16, u8); 8] = [
    (1, 1),
    (1 << 1, 2),
    (1 << 2, 3),
    (1 << 3, 5),
    (1 << 4, 7),
    (1 << 5, 8),
    (1 << 6, 9),
    (1 << 7, 53),
];

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
struct Style {
    front: Color,
    back: Color,
    line: Color,
    flags: u16,
    /// 0 is none, then straight, double, curly, dotted, dashed.
    underline: u8,
    /// An index into [`Core::links`], plus one.
    link: u16,
}

#[derive(Clone, Debug)]
struct Cell {
    /// Empty for the second half of a wide character.
    text: CellText,
    style: Style,
}

#[derive(Clone, Debug, PartialEq)]
enum CellText {
    Blank,
    One(char),
    /// A character with marks that combine with it.
    Many(Box<str>),
    WideTail,
}

impl Cell {
    fn blank(style: Style) -> Self {
        // Erased cells keep only the background.
        let style = Style {
            back: style.back,
            ..Style::default()
        };
        Self {
            text: CellText::Blank,
            style,
        }
    }
    fn is_plain(&self) -> bool {
        self.text == CellText::Blank && self.style == Style::default()
    }
}

#[derive(Clone, Debug)]
struct Row {
    cells: Vec<Cell>,
    /// The line goes on in the next row.
    wrapped: bool,
}

impl Row {
    fn new(columns: usize, style: Style) -> Self {
        Self {
            cells: vec![Cell::blank(style); columns],
            wrapped: false,
        }
    }

    fn text(&self) -> String {
        let mut text = String::new();
        for cell in &self.cells {
            match &cell.text {
                CellText::Blank => text.push(' '),
                CellText::WideTail => {}
                CellText::One(letter) => text.push(*letter),
                CellText::Many(letters) => text.push_str(letters),
            }
        }
        text.truncate(text.trim_end().len());
        text
    }
}

#[derive(Clone, Copy, Default)]
struct Cursor {
    row: usize,
    column: usize,
    /// The last column was written; the next character starts a new row.
    full: bool,
    style: Style,
    drawing: [bool; 2],
    shifted: bool,
}

struct Grid {
    rows: VecDeque<Row>,
    cursor: Cursor,
    saved: Cursor,
    top: usize,
    bottom: usize,
}

impl Grid {
    fn new(columns: usize, rows: usize) -> Self {
        Self {
            rows: (0..rows)
                .map(|_| Row::new(columns, Style::default()))
                .collect(),
            cursor: Cursor::default(),
            saved: Cursor::default(),
            top: 0,
            bottom: rows - 1,
        }
    }
}

/// Private modes a page must be told to be in the same state. The cursor and screen are separate.
const KEPT_MODES: [u16; 14] = [
    1, 9, 66, 1000, 1002, 1003, 1004, 1005, 1006, 1007, 1015, 1016, 2004, 2031,
];

struct Core {
    columns: usize,
    rows: usize,
    main: Grid,
    alternate: Grid,
    on_alternate: bool,
    history: VecDeque<String>,
    history_open: bool,
    history_limit: usize,
    links: Vec<String>,
    modes: Vec<u16>,
    wrap: bool,
    insert: bool,
    origin: bool,
    syncing: bool,
    cursor_hidden: bool,
    cursor_shape: u16,
    tabs: Vec<bool>,
    keyboard: Vec<u16>,
    last: Option<char>,
    title: String,
    folder: String,
    /// Marks shells print around prompts, for whoever waits for one.
    prompts: u64,
    facts: Vec<Fact>,
    asks: Vec<Ask>,
    program: Program,
    turns: Tracker,
}

/// Something a program said besides what it shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Fact {
    Title(String),
    Bell,
    /// A command the shell ran has ended.
    Finished(Option<i32>),
    /// Whether the program wants to hear of theme changes.
    Themes(bool),
    /// An agent began or ended a turn, under this title.
    Turn(Turn, String),
    /// A program reported its status.
    Program(Change),
}

/// A question of a program that the terminal itself answers.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// The answer.
    Known(String),
    /// A colour of the theme: one of the 256, or [`FOREGROUND`] and those after it.
    Color(String, usize),
    /// Light or dark.
    Scheme,
    /// Pixels of the text area (14) or of one cell (16).
    Pixels(u16),
}

/// The background and the cursor follow it.
pub const FOREGROUND: usize = 256;
const MOST_ASKS: usize = 64;

pub struct Screen {
    parser: Parser,
    core: Core,
    sync_buffer: Vec<u8>,
    sync_deadline: Option<Instant>,
}

const SYNC_LIMIT: usize = 256 << 10;
const SYNC_TIMEOUT: Duration = Duration::from_millis(150);

pub struct Snapshot {
    pub text: String,
    pub columns: usize,
    pub rows: usize,
    pub alternate: bool,
    pub keyboard: u16,
    pub title: String,
    pub folder: String,
}

impl Screen {
    pub fn new(columns: usize, rows: usize, history_limit: usize) -> Self {
        let (columns, rows) = (columns.max(2), rows.max(1));
        Self {
            parser: Parser::new(),
            core: Core {
                columns,
                rows,
                main: Grid::new(columns, rows),
                alternate: Grid::new(columns, rows),
                on_alternate: false,
                history: VecDeque::new(),
                history_open: false,
                history_limit,
                links: Vec::new(),
                modes: Vec::new(),
                wrap: true,
                insert: false,
                origin: false,
                syncing: false,
                cursor_hidden: false,
                cursor_shape: 0,
                tabs: default_tabs(columns),
                keyboard: Vec::new(),
                last: None,
                title: String::new(),
                folder: String::new(),
                prompts: 0,
                facts: Vec::new(),
                asks: Vec::new(),
                program: Program::default(),
                turns: Tracker::default(),
            },
            sync_buffer: Vec::new(),
            sync_deadline: None,
        }
    }

    pub fn feed(&mut self, mut bytes: &[u8]) {
        self.flush_expired_sync();
        while !bytes.is_empty() {
            if !self.core.syncing {
                let consumed = self.parser.advance_until_terminated(&mut self.core, bytes);
                bytes = &bytes[consumed..];
                if self.core.syncing {
                    self.sync_deadline = Some(Instant::now() + SYNC_TIMEOUT);
                }
                continue;
            }
            if self.sync_buffer.len() + bytes.len() > SYNC_LIMIT {
                self.flush_sync();
                continue;
            }
            let prev_len = self.sync_buffer.len();
            self.sync_buffer.extend_from_slice(bytes);
            if let Some(end) = find_sync_end(&self.sync_buffer, prev_len) {
                let mut buffered = std::mem::take(&mut self.sync_buffer);
                let rest = buffered.split_off(end);
                self.parser.advance(&mut self.core, &buffered);
                self.core.syncing = false;
                self.sync_deadline = None;
                bytes = &[];
                if !rest.is_empty() {
                    self.feed(&rest);
                }
            } else {
                break;
            }
        }
    }

    pub fn flush_expired_sync(&mut self) {
        if self.sync_deadline.is_some_and(|d| Instant::now() >= d) {
            self.flush_sync();
        }
    }

    fn flush_sync(&mut self) {
        let buffered = std::mem::take(&mut self.sync_buffer);
        if !buffered.is_empty() {
            self.parser.advance(&mut self.core, &buffered);
        }
        self.core.syncing = false;
        self.sync_deadline = None;
    }

    /// How many prompts a shell has shown.
    pub fn prompts(&self) -> u64 {
        self.core.prompts
    }

    /// What was said since the last call.
    pub fn take_facts(&mut self) -> Vec<Fact> {
        std::mem::take(&mut self.core.facts)
    }

    /// What was asked since the last call.
    pub fn take_asks(&mut self) -> Vec<Ask> {
        std::mem::take(&mut self.core.asks)
    }

    /// What the program running here last said of itself.
    pub fn program(&self) -> Value {
        self.core.program.describe()
    }

    pub fn title(&self) -> &str {
        &self.core.title
    }

    pub fn folder(&self) -> &str {
        &self.core.folder
    }

    pub fn clear_history(&mut self) {
        self.flush_sync();
        self.core.history.clear();
        self.core.history_open = false;
    }

    pub fn resize(&mut self, columns: usize, rows: usize) {
        self.flush_sync();
        self.core.resize(columns.max(2), rows.max(1));
    }

    /// The last lines as plain text, and how many of them are on the screen now.
    pub fn read(&self, lines: usize) -> (String, usize) {
        let core = &self.core;
        let grid = if core.on_alternate {
            &core.alternate
        } else {
            &core.main
        };
        let shown: Vec<String> = grid.rows.iter().map(Row::text).collect();
        let end = shown
            .iter()
            .rposition(|it| !it.is_empty())
            .map_or(0, |at| at + 1);
        let before = if core.on_alternate {
            0
        } else {
            lines.saturating_sub(end).min(core.history.len())
        };
        let history = core
            .history
            .iter()
            .skip(core.history.len() - before)
            .map(|it| plain(it));
        let all: Vec<String> = history.chain(shown.into_iter().take(end)).collect();
        (all.join("\n"), end)
    }

    /// Whether the program wants pasted text marked as such, which one that takes a prompt does.
    pub fn takes_pastes(&self) -> bool {
        self.core.modes.contains(&2004)
    }

    /// Everything that draws this screen in an empty terminal of the same size.
    pub fn snapshot(&self, history_lines: Option<usize>) -> Snapshot {
        let core = &self.core;
        Snapshot {
            text: core.write(history_lines),
            columns: core.columns,
            rows: core.rows,
            alternate: core.on_alternate,
            keyboard: core.keyboard.last().copied().unwrap_or(0),
            title: core.title.clone(),
            folder: core.folder.clone(),
        }
    }
}

/// A line of the history without its colours and links.
fn plain(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line.chars().peekable();
    while let Some(letter) = rest.next() {
        if letter != '\x1b' {
            out.push(letter);
        } else if rest.next_if_eq(&'[').is_some() {
            rest.by_ref().find(|it| ('@'..='~').contains(it));
        } else if rest.next_if_eq(&']').is_some() {
            while let Some(inside) = rest.next() {
                if inside == '\x07' || inside == '\x1b' && rest.next_if_eq(&'\\').is_some() {
                    break;
                }
            }
        } else {
            rest.next();
        }
    }
    out.trim_end().to_owned()
}

fn default_tabs(columns: usize) -> Vec<bool> {
    (0..columns).map(|column| column % 8 == 0).collect()
}

impl Core {
    fn grid(&mut self) -> &mut Grid {
        if self.on_alternate {
            &mut self.alternate
        } else {
            &mut self.main
        }
    }

    // ---- writing it out ----

    fn write_style(&self, out: &mut String, from: Style, to: Style) {
        if from == to {
            return;
        }
        if from.link != to.link {
            let url = to
                .link
                .checked_sub(1)
                .and_then(|index| self.links.get(usize::from(index)));
            let _ = write!(out, "\x1b]8;;{}\x1b\\", url.map_or("", String::as_str));
        }
        let plain = |style: Style| Style { link: 0, ..style };
        if plain(from) == plain(to) {
            return;
        }
        out.push_str("\x1b[0");
        for (flag, code) in FLAGS {
            if to.flags & flag != 0 {
                let _ = write!(out, ";{code}");
            }
        }
        match to.underline {
            0 => {}
            1 => out.push_str(";4"),
            shape => {
                let _ = write!(out, ";4:{shape}");
            }
        }
        for (color, base) in [(to.front, 30_u16), (to.back, 40), (to.line, 50)] {
            match color {
                Color::Default => {}
                Color::Indexed(index) if index < 8 && base != 50 => {
                    let _ = write!(out, ";{}", base + u16::from(index));
                }
                Color::Indexed(index) if index < 16 && base != 50 => {
                    let _ = write!(out, ";{}", base + 52 + u16::from(index));
                }
                Color::Indexed(index) => {
                    let _ = write!(out, ";{};5;{index}", base + 8);
                }
                Color::Rgb(r, g, b) => {
                    let _ = write!(out, ";{};2;{r};{g};{b}", base + 8);
                }
            }
        }
        out.push('m');
    }

    /// One row, starting and ending without any style.
    fn write_row(&self, out: &mut String, row: &Row) {
        let end = if row.wrapped {
            row.cells.len()
        } else {
            row.cells
                .iter()
                .rposition(|cell| !cell.is_plain())
                .map_or(0, |at| at + 1)
        };
        let mut style = Style::default();
        for cell in &row.cells[..end] {
            if cell.text == CellText::WideTail {
                continue;
            }
            self.write_style(out, style, cell.style);
            style = cell.style;
            match &cell.text {
                CellText::One(character) => out.push(*character),
                CellText::Many(text) => out.push_str(text),
                CellText::Blank | CellText::WideTail => out.push(' '),
            }
        }
        self.write_style(out, style, Style::default());
    }

    fn write_grid(&self, out: &mut String, grid: &Grid, whole: bool) {
        let used = grid
            .rows
            .iter()
            .rposition(|row| row.wrapped || row.cells.iter().any(|cell| !cell.is_plain()))
            .map_or(0, |at| at + 1);
        // Below lines that scrolled away every row counts, or the page would show the wrong ones.
        let count = if whole { grid.rows.len() } else { used };
        for (index, row) in grid.rows.iter().take(count).enumerate() {
            self.write_row(out, row);
            if index + 1 < count && !row.wrapped {
                out.push_str("\r\n");
            }
        }
        if grid.top > 0 || grid.bottom + 1 < self.rows {
            let _ = write!(out, "\x1b[{};{}r", grid.top + 1, grid.bottom + 1);
        }
        let cursor = grid.cursor;
        let _ = write!(out, "\x1b[{};{}H", cursor.row + 1, cursor.column + 1);
        self.write_style(out, Style::default(), cursor.style);
    }

    fn write(&self, history_lines: Option<usize>) -> String {
        let mut out = String::new();
        let shown = history_lines.unwrap_or(usize::MAX).min(self.history.len());
        for line in self.history.iter().skip(self.history.len() - shown) {
            out.push_str(line);
            out.push_str("\r\n");
        }
        if self.history_open && shown > 0 {
            // The newest line goes on in the first row.
            out.truncate(out.len() - 2);
        }
        self.write_grid(&mut out, &self.main, shown > 0);
        if self.on_alternate {
            out.push_str("\x1b[0m\x1b[?1049h\x1b[H\x1b[2J");
            self.write_grid(&mut out, &self.alternate, false);
        }
        for mode in &self.modes {
            let _ = write!(out, "\x1b[?{mode}h");
        }
        if !self.wrap {
            out.push_str("\x1b[?7l");
        }
        if self.insert {
            out.push_str("\x1b[4h");
        }
        if self.cursor_hidden {
            out.push_str("\x1b[?25l");
        }
        if self.cursor_shape != 0 {
            let _ = write!(out, "\x1b[{} q", self.cursor_shape);
        }
        out
    }

    // ---- moving things ----

    /// Keeps the top row of the main screen as it scrolls away.
    fn remember(&mut self, row: &Row) {
        if self.history_limit == 0 {
            return;
        }
        let mut text = String::new();
        self.write_row(&mut text, row);
        match self.history.back_mut() {
            Some(last) if self.history_open => last.push_str(&text),
            _ => self.history.push_back(text),
        }
        self.history_open = row.wrapped;
        while self.history.len() > self.history_limit {
            self.history.pop_front();
        }
    }

    fn scroll_up(&mut self, count: usize) {
        let columns = self.columns;
        let keeps = !self.on_alternate && self.main.top == 0;
        for _ in 0..count.min(self.rows) {
            let grid = self.grid();
            let blank = Row::new(columns, grid.cursor.style);
            let (top, bottom) = (grid.top, grid.bottom);
            let Some(gone) = grid.rows.remove(top) else {
                return;
            };
            grid.rows.insert(bottom, blank);
            if keeps {
                self.remember(&gone);
            }
        }
    }

    fn scroll_down(&mut self, count: usize) {
        let columns = self.columns;
        let rows = self.rows;
        let grid = self.grid();
        for _ in 0..count.min(rows) {
            grid.rows.remove(grid.bottom);
            grid.rows
                .insert(grid.top, Row::new(columns, grid.cursor.style));
        }
    }

    fn line_feed(&mut self) {
        let rows = self.rows;
        let grid = self.grid();
        grid.cursor.full = false;
        if grid.cursor.row == grid.bottom {
            self.scroll_up(1);
        } else if grid.cursor.row + 1 < rows {
            grid.cursor.row += 1;
        }
    }

    fn move_to(&mut self, row: usize, column: usize) {
        let (rows, columns, origin) = (self.rows, self.columns, self.origin);
        let grid = self.grid();
        let (first, last) = if origin {
            (grid.top, grid.bottom)
        } else {
            (0, rows - 1)
        };
        grid.cursor.row = (first + row).min(last);
        grid.cursor.column = column.min(columns - 1);
        grid.cursor.full = false;
    }

    /// Clears cells `from..to` of a row.
    fn erase(&mut self, row: usize, from: usize, to: usize) {
        let columns = self.columns;
        let grid = self.grid();
        let blank = Cell::blank(grid.cursor.style);
        if let Some(row) = grid.rows.get_mut(row) {
            row.cells[from.min(columns)..to.min(columns)].fill(blank);
            if to >= columns {
                row.wrapped = false;
            }
        }
    }

    fn put(&mut self, character: char, width: usize) {
        let columns = self.columns;
        if width == 0 {
            return self.combine(character);
        }
        if width > columns {
            return;
        }
        let must_wrap = {
            let cursor = self.grid().cursor;
            cursor.full || cursor.column + width > columns
        };
        if must_wrap {
            if self.wrap {
                let grid = self.grid();
                let row = grid.cursor.row;
                grid.rows[row].wrapped = true;
                grid.cursor.column = 0;
                self.line_feed();
            } else {
                self.grid().cursor.column = columns - width;
            }
        }
        let insert = self.insert;
        let grid = self.grid();
        let Cursor {
            row, column, style, ..
        } = grid.cursor;
        let cells = &mut grid.rows[row].cells;
        if insert {
            for _ in 0..width {
                cells.pop();
                cells.insert(column, Cell::blank(style));
            }
        }
        // Half of a wide character cannot stay.
        if cells[column].text == CellText::WideTail && column > 0 {
            cells[column - 1].text = CellText::Blank;
        }
        if let Some(after) = cells.get_mut(column + width) {
            if after.text == CellText::WideTail {
                after.text = CellText::Blank;
            }
        }
        cells[column] = Cell {
            text: CellText::One(character),
            style,
        };
        if width == 2 {
            cells[column + 1] = Cell {
                text: CellText::WideTail,
                style,
            };
        }
        if column + width >= columns {
            grid.cursor.column = columns - 1;
            grid.cursor.full = true;
        } else {
            grid.cursor.column += width;
            grid.cursor.full = false;
        }
    }

    fn combine(&mut self, mark: char) {
        let grid = self.grid();
        let Cursor {
            row, column, full, ..
        } = grid.cursor;
        let cells = &mut grid.rows[row].cells;
        let mut at = if full {
            column
        } else {
            column.saturating_sub(1)
        };
        if cells[at].text == CellText::WideTail {
            at = at.saturating_sub(1);
        }
        let mut text = match &cells[at].text {
            CellText::One(character) => character.to_string(),
            CellText::Many(text) => text.to_string(),
            CellText::Blank | CellText::WideTail => return,
        };
        // Nothing legitimate stacks this many.
        if text.len() < 64 {
            text.push(mark);
            cells[at].text = CellText::Many(text.into());
        }
    }

    fn resize(&mut self, columns: usize, rows: usize) {
        if (columns, rows) == (self.columns, self.rows) {
            return;
        }
        let main = std::mem::replace(&mut self.main, Grid::new(columns, rows));
        // Programs on the alternate screen draw it again; the main one flows into its new width.
        self.alternate = refit(
            std::mem::replace(&mut self.alternate, Grid::new(columns, rows)),
            columns,
            rows,
        );
        self.columns = columns;
        self.rows = rows;
        self.tabs = default_tabs(columns);
        self.flow_into_main(main);
    }

    fn flow_into_main(&mut self, old: Grid) {
        let (columns, rows) = (self.columns, self.rows);
        let used = old
            .rows
            .iter()
            .rposition(|row| row.wrapped || row.cells.iter().any(|cell| !cell.is_plain()))
            .map_or(0, |at| at + 1)
            .max(old.cursor.row + 1);
        let mut flowed: Vec<Row> = Vec::new();
        let mut cursor = (0, 0);
        let mut line: Vec<Cell> = Vec::new();
        let mut cursor_at = None;
        for (index, row) in old.rows.into_iter().take(used).enumerate() {
            if index == old.cursor.row {
                cursor_at = Some(line.len() + old.cursor.column + usize::from(old.cursor.full));
            }
            let wrapped = row.wrapped;
            let mut cells = row.cells;
            if !wrapped {
                let end = cells
                    .iter()
                    .rposition(|cell| !cell.is_plain())
                    .map_or(0, |at| at + 1);
                cells.truncate(end);
            }
            line.extend(cells);
            if wrapped && index + 1 < used {
                continue;
            }
            let start = flowed.len();
            let mut starts = vec![0];
            let mut width = 0;
            for (at, cell) in line.iter().enumerate() {
                let next_is_tail = line
                    .get(at + 1)
                    .is_some_and(|next| next.text == CellText::WideTail);
                if width + 1 + usize::from(next_is_tail) > columns {
                    starts.push(at);
                    width = 0;
                }
                let _ = cell;
                width += 1;
            }
            for (piece, from) in starts.iter().enumerate() {
                let to = starts.get(piece + 1).copied().unwrap_or(line.len());
                let mut cells = line[*from..to].to_vec();
                cells.resize(columns, Cell::blank(Style::default()));
                flowed.push(Row {
                    cells,
                    wrapped: piece + 1 < starts.len(),
                });
            }
            if let Some(at) = cursor_at.take() {
                let piece = starts.iter().rposition(|from| *from <= at).unwrap_or(0);
                cursor = (start + piece, at - starts[piece]);
            }
            line.clear();
        }
        let over = flowed.len().saturating_sub(rows);
        for row in flowed.drain(..over) {
            self.remember(&row);
        }
        for (index, row) in flowed.into_iter().enumerate() {
            self.main.rows[index] = row;
        }
        self.main.cursor = Cursor {
            row: cursor.0.saturating_sub(over).min(rows - 1),
            column: cursor.1.min(columns - 1),
            full: false,
            ..old.cursor
        };
        self.main.saved = Cursor {
            row: old.saved.row.min(rows - 1),
            column: old.saved.column.min(columns - 1),
            ..old.saved
        };
    }

    fn switch_screen(&mut self, on: bool, clear: bool) {
        if on == self.on_alternate {
            return;
        }
        if on && clear {
            self.alternate = Grid::new(self.columns, self.rows);
        }
        let style = self.grid().cursor;
        self.on_alternate = on;
        if on {
            self.alternate.cursor = style;
        }
        std::mem::take(&mut self.keyboard);
    }

    fn set_private_mode(&mut self, mode: u16, on: bool) {
        match mode {
            6 => {
                self.origin = on;
                self.move_to(0, 0);
            }
            7 => self.wrap = on,
            25 => self.cursor_hidden = !on,
            2026 => self.syncing = on,
            47 | 1047 => self.switch_screen(on, false),
            1048 => self.save_cursor(on),
            1049 => {
                if on {
                    self.save_cursor(true);
                }
                self.switch_screen(on, true);
                if !on {
                    self.save_cursor(false);
                }
            }
            mode if KEPT_MODES.contains(&mode) => {
                self.modes.retain(|it| *it != mode);
                if on {
                    self.modes.push(mode);
                }
                if mode == 2031 {
                    self.facts.push(Fact::Themes(on));
                }
            }
            _ => {}
        }
    }

    /// Saves the cursor, or puts it back.
    fn save_cursor(&mut self, save: bool) {
        let (rows, columns) = (self.rows, self.columns);
        let grid = self.grid();
        if save {
            grid.saved = grid.cursor;
        } else {
            grid.cursor = grid.saved;
            grid.cursor.row = grid.cursor.row.min(rows - 1);
            grid.cursor.column = grid.cursor.column.min(columns - 1);
        }
    }

    fn set_style(&mut self, params: &Params) {
        let links = self.grid().cursor.style.link;
        let mut style = self.grid().cursor.style;
        let mut groups = params.iter();
        while let Some(group) = groups.next() {
            let code = group.first().copied().unwrap_or(0);
            match code {
                0 => {
                    style = Style {
                        link: links,
                        ..Style::default()
                    }
                }
                4 => style.underline = group.get(1).map_or(1, |shape| *shape as u8),
                21 => style.underline = 2,
                22 => style.flags &= !3,
                24 => style.underline = 0,
                30..=37 => style.front = Color::Indexed((code - 30) as u8),
                39 => style.front = Color::Default,
                40..=47 => style.back = Color::Indexed((code - 40) as u8),
                49 => style.back = Color::Default,
                59 => style.line = Color::Default,
                90..=97 => style.front = Color::Indexed((code - 82) as u8),
                100..=107 => style.back = Color::Indexed((code - 92) as u8),
                38 | 48 | 58 => {
                    let mut given: Vec<u16> = group[1..].to_vec();
                    if given.is_empty() {
                        // The old way writes the parts as parameters of their own.
                        let mut next = || groups.next().and_then(|it| it.first().copied());
                        let kind = next().unwrap_or(0);
                        let count = if kind == 2 { 3 } else { 1 };
                        given.push(kind);
                        given.extend((0..count).filter_map(|_| next()));
                    }
                    let parts = &given[given.len().min(1)..];
                    let color = match (given.first(), parts) {
                        (Some(5), [index, ..]) => Color::Indexed(*index as u8),
                        // The newer way may name a color space first.
                        (Some(2), [.., r, g, b]) => Color::Rgb(*r as u8, *g as u8, *b as u8),
                        _ => continue,
                    };
                    match code {
                        38 => style.front = color,
                        48 => style.back = color,
                        _ => style.line = color,
                    }
                }
                code => {
                    for (flag, on) in FLAGS {
                        if code == u16::from(on) {
                            style.flags |= flag;
                        } else if code == u16::from(on) + 20 && on > 2 && on < 10
                            || code == 55 && on == 53
                        {
                            style.flags &= !flag;
                        }
                    }
                }
            }
        }
        self.grid().cursor.style = style;
    }

    fn ask(&mut self, ask: Ask) {
        if self.asks.len() < MOST_ASKS {
            self.asks.push(ask);
        }
    }

    fn turn(&mut self, activity: Option<Activity>) {
        if let Some(turn) = self.turns.follow(activity) {
            self.facts.push(Fact::Turn(turn, self.title.clone()));
        }
    }

    fn reset(&mut self) {
        let change = self.program.reset(now());
        self.facts.extend(change.map(Fact::Program));
        let blank = Screen::new(self.columns, self.rows, self.history_limit).core;
        let old = std::mem::replace(self, blank);
        // What is no part of the picture goes on.
        self.history = old.history;
        self.title = old.title;
        self.folder = old.folder;
        self.prompts = old.prompts;
        self.facts = old.facts;
        self.asks = old.asks;
        self.program = old.program;
        self.turns = old.turns;
    }
}

/// Cuts or fills a grid to a size, keeping its top left corner.
fn refit(mut grid: Grid, columns: usize, rows: usize) -> Grid {
    grid.rows
        .resize_with(rows, || Row::new(columns, Style::default()));
    for row in &mut grid.rows {
        row.cells
            .resize_with(columns, || Cell::blank(Style::default()));
        row.wrapped = false;
    }
    grid.top = 0;
    grid.bottom = rows - 1;
    for cursor in [&mut grid.cursor, &mut grid.saved] {
        cursor.row = cursor.row.min(rows - 1);
        cursor.column = cursor.column.min(columns - 1);
    }
    grid
}

/// The line-drawing characters programs ask for with `ESC ( 0`.
fn drawing(character: char) -> char {
    const LINES: &str = "◆▒␉␌␍␊°±␤␋┘┐┌└┼⎺⎻─⎼⎽├┤┴┬│≤≥π≠£·";
    match character {
        '`'..='~' => LINES
            .chars()
            .nth(character as usize - '`' as usize)
            .unwrap_or(character),
        _ => character,
    }
}

impl Perform for Core {
    fn terminated(&self) -> bool {
        self.syncing
    }

    fn print(&mut self, character: char) {
        let cursor = self.grid().cursor;
        let character = if cursor.drawing[usize::from(cursor.shifted)] {
            drawing(character)
        } else {
            character
        };
        self.last = Some(character);
        self.put(character, character.width().unwrap_or(0));
    }

    fn execute(&mut self, byte: u8) {
        let columns = self.columns;
        match byte {
            0x07 => self.facts.push(Fact::Bell),
            0x08 => {
                let cursor = &mut self.grid().cursor;
                cursor.column = cursor.column.saturating_sub(1);
                cursor.full = false;
            }
            0x09 => {
                let from = self.grid().cursor.column + 1;
                let next = (from..columns)
                    .find(|column| self.tabs[*column])
                    .unwrap_or(columns - 1);
                self.grid().cursor.column = next;
            }
            0x0a..=0x0c => self.line_feed(),
            0x0d => {
                let cursor = &mut self.grid().cursor;
                cursor.column = 0;
                cursor.full = false;
            }
            0x0e => self.grid().cursor.shifted = true,
            0x0f => self.grid().cursor.shifted = false,
            _ => {}
        }
    }

    fn csi_dispatch(&mut self, params: &Params, marks: &[u8], _ignore: bool, action: char) {
        let value = |index: usize| {
            params
                .iter()
                .nth(index)
                .and_then(|group| group.first().copied())
                .unwrap_or(0)
        };
        let count = usize::from(value(0).max(1));
        let (columns, rows) = (self.columns, self.rows);
        let Cursor { row, column, .. } = self.grid().cursor;
        match (marks, action) {
            ([], 'A') => {
                let top = self.grid().top;
                let first = if row >= top { top } else { 0 };
                self.grid().cursor.row = row.saturating_sub(count).max(first);
                self.grid().cursor.full = false;
            }
            ([], 'B' | 'e') => {
                let bottom = self.grid().bottom;
                let last = if row <= bottom { bottom } else { rows - 1 };
                self.grid().cursor.row = (row + count).min(last);
                self.grid().cursor.full = false;
            }
            ([], 'C' | 'a') => {
                self.grid().cursor.column = (column + count).min(columns - 1);
                self.grid().cursor.full = false;
            }
            ([], 'D') => {
                self.grid().cursor.column = column.saturating_sub(count);
                self.grid().cursor.full = false;
            }
            ([], 'E' | 'F') => {
                self.csi_dispatch(params, &[], false, if action == 'E' { 'B' } else { 'A' });
                self.grid().cursor.column = 0;
            }
            ([], 'G' | '`') => {
                self.grid().cursor.column = (count - 1).min(columns - 1);
                self.grid().cursor.full = false;
            }
            ([], 'H' | 'f') => self.move_to(count - 1, usize::from(value(1).max(1)) - 1),
            ([], 'd') => {
                self.move_to(count - 1, column);
            }
            ([] | [b'?'], 'J') => match value(0) {
                0 => {
                    self.erase(row, column, columns);
                    for below in row + 1..rows {
                        self.erase(below, 0, columns);
                    }
                }
                1 => {
                    for above in 0..row {
                        self.erase(above, 0, columns);
                    }
                    self.erase(row, 0, column + 1);
                }
                2 => {
                    for all in 0..rows {
                        self.erase(all, 0, columns);
                    }
                }
                3 => {
                    self.history.clear();
                    self.history_open = false;
                }
                _ => {}
            },
            ([] | [b'?'], 'K') => match value(0) {
                0 => self.erase(row, column, columns),
                1 => self.erase(row, 0, column + 1),
                2 => self.erase(row, 0, columns),
                _ => {}
            },
            ([], 'X') => self.erase(row, column, column + count),
            ([], 'L' | 'M') => {
                let grid = self.grid();
                if row < grid.top || row > grid.bottom {
                    return;
                }
                let blank = Row::new(columns, grid.cursor.style);
                for _ in 0..count.min(grid.bottom - row + 1) {
                    let (from, to) = if action == 'L' {
                        (grid.bottom, row)
                    } else {
                        (row, grid.bottom)
                    };
                    grid.rows.remove(from);
                    grid.rows.insert(to, blank.clone());
                }
                grid.cursor.column = 0;
                grid.cursor.full = false;
            }
            ([], '@' | 'P') => {
                let grid = self.grid();
                let blank = Cell::blank(grid.cursor.style);
                let cells = &mut grid.rows[row].cells;
                for _ in 0..count.min(columns - column) {
                    if action == '@' {
                        cells.pop();
                        cells.insert(column, blank.clone());
                    } else {
                        cells.remove(column);
                        cells.push(blank.clone());
                    }
                }
                grid.cursor.full = false;
            }
            ([], 'S') => self.scroll_up(count),
            ([], 'T') => self.scroll_down(count),
            ([], 'b') => {
                if let Some(last) = self.last {
                    for _ in 0..count.min(columns * rows) {
                        self.put(last, last.width().unwrap_or(0));
                    }
                }
            }
            ([], 'I') => (0..count).for_each(|_| self.execute(0x09)),
            ([], 'Z') => {
                let mut at = column;
                for _ in 0..count {
                    at = (0..at).rev().find(|it| self.tabs[*it]).unwrap_or(0);
                }
                self.grid().cursor.column = at;
            }
            ([], 'g') => match value(0) {
                0 => self.tabs[column] = false,
                3 => self.tabs.fill(false),
                _ => {}
            },
            ([], 'm') => self.set_style(params),
            ([], 'r') => {
                let last = if value(1) == 0 {
                    rows
                } else {
                    usize::from(value(1)).min(rows)
                };
                if count < last {
                    let grid = self.grid();
                    grid.top = count - 1;
                    grid.bottom = last - 1;
                    self.move_to(0, 0);
                }
            }
            ([], 's') => self.save_cursor(true),
            ([], 'u') => self.save_cursor(false),
            ([], 'h' | 'l') if value(0) == 4 => self.insert = action == 'h',
            ([b'?'], 'h' | 'l') => {
                for group in params {
                    if let Some(mode) = group.first() {
                        self.set_private_mode(*mode, action == 'h');
                    }
                }
            }
            ([b' '], 'q') => self.cursor_shape = value(0),
            ([b'!'], 'p') => {
                self.wrap = true;
                self.insert = false;
                self.origin = false;
                self.syncing = false;
                self.cursor_hidden = false;
                self.modes.clear();
                let grid = self.grid();
                grid.cursor.style = Style::default();
                grid.top = 0;
                grid.bottom = rows - 1;
            }
            ([], 'c') if value(0) == 0 => self.ask(Ask::Known("\x1b[?1;2c".into())),
            ([b'>'], 'c') if value(0) == 0 => self.ask(Ask::Known("\x1b[>0;276;0c".into())),
            ([b'>'], 'q') if value(0) == 0 => {
                self.ask(Ask::Known("\x1bP>|xterm.js(6.0.0)\x1b\\".into()));
            }
            ([], 'n') if value(0) == 5 => self.ask(Ask::Known("\x1b[0n".into())),
            ([] | [b'?'], 'n') if value(0) == 6 => {
                let private = if marks.is_empty() { "" } else { "?" };
                let at = format!("\x1b[{private}{};{}R", row + 1, column + 1);
                self.ask(Ask::Known(at));
            }
            ([b'?'], 'n') if value(0) == 996 => self.ask(Ask::Scheme),
            ([b'?', b'$'], 'p') => {
                let mode = value(0);
                let state = match mode {
                    7 => 2 - u8::from(self.wrap),
                    25 => 1 + u8::from(self.cursor_hidden),
                    1049 | 47 | 1047 => 2 - u8::from(self.on_alternate),
                    2026 => 2 - u8::from(self.syncing),
                    _ if self.modes.contains(&mode) => 1,
                    _ if KEPT_MODES.contains(&mode) => 2,
                    _ => 0,
                };
                self.ask(Ask::Known(format!("\x1b[?{mode};{state}$y")));
            }
            ([], 't') if value(0) == 18 => {
                self.ask(Ask::Known(format!("\x1b[8;{rows};{columns}t")));
            }
            ([], 't') if matches!(value(0), 14 | 16) => self.ask(Ask::Pixels(value(0))),
            ([b'?'], 'u') => {
                let flags = self.keyboard.last().copied().unwrap_or(0);
                self.ask(Ask::Known(format!("\x1b[?{flags}u")));
            }
            ([b'>'], 'u') => self.keyboard.push(value(0)),
            ([b'<'], 'u') => {
                let kept = self.keyboard.len().saturating_sub(count);
                self.keyboard.truncate(kept);
            }
            ([b'='], 'u') => {
                let flags = value(0);
                let now = self.keyboard.pop().unwrap_or(0);
                self.keyboard.push(match value(1) {
                    2 => now | flags,
                    3 => now & !flags,
                    _ => flags,
                });
            }
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, marks: &[u8], _ignore: bool, byte: u8) {
        match (marks, byte) {
            ([], b'7') => self.save_cursor(true),
            ([], b'8') => self.save_cursor(false),
            ([], b'D') => self.line_feed(),
            ([], b'E') => {
                self.grid().cursor.column = 0;
                self.line_feed();
            }
            ([], b'M') => {
                let grid = self.grid();
                grid.cursor.full = false;
                if grid.cursor.row == grid.top {
                    self.scroll_down(1);
                } else {
                    grid.cursor.row = grid.cursor.row.saturating_sub(1);
                }
            }
            ([], b'H') => {
                let column = self.grid().cursor.column;
                self.tabs[column] = true;
            }
            ([], b'=') => self.set_private_mode(66, true),
            ([], b'>') => self.set_private_mode(66, false),
            ([], b'c') => self.reset(),
            ([b'#'], b'8') => {
                let grid = self.grid();
                for cell in grid.rows.iter_mut().flat_map(|row| &mut row.cells) {
                    cell.text = CellText::One('E');
                }
            }
            ([set @ (b'(' | b')')], kind) => {
                self.grid().cursor.drawing[usize::from(*set == b')')] = kind == b'0';
            }
            _ => {}
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell: bool) {
        let text = |index: usize| {
            String::from_utf8_lossy(params.get(index).copied().unwrap_or_default()).into_owned()
        };
        match params.first().copied().unwrap_or_default() {
            b"0" | b"2" => {
                // A title may hold semicolons.
                let rest: Vec<_> = params[1..]
                    .iter()
                    .map(|part| String::from_utf8_lossy(part))
                    .collect();
                let before = std::mem::replace(&mut self.title, rest.join(";"));
                self.facts.push(Fact::Title(self.title.clone()));
                if self.title != before {
                    let activity = self.program.activity();
                    self.turn(activity.or_else(|| title_change(&before, &self.title)));
                }
            }
            b"4" => {
                for pair in params[1..]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .filter(|pair| pair[1] == b"?")
                {
                    let index = String::from_utf8_lossy(pair[0]).parse().ok();
                    if let Some(index) = index.filter(|it: &usize| *it < FOREGROUND) {
                        self.ask(Ask::Color(format!("4;{index}"), index));
                    }
                }
            }
            first @ (b"10" | b"11" | b"12") => {
                // Further values are for the slots that follow.
                let first = usize::from(first[1] - b'0');
                for (index, value) in (first..3).zip(&params[1..]) {
                    if *value == b"?" {
                        self.ask(Ask::Color((10 + index).to_string(), FOREGROUND + index));
                    }
                }
            }
            b"7501" if text(1).trim() == "?" => self.ask(Ask::Known(program::SUPPORT.into())),
            b"7501" => {
                if let Some(change) = self.program.hear(&text(1), now()) {
                    self.facts.push(Fact::Program(change));
                    let activity = self.program.activity();
                    if activity.is_some() {
                        self.turn(activity);
                    }
                }
            }
            b"7" => {
                if let Some(folder) = file_url(&text(1)) {
                    self.folder = folder;
                }
            }
            b"8" => {
                let url = text(2);
                let index = if url.is_empty() {
                    0
                } else {
                    let known = self.links.iter().position(|link| *link == url);
                    let at = known.unwrap_or_else(|| {
                        self.links.push(url);
                        self.links.len() - 1
                    });
                    u16::try_from(at + 1).unwrap_or(0)
                };
                self.grid().cursor.style.link = index;
            }
            b"133" if text(1) == "A" => {
                self.prompts += 1;
                let change = self.program.prompt(now());
                self.facts.extend(change.map(Fact::Program));
            }
            b"133" if text(1) == "D" => self.facts.push(Fact::Finished(text(2).parse().ok())),
            _ => {}
        }
    }
}

/// Finds the end byte offset of the earliest synchronized-output terminator in `buffer`
/// starting from `prev_len` (with a small lookback so split escapes are caught).
fn find_sync_end(buffer: &[u8], prev_len: usize) -> Option<usize> {
    const ESU: &[u8] = b"\x1b[?2026l";
    const RIS: &[u8] = b"\x1bc";
    const DECSTR: &[u8] = b"\x1b[!p";
    let start = prev_len.saturating_sub(ESU.len() - 1);
    let mut i = start;
    while i < buffer.len() {
        if buffer[i] == 0x1b {
            let tail = &buffer[i..];
            if tail.starts_with(ESU) {
                return Some(i + ESU.len());
            }
            if tail.starts_with(RIS) {
                return Some(i + RIS.len());
            }
            if tail.starts_with(DECSTR) {
                return Some(i + DECSTR.len());
            }
        }
        i += 1;
    }
    None
}

/// The path of `file://host/path`.
fn file_url(url: &str) -> Option<String> {
    let rest = url.strip_prefix("file://")?;
    let path = &rest[rest.find('/')?..];
    let mut bytes = Vec::with_capacity(path.len());
    let mut left = path.as_bytes();
    while let [first, rest @ ..] = left {
        let code = (*first == b'%')
            .then(|| std::str::from_utf8(rest.get(..2)?).ok())
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        bytes.push(code.unwrap_or(*first));
        left = if code.is_some() { &rest[2..] } else { rest };
    }
    let decoded = String::from_utf8(bytes).ok()?;
    #[cfg(windows)]
    {
        let b = decoded.as_bytes();
        if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
            return Some(decoded[1..].to_owned());
        }
    }
    Some(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(text: &str) -> Screen {
        let mut screen = Screen::new(10, 4, 100);
        screen.feed(text.as_bytes());
        screen
    }

    fn lines(screen: &Screen) -> Vec<String> {
        let rows = &screen.core.main.rows;
        rows.iter()
            .map(|row| {
                let mut text = String::new();
                screen.core.write_row(&mut text, row);
                text
            })
            .collect()
    }

    /// Drawing a snapshot must give the same screen, and so the same snapshot again.
    fn survives(text: &str) -> Screen {
        let first = screen(text);
        let snapshot = first.snapshot(None).text;
        let second = screen(&snapshot);
        assert_eq!(second.snapshot(None).text, snapshot, "{text:?}");
        assert_eq!(lines(&second), lines(&first), "{text:?}");
        second
    }

    #[test]
    fn draws_itself_again() {
        for text in [
            "hello",
            "one\r\ntwo\r\n\r\nfour",
            "1\r\n2\r\n3\r\n4\r\n5\r\n6",
            "a line longer than ten columns",
            "\x1b[1;31mred\x1b[0m \x1b[48;2;1;2;3mback\x1b[0m",
            "中文宽字符混合abc",
            "e\u{301}clair",
            "\x1b[4:3;58;5;9mcurly\x1b[0m",
            "\x1b]8;;https://a.b\x1b\\link\x1b]8;;\x1b\\ x",
            "top\x1b[?1049h\x1b[Hfull screen\x1b[2;3H",
            "\x1b[2;3r\x1b[2;1Ha\r\nb\r\nc",
            "\x1b[?2004h\x1b[?1h\x1b[?25l\x1b[5 qx",
            "\x1b(0lqk\x1b(B",
        ] {
            survives(text);
        }
    }

    #[test]
    fn keeps_what_scrolls_away() {
        let screen = survives("1\r\n2\r\n3\r\n4\r\n5\r\n6");
        assert_eq!(screen.core.history, ["1", "2"]);
        assert_eq!(lines(&screen), ["3", "4", "5", "6"]);
        let recent = screen.snapshot(Some(1)).text;
        assert!(recent.starts_with("2\r\n3"));
    }

    #[test]
    fn joins_a_long_line_in_history() {
        let screen = survives("abcdefghijKLMNO\r\n2\r\n3\r\n4\r\n5");
        assert_eq!(screen.core.history, ["abcdefghijKLMNO"]);
    }

    #[test]
    fn flows_into_a_new_width() {
        let mut screen = screen("abcdefghijKLMNO\r\nnext");
        screen.resize(5, 4);
        assert_eq!(lines(&screen), ["abcde", "fghij", "KLMNO", "next"]);
        assert_eq!(screen.core.main.cursor.row, 3);
        screen.resize(20, 4);
        assert_eq!(lines(&screen)[..2], ["abcdefghijKLMNO", "next"]);
        screen.resize(4, 2);
        assert_eq!(screen.core.history, ["abcdefghijKLMNO"[..12].to_owned()]);
    }

    #[test]
    fn follows_titles_folders_and_prompts() {
        let mut screen = screen(
            "\x1b]0;a;b\x07\x1b]7;file://host/tmp/a%20b\x07\x1b]133;A\x07\x07\x1b]133;D;2\x07",
        );
        assert_eq!(screen.title(), "a;b");
        assert_eq!(screen.folder(), "/tmp/a b");
        assert_eq!(screen.prompts(), 1);
        let facts = [
            Fact::Title("a;b".into()),
            Fact::Bell,
            Fact::Finished(Some(2)),
        ];
        assert_eq!(screen.take_facts(), facts);
    }

    #[test]
    fn leaves_the_alternate_screen_as_it_was() {
        let mut screen = screen("shell\x1b[?1049h\x1b[Hvim");
        assert!(screen.snapshot(None).alternate);
        screen.feed(b"\x1b[?1049l!");
        assert_eq!(lines(&screen)[0], "shell!");
    }

    #[test]
    fn inserts_deletes_and_erases() {
        assert_eq!(lines(&screen("abcdef\x1b[3D\x1b[2@"))[0], "abc  def");
        assert_eq!(lines(&screen("abcdef\x1b[4D\x1b[2P"))[0], "abef");
        assert_eq!(lines(&screen("abcdef\x1b[3D\x1b[K"))[0], "abc");
        assert_eq!(
            lines(&screen("1\r\n2\r\n3\x1b[2;1H\x1b[L"))[..4],
            ["1", "", "2", "3"]
        );
        assert_eq!(lines(&screen("ab\x1b[3b"))[0], "abbbb");
    }

    #[test]
    fn never_panics_on_noise() {
        const BYTES: &[u8] = b"\x1b[]?;0123456789ABCDHJKLMPSTXmhlrsu@\r\n\x07\xe4\xb8\xad ab";
        let mut state = 7_u32;
        let mut screen = Screen::new(12, 5, 20);
        for round in 0..400 {
            let noise: Vec<u8> = (0..200)
                .map(|_| {
                    state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    BYTES[(state >> 16) as usize % BYTES.len()]
                })
                .collect();
            screen.feed(&noise);
            if round % 7 == 0 {
                screen.resize(2 + (state % 30) as usize, 1 + (state % 9) as usize);
            }
            let _ = screen.snapshot(None);
        }
    }

    #[test]
    fn buffers_mode_2026_frames_and_flushes_on_end_or_timeout() {
        let mut s = screen("old frame\x1b[?2026$p");
        assert_eq!(s.take_asks(), vec![Ask::Known("\x1b[?2026;2$y".into())]);

        // Half frame must not overwrite the visible screen yet.
        s.feed(b"\x1b[?2026h\x1b[H\x1b[2Jhalf");
        assert!(s.core.syncing);
        assert_eq!(s.read(10).0, "old frame");

        // Closing split escape commits the frame atomically.
        s.feed(b" frame\x1b[?20");
        assert!(s.core.syncing);
        assert_eq!(s.read(10).0, "old frame");
        s.feed(b"26l");
        assert!(!s.core.syncing);
        assert_eq!(s.read(10).0, "half frame");

        // Unclosed frame reports active state when queried inside, then flushes on timeout.
        s.feed(b"\x1b[?2026h\x1b[?2026$p\x1b[H\x1b[2Jstuck");
        assert!(s.core.syncing);
        assert_eq!(s.read(10).0, "half frame");
        s.sync_deadline = Some(Instant::now() - Duration::from_millis(1));
        s.flush_expired_sync();
        assert!(!s.core.syncing);
        assert_eq!(s.take_asks(), vec![Ask::Known("\x1b[?2026;1$y".into())]);
        assert_eq!(s.read(10).0, "stuck");

        s.feed(b"\x1b[?2026$p");
        assert_eq!(s.take_asks(), vec![Ask::Known("\x1b[?2026;2$y".into())]);
    }
}
