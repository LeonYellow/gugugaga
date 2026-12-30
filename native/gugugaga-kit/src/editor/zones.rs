//! What stands between the lines of a text: lines that are gone, what somebody wrote about others, and
//! what says that some are left out. Each of these is described like any other part of a page.

#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2::{DefinedClass, MainThreadOnly};
#[cfg(target_os = "macos")]
use objc2_app_kit::*;
#[cfg(target_os = "macos")]
use objc2_foundation::*;
#[cfg(target_os = "macos")]
use std::collections::BTreeMap;
use std::rc::Rc;

#[cfg(target_os = "macos")]
use super::between::Room;
#[cfg(target_os = "macos")]
use super::{EditorView, ABOVE};
#[cfg(target_os = "macos")]
use crate::element::row;
use crate::element::Element;
use crate::theme::Rgba;
#[cfg(target_os = "macos")]
use crate::tree::Tree;
#[cfg(target_os = "macos")]
use crate::views::Pane;

/// These are ready this far outside of what is in sight.
#[cfg(target_os = "macos")]
const READY: f64 = 200.0;
/// The scroller stays free.
#[cfg(target_os = "macos")]
const SCROLLER: f64 = 12.0;

/// How high something between the lines is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Height {
    Fixed(f64),
    /// As high as it turns out to be, for which it has to be made.
    Own,
    /// So high wherever there is as much width, and elsewhere as it turns out to be.
    From {
        width: f64,
        height: f64,
    },
}

#[derive(Clone)]
pub struct Zone {
    /// Tells it from the others when these change.
    pub key: String,
    /// It stands above this line, counted from zero.
    pub line: usize,
    pub height: Height,
    /// Beside it, where the scroller is.
    pub back: Option<Rgba>,
    /// Stands for all of what is in it. As long as that is the same, nothing is measured anew; zero
    /// stands for nothing.
    pub stamp: u64,
    /// What is in it. Nobody asks before it comes into sight.
    pub element: Rc<dyn Fn() -> Element>,
}

/// What is in a zone, for one that is described already.
pub fn shown(element: Element) -> Rc<dyn Fn() -> Element> {
    Rc::new(move || element.clone())
}

/// One of them, and what there is of it.
#[cfg(target_os = "macos")]
pub struct Placed {
    zone: Zone,
    height: f64,
    /// How wide it was when it turned out to be that high.
    width: f64,
    mounted: Option<(Tree, Retained<Pane>)>,
    /// It is described another way than it is shown.
    stale: bool,
    /// Only keeps the lines after it beside those of another text.
    is_blank: bool,
}

#[cfg(target_os = "macos")]
impl Placed {
    fn new(zone: Zone, is_blank: bool) -> Self {
        Self {
            height: match zone.height {
                Height::Fixed(height) | Height::From { height, .. } => height,
                Height::Own => 0.0,
            },
            zone,
            width: 0.0,
            mounted: None,
            stale: true,
            is_blank,
        }
    }

    fn mount(&mut self, view: &EditorView) -> &mut Tree {
        let (tree, _) = self.mounted.get_or_insert_with(|| {
            let holder = Pane::new(view.mtm());
            view.addSubview(&holder);
            let inner = Retained::into_super(holder.clone());
            (
                Tree::new(
                    crate::platform::MainThread::from_marker(view.mtm()),
                    crate::platform::View::from_ns(inner),
                ),
                holder,
            )
        });
        if std::mem::take(&mut self.stale) {
            tree.show((self.zone.element)());
        }
        tree
    }

    fn leave(&mut self) {
        if let Some((tree, holder)) = self.mounted.take() {
            drop(tree);
            holder.removeFromSuperview();
            self.stale = true;
        }
    }

    /// Somebody writes in it.
    fn has_keyboard(&self) -> bool {
        let Some((_, holder)) = &self.mounted else {
            return false;
        };
        let owner = holder.window().and_then(|it| it.firstResponder());
        let view = owner.and_then(|it| it.downcast::<NSView>().ok());
        view.is_some_and(|it| it.isDescendantOf(holder))
    }
}

#[cfg(target_os = "macos")]
impl EditorView {
    fn zone_width(&self) -> f64 {
        (self.bounds().size.width - SCROLLER).max(1.0)
    }

    /// Changes of the text have moved the lines these stand above. False while somebody is at them: the
    /// keyboard can go to one that has just come, and the text says so.
    fn follow_lines(&self) -> bool {
        let Ok(mut zones) = self.ivars().zones.try_borrow_mut() else {
            return false;
        };
        let moves = self.ivars().core.moves.take();
        for placed in zones.iter_mut() {
            let line = placed.zone.line;
            placed.zone.line = moves.iter().fold(line, |line, it| it.of(line));
        }
        true
    }

    pub(super) fn set_zones(&self, zones: Vec<Zone>) {
        self.follow_lines();
        let old = self.ivars().zones.take();
        let (mut all, mut old): (Vec<_>, Vec<_>) = old.into_iter().partition(|it| it.is_blank);
        for zone in zones {
            match old.iter().position(|it| it.zone.key == zone.key) {
                Some(at) => {
                    let mut placed = old.swap_remove(at);
                    if zone.stamp == 0 || zone.stamp != placed.zone.stamp {
                        // It can be as high as before, but nobody knows.
                        (placed.stale, placed.width) = (true, 0.0);
                    }
                    placed.zone = zone;
                    all.push(placed);
                }
                None => all.push(Placed::new(zone, false)),
            }
        }
        old.iter_mut().for_each(Placed::leave);
        self.keep(all);
    }

