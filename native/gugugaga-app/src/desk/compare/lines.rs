//! Finds the lines in which two texts differ, and the words in these. Lines that are the same are not
//! kept twice, and long runs of them are only shown when somebody wants to see them.

use gugugaga_kit::code::{Reader, Within};
use similar::{Algorithm, ChangeTag, DiffOp, TextDiff};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use crate::desk::editor::by_lines;

/// So many lines around a change are shown with it.
const AROUND: usize = 3;
/// Whoever wants to see more gets so many at once.
pub const MORE: usize = 20;
/// Text that can be selected in one go is not longer than this.
const PIECE: usize = 50;
/// Longer lines are not compared word by word.
const LONGEST: usize = 600;
/// Longer texts are not read with a grammar, which takes its time.
const MOST_LINES: usize = 20_000;
const PATIENCE: Duration = Duration::from_millis(900);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Same,
    Removed,
    Added,
}

/// A line that is there no more, or that is new.
#[derive(Clone, Debug, PartialEq)]
struct Line {
    text: Box<str>,
    within: Within,
    /// The parts that are not in the line it stands for, in bytes.
    words: Vec<Range<usize>>,
}

impl Line {
    fn shown(&self, kind: Kind, old: Option<usize>, new: Option<usize>) -> Shown<'_> {
        Shown {
            kind,
            old,
            new,
            text: &self.text,
            within: &self.within,
            words: &self.words,
        }
    }
}

/// Lines that belong together. Both count from zero.
#[derive(Clone, Debug, PartialEq)]
enum Part {
    Same {
        old: usize,
        new: usize,
        count: usize,
    },
    Changed {
        old: usize,
        new: usize,
        removed: Vec<Line>,
        added: Vec<Line>,
    },
}

/// One line as it is shown, with the numbers it has before and after, which count from one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shown<'a> {
    pub kind: Kind,
    pub old: Option<usize>,
    pub new: Option<usize>,
    pub text: &'a str,
    pub within: &'a Within,
    pub words: &'a [Range<usize>],
}

/// Some lines of one part.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Piece {
    Same { part: usize, lines: Range<usize> },
    Removed { part: usize, lines: Range<usize> },
    Added { part: usize, lines: Range<usize> },
}

impl Piece {
    pub fn count(&self) -> usize {
        self.place().1.len()
    }

    /// The part it is of, and which lines of that.
    fn place(&self) -> (usize, Range<usize>) {
        match self {
            Self::Same { part, lines }
            | Self::Removed { part, lines }
            | Self::Added { part, lines } => (*part, lines.clone()),
        }
    }
}

/// What is shown from top to bottom.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    /// Up to [`PIECE`] lines, which can be selected together.
    Lines(Vec<Piece>),
    /// The same number of lines on both sides, or what changed on each of them.
    Sides(Option<Piece>, Option<Piece>),
    /// So many lines that are left out.
    Gap { part: usize, lines: Range<usize> },
}

/// Puts pieces together to what can be selected in one go.
#[derive(Default)]
struct Rows {
    all: Vec<Block>,
    run: Vec<Piece>,
    long: usize,
}

impl Rows {
    fn add(&mut self, piece: Piece, stop: bool) {
        self.long += piece.place().1.len();
        self.run.push(piece);
        if stop || self.long >= PIECE {
            self.end();
        }
    }

    fn add_sides(&mut self, left: Option<Piece>, right: Option<Piece>) {
        self.all.push(Block::Sides(left, right));
    }

    fn end(&mut self) {
        self.long = 0;
        if !self.run.is_empty() {
            self.all.push(Block::Lines(std::mem::take(&mut self.run)));
        }
    }
}

/// How many lines of a gap the user wanted to see, at its beginning and at its end.
pub type Opened = HashMap<usize, (usize, usize)>;

/// The lines of one part, by where they are in each text, counted from zero.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stretch {
    pub part: usize,
    pub old: Range<usize>,
    pub new: Range<usize>,
    pub is_same: bool,
}

