//! Interactive CSV / TSV table viewer and editor with RFC 4180 round-trip fidelity.

use gugugaga_kit::element::*;
use gugugaga_kit::list::{List, RowHeight};
use std::cmp::Ordering;

use super::{Content, Document};
use crate::desk::parts::{button, hears, on, Kind as BtnKind};
use crate::desk::Desk;

const ROW_H: f64 = 28.0;
const GUTTER_W: f64 = 44.0;
const MIN_COL_W: f64 = 120.0;
const MAX_COL_W: f64 = 240.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CsvMode {
    #[default]
    Table,
    Source,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DelimChoice {
    #[default]
    Auto,
    Comma,
    Semicolon,
    Tab,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortDir {
    Asc,
    Desc,
}

#[derive(Clone, Debug)]
pub struct CsvState {
    pub mode: CsvMode,
    pub delimiter: DelimChoice,
    pub detected: char,
    pub filter: String,
    pub sort: Option<(usize, SortDir)>,
    pub headers: Vec<String>,
    /// Data rows (excluding header row when present).
    pub rows: Vec<Vec<String>>,
    pub col_count: usize,
    /// Selected cell as `(row_index_in_source_data, col_index)` or header `(usize::MAX, col)`.
    pub selected: Option<(usize, usize)>,
    pub cell_draft: String,
    pub editing: bool,
    pub focus_cell_input: bool,
    pub parsed_round: u64,
}

pub fn is_csv(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or_default().to_lowercase();
    matches!(ext.as_str(), "csv" | "tsv" | "tab")
}

/// Detects delimiter from file extension and sampling the first non-empty lines.
pub fn detect_delimiter(path: &str, text: &str) -> char {
    let ext = path.rsplit('.').next().unwrap_or_default().to_lowercase();
    if matches!(ext.as_str(), "tsv" | "tab") {
        return '\t';
    }
    let clean = text.strip_prefix('\u{feff}').unwrap_or(text);
    let sample: Vec<&str> = clean
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(10)
        .collect();
    if sample.is_empty() {
        return ',';
    }
    let candidates = [',', ';', '\t'];
    let mut best = (',', 0i64);
    for delim in candidates {
        let counts: Vec<usize> = sample
            .iter()
            .map(|line| count_unquoted(line, delim))
            .collect();
        let total: usize = counts.iter().sum();
        if total == 0 {
            continue;
        }
        let consistent = counts.iter().filter(|&&c| c == counts[0] && c > 0).count();
        let score = (consistent as i64) * 100 + total as i64;
        if score > best.1 {
            best = (delim, score);
        }
    }
    best.0
}

fn count_unquoted(line: &str, delim: char) -> usize {
    let mut in_quotes = false;
    let mut count = 0usize;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '"' {
            if in_quotes && chars.peek() == Some(&'"') {
                let _ = chars.next();
            } else {
                in_quotes = !in_quotes;
            }
        } else if !in_quotes && ch == delim {
            count += 1;
        }
    }
    count
}

/// Parses RFC 4180 CSV/TSV text (handling BOM, CRLF, quoted fields, escaped `""`, and embedded newlines).
pub fn parse_csv(text: &str, delim: char) -> Vec<Vec<String>> {
    let input = text.strip_prefix('\u{feff}').unwrap_or(text);
    if input.is_empty() {
        return Vec::new();
    }
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut had_content = false;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    let _ = chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
            continue;
        }
        match ch {
            '"' if field.is_empty() => {
                in_quotes = true;
                had_content = true;
            }
            c if c == delim => {
                row.push(std::mem::take(&mut field));
                had_content = true;
            }
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    let _ = chars.next();
                }
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
                had_content = false;
            }
            '\n' => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
                had_content = false;
            }
            other => {
                field.push(other);
                had_content = true;
            }
        }
    }
    if had_content || !row.is_empty() || !field.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

fn escape_field(value: &str, delim: char) -> String {
    let needs_quote = value.contains(delim)
        || value.contains('"')
        || value.contains('\n')
        || value.contains('\r');
    if !needs_quote {
        return value.to_owned();
    }
    format!("\"{}\"", value.replace('"', "\"\""))
}

