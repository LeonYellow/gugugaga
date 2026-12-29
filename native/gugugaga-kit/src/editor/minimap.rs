//! Compact code minimap on the right side of the editor.

use objc2::{
    define_class, msg_send, runtime::NSObjectProtocol, AnyThread, DefinedClass, MainThreadOnly,
};
use objc2_app_kit::*;
use objc2_foundation::*;
use std::cell::Cell;
use std::rc::Rc;

use super::core::Core;
use super::{EditorView, Mark, Severity};

pub const WIDTH: f64 = 72.0;
const BAR_MAX_COLS: f64 = 100.0;
const STEP: f64 = 2.0;

pub struct MinimapIvars {
    pub core: Rc<Core>,
    pub dragging: Cell<bool>,
    pub hovered: Cell<bool>,
}

define_class!(
    // SAFETY: NSView has no subclassing requirements, and this adds no Drop.
    #[unsafe(super(NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = MinimapIvars]
    pub struct Minimap;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for Minimap {}

    impl Minimap {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw(&self, _: NSRect) {
            self.paint();
        }

        #[unsafe(method(mouseDown:))]
        fn pressed(&self, event: &NSEvent) {
            self.ivars().dragging.set(true);
            self.jump_from(event);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseDragged:))]
        fn dragged(&self, event: &NSEvent) {
            self.jump_from(event);
        }

        #[unsafe(method(mouseUp:))]
        fn released(&self, _: &NSEvent) {
            self.ivars().dragging.set(false);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseEntered:))]
        fn entered(&self, _: &NSEvent) {
            self.ivars().hovered.set(true);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseExited:))]
        fn exited(&self, _: &NSEvent) {
            self.ivars().hovered.set(false);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(updateTrackingAreas))]
        fn track(&self) {
            // SAFETY: superclass takes nothing.
            unsafe {
                let _: () = msg_send![super(self), updateTrackingAreas];
            }
            if self.trackingAreas().count() > 0 {
                return;
            }
            let what = NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::ActiveInKeyWindow
                | NSTrackingAreaOptions::InVisibleRect;
            // SAFETY: owner is self, no userInfo.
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
    }
);

impl Minimap {
    fn editor(&self) -> Option<objc2::rc::Retained<EditorView>> {
        // SAFETY: called on the main thread.
        unsafe { self.superview() }.and_then(|it| it.downcast::<EditorView>().ok())
    }

    fn jump_from(&self, event: &NSEvent) {
        let Some(editor) = self.editor() else { return };
        let Some(parts) = editor.ivars().parts.get() else {
            return;
        };
        let height = self.bounds().size.height.max(1.0);
        let at = self.convertPoint_fromView(event.locationInWindow(), None);
        let count = self.ivars().core.lines.borrow().count().max(1);
        let doc_h = parts.text.frame().size.height.max(1.0);
        let clip = parts.scroll.contentView();
        let view_h = clip.bounds().size.height;
        let max_scroll = (doc_h - view_h).max(0.0);
        let map_h = (count as f64 * STEP).min(height);
        let frac = (at.y / map_h.max(1.0)).clamp(0.0, 1.0);
        let target_y = if count as f64 * STEP > height {
            frac * max_scroll
        } else {
            (frac * doc_h - view_h / 2.0).clamp(0.0, max_scroll)
        };
        clip.scrollToPoint(NSPoint::new(clip.bounds().origin.x, target_y));
        parts.scroll.reflectScrolledClipView(&clip);
    }

