//! Draws what [`crate::markdown`] took apart. Each block is an element of its own, so that a list can
//! leave out those that are out of sight.

use std::rc::Rc;

use crate::code;
use crate::element::*;
use crate::markdown::{Bit, Block, Line};
use crate::menu;
use crate::theme::{Rgba, Theme};
use crate::thumb::Thumb;

/// How far one list is set in from another.
const STEP: f64 = 20.0;
/// Text that is selected in one go is not longer than about this many letters.
const PIECE: usize = 1600;
/// Longer code is cut short until the user wants to see all of it.
const MOST_LINES: usize = 40;
const FIRST_LINES: usize = 30;

/// Optional styling overrides for chat typography, word-level search highlights, and code wrapping.
#[derive(Clone, Debug, Default)]
pub struct ProseStyle {
    /// Multiplier for prose line height (0.0 uses the default 1.6).
    pub line_height: f64,
    /// Font size for code blocks (0.0 uses `size - 1.0`).
    pub code_size: f64,
    /// Maximum width for embedded diagrams and pictures (0.0 uses defaults).
    pub max_width: f64,
    /// Optional override for prose foreground color (e.g. contrast adjustment).
    pub foreground: Option<Rgba>,
    /// Case-insensitive search term to highlight inside spans.
    pub needle: Option<String>,
    /// Which occurrence inside this block is the active hit (if any).
    pub active_hit: Option<usize>,
}

/// Optional per-code-block line-wrap toggle shown beside the copy button.
pub struct WrapToggle<'a> {
    pub wrapped: bool,
    pub hint: &'a str,
    pub toggle: Handler<Click>,
}

/// Normalizes typographic quotes to straight ASCII quotes for chat search matching.
pub fn normalize_for_find(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '“' | '”' | '„' | '‟' => '"',
            '‘' | '’' | '‚' | '‛' => '\'',
            other => other,
        })
        .flat_map(char::to_lowercase)
        .collect()
}

/// Counts occurrences of `needle` inside `text` (case- and curly-quote-insensitive).
pub fn count_matches(text: &str, needle: &str) -> usize {
    let q = normalize_for_find(needle.trim());
    if q.is_empty() {
        return 0;
    }
    let hay = normalize_for_find(text);
    hay.match_indices(&q).count()
}

/// Splits `spans` at every match of `needle` (even across adjacent styled spans), tinting matches
/// with `other_bg` and the `active_hit`-th match (0-indexed from `*seen`) with `active_bg`.
pub fn highlight_spans(
    spans: Vec<Span>,
    needle: &str,
    active_hit: Option<usize>,
    seen: &mut usize,
    active_bg: Rgba,
    other_bg: Rgba,
) -> Vec<Span> {
    let q: Vec<char> = normalize_for_find(needle.trim()).chars().collect();
    if q.is_empty() || spans.is_empty() {
        return spans;
    }
    // Map each char of the joined text back to (span_idx, byte_start, byte_end) in that span.
    let mut flat_chars: Vec<char> = Vec::new();
    let mut flat_map: Vec<(usize, usize, usize)> = Vec::new();
    for (si, sp) in spans.iter().enumerate() {
        for (bi, ch) in sp.text.char_indices() {
            let norm = match ch {
                '“' | '”' | '„' | '‟' => '"',
                '‘' | '’' | '‚' | '‛' => '\'',
                other => other,
            };
            let end = bi + ch.len_utf8();
            for lc in norm.to_lowercase() {
                flat_chars.push(lc);
                flat_map.push((si, bi, end));
            }
        }
    }
    if flat_chars.len() < q.len() {
        return spans;
    }
    // Find non-overlapping matches in `flat_chars`.
    let mut per_span: Vec<Vec<(usize, usize, bool)>> = vec![Vec::new(); spans.len()];
    let mut i = 0;
    while i + q.len() <= flat_chars.len() {
        if flat_chars[i..i + q.len()] == q[..] {
            let is_active = active_hit == Some(*seen);
            *seen += 1;
            for &(si, bs, be) in &flat_map[i..i + q.len()] {
                if let Some(last) = per_span[si].last_mut() {
                    if last.1 == bs && last.2 == is_active {
                        last.1 = be;
                        continue;
                    }
                }
                per_span[si].push((bs, be, is_active));
            }
            i += q.len();
        } else {
            i += 1;
        }
    }
    if per_span.iter().all(Vec::is_empty) {
        return spans;
    }
    let mut out = Vec::with_capacity(spans.len() + 8);
    for (si, sp) in spans.into_iter().enumerate() {
        let marks = &per_span[si];
        if marks.is_empty() {
            out.push(sp);
            continue;
        }
        let mut cursor = 0;
        for &(ms, me, is_active) in marks {
            if ms > cursor {
                let mut part = sp.clone();
                part.text = sp.text[cursor..ms].to_owned();
                out.push(part);
            }
            if me > ms {
                let mut part = sp.clone();
                part.text = sp.text[ms..me].to_owned();
                part.background = Some(if is_active { active_bg } else { other_bg });
                out.push(part);
            }
            cursor = me;
        }
        if cursor < sp.text.len() {
            let mut part = sp.clone();
            part.text = sp.text[cursor..].to_owned();
            out.push(part);
        }
    }
    out
}

