//! A list of any length that only has views for the rows in sight.

#[cfg(target_os = "macos")]
use block2::RcBlock;
#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
#[cfg(target_os = "macos")]
use objc2::MainThreadMarker;
#[cfg(target_os = "macos")]
use objc2_app_kit::{NSScrollView, NSViewBoundsDidChangeNotification};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSNotification, NSNotificationCenter, NSPoint, NSRect, NSSize};
#[cfg(target_os = "macos")]
use std::cell::Cell;
use std::cell::RefCell;
#[cfg(target_os = "macos")]
use std::collections::HashMap;
#[cfg(target_os = "macos")]
use std::ptr::NonNull;
use std::rc::Rc;
#[cfg(target_os = "macos")]
use std::rc::Weak;

use crate::element::{Element, Handler};
#[cfg(target_os = "macos")]
use crate::tree::{Seen, Tree};
#[cfg(target_os = "macos")]
use crate::views::Pane;
#[cfg(target_os = "macos")]
use crate::zoom;

/// Rows are ready this far outside of what is in sight.
pub(crate) const READY: f64 = 240.0;
/// This close to the end counts as being there.
pub(crate) const NEAR: f64 = 24.0;
/// With less than this many screens left, more is asked for. Whoever swipes fast is past one in no time.
pub(crate) const AHEAD: f64 = 3.0;

/// Stands for the end of a list, wherever that is.
pub const END: usize = usize::MAX;

#[derive(Clone)]
pub enum RowHeight {
    /// Every row is exactly this high.
    Exactly(f64),
    /// Each row is as high as this says.
    Each(Rc<dyn Fn(usize) -> f64>),
    /// Rows are as high as they need; this is assumed of those not seen yet.
    About(f64),
    /// The same, when something can be said of each.
    Near(Rc<dyn Fn(usize) -> f64>),
}

impl RowHeight {
    /// What is thought of a row nobody has seen.
    pub(crate) fn guess(&self, at: usize) -> f64 {
        match self {
            Self::Exactly(height) | Self::About(height) => *height,
            Self::Each(height) | Self::Near(height) => height(at),
        }
    }
}

/// Where a list has been scrolled to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scrolled {
    /// Little is left before or after what is in sight, so more should come now if there is any.
    pub nears_start: bool,
    pub nears_end: bool,
    pub at_end: bool,
}

/// A row that was in sight: its key, which one it was, and how much of it was above the top. That is
/// negative when it began further down.
pub(crate) type Mark = (String, usize, f64);

/// Where a list was left.
#[derive(Clone, Debug, Default)]
pub struct Place {
    /// What was in sight, from the top.
    pub(crate) rows: Vec<Mark>,
    /// How much there is above all that is in sight.
    pub top: f64,
    pub(crate) follows: bool,
    pub(crate) revealed: Option<u64>,
}

impl Place {
    /// The row this far below the top of what is in sight, when each is `line` high.
    pub fn row_at(&self, y: f64, line: f64) -> Option<usize> {
        let (_, at, above) = self.rows.first()?;
        let rows = ((above + y) / line).floor() as isize;
        usize::try_from(*at as isize + rows).ok()
    }

    /// The index of the row currently at the top of the viewport.
    pub fn top_row(&self) -> Option<usize> {
        self.rows.first().map(|it| it.1)
    }

    /// The same for the last one that is in sight.
    pub fn last_row(&self) -> Option<usize> {
        self.rows.last().map(|it| it.1)
    }
}

/// Where a row goes that is brought into sight.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Landing {
    /// Nowhere if it is in sight already, and otherwise not far beyond.
    #[default]
    Near,
    Top,
    /// Its end goes a bit above the middle, which leaves room for what comes after it.
    Upper,
}

