//! An editor for code. The system's text view does the writing, selecting and undoing. What is in here
//! gives lines their numbers, colours and height, and knows a few more keys. Colours are only looked up
//! for what is drawn, so a large file takes little more than its text.

pub(crate) mod between;
pub(crate) mod carets;
#[cfg(target_os = "macos")]
mod core;
pub(crate) mod folds;
#[cfg(target_os = "macos")]
mod minimap;
#[cfg(target_os = "macos")]
mod numbers;
pub(crate) mod pair;
pub mod scan;
pub(crate) mod sticky;
#[cfg(target_os = "macos")]
mod text;
pub(crate) mod vim;
pub(crate) mod zones;

#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
#[cfg(target_os = "macos")]
use objc2::{define_class, msg_send, AnyThread, DefinedClass, MainThreadOnly, Message};
#[cfg(target_os = "macos")]
use objc2_app_kit::*;
#[cfg(target_os = "macos")]
use objc2_foundation::*;
#[cfg(target_os = "macos")]
use std::cell::{Cell, RefCell};
use std::ops::Range;
#[cfg(target_os = "macos")]
use std::ptr::NonNull;
use std::rc::Rc;

pub use self::between::{Between, Tint};
#[cfg(target_os = "macos")]
use self::carets::{Caret, Carets};
#[cfg(target_os = "macos")]
use self::core::{range, Attributes, Core, Layout, Painter, ENDLESS};
#[cfg(target_os = "macos")]
use self::folds::Folds;
#[cfg(target_os = "macos")]
use self::minimap::{Minimap, MinimapIvars};
#[cfg(target_os = "macos")]
use self::numbers::{Numbers, NumbersIvars};
pub use self::pair::Run;
#[cfg(target_os = "macos")]
use self::sticky::{Sticky, StickyIvars};
#[cfg(target_os = "macos")]
use self::text::CodeText;
pub use self::vim::{Mode as VimMode, State as VimState};
pub use self::zones::{shown, Height, Zone};
#[cfg(target_os = "macos")]
use crate::code::Reader;
use crate::ink::Ink;
#[cfg(target_os = "macos")]
use crate::ink::Shade;
#[cfg(target_os = "macos")]
use crate::native::Native;
#[cfg(target_os = "macos")]
use crate::platform::{MainThread, View};
use crate::theme::Rgba;
#[cfg(target_os = "macos")]
use crate::tree::Tree;
#[cfg(target_os = "macos")]
use crate::typing;

#[cfg(target_os = "windows")]
pub use crate::win::editor::Editor;

/// Room beside the numbers, and before the text.
pub(crate) const BESIDE: f64 = 14.0;
pub(crate) const BEFORE: f64 = 10.0;
/// Room for fold chevrons beside line numbers.
pub(crate) const FOLD_W: f64 = 14.0;
/// Room above the first line and below the last.
pub(crate) const ABOVE: f64 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub place: Range<usize>,
    pub severity: Severity,
    pub message: String,
}

/// What happened to a line since the last commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Added,
    Changed,
    /// Something was taken out right above it.
    Removed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub font: String,
    pub size: f64,
    /// Line height multiplier (0.0 uses 1.55).
    pub line_height: f64,
    /// Font weight (100..=900, 0 uses 400).
    pub weight: u16,
    pub ink: Ink,
    /// Long lines go on in the next one.
    pub wraps: bool,
    pub minimap: bool,
    pub sticky: bool,
    pub folds: bool,
    pub guides: bool,
    pub ambiguous: bool,
    pub vim: bool,
    pub text: Rgba,
    pub background: Rgba,
    pub numbers: Rgba,
    /// Behind the line the caret is in, behind what was found, and behind the one of these that is shown.
    pub line: Rgba,
    pub found: Rgba,
    pub here: Rgba,
    pub added: Rgba,
    pub changed: Rgba,
    pub removed: Rgba,
    pub warning: Rgba,
    pub error: Rgba,
    pub accent: Rgba,
    pub border: Rgba,
}

/// A place in a text as people and programs name it: both count from one, in UTF-16 units.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Spot {
    pub line: usize,
    pub column: usize,
    /// How much is selected from there on.
    pub length: usize,
}

/// Where somebody was in a text, to come back to it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stay {
    pub(crate) selected: (usize, usize),
    pub(crate) top: f64,
}

type SpotFn = Rc<dyn Fn(usize, f64, f64)>;
type HoverHandler = Rc<dyn Fn(Option<usize>)>;
type CompleteHandler = Rc<dyn Fn(bool)>;

/// What the owner of an editor wants to hear.
#[derive(Clone, Default)]
pub struct Listener {
    pub changed: Option<Rc<dyn Fn()>>,
    /// The keyboard came, or went.
    pub focused: Option<Rc<dyn Fn(bool)>>,
    /// The caret is in another place.
    pub moved: Option<Rc<dyn Fn()>>,
    /// A click with the other button, from the editor's top left corner.
    pub menu: Option<Rc<dyn Fn(f64, f64)>>,
    /// Somebody picked lines by their numbers: the first, and the last of them.
    pub number: Option<Rc<dyn Fn(usize, usize)>>,
    /// A click with the other button on the number of a line, and where that was.
    pub beside: Option<SpotFn>,
    /// Lines that were left out had to be shown, this one among them.
    pub opened: Option<Rc<dyn Fn(usize)>>,
    /// Pointer rested at a UTF-16 unit (with editor-relative x, y for popovers).
    pub hover: Option<SpotFn>,
    /// Command+Click at a UTF-16 unit.
    pub follow: Option<Rc<dyn Fn(usize)>>,
    /// Command+Hover over a UTF-16 unit (None when leaving or releasing Command).
    pub command_hover: Option<HoverHandler>,
    /// Completion requested (`true` = explicit Ctrl+Space / Option+Esc).
    pub complete: Option<CompleteHandler>,
    /// Vim mode / status changed.
    pub vim: Option<Rc<dyn Fn(VimState)>>,
    /// Save requested from Vim `:w`.
    pub save: Option<Rc<dyn Fn()>>,
    /// Close requested from Vim `:q`.
    pub close: Option<Rc<dyn Fn()>>,
}

#[cfg(target_os = "macos")]
fn ns_weight(weight: u16) -> NSFontWeight {
    // SAFETY: constant weights defined by AppKit.
    unsafe {
        match weight {
            1..=199 => NSFontWeightUltraLight,
            200..=299 => NSFontWeightThin,
            300..=349 => NSFontWeightLight,
            450..=549 => NSFontWeightMedium,
            550..=649 => NSFontWeightSemibold,
            650..=749 => NSFontWeightBold,
            750..=849 => NSFontWeightHeavy,
            850..=1000 => NSFontWeightBlack,
            _ => NSFontWeightRegular,
        }
    }
}

