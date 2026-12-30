//! What belongs to the lines of a text without being in it: the colour behind them, the room above
//! and below them, and which of them are left out. Lines count from zero.

#![cfg_attr(windows, allow(dead_code))]

use std::collections::BTreeMap;
use std::ops::Range;

use crate::theme::Rgba;

/// A colour behind whole lines, and a sign beside their numbers.
#[derive(Clone, Debug, PartialEq)]
pub struct Tint {
    pub lines: Range<usize>,
    pub color: Rgba,
    pub sign: &'static str,
}

/// Each of these comes in order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Between {
    pub tints: Vec<Tint>,
    /// Parts of lines that stand out, in UTF-16 units.
    pub words: Vec<(Range<usize>, Rgba)>,
    pub hidden: Vec<Range<usize>>,
}

/// So much room is left above and below lines.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Room {
    pub above: BTreeMap<usize, f64>,
    pub below: BTreeMap<usize, f64>,
}

/// Lines from `line` on were replaced: it stays, `gone` after it went, and `come` are there instead.
#[derive(Clone, Copy, Debug)]
pub struct Moves {
    pub line: usize,
    pub gone: usize,
    pub come: usize,
}

impl Moves {
    /// Where a line is now.
    pub fn of(self, line: usize) -> usize {
        if line <= self.line {
            line
        } else if line > self.line + self.gone {
            line - self.gone + self.come
        } else {
            self.line + self.come
        }
    }

    fn of_all(self, lines: &Range<usize>) -> Range<usize> {
        self.of(lines.start)..self.of(lines.end)
    }
}

/// The one of these a line is in.
fn holding(all: &[Range<usize>], line: usize) -> Option<usize> {
    let at = all.partition_point(|it| it.end <= line);
    all.get(at).filter(|it| it.start <= line).map(|_| at)
}

impl Between {
    pub fn is_hidden(&self, line: usize) -> bool {
        holding(&self.hidden, line).is_some()
    }

    /// The lines left out around this one.
    pub fn gap(&self, line: usize) -> Option<Range<usize>> {
        holding(&self.hidden, line).map(|at| self.hidden[at].clone())
    }

    pub fn tint(&self, line: usize) -> Option<&Tint> {
        let at = self.tints.partition_point(|it| it.lines.end <= line);
        self.tints.get(at).filter(|it| it.lines.start <= line)
    }

    /// Follows a change of the text until somebody says anew what is where. `units` were replaced by so
    /// many others.
    pub fn edit(&mut self, moves: Moves, units: &Range<usize>, by: usize) {
        for tint in &mut self.tints {
            tint.lines = moves.of_all(&tint.lines);
        }
        for lines in &mut self.hidden {
            *lines = moves.of_all(lines);
        }
        self.words
            .retain(|(it, _)| it.end <= units.start || it.start >= units.end);
        for (it, _) in &mut self.words {
            if it.start >= units.end {
                *it = it.start - units.len() + by..it.end - units.len() + by;
            }
        }
    }
}

impl Room {
    pub fn edit(&mut self, moves: Moves) {
        for side in [&mut self.above, &mut self.below] {
            *side = std::mem::take(side).into_iter().fold(
                BTreeMap::new(),
                |mut all, (line, height)| {
                    *all.entry(moves.of(line)).or_default() += height;
                    all
                },
            );
        }
    }

    /// The lines that have another room in there.
    pub fn differing(&self, other: &Self) -> Vec<usize> {
        let mut all = Vec::new();
        for (ours, theirs) in [(&self.above, &other.above), (&self.below, &other.below)] {
            let height =
                |of: &BTreeMap<usize, f64>, line: &usize| of.get(line).copied().unwrap_or(0.0);
            let lines = ours.keys().chain(theirs.keys());
            all.extend(lines.filter(|it| (height(ours, it) - height(theirs, it)).abs() > 0.01));
        }
        all.sort_unstable();
        all.dedup();
        all
    }
}

/// What is in one of these and not in the other. Both come in order.
pub fn differing(old: &[Range<usize>], new: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut cuts: Vec<usize> = old
        .iter()
        .chain(new)
        .flat_map(|it| [it.start, it.end])
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    let stretches = cuts.windows(2).map(|it| it[0]..it[1]);
    let is_new =
        |it: &Range<usize>| holding(old, it.start).is_some() != holding(new, it.start).is_some();
    stretches.filter(is_new).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_changes() {
        let color = Rgba::hex(0);
        let tint = |lines| Tint {
            lines,
            color,
            sign: "+",
        };
        let mut between = Between {
            tints: vec![tint(2..4), tint(8..9)],
            words: vec![(10..12, color), (20..25, color), (40..41, color)],
            hidden: vec![5..7, 10..20],
        };
        // Line 4 goes on in a new one after it, by a letter at 18 and a break.
        let moves = Moves {
            line: 4,
            gone: 0,
            come: 1,
        };
        between.edit(moves, &(18..18), 2);
        assert_eq!(between.hidden, [6..8, 11..21]);
        assert_eq!(between.tints, [tint(2..4), tint(9..10)]);
        let places: Vec<_> = between.words.iter().map(|it| it.0.clone()).collect();
        assert_eq!(places, [10..12, 22..27, 42..43]);
        assert!(between.is_hidden(7) && !between.is_hidden(8) && between.is_hidden(11));
        assert_eq!((between.gap(20), between.gap(21)), (Some(11..21), None));
        assert_eq!(between.tint(9).map(|it| it.lines.start), Some(9));
        assert!(between.tint(4).is_none());
        // Words that were changed say nothing any more.
        between.edit(
            Moves {
                line: 5,
                gone: 0,
                come: 0,
            },
            &(23..24),
            0,
        );
        assert_eq!(between.words.len(), 2);
        assert_eq!(between.words[1].0, 41..42);
    }

    #[test]
    fn keeps_room_where_it_was() {
        let mut room = Room {
            above: BTreeMap::from([(3, 10.0), (5, 20.0), (9, 1.0)]),
            ..Room::default()
        };
        let before = room.clone();
        room.edit(Moves {
            line: 3,
            gone: 2,
            come: 0,
        });
        // Two of them are above the same line now.
        assert_eq!(room.above, BTreeMap::from([(3, 30.0), (7, 1.0)]));
        assert_eq!(before.differing(&room), [3, 5, 7, 9]);
        assert!(room.differing(&room.clone()).is_empty());
    }

    #[test]
    fn finds_what_is_shown_anew() {
        assert!(differing(&[2..5, 8..9], &[2..5, 8..9]).is_empty());
        assert_eq!(
            differing(
                std::slice::from_ref(&(2..10)),
                std::slice::from_ref(&(4..10))
            ),
            std::slice::from_ref(&(2..4))
        );
        assert_eq!(
            differing(std::slice::from_ref(&(2..10)), &[2..4, 6..12]),
            [4..6, 10..12]
        );
        assert_eq!(
            differing(&[], std::slice::from_ref(&(1..3))),
            std::slice::from_ref(&(1..3))
        );
    }
}
