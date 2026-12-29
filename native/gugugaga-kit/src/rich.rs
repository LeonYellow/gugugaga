//! Text that is read, selected and copied: answers of an agent, code, notes. The system's own text
//! view does the selecting; what is in here gives paragraphs their look and says how high they are.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{
    define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly,
};
use objc2_app_kit::*;
use objc2_foundation::*;
use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::rc::Rc;

use crate::element::{
    Align, Handler, Margin, Offer, Paragraph, Pointed, Rich, Selected, Thickness,
};
use crate::scroller::Scroller;
use crate::text::{self, Base};
use crate::theme::Rgba;

/// Wide enough for any line that does not go on in the next one.
const ENDLESS: f64 = 1e6;
/// Room for a scroller below text that is wider than its place.
const SCROLLER: f64 = 10.0;

define_class!(
    /// Draws what lies behind code within a line as a small plate, and not as high as the line.
    // SAFETY: NSLayoutManager may be subclassed, and this adds no Drop.
    #[unsafe(super(NSLayoutManager, NSObject))]
    #[ivars = Beside]
    struct Plates;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for Plates {}

    impl Plates {
        #[unsafe(method(drawBackgroundForGlyphRange:atPoint:))]
        fn behind(&self, glyphs: NSRange, origin: NSPoint) {
            self.paint_margins(glyphs, origin);
            // SAFETY: the superclass takes the same arguments.
            unsafe {
                msg_send![super(self), drawBackgroundForGlyphRange: glyphs, atPoint: origin]
            }
        }

        #[unsafe(method(fillBackgroundRectArray:count:forCharacterRange:color:))]
        fn fill(&self, all: NonNull<NSRect>, count: usize, range: NSRange, color: &NSColor) {
            // SAFETY: the text outlives the call, which comes from drawing it.
            let own = unsafe { self.textStorage() };
            let own = own.filter(|it| range.location < it.length()).and_then(|it| {
                // SAFETY: the range lies within the text, and none is asked for in return.
                unsafe {
                    it.attribute_atIndex_effectiveRange(
                        NSBackgroundColorAttributeName,
                        range.location,
                        std::ptr::null_mut(),
                    )
                }
            });
            // The selection comes here as well, and stays as it is.
            let own = own.and_then(|it| it.downcast::<NSColor>().ok());
            if !own.is_some_and(|it| it.isEqual(Some(color))) {
                // SAFETY: the superclass takes the same arguments.
                return unsafe {
                    msg_send![super(self), fillBackgroundRectArray: all, count: count, forCharacterRange: range, color: color]
                };
            }
            // SAFETY: AppKit passes as many rectangles as it says.
            for rect in unsafe { std::slice::from_raw_parts(all.as_ptr(), count) } {
                let (inset, height) = (2.0, rect.size.height);
                let plate = NSRect::new(
                    NSPoint::new(rect.origin.x - inset, rect.origin.y + height * 0.1),
                    NSSize::new(rect.size.width + 2.0 * inset, height * 0.8),
                );
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(plate, 4.0, 4.0).fill();
            }
        }
    }
);

/// What stands beside the paragraphs, by where each of these begins.
#[derive(Default)]
struct Beside {
    margins: RefCell<Vec<(usize, Rc<Margin>)>>,
    /// The paragraph the pointer is beside, which can be picked.
    hovered: Cell<Option<usize>>,
    /// Those between where the button was pressed and where the pointer is now.
    picking: Cell<Option<(usize, usize)>>,
    size: Cell<f64>,
}

impl Plates {
    /// Where a paragraph is, over all of its lines.
    fn place(&self, start: usize, end: usize) -> NSRect {
        // SAFETY: the text outlives the view that draws it.
        let length = unsafe { self.textStorage() }.map_or(0, |it| it.length());
        if start >= length {
            return self.extraLineFragmentRect();
        }
        let line = |at: usize| {
            let glyph = self.glyphIndexForCharacterAtIndex(at.min(length - 1));
            // SAFETY: the glyph is there, and no range is asked for.
            unsafe {
                self.lineFragmentRectForGlyphAtIndex_effectiveRange(glyph, std::ptr::null_mut())
            }
        };
        let (first, last) = (line(start), line(end.max(start + 1) - 1));
        let height = last.origin.y + last.size.height - first.origin.y;
        NSRect::new(first.origin, NSSize::new(first.size.width, height))
    }