pub struct Difference {
    parts: Vec<Part>,
    pub before: Arc<str>,
    /// The text after the change, and where its lines begin.
    pub after: String,
    starts: Vec<usize>,
    states: Vec<Within>,
    /// The words that differ, in UTF-16 units of the text before and of the one after.
    pub words: (Places, Places),
    #[cfg_attr(not(test), allow(dead_code))]
    pub added: usize,
    #[cfg_attr(not(test), allow(dead_code))]
    pub removed: usize,
    /// The longest number a line has.
    pub lines: usize,
}

fn starts(text: &str) -> Vec<usize> {
    let ends = text.match_indices('\n').map(|(at, _)| at + 1);
    std::iter::once(0).chain(ends).collect()
}

fn line_of<'a>(text: &'a str, starts: &[usize], at: usize) -> &'a str {
    let from = starts.get(at).copied().unwrap_or(text.len());
    let to = starts.get(at + 1).copied().unwrap_or(text.len());
    text[from..to].trim_end_matches(['\n', '\r'])
}

/// What each line begins in the middle of.
fn states(text: &str, starts: &[usize], reader: &Reader) -> Vec<Within> {
    if reader.is_slow() && starts.len() > MOST_LINES {
        return vec![Within::Lost; starts.len()];
    }
    let mut within = Within::default();
    let mut all = Vec::with_capacity(starts.len());
    for at in 0..starts.len() {
        let next = reader.next(line_of(text, starts, at), &within);
        all.push(std::mem::replace(&mut within, next));
    }
    all
}

/// Names, numbers, gaps, and every other sign by itself.
fn words(line: &str) -> Vec<Range<usize>> {
    let sort = |it: char| match it {
        _ if it.is_alphanumeric() || it == '_' => 0,
        _ if it.is_whitespace() => 1,
        _ => 2,
    };
    let mut all: Vec<Range<usize>> = Vec::new();
    let mut last = None;
    for (at, letter) in line.char_indices() {
        let own = sort(letter);
        // Chinese has no gaps between its words.
        let goes_on = last == Some(own) && own < 2 && letter.is_ascii();
        match all.last_mut().filter(|_| goes_on) {
            Some(word) => word.end = at + letter.len_utf8(),
            None => all.push(at..at + letter.len_utf8()),
        }
        last = Some(own);
    }
    all
}

type Places = Vec<Range<usize>>;

/// The words in which two lines differ, unless they have little in common.
fn compare(old: &str, new: &str) -> (Places, Places) {
    if old.len() > LONGEST || new.len() > LONGEST {
        return Default::default();
    }
    let (ours, theirs) = (words(old), words(new));
    let left: Vec<&str> = ours.iter().map(|it| &old[it.clone()]).collect();
    let right: Vec<&str> = theirs.iter().map(|it| &new[it.clone()]).collect();
    let (mut gone, mut come, mut same) = (Vec::new(), Vec::new(), 0);
    let mark = |all: &mut Places, words: &[Range<usize>]| {
        let (Some(first), Some(last)) = (words.first(), words.last()) else {
            return;
        };
        match all.last_mut().filter(|it| it.end == first.start) {
            Some(before) => before.end = last.end,
            None => all.push(first.start..last.end),
        }
    };
    for op in similar::capture_diff_slices(Algorithm::Myers, &left, &right) {
        let (a, b) = (op.old_range(), op.new_range());
        if let DiffOp::Equal { .. } = op {
            let own = ours[a].iter().map(|it| old[it.clone()].trim().len());
            same += own.sum::<usize>();
        } else {
            mark(&mut gone, &ours[a]);
            mark(&mut come, &theirs[b]);
        }
    }
    let longest = old.trim().len().max(new.trim().len());
    if same * 3 < longest {
        return Default::default();
    }
    (gone, come)
}

/// Parts of lines as places in the whole text, in UTF-16 units. Both come in order.
fn in_units<'a>(
    text: &str,
    starts: &[usize],
    lines: impl Iterator<Item = (usize, &'a Line)>,
) -> Places {
    let (mut byte, mut unit) = (0, 0);
    let mut to = |at: usize| {
        unit += text[byte..at].encode_utf16().count();
        byte = at;
        unit
    };
    let mut all = Vec::new();
    for (at, line) in lines.filter(|it| !it.1.words.is_empty()) {
        let start = starts[at];
        for word in &line.words {
            all.push(to(start + word.start)..to(start + word.end));
        }
    }
    all
}

