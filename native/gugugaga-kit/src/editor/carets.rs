//! Multiple carets and column selections, kept in UTF-16 units. When there is only one caret, `all`
//! stays empty so normal typing and input methods go straight through the system's text view.

#![cfg_attr(windows, allow(dead_code))]

use std::ops::Range;

use crate::lines::Lines;

/// A caret or selection range, in UTF-16 units. `anchor` is where selecting started; `head` is the
/// moving end.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Caret {
    pub anchor: usize,
    pub head: usize,
}

impl Caret {
    pub const fn at(unit: usize) -> Self {
        Self {
            anchor: unit,
            head: unit,
        }
    }

    pub const fn start(self) -> usize {
        if self.anchor <= self.head {
            self.anchor
        } else {
            self.head
        }
    }

    pub const fn end(self) -> usize {
        if self.anchor >= self.head {
            self.anchor
        } else {
            self.head
        }
    }

    #[cfg_attr(windows, allow(dead_code))]
    pub const fn len(self) -> usize {
        self.end() - self.start()
    }

    pub const fn is_empty(self) -> bool {
        self.anchor == self.head
    }

    #[cfg_attr(windows, allow(dead_code))]
    pub const fn range(self) -> Range<usize> {
        self.start()..self.end()
    }

    fn moved_point(point: usize, units: &Range<usize>, by: usize) -> usize {
        if point >= units.end {
            point - units.len() + by
        } else if point > units.start {
            units.start + by.min(point - units.start)
        } else {
            point
        }
    }

    fn follow(self, units: &Range<usize>, by: usize) -> Self {
        Self {
            anchor: Self::moved_point(self.anchor, units, by),
            head: Self::moved_point(self.head, units, by),
        }
    }
}

#[derive(Debug, Default)]
pub struct Carets {
    /// Empty when there is only a single caret (managed directly by NSTextView).
    all: Vec<Caret>,
    primary: usize,
}

impl Carets {
    pub fn is_many(&self) -> bool {
        self.all.len() > 1
    }

    pub fn all(&self) -> &[Caret] {
        &self.all
    }

    pub fn primary(&self) -> Option<Caret> {
        self.all.get(self.primary).copied()
    }

    pub fn clear(&mut self) {
        self.all.clear();
        self.primary = 0;
    }

    /// Replaces the carets, sorting and merging overlaps. Collapses to empty when one or none remain.
    pub fn set(&mut self, mut all: Vec<Caret>, primary_head: usize) {
        if all.len() <= 1 {
            self.clear();
            return;
        }
        all.sort_by_key(|it| (it.start(), it.end()));
        let mut merged: Vec<Caret> = Vec::with_capacity(all.len());
        let mut primary = 0;
        let mut best_dist = usize::MAX;
        for next in all {
            let mut keep = next;
            if let Some(last) = merged.last_mut() {
                let overlaps = if last.is_empty() && next.is_empty() {
                    last.head == next.head
                } else if last.is_empty() {
                    next.start() <= last.head && last.head <= next.end()
                } else if next.is_empty() {
                    last.start() <= next.head && next.head <= last.end()
                } else {
                    next.start() <= last.end()
                };
                if overlaps {
                    let start = last.start().min(next.start());
                    let end = last.end().max(next.end());
                    let forward = next.head >= next.anchor;
                    *last = if forward {
                        Caret {
                            anchor: start,
                            head: end,
                        }
                    } else {
                        Caret {
                            anchor: end,
                            head: start,
                        }
                    };
                    keep = *last;
                } else {
                    merged.push(next);
                }
            } else {
                merged.push(next);
            }
            let dist = keep.head.abs_diff(primary_head);
            if dist <= best_dist {
                best_dist = dist;
                primary = merged.len() - 1;
            }
        }
        if merged.len() <= 1 {
            self.clear();
        } else {
            self.all = merged;
            self.primary = primary;
        }
    }

    /// Adds a caret, seeding with the current single caret if `all` is empty.
    pub fn add(&mut self, seed: Caret, added: Caret) {
        let mut list = if self.all.is_empty() {
            vec![seed]
        } else {
            self.all.clone()
        };
        list.push(added);
        self.set(list, added.head);
    }