    fn paint_margins(&self, glyphs: NSRange, origin: NSPoint) {
        let beside = self.ivars();
        let margins = beside.margins.borrow();
        if margins.is_empty() {
            return;
        }
        // SAFETY: the range comes from AppKit, and none is asked for in return.
        let shown = unsafe {
            self.characterRangeForGlyphRange_actualGlyphRange(glyphs, std::ptr::null_mut())
        };
        let first = margins.partition_point(|it| it.0 <= shown.location).max(1) - 1;
        let size = beside.size.get();
        for (at, (start, margin)) in margins.iter().enumerate().skip(first) {
            if *start > shown.location + shown.length {
                break;
            }
            let end = margins.get(at + 1).map_or(usize::MAX, |it| it.0 - 1);
            let place = self.place(*start, end);
            let y = place.origin.y + origin.y;
            let fill = |color: Option<Rgba>, width: f64| {
                if let Some(color) = color {
                    color.color().setFill();
                    let rect =
                        NSRect::new(NSPoint::new(0.0, y), NSSize::new(width, place.size.height));
                    NSRectFillUsingOperation(rect, NSCompositingOperation::SourceOver);
                }
            };
            fill(margin.back, place.size.width);
            let width = margin.notes.last().map_or(0.0, |it| it.0 + 6.0);
            fill(margin.beside, width);
            let picking = beside.picking.get();
            if picking.is_some_and(|(a, b)| (a.min(b)..=a.max(b)).contains(&at)) {
                NSColor::controlAccentColor()
                    .colorWithAlphaComponent(0.35)
                    .setFill();
                let place = NSSize::new(width, place.size.height);
                let rect = NSRect::new(NSPoint::new(0.0, y), place);
                NSRectFillUsingOperation(rect, NSCompositingOperation::SourceOver);
            }
            let font = text::font(size, Thickness::Regular, true, false);
            // SAFETY: a font and a colour are what these attributes ask for.
            let how = unsafe {
                NSDictionary::from_slices::<NSString>(
                    &[NSFontAttributeName, NSForegroundColorAttributeName],
                    &[font.as_ref() as &AnyObject, margin.color.color().as_ref()],
                )
            };
            let line = place.size.height.min(size * 1.9);
            for (right, note) in &margin.notes {
                let note = NSString::from_str(note);
                // SAFETY: the attributes have the types they ask for, and this is called while drawing.
                unsafe {
                    let room = note.sizeWithAttributes(Some(&how));
                    let at = NSPoint::new(right - room.width, y + (line - room.height) / 2.0);
                    note.drawAtPoint_withAttributes(at, Some(&how));
                }
            }
            if beside.hovered.get() == Some(at) {
                let plate = NSRect::new(
                    NSPoint::new(2.0, y + (line - 16.0) / 2.0),
                    NSSize::new(16.0, 16.0),
                );
                NSColor::controlAccentColor().setFill();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(plate, 4.0, 4.0).fill();
                NSColor::whiteColor().setFill();
                let (x, y) = (plate.origin.x + 8.0, plate.origin.y + 8.0);
                for (wide, high) in [(8.0, 1.5), (1.5, 8.0)] {
                    NSRectFill(NSRect::new(
                        NSPoint::new(x - wide / 2.0, y - high / 2.0),
                        NSSize::new(wide, high),
                    ));
                }
            }
        }
    }
}

type RichMenuFn = Rc<dyn Fn(Pointed) -> Vec<crate::menu::Item>>;

pub struct RichIvars {
    /// The view does not keep this by itself.
    storage: Retained<NSTextStorage>,
    layout: Retained<Plates>,
    container: Retained<NSTextContainer>,
    scroll: Option<Retained<Scroller>>,
    shown: RefCell<Rc<Vec<Paragraph>>>,
    color: Cell<Rgba>,
    follow: RefCell<Option<Handler<String>>>,
    picked: RefCell<Option<Handler<(usize, usize)>>>,
    offer: RefCell<Option<Offer>>,
    menu: RefCell<Option<RichMenuFn>>,
    /// Does what is chosen in the menu that was opened last.
    chooses: RefCell<Option<Retained<NSObject>>>,
    measured: Cell<Option<(f64, NSSize)>>,
}

