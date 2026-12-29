//! What all parts of an editor share: the text, its lines, and how they look.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{define_class, msg_send, AnyThread, DefinedClass};
use objc2_app_kit::*;
use objc2_foundation::*;
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::ptr::NonNull;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use super::between::{Between, Moves, Room};
use super::carets::Carets;
use super::folds::Folds;
use super::scan;
use super::vim::Vim;
use super::{Listener, Look, Mark, Problem};
use crate::code::{Kind, Reader};
use crate::ink::Shade;
use crate::lines::Lines;

/// Wide and high enough for any text.
pub const ENDLESS: f64 = 1e7;
/// Nobody waits longer than this for colours. What is missing comes a moment later.
const PATIENCE: Duration = Duration::from_millis(7);
/// Of longer texts nobody finds out what belongs together, and where a word stands again.
pub const LONG: usize = 2 << 20;

pub type Attributes = NSDictionary<NSAttributedStringKey, AnyObject>;
pub type CachedLine = (usize, Vec<(Kind, Range<usize>)>);

/// What all parts of an editor share.
pub struct Core {
    pub storage: Retained<NSTextStorage>,
    pub layout: Retained<Layout>,
    pub container: Retained<NSTextContainer>,
    pub undo: Retained<NSUndoManager>,
    pub lines: RefCell<Lines>,
    pub reader: RefCell<Reader>,
    /// Up to this line the text has to be read before there are colours again.
    pub late: Cell<Option<usize>>,
    pub look: RefCell<Look>,
    pub colors: RefCell<Vec<(Shade, Retained<Attributes>)>>,
    /// The line that was read last, as drawing asks for one part of it after the other.
    pub read: RefCell<CachedLine>,
    /// How high a line is, and where in it letters stand.
    pub line: Cell<(f64, f64)>,
    pub found: RefCell<Vec<Range<usize>>>,
    pub here: Cell<Option<usize>>,
    pub marks: RefCell<Vec<(usize, Mark)>>,
    pub listener: RefCell<Listener>,
    pub step: RefCell<String>,
    /// The caret's line, to draw anew when it changes.
    pub caret: Cell<usize>,
    /// What belongs to lines without being in them, and the room it takes.
    pub between: RefCell<Between>,
    pub room: RefCell<Room>,
    /// Changes that what stands between the lines has not followed yet.
    pub moves: RefCell<Vec<Moves>>,
    /// Lines can be picked by their numbers.
    pub picks: Cell<bool>,
    /// The text is changed by a program right now, and not by the user.
    pub quiet: Cell<bool>,
    /// The caret goes along the line right now, and not up or down.
    pub sideways: Cell<bool>,
    pub folds: RefCell<Folds>,
    /// The lines that belong together, until the text changes.
    pub(super) regions: RefCell<Option<Rc<Vec<Range<usize>>>>>,
    /// All carets, when there are more than one.
    pub carets: RefCell<Carets>,
    /// Anchor `(line, utf16_col)` while column-dragging (`⇧⌥+Drag`).
    pub col_drag: Cell<Option<(usize, usize)>>,
    /// Brackets and quotes that were only put in because somebody typed the one before them.
    pub closers: RefCell<Vec<usize>>,
    /// Where the word of the caret stands again, and the brackets it is at.
    pub same: RefCell<Vec<Range<usize>>>,
    pub pair: Cell<Option<(usize, usize)>>,
    /// What is wrong with the text.
    pub problems: RefCell<Vec<Problem>>,
    /// Said beside the line of the caret, and which line that was.
    pub aside: RefCell<Option<(usize, String)>>,
    /// The word a click would lead away from.
    pub link: RefCell<Option<Range<usize>>>,
    /// Modal Vim state machine.
    pub vim: RefCell<Vim>,
    /// Pending hover state for symbol preview timer.
    pub hover_unit: Cell<Option<(usize, f64, f64)>>,
    pub hover_armed: Cell<bool>,
}

