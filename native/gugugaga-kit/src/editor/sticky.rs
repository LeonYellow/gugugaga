//! Sticky scroll: up to five enclosing scope headers pinned to the top of the editor viewport.

#[cfg(target_os = "macos")]
use objc2::{
    define_class, msg_send, runtime::NSObjectProtocol, AnyThread, DefinedClass, MainThreadOnly,
};
#[cfg(target_os = "macos")]
use objc2_app_kit::*;
#[cfg(target_os = "macos")]
use objc2_foundation::*;
#[cfg(target_os = "macos")]
use std::cell::{Cell, RefCell};
use std::ops::Range;
#[cfg(target_os = "macos")]
use std::rc::Rc;

#[cfg(target_os = "macos")]
use super::core::Core;
#[cfg(target_os = "macos")]
use super::{font, EditorView, Look, ABOVE, BESIDE};

/// At most this many enclosing headers stay pinned at once.
const MAX: usize = 5;

/// Computes the enclosing scope header lines (outermost first) for a viewport whose top line is
/// `top_line`. `visible_at` maps a visual line index back to the next line not hidden by folds.
pub fn scopes(
    regions: &[Range<usize>],
    top_line: usize,
    visible_at: impl Fn(usize) -> usize,
) -> Vec<usize> {
    let mut picked: Vec<usize> = Vec::new();
    for depth in 0..MAX {
        let probe = visible_at(top_line.saturating_add(depth));
        let next = regions
            .iter()
            .filter(|r| r.start < probe && r.end > probe + 1 && !picked.contains(&r.start))
            .map(|r| r.start)
            .next();
        match next {
            Some(line) => picked.push(line),
            None => break,
        }
    }
    picked
}

#[cfg(target_os = "macos")]
pub struct StickyIvars {
    pub core: Rc<Core>,
    pub lines: RefCell<Vec<usize>>,
    pub scroll_x: Cell<f64>,
    pub numbers_width: Cell<f64>,
    pub hovered: Cell<Option<usize>>,
}