impl Difference {
    pub fn new(before: Arc<str>, after: String, language: &str) -> Self {
        Self::found(before, after, language, false)
    }

    /// `loose` takes lines for the same that only differ in the gaps at their ends.
    pub fn found(before: Arc<str>, after: String, language: &str, loose: bool) -> Self {
        let reader = Reader::of(language);
        let old_starts = starts(&before);
        let new_starts = starts(&after);
        let old_states = states(&before, &old_starts, &reader);
        let new_states = states(&after, &new_starts, &reader);
        let mut config = TextDiff::configure();
        let (old_lines, new_lines) = (by_lines(&before), by_lines(&after));
        let config = config.timeout(PATIENCE);
        let bare = |lines: &[&str]| -> Vec<String> {
            lines.iter().map(|it| it.trim().to_owned()).collect()
        };
        let (old_bare, new_bare) = if loose {
            (bare(&old_lines), bare(&new_lines))
        } else {
            Default::default()
        };
        let old_bare: Vec<&str> = old_bare.iter().map(String::as_str).collect();
        let new_bare: Vec<&str> = new_bare.iter().map(String::as_str).collect();
        let diff = if loose {
            config.diff_slices(&old_bare, &new_bare)
        } else {
            config.diff_slices(&old_lines, &new_lines)
        };
        let mut parts: Vec<Part> = Vec::new();
        let (mut added, mut removed) = (0, 0);
        for op in diff.ops() {
            if let DiffOp::Equal {
                old_index,
                new_index,
                len,
            } = *op
            {
                parts.push(Part::Same {
                    old: old_index,
                    new: new_index,
                    count: len,
                });
                continue;
            }
            let (mut gone, mut come) = (Vec::new(), Vec::new());
            for change in diff.iter_changes(op) {
                let (states, at, from, lines) = match change.tag() {
                    ChangeTag::Delete => (&old_states, change.old_index(), &old_lines, &mut gone),
                    _ => (&new_states, change.new_index(), &new_lines, &mut come),
                };
                let text = at.and_then(|it| from.get(it)).copied().unwrap_or_default();
                let text: Box<str> = text.trim_end_matches(['\n', '\r']).into();
                let within = at.and_then(|it| states.get(it)).cloned();
                lines.push(Line {
                    text,
                    within: within.unwrap_or_default(),
                    words: Vec::new(),
                });
            }
            for (old, new) in gone.iter_mut().zip(come.iter_mut()) {
                (old.words, new.words) = compare(&old.text, &new.text);
            }
            added += come.len();
            removed += gone.len();
            parts.push(Part::Changed {
                old: op.old_range().start,
                new: op.new_range().start,
                removed: gone,
                added: come,
            });
        }
        let lines = old_starts.len().max(new_starts.len());
        let changed = |is_new: bool| {
            let parts = parts.iter().filter_map(move |it| match it {
                Part::Changed {
                    new, added: lines, ..
                } if is_new => Some((*new, lines)),
                Part::Changed {
                    old,
                    removed: lines,
                    ..
                } => Some((*old, lines)),
                Part::Same { .. } => None,
            });
            parts.flat_map(|(from, lines)| (from..).zip(lines))
        };
        let words = (
            in_units(&before, &old_starts, changed(false)),
            in_units(&after, &new_starts, changed(true)),
        );
        Self {
            parts,
            before,
            words,
            after,
            starts: new_starts,
            states: new_states,
            added,
            removed,
            lines,
        }
    }