/// Optional diagram/math rendering result supplied by the host for Mermaid and KaTeX blocks.
pub enum DiagramState {
    Loading,
    Ready(Rc<Thumb>, Handler<Click>),
    Failed(String),
}

type MenuFn = Rc<dyn Fn(Pointed) -> Vec<menu::Item>>;
type DiagramFn<'a> = &'a dyn Fn(&str, &str) -> DiagramState;

pub struct Prose<'a> {
    pub theme: &'a Theme,
    pub size: f64,
    /// Goes where a link leads.
    pub follow: Handler<String>,
    /// Copies code.
    pub copy: Handler<String>,
    /// What the button for that says, and the one that shows all lines.
    pub copy_hint: &'a str,
    pub more: &'a dyn Fn(usize) -> String,
    /// Finds a picture by its address, if it can be shown.
    pub picture: &'a dyn Fn(&str) -> Option<Rc<Thumb>>,
    /// Renders `("mermaid" | "katex", source)` into an image when supported.
    pub diagram: Option<DiagramFn<'a>>,
    /// Called with 0-based task index when clicking a tasklist checkbox.
    pub toggle_task: Option<Rc<dyn Fn(usize)>>,
    /// What can be done with what is selected in it.
    pub offer: Option<Offer>,
    pub menu: Option<MenuFn>,
}

/// Breaks long text at the end of a paragraph.
pub fn pieces(blocks: Vec<Block>) -> Vec<Block> {
    let mut all = Vec::with_capacity(blocks.len());
    for block in blocks {
        let Block::Text(lines) = block else {
            all.push(block);
            continue;
        };
        let (mut piece, mut letters) = (Vec::new(), 0);
        for line in lines {
            let own: usize = line.bits.iter().map(|it| it.text.len()).sum();
            if letters > 0 && letters + own > PIECE {
                all.push(Block::Text(std::mem::take(&mut piece)));
                letters = 0;
            }
            letters += own;
            piece.push(line);
        }
        all.push(Block::Text(piece));
    }
    all
}