/// The brackets of a line that are code: where each is, which of the three pairs it belongs to, and
/// whether it opens. `long` says how long a letter is, in what the places of `parts` are counted in.
fn brackets(
    text: &str,
    parts: &[(Kind, Range<usize>)],
    long: fn(char) -> usize,
) -> Vec<(usize, usize, bool)> {
    let (mut at, mut next, mut all) = (0, 0, Vec::new());
    for letter in text.chars() {
        while parts.get(next).is_some_and(|it| it.1.end <= at) {
            next += 1;
        }
        if let Some((which, opens)) = scan::bracket(letter) {
            let around = parts.get(next).filter(|it| it.1.contains(&at));
            if around.is_none_or(|it| it.0.is_code()) {
                all.push((at, which, opens));
            }
        }
        at += long(letter);
    }
    all
}

pub fn range(it: &Range<usize>) -> NSRange {
    NSRange::new(it.start, it.end - it.start)
}

impl Core {
    pub fn length(&self) -> usize {
        self.storage.length()
    }

    pub fn part(&self, start: usize, end: usize) -> String {
        let end = end.min(self.length());
        let start = start.min(end);
        let part = NSRange::new(start, end - start);
        self.storage.string().substringWithRange(part).to_string()
    }

    /// A line without its break.
    pub fn line_text(&self, line: usize) -> String {
        let (start, end) = {
            let lines = self.lines.borrow();
            (lines.start(line), lines.end(line))
        };
        self.part(start, end)
    }

    /// Finds out what a line begins in, as far as there is time for it.
    fn within(&self, line: usize) -> Option<crate::code::Within> {
        let reader = self.reader.borrow();
        let end = reader.is_slow().then(|| Instant::now() + PATIENCE);
        let mut lines = self.lines.borrow_mut();
        lines.state(line, |from, to, within| {
            let in_time = end.is_none_or(|it| Instant::now() < it);
            in_time.then(|| {
                let (text, mut parts) = (self.part(from, to), Vec::new());
                let after = reader.line(&text, within, |kind, part| parts.push((kind, part)));
                let all = brackets(&text, &parts, char::len_utf8).into_iter();
                (after, all.map(|it| if it.2 { 1 } else { -1 }).sum())
            })
        })
    }

    /// The lines that belong together, each time with the one they belong to.
    pub fn regions(&self) -> Rc<Vec<Range<usize>>> {
        let known = self.regions.borrow().clone();
        known.unwrap_or_else(|| {
            let length = self.length();
            let found = if length > LONG {
                Vec::new()
            } else if self.reader.borrow().is_markdown() {
                scan::chapters(&self.part(0, length))
            } else {
                scan::regions(&self.part(0, length))
            };
            let found = Rc::new(found);
            self.regions.replace(Some(Rc::clone(&found)));
            found
        })
    }

    /// The bracket that belongs to the one at a place, when that is one.
    pub fn partner(&self, unit: usize) -> Option<usize> {
        let line = self.lines.borrow().at(unit);
        let start = self.lines.borrow().start(line);
        let of = |line: usize| {
            let parts = self.read(line)?;
            // What was coloured already is a bracket as well.
            let parts: Vec<_> = parts
                .into_iter()
                .filter(|it| !matches!(it.0, Kind::Bracket(_)))
                .collect();
            Some(brackets(&self.line_text(line), &parts, char::len_utf16))
        };
        let own = of(line)?;
        let at = own.iter().position(|it| it.0 == unit - start)?;
        let (_, which, opens) = own[at];
        let end = Instant::now() + PATIENCE;
        let count = self.lines.borrow().count();
        let (mut depth, mut line, mut all) = (0, line, own);
        let mut rest: Vec<_> = if opens {
            all.drain(at..).collect()
        } else {
            all.drain(..=at).rev().collect()
        };
        loop {
            for (place, kind, is_open) in rest {
                if kind != which {
                    continue;
                }
                depth += if is_open == opens { 1 } else { -1 };
                if depth == 0 {
                    return Some(self.lines.borrow().start(line) + place);
                }
            }
            line = if opens {
                line + 1
            } else {
                line.checked_sub(1)?
            };
            if line >= count || Instant::now() > end {
                return None;
            }
            rest = of(line)?;
            if !opens {
                rest.reverse();
            }
        }
    }