    fn paint(&self) {
        let ivars = self.ivars();
        let core = &ivars.core;
        let look = core.look.borrow().clone();
        let size = self.bounds().size;
        look.background.color().setFill();
        NSRectFill(self.bounds());
        look.border.color().setFill();
        NSRectFillUsingOperation(
            NSRect::new(NSPoint::ZERO, NSSize::new(1.0, size.height)),
            NSCompositingOperation::SourceOver,
        );
        let count = core.lines.borrow().count().max(1);
        let (scroll_y, view_h, doc_h) = self
            .editor()
            .and_then(|e| {
                let parts = e.ivars().parts.get()?;
                let bounds = parts.scroll.contentView().bounds();
                Some((
                    bounds.origin.y,
                    bounds.size.height,
                    parts.text.frame().size.height.max(1.0),
                ))
            })
            .unwrap_or((0.0, size.height, size.height));
        let max_rows = (size.height / STEP).floor().max(1.0) as usize;
        let first_line = if count > max_rows {
            let max_scroll = (doc_h - view_h).max(1.0);
            let ratio = (scroll_y / max_scroll).clamp(0.0, 1.0);
            ((count - max_rows) as f64 * ratio).round() as usize
        } else {
            0
        };
        let shown_lines = count.min(max_rows);
        let bar_color = look.text.alpha(0.28).color();
        bar_color.setFill();
        let avail_w = (size.width - 10.0).max(10.0);
        for row in 0..shown_lines {
            let line = first_line + row;
            let text = core.line_text(line);
            let trimmed_start = text.len() - text.trim_start().len();
            let trimmed_end = text.trim_end().len();
            if trimmed_end <= trimmed_start {
                continue;
            }
            let lead = text[..trimmed_start]
                .chars()
                .map(|c| if c == '\t' { 4.0 } else { 1.0 })
                .sum::<f64>();
            let body = text[trimmed_start..trimmed_end].chars().count() as f64;
            let x = 6.0 + (lead / BAR_MAX_COLS * avail_w).min(avail_w - 2.0);
            let w = (body / BAR_MAX_COLS * avail_w).clamp(2.0, (avail_w + 6.0 - x).max(2.0));
            let y = row as f64 * STEP;
            NSRectFillUsingOperation(
                NSRect::new(NSPoint::new(x, y), NSSize::new(w, 1.2)),
                NSCompositingOperation::SourceOver,
            );
        }
        // Git change ticks.
        let marks = core.marks.borrow();
        for &(line_1, mark) in marks.iter() {
            let line = line_1.saturating_sub(1);
            if line < first_line || line >= first_line + shown_lines {
                continue;
            }
            let color = match mark {
                Mark::Added => look.added,
                Mark::Changed => look.changed,
                Mark::Removed => look.removed,
            };
            color.color().setFill();
            let y = (line - first_line) as f64 * STEP;
            NSRectFillUsingOperation(
                NSRect::new(NSPoint::new(size.width - 3.0, y), NSSize::new(3.0, STEP)),
                NSCompositingOperation::SourceOver,
            );
        }
        // Search match ticks.
        let found = core.found.borrow();
        if !found.is_empty() {
            look.found.alpha(0.9).color().setFill();
            let lines = core.lines.borrow();
            for range in found.iter() {
                let line = lines.at(range.start);
                if line >= first_line && line < first_line + shown_lines {
                    let y = (line - first_line) as f64 * STEP;
                    NSRectFillUsingOperation(
                        NSRect::new(NSPoint::new(1.0, y), NSSize::new(size.width - 1.0, STEP)),
                        NSCompositingOperation::SourceOver,
                    );
                }
            }
        }
        // Problem ticks.
        let problems = core.problems.borrow();
        if !problems.is_empty() {
            let lines = core.lines.borrow();
            for prob in problems.iter() {
                let line = lines.at(prob.place.start);
                if line >= first_line && line < first_line + shown_lines {
                    let color = match prob.severity {
                        Severity::Error => look.error,
                        Severity::Warning => look.warning,
                    };
                    color.color().setFill();
                    let y = (line - first_line) as f64 * STEP;
                    NSRectFillUsingOperation(
                        NSRect::new(NSPoint::new(size.width - 6.0, y), NSSize::new(4.0, STEP)),
                        NSCompositingOperation::SourceOver,
                    );
                }
            }
        }
        // Viewport slider.
        let map_h = shown_lines as f64 * STEP;
        let (slider_y, slider_h) = if count > max_rows {
            let frac_y = (scroll_y / doc_h).clamp(0.0, 1.0);
            let frac_h = (view_h / doc_h).clamp(0.06, 1.0);
            let h = (frac_h * map_h).max(18.0).min(map_h);
            let y = (frac_y * map_h).min((map_h - h).max(0.0));
            (y, h)
        } else {
            let lh = core.line.get().0.max(1.0);
            let start_line = (scroll_y / lh).clamp(0.0, count as f64);
            let span_lines = (view_h / lh).clamp(1.0, count as f64);
            (start_line * STEP, (span_lines * STEP).min(map_h))
        };
        let alpha = if ivars.dragging.get() || ivars.hovered.get() {
            0.16
        } else {
            0.09
        };
        look.text.alpha(alpha).color().setFill();
        NSRectFillUsingOperation(
            NSRect::new(
                NSPoint::new(1.0, slider_y),
                NSSize::new((size.width - 1.0).max(0.0), slider_h),
            ),
            NSCompositingOperation::SourceOver,
        );
    }
}