    /// Leaves so much room above lines, for what only the other text has.
    pub(super) fn set_blanks(&self, blanks: &BTreeMap<usize, f64>, color: Rgba) {
        let old = self.ivars().zones.take();
        let (mut old, mut all): (Vec<_>, Vec<_>) = old.into_iter().partition(|it| it.is_blank);
        for (line, height) in blanks {
            let zone = Zone {
                key: format!("blank {line}"),
                line: *line,
                height: Height::Fixed(*height),
                back: Some(color),
                stamp: 1,
                element: Rc::new(move || row([]).background(color)),
            };
            match old.iter().position(|it| it.zone.key == zone.key) {
                Some(at) => {
                    let mut placed = old.swap_remove(at);
                    (placed.zone, placed.height) = (zone, *height);
                    all.push(placed);
                }
                None => all.push(Placed::new(zone, true)),
            }
        }
        old.iter_mut().for_each(Placed::leave);
        self.keep(all);
    }

    fn keep(&self, mut all: Vec<Placed>) {
        all.sort_by_key(|it| (it.zone.line, !it.is_blank));
        self.ivars().zones.replace(all);
    }

    /// Finds out how high they are. True when one is higher or lower than before.
    pub(super) fn measure_zones(&self) -> bool {
        let width = self.zone_width();
        let mut changed = false;
        for placed in self.ivars().zones.borrow_mut().iter_mut() {
            let height = match placed.zone.height {
                Height::Fixed(height) => height,
                Height::From {
                    width: least,
                    height,
                } if width >= least => {
                    placed.width = 0.0;
                    height
                }
                _ if placed.width != width => {
                    placed.width = width;
                    placed.mount(self).arrange(width, None)
                }
                _ => placed.height,
            };
            changed |= (placed.height - height).abs() > 0.01;
            placed.height = height;
        }
        changed
    }

    /// How high what stands above a line is, without what is blank.
    pub(super) fn zones_above(&self) -> BTreeMap<usize, f64> {
        let mut all = BTreeMap::new();
        for placed in self.ivars().zones.borrow().iter().filter(|it| !it.is_blank) {
            *all.entry(placed.zone.line).or_default() += placed.height;
        }
        all
    }

    /// Makes room for them. `below` is left under lines that are higher in the other text.
    pub(super) fn settle_room(&self, below: Option<BTreeMap<usize, f64>>) {
        let core = &self.ivars().core;
        let count = core.lines.borrow().count();
        let below = below.unwrap_or_else(|| core.room.borrow().below.clone());
        let mut room = Room {
            below,
            ..Room::default()
        };
        // What stood after the last line is counted anew.
        room.below.remove(&(count - 1));
        for placed in self.ivars().zones.borrow().iter() {
            let side = if placed.zone.line < count {
                room.above.entry(placed.zone.line)
            } else {
                room.below.entry(count - 1)
            };
            *side.or_default() += placed.height;
        }
        let differing = core.room.borrow().differing(&room);
        core.room.replace(room);
        for line in &differing {
            core.move_line((*line).min(count - 1));
        }
        if !differing.is_empty() {
            if let Some(parts) = self.ivars().parts.get() {
                parts.text.setNeedsDisplay(true);
            }
        }
    }

    /// Where each one in sight is: how far below the beginning of the text, and how high.
    fn each_zone(&self, mut hear: impl FnMut(&mut Placed, Option<f64>)) {
        let ivars = self.ivars();
        let Some(parts) = ivars.parts.get() else {
            return;
        };
        let core = &ivars.core;
        let clip = parts.scroll.contentView().bounds();
        let top = clip.origin.y - ABOVE - READY;
        let height = clip.size.height + 2.0 * READY;
        let shown = core.lines_in(top, height);
        let (mut line, mut y) = (usize::MAX, 0.0);
        let Ok(mut zones) = ivars.zones.try_borrow_mut() else {
            return;
        };
        for placed in zones.iter_mut() {
            if placed.zone.line < shown.start || placed.zone.line > shown.end {
                hear(placed, None);
                continue;
            }
            if placed.zone.line != line {
                line = placed.zone.line;
                y = core.top_of(line);
            }
            let is_near = y < top + height && y + placed.height > top;
            hear(placed, is_near.then_some(y));
            y += placed.height;
        }
    }

    pub(super) fn place_zones(&self) {
        let is_free = self.follow_lines();
        if !is_free || self.ivars().zones.borrow().is_empty() || !self.has_room() {
            return;
        }
        let scrolled = self.ivars().parts.get();
        let scrolled = scrolled.map_or(0.0, |it| it.scroll.contentView().bounds().origin.y);
        let width = self.zone_width();
        self.each_zone(|placed, y| {
            let Some(y) = y else {
                if !placed.has_keyboard() {
                    placed.leave();
                }
                return;
            };
            let height = placed.height;
            placed.mount(self).arrange(width, Some(height));
            let frame = NSRect::new(
                NSPoint::new(0.0, y + ABOVE - scrolled),
                NSSize::new(width, height),
            );
            if let Some((_, holder)) = placed.mounted.as_ref().filter(|it| it.1.frame() != frame) {
                holder.setFrame(frame);
            }
        });
    }

    /// The colours beside them, from the beginning of the text.
    pub(super) fn zone_backs(&self) -> Vec<(f64, f64, Rgba)> {
        let mut all = Vec::new();
        self.each_zone(|placed, y| {
            if let (Some(y), Some(back)) = (y, placed.zone.back) {
                all.push((y, placed.height, back));
            }
        });
        all
    }

    pub(super) fn each_tree(&self, hear: &mut dyn FnMut(&Tree)) {
        for placed in self.ivars().zones.borrow().iter() {
            if let Some((tree, _)) = &placed.mounted {
                hear(tree);
            }
        }
    }
}