    /// Reads on for a moment. True once everything is known that was asked for.
    pub fn catch_up(&self) -> bool {
        let Some(line) = self.late.get() else {
            return true;
        };
        let done = self.within(line).is_some();
        if done {
            self.late.set(None);
        }
        done
    }

    /// Takes a line apart, by UTF-16 units from its start. None when that has to wait.
    pub fn read(&self, line: usize) -> Option<Vec<(Kind, Range<usize>)>> {
        if let Some(late) = self.late.get() {
            self.late.set(Some(late.max(line)));
            return None;
        }
        let Some(within) = self.within(line) else {
            self.late.set(Some(line));
            return None;
        };
        let text = self.line_text(line);
        let mut parts = Vec::new();
        let reader = self.reader.borrow();
        reader.line(&text, &within, |kind, part| parts.push((kind, part)));
        if !text.is_ascii() {
            // They come in order, so one pass turns bytes into units.
            let (mut byte, mut unit) = (0, 0);
            let mut units = |to: usize| {
                unit += text[byte..to].encode_utf16().count();
                byte = to;
                unit
            };
            for (_, part) in &mut parts {
                *part = units(part.start)..units(part.end);
            }
        }
        // Overlay bracket depth colors over grammar punctuation scopes as well.
        if !reader.is_markdown() {
            let mut depth = self.lines.borrow().open_at(line);
            let found: Vec<_> = brackets(&text, &parts, char::len_utf16)
                .into_iter()
                .map(|(at, _, opens)| {
                    depth -= i32::from(!opens);
                    let own = Kind::Bracket((depth.max(0) % 3) as u8);
                    depth += i32::from(opens);
                    (own, at..at + 1)
                })
                .collect();
            overlay_brackets(&mut parts, found);
        }
        Some(parts)
    }

    /// How something is drawn, if not like any other text.
    pub(super) fn attributes(&self, kind: Kind) -> Option<Retained<Attributes>> {
        let shade = self.look.borrow().ink.shade(kind);
        if shade == Shade::default() {
            return None;
        }
        let mut known = self.colors.borrow_mut();
        if let Some((_, made)) = known.iter().find(|it| it.0 == shade) {
            return Some(made.clone());
        }
        let made = super::attributes(shade);
        known.push((shade, made.clone()));
        Some(made)
    }

    /// The colour of what is at a place, and how far that goes.
    pub fn color_at(&self, at: usize) -> (Option<Retained<Attributes>>, NSRange) {
        let (line, start, end) = {
            let lines = self.lines.borrow();
            let line = lines.at(at);
            if let Some(gap) = self.between.borrow().gap(line) {
                // Nobody sees these, so nothing has to be read for them.
                let end = lines.start(gap.end).max(at + 1);
                return (None, NSRange::new(at, end - at));
            }
            (line, lines.start(line), lines.start(line + 1))
        };
        let rest = NSRange::new(at, end.max(at + 1) - at);
        if self.read.borrow().0 != line {
            let Some(parts) = self.read(line) else {
                return (None, rest);
            };
            self.read.replace((line, parts));
        }
        let read = self.read.borrow();
        let own = at - start;
        let next = read.1.partition_point(|it| it.1.end <= own);
        match read.1.get(next) {
            Some((kind, part)) if part.start <= own => (
                self.attributes(*kind),
                NSRange::new(start + part.start, part.len()),
            ),
            Some((_, part)) => (None, NSRange::new(at, start + part.start - at)),
            None => (None, rest),
        }
    }

    /// Everything is read anew when somebody looks at it.
    pub fn forget(&self) {
        self.regions.replace(None);
        self.lines.borrow_mut().forget();
        self.read.replace((usize::MAX, Vec::new()));
        self.late.set(None);
    }