/// Serializes header + rows into RFC 4180 text.
pub fn serialize_csv(headers: &[String], rows: &[Vec<String>], delim: char, crlf: bool) -> String {
    let sep = delim.to_string();
    let eol = if crlf { "\r\n" } else { "\n" };
    let mut lines = Vec::with_capacity(rows.len() + 1);
    if !headers.is_empty() {
        lines.push(
            headers
                .iter()
                .map(|c| escape_field(c, delim))
                .collect::<Vec<_>>()
                .join(&sep),
        );
    }
    for row in rows {
        lines.push(
            row.iter()
                .map(|c| escape_field(c, delim))
                .collect::<Vec<_>>()
                .join(&sep),
        );
    }
    if lines.is_empty() {
        String::new()
    } else {
        let mut out = lines.join(eol);
        out.push_str(eol);
        out
    }
}

impl CsvState {
    pub fn from_text(path: &str, text: &str, delimiter: DelimChoice, round: u64) -> Self {
        let detected = detect_delimiter(path, text);
        let active = active_delim(delimiter, detected);
        let mut all = parse_csv(text, active);
        let col_count = all.iter().map(Vec::len).max().unwrap_or(0);
        for r in &mut all {
            r.resize(col_count, String::new());
        }
        let (headers, rows) = if all.is_empty() {
            (Vec::new(), Vec::new())
        } else {
            let head = all.remove(0);
            (head, all)
        };
        Self {
            mode: CsvMode::Table,
            delimiter,
            detected,
            filter: String::new(),
            sort: None,
            headers,
            rows,
            col_count,
            selected: None,
            cell_draft: String::new(),
            editing: false,
            focus_cell_input: false,
            parsed_round: round,
        }
    }

    pub fn active_delimiter(&self) -> char {
        active_delim(self.delimiter, self.detected)
    }

    pub fn visible_indices(&self) -> Vec<usize> {
        let q = self.filter.trim().to_lowercase();
        let mut idx: Vec<usize> = (0..self.rows.len())
            .filter(|&i| {
                q.is_empty()
                    || self.rows[i]
                        .iter()
                        .any(|cell| cell.to_lowercase().contains(&q))
            })
            .collect();
        if let Some((col, dir)) = self.sort {
            idx.sort_by(|&a, &b| {
                let va = self.rows[a].get(col).map_or("", String::as_str);
                let vb = self.rows[b].get(col).map_or("", String::as_str);
                let ord = match (va.trim().parse::<f64>(), vb.trim().parse::<f64>()) {
                    (Ok(na), Ok(nb)) => na.partial_cmp(&nb).unwrap_or(Ordering::Equal),
                    _ => va.to_lowercase().cmp(&vb.to_lowercase()),
                };
                if dir == SortDir::Desc {
                    ord.reverse()
                } else {
                    ord
                }
            });
        }
        idx
    }

    fn cell_value(&self, row: usize, col: usize) -> &str {
        if row == usize::MAX {
            self.headers.get(col).map_or("", String::as_str)
        } else {
            self.rows
                .get(row)
                .and_then(|r| r.get(col))
                .map_or("", String::as_str)
        }
    }

    fn set_cell(&mut self, row: usize, col: usize, value: String) {
        if row == usize::MAX {
            if let Some(slot) = self.headers.get_mut(col) {
                *slot = value;
            }
        } else if let Some(slot) = self.rows.get_mut(row).and_then(|r| r.get_mut(col)) {
            *slot = value;
        }
    }
}

fn active_delim(choice: DelimChoice, detected: char) -> char {
    match choice {
        DelimChoice::Auto => detected,
        DelimChoice::Comma => ',',
        DelimChoice::Semicolon => ';',
        DelimChoice::Tab => '\t',
    }
}

fn delim_label(choice: DelimChoice, detected: char, chinese: bool) -> String {
    let name = |d: char| match d {
        ',' => {
            if chinese {
                "逗号 (,)"
            } else {
                "Comma (,)"
            }
        }
        ';' => {
            if chinese {
                "分号 (;)"
            } else {
                "Semicolon (;)"
            }
        }
        '\t' => {
            if chinese {
                "制表符 (Tab)"
            } else {
                "Tab (\\t)"
            }
        }
        _ => ",",
    };
    match choice {
        DelimChoice::Auto => {
            if chinese {
                format!("自动: {}", name(detected))
            } else {
                format!("Auto: {}", name(detected))
            }
        }
        DelimChoice::Comma => name(',').into(),
        DelimChoice::Semicolon => name(';').into(),
        DelimChoice::Tab => name('\t').into(),
    }
}