define_class!(
    // SAFETY: NSTextView may be subclassed, and this adds no Drop.
    #[unsafe(super(NSTextView, NSText, NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RichIvars]
    pub struct RichView;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for RichView {}

    impl RichView {
        #[unsafe(method(clickedOnLink:atIndex:))]
        fn clicked(&self, link: &AnyObject, _at: usize) {
            let act = self.ivars().follow.borrow().clone();
            if let (Some(act), Some(link)) = (act, link.downcast_ref::<NSString>()) {
                act(link.to_string());
            }
        }

        #[unsafe(method(mouseDown:))]
        fn pressed(&self, event: &NSEvent) {
            crate::views::note(event);
            if let Some(at) = self.beside(event) {
                self.pick(Some((at, at)));
                return;
            }
            // SAFETY: the superclass takes the same event.
            unsafe { msg_send![super(self), mouseDown: event] }
        }

        #[unsafe(method(mouseDragged:))]
        fn dragged(&self, event: &NSEvent) {
            let Some((from, _)) = self.ivars().layout.ivars().picking.get() else {
                // SAFETY: the superclass takes the same event.
                return unsafe { msg_send![super(self), mouseDragged: event] };
            };
            let at = self.convertPoint_fromView(event.locationInWindow(), None);
            if let Some(to) = self.paragraph_at(at) {
                self.pick(Some((from, to)));
            }
        }

        #[unsafe(method(mouseUp:))]
        fn let_go(&self, event: &NSEvent) {
            let Some((from, to)) = self.ivars().layout.ivars().picking.get() else {
                // SAFETY: the superclass takes the same event.
                return unsafe { msg_send![super(self), mouseUp: event] };
            };
            self.pick(None);
            let act = self.ivars().picked.borrow().clone();
            if let Some(act) = act {
                act((from.min(to), from.max(to)));
            }
        }

        #[unsafe(method(mouseMoved:))]
        fn pointer_moved(&self, event: &NSEvent) {
            self.hover(self.beside(event));
            // SAFETY: the superclass takes the same event.
            unsafe { msg_send![super(self), mouseMoved: event] }
        }

        #[unsafe(method(mouseExited:))]
        fn pointer_left(&self, event: &NSEvent) {
            self.hover(None);
            // SAFETY: the superclass takes the same event.
            unsafe { msg_send![super(self), mouseExited: event] }
        }

        #[unsafe(method(updateTrackingAreas))]
        fn track(&self) {
            // SAFETY: the superclass takes nothing either.
            unsafe {
                let _: () = msg_send![super(self), updateTrackingAreas];
            }
            self.follow_pointer();
        }

        /// A click also counts when it is what brings the window to the front.
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        /// The menu of the system knows how to look up, copy and share. What is offered comes first.
        #[unsafe(method_id(menuForEvent:))]
        fn menu(&self, event: &NSEvent) -> Option<Retained<NSMenu>> {
            // SAFETY: the superclass takes the same event, and gives a menu or nothing.
            let menu: Option<Retained<NSMenu>> =
                unsafe { msg_send![super(self), menuForEvent: event] };
            self.with_own(event, menu)
        }

        #[unsafe(method(takeOffer:))]
        fn take_offer(&self, _sender: Option<&AnyObject>) {
            self.do_offered();
        }

        /// The menu asks for each of its items whether that can be done now.
        #[unsafe(method(validateMenuItem:))]
        fn can(&self, item: &NSMenuItem) -> bool {
            let is_ours = item.action() == Some(sel!(takeOffer:));
            // SAFETY: the superclass takes the same item.
            is_ours || unsafe { msg_send![super(self), validateMenuItem: item] }
        }
    }
);