impl Prose<'_> {
    /// All of it in one element, for texts that are never long.
    pub fn column(&self, blocks: &[Block]) -> Element {
        let blocks = blocks.iter().enumerate();
        let blocks = blocks.map(|(at, it)| self.block(it, true, None).key(format!("block-{at}")));
        column(blocks).gap(10.0)
    }

    /// `whole` shows all lines of long code; without that, `expand` is what the button does.
    pub fn block(&self, block: &Block, whole: bool, expand: Option<Handler<Click>>) -> Element {
        self.block_with(block, whole, expand, &ProseStyle::default(), None)
    }

    pub fn block_with(
        &self,
        block: &Block,
        whole: bool,
        expand: Option<Handler<Click>>,
        style: &ProseStyle,
        wrap: Option<WrapToggle<'_>>,
    ) -> Element {
        let theme = self.theme;
        let fg = style.foreground.unwrap_or(theme.foreground);
        let mut seen = 0usize;
        match block {
            Block::Text(lines) => self.text_with(lines, fg, style, &mut seen),
            Block::Code { language, text } => {
                if language.eq_ignore_ascii_case("mermaid") {
                    if let Some(render) = self.diagram {
                        return self.diagram_card(
                            "mermaid",
                            "Mermaid",
                            text,
                            render("mermaid", text),
                            style.max_width,
                        );
                    }
                }
                self.code_with(language, text, whole, expand, style, wrap, &mut seen)
            }
            Block::Math(tex) => {
                if let Some(render) = self.diagram {
                    return self.diagram_card(
                        "math",
                        "Math",
                        tex,
                        render("katex", tex),
                        style.max_width,
                    );
                }
                self.code_with("latex", tex, whole, expand, style, wrap, &mut seen)
            }
            Block::Table { aligns, rows } => self.table(aligns, rows),
            Block::Quote(inner) => {
                let inner = inner.iter().enumerate().map(|(at, it)| {
                    let shown = match it {
                        Block::Text(lines) => {
                            self.text_with(lines, theme.muted_foreground, style, &mut seen)
                        }
                        other => self.block_with(other, true, None, style, None),
                    };
                    shown.key(format!("quoted-{at}"))
                });
                row([
                    row([]).width(3.0).radius(1.5).background(theme.border),
                    column(inner).gap(8.0).grow(),
                ])
                .stretch()
                .gap(11.0)
            }
            Block::Picture { address, about } => match (self.picture)(address) {
                Some(picture) => {
                    let (own, follow) = (address.clone(), Rc::clone(&self.follow));
                    let cap = if style.max_width > 0.0 {
                        style.max_width.min(640.0)
                    } else {
                        640.0
                    };
                    let shown = thumb(picture, cap, 420.0).radius(6.0).clip();
                    let shown = shown.name(format!("picture {about}"));
                    row([shown.on_click(Rc::new(move |_| follow(own.clone())))])
                }
                None => {
                    let name = address.rsplit('/').next().unwrap_or(address);
                    let text = if about.is_empty() { name } else { about };
                    let bit = Bit {
                        text: text.to_owned(),
                        link: Some(address.clone()),
                        ..Bit::default()
                    };
                    let line = Line {
                        bits: vec![bit],
                        ..Line::default()
                    };
                    self.text_with(&[line], fg, style, &mut seen)
                }
            },
            Block::Rule => column([line(theme.border)]).pad_y(6.0),
        }
    }

    fn spans(&self, bits: &[Bit]) -> Vec<Span> {
        let one = |bit: &Bit| {
            let mut span = span(&bit.text);
            span.thickness = bit.bold.then_some(Thickness::Semibold);
            span.italic = bit.italic;
            span.strike = bit.strike;
            span.link.clone_from(&bit.link);
            if bit.code {
                span.mono = true;
                span.background = Some(self.theme.muted);
            }
            span
        };
        bits.iter().map(one).collect()
    }

    fn text_with(
        &self,
        lines: &[Line],
        color: Rgba,
        style: &ProseStyle,
        seen: &mut usize,
    ) -> Element {
        let has_tasks = self.toggle_task.is_some() && lines.iter().any(|l| l.task.is_some());
        if has_tasks {
            let toggle = self.toggle_task.clone().unwrap();
            let mut rows = Vec::with_capacity(lines.len());
            for line in lines {
                if let Some(idx) = line.task {
                    let done = line.marker.as_deref() == Some("☑");
                    let indent = (line.depth.saturating_sub(1)) as f64 * STEP;
                    let cb = Rc::clone(&toggle);
                    let box_btn = row([icon(
                        if done {
                            "checkmark.square.fill"
                        } else {
                            "square"
                        },
                        14.0,
                        if done {
                            self.theme.info
                        } else {
                            self.theme.muted_foreground
                        },
                    )])
                    .name(format!("task-{idx}"))
                    .size(20.0, 20.0)
                    .radius(4.0)
                    .justify(Align::Center)
                    .hover(self.theme.accent)
                    .on_click(Rc::new(move |_| cb(idx)));
                    let mut single = line.clone();
                    single.marker = None;
                    single.task = None;
                    single.depth = 0;
                    rows.push(
                        row([
                            box_btn,
                            self.text_lines(&[single], color, style, seen).grow(),
                        ])
                        .gap(6.0)
                        .pad(2.0, 0.0, 2.0, indent)
                        .align(Align::Center),
                    );
                } else {
                    rows.push(self.text_lines(std::slice::from_ref(line), color, style, seen));
                }
            }
            return column(rows).gap(2.0);
        }
        self.text_lines(lines, color, style, seen)
    }

    fn text_lines(
        &self,
        lines: &[Line],
        color: Rgba,
        style: &ProseStyle,
        seen: &mut usize,
    ) -> Element {
        let mult = if style.line_height > 0.0 {
            style.line_height
        } else {
            1.6
        };
        let active_bg = self.theme.warning.alpha(0.55);
        let other_bg = self.theme.warning.alpha(0.24);
        let mut paragraphs = Vec::with_capacity(lines.len());
        for line in lines {
            let size = match line.heading {
                0 | 3.. => self.size,
                1 => self.size + 4.0,
                2 => self.size + 2.0,
            };
            let mut sp = self.spans(&line.bits);
            if let Some(needle) = style.needle.as_deref().filter(|s| !s.trim().is_empty()) {
                sp = highlight_spans(sp, needle, style.active_hit, seen, active_bg, other_bg);
            }
            let lh = (size * if line.heading > 0 { 1.4 } else { mult }).round();
            let mut paragraph = Paragraph::new(sp, size, lh);
            if line.heading > 0 {
                paragraph.thickness = Thickness::Semibold;
            }
            paragraph.above = match (line.heading, line.close) {
                (0, true) => 4.0,
                (0, false) => 10.0,
                _ => 16.0,
            };
            paragraph.marker.clone_from(&line.marker);
            paragraph.inset = match (line.depth, &line.marker) {
                (0, _) => 0.0,
                (depth, Some(_)) => (depth - 1) as f64 * STEP,
                // What goes on within a list stands below its words, not below its bullet.
                (depth, None) => depth as f64 * STEP,
            };
            paragraphs.push(paragraph);
        }
        self.rich(paragraphs, color, true)
    }

    fn rich(&self, paragraphs: Vec<Paragraph>, color: crate::theme::Rgba, wraps: bool) -> Element {
        rich(Rich {
            paragraphs: Rc::new(paragraphs),
            color,
            links: self.theme.info,
            wraps,
            follow: Some(Rc::clone(&self.follow)),
            picked: None,
            offer: self.offer.clone(),
            menu: self.menu.clone(),
        })
    }

    /// Code by itself, without a frame.
    pub fn lines(&self, text: &str, language: &str, size: f64) -> Element {
        self.lines_with(text, language, size, false, None, None, &mut 0)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn lines_with(
        &self,
        text: &str,
        language: &str,
        size: f64,
        wraps: bool,
        needle: Option<&str>,
        active_hit: Option<usize>,
        seen: &mut usize,
    ) -> Element {
        let mut spans = code::spans(text, language, &self.theme.ink);
        if let Some(needle) = needle.filter(|s| !s.trim().is_empty()) {
            spans = highlight_spans(
                spans,
                needle,
                active_hit,
                seen,
                self.theme.warning.alpha(0.55),
                self.theme.warning.alpha(0.24),
            );
        }
        let paragraph = Paragraph::new(spans, size, (size * 1.45).round());
        self.rich(vec![paragraph], self.theme.foreground, wraps)
    }

    fn diagram_card(
        &self,
        lang: &str,
        title: &str,
        source: &str,
        state: DiagramState,
        max_width: f64,
    ) -> Element {
        let theme = self.theme;
        let (copied, copy) = (
            source.trim_end_matches('\n').to_owned(),
            Rc::clone(&self.copy),
        );
        let head = row([
            words(title, 11.5, theme.muted_foreground).grow(),
            row([icon("doc.on.doc", 12.0, theme.muted_foreground)])
                .name(self.copy_hint)
                .hint(self.copy_hint)
                .justify(Align::Center)
                .size(22.0, 22.0)
                .radius(5.0)
                .hover(theme.accent)
                .on_click(Rc::new(move |_| copy(copied.clone()))),
        ])
        .height(28.0)
        .pad(2.0, 8.0, 0.0, 12.0);
        let cap = if max_width > 0.0 { max_width } else { 680.0 };
        let body = match state {
            DiagramState::Ready(pic, open) => row([thumb(pic, cap, 520.0)
                .name(format!("diagram {title}"))
                .on_click(open)])
            .justify(Align::Center)
            .pad(6.0, 12.0, 12.0, 12.0),
            DiagramState::Loading => row([
                spinner(12.0),
                words("渲染中…", 12.0, theme.muted_foreground),
            ])
            .gap(8.0)
            .justify(Align::Center)
            .height(48.0),
            DiagramState::Failed(err) => column([
                words(err, 11.5, theme.warning).lines(2),
                self.lines(source, lang, self.size - 1.0),
            ])
            .gap(6.0)
            .pad(4.0, 12.0, 12.0, 12.0),
        };
        column([head, body])
            .radius(10.0)
            .clip()
            .border(theme.border)
            .background(theme.muted.alpha(if theme.dark { 0.35 } else { 0.5 }))
    }

    #[allow(clippy::too_many_arguments)]
    fn code_with(
        &self,
        language: &str,
        text: &str,
        whole: bool,
        expand: Option<Handler<Click>>,
        style: &ProseStyle,
        wrap: Option<WrapToggle<'_>>,
        seen: &mut usize,
    ) -> Element {
        let theme = self.theme;
        let count = text.lines().count();
        let is_cut = !whole && count > MOST_LINES;
        let shown = if is_cut {
            let end = text.match_indices('\n').nth(FIRST_LINES - 1);
            &text[..end.map_or(text.len(), |it| it.0)]
        } else {
            text
        };
        let known = code::name(language);
        let title = if known.is_empty() { language } else { known };
        let (copied, copy) = (
            text.trim_end_matches('\n').to_owned(),
            Rc::clone(&self.copy),
        );
        let copy_btn = row([icon("doc.on.doc", 13.0, theme.muted_foreground)])
            .name(self.copy_hint)
            .hint(self.copy_hint)
            .justify(Align::Center)
            .size(24.0, 24.0)
            .radius(6.0)
            .hover(theme.accent)
            .on_click(Rc::new(move |_| copy(copied.clone())));
        let mut head = vec![words(title, 12.0, theme.muted_foreground).grow()];
        let wraps = wrap.as_ref().is_some_and(|w| w.wrapped);
        if let Some(w) = wrap {
            let sign = if w.wrapped {
                "arrow.turn.down.left"
            } else {
                "text.alignleft"
            };
            let color = if w.wrapped {
                theme.foreground
            } else {
                theme.muted_foreground
            };
            head.push(
                row([icon(sign, 12.0, color)])
                    .name(w.hint)
                    .hint(w.hint)
                    .justify(Align::Center)
                    .size(24.0, 24.0)
                    .radius(6.0)
                    .background_if(w.wrapped, theme.accent.alpha(0.5))
                    .hover(theme.accent)
                    .on_click(w.toggle),
            );
        }
        head.push(copy_btn);
        let code_size = if style.code_size > 0.0 {
            style.code_size
        } else {
            self.size - 1.0
        };
        let mut parts = vec![
            row(head).gap(4.0).height(32.0).pad(2.0, 8.0, 0.0, 14.0),
            column([self.lines_with(
                shown,
                language,
                code_size,
                wraps,
                style.needle.as_deref(),
                style.active_hit,
                seen,
            )])
            .pad(0.0, 14.0, 12.0, 14.0),
        ];
        if let Some(expand) = expand.filter(|_| is_cut) {
            let title = (self.more)(count);
            parts.push(line(theme.border));
            parts.push(
                row([words(&title, 12.0, theme.muted_foreground)])
                    .name(title)
                    .justify(Align::Center)
                    .height(30.0)
                    .hover(theme.accent.alpha(0.5))
                    .on_click(expand),
            );
        }
        column(parts)
            .radius(10.0)
            .clip()
            .border(theme.border)
            .background(theme.muted.alpha(if theme.dark { 0.45 } else { 0.6 }))
    }

    /// Columns share the room by what stands in them, but none gets lost.
    fn table(&self, aligns: &[Align], rows: &[Vec<Vec<Bit>>]) -> Element {
        let theme = self.theme;
        let count = rows.iter().map(Vec::len).max().unwrap_or(0);
        let long = |at: usize| {
            let cells = rows.iter().filter_map(|it| it.get(at));
            let letters = cells.map(|it| it.iter().map(|it| wide(&it.text)).sum::<usize>());
            letters.max().unwrap_or(0).clamp(6, 40) as f64
        };
        let shares: Vec<f64> = (0..count).map(long).collect();
        let last = rows.len().saturating_sub(1);
        let mut lines = Vec::new();
        for (number, cells) in rows.iter().enumerate() {
            let cell = |at: usize| {
                let bits = cells.get(at).map(Vec::as_slice).unwrap_or_default();
                let align = aligns.get(at).copied().unwrap_or_default();
                let thickness = if number == 0 {
                    Thickness::Semibold
                } else {
                    Thickness::Regular
                };
                // Avoid one NSTextView per table cell unless the cell actually has a link.
                let text = if bits.iter().any(|it| it.link.is_some()) {
                    let mut paragraph =
                        Paragraph::new(self.spans(bits), self.size, (self.size * 1.5).round());
                    paragraph.align = align;
                    paragraph.thickness = thickness;
                    self.rich(vec![paragraph], theme.foreground, true)
                } else {
                    spans(self.spans(bits), self.size, theme.foreground)
                        .thickness(thickness)
                        .lines(0)
                        .text_align(align)
                };
                column([text]).pad(7.0, 10.0, 7.0, 10.0).share(shares[at])
            };
            let mut parts = Vec::new();
            for at in 0..count {
                if at > 0 {
                    parts.push(upright_line(theme.border));
                }
                parts.push(cell(at));
            }
            let row = row(parts).stretch();
            lines.push(row.background_if(number == 0, theme.muted.alpha(0.5)));
            if number < last {
                lines.push(line(theme.border));
            }
        }
        column(lines).radius(8.0).clip().border(theme.border)
    }
}