#[derive(Clone)]
pub struct List {
    pub count: usize,
    pub key: Rc<dyn Fn(usize) -> String>,
    /// Asked for a row whenever it comes into sight, so perhaps for the same one again and again.
    pub row: Rc<dyn Fn(usize) -> Element>,
    pub height: RowHeight,
    /// Stays at the end while more is added there, as long as the user is at the end.
    pub follow: bool,
    /// Brings a row into sight whenever the number changes, or the end for [`END`].
    pub reveal: Option<(u64, usize)>,
    pub landing: Landing,
    /// Rows are still on their way. Whatever was brought into sight stays there until they have come,
    /// unless the user goes elsewhere.
    pub loads: bool,
    pub scrolled: Option<Handler<Scrolled>>,
    /// Told of every move, for what is shown beside a row.
    pub moves: Option<Handler<()>>,
    /// Kept by whoever shows the list now and then, so that it goes on from where it was.
    pub place: Option<Rc<RefCell<Option<Place>>>>,
    /// Room before the first and after the last row.
    pub margin: f64,
    /// Rows with the same layout can share a recycled holder once off screen.
    pub reuse: Option<Rc<dyn Fn(usize) -> Option<&'static str>>>,
}

impl List {
    pub fn new(
        count: usize,
        height: RowHeight,
        key: impl Fn(usize) -> String + 'static,
        row: impl Fn(usize) -> Element + 'static,
    ) -> Self {
        Self::with_keys(count, height, Rc::new(key), row)
    }

    /// Keep the key function alive while the same rows are shown. Sharing its
    /// identity allows both hosts to reuse measured offsets across redraws.
    pub fn with_keys(
        count: usize,
        height: RowHeight,
        key: Rc<dyn Fn(usize) -> String>,
        row: impl Fn(usize) -> Element + 'static,
    ) -> Self {
        Self {
            count,
            key,
            row: Rc::new(row),
            height,
            follow: false,
            reveal: None,
            landing: Landing::Near,
            loads: false,
            scrolled: None,
            moves: None,
            place: None,
            margin: 0.0,
            reuse: None,
        }
    }

    pub(crate) fn same_geometry(&self, other: &Self) -> bool {
        self.count == other.count
            && self.margin == other.margin
            && Rc::ptr_eq(&self.key, &other.key)
            && matches!((&self.height,&other.height),
            (RowHeight::Exactly(a),RowHeight::Exactly(b)) | (RowHeight::About(a),RowHeight::About(b)) if a==b)
    }
}

/// Where rows are, given how high each is.
#[derive(Default)]
pub(crate) struct Offsets {
    /// The top of every row, and the end of the last.
    pub(crate) tops: Vec<f64>,
}

impl Offsets {
    pub(crate) fn new(margin: f64, heights: impl Iterator<Item = f64>) -> Self {
        let mut tops = vec![margin];
        for height in heights {
            tops.push(tops[tops.len() - 1] + height);
        }
        Self { tops }
    }

    pub(crate) fn end(&self) -> f64 {
        self.tops.last().copied().unwrap_or(0.0)
    }

    /// Apply newly measured row heights in order, shifting each affected boundary
    /// at most once. Scrolling a long list must never ask every row for its key.
    pub(crate) fn measure(&mut self, measurements: &[(usize, f64)]) -> bool {
        let mut shift = 0.0;
        let mut start = 0;
        let mut changed = false;
        for &(at, height) in measurements {
            if !height.is_finite() || height < 0.0 || at < start || at + 1 >= self.tops.len() {
                continue;
            }
            let diff = height - (self.tops[at + 1] - self.tops[at]);
            if diff.abs() <= 0.01 {
                continue;
            }
            if shift != 0.0 {
                for y in &mut self.tops[start..=at] {
                    *y += shift;
                }
            }
            start = at + 1;
            shift += diff;
            changed = true;
        }
        if shift != 0.0 {
            for y in &mut self.tops[start..] {
                *y += shift;
            }
        }
        changed
    }

    /// The row at a height: the last one that starts at or above it.
    pub(crate) fn at(&self, y: f64) -> usize {
        let rows = self.tops.len().saturating_sub(1);
        self.tops
            .partition_point(|top| *top <= y)
            .saturating_sub(1)
            .min(rows.saturating_sub(1))
    }
}

