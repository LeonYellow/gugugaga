//! Finds something in all that changed: in the lines that are there now, and in those that are gone.

use gugugaga_kit::list::Landing;
use std::ops::Range;
use std::rc::Rc;

use super::lines::Difference;
use super::{Body, Comparison};
use crate::desk::editor::seek::{places, Wanted};
use crate::desk::Desk;

/// One place where something was found: the file, whether it is in a line that is there now, and which
/// one and what part of it that is. Lines count from one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub file: usize,
    pub is_new: bool,
    pub line: usize,
    pub place: Range<usize>,
    part: usize,
}

impl Difference {
    /// Where something is, from top to bottom. None when it is no regular expression.
    fn hits(&self, file: usize, wanted: &Wanted) -> Option<Vec<Hit>> {
        let of = |text: &str, is_new: bool| -> Option<Vec<Hit>> {
            let mut starts = vec![0];
            starts.extend(text.match_indices('\n').map(|it| it.0 + 1));
            let stretches: Vec<_> = self.stretches().collect();
            let found = places(text, wanted)?.into_iter();
            let hits = found.filter_map(|place| {
                let line = starts.partition_point(|it| *it <= place.start) - 1;
                let lines = |at: usize| {
                    if is_new {
                        &stretches[at].new
                    } else {
                        &stretches[at].old
                    }
                };
                let part = (0..stretches.len()).find(|at| lines(*at).contains(&line))?;
                // Lines that are the same are only shown once.
                if !is_new && stretches[part].is_same {
                    return None;
                }
                let end = starts.get(line + 1).map_or(text.len(), |it| it - 1);
                let place = place.start - starts[line]..place.end.min(end) - starts[line];
                Some(Hit {
                    file,
                    is_new,
                    line: line + 1,
                    place,
                    part,
                })
            });
            Some(hits.collect())
        };
        let mut all = of(&self.before, false)?;
        all.extend(of(&self.after, true)?);
        all.sort_by_key(|it| (it.part, it.is_new, it.line, it.place.start));
        Some(all)
    }
}

impl Comparison {
    fn hit(&self) -> Option<&Hit> {
        let seek = self.seek.as_ref()?;
        seek.hits.get(seek.at?)
    }

    /// The line something was found in begins what is shown together, so that it can be brought into
    /// sight. These are the ones before it, among the lines there are now and among those that are gone.
    pub(super) fn stops_of_hit(&self, file: usize) -> (Option<usize>, Option<usize>) {
        let hit = self.hit().filter(|it| it.file == file);
        let before = hit.map(|it| (it.is_new, it.line - 1));
        (
            before.filter(|it| it.0).map(|it| it.1),
            before.filter(|it| !it.0).map(|it| it.1),
        )
    }
}

impl Desk {
    /// Looks through every file that is unfolded, and reads those first that nobody has seen yet.
    pub(in crate::desk) fn find_hits(&mut self, entity: &str, wanted: &Wanted) -> Option<Vec<Hit>> {
        let waiting: Vec<_> = {
            let files = self.comparison(entity).into_iter().flat_map(|it| &it.files);
            let waiting = files.filter(|it| matches!(it.body, Body::Waiting) && !it.folded);
            waiting
                .map(|it| (it.change.path.clone(), it.change.area))
                .collect()
        };
        for (path, area) in waiting {
            self.read_difference(entity, &path, area);
        }
        let mut all = Vec::new();
        for (at, file) in self.comparison(entity)?.files.iter().enumerate() {
            if let Body::Text(difference) = &file.body {
                all.extend(difference.hits(at, wanted)?);
            }
        }
        if let Some(comparison) = self.comparison(entity) {
            comparison.change();
        }
        Some(all)
    }

    /// Brings the place that was found into sight.
    pub(in crate::desk) fn show_hit(&mut self, entity: &str) {
        let Some(comparison) = self.comparison_mut(entity) else {
            return;
        };
        comparison.change();
        let Some(hit) = comparison.hit().cloned() else {
            return;
        };
        if let Some(file) = comparison.files.get_mut(hit.file) {
            file.folded = false;
            if let Body::Text(difference) = &file.body {
                let gap = difference.gap(hit.part, &file.opened);
                let from = difference.stretches().nth(hit.part);
                let from = from.map_or(0, |it| it.new.start);
                if gap.contains(&(hit.line - 1).saturating_sub(from)) {
                    let opened = file.opened.entry(hit.part).or_default();
                    opened.0 += usize::MAX / 4;
                }
            }
        }
        let rows = self.difference_rows(entity);
        let Some(comparison) = self.comparison_mut(entity) else {
            return;
        };
        let row = rows.iter().find(|it| comparison.holds(it, &hit));
        if let Some(row) = row {
            comparison.show(row, Landing::Near);
            comparison.top = Some(hit.file);
        }
    }

    pub(in crate::desk) fn forget_hits(&mut self, entity: &str) {
        if let Some(comparison) = self.comparison(entity) {
            comparison.change();
        }
    }
}

/// What was found in the lines of one file, by whether they are there now and by their number.
pub type Found = std::collections::HashMap<(usize, bool, usize), Vec<(Range<usize>, bool)>>;

impl Comparison {
    pub(super) fn found(&self) -> Rc<Found> {
        let mut all = Found::new();
        let Some(seek) = &self.seek else {
            return Rc::default();
        };
        for (at, hit) in seek.hits.iter().enumerate() {
            let line = all.entry((hit.file, hit.is_new, hit.line)).or_default();
            line.push((hit.place.clone(), seek.at == Some(at)));
        }
        Rc::new(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_in_both_texts() {
        let before = "same foo\nold foo\nx\n";
        let after = "same foo\nnew Foo foo\nx\n";
        let difference = Difference::new(before.into(), after.into(), "");
        let wanted = |text: &str, regex: bool| Wanted {
            text: text.into(),
            regex,
            ..Wanted::default()
        };
        let hits = difference.hits(2, &wanted("foo", false)).unwrap();
        let told = hits
            .iter()
            .map(|it| (it.is_new, it.line, it.place.clone()))
            .collect::<Vec<_>>();
        assert_eq!(
            told,
            [
                (true, 1, 5..8),
                (false, 2, 4..7),
                (true, 2, 4..7),
                (true, 2, 8..11),
            ]
        );
        assert!(hits.iter().all(|it| it.file == 2));
        // What goes on in the next line is marked up to the end of its own.
        let over = difference.hits(0, &wanted("o\nx", true)).unwrap();
        assert_eq!(over[0].place, 6..7);
        assert_eq!(difference.hits(0, &wanted("(", true)), None);
    }
}