    /// The storage changed: `new` is what is there now, `delta` how much longer the text got.
    pub fn edited(&self, new: NSRange, delta: isize) {
        let old = new.length.saturating_add_signed(-delta);
        let text = self.part(new.location, new.location + new.length);
        let moves = {
            let mut lines = self.lines.borrow_mut();
            let line = lines.at(new.location);
            let gone = lines.at(new.location + old) - line;
            lines.edit(new.location, old, &text);
            let come = lines.at(new.location + new.length) - line;
            Moves { line, gone, come }
        };
        let units = new.location..new.location + old;
        self.regions.replace(None);
        self.folds.borrow_mut().edit(moves);
        self.follow(&units, new.length);
        self.between.borrow_mut().edit(moves, &units, new.length);
        self.room.borrow_mut().edit(moves);
        self.moves.borrow_mut().push(moves);
        self.read.replace((usize::MAX, Vec::new()));
        self.late.set(None);
        self.found.borrow_mut().clear();
        self.here.set(None);
    }

    /// Keeps what is remembered of places with the letters it was at, as `units` were replaced by so
    /// many others.
    fn follow(&self, units: &Range<usize>, by: usize) {
        let moved = |at: usize| at - units.len() + by;
        self.closers.borrow_mut().retain_mut(|it| {
            if *it >= units.end {
                *it = moved(*it);
                return true;
            }
            *it < units.start
        });
        self.same.borrow_mut().clear();
        self.pair.set(None);
        self.link.replace(None);
        self.problems.borrow_mut().retain_mut(|it| {
            if it.place.start >= units.end {
                it.place = moved(it.place.start)..moved(it.place.end);
                return true;
            }
            it.place.end <= units.start
        });
        self.carets.borrow_mut().follow(units, by);
    }