/// Keep the current views until the viewport approaches an edge of the prepared band.
pub(crate) fn buffered(top: f64, height: f64, from: f64, to: f64, total: f64) -> bool {
    // Don't accumulate a full batch of native views during a fast swipe.
    let spare = READY - 28.0;
    (from <= 0.0 || top - from >= spare) && (to >= total || to - top - height >= spare)
}

/// A deliberate upward gesture always detaches, even inside the near-end tolerance.
/// Measurements by themselves never reattach a reader.
pub(crate) fn follows_after_move(following: bool, previous: f64, top: f64, limit: f64) -> bool {
    if limit <= 0.0 {
        return true;
    }
    let previous = previous.clamp(0.0, limit);
    let top = top.clamp(0.0, limit);
    if top < previous - 0.1 {
        return false;
    }
    (following || top > previous + 0.1) && limit - top <= NEAR
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Why {
    /// The user moved it, down or not.
    Moved { down: bool },
    /// It says something else, or has another size.
    Changed,
}

#[cfg(target_os = "macos")]
struct Row {
    tree: Tree,
    holder: Retained<Pane>,
    /// The filling it was last described in, and the pass of it that last wanted it.
    described: u64,
    wanted: u64,
    reuse: Option<&'static str>,
}

#[cfg(target_os = "macos")]
pub struct ListState {
    main: MainThreadMarker,
    view: Retained<NSScrollView>,
    inside: Retained<Pane>,
    list: RefCell<List>,
    rows: RefCell<HashMap<String, Row>>,
    spare: RefCell<Vec<Row>>,
    heights: RefCell<HashMap<String, f64>>,
    offsets: RefCell<Offsets>,
    size: Cell<NSSize>,
    dot: Cell<Option<f64>>,
    /// What is in sight, from the top. The first of these that is still there stays where it is.
    marks: RefCell<Vec<Mark>>,
    /// It goes along with its end: the user went there, or nothing was shown yet.
    follows: Cell<bool>,
    /// Where it was left, and how far beyond its start or end the user pulls it.
    left: Cell<f64>,
    pulled: Cell<f64>,
    told: Cell<Option<Scrolled>>,
    revealed: Cell<Option<u64>>,
    filling: Cell<u64>,
    pass: Cell<u64>,
    band: Cell<Option<(f64, f64)>>,
    busy: Cell<bool>,
    observer: RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>>,
}

#[cfg(target_os = "macos")]
impl ListState {
    pub fn new(
        main: MainThreadMarker,
        view: Retained<NSScrollView>,
        inside: Retained<Pane>,
        list: List,
    ) -> Rc<Self> {
        let left = list.place.as_ref().and_then(|it| it.borrow().clone());
        let left = left.unwrap_or(Place {
            follows: true,
            ..Place::default()
        });
        let state = Rc::new(Self {
            main,
            view,
            inside,
            list: RefCell::new(list),
            rows: RefCell::default(),
            spare: RefCell::default(),
            heights: RefCell::default(),
            offsets: RefCell::default(),
            size: Cell::new(NSSize::new(0.0, 0.0)),
            dot: Cell::new(None),
            marks: RefCell::new(left.rows),
            follows: Cell::new(left.follows),
            left: Cell::new(left.top),
            pulled: Cell::new(0.0),
            told: Cell::new(None),
            revealed: Cell::new(left.revealed),
            filling: Cell::new(0),
            pass: Cell::new(0),
            band: Cell::new(None),
            busy: Cell::new(false),
            observer: RefCell::default(),
        });
        let clip = state.view.contentView();
        clip.setPostsBoundsChangedNotifications(true);
        let weak: Weak<Self> = Rc::downgrade(&state);
        let moved = RcBlock::new(move |_: NonNull<NSNotification>| {
            if let Some(state) = weak.upgrade() {
                state.moved();
            }
        });
        // SAFETY: without a queue the block runs where the note is posted, which is the main thread.
        let observer = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(NSViewBoundsDidChangeNotification),
                Some(&clip),
                None,
                &moved,
            )
        };
        state.observer.replace(Some(observer));
        state
    }

    pub fn update(&self, list: List) {
        let old = self.list.replace(list);
        if !old.same_geometry(&self.list.borrow()) {
            self.offsets.borrow_mut().tops.clear();
            // Discard holders on a new row map, not on the first keystroke
            // after scrolling. Each reuse still installs a fresh row tree.
            self.spare.borrow_mut().clear();
        }
        if old.count != self.list.borrow().count {
            // Where it is means something else now, even if it did not move.
            self.told.set(None);
        }
        self.fill(Why::Changed);
    }

    pub fn arrange(&self, size: NSSize) {
        let is_new = self.dot.replace(zoom::dot()) != zoom::dot();
        if self.size.replace(size) != size || is_new {
            self.pulled.set(0.0);
            self.fill(Why::Changed);
        }
    }

    fn top(&self) -> f64 {
        self.view.contentView().bounds().origin.y
    }

    /// How far down it can go.
    fn room(&self) -> f64 {
        (self.inside.frame().size.height - self.size.get().height).max(0.0)
    }

    fn moved(&self) {
        if !self.busy.get() {
            // The clip view also posts this notification while its frame is being
            // resized. The subsequent arrange pass owns that change of viewport.
            let visible = self.view.frame().size;
            if (visible.height - self.size.get().height).abs() > 0.5
                || (visible.width - self.size.get().width).abs() > 0.5
            {
                return;
            }
            self.revealed.set(self.list.borrow().reveal.map(|it| it.0));
            let (top, room) = (self.top(), self.room());
            let (before, now) = (self.left.get().min(room), top.clamp(0.0, room));
            self.pulled.set(top - now);
            self.follows
                .set(follows_after_move(self.follows.get(), before, now, room));
            let down = now > before + 0.1;
            self.fill(Why::Moved { down });
            let moves = self.list.borrow().moves.clone();
            if let Some(tell) = moves {
                tell(());
            }
        }
    }

    fn count_offsets(&self) {
        let list = self.list.borrow();
        let offsets = match &list.height {
            RowHeight::Exactly(height) => {
                Offsets::new(list.margin, std::iter::repeat_n(*height, list.count))
            }
            RowHeight::Each(height) => {
                Offsets::new(list.margin, (0..list.count).map(|at| height(at)))
            }
            guess @ (RowHeight::About(_) | RowHeight::Near(_)) => {
                let known = self.heights.borrow();
                let known = |at: usize| known.get(&(list.key)(at)).copied();
                let heights =
                    (0..list.count).map(|at| known(at).unwrap_or_else(|| guess.guess(at)));
                Offsets::new(list.margin, heights)
            }
        };
        self.offsets.replace(offsets);
    }

    /// Makes the rows in sight. After a change it also describes those again that are there already.
    fn fill(&self, why: Why) {
        let anew = why == Why::Changed;
        let size = self.size.get();
        if size.width < 1.0 || size.height < 1.0 || self.busy.replace(true) {
            return;
        }
        let list = self.list.borrow().clone();
        if self.offsets.borrow().tops.len() != list.count + 1 {
            self.count_offsets();
        }
        if anew {
            self.band.set(None);
        }
        // While the user moves it, it goes nowhere by itself.
        let mut stay = anew && list.follow && self.follows.get();
        let reveal = list.reveal.filter(|it| self.revealed.get() != Some(it.0));
        // The row at the top of what is in sight stays where it is, whatever others turn out to be.
        let mut top = self.top() - self.pulled.get();
        let known = if anew {
            self.marks
                .borrow()
                .iter()
                .find_map(|(key, at, within)| Some((place(&list, key, *at)?, *within)))
        } else {
            None
        };
        let (mut anchor, mut within) = known.unwrap_or_else(|| {
            let offsets = self.offsets.borrow();
            let at = offsets.at(top);
            (at, top - offsets.tops.get(at).copied().unwrap_or(0.0))
        });
        if known.is_some() {
            // Others can have come before it.
            top = self.offsets.borrow().tops[anchor] + within;
        }
        stay |= reveal.is_some_and(|it| it.1 == END);
        if reveal.is_some() {
            self.pulled.set(0.0);
        }
        if let Some((_, row)) = reveal.filter(|it| it.1 < list.count) {
            let offsets = self.offsets.borrow();
            let (start, end) = (offsets.tops[row], offsets.tops[row + 1]);
            let is_out = start < top || end > top + size.height;
            match list.landing {
                Landing::Top => (stay, anchor, within) = (false, row, 0.0),
                Landing::Upper => {
                    let upper = (end - start) - size.height * 0.4;
                    (stay, anchor, within) = (false, row, upper);
                }
                Landing::Near if is_out => {
                    (stay, anchor) = (false, row);
                    // Shown in the middle, unless it is close by already.
                    within = if start < top {
                        0.0
                    } else {
                        (end - start) - size.height
                    };
                    if (start - top).abs() > 2.0 * size.height {
                        within = -(size.height / 3.0);
                    }
                }
                Landing::Near => {}
            }
        }
        if !list.loads {
            self.revealed.set(list.reveal.map(|it| it.0));
        }
        let prepared = !anew
            && reveal.is_none()
            && self.band.get().is_some_and(|(from, to)| {
                buffered(
                    top,
                    size.height,
                    from,
                    to,
                    self.offsets.borrow().end() + list.margin,
                )
            });
        if !prepared {
            self.filling.set(self.filling.get() + 1);
            // Rows turn out higher or lower than thought, which can bring others into sight.
            for _ in 0..6 {
                self.pass.set(self.pass.get() + 1);
                let end = self.offsets.borrow().end() + list.margin;
                let height = end.max(size.height);
                let frame_size = NSSize::new(size.width, height);
                if self.inside.frame().size != frame_size {
                    self.inside.setFrameSize(frame_size);
                }
                top = if stay {
                    height - size.height
                } else {
                    let start = self
                        .offsets
                        .borrow()
                        .tops
                        .get(anchor)
                        .copied()
                        .unwrap_or(0.0);
                    (start + within).clamp(0.0, height - size.height)
                };
                let changed = self.make(
                    &list,
                    top - READY,
                    top + size.height + READY,
                    size.width,
                    anew,
                );
                if !changed {
                    self.band
                        .set(Some((top - READY, top + size.height + READY)));
                    break;
                }
                self.band.set(None);
            }
            let clip = self.view.contentView();
            let goes_to = top + self.pulled.get();
            if (clip.bounds().origin.y - goes_to).abs() > 0.5 {
                clip.scrollToPoint(NSPoint::new(0.0, goes_to));
                self.view.reflectScrolledClipView(&clip);
            }
            let pass = self.pass.get();
            let mut rows = self.rows.borrow_mut();
            let mut spare = self.spare.borrow_mut();
            for (_, row) in rows.extract_if(|_, row| row.wanted != pass) {
                row.holder.removeFromSuperview();
                if !anew && row.reuse.is_some() && spare.len() < 16 && row.tree.reusable() {
                    spare.push(row);
                }
            }
        }
        {
            let offsets = self.offsets.borrow();
            let shown = (offsets.at(top)..list.count)
                .take_while(|at| offsets.tops[*at] < top + size.height)
                .map(|at| ((list.key)(at), at, top - offsets.tops[at]));
            let mut marks = self.marks.borrow_mut();
            marks.clear();
            marks.extend(shown);
        }
        let end = self.offsets.borrow().end() + list.margin;
        let past = end - top - size.height;
        self.left.set(top);
        let comes = why == Why::Moved { down: true } || reveal.is_some() || end <= size.height;
        let follows = self.follows.get() || comes;
        self.follows.set(stay || follows && past <= NEAR);
        let now = Scrolled {
            nears_start: top <= AHEAD * size.height,
            nears_end: past <= AHEAD * size.height,
            at_end: past <= 0.5 || past <= NEAR && (!list.follow || self.follows.get()),
        };
        if let Some(place) = &list.place {
            place.replace(Some(Place {
                rows: self.marks.borrow().clone(),
                top,
                follows: self.follows.get(),
                revealed: self.revealed.get(),
            }));
        }
        self.busy.set(false);
        if self.told.replace(Some(now)) != Some(now) {
            if let Some(tell) = &list.scrolled {
                tell(now);
            }
        }
    }

    /// Makes the rows between two heights. True when one is not as high as was thought.
    fn make(&self, list: &List, from: f64, to: f64, width: f64, anew: bool) -> bool {
        let (first, last) = {
            let offsets = self.offsets.borrow();
            (offsets.at(from.max(0.0)), offsets.at(to.max(0.0)))
        };
        let mut measured = Vec::new();
        for at in first..=last {
            if at >= list.count {
                break;
            }
            let key = (list.key)(at);
            let filling = self.filling.get();
            let mut rows = self.rows.borrow_mut();
            let known = rows.contains_key(&key);
            let reuse = list.reuse.as_ref().and_then(|kind| kind(at));
            let row = rows.entry(key.clone()).or_insert_with(|| {
                if reuse.is_some() {
                    let mut spare = self.spare.borrow_mut();
                    if let Some(slot) = spare.iter().rposition(|r| r.reuse == reuse) {
                        let reused = spare.swap_remove(slot);
                        self.inside.addSubview(&reused.holder);
                        return reused;
                    }
                }
                let holder = Pane::new(self.main);
                let inner = Retained::into_super(holder.clone());
                self.inside.addSubview(&holder);
                Row {
                    tree: Tree::new(
                        crate::platform::MainThread::from_marker(self.main),
                        crate::platform::View::from_ns(inner),
                    ),
                    holder,
                    described: 0,
                    wanted: 0,
                    reuse,
                }
            });
            row.reuse = reuse;
            if !known || (anew && row.described != filling) {
                row.tree.show((list.row)(at));
                row.described = filling;
            }
            row.wanted = self.pass.get();
            let height = match &list.height {
                RowHeight::Exactly(height) => row.tree.arrange(width, Some(*height)).max(*height),
                RowHeight::Each(height) => {
                    let height = height(at);
                    row.tree.arrange(width, Some(height)).max(height)
                }
                RowHeight::About(_) | RowHeight::Near(_) => {
                    let height = row.tree.arrange(width, None);
                    let before = self.heights.borrow_mut().insert(key, height);
                    if before != Some(height) {
                        measured.push((at, height));
                    }
                    height
                }
            };
            let top = self.offsets.borrow().tops[at];
            let (start, end) = (zoom::edge(top), zoom::edge(top + height));
            let frame = NSRect::new(NSPoint::new(0.0, start), NSSize::new(width, end - start));
            if row.holder.frame() != frame {
                row.holder.setFrame(frame);
            }
        }
        self.offsets.borrow_mut().measure(&measured)
    }

    pub fn about(&self) -> String {
        format!("{} rows", self.list.borrow().count)
    }

    pub fn see(&self, depth: usize, all: &mut Vec<Seen>) {
        for row in self.in_order() {
            let rows = self.rows.borrow();
            for mut seen in rows[&row].tree.see() {
                seen.depth += depth;
                all.push(seen);
            }
        }
    }

    /// The rows there are, from top to bottom.
    pub fn each(&self, hear: &mut dyn FnMut(&Tree)) {
        for key in self.in_order() {
            hear(&self.rows.borrow()[&key].tree);
        }
    }

    fn in_order(&self) -> Vec<String> {
        let rows = self.rows.borrow();
        let mut all: Vec<(f64, String)> = rows
            .iter()
            .map(|(key, row)| (row.holder.frame().origin.y, key.clone()))
            .collect();
        all.sort_by(|a, b| a.0.total_cmp(&b.0));
        all.into_iter().map(|it| it.1).collect()
    }
}