#[cfg(target_os = "macos")]
define_class!(
    /// Pinned header lines above the scrolling text.
    // SAFETY: NSView has no subclassing requirements, and this adds no Drop.
    #[unsafe(super(NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = StickyIvars]
    pub struct Sticky;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for Sticky {}

    impl Sticky {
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
            let at = self.convertPoint_fromView(event.locationInWindow(), None);
            let lh = self.ivars().core.line.get().0.max(1.0);
            let row = (at.y / lh) as usize;
            let line = self.ivars().lines.borrow().get(row).copied();
            if let Some(line) = line {
                // SAFETY: called on the main thread.
                if let Some(editor) = unsafe { self.superview() }
                    .and_then(|it| it.downcast::<EditorView>().ok())
                {
                    editor.jump_to_line(line);
                }
            }
        }

        #[unsafe(method(mouseMoved:))]
        fn moved(&self, event: &NSEvent) {
            let at = self.convertPoint_fromView(event.locationInWindow(), None);
            let lh = self.ivars().core.line.get().0.max(1.0);
            let row = (at.y / lh) as usize;
            let count = self.ivars().lines.borrow().len();
            let hovered = (row < count).then_some(row);
            if self.ivars().hovered.replace(hovered) != hovered {
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(mouseExited:))]
        fn exited(&self, _: &NSEvent) {
            if self.ivars().hovered.take().is_some() {
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(updateTrackingAreas))]
        fn track(&self) {
            // SAFETY: the superclass takes nothing either.
            unsafe {
                let _: () = msg_send![super(self), updateTrackingAreas];
            }
            if self.trackingAreas().count() > 0 {
                return;
            }
            let what = NSTrackingAreaOptions::MouseMoved
                | NSTrackingAreaOptions::MouseEnteredAndExited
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

#[cfg(target_os = "macos")]
impl Sticky {
    /// Updates active sticky headers for the current scroll position and returns the height needed.
    pub fn update(&self, top_y: f64, scroll_x: f64, numbers_width: f64) -> f64 {
        let ivars = self.ivars();
        let core = &ivars.core;
        let show = core.look.borrow().sticky
            && !core.folds.borrow().off
            && core.between.borrow().tints.is_empty()
            && top_y > ABOVE;
        let new_lines = if show {
            let top_line = core.lines_in(top_y - ABOVE, 1.0).start;
            let regions = core.regions();
            let between = core.between.borrow();
            scopes(&regions, top_line, |l| between.gap(l).map_or(l, |g| g.end))
        } else {
            Vec::new()
        };
        let moved_x = (ivars.scroll_x.replace(scroll_x) - scroll_x).abs() > 0.5;
        let moved_nw = (ivars.numbers_width.replace(numbers_width) - numbers_width).abs() > 0.5;
        let changed = *ivars.lines.borrow() != new_lines;
        if changed {
            ivars.lines.replace(new_lines);
            ivars.hovered.set(None);
        }
        if changed || moved_x || moved_nw {
            self.setNeedsDisplay(true);
        }
        let count = ivars.lines.borrow().len();
        if count == 0 {
            0.0
        } else {
            count as f64 * core.line.get().0 + 1.0
        }
    }

    fn paint(&self) {
        let ivars = self.ivars();
        let lines = ivars.lines.borrow();
        if lines.is_empty() {
            return;
        }
        let core = &ivars.core;
        let look = core.look.borrow().clone();
        let size = self.bounds().size;
        let lh = core.line.get().0;
        let baseline_room = core.line.get().1;
        let nw = ivars.numbers_width.get();
        let scroll_x = ivars.scroll_x.get();
        look.background.color().setFill();
        NSRectFill(self.bounds());
        let plain_num = num_attrs(&look);
        let base_font = font(&look.font, look.size, look.weight);
        let base_h = base_font.ascender() - base_font.descender();
        let text_y_off = (lh - base_h) / 2.0;
        let hovered = ivars.hovered.get();
        let fold_w = if look.folds && !core.folds.borrow().off {
            super::FOLD_W
        } else {
            0.0
        };
        for (idx, &line) in lines.iter().enumerate() {
            let y = idx as f64 * lh;
            if hovered == Some(idx) {
                look.line.color().setFill();
                NSRectFillUsingOperation(
                    NSRect::new(NSPoint::new(0.0, y), NSSize::new(size.width, lh)),
                    NSCompositingOperation::SourceOver,
                );
            }
            let num = NSString::from_str(&(line + 1).to_string());
            // SAFETY: attributes match expected AppKit dictionary types.
            let num_w = unsafe { num.sizeWithAttributes(Some(&plain_num)).width };
            let rise = baseline_room - (look.size * 0.78);
            // SAFETY: called during drawRect:.
            unsafe {
                num.drawAtPoint_withAttributes(
                    NSPoint::new((nw - BESIDE - fold_w - num_w).max(4.0), y + rise),
                    Some(&plain_num),
                );
            }
            let text = core.line_text(line);
            let x = nw - scroll_x;
            let clip_rect = NSRect::new(
                NSPoint::new(nw, y),
                NSSize::new((size.width - nw).max(0.0), lh),
            );
            NSGraphicsContext::saveGraphicsState_class();
            NSBezierPath::bezierPathWithRect(clip_rect).addClip();
            let attrs = default_attrs(&base_font, look.text);
            let ns_text = NSString::from_str(&text);
            // SAFETY: attrs come from Core and match expected AppKit dictionary types.
            let drawn = unsafe {
                NSMutableAttributedString::initWithString_attributes(
                    NSMutableAttributedString::alloc(),
                    &ns_text,
                    Some(&attrs),
                )
            };
            if let Some(parts) = core.read(line) {
                for (kind, range) in parts {
                    if let Some(part_attrs) = core.attributes(kind) {
                        let end = range.end.min(ns_text.length());
                        if range.start < end {
                            let r = NSRange::new(range.start, end - range.start);
                            // SAFETY: range is clamped inside drawn's length, attrs come from Core.
                            unsafe { drawn.addAttributes_range(&part_attrs, r) };
                        }
                    }
                }
            }
            drawn.drawAtPoint(NSPoint::new(x, y + text_y_off));
            NSGraphicsContext::restoreGraphicsState_class();
        }
        // Bottom 1pt divider.
        look.border.color().setFill();
        NSRectFillUsingOperation(
            NSRect::new(
                NSPoint::new(0.0, size.height - 1.0),
                NSSize::new(size.width, 1.0),
            ),
            NSCompositingOperation::SourceOver,
        );
    }
}

#[cfg(target_os = "macos")]
fn num_attrs(look: &Look) -> objc2::rc::Retained<super::core::Attributes> {
    let f = font(&look.font, (look.size * 0.92).max(9.0), 400);
    // SAFETY: font and color match AppKit attribute key types.
    unsafe {
        NSDictionary::from_slices::<NSString>(
            &[NSFontAttributeName, NSForegroundColorAttributeName],
            &[f.as_ref(), look.numbers.color().as_ref()],
        )
    }
}

#[cfg(target_os = "macos")]
fn default_attrs(
    f: &NSFont,
    color: crate::theme::Rgba,
) -> objc2::rc::Retained<super::core::Attributes> {
    // SAFETY: font and color match AppKit attribute key types.
    unsafe {
        NSDictionary::from_slices::<NSString>(
            &[NSFontAttributeName, NSForegroundColorAttributeName],
            &[f.as_ref(), color.color().as_ref()],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_enclosing_scopes_and_peels_off_at_end() {
        let regions = vec![0..20, 2..15, 4..10, 6..9, 7..9];
        assert_eq!(scopes(&regions, 0, |l| l), Vec::<usize>::new());
        assert_eq!(scopes(&regions, 1, |l| l), vec![0]);
        assert_eq!(scopes(&regions, 3, |l| l), vec![0, 2, 4]);
        assert_eq!(scopes(&regions, 8, |l| l), vec![0, 2]);
        // At line 14 region 2..15 is about to end.
        assert_eq!(scopes(&regions, 14, |l| l), vec![0]);
        assert_eq!(scopes(&regions, 20, |l| l), Vec::<usize>::new());
    }
}