/// A font by its name, or the system's own for code.
#[cfg(target_os = "macos")]
fn font(name: &str, size: f64, weight: u16) -> Retained<NSFont> {
    let named =
        (!name.is_empty()).then(|| NSFont::fontWithName_size(&NSString::from_str(name), size));
    named
        .flatten()
        .unwrap_or_else(|| NSFont::monospacedSystemFontOfSize_weight(size, ns_weight(weight)))
}

/// Only what changes nothing about how much room letters take.
#[cfg(target_os = "macos")]
#[allow(
    deprecated,
    reason = "slanted letters are only gone from the other kind of text view"
)]
fn attributes(shade: Shade) -> Retained<Attributes> {
    let mut names: Vec<&NSString> = Vec::new();
    let mut values: Vec<Retained<AnyObject>> = Vec::new();
    let number = |it: f64| Retained::into_super(Retained::into_super(NSNumber::new_f64(it)));
    let line = NSUnderlineStyle::Single.0 as f64;
    // SAFETY: constant strings AppKit defines.
    let keys = unsafe {
        [
            (shade.underline, NSUnderlineStyleAttributeName, line),
            (shade.strike, NSStrikethroughStyleAttributeName, line),
            (shade.italic, NSObliquenessAttributeName, 0.18),
            (shade.bold, NSStrokeWidthAttributeName, -3.5),
        ]
    };
    if let Some(color) = shade.color {
        // SAFETY: as above.
        names.push(unsafe { NSForegroundColorAttributeName });
        values.push(Retained::into_super(Retained::into_super(color.color())));
    }
    for (_, name, value) in keys.into_iter().filter(|it| it.0) {
        names.push(name);
        values.push(Retained::into_super(number(value)));
    }
    NSDictionary::from_retained_objects(&names, &values)
}

#[cfg(target_os = "macos")]
struct Parts {
    text: Retained<CodeText>,
    scroll: Retained<NSScrollView>,
    numbers: Retained<Numbers>,
    minimap: Retained<Minimap>,
    sticky: Retained<Sticky>,
    /// They are not kept by those they work for.
    _painter: Retained<Painter>,
    observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

#[cfg(target_os = "macos")]
pub struct EditorIvars {
    core: Rc<Core>,
    parts: std::cell::OnceCell<Parts>,
    /// Where to go once there is room to show it.
    wanted: Cell<Option<Wanted>>,
    /// What stands between the lines, from top to bottom.
    zones: RefCell<Vec<zones::Placed>>,
    /// The text beside this one, and that it is the one that moves right now.
    pair: RefCell<Option<pair::Pair>>,
    led: Cell<bool>,
    /// The wheel was turned over something between the lines.
    turning: Cell<bool>,
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy)]
enum Wanted {
    Spot(Spot),
    Stay(Stay),
}

#[cfg(target_os = "macos")]
define_class!(
    /// The numbers, and the text beside them.
    // SAFETY: NSView has no subclassing requirements, and this adds no Drop.
    #[unsafe(super(NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = EditorIvars]
    pub struct EditorView;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for EditorView {}

    impl EditorView {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }

        #[unsafe(method(setFrameSize:))]
        fn resized(&self, size: NSSize) {
            // SAFETY: the superclass takes the same size.
            unsafe {
                let _: () = msg_send![super(self), setFrameSize: size];
            }
            self.arrange();
        }

        /// What stands between the lines leaves the wheel to the text.
        #[unsafe(method(scrollWheel:))]
        fn turned(&self, event: &NSEvent) {
            let scroll = self.ivars().parts.get().map(|it| it.scroll.clone());
            if let Some(scroll) = scroll.filter(|_| !self.ivars().turning.replace(true)) {
                scroll.scrollWheel(event);
                self.ivars().turning.set(false);
            }
        }

        #[unsafe(method(wantsUpdateLayer))]
        fn wants_update_layer(&self) -> bool {
            true
        }

        #[unsafe(method(updateLayer))]
        fn update_layer(&self) {
            if let Some(layer) = self.layer() {
                let color = self.ivars().core.look.borrow().background;
                layer.setBackgroundColor(Some(&color.layer_color()));
            }
        }
    }
);

#[cfg(target_os = "macos")]
impl EditorView {
    pub(super) fn redraw_all(&self) {
        if let Some(parts) = self.ivars().parts.get() {
            parts.numbers.setNeedsDisplay(true);
            parts.minimap.setNeedsDisplay(true);
            parts.sticky.setNeedsDisplay(true);
            parts.text.setNeedsDisplay(true);
        }
    }

    pub(super) fn redraw_numbers(&self) {
        if let Some(parts) = self.ivars().parts.get() {
            parts.numbers.setNeedsDisplay(true);
            parts.minimap.setNeedsDisplay(true);
            // More lines can need more room for their numbers.
            if (parts.numbers.frame().size.width - self.numbers_width()).abs() > 0.5 {
                self.arrange();
            }
            self.place_zones();
        }
    }