/// Chinese letters take twice the room of others.
fn wide(text: &str) -> usize {
    text.chars()
        .map(|it| if it.is_ascii() { 1 } else { 2 })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::parse;

    #[test]
    fn breaks_long_text_between_paragraphs() {
        let paragraph = "字".repeat(300);
        let text = vec![paragraph; 5].join("\n\n") + "\n\n```\nx\n```\n\nend";
        let all = pieces(parse(&text));
        let lines = |it: &Block| match it {
            Block::Text(lines) => lines.len(),
            _ => 0,
        };
        assert_eq!(
            all.iter().map(lines).collect::<Vec<_>>(),
            [1, 1, 1, 1, 1, 0, 1]
        );
        assert_eq!(pieces(parse("a\n\nb")).len(), 1);
    }

    #[test]
    fn highlights_matches_across_spans_and_smart_quotes() {
        let a = Rgba::hex(0xffaa00);
        let b = Rgba::hex(0xffee88);
        let mut seen = 0;
        let out = highlight_spans(
            vec![span("Say “hel"), span("lo” world hello")],
            "\"hello\"",
            Some(0),
            &mut seen,
            a,
            b,
        );
        assert_eq!(seen, 1);
        assert!(out
            .iter()
            .any(|s| s.text == "“hel" && s.background == Some(a)));
        assert!(out
            .iter()
            .any(|s| s.text == "lo”" && s.background == Some(a)));
        assert_eq!(count_matches("Foo foo “foo”", "foo"), 3);
    }
}
