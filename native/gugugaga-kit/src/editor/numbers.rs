//! The numbers of the lines, and the bars that say which of them changed.

use objc2::rc::Retained;
use objc2::runtime::NSObjectProtocol;
use objc2::{define_class, msg_send, AnyThread, DefinedClass, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::*;
use std::cell::Cell;
use std::rc::Rc;

use super::core::{Attributes, Core};
use super::{font, EditorView, Look, Mark, ABOVE, BESIDE, FOLD_W};
use crate::theme::Rgba;

/// How wide the bar is that marks a line as changed.
const BAR: f64 = 3.0;
/// The plate that says that a line can be picked.
const PLATE: f64 = 16.0;

pub struct NumbersIvars {
    pub core: Rc<Core>,
    /// The line the pointer is beside.
    pub hovered: Cell<Option<usize>>,
    /// The pointer is anywhere inside the gutter (reveals open fold chevrons).
    pub hovered_gutter: Cell<bool>,
    /// Where the button was pressed, and where the pointer is now.
    pub picking: Cell<Option<(usize, usize)>>,
}

define_class!(
    /// The numbers of the lines, beside the text and moving with it.
    // SAFETY: NSView has no subclassing requirements, and this adds no Drop.
    #[unsafe(super(NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = NumbersIvars]
    pub struct Numbers;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for Numbers {}

    impl Numbers {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw(&self, _: NSRect) {
            self.paint();
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn pressed(&self, event: &NSEvent) {
            if let Some(line) = self.line_at(event) {
                if self.in_fold_strip(event) && self.is_foldable(line) {
                    if let Some(editor) = self.editor_view() {
                        editor.toggle_fold(line);
                    }
                    return;
                }
                if self.ivars().core.picks.get() {
                    self.ivars().picking.set(Some((line, line)));
                    self.setNeedsDisplay(true);
                }
            }
        }

        #[unsafe(method(mouseDragged:))]
        fn moved_on(&self, event: &NSEvent) {
            if let (Some((from, _)), Some(line)) = (self.ivars().picking.get(), self.line_at(event)) {
                self.ivars().picking.set(Some((from, line)));
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(mouseUp:))]
        fn let_go(&self, _: &NSEvent) {
            let Some((from, to)) = self.ivars().picking.take() else {
                return;
            };
            self.setNeedsDisplay(true);
            let number = self.ivars().core.listener.borrow().number.clone();
            if let Some(number) = number {
                number(from.min(to) + 1, from.max(to) + 1);
            }
        }

        #[unsafe(method(mouseMoved:))]
        fn pointer_moved(&self, event: &NSEvent) {
            let line = self.line_at(event).filter(|_| self.ivars().core.picks.get());
            let changed_gutter = !self.ivars().hovered_gutter.replace(true);
            if changed_gutter {
                self.setNeedsDisplay(true);
            }
            self.hover(line);
        }

        #[unsafe(method(mouseExited:))]
        fn pointer_left(&self, _: &NSEvent) {
            if self.ivars().hovered_gutter.replace(false) {
                self.setNeedsDisplay(true);
            }
            self.hover(None);
        }

        #[unsafe(method(updateTrackingAreas))]
        fn track(&self) {
            // SAFETY: the superclass takes nothing either.
            unsafe {
                let _: () = msg_send![super(self), updateTrackingAreas];
            }
            self.follow_pointer();
        }

        #[unsafe(method_id(menuForEvent:))]
        fn menu(&self, event: &NSEvent) -> Option<Retained<NSMenu>> {
            let open = self.ivars().core.listener.borrow().beside.clone();
            // SAFETY: called on the main thread.
            let editor = unsafe { self.superview() };
            if let (Some(open), Some(line), Some(editor)) = (open, self.line_at(event), editor) {
                let at = editor.convertPoint_fromView(event.locationInWindow(), None);
                open(line + 1, at.x, at.y);
            }
            None
        }
    }
);

impl Numbers {
    fn editor_view(&self) -> Option<Retained<EditorView>> {
        // SAFETY: called on the main thread.
        unsafe { self.superview() }.and_then(|it| it.downcast::<EditorView>().ok())
    }

    fn fold_strip(&self) -> f64 {
        let core = &self.ivars().core;
        if core.look.borrow().folds && !core.folds.borrow().off {
            FOLD_W
        } else {
            0.0
        }
    }

    fn in_fold_strip(&self, event: &NSEvent) -> bool {
        let fw = self.fold_strip();
        if fw <= 0.0 {
            return false;
        }
        let at = self.convertPoint_fromView(event.locationInWindow(), None);
        at.x >= self.bounds().size.width - fw - 6.0
    }

    fn is_foldable(&self, line: usize) -> bool {
        let core = &self.ivars().core;
        if core.folds.borrow().off || !core.look.borrow().folds {
            return false;
        }
        let regions = core.regions();
        let at = regions.partition_point(|it| it.start < line);
        regions.get(at).is_some_and(|it| it.start == line)
    }

    fn paint_chevron(&self, x: f64, y: f64, height: f64, closed: bool, color: Rgba) {
        let cx = x + FOLD_W * 0.5;
        let cy = y + height * 0.5;
        let path = NSBezierPath::bezierPath();
        path.setLineWidth(1.3);
        path.setLineCapStyle(NSLineCapStyle::Round);
        path.setLineJoinStyle(NSLineJoinStyle::Round);
        if closed {
            path.moveToPoint(NSPoint::new(cx - 2.0, cy - 3.5));
            path.lineToPoint(NSPoint::new(cx + 2.0, cy));
            path.lineToPoint(NSPoint::new(cx - 2.0, cy + 3.5));
        } else {
            path.moveToPoint(NSPoint::new(cx - 3.5, cy - 1.5));
            path.lineToPoint(NSPoint::new(cx, cy + 2.0));
            path.lineToPoint(NSPoint::new(cx + 3.5, cy - 1.5));
        }
        color.color().setStroke();
        path.stroke();
    }

    fn line_at(&self, event: &NSEvent) -> Option<usize> {
        let core = &self.ivars().core;
        let at = self.convertPoint_fromView(event.locationInWindow(), None);
        let y = at.y + self.scrolled() - ABOVE;
        let mut lines = core.lines_in(y, 1.0);
        let place = |line: &usize| {
            let own = core.frame(*line);
            own.origin.y <= y && y < own.origin.y + own.size.height
        };
        lines.find(|it| !core.between.borrow().is_hidden(*it) && place(it))
    }

    fn hover(&self, line: Option<usize>) {
        if self.ivars().hovered.replace(line) != line {
            self.setNeedsDisplay(true);
        }
    }

    fn follow_pointer(&self) {
        if self.trackingAreas().count() > 0 {
            return;
        }
        let what = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveInKeyWindow
            | NSTrackingAreaOptions::InVisibleRect;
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

    /// Says that a note can be made here.
    fn paint_plate(&self, y: f64, height: f64) {
        let plate = NSRect::new(
            NSPoint::new(3.0, y + (height - PLATE) / 2.0),
            NSSize::new(PLATE, PLATE),
        );
        NSColor::controlAccentColor().setFill();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(plate, 4.0, 4.0).fill();
        NSColor::whiteColor().setFill();
        let (x, y) = (plate.origin.x + PLATE / 2.0, plate.origin.y + PLATE / 2.0);
        for (wide, high) in [(8.0, 1.5), (1.5, 8.0)] {
            NSRectFill(NSRect::new(
                NSPoint::new(x - wide / 2.0, y - high / 2.0),
                NSSize::new(wide, high),
            ));
        }
    }

    /// How far the text beside it was scrolled.
    fn scrolled(&self) -> f64 {
        // SAFETY: called on the main thread.
        let editor = unsafe { self.superview() }.and_then(|it| it.downcast::<EditorView>().ok());
        let scroll = editor.and_then(|it| it.ivars().parts.get().map(|it| it.scroll.clone()));
        scroll.map_or(0.0, |it| it.contentView().bounds().origin.y)
    }

    fn paint(&self) {
        let ivars = self.ivars();
        let core = &ivars.core;
        let between = core.between.borrow();
        let picked = ivars.picking.get();
        let look = core.look.borrow();
        let size = self.bounds().size;
        let above = self.scrolled() - ABOVE;
        let caret = core.caret.get();
        let letters = core.line.get().1;
        let plain = numbers_look(&look, look.numbers);
        let strong = numbers_look(&look, look.text);
        let marks = core.marks.borrow();
        let fold_w = self.fold_strip();
        let show_folds = fold_w > 0.0;
        let regions = show_folds.then(|| core.regions());
        let folds = core.folds.borrow();
        let gutter_hovered = ivars.hovered_gutter.get();
        for line in core.lines_in(above, size.height) {
            // An empty end says nothing after lines that are left out.
            let ends = line > 0 && between.is_hidden(line - 1) && core.is_after_all(line);
            if ends || between.is_hidden(line) {
                continue;
            }
            let place = core.frame(line);
            let y = place.origin.y - above;
            let whole = NSRect::new(
                NSPoint::new(0.0, y),
                NSSize::new(size.width, place.size.height),
            );
            let tint = between.tint(line);
            let is_picked = picked.is_some_and(|(a, b)| (a.min(b)..=a.max(b)).contains(&line));
            let back = is_picked.then_some(look.here).or(tint.map(|it| it.color));
            if let Some(back) = back {
                back.color().setFill();
                NSRectFillUsingOperation(whole, NSCompositingOperation::SourceOver);
            }
            let number = NSString::from_str(&(line + 1).to_string());
            let how = if line == caret { &strong } else { &plain };
            // SAFETY: the attributes have the types they ask for.
            let wide = unsafe { number.sizeWithAttributes(Some(how)) };
            // Numbers stand on the same line as the first letters beside them.
            let rise = letters - (wide.height * 0.78);
            let at = NSPoint::new(size.width - BESIDE - fold_w - wide.width, y + rise);
            // SAFETY: as above, and this is called while drawing.
            unsafe { number.drawAtPoint_withAttributes(at, Some(how)) };
            if let Some(tint) = tint.filter(|it| !it.sign.is_empty()) {
                let sign = NSString::from_str(tint.sign);
                let at = NSPoint::new(size.width - BESIDE + 3.0, y + rise);
                // SAFETY: as above.
                unsafe { sign.drawAtPoint_withAttributes(at, Some(&plain)) };
            }
            if let Some(regions) = &regions {
                let idx = regions.partition_point(|it| it.start < line);
                if regions.get(idx).is_some_and(|it| it.start == line) {
                    let closed = folds.is_closed(line);
                    if closed || gutter_hovered {
                        let color = if closed { look.text } else { look.numbers };
                        self.paint_chevron(
                            size.width - fold_w - 5.0,
                            y,
                            core.line.get().0,
                            closed,
                            color,
                        );
                    }
                }
            }
            let is_here = ivars.hovered.get() == Some(line) && picked.is_none();
            if is_here && core.picks.get() {
                self.paint_plate(y, core.line.get().0);
            }
            if !between.tints.is_empty() {
                // The colours say more than bars would.
                continue;
            }
            let first = marks.partition_point(|it| it.0 < line + 1);
            for (_, mark) in marks[first..].iter().take_while(|it| it.0 == line + 1) {
                let (color, top, height) = match mark {
                    Mark::Added => (look.added, y, place.size.height),
                    Mark::Changed => (look.changed, y, place.size.height),
                    Mark::Removed => (look.removed, y - 2.0, 4.0),
                };
                color.color().setFill();
                let bar = NSRect::new(
                    NSPoint::new(size.width - BAR - 3.0, top),
                    NSSize::new(BAR, height),
                );
                NSRectFillUsingOperation(bar, NSCompositingOperation::SourceOver);
            }
        }
    }
}

fn numbers_look(look: &Look, color: Rgba) -> Retained<Attributes> {
    let font = font(&look.font, (look.size * 0.92).max(9.0), 400);
    // SAFETY: a font and a colour are what these attributes ask for.
    unsafe {
        NSDictionary::from_slices::<NSString>(
            &[NSFontAttributeName, NSForegroundColorAttributeName],
            &[font.as_ref(), color.color().as_ref()],
        )
    }
}