    /// The lines of a piece, one after the other.
    pub fn lines(&self, piece: &Piece) -> Vec<Shown<'_>> {
        let (part, range) = piece.place();
        match (&self.parts[part], piece) {
            (Part::Same { old, new, .. }, _) => range
                .map(|at| Shown {
                    kind: Kind::Same,
                    old: Some(old + at + 1),
                    new: Some(new + at + 1),
                    text: line_of(&self.after, &self.starts, new + at),
                    within: self.states.get(new + at).unwrap_or(&Within::Nothing),
                    words: &[],
                })
                .collect(),
            (Part::Changed { old, removed, .. }, Piece::Removed { .. }) => range
                .map(|at| removed[at].shown(Kind::Removed, Some(old + at + 1), None))
                .collect(),
            (Part::Changed { new, added, .. }, _) => range
                .map(|at| added[at].shown(Kind::Added, None, Some(new + at + 1)))
                .collect(),
        }
    }

    pub fn stretches(&self) -> impl Iterator<Item = Stretch> + '_ {
        let place = |(part, it): (usize, &Part)| match it {
            Part::Same { old, new, count } => Stretch {
                part,
                old: *old..old + count,
                new: *new..new + count,
                is_same: true,
            },
            Part::Changed {
                old,
                new,
                removed,
                added,
            } => Stretch {
                part,
                old: *old..old + removed.len(),
                new: *new..new + added.len(),
                is_same: false,
            },
        };
        self.parts.iter().enumerate().map(place)
    }

    pub fn is_different(&self) -> bool {
        self.parts
            .iter()
            .any(|it| matches!(it, Part::Changed { .. }))
    }

    /// The lines of a part that are left out between two changes, counted within it.
    pub fn gap(&self, part: usize, opened: &Opened) -> Range<usize> {
        let (top, bottom) = self.seen(part, opened);
        top.end..bottom.start
    }

    /// The lines that are gone from a part, not too many at once.
    pub fn gone(&self, part: usize) -> Vec<Piece> {
        let Part::Changed { removed, .. } = &self.parts[part] else {
            return Vec::new();
        };
        let all = cut(0..removed.len(), |_| false).into_iter();
        all.map(|lines| Piece::Removed { part, lines }).collect()
    }

    /// How many lines of a run of same ones are always seen at its beginning, and at its end. Nothing
    /// comes before the first part, and nothing after the last.
    fn around(&self, part: usize) -> (usize, usize) {
        let near = |is_there: bool| if is_there { AROUND } else { 0 };
        (near(part > 0), near(part + 1 < self.parts.len()))
    }

    /// The lines of a run of same ones that are to be seen: at its beginning, and at its end.
    fn seen(&self, part: usize, opened: &Opened) -> (Range<usize>, Range<usize>) {
        let Part::Same { count, .. } = self.parts[part] else {
            return (0..0, 0..0);
        };
        let (more, less) = opened.get(&part).copied().unwrap_or((0, 0));
        let (top, end) = self.around(part);
        let (top, end) = (top + more, end + less);
        // A gap of a line or two is no gap.
        if top + end + 2 >= count {
            (0..count, count..count)
        } else {
            (0..top, count - end..count)
        }
    }

    /// What has to be opened so that all lines stay in sight that were, after the text was changed.
    pub fn still_opened(&self, old: &Self, opened: &Opened) -> Opened {
        if self.before != old.before {
            return Opened::new();
        }
        // The lines of the text before, by which both know what is meant.
        let mut seen = vec![false; self.lines.max(old.lines) + 1];
        for stretch in old.stretches() {
            let gap = if stretch.is_same {
                old.gap(stretch.part, opened)
            } else {
                0..0
            };
            for (at, line) in stretch.old.enumerate() {
                seen[line] = !gap.contains(&at);
            }
        }
        let mut all = Opened::new();
        for stretch in self.stretches().filter(|it| it.is_same) {
            let lines = &seen[stretch.old.clone()];
            let (more, less) = self.around(stretch.part);
            let first = lines.iter().take_while(|it| **it).count();
            let last = lines.iter().rev().take_while(|it| **it).count();
            let own = (first.saturating_sub(more), last.saturating_sub(less));
            if own != (0, 0) {
                all.insert(stretch.part, own);
            }
        }
        all
    }

    /// A line of the new text that is left out, and what has to be opened from the nearer end of its gap
    /// for it to be seen.
    pub fn reaching(&self, line: usize, opened: &Opened) -> Option<(usize, (usize, usize))> {
        let mut same = self.stretches().filter(|it| it.is_same);
        let stretch = same.find(|it| it.new.contains(&line))?;
        let (gap, at) = (self.gap(stretch.part, opened), line - stretch.new.start);
        if !gap.contains(&at) {
            return None;
        }
        let (more, less) = opened.get(&stretch.part).copied().unwrap_or((0, 0));
        let (down, up) = (at + 1 + AROUND - gap.start, gap.end + AROUND - at);
        let way = if down <= up {
            (more + down, less)
        } else {
            (more, less + up)
        };
        Some((stretch.part, way))
    }

    /// What is shown. After each of these lines of the new text comes something else, such as a note,
    /// and the same of the old one.
    pub fn blocks(
        &self,
        opened: &Opened,
        sides: bool,
        (stops, old_stops): (&[usize], &[usize]),
    ) -> Vec<Block> {
        let stops = |line: usize| stops.contains(&line);
        let ends = |line: usize| old_stops.contains(&line);
        let mut rows = Rows::default();
        for (at, part) in self.parts.iter().enumerate() {
            match part {
                Part::Same { new, .. } => {
                    let (top, bottom) = self.seen(at, opened);
                    let gap = top.end..bottom.start;
                    for (range, is_top) in [(top, true), (bottom, false)] {
                        for lines in cut(range, |line| stops(new + line + 1)) {
                            let stop = stops(new + lines.end);
                            let piece = Piece::Same { part: at, lines };
                            if sides {
                                rows.add_sides(Some(piece.clone()), Some(piece));
                            } else {
                                rows.add(piece, stop);
                            }
                        }
                        if is_top && !gap.is_empty() {
                            rows.end();
                            rows.all.push(Block::Gap {
                                part: at,
                                lines: gap.clone(),
                            });
                        }
                    }
                }
                Part::Changed {
                    old,
                    new,
                    removed,
                    added,
                } => {
                    let gone = cut(0..removed.len(), |line| ends(old + line + 1)).into_iter();
                    let mut gone = gone.map(|lines| Piece::Removed { part: at, lines });
                    let come = cut(0..added.len(), |line| stops(new + line + 1)).into_iter();
                    let mut come = come.map(|lines| Piece::Added { part: at, lines });
                    if sides {
                        loop {
                            match (gone.next(), come.next()) {
                                (None, None) => break,
                                (left, right) => rows.add_sides(left, right),
                            }
                        }
                        continue;
                    }
                    for piece in gone {
                        let end = piece.place().1.end;
                        let is_last = end == removed.len();
                        rows.add(piece, ends(old + end) || (is_last && stops(*new)));
                    }
                    for piece in come {
                        let stop = stops(new + piece.place().1.end);
                        rows.add(piece, stop);
                    }
                }
            }
        }
        rows.end();
        rows.all
    }

    /// Whether changes are in the same places as in another one, however they read.
    pub fn is_like(&self, other: &Self) -> bool {
        let place = |it: &Part| match it {
            Part::Same { new, .. } => (true, *new),
            Part::Changed { new, .. } => (false, *new),
        };
        self.parts.len() == other.parts.len()
            && self
                .parts
                .iter()
                .map(place)
                .eq(other.parts.iter().map(place))
    }

    /// Whether something in a block is not as it was.
    pub fn is_change(block: &Block) -> bool {
        let is_same = |it: &Piece| matches!(it, Piece::Same { .. });
        match block {
            Block::Lines(pieces) => !pieces.iter().all(is_same),
            Block::Sides(left, right) => {
                let sides = [left, right];
                !sides.into_iter().flatten().all(is_same)
            }
            Block::Gap { .. } => false,
        }
    }

    /// The number a line of the old text has in the new one, when it is still there.
    pub fn still(&self, old: usize) -> Option<usize> {
        let mut same = self.stretches().filter(|it| it.is_same);
        let stretch = same.find(|it| it.old.contains(&(old.wrapping_sub(1))))?;
        Some(stretch.new.start + old - stretch.old.start)
    }

    /// The line of the new text that stands where this one stood, or right after it.
    pub fn beside(&self, old: usize) -> usize {
        for part in &self.parts {
            match part {
                Part::Same {
                    old: from,
                    new,
                    count,
                } if old <= from + count => {
                    return new + (old - 1).saturating_sub(*from) + 1;
                }
                Part::Changed {
                    old: from,
                    new,
                    removed,
                    ..
                } if old <= from + removed.len() => {
                    return new + 1;
                }
                _ => {}
            }
        }
        self.starts.len()
    }
}

