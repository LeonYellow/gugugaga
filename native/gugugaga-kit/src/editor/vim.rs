//! Pure-Rust Vim modal editing state machine. Works in UTF-16 units to match AppKit's text storage.

use std::ops::Range;

use super::scan;
use crate::lines::Lines;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Normal,
    Insert,
    Visual,
    VisualLine,
    /// `':'`, `'/'`, or `'?'`.
    Command(char),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub mode: Mode,
    pub keys: String,
    pub command: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Move(usize),
    Select(usize, usize),
    Edit {
        range: Range<usize>,
        text: String,
        caret: usize,
    },
    Indent {
        lines: Range<usize>,
        right: bool,
    },
    Undo,
    Redo,
    Save,
    Close,
    SaveAndClose,
    Search {
        query: String,
        backward: bool,
    },
    /// `true` = same direction as last search, `false` = reversed.
    SearchNext(bool),
    None,
}

#[derive(Default)]
pub struct Vim {
    mode: Mode,
    pending_count: Option<usize>,
    /// Pending operator/prefix: `d`, `c`, `y`, `>`, `<`, `g`, `f`, `F`, `t`, `T`, `r`.
    pending_op: Option<char>,
    /// Waiting for text object delimiter after `di`/`da`/`ci`/`ca`/`yi`/`ya`.
    pending_obj: Option<char>,
    keys: String,
    command: String,
    message: String,
    /// Last yanked/deleted text and whether it is linewise.
    register: (String, bool),
    /// `(char, forward, till)`.
    last_find: Option<(char, bool, bool)>,
    /// `(query, backward)`.
    last_search: Option<(String, bool)>,
    /// Sequence of `(key, ctrl)` for `.` repeat of the last Normal edit.
    last_edit: Vec<(String, bool)>,
    recording_edit: Option<Vec<(String, bool)>>,
    replaying: bool,
    visual_anchor: usize,
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn unit_slice(doc: &str, range: Range<usize>) -> String {
    let units: Vec<u16> = doc.encode_utf16().collect();
    let end = range.end.min(units.len());
    let start = range.start.min(end);
    String::from_utf16_lossy(&units[start..end])
}

fn line_text(doc: &str, lines: &Lines, line: usize) -> String {
    unit_slice(doc, lines.start(line)..lines.end(line))
}

fn char_len_at_prev(line: &str, col: usize) -> usize {
    let mut u = 0;
    let mut last = 0;
    for ch in line.chars() {
        let len = ch.len_utf16();
        if u + len > col {
            break;
        }
        last = len;
        u += len;
        if u == col {
            break;
        }
    }
    last
}

fn char_len_at(line: &str, col: usize) -> usize {
    let mut u = 0;
    for ch in line.chars() {
        let len = ch.len_utf16();
        if u == col {
            return len;
        }
        if u + len > col {
            return u + len - col;
        }
        u += len;
    }
    0
}

fn line_chars(line: &str) -> Vec<(usize, char)> {
    let mut u = 0;
    let mut out = Vec::new();
    for ch in line.chars() {
        out.push((u, ch));
        u += ch.len_utf16();
    }
    out
}

fn char_class(ch: char) -> u8 {
    if ch.is_whitespace() {
        0
    } else if scan::is_word(ch) {
        1
    } else {
        2
    }
}

fn next_word_start(doc: &str, lines: &Lines, caret: usize) -> usize {
    let units: Vec<u16> = doc.encode_utf16().collect();
    let chars: Vec<(usize, char)> = line_chars(&String::from_utf16_lossy(&units));
    let Some(mut idx) = chars.iter().position(|(u, _)| *u >= caret) else {
        return units.len();
    };
    let start_cls = char_class(chars[idx].1);
    while idx < chars.len() && char_class(chars[idx].1) == start_cls && start_cls != 0 {
        idx += 1;
    }
    while idx < chars.len() && char_class(chars[idx].1) == 0 {
        idx += 1;
    }
    chars
        .get(idx)
        .map_or(lines.end(lines.count().saturating_sub(1)), |(u, _)| *u)
}

fn prev_word_start(doc: &str, caret: usize) -> usize {
    let chars = line_chars(doc);
    let Some(mut idx) = chars.iter().rposition(|(u, _)| *u < caret) else {
        return 0;
    };
    while idx > 0 && char_class(chars[idx].1) == 0 {
        idx -= 1;
    }
    let cls = char_class(chars[idx].1);
    while idx > 0 && char_class(chars[idx - 1].1) == cls {
        idx -= 1;
    }
    chars[idx].0
}

fn word_end(doc: &str, caret: usize) -> usize {
    let chars = line_chars(doc);
    let Some(mut idx) = chars.iter().position(|(u, _)| *u >= caret) else {
        return utf16_len(doc);
    };
    if idx + 1 < chars.len() {
        idx += 1;
    }
    while idx + 1 < chars.len() && char_class(chars[idx].1) == 0 {
        idx += 1;
    }
    let cls = char_class(chars[idx].1);
    while idx + 1 < chars.len() && char_class(chars[idx + 1].1) == cls {
        idx += 1;
    }
    chars[idx].0
}

fn first_non_blank(doc: &str, lines: &Lines, line: usize) -> usize {
    let start = lines.start(line);
    let text = line_text(doc, lines, line);
    for (off, ch) in line_chars(&text) {
        if !ch.is_whitespace() {
            return start + off;
        }
    }
    start
}

fn paragraph_move(doc: &str, lines: &Lines, line: usize, forward: bool) -> usize {
    let count = lines.count();
    let is_blank = |l: usize| line_text(doc, lines, l).trim().is_empty();
    let mut l = line;
    if forward {
        while l + 1 < count && is_blank(l) {
            l += 1;
        }
        while l + 1 < count && !is_blank(l) {
            l += 1;
        }
        lines.start(l)
    } else {
        while l > 0 && is_blank(l) {
            l -= 1;
        }
        while l > 0 && !is_blank(l) {
            l -= 1;
        }
        lines.start(l)
    }
}

fn find_char_on_line(
    doc: &str,
    lines: &Lines,
    caret: usize,
    target: char,
    forward: bool,
    till: bool,
) -> Option<usize> {
    let line = lines.at(caret);
    let start = lines.start(line);
    let text = line_text(doc, lines, line);
    let chars = line_chars(&text);
    let col = caret.saturating_sub(start);
    if forward {
        let pos = chars.iter().position(|(u, ch)| *u > col && *ch == target)?;
        let at = if till && pos > 0 {
            chars[pos - 1].0
        } else {
            chars[pos].0
        };
        Some(start + at)
    } else {
        let pos = chars
            .iter()
            .rposition(|(u, ch)| *u < col && *ch == target)?;
        let at = if till && pos + 1 < chars.len() {
            chars[pos + 1].0
        } else {
            chars[pos].0
        };
        Some(start + at)
    }
}

fn toggle_case(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_lowercase() {
            out.extend(ch.to_uppercase());
        } else if ch.is_uppercase() {
            out.extend(ch.to_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

fn text_object_range(
    doc: &str,
    lines: &Lines,
    caret: usize,
    obj: char,
    around: bool,
) -> Option<Range<usize>> {
    let line = lines.at(caret);
    let start = lines.start(line);
    let text = line_text(doc, lines, line);
    let col = caret.saturating_sub(start);
    match obj {
        'w' | 'W' => {
            let word = scan::word_at(&text, col)?;
            if around {
                let chars = line_chars(&text);
                let mut end = word.end;
                let mut beg = word.start;
                if let Some(after) = chars
                    .iter()
                    .skip_while(|(u, _)| *u < word.end)
                    .take_while(|(_, c)| c.is_whitespace())
                    .last()
                {
                    end = after.0 + after.1.len_utf16();
                } else if let Some(before) = chars
                    .iter()
                    .rev()
                    .skip_while(|(u, _)| *u >= word.start)
                    .take_while(|(_, c)| c.is_whitespace())
                    .last()
                {
                    beg = before.0;
                }
                Some(start + beg..start + end)
            } else {
                Some(start + word.start..start + word.end)
            }
        }
        '"' | '\'' | '`' => {
            let chars = line_chars(&text);
            let positions: Vec<usize> = chars
                .iter()
                .filter(|(_, ch)| *ch == obj)
                .map(|(u, _)| *u)
                .collect();
            for pair in positions.as_chunks::<2>().0 {
                if pair[0] <= col && col <= pair[1] {
                    return if around {
                        Some(start + pair[0]..start + pair[1] + 1)
                    } else {
                        Some(start + pair[0] + 1..start + pair[1])
                    };
                }
            }
            None
        }
        '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' => {
            let (open, close) = match obj {
                '(' | ')' => ('(', ')'),
                '[' | ']' => ('[', ']'),
                '{' | '}' => ('{', '}'),
                _ => ('<', '>'),
            };
            let chars = line_chars(doc);
            let at = chars
                .iter()
                .position(|(u, _)| *u >= caret)
                .unwrap_or(chars.len().saturating_sub(1));
            // Search backward for matching open.
            let mut depth = 0i32;
            let mut open_pos = None;
            for i in (0..=at.min(chars.len().saturating_sub(1))).rev() {
                let ch = chars[i].1;
                if ch == close && i != at {
                    depth += 1;
                } else if ch == open {
                    if depth == 0 {
                        open_pos = Some(i);
                        break;
                    }
                    depth -= 1;
                }
            }
            let open_idx = open_pos?;
            let mut depth = 0i32;
            let mut close_idx = None;
            for (i, &(_, ch)) in chars.iter().enumerate().skip(open_idx + 1) {
                if ch == open {
                    depth += 1;
                } else if ch == close {
                    if depth == 0 {
                        close_idx = Some(i);
                        break;
                    }
                    depth -= 1;
                }
            }
            let close_idx = close_idx?;
            if around {
                Some(chars[open_idx].0..chars[close_idx].0 + chars[close_idx].1.len_utf16())
            } else {
                Some(chars[open_idx].0 + chars[open_idx].1.len_utf16()..chars[close_idx].0)
            }
        }
        _ => None,
    }
}

fn line_range_with_break(doc: &str, lines: &Lines, first: usize, last: usize) -> Range<usize> {
    let count = lines.count();
    let total = utf16_len(doc);
    let first = first.min(count.saturating_sub(1));
    let last = last.min(count.saturating_sub(1));
    let start = lines.start(first);
    if last + 1 < count {
        start..lines.start(last + 1)
    } else if first > 0 {
        lines.end(first - 1)..total
    } else {
        0..total
    }
}

impl Vim {
    #[cfg_attr(windows, allow(dead_code))]
    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn state(&self) -> State {
        State {
            mode: self.mode,
            keys: self.keys.clone(),
            command: self.command.clone(),
            message: self.message.clone(),
        }
    }

    #[cfg_attr(windows, allow(dead_code))]
    pub fn reset(&mut self) {
        self.mode = Mode::Normal;
        self.clear_pending();
        self.command.clear();
        self.message.clear();
    }

    fn clear_pending(&mut self) {
        self.pending_count = None;
        self.pending_op = None;
        self.pending_obj = None;
        self.keys.clear();
    }

    fn take_count(&mut self) -> usize {
        self.pending_count.take().unwrap_or(1).max(1)
    }

    fn record_step(&mut self, key: &str, ctrl: bool) {
        if let Some(buf) = &mut self.recording_edit {
            buf.push((key.to_owned(), ctrl));
        }
    }

    fn finish_edit(&mut self) {
        if let Some(buf) = self.recording_edit.take() {
            if !self.replaying && !buf.is_empty() {
                self.last_edit = buf;
            }
        }
    }

    /// Processes a single keypress. Returns empty when the key should fall through to `NSTextView`
    /// (normal typing in Insert mode).
    #[allow(clippy::too_many_arguments)]
    pub fn press(
        &mut self,
        text: &str,
        key: &str,
        ctrl: bool,
        doc: &str,
        lines: &Lines,
        caret: usize,
        partner: Option<usize>,
    ) -> Vec<Action> {
        let is_esc = key == "Escape" || (ctrl && key == "[");
        match self.mode {
            Mode::Insert => {
                if is_esc {
                    self.mode = Mode::Normal;
                    self.clear_pending();
                    let line = lines.at(caret);
                    let start = lines.start(line);
                    let lt = line_text(doc, lines, line);
                    let col = caret.saturating_sub(start);
                    let back = if col > 0 {
                        char_len_at_prev(&lt, col)
                    } else {
                        0
                    };
                    return vec![Action::Move(caret.saturating_sub(back))];
                }
                Vec::new()
            }
            Mode::Command(prefix) => self.press_command(prefix, text, key, ctrl, doc, lines),
            Mode::Visual | Mode::VisualLine => {
                self.press_visual(text, key, ctrl, doc, lines, caret, partner, is_esc)
            }
            Mode::Normal => self.press_normal(text, key, ctrl, doc, lines, caret, partner, is_esc),
        }
    }

    fn press_command(
        &mut self,
        prefix: char,
        text: &str,
        key: &str,
        ctrl: bool,
        doc: &str,
        lines: &Lines,
    ) -> Vec<Action> {
        if key == "Escape" || (ctrl && key == "[") {
            self.mode = Mode::Normal;
            self.command.clear();
            self.message.clear();
            return vec![Action::None];
        }
        if key == "Backspace" {
            if self.command.pop().is_none() {
                self.mode = Mode::Normal;
            }
            return vec![Action::None];
        }
        if key == "Enter" || key == "Return" {
            let cmd = std::mem::take(&mut self.command);
            self.mode = Mode::Normal;
            return self.exec_command(prefix, &cmd, doc, lines);
        }
        if !ctrl && !text.is_empty() && !text.chars().any(char::is_control) {
            self.command.push_str(text);
        }
        vec![Action::None]
    }

    fn exec_command(&mut self, prefix: char, cmd: &str, doc: &str, lines: &Lines) -> Vec<Action> {
        if prefix == '/' || prefix == '?' {
            let backward = prefix == '?';
            let query = if cmd.is_empty() {
                self.last_search
                    .as_ref()
                    .map(|it| it.0.clone())
                    .unwrap_or_default()
            } else {
                cmd.to_owned()
            };
            if query.is_empty() {
                return vec![Action::None];
            }
            self.last_search = Some((query.clone(), backward));
            return vec![Action::Search { query, backward }];
        }
        let trimmed = cmd.trim();
        match trimmed {
            "w" | "write" => {
                self.message = "Written".into();
                vec![Action::Save]
            }
            "q" | "quit" => vec![Action::Close],
            "wq" | "x" => vec![Action::SaveAndClose],
            "" => vec![Action::None],
            other => {
                if let Ok(line_num) = other.parse::<usize>() {
                    let target = line_num.clamp(1, lines.count()) - 1;
                    return vec![Action::Move(lines.start(target))];
                }
                if let Some(rest) = other.strip_prefix("%s/") {
                    let parts: Vec<&str> = rest.split('/').collect();
                    if parts.len() >= 2 && !parts[0].is_empty() {
                        let (old, new) = (parts[0], parts[1]);
                        let global = parts.get(2).is_some_and(|flags| flags.contains('g'));
                        let replaced = if global {
                            doc.replace(old, new)
                        } else {
                            doc.split('\n')
                                .map(|line| line.replacen(old, new, 1))
                                .collect::<Vec<_>>()
                                .join("\n")
                        };
                        if replaced != doc {
                            let count = if global {
                                doc.matches(old).count()
                            } else {
                                doc.split('\n').filter(|l| l.contains(old)).count()
                            };
                            self.message = format!("{count} substitution(s)");
                            return vec![Action::Edit {
                                range: 0..utf16_len(doc),
                                text: replaced,
                                caret: 0,
                            }];
                        }
                        self.message = format!("Pattern not found: {old}");
                        return vec![Action::None];
                    }
                }
                self.message = format!("Not supported: :{trimmed}");
                vec![Action::None]
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn press_visual(
        &mut self,
        text: &str,
        key: &str,
        ctrl: bool,
        doc: &str,
        lines: &Lines,
        caret: usize,
        partner: Option<usize>,
        is_esc: bool,
    ) -> Vec<Action> {
        let linewise = self.mode == Mode::VisualLine;
        if is_esc || (text == "v" && !linewise) || (text == "V" && linewise) {
            self.mode = Mode::Normal;
            self.clear_pending();
            return vec![Action::Move(caret)];
        }
        let sel_range = |anchor: usize, head: usize| {
            if linewise {
                let (l0, l1) = (lines.at(anchor), lines.at(head));
                line_range_with_break(doc, lines, l0.min(l1), l0.max(l1))
            } else {
                let (a, b) = (anchor.min(head), anchor.max(head));
                let l = lines.at(b);
                let lt = line_text(doc, lines, l);
                let extra = char_len_at(&lt, b.saturating_sub(lines.start(l)));
                a..(b + extra).min(utf16_len(doc))
            }
        };
        if text == "o" && !ctrl {
            let new_head = self.visual_anchor;
            self.visual_anchor = caret;
            return vec![Action::Select(self.visual_anchor, new_head)];
        }
        match text {
            "d" | "x" | "c" | "y" | "~" | ">" | "<" if !ctrl => {
                let r = sel_range(self.visual_anchor, caret);
                if text == ">" || text == "<" {
                    let l0 = lines.at(self.visual_anchor);
                    let l1 = lines.at(caret);
                    self.mode = Mode::Normal;
                    self.clear_pending();
                    return vec![Action::Indent {
                        lines: l0.min(l1)..l0.max(l1) + 1,
                        right: text == ">",
                    }];
                }
                let picked = unit_slice(doc, r.clone());
                if text == "~" {
                    self.mode = Mode::Normal;
                    self.clear_pending();
                    return vec![Action::Edit {
                        range: r.clone(),
                        text: toggle_case(&picked),
                        caret: r.start,
                    }];
                }
                self.register = (picked, linewise);
                self.mode = if text == "c" {
                    Mode::Insert
                } else {
                    Mode::Normal
                };
                self.clear_pending();
                if text == "y" {
                    self.message = "Yanked".into();
                    return vec![Action::Move(r.start)];
                }
                return vec![Action::Edit {
                    range: r.clone(),
                    text: String::new(),
                    caret: r.start,
                }];
            }
            _ => {}
        }
        if let Some(target) = self.take_motion(text, key, ctrl, doc, lines, caret, partner) {
            let (s, e) = if linewise {
                let (l0, l1) = (lines.at(self.visual_anchor), lines.at(target));
                if target >= self.visual_anchor {
                    (lines.start(l0), lines.end(l1))
                } else {
                    (lines.end(l0), lines.start(l1))
                }
            } else {
                (self.visual_anchor, target)
            };
            return vec![Action::Select(s, e)];
        }
        vec![Action::None]
    }

    #[allow(clippy::too_many_arguments)]
    fn press_normal(
        &mut self,
        text: &str,
        key: &str,
        ctrl: bool,
        doc: &str,
        lines: &Lines,
        caret: usize,
        partner: Option<usize>,
        is_esc: bool,
    ) -> Vec<Action> {
        if is_esc {
            self.clear_pending();
            self.message.clear();
            return vec![Action::None];
        }
        self.message.clear();

        // Pending single-char operators: `f`, `F`, `t`, `T`, `r`.
        if let Some(op) = self.pending_op {
            if matches!(op, 'f' | 'F' | 't' | 'T') {
                self.pending_op = None;
                self.keys.clear();
                let count = self.take_count();
                if let Some(ch) = text.chars().next() {
                    let forward = matches!(op, 'f' | 't');
                    let till = matches!(op, 't' | 'T');
                    self.last_find = Some((ch, forward, till));
                    let mut at = caret;
                    for _ in 0..count {
                        if let Some(next) = find_char_on_line(doc, lines, at, ch, forward, till) {
                            at = next;
                        } else {
                            break;
                        }
                    }
                    return vec![Action::Move(at)];
                }
                return vec![Action::None];
            }
            if op == 'r' {
                self.pending_op = None;
                let count = self.take_count();
                self.keys.clear();
                if let Some(ch) = text.chars().next() {
                    let line = lines.at(caret);
                    let end = lines.end(line);
                    let mut to = caret;
                    let lt = line_text(doc, lines, line);
                    let start = lines.start(line);
                    for _ in 0..count {
                        let step = char_len_at(&lt, to.saturating_sub(start));
                        if step == 0 || to + step > end {
                            break;
                        }
                        to += step;
                    }
                    if to > caret {
                        let rep: String = std::iter::repeat_n(ch, count).collect();
                        let len = utf16_len(&rep);
                        self.last_edit = vec![("r".into(), false), (text.to_owned(), false)];
                        return vec![Action::Edit {
                            range: caret..to,
                            text: rep,
                            caret: caret + len.saturating_sub(1),
                        }];
                    }
                }
                return vec![Action::None];
            }
        }

        // Pending text object after `di` / `da` / `ci` / `ca` / `yi` / `ya`.
        if let (Some(op), Some(mod_ch)) = (self.pending_op, self.pending_obj) {
            self.pending_op = None;
            self.pending_obj = None;
            self.take_count();
            self.keys.clear();
            let around = mod_ch == 'a';
            if let Some(ch) = text.chars().next() {
                if let Some(r) = text_object_range(doc, lines, caret, ch, around) {
                    return self.apply_op(op, r, false, doc);
                }
            }
            return vec![Action::None];
        }

        // Wait for text object target on `i` / `a` when operator is pending.
        if let Some(op) = self.pending_op {
            if matches!(op, 'd' | 'c' | 'y') && (text == "i" || text == "a") && !ctrl {
                self.pending_obj = text.chars().next();
                self.keys.push_str(text);
                self.record_step(text, false);
                return vec![Action::None];
            }
            // Doubled operator: dd, cc, yy, >>, <<, gg.
            if text.len() == 1 && text.starts_with(op) && !ctrl {
                self.pending_op = None;
                let count = self.take_count();
                self.keys.clear();
                if op == 'g' {
                    let target = (count.saturating_sub(1)).min(lines.count().saturating_sub(1));
                    return vec![Action::Move(lines.start(target))];
                }
                let line = lines.at(caret);
                let last = (line + count - 1).min(lines.count().saturating_sub(1));
                if op == '>' || op == '<' {
                    return vec![Action::Indent {
                        lines: line..last + 1,
                        right: op == '>',
                    }];
                }
                let r = line_range_with_break(doc, lines, line, last);
                if !self.replaying {
                    self.last_edit = vec![(op.to_string(), false), (op.to_string(), false)];
                }
                if op == 'c' {
                    let content = lines.start(line)..lines.end(last);
                    self.register = (unit_slice(doc, content.clone()), true);
                    self.mode = Mode::Insert;
                    return vec![Action::Edit {
                        range: content.clone(),
                        text: String::new(),
                        caret: content.start,
                    }];
                }
                return self.apply_op(op, r, true, doc);
            }
            // Operator + motion.
            if matches!(op, 'd' | 'c' | 'y' | '>' | '<') {
                if let Some(target) = self.take_motion(text, key, ctrl, doc, lines, caret, partner)
                {
                    self.pending_op = None;
                    self.keys.clear();
                    if op == '>' || op == '<' {
                        let (l0, l1) = (lines.at(caret), lines.at(target));
                        return vec![Action::Indent {
                            lines: l0.min(l1)..l0.max(l1) + 1,
                            right: op == '>',
                        }];
                    }
                    let (a, b) = (caret.min(target), caret.max(target));
                    let inclusive = matches!(text, "e" | "$" | "%");
                    let end = if inclusive {
                        let l = lines.at(b);
                        let lt = line_text(doc, lines, l);
                        (b + char_len_at(&lt, b.saturating_sub(lines.start(l)))).min(utf16_len(doc))
                    } else {
                        b
                    };
                    let linewise = matches!(text, "j" | "k" | "G" | "{" | "}");
                    let range = if linewise {
                        let (l0, l1) = (lines.at(caret), lines.at(target));
                        line_range_with_break(doc, lines, l0.min(l1), l0.max(l1))
                    } else {
                        a..end
                    };
                    return self.apply_op(op, range, linewise, doc);
                }
                self.clear_pending();
                return vec![Action::None];
            }
        }

        // Numeric count prefix.
        if !ctrl && text.len() == 1 {
            let ch = text.chars().next().unwrap_or('\0');
            if ch.is_ascii_digit() && (ch != '0' || self.pending_count.is_some()) {
                let d = (ch as u8 - b'0') as usize;
                let next = self.pending_count.unwrap_or(0).saturating_mul(10) + d;
                self.pending_count = Some(next.min(9999));
                self.keys.push(ch);
                return vec![Action::None];
            }
        }

        if ctrl {
            return match key {
                "r" | "R" => {
                    self.clear_pending();
                    vec![Action::Redo]
                }
                "d" | "D" | "u" | "U" => {
                    let count = self.take_count();
                    let line = lines.at(caret);
                    let step = 12 * count;
                    let target = if key.eq_ignore_ascii_case("d") {
                        (line + step).min(lines.count().saturating_sub(1))
                    } else {
                        line.saturating_sub(step)
                    };
                    self.keys.clear();
                    vec![Action::Move(lines.start(target))]
                }
                _ => Vec::new(),
            };
        }

        match text {
            "d" | "c" | "y" | ">" | "<" | "g" | "f" | "F" | "t" | "T" | "r" => {
                self.pending_op = text.chars().next();
                self.keys.push_str(text);
                if matches!(text, "d" | "c" | "y") {
                    self.recording_edit = Some(vec![(text.to_owned(), false)]);
                }
                return vec![Action::None];
            }
            "i" => {
                self.clear_pending();
                self.mode = Mode::Insert;
                return vec![Action::None];
            }
            "I" => {
                self.clear_pending();
                self.mode = Mode::Insert;
                return vec![Action::Move(first_non_blank(doc, lines, lines.at(caret)))];
            }
            "a" => {
                self.clear_pending();
                self.mode = Mode::Insert;
                let l = lines.at(caret);
                let lt = line_text(doc, lines, l);
                let end = lines.end(l);
                let next =
                    (caret + char_len_at(&lt, caret.saturating_sub(lines.start(l)))).min(end);
                return vec![Action::Move(next)];
            }
            "A" => {
                self.clear_pending();
                self.mode = Mode::Insert;
                return vec![Action::Move(lines.end(lines.at(caret)))];
            }
            "o" => {
                self.clear_pending();
                self.mode = Mode::Insert;
                let end = lines.end(lines.at(caret));
                return vec![Action::Edit {
                    range: end..end,
                    text: "\n".into(),
                    caret: end + 1,
                }];
            }
            "O" => {
                self.clear_pending();
                self.mode = Mode::Insert;
                let start = lines.start(lines.at(caret));
                return vec![Action::Edit {
                    range: start..start,
                    text: "\n".into(),
                    caret: start,
                }];
            }
            "v" => {
                self.clear_pending();
                self.mode = Mode::Visual;
                self.visual_anchor = caret;
                return vec![Action::Select(caret, caret)];
            }
            "V" => {
                self.clear_pending();
                self.mode = Mode::VisualLine;
                self.visual_anchor = caret;
                let l = lines.at(caret);
                return vec![Action::Select(lines.start(l), lines.end(l))];
            }
            ":" | "/" | "?" => {
                self.clear_pending();
                self.command.clear();
                self.mode = Mode::Command(text.chars().next().unwrap_or(':'));
                return vec![Action::None];
            }
            "x" => {
                let count = self.take_count();
                self.keys.clear();
                let l = lines.at(caret);
                let start = lines.start(l);
                let end = lines.end(l);
                let lt = line_text(doc, lines, l);
                let mut to = caret;
                for _ in 0..count {
                    let step = char_len_at(&lt, to.saturating_sub(start));
                    if step == 0 || to + step > end {
                        break;
                    }
                    to += step;
                }
                if to > caret {
                    let cut = unit_slice(doc, caret..to);
                    self.register = (cut, false);
                    if !self.replaying {
                        self.last_edit = vec![("x".into(), false)];
                    }
                    return vec![Action::Edit {
                        range: caret..to,
                        text: String::new(),
                        caret,
                    }];
                }
                return vec![Action::None];
            }
            "X" => {
                let count = self.take_count();
                self.keys.clear();
                let l = lines.at(caret);
                let start = lines.start(l);
                let lt = line_text(doc, lines, l);
                let mut from = caret;
                for _ in 0..count {
                    if from <= start {
                        break;
                    }
                    let step = char_len_at_prev(&lt, from - start);
                    from = from.saturating_sub(step.max(1));
                }
                if from < caret {
                    self.register = (unit_slice(doc, from..caret), false);
                    return vec![Action::Edit {
                        range: from..caret,
                        text: String::new(),
                        caret: from,
                    }];
                }
                return vec![Action::None];
            }
            "D" | "C" => {
                self.clear_pending();
                let end = lines.end(lines.at(caret));
                self.register = (unit_slice(doc, caret..end), false);
                if text == "C" {
                    self.mode = Mode::Insert;
                }
                return vec![Action::Edit {
                    range: caret..end,
                    text: String::new(),
                    caret,
                }];
            }
            "Y" => {
                self.clear_pending();
                let l = lines.at(caret);
                self.register = (
                    unit_slice(doc, line_range_with_break(doc, lines, l, l)),
                    true,
                );
                self.message = "Yanked line".into();
                return vec![Action::None];
            }
            "s" => {
                self.clear_pending();
                let l = lines.at(caret);
                let lt = line_text(doc, lines, l);
                let step = char_len_at(&lt, caret.saturating_sub(lines.start(l)));
                let to = (caret + step).min(lines.end(l));
                self.mode = Mode::Insert;
                return vec![Action::Edit {
                    range: caret..to,
                    text: String::new(),
                    caret,
                }];
            }
            "S" => {
                self.clear_pending();
                let l = lines.at(caret);
                let r = lines.start(l)..lines.end(l);
                self.mode = Mode::Insert;
                return vec![Action::Edit {
                    range: r.clone(),
                    text: String::new(),
                    caret: r.start,
                }];
            }
            "J" => {
                self.clear_pending();
                let l = lines.at(caret);
                if l + 1 < lines.count() {
                    let end = lines.end(l);
                    let next_start = lines.start(l + 1);
                    let next_nb = first_non_blank(doc, lines, l + 1);
                    return vec![Action::Edit {
                        range: end..next_nb.max(next_start),
                        text: " ".into(),
                        caret: end,
                    }];
                }
                return vec![Action::None];
            }
            "~" => {
                self.clear_pending();
                let l = lines.at(caret);
                let lt = line_text(doc, lines, l);
                let step = char_len_at(&lt, caret.saturating_sub(lines.start(l)));
                if step > 0 {
                    let ch = unit_slice(doc, caret..caret + step);
                    return vec![Action::Edit {
                        range: caret..caret + step,
                        text: toggle_case(&ch),
                        caret: (caret + step).min(lines.end(l)),
                    }];
                }
                return vec![Action::None];
            }
            "p" | "P" => {
                self.clear_pending();
                let (buf, linewise) = self.register.clone();
                if buf.is_empty() {
                    return vec![Action::None];
                }
                let l = lines.at(caret);
                if linewise {
                    let clean = buf.trim_end_matches('\n');
                    if text == "p" {
                        let end = lines.end(l);
                        let inserted = format!("\n{clean}");
                        return vec![Action::Edit {
                            range: end..end,
                            text: inserted,
                            caret: end + 1,
                        }];
                    }
                    let start = lines.start(l);
                    let inserted = format!("{clean}\n");
                    return vec![Action::Edit {
                        range: start..start,
                        text: inserted,
                        caret: start,
                    }];
                }
                let lt = line_text(doc, lines, l);
                let at = if text == "p" {
                    (caret + char_len_at(&lt, caret.saturating_sub(lines.start(l))))
                        .min(lines.end(l))
                } else {
                    caret
                };
                let len = utf16_len(&buf);
                return vec![Action::Edit {
                    range: at..at,
                    text: buf,
                    caret: at + len.saturating_sub(1),
                }];
            }
            "u" => {
                self.clear_pending();
                return vec![Action::Undo];
            }
            "." => {
                self.clear_pending();
                let saved = self.last_edit.clone();
                if saved.is_empty() || self.replaying {
                    return vec![Action::None];
                }
                self.replaying = true;
                let mut out = Vec::new();
                for (k, c) in saved {
                    out.extend(self.press(&k, &k, c, doc, lines, caret, partner));
                }
                self.replaying = false;
                return out;
            }
            "n" | "N" => {
                self.clear_pending();
                if self.last_search.is_some() {
                    return vec![Action::SearchNext(text == "n")];
                }
                return vec![Action::None];
            }
            "*" | "#" => {
                self.clear_pending();
                let l = lines.at(caret);
                let lt = line_text(doc, lines, l);
                let col = caret.saturating_sub(lines.start(l));
                if let Some(word) = scan::word_at(&lt, col) {
                    let query = unit_slice(&lt, word);
                    let backward = text == "#";
                    self.last_search = Some((query.clone(), backward));
                    return vec![Action::Search { query, backward }];
                }
                return vec![Action::None];
            }
            _ => {}
        }

        if let Some(target) = self.take_motion(text, key, ctrl, doc, lines, caret, partner) {
            self.keys.clear();
            return vec![Action::Move(target)];
        }
        self.clear_pending();
        vec![Action::None]
    }

    fn apply_op(
        &mut self,
        op: char,
        range: Range<usize>,
        linewise: bool,
        doc: &str,
    ) -> Vec<Action> {
        let picked = unit_slice(doc, range.clone());
        self.register = (picked, linewise);
        self.finish_edit();
        if op == 'y' {
            self.message = "Yanked".into();
            return vec![Action::Move(range.start)];
        }
        if op == 'c' {
            self.mode = Mode::Insert;
        }
        vec![Action::Edit {
            range: range.clone(),
            text: String::new(),
            caret: range.start,
        }]
    }

    #[allow(clippy::too_many_arguments)]
    fn take_motion(
        &mut self,
        text: &str,
        key: &str,
        ctrl: bool,
        doc: &str,
        lines: &Lines,
        caret: usize,
        partner: Option<usize>,
    ) -> Option<usize> {
        if ctrl {
            return None;
        }
        let count = self.pending_count.unwrap_or(1).max(1);
        let line = lines.at(caret);
        let start = lines.start(line);
        let end = lines.end(line);
        let lt = line_text(doc, lines, line);
        let col = caret.saturating_sub(start);
        let target = match (text, key) {
            ("h", _) | (_, "ArrowLeft") => {
                let mut at = caret;
                for _ in 0..count {
                    if at <= start {
                        break;
                    }
                    let step = char_len_at_prev(&lt, at - start);
                    at = at.saturating_sub(step.max(1));
                }
                at
            }
            ("l", _) | (_, "ArrowRight") => {
                let mut at = caret;
                for _ in 0..count {
                    let step = char_len_at(&lt, at.saturating_sub(start));
                    if at + step > end {
                        break;
                    }
                    at += step;
                }
                at
            }
            ("j", _) | (_, "ArrowDown") => {
                let next = (line + count).min(lines.count().saturating_sub(1));
                (lines.start(next) + col).min(lines.end(next))
            }
            ("k", _) | (_, "ArrowUp") => {
                let next = line.saturating_sub(count);
                (lines.start(next) + col).min(lines.end(next))
            }
            ("0", _) | (_, "Home") => start,
            ("^", _) => first_non_blank(doc, lines, line),
            ("$", _) | (_, "End") => end,
            ("G", _) => {
                let target = if self.pending_count.is_some() {
                    count.saturating_sub(1).min(lines.count().saturating_sub(1))
                } else {
                    lines.count().saturating_sub(1)
                };
                lines.start(target)
            }
            ("w", _) => {
                let mut at = caret;
                for _ in 0..count {
                    at = next_word_start(doc, lines, at);
                }
                at
            }
            ("b", _) => {
                let mut at = caret;
                for _ in 0..count {
                    at = prev_word_start(doc, at);
                }
                at
            }
            ("e", _) => {
                let mut at = caret;
                for _ in 0..count {
                    at = word_end(doc, at);
                }
                at
            }
            ("%", _) => partner?,
            ("{", _) => paragraph_move(doc, lines, line, false),
            ("}", _) => paragraph_move(doc, lines, line, true),
            (";", _) | (",", _) => {
                let (ch, forward, till) = self.last_find?;
                let dir = if text == ";" { forward } else { !forward };
                find_char_on_line(doc, lines, caret, ch, dir, till)?
            }
            _ => return None,
        };
        self.pending_count = None;
        Some(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(text: &str) -> (String, Lines) {
        let mut lines = Lines::default();
        lines.edit(0, 0, text);
        (text.to_owned(), lines)
    }

    fn send(vim: &mut Vim, text: &str, lines: &Lines, caret: usize, keys: &str) -> Vec<Action> {
        let mut out = Vec::new();
        for ch in keys.chars() {
            let s = ch.to_string();
            out.extend(
                vim.press(&s, &s, false, text, lines, caret, None)
                    .into_iter()
                    .filter(|it| *it != Action::None),
            );
        }
        out
    }

    #[test]
    fn normal_motions_and_counts() {
        let (text, lines) = doc("alpha\nbeta\ngamma\ndelta\n  end");
        let mut vim = Vim::default();
        assert_eq!(send(&mut vim, &text, &lines, 0, "3j"), [Action::Move(17)]);
        assert_eq!(send(&mut vim, &text, &lines, 17, "G"), [Action::Move(23)]);
        assert_eq!(send(&mut vim, &text, &lines, 17, "gg"), [Action::Move(0)]);
        assert_eq!(send(&mut vim, &text, &lines, 23, "^"), [Action::Move(25)]);
        assert_eq!(send(&mut vim, &text, &lines, 0, "$"), [Action::Move(5)]);
        assert_eq!(send(&mut vim, &text, &lines, 0, "w"), [Action::Move(6)]);
    }

    #[test]
    fn dd_yy_p_and_text_objects() {
        let (text, lines) = doc("one\ntwo\nthree");
        let mut vim = Vim::default();
        let act = send(&mut vim, &text, &lines, 4, "dd");
        assert_eq!(
            act,
            [Action::Edit {
                range: 4..8,
                text: String::new(),
                caret: 4,
            }]
        );
        let (after_dd, lines2) = doc("one\nthree");
        let pasted = send(&mut vim, &after_dd, &lines2, 4, "P");
        assert_eq!(
            pasted,
            [Action::Edit {
                range: 4..4,
                text: "two\n".into(),
                caret: 4,
            }]
        );
        let (code, cl) = doc("fn foo(bar_baz) {}");
        let mut vim2 = Vim::default();
        let ciw = send(&mut vim2, &code, &cl, 8, "ciw");
        assert_eq!(vim2.mode(), Mode::Insert);
        assert_eq!(
            ciw,
            [Action::Edit {
                range: 7..14,
                text: String::new(),
                caret: 7,
            }]
        );
        let mut vim3 = Vim::default();
        let di_paren = send(&mut vim3, &code, &cl, 8, "di(");
        assert_eq!(
            di_paren,
            [Action::Edit {
                range: 7..14,
                text: String::new(),
                caret: 7,
            }]
        );
    }

    #[test]
    fn visual_and_insert_escape() {
        let (text, lines) = doc("hello world");
        let mut vim = Vim::default();
        send(&mut vim, &text, &lines, 0, "v");
        assert_eq!(vim.mode(), Mode::Visual);
        let del = vim.press("d", "d", false, &text, &lines, 4, None);
        assert_eq!(
            del,
            [Action::Edit {
                range: 0..5,
                text: String::new(),
                caret: 0,
            }]
        );
        assert_eq!(vim.mode(), Mode::Normal);
        vim.press("i", "i", false, &text, &lines, 3, None);
        assert_eq!(vim.mode(), Mode::Insert);
        assert!(vim
            .press("a", "a", false, &text, &lines, 3, None)
            .is_empty());
        let esc = vim.press("", "Escape", false, &text, &lines, 3, None);
        assert_eq!(esc, [Action::Move(2)]);
        assert_eq!(vim.mode(), Mode::Normal);
    }

    #[test]
    fn commands_search_and_cjk() {
        let (text, lines) = doc("你好\nalpha foo\nbeta foo");
        let mut vim = Vim::default();
        send(&mut vim, &text, &lines, 0, ":w");
        assert_eq!(
            vim.press("", "Enter", false, &text, &lines, 0, None),
            [Action::Save]
        );
        send(&mut vim, &text, &lines, 0, ":2");
        assert_eq!(
            vim.press("", "Enter", false, &text, &lines, 0, None),
            [Action::Move(3)]
        );
        send(&mut vim, &text, &lines, 0, ":%s/foo/bar/g");
        let sub = vim.press("", "Enter", false, &text, &lines, 0, None);
        assert_eq!(
            sub,
            [Action::Edit {
                range: 0..utf16_len(&text),
                text: "你好\nalpha bar\nbeta bar".into(),
                caret: 0,
            }]
        );
        send(&mut vim, &text, &lines, 0, "/alpha");
        let srch = vim.press("", "Enter", false, &text, &lines, 0, None);
        assert_eq!(
            srch,
            [Action::Search {
                query: "alpha".into(),
                backward: false,
            }]
        );
        assert_eq!(
            send(&mut vim, &text, &lines, 0, "n"),
            [Action::SearchNext(true)]
        );
        assert_eq!(
            send(&mut vim, &text, &lines, 0, "N"),
            [Action::SearchNext(false)]
        );
        // CJK caret step stays inside line bounds.
        assert_eq!(send(&mut vim, &text, &lines, 1, "h"), [Action::Move(0)]);
        assert_eq!(send(&mut vim, &text, &lines, 0, "l"), [Action::Move(1)]);
    }
}