    /// The text was moved, and with it goes everything beside it.
    fn scrolled(&self) {
        if let Some(parts) = self.ivars().parts.get() {
            parts.numbers.setNeedsDisplay(true);
            parts.minimap.setNeedsDisplay(true);
            let clip = parts.scroll.contentView().bounds();
            let nw = self.numbers_width();
            let mw = if self.minimap_shown() {
                minimap::WIDTH
            } else {
                0.0
            };
            let sh = parts.sticky.update(clip.origin.y, clip.origin.x, nw);
            let sw = (self.bounds().size.width - mw).max(0.0);
            parts
                .sticky
                .setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(sw, sh)));
            parts.sticky.setHidden(sh <= 0.0);
        }
        self.place_zones();
        self.take_along();
    }

    fn minimap_shown(&self) -> bool {
        let look = self.ivars().core.look.borrow();
        look.minimap && self.bounds().size.width > self.numbers_width() + minimap::WIDTH + 120.0
    }

    pub(super) fn jump_to_line(&self, line: usize) {
        let ivars = self.ivars();
        let Some(parts) = ivars.parts.get() else {
            return;
        };
        let core = &ivars.core;
        let line = line.min(core.lines.borrow().count().saturating_sub(1));
        self.uncover(line);
        let start = core.lines.borrow().start(line);
        parts.text.put_caret(start);
        let y = (core.frame(line).origin.y).max(0.0);
        let clip = parts.scroll.contentView();
        let most = (parts.text.frame().size.height - clip.bounds().size.height).max(0.0);
        clip.scrollToPoint(NSPoint::new(0.0, y.clamp(0.0, most)));
        parts.scroll.reflectScrolledClipView(&clip);
        if let Some(window) = parts.text.window() {
            window.makeFirstResponder(Some(&parts.text));
        }
    }

    /// The first line in sight, and how far it is below the top.
    fn anchor(&self) -> Option<(usize, f64)> {
        let ivars = self.ivars();
        let parts = ivars.parts.get().filter(|_| self.has_room())?;
        let clip = parts.scroll.contentView().bounds();
        let top = clip.origin.y - ABOVE;
        if top <= 0.0 {
            return None;
        }
        let between = ivars.core.between.borrow();
        let mut lines = ivars.core.lines_in(top, clip.size.height);
        let y = |line: usize| ivars.core.frame(line).origin.y - top;
        let line = lines.find(|it| !between.is_hidden(*it) && y(*it) >= 0.0)?;
        Some((line, y(line)))
    }

    /// Moves the text so that this line is where it was.
    fn come_to(&self, (line, below): (usize, f64)) {
        let ivars = self.ivars();
        let Some(parts) = ivars.parts.get() else {
            return;
        };
        let between = ivars.core.between.borrow();
        let line = between.gap(line).map_or(line, |it| it.end);
        let y = ivars.core.frame(line).origin.y + ABOVE - below;
        let clip = parts.scroll.contentView();
        let most = (parts.text.frame().size.height - clip.bounds().size.height).max(0.0);
        let at = NSPoint::new(clip.bounds().origin.x, y.clamp(0.0, most));
        drop(between);
        clip.scrollToPoint(at);
        parts.scroll.reflectScrolledClipView(&clip);
    }

    /// Shows lines again that were left out, as somebody has to see this one.
    fn uncover(&self, line: usize) {
        let core = &self.ivars().core;
        let had_user_fold = core
            .folds
            .borrow()
            .closed
            .iter()
            .any(|it| it.contains(&line));
        if had_user_fold {
            core.folds
                .borrow_mut()
                .closed
                .retain(|it| !it.contains(&line));
            self.settle_folds();
            return;
        }
        let gap = core.between.borrow().gap(line);
        let Some(gap) = gap else { return };
        core.folds.borrow_mut().given.retain(|it| *it != gap);
        core.between.borrow_mut().hidden.retain(|it| *it != gap);
        core.show_anew(&gap);
        let opened = core.listener.borrow().opened.clone();
        if let Some(opened) = opened {
            opened(line);
        }
    }

    fn fold_strip_width(&self) -> f64 {
        let core = &self.ivars().core;
        if core.look.borrow().folds && !core.folds.borrow().off {
            FOLD_W
        } else {
            0.0
        }
    }

    fn numbers_width(&self) -> f64 {
        let core = &self.ivars().core;
        let digits = core.lines.borrow().count().to_string().len().max(3);
        let look = core.look.borrow();
        let wide = font(&look.font, (look.size * 0.92).max(9.0), 400)
            .maximumAdvancement()
            .width;
        (digits as f64 * wide).ceil() + BEFORE + BESIDE + self.fold_strip_width()
    }

    fn arrange(&self) {
        let ivars = self.ivars();
        let Some(parts) = ivars.parts.get() else {
            return;
        };
        let size = self.bounds().size;
        let width = self.numbers_width().min(size.width);
        let mw = if self.minimap_shown() {
            minimap::WIDTH
        } else {
            0.0
        };
        let place =
            |x: f64, width: f64| NSRect::new(NSPoint::new(x, 0.0), NSSize::new(width, size.height));
        parts.numbers.setFrame(place(0.0, width));
        parts
            .scroll
            .setFrame(place(width, (size.width - width - mw).max(0.0)));
        parts
            .minimap
            .setFrame(place((size.width - mw).max(0.0), mw));
        parts.minimap.setHidden(mw <= 0.0);
        let clip = parts.scroll.contentView().bounds();
        let sh = parts.sticky.update(clip.origin.y, clip.origin.x, width);
        parts.sticky.setFrame(NSRect::new(
            NSPoint::ZERO,
            NSSize::new((size.width - mw).max(0.0), sh),
        ));
        parts.sticky.setHidden(sh <= 0.0);
        let room = parts.scroll.contentSize();
        parts.text.setMinSize(NSSize::new(0.0, room.height));
        if ivars.core.look.borrow().wraps && parts.text.frame().size.width != room.width {
            let height = parts.text.frame().size.height.max(room.height);
            parts.text.setFrameSize(NSSize::new(room.width, height));
        }
        parts.numbers.setNeedsDisplay(true);
        parts.minimap.setNeedsDisplay(true);
        if size.width > 1.0 && size.height > 1.0 {
            if self.measure_zones() {
                self.settle_room(None);
            }
            self.align();
            self.place_zones();
            match ivars.wanted.take() {
                Some(Wanted::Spot(spot)) => self.go_to(spot),
                Some(Wanted::Stay(stay)) => self.come_back(stay),
                None => {}
            }
        }
    }

    fn has_room(&self) -> bool {
        let size = self.bounds().size;
        size.width > 1.0 && size.height > 1.0
    }

    fn go_to(&self, spot: Spot) {
        let ivars = self.ivars();
        let Some(parts) = ivars.parts.get().filter(|_| self.has_room()) else {
            return ivars.wanted.set(Some(Wanted::Spot(spot)));
        };
        let core = &ivars.core;
        let (start, end) = {
            let lines = core.lines.borrow();
            let line = spot.line.clamp(1, lines.count()) - 1;
            (lines.start(line), lines.end(line))
        };
        let at = (start + spot.column.max(1) - 1).min(end);
        let length = spot.length.min(core.length() - at);
        self.show(parts, NSRange::new(at, length));
    }

    /// Selects a part, and brings it into the middle when it is out of sight.
    fn show(&self, parts: &Parts, selected: NSRange) {
        let core = &self.ivars().core;
        let line = core.lines.borrow().at(selected.location);
        self.uncover(line);
        core.layout.ensureLayoutForCharacterRange(selected);
        parts.text.setSelectedRange(selected);
        let own = core.frame(line);
        let clip = parts.scroll.contentView();
        let (top, height) = (clip.bounds().origin.y, clip.bounds().size.height);
        let y = own.origin.y + ABOVE;
        if y < top || y + own.size.height > top + height {
            let most = (parts.text.frame().size.height - height).max(0.0);
            let top = (y - height / 2.0).clamp(0.0, most);
            clip.scrollToPoint(NSPoint::new(0.0, top));
            parts.scroll.reflectScrolledClipView(&clip);
        }
        // Sideways it goes no further than it must.
        parts.text.scrollRangeToVisible(selected);
        parts.numbers.setNeedsDisplay(true);
    }

    fn come_back(&self, stay: Stay) {
        let ivars = self.ivars();
        let Some(parts) = ivars.parts.get().filter(|_| self.has_room()) else {
            return ivars.wanted.set(Some(Wanted::Stay(stay)));
        };
        let length = ivars.core.length();
        let at = stay.selected.0.min(length);
        let selected = NSRange::new(at, stay.selected.1.min(length - at));
        parts.text.setSelectedRange(selected);
        // As far down as it goes, the text has to know how high it is.
        let shown = NSRect::new(
            NSPoint::new(0.0, stay.top),
            NSSize::new(1.0, self.bounds().size.height),
        );
        ivars
            .core
            .layout
            .ensureLayoutForBoundingRect_inTextContainer(shown, &ivars.core.container);
        let clip = parts.scroll.contentView();
        let most = (parts.text.frame().size.height - clip.bounds().size.height).max(0.0);
        clip.scrollToPoint(NSPoint::new(0.0, stay.top.clamp(0.0, most)));
        parts.scroll.reflectScrolledClipView(&clip);
    }
}