    /// Toggles a caret at `unit` (for Option+Click). Returns the new primary caret if one was removed
    /// and we collapsed back to a single caret.
    pub fn toggle(&mut self, seed: Caret, unit: usize) -> Option<Caret> {
        let mut list = if self.all.is_empty() {
            vec![seed]
        } else {
            self.all.clone()
        };
        if list.len() > 1 {
            if let Some(at) = list
                .iter()
                .position(|it| it.start() <= unit && unit <= it.end())
            {
                list.remove(at);
                if list.len() == 1 {
                    let only = list[0];
                    self.clear();
                    return Some(only);
                }
                let head = list.last().map_or(unit, |it| it.head);
                self.set(list, head);
                return self.primary();
            }
        }
        list.push(Caret::at(unit));
        self.set(list, unit);
        self.primary()
    }

    /// Shifts all carets after `units` was replaced by `by` UTF-16 units.
    pub fn follow(&mut self, units: &Range<usize>, by: usize) {
        if self.all.is_empty() {
            return;
        }
        let primary_head = self
            .primary()
            .map(|it| Caret::moved_point(it.head, units, by))
            .unwrap_or(0);
        let moved: Vec<Caret> = self.all.iter().map(|it| it.follow(units, by)).collect();
        self.set(moved, primary_head);
    }

    /// Builds a rectangular column selection across `from_line..=to_line` using UTF-16 columns.
    pub fn column_box(
        lines: &Lines,
        from_line: usize,
        from_col: usize,
        to_line: usize,
        to_col: usize,
    ) -> Vec<Caret> {
        let count = lines.count();
        if count == 0 {
            return Vec::new();
        }
        let first = from_line.min(to_line).min(count - 1);
        let last = from_line.max(to_line).min(count - 1);
        let (c0, c1) = (from_col, to_col);
        (first..=last)
            .map(|line| {
                let start = lines.start(line);
                let len = lines.end(line).saturating_sub(start);
                Caret {
                    anchor: start + c0.min(len),
                    head: start + c1.min(len),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines_of(text: &str) -> Lines {
        let mut lines = Lines::default();
        lines.edit(0, 0, text);
        lines
    }

    #[test]
    fn adds_toggles_and_merges_overlaps() {
        let mut carets = Carets::default();
        assert!(!carets.is_many());
        carets.add(Caret::at(2), Caret::at(10));
        assert_eq!(carets.all(), &[Caret::at(2), Caret::at(10)]);
        assert_eq!(carets.primary(), Some(Caret::at(10)));

        // Identical caret deduplicates.
        carets.add(Caret::at(0), Caret::at(2));
        assert_eq!(carets.all().len(), 2);

        // Overlapping selections merge.
        carets.set(
            vec![
                Caret { anchor: 2, head: 6 },
                Caret { anchor: 5, head: 9 },
                Caret::at(20),
            ],
            9,
        );
        assert_eq!(
            carets.all(),
            &[Caret { anchor: 2, head: 9 }, Caret::at(20),]
        );

        // Toggle removes an existing caret and collapses to None/single.
        let left = carets.toggle(Caret::at(0), 20);
        assert_eq!(left, Some(Caret { anchor: 2, head: 9 }));
        assert!(!carets.is_many());
    }

    #[test]
    fn follows_edits_and_collapses() {
        let mut carets = Carets::default();
        carets.set(vec![Caret::at(2), Caret::at(10), Caret::at(20)], 10);
        // Insert 3 units at 5.
        carets.follow(&(5..5), 3);
        assert_eq!(carets.all(), &[Caret::at(2), Caret::at(13), Caret::at(23)]);
        // Delete range covering both 2 and 13 merges them into one, leaving 2 at 0 and 1 at 9.
        carets.follow(&(0..14), 0);
        assert_eq!(carets.all(), &[Caret::at(0), Caret::at(9)]);
        // Delete everything collapses to single-caret mode.
        carets.follow(&(0..10), 0);
        assert!(!carets.is_many());
    }

    #[test]
    fn builds_column_box_with_mixed_lengths_and_cjk() {
        // Line 0: "abcd" (4), Line 1: "x" (1), Line 2: "你好😀z" (2+2+1=5 UTF-16: 你=1, 好=1, 😀=2, z=1)
        let lines = lines_of("abcd\nx\n你好😀z");
        let box_carets = Carets::column_box(&lines, 0, 1, 2, 4);
        assert_eq!(box_carets.len(), 3);
        assert_eq!(box_carets[0], Caret { anchor: 1, head: 4 });
        // Line 1 starts at 5, len 1, both clamped to 6.
        assert_eq!(box_carets[1], Caret { anchor: 6, head: 6 });
        // Line 2 starts at 7, len 5.
        assert_eq!(
            box_carets[2],
            Caret {
                anchor: 8,
                head: 11
            }
        );
    }
}