/// What is selected between two places, both in UTF-16 units. Signs before a paragraph become those
/// that lists are written with.
fn selected(paragraphs: &[Paragraph], from: usize, to: usize) -> Option<Selected> {
    let (mut start, mut lines) = (0, Vec::new());
    let (mut first, mut last) = (None, 0);
    for (at, paragraph) in paragraphs.iter().enumerate() {
        let begin = start;
        let own = begin + paragraph.marker.as_ref().map_or(0, |it| units(it) + 1);
        let text: Vec<u16> = paragraph
            .spans
            .iter()
            .flat_map(|it| it.text.encode_utf16())
            .collect();
        let end = own + text.len();
        start = end + 1;
        // An empty one has nothing to be in, and counts when it lies between others.
        let is_in = if end > begin {
            begin < to && end > from
        } else {
            (from..to).contains(&begin)
        };
        if !is_in {
            continue;
        }
        let place = |unit: usize| unit.saturating_sub(own).min(text.len());
        let part = String::from_utf16_lossy(&text[place(from)..place(to)]);
        // A sign alone is nothing that was said.
        if part.is_empty() && !text.is_empty() {
            continue;
        }
        first.get_or_insert(at);
        last = at;
        let marker = paragraph.marker.as_deref().filter(|_| from <= begin);
        lines.push(match marker {
            Some("•" | "◦" | "▪") => format!("- {part}"),
            Some(marker) => format!("{marker} {part}"),
            None => part,
        });
    }
    let text = lines.join("\n");
    let selected = Selected {
        text,
        first: first?,
        last,
    };
    (!selected.text.trim().is_empty()).then_some(selected)
}

/// How far a paragraph is set in when it goes on in another line, for the sign before it.
fn hang(paragraph: &Paragraph) -> f64 {
    if paragraph.marker.is_some() {
        paragraph.size * 1.5
    } else {
        0.0
    }
}

/// How high the lines of a paragraph are, and where they begin.
fn style(paragraph: &Paragraph, first: bool) -> Retained<NSMutableParagraphStyle> {
    let hang = hang(paragraph);
    let style = NSMutableParagraphStyle::new();
    style.setMinimumLineHeight(paragraph.line_height);
    style.setMaximumLineHeight(paragraph.line_height);
    style.setParagraphSpacingBefore(if first { 0.0 } else { paragraph.above });
    style.setFirstLineHeadIndent(paragraph.inset);
    style.setHeadIndent(paragraph.inset + hang);
    style.setAlignment(match paragraph.align {
        Align::Start => NSTextAlignment::Natural,
        Align::Center => NSTextAlignment::Center,
        Align::End => NSTextAlignment::Right,
    });
    let step = paragraph.size * 2.4;
    // Those of code count from where it begins, and not from the edge.
    let stops = if paragraph.margin.is_some() { 24 } else { 1 };
    let tab = |at: usize| {
        // SAFETY: no options are given.
        unsafe {
            NSTextTab::initWithTextAlignment_location_options(
                NSTextTab::alloc(),
                NSTextAlignment::Left,
                paragraph.inset + hang + at as f64 * step,
                &NSDictionary::new(),
            )
        }
    };
    let tabs: Vec<_> = (0..stops).map(tab).collect();
    style.setTabStops(Some(&NSArray::from_retained_slice(&tabs)));
    style.setDefaultTabInterval(step);
    style
}

/// A paragraph as the text view takes it, with the end of the one before, and whether that is the first.
fn attributed(
    paragraph: &Paragraph,
    color: Rgba,
    before: Option<(&Paragraph, bool)>,
) -> Retained<NSMutableAttributedString> {
    let base = Base {
        family: paragraph.code.as_deref(),
        size: paragraph.size,
        height: paragraph.line_height,
        thickness: paragraph.thickness,
        mono: paragraph.code.is_some(),
        color,
    };
    let whole = NSMutableAttributedString::new();
    let plain = |text: &str| {
        let span = crate::element::span("");
        text::run(&span, &NSString::from_str(text), &base)
    };
    let put = |style: &NSParagraphStyle, range: NSRange| {
        // SAFETY: a paragraph style is what this attribute asks for.
        unsafe { whole.addAttribute_value_range(NSParagraphStyleAttributeName, style, range) };
    };
    if let Some((above, is_first)) = before {
        // An empty paragraph has nothing else to say how high it is.
        whole.appendAttributedString(&plain("\n"));
        put(&style(above, is_first), NSRange::new(0, whole.length()));
    }
    let start = whole.length();
    if let Some(marker) = &paragraph.marker {
        whole.appendAttributedString(&plain(&format!("{marker}\t")));
    }
    for span in &paragraph.spans {
        let part = text::run(span, &NSString::from_str(&span.text), &base);
        if let Some(link) = &span.link {
            let all = NSRange::new(0, part.length());
            // SAFETY: a string is one of the types this attribute takes.
            unsafe {
                part.addAttribute_value_range(NSLinkAttributeName, &NSString::from_str(link), all);
            }
        }
        whole.appendAttributedString(&part);
    }
    let own = NSRange::new(start, whole.length() - start);
    put(&style(paragraph, before.is_none()), own);
    whole
}