#[cfg(target_os = "macos")]
impl Drop for EditorIvars {
    fn drop(&mut self) {
        if let Some(parts) = self.parts.get() {
            // SAFETY: this is the observer the center handed out.
            unsafe {
                NSNotificationCenter::defaultCenter().removeObserver(parts.observer.as_ref());
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub struct Editor(Retained<EditorView>);

#[cfg(target_os = "macos")]
impl Editor {
    pub fn new(main: MainThread, look: Look, listener: Listener) -> Rc<Self> {
        let main = main.marker();
        let storage = NSTextStorage::new();
        let layout = Layout::new();
        layout.setAllowsNonContiguousLayout(true);
        layout.setUsesFontLeading(false);
        let container = NSTextContainer::initWithContainerSize(
            NSTextContainer::alloc(),
            NSSize::new(ENDLESS, ENDLESS),
        );
        container.setLineFragmentPadding(0.0);
        layout.addTextContainer(&container);
        storage.addLayoutManager(&layout);
        let core = Rc::new(Core {
            storage,
            layout,
            container,
            undo: NSUndoManager::new(main),
            lines: RefCell::default(),
            reader: RefCell::new(Reader::of("")),
            late: Cell::new(None),
            look: RefCell::new(look.clone()),
            colors: RefCell::default(),
            read: RefCell::new((usize::MAX, Vec::new())),
            line: Cell::new((18.0, 13.0)),
            found: RefCell::default(),
            here: Cell::new(None),
            marks: RefCell::default(),
            listener: RefCell::new(listener),
            step: RefCell::new("    ".into()),
            caret: Cell::new(0),
            between: RefCell::default(),
            room: RefCell::default(),
            moves: RefCell::default(),
            picks: Cell::new(false),
            quiet: Cell::new(false),
            sideways: Cell::new(false),
            folds: RefCell::new(Folds::default()),
            regions: RefCell::new(None),
            carets: RefCell::new(Carets::default()),
            col_drag: Cell::new(None),
            closers: RefCell::new(Vec::new()),
            same: RefCell::new(Vec::new()),
            pair: Cell::new(None),
            problems: RefCell::new(Vec::new()),
            aside: RefCell::new(None),
            link: RefCell::new(None),
            vim: RefCell::new(vim::Vim::default()),
            hover_unit: Cell::new(None),
            hover_armed: Cell::new(false),
        });
        core.layout.belongs_to(&core);
        let frame = NSRect::new(NSPoint::ZERO, NSSize::new(200.0, 100.0));
        let painter = Painter::alloc().set_ivars(Rc::clone(&core));
        // SAFETY: NSObject's initializer.
        let painter: Retained<Painter> = unsafe { msg_send![super(painter), init] };
        core.storage
            .setDelegate(Some(ProtocolObject::from_ref(&*painter)));
        core.layout
            .setDelegate(Some(ProtocolObject::from_ref(&*painter)));
        let text = CodeText::alloc(main).set_ivars(Rc::clone(&core));
        // SAFETY: NSTextView's initializer for a container that is laid out already.
        let text: Retained<CodeText> = unsafe {
            msg_send![super(text), initWithFrame: frame, textContainer: &*core.container]
        };
        text.setDrawsBackground(false);
        text.setRichText(false);
        text.setAllowsUndo(true);
        text.setUsesFontPanel(false);
        text.setAutomaticQuoteSubstitutionEnabled(false);
        text.setAutomaticDashSubstitutionEnabled(false);
        text.setAutomaticTextReplacementEnabled(false);
        text.setAutomaticSpellingCorrectionEnabled(false);
        text.setAutomaticLinkDetectionEnabled(false);
        text.setAutomaticDataDetectionEnabled(false);
        text.setAutomaticTextCompletionEnabled(false);
        text.setContinuousSpellCheckingEnabled(false);
        text.setGrammarCheckingEnabled(false);
        text.setSmartInsertDeleteEnabled(false);
        text.setTextContainerInset(NSSize::new(0.0, ABOVE));
        text.setVerticallyResizable(true);
        text.setMaxSize(NSSize::new(ENDLESS, ENDLESS));
        // Files dropped on it are for whoever shows the editor.
        text.unregisterDraggedTypes();
        let scroll = NSScrollView::new(main);
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        scroll.setAutomaticallyAdjustsContentInsets(false);
        scroll.setDocumentView(Some(&text));
        let numbers = Numbers::alloc(main).set_ivars(NumbersIvars {
            core: Rc::clone(&core),
            hovered: Cell::new(None),
            hovered_gutter: Cell::new(false),
            picking: Cell::new(None),
        });
        // SAFETY: NSView's initializer.
        let numbers: Retained<Numbers> = unsafe { msg_send![super(numbers), initWithFrame: frame] };
        numbers.setClipsToBounds(true);
        let minimap = Minimap::alloc(main).set_ivars(MinimapIvars {
            core: Rc::clone(&core),
            dragging: Cell::new(false),
            hovered: Cell::new(false),
        });
        // SAFETY: NSView's initializer.
        let minimap: Retained<Minimap> = unsafe { msg_send![super(minimap), initWithFrame: frame] };
        minimap.setClipsToBounds(true);
        let sticky = Sticky::alloc(main).set_ivars(StickyIvars {
            core: Rc::clone(&core),
            lines: RefCell::new(Vec::new()),
            scroll_x: Cell::new(0.0),
            numbers_width: Cell::new(0.0),
            hovered: Cell::new(None),
        });
        // SAFETY: NSView's initializer.
        let sticky: Retained<Sticky> = unsafe { msg_send![super(sticky), initWithFrame: frame] };
        sticky.setClipsToBounds(true);
        sticky.setHidden(true);
        let view = EditorView::alloc(main).set_ivars(EditorIvars {
            core,
            parts: std::cell::OnceCell::new(),
            wanted: Cell::new(None),
            zones: RefCell::default(),
            pair: RefCell::default(),
            led: Cell::new(false),
            turning: Cell::new(false),
        });
        // SAFETY: NSView's initializer.
        let view: Retained<EditorView> = unsafe { msg_send![super(view), initWithFrame: frame] };
        view.setWantsLayer(true);
        view.setClipsToBounds(true);
        view.addSubview(&scroll);
        view.addSubview(&numbers);
        view.addSubview(&minimap);
        view.addSubview(&sticky);
        let clip = scroll.contentView();
        clip.setPostsBoundsChangedNotifications(true);
        let beside = numbers.clone();
        let moved = block2::RcBlock::new(move |_: NonNull<NSNotification>| {
            // SAFETY: called on the main thread.
            let editor = unsafe { beside.superview() };
            if let Some(editor) = editor.and_then(|it| it.downcast::<EditorView>().ok()) {
                editor.scrolled();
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
        let parts = Parts {
            text,
            scroll,
            numbers,
            minimap,
            sticky,
            _painter: painter,
            observer,
        };
        let _ = view.ivars().parts.set(parts);
        let editor = Rc::new(Self(view));
        editor.dress_letters();
        editor.dress();
        editor
    }

    fn core(&self) -> &Core {
        &self.0.ivars().core
    }

    fn parts(&self) -> &Parts {
        self.0
            .ivars()
            .parts
            .get()
            .expect("the parts are made with the editor")
    }

    pub fn style(&self, look: Look) {
        let letters = |it: &Look| (it.font.clone(), it.size, it.line_height, it.weight, it.text);
        let new = letters(&look);
        let was_vim = self.core().look.borrow().vim;
        let now_vim = look.vim;
        let before = self.core().look.replace(look);
        if *self.core().look.borrow() != before {
            if now_vim && !was_vim {
                self.core().vim.borrow_mut().reset();
                let listener = self.core().listener.borrow().vim.clone();
                if let Some(cb) = listener {
                    cb(self.core().vim.borrow().state());
                }
            }
            // In a long text that takes a while.
            if letters(&before) != new {
                self.dress_letters();
            }
            self.dress();
        }
    }

    fn dress_letters(&self) {
        let (core, parts) = (self.core(), self.parts());
        let look = core.look.borrow().clone();
        let font = font(&look.font, look.size, look.weight);
        let mult = if look.line_height > 0.0 {
            look.line_height
        } else {
            1.55
        };
        let height = (look.size * mult).round();
        let letters = font.ascender() - font.descender();
        core.line
            .set((height, (height - letters) / 2.0 + font.ascender()));
        let style = NSMutableParagraphStyle::new();
        style.setMinimumLineHeight(height);
        style.setMaximumLineHeight(height);
        style.setTabStops(Some(&NSArray::new()));
        style.setDefaultTabInterval(font.maximumAdvancement().width * 4.0);
        // SAFETY: each value has the type its attribute asks for.
        let typed = unsafe {
            let color = look.text.color();
            NSDictionary::from_slices::<NSString>(
                &[
                    NSFontAttributeName,
                    NSForegroundColorAttributeName,
                    NSParagraphStyleAttributeName,
                ],
                &[font.as_ref() as &AnyObject, color.as_ref(), style.as_ref()],
            )
        };
        parts.text.setFont(Some(&font));
        parts.text.setDefaultParagraphStyle(Some(&style));
        // SAFETY: as above.
        unsafe { parts.text.setTypingAttributes(&typed) };
        parts.text.setInsertionPointColor(Some(&look.text.color()));
        let whole = NSRange::new(0, core.length());
        // SAFETY: as above.
        unsafe { core.storage.setAttributes_range(Some(&typed), whole) };
    }

    /// Gives everything besides the letters the look it should have.
    fn dress(&self) {
        let (core, parts) = (self.core(), self.parts());
        let look = core.look.borrow().clone();
        core.colors.borrow_mut().clear();
        core.container.setWidthTracksTextView(look.wraps);
        parts.text.setHorizontallyResizable(!look.wraps);
        parts.scroll.setHasHorizontalScroller(!look.wraps);
        if look.wraps {
            let room = parts.scroll.contentSize();
            parts.text.setFrameSize(NSSize::new(
                room.width,
                parts.text.frame().size.height.max(room.height),
            ));
        } else {
            core.container
                .setContainerSize(NSSize::new(ENDLESS, ENDLESS));
        }
        self.0.setNeedsDisplay(true);
        self.0.arrange();
        parts.text.redraw();
    }

    /// Says what belongs to lines without being in them, and what stands between them. The text stays
    /// where it is.
    pub fn show_between(&self, mut between: Between, zones: Vec<Zone>) {
        let core = self.core();
        let anchor = self.0.anchor();
        let clip = self.parts().scroll.contentView();
        let before = clip.bounds().origin;
        let off = !between.tints.is_empty() || !between.hidden.is_empty() || !zones.is_empty();
        let off_changed = {
            let mut folds = core.folds.borrow_mut();
            let changed = folds.off != off;
            folds.given = between.hidden.clone();
            folds.off = off;
            between.hidden = folds.hidden();
            changed
        };
        let shown_anew = between::differing(&core.between.borrow().hidden, &between.hidden);
        core.between.replace(between);
        for lines in &shown_anew {
            core.show_anew(lines);
        }
        self.0.set_zones(zones);
        self.0.measure_zones();
        self.0.settle_room(None);
        if off_changed {
            self.0.arrange();
        }
        match anchor {
            Some(anchor) => self.0.come_to(anchor),
            // The system moves the text by itself when lines come above what is in sight.
            None if self.0.has_room() => {
                core.lines_in(before.y, clip.bounds().size.height);
                clip.scrollToPoint(before);
                self.parts().scroll.reflectScrolledClipView(&clip);
            }
            None => {}
        }
        self.0.place_zones();
        self.0.redraw_all();
    }

    /// Only the text is shown again.
    pub fn show_alone(&self) {
        self.0.part();
        let is_alone = *self.core().between.borrow() == Between::default();
        if !is_alone || !self.0.ivars().zones.borrow().is_empty() {
            self.show_between(Between::default(), Vec::new());
        }
    }

    /// Whether lines can be picked by their numbers.
    pub fn set_picks(&self, on: bool) {
        self.core().picks.set(on);
    }

    /// How wide a letter is at most.
    pub fn letter(&self) -> f64 {
        let look = self.core().look.borrow();
        font(&look.font, look.size, look.weight)
            .maximumAdvancement()
            .width
    }

    /// How much room there is beside the text, for its numbers.
    pub fn beside(&self) -> f64 {
        self.0.numbers_width()
    }

    /// Shows a text from the beginning. What was done before cannot be taken back.
    pub fn load(&self, text: &str, language: &str) {
        self.show_alone();
        let (core, parts) = (self.core(), self.parts());
        core.reader.replace(Reader::of(language));
        core.step.replace(typing::step(text));
        let whole = NSRange::new(0, core.length());
        let new = NSString::from_str(text);
        core.storage
            .replaceCharactersInRange_withString(whole, &new);
        let whole = NSRange::new(0, core.length());
        // SAFETY: these attributes were made for this.
        unsafe {
            core.storage
                .setAttributes_range(Some(&parts.text.typingAttributes()), whole);
        }
        core.forget();
        core.undo.removeAllActions();
        core.moves.take();
        core.marks.borrow_mut().clear();
        core.folds.replace(Folds::default());
        core.carets.borrow_mut().clear();
        core.closers.borrow_mut().clear();
        core.same.borrow_mut().clear();
        core.pair.set(None);
        core.problems.borrow_mut().clear();
        core.aside.replace(None);
        core.link.replace(None);
        core.vim.borrow_mut().reset();
        parts.text.setSelectedRange(NSRange::new(0, 0));
        self.0.arrange();
        self.0.redraw_all();
    }

    /// Reads the same text in another language, or in one that is known only now.
    pub fn speak(&self, language: &str) {
        self.core().reader.replace(Reader::of(language));
        self.core().forget();
        self.parts().text.redraw();
    }

    /// Takes over a text that changed elsewhere, and leaves the caret with the letters it was at.
    pub fn renew(&self, text: &str) {
        let (core, parts) = (self.core(), self.parts());
        let before = self.text();
        let Some((from, old, new)) = difference(&before, text) else {
            return;
        };
        let selected = parts.text.selection();
        let changed = NSRange::new(from, old);
        let editable = parts.text.isEditable();
        parts.text.setEditable(true);
        core.undo.beginUndoGrouping();
        core.quiet.set(true);
        parts.text.put(changed, &new);
        core.quiet.set(false);
        core.undo.endUndoGrouping();
        parts.text.setEditable(editable);
        let units = new.encode_utf16().count();
        let at = if selected.location >= from + old {
            selected.location - old + units
        } else {
            selected.location.min(from + units)
        };
        let length = selected.length.min(core.length() - at);
        parts.text.setSelectedRange(NSRange::new(at, length));
    }

    pub fn text(&self) -> String {
        self.core().storage.string().to_string()
    }

    /// How long the text is, in UTF-16 units.
    pub fn length(&self) -> usize {
        self.core().length()
    }

    pub fn set_editable(&self, on: bool) {
        self.parts().text.setEditable(on);
        // It can still be selected and copied.
        self.parts().text.setSelectable(true);
    }

    pub fn set_marks(&self, marks: Vec<(usize, Mark)>) {
        if *self.core().marks.borrow() != marks {
            self.core().marks.replace(marks);
            self.0.redraw_numbers();
        }
    }

    /// Goes to a place, now or as soon as there is room to show it.
    pub fn go_to(&self, spot: Spot) {
        self.0.go_to(spot);
    }

    pub fn stay(&self) -> Stay {
        let parts = self.parts();
        let selected = parts.text.selection();
        Stay {
            selected: (selected.location, selected.length),
            top: parts.scroll.contentView().bounds().origin.y,
        }
    }

    pub fn come_back(&self, stay: Stay) {
        self.0.come_back(stay);
    }

    /// Where the caret is, and how much is selected.
    pub fn caret(&self) -> Spot {
        let selected = self.parts().text.selection();
        let lines = self.core().lines.borrow();
        let line = lines.at(selected.location);
        Spot {
            line: line + 1,
            column: selected.location - lines.start(line) + 1,
            length: selected.length,
        }
    }

    /// Where the caret is, or the beginning of what is selected, in UTF-16 units.
    pub fn caret_unit(&self) -> usize {
        self.parts().text.selection().location
    }

    /// Selected range in UTF-16 units.
    pub fn selection_range(&self) -> Range<usize> {
        let sel = self.parts().text.selection();
        sel.location..sel.location + sel.length
    }

    /// Replaces a UTF-16 range atomically inside an undo group and places the caret after it.
    pub fn replace_range(&self, range: Range<usize>, text: &str) {
        let (core, parts) = (self.core(), self.parts());
        if !parts.text.isEditable() {
            return;
        }
        let len = core.length();
        let end = range.end.min(len);
        let start = range.start.min(end);
        let added = text.encode_utf16().count();
        core.undo.beginUndoGrouping();
        parts.text.put(NSRange::new(start, end - start), text);
        parts.text.setSelectedRange(NSRange::new(start + added, 0));
        core.undo.endUndoGrouping();
        parts.text.redraw();
    }

    /// Replaces a UTF-16 range while keeping the user's current caret/selection shifted cleanly.
    pub fn patch_range(&self, range: Range<usize>, text: &str) {
        let (core, parts) = (self.core(), self.parts());
        if !parts.text.isEditable() {
            return;
        }
        let len = core.length();
        let end = range.end.min(len);
        let start = range.start.min(end);
        let sel = parts.text.selection();
        let added = text.encode_utf16().count() as isize;
        let removed = (end - start) as isize;
        let delta = added - removed;
        let shift = |pos: usize| {
            if pos >= end {
                (pos as isize + delta).max(0) as usize
            } else if pos > start {
                (start + text.encode_utf16().count()).min(pos)
            } else {
                pos
            }
        };
        let next_loc = shift(sel.location);
        let next_end = shift(sel.location + sel.length);
        core.undo.beginUndoGrouping();
        parts.text.put(NSRange::new(start, end - start), text);
        let max_len = core.length();
        let loc = next_loc.min(max_len);
        let span = next_end.min(max_len).saturating_sub(loc);
        parts.text.setSelectedRange(NSRange::new(loc, span));
        core.undo.endUndoGrouping();
        parts.text.redraw();
    }

    /// The lines that are marked, and how.
    pub fn marks(&self) -> Vec<(usize, Mark)> {
        self.core().marks.borrow().clone()
    }

    /// The parts of a line, counted from one, that have a colour, and which. For tests.
    pub fn shades(&self, line: usize) -> Vec<(String, Rgba)> {
        let core = self.core();
        let units: Vec<u16> = core.line_text(line - 1).encode_utf16().collect();
        let ink = core.look.borrow().ink.clone();
        let parts = core.read(line - 1).unwrap_or_default().into_iter();
        let shown = parts.filter_map(|(kind, place)| {
            let text = String::from_utf16_lossy(units.get(place)?);
            Some((text, ink.shade(kind).color?))
        });
        shown.collect()
    }

    pub fn selected(&self) -> String {
        let selected = self.parts().text.selection();
        self.core()
            .part(selected.location, selected.location + selected.length)
    }

    /// The first and the last line that is selected, counted from one.
    pub fn selected_lines(&self) -> (usize, usize) {
        let (first, last) = self.parts().text.chosen_lines();
        (first + 1, last + 1)
    }

    /// Shows where something was found, by UTF-16 units, and which of these places is the current one.
    pub fn mark_found(&self, found: Vec<Range<usize>>, here: Option<usize>) {
        self.core().found.replace(found);
        self.core().here.set(here);
        self.parts().text.redraw();
    }

    /// The same, and goes to the current one.
    pub fn show_found(&self, found: Vec<Range<usize>>, here: Option<usize>) {
        // Not selected, as that would hide how it is marked.
        let place = here
            .and_then(|it| found.get(it))
            .map(|it| NSRange::new(it.start, 0));
        self.mark_found(found, here);
        if let Some(place) = place.filter(|_| self.0.has_room()) {
            self.0.show(self.parts(), place);
        }
    }

    /// Selects what was found last, once nobody looks for more.
    pub fn select_found(&self) {
        let core = self.core();
        let here = core.here.take();
        let found = here.and_then(|it| core.found.borrow().get(it).map(range));
        core.found.borrow_mut().clear();
        if let Some(found) = found {
            self.0.show(self.parts(), found);
        }
        self.parts().text.redraw();
    }

    /// Replaces parts of the text, which come in order, as one step.
    pub fn replace(&self, all: &[(Range<usize>, String)]) {
        let core = self.core();
        core.undo.beginUndoGrouping();
        core.quiet.set(true);
        for (place, text) in all.iter().rev() {
            self.parts().text.put(range(place), text);
        }
        core.quiet.set(false);
        core.undo.endUndoGrouping();
    }

    pub fn toggle_comment(&self) {
        self.parts().text.toggle_comment();
    }

    pub fn fold_here(&self) {
        self.0.fold_here();
    }

    pub fn unfold_here(&self) {
        self.0.unfold_here();
    }

    pub fn toggle_fold_here(&self) {
        let line = self.core().caret.get();
        self.0.toggle_fold(line);
    }

    pub fn fold_all(&self, on: bool) {
        self.0.fold_all(on);
    }

    pub fn add_next_occurrence(&self) {
        let core = self.core();
        if core.length() == 0 {
            return;
        }
        let sel = self.parts().text.selection();
        let (seed, needle, whole_word) = if let Some(primary) = core.carets.borrow().primary() {
            let s = self.parts().text.selection();
            let q = if !primary.is_empty() {
                core.part(primary.start(), primary.end())
            } else {
                core.part(s.location, s.location + s.length)
            };
            (primary, q, false)
        } else if sel.length > 0 {
            (
                Caret {
                    anchor: sel.location,
                    head: sel.location + sel.length,
                },
                core.part(sel.location, sel.location + sel.length),
                false,
            )
        } else {
            let line = core.lines.borrow().at(sel.location);
            let start = core.lines.borrow().start(line);
            let lt = core.line_text(line);
            let col = sel.location.saturating_sub(start);
            let Some(wr) = scan::word_at(&lt, col) else {
                return;
            };
            let word = core.part(start + wr.start, start + wr.end);
            let c = Caret {
                anchor: start + wr.start,
                head: start + wr.end,
            };
            self.parts()
                .text
                .setSelectedRange(NSRange::new(c.start(), c.len()));
            (c, word, true)
        };
        if needle.is_empty() || needle.contains('\n') {
            return;
        }
        let whole = self.text();
        let hits = scan::places(&whole, &needle, whole_word);
        if hits.len() < 2 {
            return;
        }
        let last_end = core
            .carets
            .borrow()
            .all()
            .last()
            .map_or(seed.end(), |c| c.end());
        let chosen = hits
            .iter()
            .find(|h| {
                h.start >= last_end && !core.carets.borrow().all().iter().any(|c| c.range() == **h)
            })
            .or_else(|| {
                hits.iter().find(|h| {
                    !core.carets.borrow().all().iter().any(|c| c.range() == **h)
                        && **h != seed.range()
                })
            });
        if let Some(hit) = chosen {
            core.carets.borrow_mut().add(
                seed,
                Caret {
                    anchor: hit.start,
                    head: hit.end,
                },
            );
            self.parts().text.redraw();
        }
    }

    pub fn select_all_occurrences(&self) {
        let core = self.core();
        if core.length() == 0 {
            return;
        }
        let sel = self.parts().text.selection();
        let (needle, whole_word) = if sel.length > 0 {
            (core.part(sel.location, sel.location + sel.length), false)
        } else {
            let line = core.lines.borrow().at(sel.location);
            let start = core.lines.borrow().start(line);
            let lt = core.line_text(line);
            let col = sel.location.saturating_sub(start);
            let Some(wr) = scan::word_at(&lt, col) else {
                return;
            };
            (core.part(start + wr.start, start + wr.end), true)
        };
        if needle.is_empty() || needle.contains('\n') {
            return;
        }
        let hits = scan::places(&self.text(), &needle, whole_word);
        if hits.is_empty() {
            return;
        }
        let primary_head = hits[0].end;
        if hits.len() == 1 {
            core.carets.borrow_mut().clear();
            self.parts()
                .text
                .setSelectedRange(NSRange::new(hits[0].start, hits[0].len()));
        } else {
            let list: Vec<Caret> = hits
                .into_iter()
                .map(|r| Caret {
                    anchor: r.start,
                    head: r.end,
                })
                .collect();
            core.carets.borrow_mut().set(list, primary_head);
        }
        self.parts().text.redraw();
    }

    pub fn add_caret_line(&self, by: isize) {
        let core = self.core();
        let sel = self.parts().text.selection();
        let (seed, col) = if let Some(p) = core.carets.borrow().primary() {
            let l = core.lines.borrow().at(p.head);
            (p, p.head.saturating_sub(core.lines.borrow().start(l)))
        } else {
            let l = core.lines.borrow().at(sel.location);
            (
                Caret::at(sel.location),
                sel.location.saturating_sub(core.lines.borrow().start(l)),
            )
        };
        let target_line = {
            let lines = core.lines.borrow();
            let base = if by > 0 {
                core.carets
                    .borrow()
                    .all()
                    .last()
                    .map_or(seed.head, |c| c.head)
            } else {
                core.carets
                    .borrow()
                    .all()
                    .first()
                    .map_or(seed.head, |c| c.head)
            };
            let cur = lines.at(base);
            let next = if by > 0 {
                (cur + 1).min(lines.count().saturating_sub(1))
            } else {
                cur.saturating_sub(1)
            };
            if next == cur {
                return;
            }
            next
        };
        let (start, end) = {
            let lines = core.lines.borrow();
            (lines.start(target_line), lines.end(target_line))
        };
        let at = (start + col).min(end);
        core.carets.borrow_mut().add(seed, Caret::at(at));
        self.parts().text.redraw();
    }

    pub fn clear_carets(&self) {
        let primary = self.core().carets.borrow().primary();
        self.core().carets.borrow_mut().clear();
        if let Some(p) = primary {
            self.parts()
                .text
                .setSelectedRange(NSRange::new(p.start(), p.len()));
        }
        self.parts().text.redraw();
    }

    pub fn caret_count(&self) -> usize {
        let c = self.core().carets.borrow().all().len();
        c.max(1)
    }

    pub fn set_problems(&self, problems: Vec<Problem>) {
        if *self.core().problems.borrow() != problems {
            self.core().problems.replace(problems);
            self.0.redraw_all();
        }
    }

    pub fn set_aside(&self, aside: Option<(usize, String)>) {
        if *self.core().aside.borrow() != aside {
            self.core().aside.replace(aside);
            self.parts().text.setNeedsDisplay(true);
        }
    }

    pub fn set_link(&self, link: Option<Range<usize>>) {
        if *self.core().link.borrow() != link {
            let on = link.is_some();
            self.core().link.replace(link);
            if on {
                NSCursor::pointingHandCursor().set();
            } else {
                NSCursor::IBeamCursor().set();
            }
            self.parts().text.setNeedsDisplay(true);
        }
    }

    pub fn vim_state(&self) -> Option<VimState> {
        self.core()
            .look
            .borrow()
            .vim
            .then(|| self.core().vim.borrow().state())
    }

    pub fn caret_rect(&self) -> (f64, f64, f64) {
        let core = self.core();
        let rect = core.caret_at(self.parts().text.selection().location);
        let clip = self.parts().scroll.contentView().bounds().origin;
        let nw = self.0.numbers_width();
        (
            nw + rect.origin.x - clip.x,
            rect.origin.y + ABOVE - clip.y,
            rect.size.height,
        )
    }

    pub fn word_range_at(&self, unit: usize) -> Option<(String, Range<usize>)> {
        let core = self.core();
        let line = core.lines.borrow().at(unit);
        let start = core.lines.borrow().start(line);
        let lt = core.line_text(line);
        let wr = scan::word_at(&lt, unit.saturating_sub(start))?;
        let whole = start + wr.start..start + wr.end;
        Some((core.part(whole.start, whole.end), whole))
    }

    pub fn unit_at_point(&self, x: f64, y: f64) -> usize {
        let clip = self.parts().scroll.contentView().bounds().origin;
        let nw = self.0.numbers_width();
        let pt = NSPoint::new((x - nw + clip.x).max(0.0), (y - ABOVE + clip.y).max(0.0));
        self.core().unit_at(pt)
    }

    pub fn line_count(&self) -> usize {
        self.core().lines.borrow().count()
    }

    pub fn has_keyboard(&self) -> bool {
        self.parts().text.has_keyboard()
    }

    /// Does what a menu item of the system would: undo, redo, copy, cut, paste, selectAll.
    pub fn act(&self, what: &str) {
        let text = &self.parts().text;
        // SAFETY: none of them minds who asks.
        unsafe {
            match what {
                "undo" if text.isEditable() => self.core().undo.undo(),
                "redo" if text.isEditable() => self.core().undo.redo(),
                "copy" => text.copy(None),
                "cut" => text.cut(None),
                "paste" => text.pasteAsPlainText(None),
                "selectAll" => text.selectAll(None),
                _ => {}
            }
        }
    }
}

/// What has to be replaced to make one text of another: from where, how much, and by what.
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn difference(before: &str, after: &str) -> Option<(usize, usize, String)> {
    if before == after {
        return None;
    }
    let same = before
        .char_indices()
        .zip(after.chars())
        .find(|((_, a), b)| a != b)
        .map_or(before.len().min(after.len()), |((at, _), _)| at);
    let (left, right) = (&before[same..], &after[same..]);
    let end: usize = left
        .chars()
        .rev()
        .zip(right.chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(it, _)| it.len_utf8())
        .sum();
    let units = |text: &str| text.encode_utf16().count();
    Some((
        units(&before[..same]),
        units(&left[..left.len() - end]),
        right[..right.len() - end].to_owned(),
    ))
}

#[cfg(target_os = "macos")]
impl Native for Editor {
    fn view(&self) -> View {
        let view: &NSView = &self.0;
        View::from_ns(view.retain())
    }

    /// The lines in sight, and where the caret is.
    fn describe(&self) -> String {
        let (core, parts) = (self.core(), self.parts());
        let clip = parts.scroll.contentView().bounds();
        let lines = core.lines_in(clip.origin.y - ABOVE, clip.size.height);
        let between = core.between.borrow();
        let shown = lines.filter(|it| !between.is_hidden(*it));
        let shown: Vec<String> = shown.map(|it| core.line_text(it)).collect();
        let Spot { line, column, .. } = self.caret();
        format!("{line}:{column} {}", shown.join("⏎"))
    }

    fn focus(&self) {
        let text = &self.parts().text;
        if let Some(window) = text.window() {
            window.makeFirstResponder(Some(text));
        }
    }

    fn trees(&self, hear: &mut dyn FnMut(&Tree)) {
        self.0.each_tree(hear);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_differs() {
        assert_eq!(difference("abc", "abc"), None);
        assert_eq!(difference("abc", "abxc"), Some((2, 0, "x".into())));
        assert_eq!(difference("你a好", "你b好"), Some((1, 1, "b".into())));
        assert_eq!(difference("aaa", "aa"), Some((2, 1, String::new())));
        assert_eq!(difference("", "x"), Some((0, 0, "x".into())));
        assert_eq!(difference("😀1", "😀2"), Some((2, 1, "2".into())));
    }
}