/// Cuts a run into pieces that are not too long, and after each line where something else comes.
fn cut(range: Range<usize>, stops: impl Fn(usize) -> bool) -> Vec<Range<usize>> {
    let mut all = Vec::new();
    let mut from = range.start;
    for at in range.clone() {
        if stops(at) || at + 1 - from >= PIECE {
            all.push(from..at + 1);
            from = at + 1;
        }
    }
    if from < range.end {
        all.push(from..range.end);
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: Range<usize>) -> String {
        lines.map(|it| format!("line {it}\n")).collect()
    }

    /// Everything that is shown, a line each, and what is left out.
    fn told(difference: &Difference, opened: &Opened, stops: &[usize]) -> Vec<String> {
        let mut all = Vec::new();
        for block in difference.blocks(opened, false, (stops, &[])) {
            match block {
                Block::Lines(pieces) => {
                    for line in pieces.iter().flat_map(|it| difference.lines(it)) {
                        let sign = match line.kind {
                            Kind::Same => ' ',
                            Kind::Removed => '-',
                            Kind::Added => '+',
                        };
                        all.push(format!("{sign}{}", line.text));
                    }
                    all.push("|".into());
                }
                Block::Gap { lines, .. } => all.push(format!("…{}", lines.len())),
                Block::Sides(..) => {}
            }
        }
        all
    }

    #[test]
    fn leaves_out_what_is_the_same() {
        let before = text(1..31);
        let after = before.replace("line 15\n", "line 15!\nnew\n");
        let difference = Difference::new(before.as_str().into(), after, "");
        assert_eq!((difference.added, difference.removed), (2, 1));
        let around = [
            "…11",
            " line 12",
            " line 13",
            " line 14",
            "-line 15",
            "+line 15!",
            "+new",
            " line 16",
            " line 17",
            " line 18",
            "|",
            "…12",
        ];
        assert_eq!(told(&difference, &Opened::new(), &[]), around);
        // Somebody wants to see more above.
        let opened = Opened::from([(0, (0, 11))]);
        let more = told(&difference, &opened, &[]);
        assert_eq!((more[0].as_str(), more.len()), (" line 1", 22));
        // A note after a line ends what can be selected together.
        let noted = told(&difference, &Opened::new(), &[15]);
        assert_eq!(noted[5..9], ["+line 15!", "|", "+new", " line 16"]);
    }

    #[test]
    fn numbers_lines_on_both_sides() {
        let difference = Difference::new("a\nb\nc\n".into(), "a\nx\ny\nc\n".into(), "");
        let blocks = difference.blocks(&Opened::new(), true, (&[], &[]));
        let side = |piece: &Option<Piece>| {
            let lines = piece.iter().flat_map(|it| difference.lines(it));
            lines.map(|it| (it.old, it.new)).collect::<Vec<_>>()
        };
        let Block::Sides(left, right) = &blocks[1] else {
            panic!("{blocks:?}");
        };
        assert_eq!(side(left), [(Some(2), None)]);
        assert_eq!(side(right), [(None, Some(2)), (None, Some(3))]);
        assert_eq!(
            blocks.iter().filter(|it| Difference::is_change(it)).count(),
            1
        );
        assert_eq!(
            (
                difference.beside(1),
                difference.beside(2),
                difference.beside(3)
            ),
            (1, 2, 4)
        );
    }

    #[test]
    fn finds_words_that_differ() {
        let marked = |old: &str, new: &str| {
            let (gone, come) = compare(old, new);
            let part = |text: &str, all: Places| -> Vec<String> {
                all.into_iter().map(|it| text[it].to_owned()).collect()
            };
            (part(old, gone), part(new, come))
        };
        let (gone, come) = marked("let limit = 60 * 60;", "let limit = 3600;");
        assert_eq!(
            (gone.concat(), come.concat()),
            ("60 * 60".into(), "3600".into())
        );
        // Lines that have nothing in common differ as a whole.
        assert_eq!(marked("return a;", "let other = b(c);"), (vec![], vec![]));
        assert_eq!(marked("今天很冷", "今天很热").1, ["热"]);
    }

    #[test]
    fn says_where_things_are_in_both_texts() {
        let before = "同\nlet 数 = 1;\nx\n";
        let after = "同\nlet 数 = 20;\nx\ny\n";
        let difference = Difference::new(before.into(), after.into(), "");
        let all: Vec<_> = difference.stretches().collect();
        let places = |it: &Stretch| (it.old.clone(), it.new.clone(), it.is_same);
        assert_eq!(
            all.iter().map(places).collect::<Vec<_>>(),
            [
                (0..1, 0..1, true),
                (1..2, 1..2, false),
                (2..3, 2..3, true),
                (3..3, 3..4, false),
            ]
        );
        // A return by itself ends no line here.
        let odd = Difference::new("a\rb\nx = 1\n".into(), "a\rb\nx = 2\n".into(), "");
        let all: Vec<_> = odd.stretches().map(|it| (it.new, it.is_same)).collect();
        assert_eq!(all, [(0..1, true), (1..2, false)]);
        // `1` and `20` after `同⏎let 数 = `, in units and not in bytes.
        assert_eq!(
            difference.words,
            (
                std::iter::once(10..11).collect(),
                std::iter::once(10..12).collect()
            )
        );
        assert_eq!(difference.gone(1).len(), 1);
        assert!(difference.gone(3).is_empty() && difference.is_different());
        let long = Difference::new(text(1..40).into(), text(1..40) + "end\n", "");
        let opened = Opened::from([(0, (4, 0))]);
        assert_eq!(long.gap(0, &Opened::new()), 0..36);
        assert_eq!(long.gap(0, &opened), 4..36);
    }

    #[test]
    fn keeps_open_what_was() {
        let of = |changed: &[usize]| {
            let line = |it: usize| match changed.contains(&it) {
                true => format!("new {it}\n"),
                false => format!("line {it}\n"),
            };
            let after: String = (0..100).map(line).collect();
            Difference::new(text(0..100).into(), after, "")
        };
        let shown = |it: &Difference, opened: &Opened| {
            let gaps = it.stretches().filter(|it| it.is_same);
            let gap = |stretch: Stretch| {
                let gap = it.gap(stretch.part, opened);
                stretch.new.start + gap.start..stretch.new.start + gap.end
            };
            let gaps = gaps.map(gap).filter(|it| !it.is_empty());
            gaps.collect::<Vec<_>>()
        };
        let one = of(&[50]);
        assert_eq!(shown(&one, &Opened::new()), [0..47, 54..100]);
        // All above is open, and ten more lines below. Then something above is changed as well.
        let opened = Opened::from([(0, (usize::MAX / 4, 0)), (2, (10, 0))]);
        let two = of(&[20, 50]);
        assert_eq!(
            shown(&two, &two.still_opened(&one, &opened)),
            std::slice::from_ref(&(64..100))
        );
        // Somebody writes in line 20, which is as it was again. It stays in sight, with those around it.
        let back = one.still_opened(&two, &Opened::new());
        assert_eq!(shown(&one, &back), [0..47, 54..100]);
        let (part, way) = one.reaching(20, &back).unwrap();
        let back = Opened::from([(part, way)]);
        assert_eq!(shown(&one, &back), [24..47, 54..100]);
        assert_eq!(one.reaching(20, &back), None);
        assert_eq!(one.reaching(40, &Opened::new()), Some((0, (0, 10))));
        let other = Difference::new("a\n".into(), "b\n".into(), "");
        assert!(other.still_opened(&one, &opened).is_empty());
    }

    #[test]
    fn cuts_long_runs() {
        let difference = Difference::new("".into(), text(0..120), "");
        let blocks = difference.blocks(&Opened::new(), false, (&[], &[]));
        assert_eq!(blocks.len(), 3);
        let all: usize = told(&difference, &Opened::new(), &[]).len();
        assert_eq!(all, 123);
        assert!(
            Difference::new("a\n".into(), "a\n".into(), "")
                .blocks(&Opened::new(), false, (&[], &[]))
                .len()
                < 2
        );
    }
}
