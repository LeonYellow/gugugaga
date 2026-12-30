//! Lines that are folded away under the one they belong to. Whoever shows a text can leave lines out as
//! well, and the user sees no difference between the two.

#![cfg_attr(windows, allow(dead_code))]

#[cfg(target_os = "macos")]
use objc2::DefinedClass;
use std::ops::Range;

#[cfg(target_os = "macos")]
use super::between::differing;
use super::between::Moves;
#[cfg(target_os = "macos")]
use super::EditorView;

#[derive(Debug, Default)]
pub struct Folds {
    /// Left out by whoever shows the text.
    pub given: Vec<Range<usize>>,
    /// Folded away by the user. These can be in each other.
    pub closed: Vec<Range<usize>>,
    /// Somebody shows more than the text, and nothing can be folded in there.
    pub off: bool,
}

impl Folds {
    /// All lines that are not shown, in order and without touching each other.
    pub fn hidden(&self) -> Vec<Range<usize>> {
        let mut all: Vec<Range<usize>> = if self.off {
            self.given.clone()
        } else {
            self.given.iter().chain(&self.closed).cloned().collect()
        };
        all.retain(|it| !it.is_empty());
        all.sort_by_key(|it| (it.start, it.end));
        let mut merged: Vec<Range<usize>> = Vec::new();
        for next in all {
            match merged.last_mut() {
                Some(last) if last.end >= next.start => last.end = last.end.max(next.end),
                _ => merged.push(next),
            }
        }
        merged
    }

    /// Whether what belongs to this line is folded away.
    pub fn is_closed(&self, line: usize) -> bool {
        self.closed.iter().any(|it| it.start == line + 1)
    }

    pub fn edit(&mut self, moves: Moves) {
        for lines in self.given.iter_mut().chain(&mut self.closed) {
            *lines = moves.of(lines.start)..moves.of(lines.end);
        }
        self.closed.retain(|it| !it.is_empty());
    }
}

#[cfg(target_os = "macos")]
impl EditorView {
    /// Shows what should be shown now, and leaves the text where it is.
    pub(super) fn settle_folds(&self) {
        let core = &self.ivars().core;
        let now = core.folds.borrow().hidden();
        let anchor = self.anchor();
        let before = std::mem::replace(&mut core.between.borrow_mut().hidden, now.clone());
        let anew = differing(&before, &now);
        if anew.is_empty() {
            return;
        }
        for lines in &anew {
            core.show_anew(lines);
        }
        self.settle_room(None);
        if let Some(anchor) = anchor {
            self.come_to(anchor);
        }
        self.redraw_all();
    }

    /// Folds what belongs to a line away, or shows it again.
    pub(super) fn toggle_fold(&self, line: usize) {
        let core = &self.ivars().core;
        if core.folds.borrow().is_closed(line) {
            core.folds
                .borrow_mut()
                .closed
                .retain(|it| it.start != line + 1);
            return self.settle_folds();
        }
        let regions = core.regions();
        let at = regions.partition_point(|it| it.start < line);
        if let Some(own) = regions.get(at).filter(|it| it.start == line) {
            self.close_folds(std::slice::from_ref(&(own.start + 1..own.end)));
        }
    }

    fn close_folds(&self, lines: &[Range<usize>]) {
        let core = &self.ivars().core;
        if core.folds.borrow().off {
            return;
        }
        // The caret does not stay where nobody can see it.
        let caret = core.caret.get();
        let around = lines
            .iter()
            .filter(|it| it.contains(&caret))
            .map(|it| it.start)
            .min();
        if let (Some(first), Some(parts)) = (around, self.ivars().parts.get()) {
            let end = core.lines.borrow().end(first - 1);
            parts.text.put_caret(end);
        }
        {
            let mut folds = core.folds.borrow_mut();
            for own in lines {
                if !folds.closed.contains(own) {
                    folds.closed.push(own.clone());
                }
            }
        }
        self.settle_folds();
    }

    /// Folds what is around the caret, the nearest that is still open.
    pub(super) fn fold_here(&self) {
        let core = &self.ivars().core;
        let line = core.caret.get();
        let regions = core.regions();
        let is_open = |it: &&Range<usize>| !core.folds.borrow().is_closed(it.start);
        let own = regions
            .iter()
            .filter(|it| it.start <= line && it.end > line);
        let nearest = own.filter(is_open).max_by_key(|it| it.start).cloned();
        if let Some(own) = nearest {
            self.close_folds(std::slice::from_ref(&(own.start + 1..own.end)));
        }
    }

    pub(super) fn unfold_here(&self) {
        let core = &self.ivars().core;
        let line = core.caret.get();
        core.folds
            .borrow_mut()
            .closed
            .retain(|it| it.start != line + 1);
        self.settle_folds();
    }

    pub(super) fn fold_all(&self, on: bool) {
        let core = &self.ivars().core;
        if !on {
            core.folds.borrow_mut().closed.clear();
            return self.settle_folds();
        }
        let regions = core.regions();
        let ranges: Vec<Range<usize>> = regions.iter().map(|it| it.start + 1..it.end).collect();
        self.close_folds(&ranges);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_what_either_leaves_out() {
        let mut folds = Folds {
            given: vec![2..4, 20..21],
            closed: vec![8..12, 3..6, 9..10],
            off: false,
        };
        assert_eq!(folds.hidden(), [2..6, 8..12, 20..21]);
        assert!(folds.is_closed(7) && folds.is_closed(8) && !folds.is_closed(9));
        // A line comes in above, and another one goes with all that was folded in it.
        folds.edit(Moves {
            line: 0,
            gone: 0,
            come: 1,
        });
        assert_eq!(folds.hidden(), [3..7, 9..13, 21..22]);
        folds.edit(Moves {
            line: 8,
            gone: 5,
            come: 0,
        });
        assert_eq!(folds.closed, std::slice::from_ref(&(4..7)));
    }
}