/// Where the row of a key is now, looked for from where it was.
pub(crate) fn place(list: &List, key: &str, was: usize) -> Option<usize> {
    let is = |at: &usize| (list.key)(*at) == key;
    let same = Some(was).filter(|at| *at < list.count && is(at));
    same.or_else(|| (0..list.count).find(is))
}

#[cfg(target_os = "macos")]
impl Drop for ListState {
    fn drop(&mut self) {
        self.rows.borrow_mut().clear();
        self.view.setDocumentView(None);
        if let Some(observer) = self.observer.take() {
            // SAFETY: this is the observer the center handed out.
            unsafe { NSNotificationCenter::defaultCenter().removeObserver(observer.as_ref()) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_bounds_can_only_be_reused_with_the_same_immutable_keys() {
        let keys: Rc<dyn Fn(usize) -> String> = Rc::new(|i| format!("a{i}"));
        let mut left = List::with_keys(3, RowHeight::About(36.0), keys.clone(), |_| {
            crate::element::space()
        });
        let right = List::with_keys(3, RowHeight::About(36.0), keys, |_| crate::element::space());
        assert!(left.same_geometry(&right));
        left.margin = 4.0;
        assert!(!left.same_geometry(&right));
        left.margin = 0.0;
        left.key = Rc::new(|i| format!("b{i}"));
        assert!(!left.same_geometry(&right));
    }

    #[test]
    fn measuring_a_band_matches_a_full_recount_without_revisiting_keys() {
        let mut offsets = Offsets::new(13.0, std::iter::repeat_n(46.0, 10000));
        let mut heights = vec![46.0; 10000];
        let updates = [
            (0, 32.0),
            (1, 60.0),
            (3, 46.0),
            (181, 19.5),
            (304, 0.0),
            (9999, 24.0),
        ];
        for &(i, h) in &updates {
            heights[i] = h;
        }
        assert!(offsets.measure(&updates));
        assert_eq!(offsets.tops, Offsets::new(13.0, heights.into_iter()).tops);
        assert!(!offsets.measure(&updates));
        assert!(!offsets.measure(&[(20000, 11.0), (20, f64::NAN)]));
        assert!(buffered(20.0, 460.0, -80.0, 700.0, 1000.0));
        assert!(!buffered(190.0, 460.0, -80.0, 700.0, 1000.0));
    }

    #[test]
    fn reading_near_the_end_detaches_until_scrolling_down_again() {
        assert!(!follows_after_move(true, 100.0, 99.0, 100.0));
        assert!(!follows_after_move(false, 99.0, 99.0, 100.0));
        assert!(!follows_after_move(false, 99.0, 120.0, 200.0));
        assert!(follows_after_move(false, 120.0, 199.0, 200.0));
        assert!(follows_after_move(true, 100.0, 110.0, 100.0));
        assert!(follows_after_move(false, 0.0, 0.0, 0.0));
    }

    #[test]
    fn finds_rows_by_height() {
        let offsets = Offsets::new(5.0, [10.0, 20.0, 30.0].into_iter());
        assert_eq!(offsets.end(), 65.0);
        for (y, row) in [
            (0.0, 0),
            (5.0, 0),
            (14.9, 0),
            (15.0, 1),
            (35.0, 2),
            (64.0, 2),
            (900.0, 2),
        ] {
            assert_eq!(offsets.at(y), row, "{y}");
        }
        assert_eq!(Offsets::new(0.0, std::iter::empty()).at(3.0), 0);
        let place = |at, above| Place {
            rows: vec![("x".into(), at, above)],
            ..Place::default()
        };
        // There is room of 4 before the first one.
        assert_eq!(place(0, -4.0).row_at(3.0, 10.0), None);
        assert_eq!(place(0, -4.0).row_at(5.0, 10.0), Some(0));
        assert_eq!(place(7, 6.0).row_at(3.0, 10.0), Some(7));
        assert_eq!(place(7, 6.0).row_at(25.0, 10.0), Some(10));
        assert_eq!(Place::default().row_at(5.0, 10.0), None);
    }
}