impl Desk {
    pub(super) fn ensure_csv_state(&mut self, path: &str) {
        let Some(doc) = self.document(path) else {
            return;
        };
        if !is_csv(&doc.path) || !doc.is_text() {
            return;
        }
        let round = doc.round;
        let already = doc.csv.as_ref().is_some_and(|c| c.parsed_round == round);
        if already {
            return;
        }
        let prev_mode = doc.csv.as_ref().map_or(CsvMode::Table, |c| c.mode);
        let prev_delim = doc.csv.as_ref().map_or(DelimChoice::Auto, |c| c.delimiter);
        let Some(text) = doc.text() else { return };
        let mut state = CsvState::from_text(path, &text, prev_delim, round);
        state.mode = prev_mode;
        if let Some(doc) = self.document_mut(path) {
            doc.csv = Some(state);
        }
    }

    fn sync_csv_to_document(&mut self, path: &str) {
        let Some((text, delim_crlf)) = self.document(path).and_then(|d| {
            let csv = d.csv.as_ref()?;
            let crlf = d.windows_lines == Some(true);
            Some((
                serialize_csv(&csv.headers, &csv.rows, csv.active_delimiter(), crlf),
                crlf,
            ))
        }) else {
            return;
        };
        let plain = if delim_crlf {
            text.replace("\r\n", "\n")
        } else {
            text
        };
        if let Some(doc) = self.document_mut(path) {
            match &doc.content {
                Content::Editor(editor) => editor.renew(&plain),
                Content::Text(_) => doc.content = Content::Text(plain.clone()),
                _ => return,
            }
            doc.round += 1;
            doc.unsaved = crate::backend::signature(&plain) != doc.clean;
            if let Some(csv) = doc.csv.as_mut() {
                csv.parsed_round = doc.round;
            }
        }
    }

    pub(in crate::desk) fn set_csv_mode(&mut self, path: &str, mode: CsvMode) {
        if mode == CsvMode::Table {
            self.ensure_csv_state(path);
        }
        if let Some(doc) = self.document_mut(path) {
            if let Some(csv) = doc.csv.as_mut() {
                csv.mode = mode;
            }
            doc.reads = mode == CsvMode::Table;
        }
        if mode == CsvMode::Source {
            self.ready(path);
        }
        self.want_keys();
    }

    pub(in crate::desk) fn set_csv_delimiter(&mut self, path: &str, choice: DelimChoice) {
        let Some(text) = self.document(path).and_then(Document::text) else {
            return;
        };
        if let Some(doc) = self.document_mut(path) {
            let prev_mode = doc.csv.as_ref().map_or(CsvMode::Table, |c| c.mode);
            let mut state = CsvState::from_text(path, &text, choice, doc.round);
            state.mode = prev_mode;
            doc.csv = Some(state);
        }
    }

    pub(in crate::desk) fn set_csv_filter(&mut self, path: &str, query: String) {
        if let Some(csv) = self.document_mut(path).and_then(|d| d.csv.as_mut()) {
            csv.filter = query;
        }
    }

    pub(in crate::desk) fn toggle_csv_sort(&mut self, path: &str, col: usize) {
        if let Some(csv) = self.document_mut(path).and_then(|d| d.csv.as_mut()) {
            csv.sort = match csv.sort {
                Some((c, SortDir::Asc)) if c == col => Some((col, SortDir::Desc)),
                Some((c, SortDir::Desc)) if c == col => None,
                _ => Some((col, SortDir::Asc)),
            };
        }
    }

    pub(in crate::desk) fn clear_csv_sort(&mut self, path: &str) {
        if let Some(csv) = self.document_mut(path).and_then(|d| d.csv.as_mut()) {
            csv.sort = None;
        }
    }

    pub(in crate::desk) fn select_csv_cell(
        &mut self,
        path: &str,
        row: usize,
        col: usize,
        edit: bool,
    ) {
        if let Some(csv) = self.document_mut(path).and_then(|d| d.csv.as_mut()) {
            csv.selected = Some((row, col));
            csv.cell_draft = csv.cell_value(row, col).to_owned();
            csv.editing = edit;
            csv.focus_cell_input = edit;
        }
    }