impl RichView {
    pub fn new(main: MainThreadMarker, text: &Rich) -> Retained<Self> {
        let storage = NSTextStorage::new();
        // SAFETY: NSLayoutManager's initializer.
        let layout: Retained<Plates> =
            unsafe { msg_send![super(Plates::alloc().set_ivars(Beside::default())), init] };
        let width = if text.wraps { 100.0 } else { ENDLESS };
        let container = NSTextContainer::initWithContainerSize(
            NSTextContainer::alloc(),
            NSSize::new(width, ENDLESS),
        );
        container.setLineFragmentPadding(0.0);
        layout.addTextContainer(&container);
        storage.addLayoutManager(&layout);
        let scroll = (!text.wraps).then(|| {
            let scroll = Scroller::new(main);
            scroll.setFrameSize(NSSize::new(100.0, 20.0));
            scroll.setDrawsBackground(false);
            scroll.setHasHorizontalScroller(true);
            scroll.setAutohidesScrollers(true);
            scroll.setScrollerStyle(NSScrollerStyle::Overlay);
            scroll.setVerticalScrollElasticity(NSScrollElasticity::None);
            scroll
        });
        let this = Self::alloc(main).set_ivars(RichIvars {
            storage,
            layout,
            container: container.clone(),
            scroll: scroll.clone(),
            shown: RefCell::default(),
            color: Cell::new(text.color),
            follow: RefCell::default(),
            picked: RefCell::default(),
            offer: RefCell::default(),
            menu: RefCell::default(),
            chooses: RefCell::default(),
            measured: Cell::new(None),
        });
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(100.0, 20.0));
        // SAFETY: NSTextView's initializer for a container that is laid out already.
        let view: Retained<Self> =
            unsafe { msg_send![super(this), initWithFrame: frame, textContainer: &*container] };
        view.setEditable(false);
        view.setSelectable(true);
        view.setDrawsBackground(false);
        // Otherwise the system keeps a picture of it that is as large as the window.
        view.setClipsToBounds(true);
        view.setRichText(true);
        view.setAllowsUndo(false);
        view.setImportsGraphics(false);
        view.setUsesFontPanel(false);
        view.setUsesRuler(false);
        view.setUsesInspectorBar(false);
        view.setUsesFindBar(false);
        view.setUsesFindPanel(false);
        view.setDisplaysLinkToolTips(false);
        view.setContinuousSpellCheckingEnabled(false);
        view.setGrammarCheckingEnabled(false);
        view.setAutomaticDataDetectionEnabled(false);
        view.setAutomaticLinkDetectionEnabled(false);
        view.setAutomaticQuoteSubstitutionEnabled(false);
        view.setAutomaticDashSubstitutionEnabled(false);
        view.setAutomaticTextReplacementEnabled(false);
        view.setSmartInsertDeleteEnabled(false);
        view.setTextContainerInset(NSSize::new(0.0, 0.0));
        view.setVerticallyResizable(false);
        view.setHorizontallyResizable(false);
        if let Some(scroll) = &scroll {
            scroll.setDocumentView(Some(&view));
        }
        view.show(text);
        view
    }

    /// Breaks AppKit retain cycles (`Scroller <-> RichView`, `TextStorage <-> Plates`) on unmount.
    pub fn detach(&self) {
        let ivars = self.ivars();
        if let Some(scroll) = &ivars.scroll {
            scroll.setDocumentView(None);
            if let Some(layer) = scroll.layer() {
                // SAFETY: clearing CALayer.contents releases any cached backing surface.
                unsafe { layer.setContents(None) };
            }
        }
        ivars.container.setTextView(None);
        ivars.storage.removeLayoutManager(&ivars.layout);
        let len = ivars.storage.length();
        if len > 0 {
            ivars.storage.deleteCharactersInRange(NSRange::new(0, len));
        }
        ivars.shown.replace(Rc::default());
        ivars.follow.replace(None);
        ivars.picked.replace(None);
        ivars.offer.replace(None);
        ivars.layout.ivars().margins.borrow_mut().clear();
        if let Some(layer) = self.layer() {
            // SAFETY: setting CALayer.contents to nil releases any cached backing surface.
            unsafe { layer.setContents(None) };
        }
    }

    fn chosen(&self) -> Option<Selected> {
        let range = NSText::selectedRange(self);
        let shown = self.ivars().shown.borrow();
        selected(&shown, range.location, range.location + range.length)
    }

    /// Does what is offered with what is selected. False when nothing is, or nothing is offered.
    pub(crate) fn do_offered(&self) -> bool {
        let offer = self.ivars().offer.borrow().clone();
        match (offer, self.chosen()) {
            (Some(offer), Some(selected)) => {
                (offer.act)(selected);
                true
            }
            _ => false,
        }
    }

    /// The paragraph an event is beside, if one can be picked there.
    fn beside(&self, event: &NSEvent) -> Option<usize> {
        let ivars = self.ivars();
        ivars.picked.borrow().as_ref()?;
        let at = self.convertPoint_fromView(event.locationInWindow(), None);
        let inset = ivars.shown.borrow().first()?.inset;
        if at.x < 0.0 || at.x >= inset {
            return None;
        }
        self.paragraph_at(at)
    }

    fn pick(&self, lines: Option<(usize, usize)>) {
        self.ivars().layout.ivars().picking.set(lines);
        self.setNeedsDisplay(true);
    }

    fn paragraph_at(&self, at: NSPoint) -> Option<usize> {
        let ivars = self.ivars();
        let glyph = ivars
            .layout
            .glyphIndexForPoint_inTextContainer(at, &ivars.container);
        let unit = ivars.layout.characterIndexForGlyphAtIndex(glyph);
        let beside = ivars.layout.ivars();
        let margins = beside.margins.borrow();
        margins.partition_point(|it| it.0 <= unit).checked_sub(1)
    }

    fn hover(&self, at: Option<usize>) {
        if self.ivars().layout.ivars().hovered.replace(at) != at {
            self.setNeedsDisplay(true);
        }
    }

    /// Asks to hear of the pointer, where something can be picked.
    fn follow_pointer(&self) {
        let what = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveInKeyWindow
            | NSTrackingAreaOptions::InVisibleRect;
        let mine = self.trackingAreas();
        let is_mine = |it: &Retained<NSTrackingArea>| it.options() == what;
        if self.ivars().picked.borrow().is_none() || mine.iter().any(|it| is_mine(&it)) {
            return;
        }
        // SAFETY: the owner is the view itself, and there is nothing to tell besides.
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                self.bounds(),
                what,
                Some(self),
                None,
            )
        };
        self.addTrackingArea(&area);
    }

    fn pointed(&self, event: &NSEvent) -> Pointed {
        let at = self.convertPoint_fromView(event.locationInWindow(), None);
        Pointed {
            selected: self.chosen(),
            link: self.link_at(at),
        }
    }

    /// Where the words under a point lead.
    fn link_at(&self, at: NSPoint) -> Option<String> {
        let (layout, container) = (&self.ivars().layout, &self.ivars().container);
        let origin = self.textContainerOrigin();
        let at = NSPoint::new(at.x - origin.x, at.y - origin.y);
        // SAFETY: the share of a letter is not asked for, nor how far the link goes.
        let (glyph, link) = unsafe {
            let glyph = layout.glyphIndexForPoint_inTextContainer(at, container);
            let letter = layout.characterIndexForGlyphAtIndex(glyph);
            if letter >= self.ivars().storage.length() {
                return None;
            }
            let link = self.ivars().storage.attribute_atIndex_effectiveRange(
                NSLinkAttributeName,
                letter,
                std::ptr::null_mut(),
            );
            (glyph, link)
        };
        let place =
            layout.boundingRectForGlyphRange_inTextContainer(NSRange::new(glyph, 1), container);
        let is_on = at.x >= place.origin.x && at.x <= place.origin.x + place.size.width;
        let link = link.filter(|_| is_on)?.downcast::<NSString>().ok()?;
        Some(link.to_string())
    }

    /// The menu of the system with what the owner adds to it.
    fn with_own(
        &self,
        event: &NSEvent,
        menu: Option<Retained<NSMenu>>,
    ) -> Option<Retained<NSMenu>> {
        if let Some(make) = self.ivars().menu.borrow().clone() {
            return Some(self.own_menu(&make(self.pointed(event)), menu.as_deref()));
        }
        let offer = self.ivars().offer.borrow().clone();
        if let (Some(menu), Some(offer), Some(_)) = (&menu, offer, self.chosen()) {
            let item = crate::menu::plain(self.mtm(), &offer, sel!(takeOffer:));
            // SAFETY: the method is defined above and takes any sender.
            unsafe { item.setTarget(Some(self)) };
            menu.insertItem_atIndex(&item, 0);
            menu.insertItem_atIndex(&NSMenuItem::separatorItem(self.mtm()), 1);
        }
        menu
    }

    /// What the owner offers, and below that what the system does with text. It copies too, and
    /// once is enough.
    fn own_menu(&self, items: &[crate::menu::Item], system: Option<&NSMenu>) -> Retained<NSMenu> {
        let (menu, target) = crate::menu::build(items, self.mtm());
        self.ivars().chooses.replace(Some(target));
        let Some(system) = system.filter(|_| self.chosen().is_some()) else {
            return menu;
        };
        let theirs = system.itemArray();
        let theirs = theirs.iter().filter(|it| it.action() != Some(sel!(copy:)));
        let theirs: Vec<_> = theirs.collect();
        if !items.is_empty() && !theirs.is_empty() {
            menu.addItem(&NSMenuItem::separatorItem(self.mtm()));
        }
        for item in theirs {
            system.removeItem(&item);
            menu.addItem(&item);
        }
        menu
    }

    pub fn wraps(&self) -> bool {
        self.ivars().scroll.is_none()
    }

    /// What stands in the page: the text, or what it is moved sideways in.
    pub(crate) fn outer(&self) -> &NSView {
        match &self.ivars().scroll {
            Some(scroll) => scroll,
            None => self,
        }
    }

    /// Changes what differs, from the first paragraph that does. True when it may be higher now.
    pub fn show(&self, text: &Rich) -> bool {
        let ivars = self.ivars();
        ivars.follow.replace(text.follow.clone());
        ivars.picked.replace(text.picked.clone());
        ivars.offer.replace(text.offer.clone());
        ivars.menu.replace(text.menu.clone());
        self.follow_pointer();
        let recolored = ivars.color.replace(text.color) != text.color;
        let before = ivars.shown.borrow().clone();
        if recolored || before.is_empty() {
            // SAFETY: a colour, a cursor and a number are what these attributes ask for.
            unsafe {
                let looks =
                    NSMutableDictionary::<NSAttributedStringKey, objc2::runtime::AnyObject>::new();
                looks.insert(NSForegroundColorAttributeName, &text.links.color());
                looks.insert(NSCursorAttributeName, &NSCursor::pointingHandCursor());
                looks.insert(NSUnderlineStyleAttributeName, &NSNumber::new_isize(1));
                self.setLinkTextAttributes(Some(&looks));
            }
        }
        if !recolored && (Rc::ptr_eq(&before, &text.paragraphs) || *before == *text.paragraphs) {
            ivars.shown.replace(Rc::clone(&text.paragraphs));
            return false;
        }
        let same = if recolored {
            0
        } else {
            let pairs = before.iter().zip(text.paragraphs.iter());
            pairs.take_while(|it| it.0 == it.1).count()
        };
        let start = length(&before[..same]);
        let rest = NSMutableAttributedString::new();
        for (at, paragraph) in text.paragraphs.iter().enumerate().skip(same) {
            let above = at.checked_sub(1).map(|it| (&text.paragraphs[it], it == 0));
            rest.appendAttributedString(&attributed(paragraph, text.color, above));
        }
        let old = NSRange::new(start, ivars.storage.length().saturating_sub(start));
        ivars
            .storage
            .replaceCharactersInRange_withAttributedString(old, &rest);
        ivars.shown.replace(Rc::clone(&text.paragraphs));
        self.note_margins(&text.paragraphs);
        ivars.measured.set(None);
        self.setNeedsDisplay(true);
        true
    }

    fn note_margins(&self, paragraphs: &[Paragraph]) {
        let beside = self.ivars().layout.ivars();
        let mut start = 0;
        let margins = paragraphs.iter().map(|it| {
            let own = start;
            start += length(std::slice::from_ref(it)) + 1;
            Some((own, Rc::clone(it.margin.as_ref()?)))
        });
        // Either all paragraphs have one, or none.
        let margins: Option<Vec<_>> = margins.collect();
        beside.margins.replace(margins.unwrap_or_default());
        beside.hovered.set(None);
        beside
            .size
            .set(paragraphs.first().map_or(12.0, |it| it.size * 0.92));
    }

    /// How much room the text takes when it may be this wide.
    pub(crate) fn measure(&self, width: Option<f64>) -> NSSize {
        let ivars = self.ivars();
        let room = match width {
            Some(width) if self.wraps() => width.max(1.0),
            _ => ENDLESS,
        };
        if let Some((known, size)) = ivars.measured.get() {
            if known == room {
                return size;
            }
        }
        ivars.container.setContainerSize(NSSize::new(room, ENDLESS));
        ivars.layout.ensureLayoutForTextContainer(&ivars.container);
        let used = ivars.layout.usedRectForTextContainer(&ivars.container);
        let size = NSSize::new(used.size.width.ceil(), used.size.height.ceil());
        ivars.measured.set(Some((room, size)));
        size
    }

    /// Takes its place. Text that does not wrap can be wider than that.
    pub(crate) fn arrange(&self, size: NSSize) {
        let text = self.measure(Some(size.width));
        if self.wraps() {
            return;
        }
        let whole = NSSize::new(text.width.max(size.width), text.height.max(size.height));
        if self.frame().size != whole {
            self.setFrameSize(whole);
        }
    }

    /// The whole text, as it would be copied.
    pub(crate) fn plain(&self) -> String {
        self.ivars().storage.string().to_string()
    }

    /// How much higher a text is for the scroller below it.
    pub fn scroller() -> f64 {
        SCROLLER
    }
}