    /// Recomputes matching bracket pair and word/selection occurrences for the current selection.
    /// Returns true if either changed and a redraw is needed.
    pub fn update_highlights(&self, selected: NSRange) -> bool {
        let len = self.length();
        let new_pair = if len <= LONG && selected.length == 0 {
            let loc = selected.location;
            let try_at = |at: usize| -> Option<(usize, usize)> {
                if at >= len {
                    return None;
                }
                let ch = self.part(at, at + 1).chars().next()?;
                scan::bracket(ch)?;
                self.partner(at).map(|p| (at, p))
            };
            try_at(loc).or_else(|| (loc > 0).then(|| try_at(loc - 1)).flatten())
        } else {
            None
        };
        let new_same = if len <= LONG && len > 0 {
            if selected.length > 0 && selected.length <= 128 {
                let picked = self.part(selected.location, selected.location + selected.length);
                if !picked.contains('\n') && !picked.trim().is_empty() {
                    let whole = self.part(0, len);
                    let hits = scan::places(&whole, &picked, false);
                    if hits.len() >= 2 {
                        hits
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                }
            } else if selected.length == 0 {
                let line = self.lines.borrow().at(selected.location);
                let start = self.lines.borrow().start(line);
                let lt = self.line_text(line);
                let col = selected.location.saturating_sub(start);
                if let Some(wr) = scan::word_at(&lt, col) {
                    let word = self.part(start + wr.start, start + wr.end);
                    if word.chars().count() >= 2 {
                        let whole = self.part(0, len);
                        let hits = scan::places(&whole, &word, true);
                        if hits.len() >= 2 {
                            hits
                        } else {
                            Vec::new()
                        }
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        let pair_changed = self.pair.replace(new_pair) != new_pair;
        let same_changed = *self.same.borrow() != new_same;
        if same_changed {
            self.same.replace(new_same);
        }
        pair_changed || same_changed
    }

    /// The line after the last break, when nothing stands in it. It has no letters to be placed by.
    pub fn is_after_all(&self, line: usize) -> bool {
        let lines = self.lines.borrow();
        line > 0 && line + 1 == lines.count() && lines.start(line) >= self.length()
    }

    /// How much room is left above a line, and below it.
    pub fn room_of(&self, line: usize) -> (f64, f64) {
        let room = self.room.borrow();
        let above = |line: usize| room.above.get(&line).copied().unwrap_or(0.0);
        let mut below = room.below.get(&line).copied().unwrap_or(0.0);
        if self.is_after_all(line + 1) {
            // That one cannot hold any by itself.
            below += above(line + 1);
        }
        let own = if self.is_after_all(line) || self.between.borrow().is_hidden(line) {
            0.0
        } else {
            above(line)
        };
        (own, below)
    }

    /// The same for a last line without letters, which is placed apart from the others. What is above
    /// it is below the line before, unless there is none.
    fn room_of_last(&self) -> (f64, f64) {
        let last = self.lines.borrow().count() - 1;
        let room = self.room.borrow();
        let above = room.above.get(&last).filter(|_| self.length() == 0);
        let below = room.below.get(&last);
        (above.copied().unwrap_or(0.0), below.copied().unwrap_or(0.0))
    }

    /// The room above and below what stands in one row, and whether it is shown at all.
    fn row(&self, layout: &NSLayoutManager, glyphs: NSRange) -> (f64, f64, bool) {
        let is_plain = {
            let room = self.room.borrow();
            let hides = !self.between.borrow().hidden.is_empty();
            room.above.is_empty() && room.below.is_empty() && !hides
        };
        if is_plain {
            return (0.0, 0.0, true);
        }
        // SAFETY: the range comes from AppKit, and none is asked for in return.
        let units = unsafe {
            layout.characterRangeForGlyphRange_actualGlyphRange(glyphs, std::ptr::null_mut())
        };
        let (line, begins, ends) = {
            let lines = self.lines.borrow();
            let line = lines.at(units.location);
            let (end, last) = (units.location + units.length, lines.end(line));
            let is_last = line + 1 == lines.count();
            (
                line,
                lines.start(line) == units.location,
                end > last || (is_last && end == last),
            )
        };
        let (above, below) = self.room_of(line);
        (
            if begins { above } else { 0.0 },
            if ends { below } else { 0.0 },
            !self.between.borrow().is_hidden(line),
        )
    }

    /// Letters of lines that are left out take no room. None when there are none among these.
    fn without_hidden(
        &self,
        units: &[usize],
        how: &[NSGlyphProperty],
    ) -> Option<Vec<NSGlyphProperty>> {
        let between = self.between.borrow();
        let (first, last) = (*units.first()?, *units.last()?);
        let lines = self.lines.borrow();
        let shown = lines.at(first)..lines.at(last) + 1;
        let mut gaps = between.hidden.iter();
        if !gaps.any(|it| it.start < shown.end && it.end > shown.start) {
            return None;
        }
        let (mut line, mut hidden) = (0..0, false);
        let made = units.iter().zip(how).map(|(unit, how)| {
            if !line.contains(unit) {
                let at = lines.at(*unit);
                (line, hidden) = (lines.start(at)..lines.start(at + 1), between.is_hidden(at));
            }
            // The break stays, as each of them has to be a row by itself.
            if hidden && unit + 1 != line.end {
                NSGlyphProperty::Null
            } else {
                *how
            }
        });
        Some(made.collect())
    }

    /// Where a stretch of text is, a rectangle for each row it is in.
    pub fn rows(&self, place: &Range<usize>) -> Vec<NSRect> {
        // SAFETY: no range is asked for in return.
        let glyphs = unsafe {
            self.layout
                .glyphRangeForCharacterRange_actualCharacterRange(
                    range(place),
                    std::ptr::null_mut(),
                )
        };
        let (mut at, end) = (glyphs.location, glyphs.location + glyphs.length);
        let mut all = Vec::new();
        while at < end {
            let mut own = NSRange::new(0, 0);
            // SAFETY: the glyph is there, and the range outlives the call.
            let row = unsafe {
                self.layout
                    .lineFragmentUsedRectForGlyphAtIndex_effectiveRange(at, &mut own)
            };
            let next = (own.location + own.length).clamp(at + 1, end.max(at + 1));
            let wide = self.layout.boundingRectForGlyphRange_inTextContainer(
                NSRange::new(at, next - at),
                &self.container,
            );
            all.push(NSRect::new(
                NSPoint::new(wide.origin.x, row.origin.y),
                NSSize::new(wide.size.width, row.size.height),
            ));
            at = next;
        }
        all
    }

    /// Where a caret stands before a letter: its top, and how high it is.
    pub fn caret_at(&self, unit: usize) -> NSRect {
        let line = self.lines.borrow().at(unit);
        let (start, end) = {
            let lines = self.lines.borrow();
            (lines.start(line), lines.end(line))
        };
        let high = self.line.get().0;
        let own = self.frame(line);
        if end == start || self.length() == 0 {
            return NSRect::new(own.origin, NSSize::new(0.0, high));
        }
        let at = unit.clamp(start, end);
        // Behind the last letter there is none to be placed by.
        let letter = if at == end { at - 1 } else { at };
        let row = self.rows(&(letter..letter + 1)).into_iter().next();
        let row = row.unwrap_or(own);
        let x = row.origin.x + if at == end { row.size.width } else { 0.0 };
        NSRect::new(NSPoint::new(x, row.origin.y), NSSize::new(0.0, high))
    }

    /// The letter at a point of the text, or the one it is nearest to in its line.
    pub fn unit_at(&self, at: NSPoint) -> usize {
        let mut share = 0.0;
        // SAFETY: the share outlives the call.
        let unit = unsafe {
            self.layout
                .characterIndexForPoint_inTextContainer_fractionOfDistanceBetweenInsertionPoints(
                    at,
                    &self.container,
                    &mut share,
                )
        };
        let line = self.lines.borrow().at(unit);
        let end = self.lines.borrow().end(line);
        (unit + usize::from(share > 0.5)).min(end)
    }

    /// Where the room above a line begins. After the last line that is where the text ends.
    pub fn top_of(&self, line: usize) -> f64 {
        let count = self.lines.borrow().count();
        if line >= count {
            let last = self.frame(count - 1);
            return last.origin.y + last.size.height;
        }
        let above = self.room.borrow().above.get(&line).copied();
        let is_hidden = self.between.borrow().is_hidden(line);
        self.frame(line).origin.y - above.filter(|_| !is_hidden).unwrap_or(0.0)
    }

    /// The place of a line itself, over all the rows it takes when it wraps.
    pub fn frame(&self, line: usize) -> NSRect {
        let (start, end, count) = {
            let lines = self.lines.borrow();
            (lines.start(line), lines.end(line), lines.count())
        };
        if start >= self.length() && line + 1 == count {
            if self.length() == 0 {
                self.layout.ensureLayoutForTextContainer(&self.container);
            }
            let mut last = self.layout.extraLineFragmentRect();
            if last.size.height > 0.0 {
                last.size.height -= self.room_of_last().1;
                return last;
            }
        }
        if self.length() == 0 {
            return NSRect::new(NSPoint::ZERO, NSSize::new(0.0, self.line.get().0));
        }
        let place = |unit: usize| {
            let glyph = self
                .layout
                .glyphIndexForCharacterAtIndex(unit.min(self.length() - 1));
            // SAFETY: the glyph is there, and no range is asked for.
            unsafe {
                self.layout
                    .lineFragmentRectForGlyphAtIndex_effectiveRange(glyph, std::ptr::null_mut())
            }
        };
        let (first, last) = (place(start), place(end.max(start + 1) - 1));
        let (above, below) = self.room_of(line);
        let height = last.origin.y + last.size.height - first.origin.y - above - below;
        NSRect::new(
            NSPoint::new(first.origin.x, first.origin.y + above),
            NSSize::new(first.size.width, height.max(0.0)),
        )
    }

    /// Lays lines out anew, whose room is another one now.
    pub fn move_line(&self, line: usize) {
        if self.length() == 0 {
            return self.layout.textContainerChangedGeometry(&self.container);
        }
        let mut line = line;
        if self.is_after_all(line) {
            line -= 1;
        }
        let (start, end) = {
            let lines = self.lines.borrow();
            (lines.start(line), lines.start(line + 1))
        };
        if end > start {
            // SAFETY: the range lies within the text, and none is asked for in return.
            unsafe {
                self.layout
                    .invalidateLayoutForCharacterRange_actualCharacterRange(
                        NSRange::new(start, end - start),
                        std::ptr::null_mut(),
                    );
            }
        }
    }

    /// The same for lines that are left out now, or shown again.
    pub fn show_anew(&self, lines: &Range<usize>) {
        let (start, end) = {
            let all = self.lines.borrow();
            (all.start(lines.start), all.start(lines.end))
        };
        if end > start {
            let place = NSRange::new(start, end - start);
            // SAFETY: as above.
            unsafe {
                self.layout
                    .invalidateGlyphsForCharacterRange_changeInLength_actualCharacterRange(
                        place,
                        0,
                        std::ptr::null_mut(),
                    );
                self.layout
                    .invalidateLayoutForCharacterRange_actualCharacterRange(
                        place,
                        std::ptr::null_mut(),
                    );
            }
        }
    }

    /// The lines within a stretch of the text's height.
    pub fn lines_in(&self, top: f64, height: f64) -> Range<usize> {
        let lines = self.lines.borrow();
        if self.length() == 0 {
            return 0..1;
        }
        let place = NSRect::new(
            NSPoint::new(0.0, top.max(0.0)),
            NSSize::new(ENDLESS, height),
        );
        let glyphs = self
            .layout
            .glyphRangeForBoundingRect_inTextContainer(place, &self.container);
        // SAFETY: no range is asked for in return.
        let shown = unsafe {
            self.layout
                .characterRangeForGlyphRange_actualGlyphRange(glyphs, std::ptr::null_mut())
        };
        let last = lines.at(shown.location + shown.length);
        lines.at(shown.location)..last + 1
    }
}

define_class!(
    /// Leaves room around a last line without letters. Nobody is asked about that one.
    // SAFETY: NSLayoutManager may have subclasses, and this adds no Drop.
    #[unsafe(super(NSLayoutManager, NSObject))]
    #[ivars = std::cell::OnceCell<Weak<Core>>]
    pub struct Layout;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for Layout {}

    impl Layout {
        #[unsafe(method(setExtraLineFragmentRect:usedRect:textContainer:))]
        fn place_last(&self, mut whole: NSRect, mut used: NSRect, container: &NSTextContainer) {
            let core = self.ivars().get().and_then(Weak::upgrade);
            let (above, below) = core.map_or((0.0, 0.0), |it| it.room_of_last());
            whole.origin.y += above;
            used.origin.y += above;
            whole.size.height += below;
            // SAFETY: the superclass has the same method.
            unsafe {
                msg_send![super(self), setExtraLineFragmentRect: whole, usedRect: used, textContainer: container]
            }
        }
    }
);

impl Layout {
    pub fn new() -> Retained<Self> {
        let this = Self::alloc().set_ivars(std::cell::OnceCell::new());
        // SAFETY: NSObject's initializer.
        unsafe { msg_send![super(this), init] }
    }

    pub fn belongs_to(&self, core: &Rc<Core>) {
        let _ = self.ivars().set(Rc::downgrade(core));
    }
}

define_class!(
    /// Tells the text how high its lines are and what colours it has, and hears when it changes.
    // SAFETY: NSObject has no subclassing requirements, and this adds no Drop.
    #[unsafe(super(NSObject))]
    #[ivars = Rc<Core>]
    pub struct Painter;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for Painter {}

    // SAFETY: the methods have the signatures the protocol asks for.
    unsafe impl NSTextStorageDelegate for Painter {
        #[unsafe(method(textStorage:didProcessEditing:range:changeInLength:))]
        fn edited(
            &self,
            _: &NSTextStorage,
            what: NSTextStorageEditActions,
            range: NSRange,
            delta: isize,
        ) {
            if what.contains(NSTextStorageEditActions::EditedCharacters) {
                self.ivars().edited(range, delta);
            }
        }
    }

    // SAFETY: the methods have the signatures the protocol asks for.
    unsafe impl NSLayoutManagerDelegate for Painter {
        #[unsafe(method(layoutManager:shouldSetLineFragmentRect:lineFragmentUsedRect:baselineOffset:inTextContainer:forGlyphRange:))]
        unsafe fn line(
            &self,
            layout: &NSLayoutManager,
            mut whole: NonNull<NSRect>,
            mut used: NonNull<NSRect>,
            mut baseline: NonNull<f64>,
            _: &NSTextContainer,
            glyphs: NSRange,
        ) -> bool {
            let (above, below, shown) = self.ivars().row(layout, glyphs);
            let (height, letters) = if shown {
                self.ivars().line.get()
            } else {
                (0.0, 0.0)
            };
            // SAFETY: AppKit passes places it reads again after the call.
            unsafe {
                whole.as_mut().size.height = above + height + below;
                used.as_mut().origin.y += above;
                used.as_mut().size.height = height;
                *baseline.as_mut() = above + letters;
            }
            true
        }

        #[unsafe(method(layoutManager:shouldGenerateGlyphs:properties:characterIndexes:font:forGlyphRange:))]
        unsafe fn glyphs(
            &self,
            layout: &NSLayoutManager,
            glyphs: NonNull<u16>,
            how: NonNull<NSGlyphProperty>,
            units: NonNull<usize>,
            font: &NSFont,
            range: NSRange,
        ) -> usize {
            // SAFETY: AppKit passes as many of each as the range is long.
            let (known, at) = unsafe {
                (
                    std::slice::from_raw_parts(how.as_ptr(), range.length),
                    std::slice::from_raw_parts(units.as_ptr(), range.length),
                )
            };
            let Some(new) = self.ivars().without_hidden(at, known) else {
                return 0;
            };
            // SAFETY: as above, and the new ones outlive the call.
            unsafe {
                layout.setGlyphs_properties_characterIndexes_font_forGlyphRange(
                    glyphs,
                    NonNull::from(&new[0]),
                    units,
                    font,
                    range,
                );
            }
            range.length
        }

        #[unsafe(method_id(layoutManager:shouldUseTemporaryAttributes:forDrawingToScreen:atCharacterIndex:effectiveRange:))]
        unsafe fn colors(
            &self,
            _: &NSLayoutManager,
            _: &Attributes,
            _: bool,
            at: usize,
            how_far: *mut NSRange,
        ) -> Option<Retained<Attributes>> {
            let (color, range) = self.ivars().color_at(at);
            // SAFETY: AppKit passes a valid place, or none.
            if let Some(how_far) = unsafe { how_far.as_mut() } {
                *how_far = range;
            }
            // Without any, it would not ask again before the next font.
            Some(color.unwrap_or_else(NSDictionary::new))
        }
    }
);

/// Carves bracket ranges out of overlapping syntax spans so depth colors win and stay sorted.
fn overlay_brackets(parts: &mut Vec<(Kind, Range<usize>)>, brackets: Vec<(Kind, Range<usize>)>) {
    if brackets.is_empty() {
        return;
    }
    let mut out = Vec::with_capacity(parts.len() + brackets.len());
    for (kind, span) in parts.drain(..) {
        let mut cursor = span.start;
        for (_, br) in &brackets {
            if br.end <= cursor {
                continue;
            }
            if br.start >= span.end {
                break;
            }
            if br.start > cursor {
                out.push((kind, cursor..br.start));
            }
            cursor = cursor.max(br.end);
            if cursor >= span.end {
                break;
            }
        }
        if cursor < span.end {
            out.push((kind, cursor..span.end));
        }
    }
    out.extend(brackets);
    out.sort_by_key(|it| it.1.start);
    *parts = out;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_brackets_splits_overlapping_spans() {
        let mut parts = vec![
            (Kind::Keyword, 0..3),
            (Kind::Plain, 4..8),
            (Kind::Name, 8..12),
        ];
        let brackets = vec![
            (Kind::Bracket(0), 4..5),
            (Kind::Bracket(1), 5..6),
            (Kind::Bracket(1), 9..10),
        ];
        overlay_brackets(&mut parts, brackets);
        assert_eq!(
            parts,
            vec![
                (Kind::Keyword, 0..3),
                (Kind::Bracket(0), 4..5),
                (Kind::Bracket(1), 5..6),
                (Kind::Plain, 6..8),
                (Kind::Name, 8..9),
                (Kind::Bracket(1), 9..10),
                (Kind::Name, 10..12),
            ]
        );
    }
}