    pub(in crate::desk) fn set_csv_draft(&mut self, path: &str, value: String) {
        if let Some(csv) = self.document_mut(path).and_then(|d| d.csv.as_mut()) {
            csv.cell_draft = value;
            csv.focus_cell_input = false;
        }
    }

    pub(in crate::desk) fn commit_csv_cell(&mut self, path: &str) {
        let changed = self
            .document_mut(path)
            .and_then(|d| d.csv.as_mut())
            .is_some_and(|csv| {
                let Some((r, c)) = csv.selected else {
                    return false;
                };
                let next = csv.cell_draft.clone();
                if csv.cell_value(r, c) != next {
                    csv.set_cell(r, c, next);
                    csv.editing = false;
                    csv.focus_cell_input = false;
                    true
                } else {
                    csv.editing = false;
                    csv.focus_cell_input = false;
                    false
                }
            });
        if changed {
            self.sync_csv_to_document(path);
        }
    }

    pub(in crate::desk) fn add_csv_row(&mut self, path: &str) {
        if let Some(csv) = self.document_mut(path).and_then(|d| d.csv.as_mut()) {
            let cols = csv.col_count.max(1);
            if csv.headers.is_empty() {
                csv.headers = (0..cols).map(|i| format!("Column {}", i + 1)).collect();
            }
            csv.col_count = cols;
            csv.rows.push(vec![String::new(); cols]);
            let r = csv.rows.len() - 1;
            csv.selected = Some((r, 0));
            csv.cell_draft.clear();
            csv.editing = true;
            csv.focus_cell_input = true;
        }
        self.sync_csv_to_document(path);
    }

    pub(in crate::desk) fn add_csv_column(&mut self, path: &str) {
        if let Some(csv) = self.document_mut(path).and_then(|d| d.csv.as_mut()) {
            let idx = csv.col_count + 1;
            csv.headers.push(format!("Column {idx}"));
            csv.col_count = csv.headers.len();
            for row in &mut csv.rows {
                row.push(String::new());
            }
        }
        self.sync_csv_to_document(path);
    }

    pub(in crate::desk) fn delete_csv_row(&mut self, path: &str) {
        let removed = self
            .document_mut(path)
            .and_then(|d| d.csv.as_mut())
            .is_some_and(|csv| {
                let Some((r, _)) = csv.selected else {
                    return false;
                };
                if r == usize::MAX || r >= csv.rows.len() {
                    return false;
                }
                csv.rows.remove(r);
                csv.selected = None;
                csv.cell_draft.clear();
                csv.editing = false;
                true
            });
        if removed {
            self.sync_csv_to_document(path);
        }
    }

    pub(in crate::desk) fn delete_csv_column(&mut self, path: &str) {
        let removed = self
            .document_mut(path)
            .and_then(|d| d.csv.as_mut())
            .is_some_and(|csv| {
                let Some((_, c)) = csv.selected else {
                    return false;
                };
                if csv.col_count <= 1 || c >= csv.col_count {
                    return false;
                }
                if c < csv.headers.len() {
                    csv.headers.remove(c);
                }
                for row in &mut csv.rows {
                    if c < row.len() {
                        row.remove(c);
                    }
                }
                csv.col_count = csv.headers.len();
                csv.selected = None;
                csv.cell_draft.clear();
                csv.sort = None;
                true
            });
        if removed {
            self.sync_csv_to_document(path);
        }
    }