/// How long paragraphs are together, in UTF-16 units, with what is between them.
fn length(paragraphs: &[Paragraph]) -> usize {
    let one = |it: &Paragraph| {
        let marker = it.marker.as_ref().map_or(0, |it| units(it) + 1);
        marker + it.spans.iter().map(|it| units(&it.text)).sum::<usize>()
    };
    paragraphs.iter().map(one).sum::<usize>() + paragraphs.len().saturating_sub(1)
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::element::span;

    #[test]
    fn takes_what_is_selected() {
        let one = |text: &str, marker: Option<&str>| {
            let mut paragraph = Paragraph::new(vec![span(text)], 13.0, 20.0);
            paragraph.marker = marker.map(Into::into);
            paragraph
        };
        // 0 ab | 3 •⇥你😀 | 9 | 10 2.⇥cd
        let all = [
            one("ab", None),
            one("你😀", Some("•")),
            one("", None),
            one("cd", Some("2.")),
        ];
        let told = |from: usize, to: usize| {
            selected(&all, from, to).map(|it| (it.text, it.first, it.last))
        };
        assert_eq!(
            told(0, length(&all)),
            Some(("ab\n- 你😀\n\n2. cd".into(), 0, 3))
        );
        assert_eq!(told(1, 3), Some(("b".into(), 0, 0)));
        // From the middle of a paragraph its sign does not belong to it.
        assert_eq!(told(5, 6), Some(("你".into(), 1, 1)));
        assert_eq!(told(2, 4), None);
        assert_eq!(told(9, 9), None);
        assert_eq!(told(9, 10), None);
        assert_eq!(told(13, 14), Some(("c".into(), 3, 3)));
    }

    #[test]
    fn knows_where_paragraphs_begin() {
        let mut list = Paragraph::new(vec![span("你好"), span("😀")], 13.0, 20.0);
        list.marker = Some("•".into());
        let all = [
            Paragraph::new(vec![span("ab")], 13.0, 20.0),
            list,
            Paragraph::new(vec![], 13.0, 20.0),
        ];
        assert_eq!(length(&all[..0]), 0);
        assert_eq!(length(&all[..1]), 2);
        // The end of the first line, a bullet with its tab, two letters, and one that counts twice.
        assert_eq!(length(&all[..2]), 2 + 1 + 2 + 4);
        assert_eq!(length(&all), 10);
        let made = NSMutableAttributedString::new();
        for (at, it) in all.iter().enumerate() {
            let above = at.checked_sub(1).map(|it| (&all[it], it == 0));
            made.appendAttributedString(&attributed(it, Rgba::hex(0), above));
        }
        assert_eq!(made.length(), length(&all));
    }
}
