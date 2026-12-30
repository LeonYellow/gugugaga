//! Two texts beside each other: lines that belong together stand at the same height, and both move as
//! one.

#[cfg(target_os = "macos")]
use objc2::rc::Weak;
#[cfg(target_os = "macos")]
use objc2::DefinedClass;
use std::collections::BTreeMap;
use std::ops::Range;
#[cfg(target_os = "macos")]
use std::rc::Rc;

#[cfg(target_os = "macos")]
use super::{Editor, EditorView};
#[cfg(target_os = "macos")]
use crate::theme::Rgba;

/// Lines that stand beside each other. What one side has more of faces nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub left: Range<usize>,
    pub right: Range<usize>,
}

#[cfg(target_os = "macos")]
pub struct Pair {
    other: Weak<EditorView>,
    is_left: bool,
    runs: Rc<Vec<Run>>,
    blank: Rgba,
}

pub(crate) type Heights = BTreeMap<usize, f64>;

/// What has to be added on each side, above lines and below them.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Added {
    pub(crate) above: (Heights, Heights),
    pub(crate) below: (Heights, Heights),
}

/// `high` says how high a line itself is and what stands above it, on the left when it is asked with true.
pub(crate) fn added(runs: &[Run], high: impl Fn(bool, usize) -> (f64, f64)) -> Added {
    let mut all = Added::default();
    let put = |side: &mut Heights, line: usize, height: f64| {
        if height > 0.01 {
            *side.entry(line).or_default() += height;
        }
    };
    for run in runs {
        let pairs = run.left.len().min(run.right.len());
        for (left, right) in run.left.clone().zip(run.right.clone()) {
            let ((ours, above), (theirs, other)) = (high(true, left), high(false, right));
            put(&mut all.above.0, left, other - above);
            put(&mut all.above.1, right, above - other);
            put(&mut all.below.0, left, theirs - ours);
            put(&mut all.below.1, right, ours - theirs);
        }
        let rest = |is_left: bool, lines: Range<usize>| -> f64 {
            let each = lines.map(|it| high(is_left, it));
            each.map(|it| it.0 + it.1).sum()
        };
        let ours = rest(true, run.left.start + pairs..run.left.end);
        let theirs = rest(false, run.right.start + pairs..run.right.end);
        put(&mut all.above.1, run.right.end, ours);
        put(&mut all.above.0, run.left.end, theirs);
    }
    all
}

#[cfg(target_os = "macos")]
impl EditorView {
    /// How high a line itself is.
    fn height_of(&self, line: usize) -> f64 {
        let core = &self.ivars().core;
        if core.between.borrow().is_hidden(line) {
            0.0
        } else if core.look.borrow().wraps {
            core.frame(line).size.height
        } else {
            core.line.get().0
        }
    }

    /// Puts lines that belong together at the same height again.
    pub(super) fn align(&self) {
        let (left, right, runs, blank) = {
            let pair = self.ivars().pair.borrow();
            let Some(pair) = pair.as_ref() else { return };
            let Some(other) = pair.other.load() else {
                return;
            };
            let own = objc2::Message::retain(self);
            let (left, right) = if pair.is_left {
                (own, other)
            } else {
                (other, own)
            };
            (left, right, Rc::clone(&pair.runs), pair.blank)
        };
        if !left.has_room() || !right.has_room() {
            return;
        }
        let zones = (left.zones_above(), right.zones_above());
        let all = added(&runs, |is_left, line| {
            let (view, zones) = if is_left {
                (&left, &zones.0)
            } else {
                (&right, &zones.1)
            };
            let above = zones.get(&line).copied().unwrap_or(0.0);
            (view.height_of(line), above)
        });
        for (view, above, below) in [
            (&left, &all.above.0, all.below.0),
            (&right, &all.above.1, all.below.1),
        ] {
            view.set_blanks(above, blank);
            view.settle_room(Some(below));
            view.place_zones();
        }
    }

    /// Takes the other text along.
    pub(super) fn take_along(&self) {
        let ivars = self.ivars();
        if ivars.led.get() {
            return;
        }
        let pair = ivars.pair.borrow();
        let other = pair.as_ref().and_then(|it| it.other.load());
        let (Some(other), Some(own)) = (other, ivars.parts.get()) else {
            return;
        };
        let Some(parts) = other.ivars().parts.get() else {
            return;
        };
        let (from, to) = (own.scroll.contentView(), parts.scroll.contentView());
        if from.bounds().origin != to.bounds().origin {
            other.ivars().led.set(true);
            to.scrollToPoint(from.bounds().origin);
            parts.scroll.reflectScrolledClipView(&to);
            other.ivars().led.set(false);
        }
    }

    /// The lines of this side stand by themselves again.
    pub(super) fn part(&self) {
        if self.ivars().pair.take().is_some() {
            self.set_blanks(&BTreeMap::new(), Rgba::hex(0));
            self.settle_room(Some(BTreeMap::new()));
        }
    }
}

#[cfg(target_os = "macos")]
impl Editor {
    /// Shows two texts beside each other. `blank` lies where one of them has nothing.
    pub fn pair(left: &Self, right: &Self, runs: Vec<Run>, blank: Rgba) {
        let runs = Rc::new(runs);
        for (view, other, is_left) in [(&left.0, &right.0, true), (&right.0, &left.0, false)] {
            view.ivars().pair.replace(Some(Pair {
                other: Weak::from_retained(other),
                is_left,
                runs: Rc::clone(&runs),
                blank,
            }));
        }
        left.0.align();
        right.0.take_along();
    }

    /// It stands by itself again.
    pub fn part(&self) {
        self.0.part();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn puts_lines_beside_each_other() {
        // Two lines are the same, three became one, and one more is the same.
        let runs = [
            Run {
                left: 0..2,
                right: 0..2,
            },
            Run {
                left: 2..5,
                right: 2..3,
            },
            Run {
                left: 5..6,
                right: 3..4,
            },
            Run {
                left: 6..6,
                right: 4..6,
            },
        ];
        // The second line takes two rows on the left, and a note stands above the last common one.
        let high = |is_left: bool, line: usize| match (is_left, line) {
            (true, 1) => (20.0, 0.0),
            (false, 3) => (10.0, 7.0),
            _ => (10.0, 0.0),
        };
        let all = added(&runs, high);
        let of = |all: &[(usize, f64)]| all.iter().copied().collect::<Heights>();
        assert_eq!(all.below, (of(&[]), of(&[(1, 10.0)])));
        assert_eq!(all.above, (of(&[(5, 7.0), (6, 20.0)]), of(&[(3, 20.0)])));
    }
}