    pub(super) fn csv_view(&self, doc: &Document, across: f64) -> Element {
        let Some(csv) = doc.csv.as_ref() else {
            return space();
        };
        let theme = &self.theme;
        let path = doc.path.clone();
        let visible = csv.visible_indices();
        let col_count = csv.col_count;
        let col_w = if col_count > 0 {
            ((across - GUTTER_W - 16.0) / col_count as f64).clamp(MIN_COL_W, MAX_COL_W)
        } else {
            MIN_COL_W
        };

        // Toolbar
        let p_filter = path.clone();
        let filter_box = row([
            icon("magnifyingglass", 12.0, theme.muted_foreground),
            field(gugugaga_kit::element::Field {
                value: csv.filter.clone(),
                placeholder: self.say("筛选行…", "Filter rows…").into(),
                size: 12.0,
                mono: false,
                color: theme.foreground,
                soft: theme.muted_foreground,
                secret: false,
                enabled: true,
                multiline: false,
                spellcheck: false,
                focused: false,
                changed: Some(hears(move |desk: &mut Self, next: String| {
                    desk.set_csv_filter(&p_filter, next);
                })),
                key: None,
                pasted: None,
                blurred: None,
                edited: None,
                caret: None,
                chosen: None,
                enter_mode: None,
            })
            .name("csv-filter"),
        ])
        .gap(6.0)
        .height(24.0)
        .width(200.0)
        .pad_x(8.0)
        .radius(6.0)
        .border(theme.border)
        .background(theme.card);

        let mut toolbar_parts = vec![filter_box];
        if let Some((sc, dir)) = csv.sort {
            let col_name = csv.headers.get(sc).map_or("?", String::as_str);
            let arrow = if dir == SortDir::Asc { "↑" } else { "↓" };
            let p_clear = path.clone();
            toolbar_parts.push(
                button(
                    theme,
                    &format!("{col_name} {arrow} ×"),
                    BtnKind::Secondary,
                    on(move |desk: &mut Self| desk.clear_csv_sort(&p_clear)),
                )
                .height(24.0),
            );
        }
        toolbar_parts.push(space());
        let p_add_r = path.clone();
        let p_add_c = path.clone();
        let p_del_r = path.clone();
        let p_del_c = path.clone();
        toolbar_parts.push(
            button(
                theme,
                self.say("+ 行", "+ Row"),
                BtnKind::Secondary,
                on(move |desk: &mut Self| desk.add_csv_row(&p_add_r)),
            )
            .height(24.0),
        );
        toolbar_parts.push(
            button(
                theme,
                self.say("+ 列", "+ Col"),
                BtnKind::Secondary,
                on(move |desk: &mut Self| desk.add_csv_column(&p_add_c)),
            )
            .height(24.0),
        );
        if csv.selected.is_some_and(|(r, _)| r != usize::MAX) {
            toolbar_parts.push(
                button(
                    theme,
                    self.say("删除行", "Del Row"),
                    BtnKind::Secondary,
                    on(move |desk: &mut Self| desk.delete_csv_row(&p_del_r)),
                )
                .height(24.0),
            );
        }
        if csv.selected.is_some() && csv.col_count > 1 {
            toolbar_parts.push(
                button(
                    theme,
                    self.say("删除列", "Del Col"),
                    BtnKind::Secondary,
                    on(move |desk: &mut Self| desk.delete_csv_column(&p_del_c)),
                )
                .height(24.0),
            );
        }
        let toolbar = row(toolbar_parts)
            .name("csv-toolbar")
            .gap(6.0)
            .height(36.0)
            .pad_x(10.0)
            .background(theme.sidebar);

        let mut parts = vec![toolbar, line(theme.border)];

        // Inline cell editor bar when a cell is selected
        if let Some((sr, sc)) = csv.selected {
            let loc = if sr == usize::MAX {
                format!("H:{}", sc + 1)
            } else {
                format!("R{}:C{}", sr + 1, sc + 1)
            };
            let p_draft = path.clone();
            let p_commit = path.clone();
            let p_commit_btn = path.clone();
            let mut input = gugugaga_kit::element::Field {
                value: csv.cell_draft.clone(),
                placeholder: self.say("单元格内容…", "Cell value…").into(),
                size: 12.0,
                mono: true,
                color: theme.foreground,
                soft: theme.muted_foreground,
                secret: false,
                enabled: true,
                multiline: false,
                spellcheck: false,
                focused: csv.focus_cell_input,
                changed: Some(crate::desk::parts::hears(
                    move |desk: &mut Self, v: String| {
                        desk.set_csv_draft(&p_draft, v);
                    },
                )),
                key: Some(std::rc::Rc::new(move |k| {
                    if matches!(k, Key::Enter { .. }) {
                        let p = p_commit.clone();
                        crate::desk::enter(move |desk| desk.commit_csv_cell(&p));
                        return true;
                    }
                    false
                })),
                pasted: None,
                blurred: None,
                edited: None,
                caret: None,
                chosen: None,
                enter_mode: None,
            };
            if csv.focus_cell_input {
                let end = input.value.encode_utf16().count();
                input.chosen = Some(end..end);
            }
            parts.push(
                row([
                    words(loc, 11.5, theme.info).mono().medium().width(64.0),
                    field(input).name("csv-cell-input").grow(),
                    button(
                        theme,
                        self.say("应用", "Apply"),
                        BtnKind::Primary,
                        on(move |desk: &mut Self| desk.commit_csv_cell(&p_commit_btn)),
                    )
                    .height(22.0),
                ])
                .gap(8.0)
                .height(32.0)
                .pad_x(10.0)
                .background(theme.card),
            );
            parts.push(line(theme.border));
        }

        // Grid header + virtualized rows
        if col_count == 0 {
            parts.push(
                column([words(
                    self.say("空文件", "Empty file"),
                    13.0,
                    theme.muted_foreground,
                )])
                .align(Align::Center)
                .justify(Align::Center)
                .grow(),
            );
        } else {
            let mut head_cells = vec![row([words("#", 11.0, theme.muted_foreground)])
                .width(GUTTER_W)
                .height(ROW_H)
                .justify(Align::Center)
                .background(theme.sidebar)];
            for ci in 0..col_count {
                let title = csv.headers.get(ci).map_or("", String::as_str);
                let mark = match csv.sort {
                    Some((sc, SortDir::Asc)) if sc == ci => " ↑",
                    Some((sc, SortDir::Desc)) if sc == ci => " ↓",
                    _ => "",
                };
                let p_sort = path.clone();
                let is_sel = csv.selected == Some((usize::MAX, ci));
                head_cells.push(upright_line(theme.border));
                head_cells.push(
                    row([words(format!("{title}{mark}"), 12.0, theme.foreground)
                        .medium()
                        .shrink()])
                    .name(format!("csv-col-{ci}"))
                    .width(col_w)
                    .height(ROW_H)
                    .pad_x(8.0)
                    .background(if is_sel {
                        theme.info.alpha(0.18)
                    } else {
                        theme.muted.alpha(0.55)
                    })
                    .hover(theme.accent)
                    .on_click(crate::desk::parts::hears(
                        move |desk: &mut Self, click: Click| {
                            if click.count > 1 {
                                desk.select_csv_cell(&p_sort, usize::MAX, ci, true);
                            } else {
                                desk.toggle_csv_sort(&p_sort, ci);
                            }
                        },
                    )),
                );
            }
            let total_w = GUTTER_W + col_count as f64 * (col_w + 1.0);
            let header = row(head_cells).width(total_w).height(ROW_H);

            let theme_c = theme.clone();
            let rows_rc = std::rc::Rc::new(csv.rows.clone());
            let visible_rc = std::rc::Rc::new(visible.clone());
            let selected = csv.selected;
            let p_rows = path.clone();
            let count = visible.len();

            let body = list(List::new(
                count,
                RowHeight::Exactly(ROW_H),
                |at| format!("csv-r-{at}"),
                move |at| {
                    let Some(&src_row) = visible_rc.get(at) else {
                        return space();
                    };
                    let Some(cells) = rows_rc.get(src_row) else {
                        return space();
                    };
                    let zebra = at % 2 == 1;
                    let mut row_parts = vec![row([words(
                        format!("{}", src_row + 1),
                        11.0,
                        theme_c.muted_foreground,
                    )
                    .mono()])
                    .width(GUTTER_W)
                    .height(ROW_H)
                    .justify(Align::Center)
                    .background(theme_c.sidebar.alpha(0.7))];
                    for ci in 0..col_count {
                        let val = cells.get(ci).map_or("", String::as_str);
                        let is_sel = selected == Some((src_row, ci));
                        let is_link = val.starts_with("http://") || val.starts_with("https://");
                        let p_cell = p_rows.clone();
                        let mut cell_inner = vec![words(
                            val,
                            12.0,
                            if is_link {
                                theme_c.info
                            } else {
                                theme_c.foreground
                            },
                        )
                        .shrink()
                        .grow()];
                        if is_link {
                            let url = val.to_owned();
                            cell_inner.push(
                                row([icon("arrow.up.right", 10.0, theme_c.info)])
                                    .size(16.0, 16.0)
                                    .justify(Align::Center)
                                    .radius(3.0)
                                    .hover(theme_c.accent)
                                    .on_click(on(move |desk: &mut Self| desk.open_url(&url))),
                            );
                        }
                        row_parts.push(upright_line(theme_c.border.alpha(0.6)));
                        row_parts.push(
                            row(cell_inner)
                                .name(format!("csv-cell-{src_row}-{ci}"))
                                .gap(4.0)
                                .width(col_w)
                                .height(ROW_H)
                                .pad_x(8.0)
                                .background(if is_sel {
                                    theme_c.info.alpha(0.2)
                                } else if zebra {
                                    theme_c.muted.alpha(0.18)
                                } else {
                                    theme_c.editor
                                })
                                .hover(theme_c.accent.alpha(0.45))
                                .on_click(crate::desk::parts::hears(
                                    move |desk: &mut Self, click: Click| {
                                        desk.select_csv_cell(&p_cell, src_row, ci, click.count > 1);
                                    },
                                )),
                        );
                    }
                    column([
                        row(row_parts).height(ROW_H - 1.0),
                        line(theme_c.border.alpha(0.4)),
                    ])
                    .width(total_w)
                    .height(ROW_H)
                },
            ))
            .name("csv-grid")
            .grow();

            let grid = column([header, line(theme.border), body]).width(total_w.max(across));
            parts.push(sideways([grid]).grow());
        }

        // Footer
        let p_delim = path.clone();
        let delim_items = [
            (DelimChoice::Auto, self.say("自动检测", "Auto-detect")),
            (DelimChoice::Comma, self.say("逗号 (,)", "Comma (,)")),
            (
                DelimChoice::Semicolon,
                self.say("分号 (;)", "Semicolon (;)"),
            ),
            (DelimChoice::Tab, self.say("制表符 (Tab)", "Tab (\\t)")),
        ];
        let active_choice = csv.delimiter;
        let delim_btn = row([
            words(
                delim_label(csv.delimiter, csv.detected, self.chinese),
                11.5,
                theme.muted_foreground,
            ),
            icon("chevron.down", 9.0, theme.muted_foreground),
        ])
        .name("csv-delimiter")
        .gap(4.0)
        .height(20.0)
        .pad_x(6.0)
        .radius(4.0)
        .hover(theme.accent)
        .opens(crate::desk::parts::menu(move |_| {
            delim_items
                .iter()
                .map(|&(choice, label)| {
                    let p = p_delim.clone();
                    crate::desk::parts::item(label, move |desk: &mut Self| {
                        desk.set_csv_delimiter(&p, choice);
                    })
                    .checked(active_choice == choice)
                    .into()
                })
                .collect()
        }));
        let footer_text = if self.chinese {
            format!(
                "{} / {} 行 · {} 列",
                visible.len(),
                csv.rows.len(),
                csv.col_count
            )
        } else {
            format!(
                "{} / {} rows · {} cols",
                visible.len(),
                csv.rows.len(),
                csv.col_count
            )
        };
        parts.push(line(theme.border));
        parts.push(
            row([words(footer_text, 11.5, theme.muted_foreground), delim_btn])
                .name("csv-footer")
                .gap(14.0)
                .height(26.0)
                .pad_x(12.0)
                .background(theme.sidebar),
        );

        column(parts).background(theme.editor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rfc4180_and_round_trips() {
        let raw = "\u{feff}name,note,score\r\n\"Alice\",\"hi, \"\"world\"\"\nline2\",10\r\nBob,ok,2.5\r\n";
        assert_eq!(detect_delimiter("/a/data.csv", raw), ',');
        assert_eq!(detect_delimiter("/a/data.tsv", "a\tb\n1\t2\n"), '\t');
        let rows = parse_csv(raw, ',');
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0], vec!["name", "note", "score"]);
        assert_eq!(rows[1], vec!["Alice", "hi, \"world\"\nline2", "10"]);
        let out = serialize_csv(&rows[0], &rows[1..], ',', false);
        assert_eq!(parse_csv(&out, ','), rows);
    }

    #[test]
    fn filters_and_sorts_numerically() {
        let state = CsvState::from_text(
            "/a/x.csv",
            "name,val\nb,10\na,2\nc,30\n",
            DelimChoice::Auto,
            1,
        );
        assert_eq!(state.visible_indices(), vec![0, 1, 2]);
        let mut s = state;
        s.sort = Some((1, SortDir::Asc));
        assert_eq!(s.visible_indices(), vec![1, 0, 2]);
        s.filter = "c".into();
        assert_eq!(s.visible_indices(), vec![2]);
    }
}
