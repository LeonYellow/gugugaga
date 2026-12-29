//! The text itself: the system's own text view, which knows a few more keys here.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, Sel};
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::*;
use std::ops::Range;
use std::rc::Rc;

use super::carets::{Caret, Carets};
use super::core::Core;
use super::scan;
use super::vim::{Action as VimAction, Mode as VimMode};
use super::{font, EditorView, Severity, ABOVE};
use crate::theme::Rgba;
use crate::typing;

define_class!(
    // SAFETY: NSTextView may be subclassed, and this adds no Drop.
    #[unsafe(super(NSTextView, NSText, NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Rc<Core>]
    pub struct CodeText;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for CodeText {}

    impl CodeText {
        /// Each editor has its own, so that one does not take back what was done in another.
        #[unsafe(method_id(undoManager))]
        fn own_undo(&self) -> Option<Retained<NSUndoManager>> {
            Some(self.ivars().undo.clone())
        }

        #[unsafe(method(undo:))]
        fn undo(&self, _: Option<&AnyObject>) {
            if self.isEditable() {
                self.ivars().undo.undo();
            }
        }

        #[unsafe(method(redo:))]
        fn redo(&self, _: Option<&AnyObject>) {
            if self.isEditable() {
                self.ivars().undo.redo();
            }
        }

        #[unsafe(method(drawViewBackgroundInRect:))]
        fn draw_background(&self, rect: NSRect) {
            // SAFETY: the superclass takes the same rectangle.
            unsafe {
                let _: () = msg_send![super(self), drawViewBackgroundInRect: rect];
            }
            self.paint_behind();
        }

        #[unsafe(method(drawRect:))]
        fn draw(&self, rect: NSRect) {
            // SAFETY: the superclass takes the same rectangle.
            unsafe {
                let _: () = msg_send![super(self), drawRect: rect];
            }
            self.paint_overlays();
            if self.ivars().late.get().is_some() {
                self.catch_up_soon();
            }
        }

        /// The colours of a long text take a while, in which the user can go on.
        #[unsafe(method(catchUp))]
        fn catch_up(&self) {
            if self.ivars().late.get().is_none() {
                return;
            }
            if self.ivars().catch_up() {
                self.setNeedsDisplay(true);
            } else {
                self.catch_up_soon();
            }
        }

        #[unsafe(method(hoverTick))]
        fn hover_tick(&self) {
            let core = self.ivars();
            core.hover_armed.set(false);
            let Some((unit, x, y)) = core.hover_unit.get() else {
                return;
            };
            let cb = core.listener.borrow().hover.clone();
            if let Some(cb) = cb {
                cb(unit, x, y);
            }
        }

        #[unsafe(method(insertText:replacementRange:))]
        fn insert_text(&self, text: &AnyObject, range: NSRange) {
            if !self.isEditable() || NSTextInputClient::hasMarkedText(&**self) {
                // SAFETY: forward unchanged to NSTextView for IME or non-editable views.
                unsafe {
                    let _: () =
                        msg_send![super(self), insertText: text, replacementRange: range];
                }
                return;
            }
            let plain = if let Some(s) = text.downcast_ref::<NSString>() {
                s.to_string()
            } else if let Some(attr) = text.downcast_ref::<NSAttributedString>() {
                attr.string().to_string()
            } else {
                // SAFETY: fallback to superclass for unknown text objects.
                unsafe {
                    let _: () =
                        msg_send![super(self), insertText: text, replacementRange: range];
                }
                return;
            };
            if self.ivars().look.borrow().vim
                && self.isEditable()
                && self.ivars().vim.borrow().mode() != VimMode::Insert
            {
                let mut rest = plain.as_str();
                while !rest.is_empty() {
                    if self.ivars().vim.borrow().mode() == VimMode::Insert {
                        break;
                    }
                    let ch = rest.chars().next().unwrap();
                    let ch_str = &rest[..ch.len_utf8()];
                    rest = &rest[ch.len_utf8()..];
                    self.apply_vim(ch_str, ch_str, false);
                }
                if !rest.is_empty() {
                    let rem = NSString::from_str(rest);
                    // SAFETY: forward remainder after switching into Insert mode mid-string.
                    unsafe {
                        let _: () = msg_send![
                            super(self),
                            insertText: rem.as_ref() as &AnyObject,
                            replacementRange: range
                        ];
                    }
                }
                return;
            }
            if self.ivars().carets.borrow().is_many() && range.location == NSNotFound as usize {
                self.multi_insert(&plain);
                self.maybe_complete(&plain);
                return;
            }
            if range.location == NSNotFound as usize && plain.chars().count() == 1 {
                if let Some(ch) = plain.chars().next() {
                    if self.auto_close(ch) {
                        self.maybe_complete(&plain);
                        return;
                    }
                }
            }
            // SAFETY: forward to superclass.
            unsafe {
                let _: () = msg_send![super(self), insertText: text, replacementRange: range];
            }
            self.maybe_complete(&plain);
        }

        #[unsafe(method(deleteBackward:))]
        fn delete_backward(&self, sender: Option<&AnyObject>) {
            if !self.isEditable() {
                return;
            }
            if self.ivars().carets.borrow().is_many() {
                self.multi_delete(false);
                return;
            }
            let sel = self.selection();
            if sel.length == 0 && sel.location > 0 && sel.location < self.ivars().length() {
                let core = self.ivars();
                let before = core.part(sel.location - 1, sel.location).chars().next();
                let after = core.part(sel.location, sel.location + 1).chars().next();
                if let (Some(a), Some(b)) = (before, after) {
                    let is_pair = matches!((a, b), ('(', ')') | ('[', ']') | ('{', '}'))
                        || (a == b && core.reader.borrow().quotes().contains(a));
                    if is_pair && core.closers.borrow().contains(&sel.location) {
                        self.put(NSRange::new(sel.location - 1, 2), "");
                        self.setSelectedRange(NSRange::new(sel.location - 1, 0));
                        return;
                    }
                }
            }
            // SAFETY: forward to superclass.
            unsafe {
                let _: () = msg_send![super(self), deleteBackward: sender];
            }
        }

        #[unsafe(method(deleteForward:))]
        fn delete_forward(&self, sender: Option<&AnyObject>) {
            if !self.isEditable() {
                return;
            }
            if self.ivars().carets.borrow().is_many() {
                self.multi_delete(true);
                return;
            }
            // SAFETY: forward to superclass.
            unsafe {
                let _: () = msg_send![super(self), deleteForward: sender];
            }
        }

        #[unsafe(method(insertNewline:))]
        fn new_line(&self, _: Option<&AnyObject>) {
            if self.ivars().carets.borrow().is_many() {
                return self.multi_insert("\n");
            }
            let core = self.ivars();
            let selected = self.selection();
            let (start, end) = {
                let lines = core.lines.borrow();
                let last = lines.at(selected.location + selected.length);
                (lines.start(lines.at(selected.location)), lines.end(last))
            };
            let before = core.part(start, selected.location);
            let after = core.part(selected.location + selected.length, end);
            let (text, back) = typing::new_line(&before, &after, &core.step.borrow());
            let caret = selected.location + text.encode_utf16().count() - back;
            self.put(selected, &text);
            self.setSelectedRange(NSRange::new(caret, 0));
        }

        #[unsafe(method(insertTab:))]
        fn tab(&self, _: Option<&AnyObject>) {
            if self.ivars().carets.borrow().is_many() {
                let step = self.ivars().step.borrow().clone();
                return self.multi_insert(&step);
            }
            let core = self.ivars();
            let selected = self.selection();
            let step = core.step.borrow().clone();
            let (line, last, start) = {
                let lines = core.lines.borrow();
                let line = lines.at(selected.location);
                let last = lines.at(selected.location + selected.length);
                (line, last, lines.start(line))
            };
            if line != last {
                return self.change_lines(|it| typing::indented(it, &step));
            }
            if step == "\t" {
                return self.put(selected, "\t");
            }
            let column = core.part(start, selected.location).chars().count();
            self.put(selected, &step[column % step.len()..]);
        }

        /// It would follow a text whose first line has room above it.
        #[unsafe(method(textContainerOrigin))]
        fn begins_at(&self) -> NSPoint {
            NSPoint::new(0.0, ABOVE)
        }

        #[unsafe(method(insertBacktab:))]
        fn back_tab(&self, _: Option<&AnyObject>) {
            let step = self.ivars().step.borrow().clone();
            self.change_lines(|it| typing::outdented(it, &step));
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let held = event.modifierFlags();
            let cmd = held.contains(NSEventModifierFlags::Command);
            let opt = held.contains(NSEventModifierFlags::Option);
            let shift = held.contains(NSEventModifierFlags::Shift);
            let ctrl = held.contains(NSEventModifierFlags::Control);
            let unit = self.unit_from_event(event);
            // Click on folded line's `⋯` area unfolds that line.
            {
                let core = self.ivars();
                let line = core.lines.borrow().at(unit);
                let is_closed = core.folds.borrow().is_closed(line);
                let end = core.lines.borrow().end(line);
                if is_closed && !cmd && !opt && unit >= end {
                    let pt = self.convertPoint_fromView(event.locationInWindow(), None);
                    let end_rect = core.caret_at(end);
                    if pt.x >= end_rect.origin.x + 2.0 && pt.x <= end_rect.origin.x + 42.0 {
                        if let Some(editor) = self.editor() {
                            editor.toggle_fold(line);
                            return;
                        }
                    }
                }
            }
            if cmd && !opt && !ctrl {
                let follow = self.ivars().listener.borrow().follow.clone();
                if let Some(follow) = follow {
                    follow(unit);
                    return;
                }
            }
            if opt && shift && !cmd && !ctrl {
                let core = self.ivars();
                let (line, col) = {
                    let lines = core.lines.borrow();
                    let l = lines.at(unit);
                    (l, unit.saturating_sub(lines.start(l)))
                };
                core.col_drag.set(Some((line, col)));
                core.carets.borrow_mut().clear();
                self.setSelectedRange(NSRange::new(unit, 0));
                self.setNeedsDisplay(true);
                return;
            }
            if opt && !cmd && !ctrl && !shift {
                let sel = self.selection();
                let seed = Caret {
                    anchor: sel.location,
                    head: sel.location + sel.length,
                };
                let next = self.ivars().carets.borrow_mut().toggle(seed, unit);
                if let Some(p) = next {
                    if !self.ivars().carets.borrow().is_many() {
                        self.setSelectedRange(NSRange::new(p.start(), p.len()));
                    }
                }
                self.setNeedsDisplay(true);
                return;
            }
            self.ivars().col_drag.set(None);
            if self.ivars().carets.borrow().is_many() {
                self.ivars().carets.borrow_mut().clear();
                self.setNeedsDisplay(true);
            }
            // SAFETY: forward normal click/drag to NSTextView.
            unsafe {
                let _: () = msg_send![super(self), mouseDown: event];
            }
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            if let Some((from_line, from_col)) = self.ivars().col_drag.get() {
                let unit = self.unit_from_event(event);
                let core = self.ivars();
                let (to_line, to_col) = {
                    let lines = core.lines.borrow();
                    let l = lines.at(unit);
                    (l, unit.saturating_sub(lines.start(l)))
                };
                let box_carets =
                    Carets::column_box(&core.lines.borrow(), from_line, from_col, to_line, to_col);
                let primary_head = box_carets.last().map_or(unit, |c| c.head);
                if box_carets.len() == 1 {
                    core.carets.borrow_mut().clear();
                    self.setSelectedRange(NSRange::new(
                        box_carets[0].start(),
                        box_carets[0].len(),
                    ));
                } else {
                    core.carets.borrow_mut().set(box_carets, primary_head);
                }
                self.setNeedsDisplay(true);
                return;
            }
            // SAFETY: forward to superclass.
            unsafe {
                let _: () = msg_send![super(self), mouseDragged: event];
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            if self.ivars().col_drag.take().is_some() {
                return;
            }
            // SAFETY: forward to superclass.
            unsafe {
                let _: () = msg_send![super(self), mouseUp: event];
            }
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let core = self.ivars();
            let unit = self.unit_from_event(event);
            let editor_pt = self
                .editor()
                .map(|e| e.convertPoint_fromView(event.locationInWindow(), None))
                .unwrap_or(NSPoint::ZERO);
            let held = event.modifierFlags();
            if held.contains(NSEventModifierFlags::Command)
                && !held.contains(NSEventModifierFlags::Option)
                && !held.contains(NSEventModifierFlags::Control)
            {
                let cb = core.listener.borrow().command_hover.clone();
                if let Some(cb) = cb {
                    cb(Some(unit));
                }
            } else if core.link.borrow().is_some() {
                core.link.replace(None);
                NSCursor::IBeamCursor().set();
                self.setNeedsDisplay(true);
            }
            if core.listener.borrow().hover.is_some() {
                core.hover_unit.set(Some((unit, editor_pt.x, editor_pt.y)));
                self.arm_hover();
            }
            // SAFETY: forward to superclass.
            unsafe {
                let _: () = msg_send![super(self), mouseMoved: event];
            }
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, event: &NSEvent) {
            self.cancel_hover();
            let core = self.ivars();
            if core.link.borrow().is_some() {
                core.link.replace(None);
                NSCursor::IBeamCursor().set();
                self.setNeedsDisplay(true);
            }
            // SAFETY: forward to superclass.
            unsafe {
                let _: () = msg_send![super(self), mouseExited: event];
            }
        }

        #[unsafe(method(flagsChanged:))]
        fn flags_changed(&self, event: &NSEvent) {
            if !event.modifierFlags().contains(NSEventModifierFlags::Command) {
                let core = self.ivars();
                if core.link.borrow().is_some() {
                    core.link.replace(None);
                    NSCursor::IBeamCursor().set();
                    self.setNeedsDisplay(true);
                }
                let cb = core.listener.borrow().command_hover.clone();
                if let Some(cb) = cb {
                    cb(None);
                }
            }
            // SAFETY: forward to superclass.
            unsafe {
                let _: () = msg_send![super(self), flagsChanged: event];
            }
        }

        #[unsafe(method(updateTrackingAreas))]
        fn track_text(&self) {
            // SAFETY: superclass takes nothing.
            unsafe {
                let _: () = msg_send![super(self), updateTrackingAreas];
            }
            let has_own = self.trackingAreas().iter().any(|area| {
                area.options().contains(NSTrackingAreaOptions::MouseMoved)
                    && area
                        .owner()
                        .is_some_and(|owner| std::ptr::eq(Retained::as_ptr(&owner).cast(), self))
            });
            if has_own {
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

        #[unsafe(method(keyDown:))]
        fn key(&self, event: &NSEvent) {
            let held = event.modifierFlags();
            let option = held.contains(NSEventModifierFlags::Option);
            let ctrl = held.contains(NSEventModifierFlags::Control);
            let cmd = held.contains(NSEventModifierFlags::Command);
            // Explicit completion trigger: Ctrl+Space or Option+Escape.
            if ((ctrl && !cmd && !option && event.keyCode() == 49)
                || (option && !cmd && !ctrl && event.keyCode() == 53))
                && self.isEditable()
            {
                let cb = self.ivars().listener.borrow().complete.clone();
                if let Some(cb) = cb {
                    cb(true);
                    return;
                }
            }
            if option && !cmd && !ctrl && self.isEditable() {
                let copies = held.contains(NSEventModifierFlags::Shift);
                match event.keyCode() {
                    125 => return self.move_lines(1, copies),
                    126 => return self.move_lines(-1, copies),
                    _ => {}
                }
            }
            if self.ivars().look.borrow().vim
                && self.isEditable()
                && !cmd
                && !option
                && self.handle_vim_key(event, ctrl)
            {
                return;
            }
            // SAFETY: the superclass takes the same event.
            unsafe { msg_send![super(self), keyDown: event] }
        }

        #[unsafe(method(doCommandBySelector:))]
        fn command(&self, command: Sel) {
            let before = self.selection();
            let name = command.name().to_string_lossy();
            if self.ivars().look.borrow().vim && self.isEditable() {
                if name == "cancelOperation:" {
                    self.apply_vim("", "Escape", false);
                    return;
                }
                if self.ivars().vim.borrow().mode() != VimMode::Insert {
                    let mapped = match name.as_ref() {
                        "insertNewline:" => Some("Enter"),
                        "deleteBackward:" => Some("Backspace"),
                        "moveLeft:" | "moveBackward:" => Some("ArrowLeft"),
                        "moveRight:" | "moveForward:" => Some("ArrowRight"),
                        "moveUp:" => Some("ArrowUp"),
                        "moveDown:" => Some("ArrowDown"),
                        "moveToBeginningOfLine:" | "moveToLeftEndOfLine:" => Some("Home"),
                        "moveToEndOfLine:" | "moveToRightEndOfLine:" => Some("End"),
                        _ => None,
                    };
                    if let Some(key) = mapped {
                        if self.apply_vim("", key, false) {
                            return;
                        }
                    }
                }
            }
            if self.ivars().carets.borrow().is_many() {
                if name == "cancelOperation:" {
                    let primary = self.ivars().carets.borrow().primary();
                    self.ivars().carets.borrow_mut().clear();
                    if let Some(p) = primary {
                        self.setSelectedRange(NSRange::new(p.start(), p.len()));
                    }
                    self.setNeedsDisplay(true);
                    return;
                }
                if self.multi_command(&name) {
                    return;
                }
            }
            let ways = [
                "moveRight",
                "moveLeft",
                "moveForward",
                "moveBackward",
                "moveWord",
            ];
            let sideways = ways.iter().any(|it| name.starts_with(it));
            self.ivars().sideways.set(sideways);
            // SAFETY: the superclass takes the same selector.
            unsafe {
                let _: () = msg_send![super(self), doCommandBySelector: command];
            }
            self.ivars().sideways.set(false);
            self.stay_in_line(&name, before);
        }

        #[unsafe(method(performKeyEquivalent:))]
        fn key_equivalent(&self, event: &NSEvent) -> bool {
            // SAFETY: the superclass takes the same event.
            self.takes(event) || unsafe { msg_send![super(self), performKeyEquivalent: event] }
        }

        #[unsafe(method(copy:))]
        fn copy_text(&self, sender: Option<&AnyObject>) {
            if self.ivars().carets.borrow().is_many() {
                let core = self.ivars();
                let joined = core
                    .carets
                    .borrow()
                    .all()
                    .iter()
                    .map(|c| core.part(c.start(), c.end()))
                    .collect::<Vec<_>>()
                    .join("\n");
                crate::clipboard::write(&joined);
                return;
            }
            let whole_line = self.selects_line();
            // SAFETY: the superclass takes the same sender.
            unsafe {
                let _: () = msg_send![super(self), copy: sender];
            }
            if let Some(before) = whole_line {
                self.setSelectedRange(before);
            }
        }

        #[unsafe(method(cut:))]
        fn cut_text(&self, sender: Option<&AnyObject>) {
            if self.ivars().carets.borrow().is_many() && self.isEditable() {
                let core = self.ivars();
                let joined = core
                    .carets
                    .borrow()
                    .all()
                    .iter()
                    .map(|c| core.part(c.start(), c.end()))
                    .collect::<Vec<_>>()
                    .join("\n");
                crate::clipboard::write(&joined);
                self.multi_insert("");
                return;
            }
            self.selects_line();
            // SAFETY: the superclass takes the same sender.
            unsafe { msg_send![super(self), cut: sender] }
        }

        #[unsafe(method(pasteAsPlainText:))]
        fn paste_plain(&self, sender: Option<&AnyObject>) {
            if self.ivars().carets.borrow().is_many() && self.isEditable() {
                let pasted = crate::clipboard::read();
                let lines: Vec<&str> = pasted.split('\n').collect();
                let all = self.ivars().carets.borrow().all().to_vec();
                let per_caret = if lines.len() == all.len() {
                    lines
                } else {
                    vec![pasted.as_str(); all.len()]
                };
                self.multi_replace(&all, &per_caret);
                return;
            }
            // SAFETY: superclass handles standard single-caret paste.
            unsafe {
                let _: () = msg_send![super(self), pasteAsPlainText: sender];
            }
        }

        /// Nobody changes lines that are left out without seeing them.
        #[unsafe(method(shouldChangeTextInRanges:replacementStrings:))]
        fn may_change(
            &self,
            ranges: &NSArray<NSValue>,
            texts: Option<&NSArray<NSString>>,
        ) -> bool {
            if !self.ivars().quiet.get() {
                for range in ranges {
                    // SAFETY: AppKit passes ranges here.
                    self.open_folds(unsafe { range.rangeValue() });
                }
            }
            // SAFETY: the superclass takes the same arguments.
            unsafe {
                msg_send![super(self), shouldChangeTextInRanges: ranges, replacementStrings: texts]
            }
        }

        #[unsafe(method(didChangeText))]
        fn did_change(&self) {
            // SAFETY: the superclass takes nothing either.
            unsafe {
                let _: () = msg_send![super(self), didChangeText];
            }
            self.redraw();
            let changed = self.ivars().listener.borrow().changed.clone();
            if let Some(changed) = changed {
                changed();
            }
        }

        #[unsafe(method(setSelectedRanges:affinity:stillSelecting:))]
        fn select(
            &self,
            ranges: &NSArray<NSValue>,
            affinity: NSSelectionAffinity,
            goes_on: bool,
        ) {
            let around = self.around_hidden(ranges);
            let ranges = around.as_deref().unwrap_or(ranges);
            // SAFETY: the superclass takes the same arguments.
            unsafe {
                let _: () = msg_send![super(self), setSelectedRanges: ranges, affinity: affinity, stillSelecting: goes_on];
            }
            let core = self.ivars();
            let sel = self.selection();
            let line = core.lines.borrow().at(sel.location);
            let moved_line = core.caret.replace(line) != line;
            let highlights_changed = core.update_highlights(sel);
            if moved_line || highlights_changed {
                self.redraw();
            }
            let moved = core.listener.borrow().moved.clone();
            if let Some(moved) = moved {
                moved();
            }
        }

        #[unsafe(method(becomeFirstResponder))]
        fn gets_keyboard(&self) -> bool {
            // SAFETY: the superclass takes nothing either.
            let done: bool = unsafe { msg_send![super(self), becomeFirstResponder] };
            self.tell_focus(true);
            done
        }

        #[unsafe(method(resignFirstResponder))]
        fn loses_keyboard(&self) -> bool {
            // SAFETY: the superclass takes nothing either.
            let done: bool = unsafe { msg_send![super(self), resignFirstResponder] };
            self.tell_focus(false);
            done
        }

        /// The owner has a menu of its own.
        #[unsafe(method_id(menuForEvent:))]
        fn menu(&self, event: &NSEvent) -> Option<Retained<NSMenu>> {
            let open = self.ivars().listener.borrow().menu.clone();
            // SAFETY: called on the main thread.
            let editor = unsafe { self.superview().and_then(|it| it.superview()?.superview()) };
            if let (Some(open), Some(editor)) = (open, editor) {
                let at = editor.convertPoint_fromView(event.locationInWindow(), None);
                open(at.x, at.y);
            }
            None
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }
    }
);

impl CodeText {
    fn catch_up_soon(&self) {
        // SAFETY: the method is defined above and takes nothing, and the run loop is this thread's own.
        unsafe {
            NSObject::cancelPreviousPerformRequestsWithTarget_selector_object(
                self,
                sel!(catchUp),
                None,
            );
            self.performSelector_withObject_afterDelay_inModes(
                sel!(catchUp),
                None,
                0.0,
                &NSArray::from_slice(&[NSRunLoopCommonModes]),
            );
        }
    }

    fn arm_hover(&self) {
        self.ivars().hover_armed.set(true);
        // SAFETY: hoverTick is defined on CodeText and takes no args.
        unsafe {
            NSObject::cancelPreviousPerformRequestsWithTarget_selector_object(
                self,
                sel!(hoverTick),
                None,
            );
            self.performSelector_withObject_afterDelay_inModes(
                sel!(hoverTick),
                None,
                0.35,
                &NSArray::from_slice(&[NSRunLoopCommonModes]),
            );
        }
    }

    fn cancel_hover(&self) {
        if self.ivars().hover_armed.take() {
            // SAFETY: hoverTick is defined on CodeText and takes no args.
            unsafe {
                NSObject::cancelPreviousPerformRequestsWithTarget_selector_object(
                    self,
                    sel!(hoverTick),
                    None,
                );
            }
        }
        self.ivars().hover_unit.set(None);
    }

    pub fn put_caret(&self, unit: usize) {
        self.ivars().carets.borrow_mut().clear();
        let clamped = unit.min(self.ivars().length());
        self.setSelectedRange(NSRange::new(clamped, 0));
        self.redraw();
    }

    fn unit_from_event(&self, event: &NSEvent) -> usize {
        let mut pt = self.convertPoint_fromView(event.locationInWindow(), None);
        let origin = self.textContainerOrigin();
        pt.x = (pt.x - origin.x).max(0.0);
        pt.y = (pt.y - origin.y).max(0.0);
        self.ivars().unit_at(pt)
    }

    fn maybe_complete(&self, typed: &str) {
        let core = self.ivars();
        if core.look.borrow().vim && core.vim.borrow().mode() != VimMode::Insert {
            return;
        }
        let trigger = typed
            .chars()
            .next()
            .is_some_and(|ch| scan::is_word(ch) || matches!(ch, '.' | ':' | '<' | '"'));
        if trigger {
            let cb = core.listener.borrow().complete.clone();
            if let Some(cb) = cb {
                cb(false);
            }
        }
    }

    /// Auto-closes brackets and quotes, wraps non-empty selections, and skips over auto-inserted
    /// closers. Returns true when handled.
    fn auto_close(&self, ch: char) -> bool {
        let core = self.ivars();
        let sel = self.selection();
        let close_for = |c: char| match c {
            '(' => Some(')'),
            '[' => Some(']'),
            '{' => Some('}'),
            _ => None,
        };
        let quotes = core.reader.borrow().quotes().to_owned();
        let is_quote = quotes.contains(ch);
        let is_closer = matches!(ch, ')' | ']' | '}') || is_quote;

        // Skip over closer already inserted by us.
        if sel.length == 0 && is_closer && sel.location < core.length() {
            let next_ch = core.part(sel.location, sel.location + 1).chars().next();
            if next_ch == Some(ch) && core.closers.borrow().contains(&sel.location) {
                core.closers.borrow_mut().retain(|it| *it != sel.location);
                self.setSelectedRange(NSRange::new(sel.location + 1, 0));
                return true;
            }
        }

        let closer = close_for(ch).or_else(|| is_quote.then_some(ch));
        let Some(close) = closer else {
            return false;
        };

        // Wrap non-empty selection.
        if sel.length > 0 {
            let inner = core.part(sel.location, sel.location + sel.length);
            let wrapped = format!("{ch}{inner}{close}");
            self.put(sel, &wrapped);
            self.setSelectedRange(NSRange::new(sel.location + 1, sel.length));
            return true;
        }

        // Quotes don't auto-close directly next to word characters.
        if is_quote {
            let prev = (sel.location > 0)
                .then(|| core.part(sel.location - 1, sel.location).chars().next())
                .flatten();
            let next = (sel.location < core.length())
                .then(|| core.part(sel.location, sel.location + 1).chars().next())
                .flatten();
            if prev.is_some_and(scan::is_word) || next.is_some_and(scan::is_word) {
                return false;
            }
        }

        let pair = format!("{ch}{close}");
        self.put(sel, &pair);
        let closer_at = sel.location + ch.len_utf16();
        core.closers.borrow_mut().push(closer_at);
        self.setSelectedRange(NSRange::new(closer_at, 0));
        true
    }

    fn multi_insert(&self, text: &str) {
        let all = self.ivars().carets.borrow().all().to_vec();
        let copies = vec![text; all.len()];
        self.multi_replace(&all, &copies);
    }

    fn multi_delete(&self, forward: bool) {
        let core = self.ivars();
        let all = core.carets.borrow().all().to_vec();
        let len = core.length();
        let mut ranges: Vec<NSRange> = Vec::with_capacity(all.len());
        for c in &all {
            if !c.is_empty() {
                ranges.push(NSRange::new(c.start(), c.len()));
            } else if forward {
                let end = (c.head + 1).min(len);
                ranges.push(NSRange::new(c.head, end - c.head));
            } else {
                let start = c.head.saturating_sub(1);
                ranges.push(NSRange::new(start, c.head - start));
            }
        }
        core.undo.beginUndoGrouping();
        core.quiet.set(true);
        let mut new_carets = Vec::with_capacity(all.len());
        let mut shift: isize = 0;
        for (i, r) in ranges.iter().enumerate() {
            let _ = i;
            let adjusted = (r.location as isize + shift).max(0) as usize;
            new_carets.push(Caret::at(adjusted));
            shift -= r.length as isize;
        }
        for r in ranges.into_iter().rev() {
            if r.length > 0 {
                self.put(r, "");
            }
        }
        core.quiet.set(false);
        core.undo.endUndoGrouping();
        let primary_head = new_carets.last().map_or(0, |c| c.head);
        core.carets.borrow_mut().set(new_carets, primary_head);
        self.redraw();
    }

    fn multi_replace(&self, all: &[Caret], texts: &[&str]) {
        let core = self.ivars();
        core.undo.beginUndoGrouping();
        core.quiet.set(true);
        let mut new_carets = Vec::with_capacity(all.len());
        let mut shift: isize = 0;
        for (c, t) in all.iter().zip(texts.iter()) {
            let rep_len = t.encode_utf16().count();
            let pos = (c.start() as isize + shift).max(0) as usize + rep_len;
            new_carets.push(Caret::at(pos));
            shift += rep_len as isize - c.len() as isize;
        }
        for (c, t) in all.iter().zip(texts.iter()).rev() {
            self.put(NSRange::new(c.start(), c.len()), t);
        }
        core.quiet.set(false);
        core.undo.endUndoGrouping();
        let primary_head = new_carets.last().map_or(0, |c| c.head);
        core.carets.borrow_mut().set(new_carets, primary_head);
        self.redraw();
    }

    fn multi_command(&self, name: &str) -> bool {
        let core = self.ivars();
        let all = core.carets.borrow().all().to_vec();
        let lines = core.lines.borrow();
        let len = core.length();
        let moved: Vec<Caret> = match name {
            "moveLeft:" | "moveBackward:" => all
                .iter()
                .map(|c| Caret::at(c.start().saturating_sub(1)))
                .collect(),
            "moveRight:" | "moveForward:" => all
                .iter()
                .map(|c| Caret::at((c.end() + 1).min(len)))
                .collect(),
            "moveToBeginningOfLine:" | "moveToLeftEndOfLine:" => all
                .iter()
                .map(|c| Caret::at(lines.start(lines.at(c.head))))
                .collect(),
            "moveToEndOfLine:" | "moveToRightEndOfLine:" => all
                .iter()
                .map(|c| Caret::at(lines.end(lines.at(c.head))))
                .collect(),
            "moveUp:" => all
                .iter()
                .map(|c| {
                    let l = lines.at(c.head);
                    let col = c.head.saturating_sub(lines.start(l));
                    let nl = l.saturating_sub(1);
                    Caret::at((lines.start(nl) + col).min(lines.end(nl)))
                })
                .collect(),
            "moveDown:" => all
                .iter()
                .map(|c| {
                    let l = lines.at(c.head);
                    let col = c.head.saturating_sub(lines.start(l));
                    let nl = (l + 1).min(lines.count().saturating_sub(1));
                    Caret::at((lines.start(nl) + col).min(lines.end(nl)))
                })
                .collect(),
            _ => return false,
        };
        drop(lines);
        let head = moved.last().map_or(0, |c| c.head);
        core.carets.borrow_mut().set(moved, head);
        self.redraw();
        true
    }

    fn handle_vim_key(&self, event: &NSEvent, ctrl: bool) -> bool {
        let code = event.keyCode();
        let key_name = match code {
            53 => "Escape",
            36 | 76 => "Enter",
            51 => "Backspace",
            123 => "ArrowLeft",
            124 => "ArrowRight",
            125 => "ArrowDown",
            126 => "ArrowUp",
            115 => "Home",
            119 => "End",
            _ => "",
        };
        let typed = if ctrl {
            event
                .charactersIgnoringModifiers()
                .map(|s| s.to_string())
                .unwrap_or_default()
        } else {
            event
                .characters()
                .map(|s| s.to_string())
                .unwrap_or_default()
        };
        let key = if !key_name.is_empty() {
            key_name.to_owned()
        } else {
            typed.clone()
        };
        self.apply_vim(&typed, &key, ctrl)
    }

    fn apply_vim(&self, typed: &str, key: &str, ctrl: bool) -> bool {
        let core = self.ivars();
        let caret = self.selection().location;
        let doc = core.storage.string().to_string();
        let partner = if key == "%" {
            core.partner(caret)
        } else {
            None
        };
        let actions = {
            let lines = core.lines.borrow();
            core.vim
                .borrow_mut()
                .press(typed, key, ctrl, &doc, &lines, caret, partner)
        };
        if actions.is_empty() {
            return false;
        }
        for act in actions {
            match act {
                VimAction::Move(at) => {
                    let clamped = at.min(core.length());
                    self.setSelectedRange(NSRange::new(clamped, 0));
                    self.scrollRangeToVisible(NSRange::new(clamped, 0));
                }
                VimAction::Select(anchor, head) => {
                    let len = core.length();
                    let (a, b) = (anchor.min(head).min(len), anchor.max(head).min(len));
                    self.setSelectedRange(NSRange::new(a, b - a));
                    self.scrollRangeToVisible(NSRange::new(head.min(len), 0));
                }
                VimAction::Edit { range, text, caret } => {
                    let len = core.length();
                    let end = range.end.min(len);
                    let start = range.start.min(end);
                    core.undo.beginUndoGrouping();
                    self.put(NSRange::new(start, end - start), &text);
                    core.undo.endUndoGrouping();
                    let pos = caret.min(core.length());
                    self.setSelectedRange(NSRange::new(pos, 0));
                }
                VimAction::Indent { lines, right } => {
                    let step = core.step.borrow().clone();
                    let (start, end) = {
                        let ls = core.lines.borrow();
                        let last = lines
                            .end
                            .saturating_sub(1)
                            .min(ls.count().saturating_sub(1));
                        (ls.start(lines.start), ls.end(last))
                    };
                    let before = core.part(start, end);
                    let slices: Vec<&str> = before.split('\n').collect();
                    let after = if right {
                        typing::indented(&slices, &step)
                    } else {
                        typing::outdented(&slices, &step)
                    }
                    .join("\n");
                    self.put(NSRange::new(start, end - start), &after);
                }
                VimAction::Undo => core.undo.undo(),
                VimAction::Redo => core.undo.redo(),
                VimAction::Save => {
                    let cb = core.listener.borrow().save.clone();
                    if let Some(cb) = cb {
                        cb();
                    }
                }
                VimAction::Close => {
                    let cb = core.listener.borrow().close.clone();
                    if let Some(cb) = cb {
                        cb();
                    }
                }
                VimAction::SaveAndClose => {
                    let (save, close) = {
                        let l = core.listener.borrow();
                        (l.save.clone(), l.close.clone())
                    };
                    if let Some(cb) = save {
                        cb();
                    }
                    if let Some(cb) = close {
                        cb();
                    }
                }
                VimAction::Search { query, backward } => {
                    let hits = scan::places(&doc, &query, false);
                    let next = if backward {
                        hits.iter()
                            .rposition(|r| r.start < caret)
                            .or_else(|| hits.len().checked_sub(1))
                    } else {
                        hits.iter()
                            .position(|r| r.start > caret)
                            .or_else(|| (!hits.is_empty()).then_some(0))
                    };
                    core.found.replace(hits.clone());
                    core.here.set(next);
                    if let Some(idx) = next {
                        let at = hits[idx].start;
                        self.setSelectedRange(NSRange::new(at, 0));
                        self.scrollRangeToVisible(NSRange::new(at, 0));
                    }
                    self.redraw();
                }
                VimAction::SearchNext(same_dir) => {
                    let hits = core.found.borrow().clone();
                    if !hits.is_empty() {
                        let idx = core.here.get().unwrap_or(0);
                        let next = if same_dir {
                            (idx + 1) % hits.len()
                        } else {
                            (idx + hits.len() - 1) % hits.len()
                        };
                        core.here.set(Some(next));
                        let at = hits[next].start;
                        self.setSelectedRange(NSRange::new(at, 0));
                        self.scrollRangeToVisible(NSRange::new(at, 0));
                        self.redraw();
                    }
                }
                VimAction::None => {}
            }
        }
        let state = core.vim.borrow().state();
        let cb = core.listener.borrow().vim.clone();
        if let Some(cb) = cb {
            cb(state);
        }
        self.setNeedsDisplay(true);
        true
    }

    pub fn selection(&self) -> NSRange {
        NSTextInputClient::selectedRange(&**self)
    }

    /// ⌘/ makes comments.
    fn takes(&self, event: &NSEvent) -> bool {
        let held = event.modifierFlags();
        let others = NSEventModifierFlags::Control | NSEventModifierFlags::Option;
        let only_command = held.contains(NSEventModifierFlags::Command) && !held.intersects(others);
        let typed = event.charactersIgnoringModifiers();
        let is_slash = typed.is_some_and(|it| it.to_string() == "/");
        let takes = only_command && is_slash && self.has_keyboard() && self.isEditable();
        if takes {
            self.toggle_comment();
        }
        takes
    }

    pub fn has_keyboard(&self) -> bool {
        let holder = self.window().and_then(|it| it.firstResponder());
        holder.is_some_and(|it| Retained::as_ptr(&it).cast() == std::ptr::from_ref(self))
    }

    fn tell_focus(&self, on: bool) {
        self.redraw();
        let focused = self.ivars().listener.borrow().focused.clone();
        if let Some(focused) = focused {
            focused(on);
        }
    }

    fn editor(&self) -> Option<Retained<EditorView>> {
        // SAFETY: called on the main thread.
        let editor = unsafe { self.superview().and_then(|it| it.superview()?.superview()) };
        editor.and_then(|it| it.downcast::<EditorView>().ok())
    }

    /// Draws anew what is in sight, and the numbers beside it.
    pub fn redraw(&self) {
        self.setNeedsDisplay(true);
        if let Some(editor) = self.editor() {
            editor.redraw_numbers();
        }
    }

    /// Lines that are left out have no height, and the system takes them for the one above them when it
    /// looks for the ends of that.
    fn stay_in_line(&self, name: &str, before: NSRange) {
        let core = self.ivars();
        if core.between.borrow().hidden.is_empty() {
            return;
        }
        let is = |all: [&str; 3]| all.iter().any(|it| name.starts_with(it));
        let to_end = is([
            "moveToEndOfLine",
            "moveToRightEndOfLine",
            "moveToEndOfParagraph",
        ]);
        let to_start = is([
            "moveToBeginningOfLine",
            "moveToLeftEndOfLine",
            "moveToBeginningOfParagraph",
        ]);
        let now = self.selection();
        let (start, end) = (now.location, now.location + now.length);
        let lines = core.lines.borrow();
        let kept = if to_end {
            let most = lines.end(lines.at(before.location + before.length));
            (start.min(most), end.min(most))
        } else if to_start {
            let least = lines.start(lines.at(before.location));
            (start.max(least), end.max(least))
        } else {
            return;
        };
        drop(lines);
        if kept != (start, end) {
            self.setSelectedRange(NSRange::new(kept.0, kept.1 - kept.0));
        }
    }

    /// Shows the lines again that were left out where something is about to change.
    fn open_folds(&self, range: NSRange) {
        let core = self.ivars();
        let folds: Vec<usize> = {
            let (lines, between) = (core.lines.borrow(), core.between.borrow());
            let first = lines.at(range.location);
            let last = lines.at(range.location + range.length);
            let folds = between.hidden.iter();
            let folds = folds.filter(|it| it.start <= last && it.end > first);
            folds.map(|it| it.start).collect()
        };
        for line in folds {
            if let Some(editor) = self.editor() {
                editor.uncover(line);
            }
        }
    }

    /// The caret steps over lines that are left out. Where it goes instead, when it would be in one.
    fn around_hidden(&self, ranges: &NSArray<NSValue>) -> Option<Retained<NSArray<NSValue>>> {
        let core = self.ivars();
        let wanted = ranges.firstObject().filter(|_| ranges.count() == 1)?;
        // SAFETY: AppKit passes ranges here.
        let wanted = unsafe { wanted.rangeValue() };
        if wanted.length > 0 {
            return None;
        }
        let lines = core.lines.borrow();
        let gap = core.between.borrow().gap(lines.at(wanted.location))?;
        let before = self.selection().location.min(core.length());
        let line = lines.at(before);
        let column = before - lines.start(line);
        let goes_up = line >= gap.end && gap.start > 0;
        let next = if goes_up || gap.end >= lines.count() {
            gap.start.checked_sub(1)?
        } else {
            gap.end
        };
        let is_far = line + 1 != gap.start && line != gap.end;
        let unit = if core.sideways.get() {
            // One letter further is where the next line in sight begins, or the one before it ends.
            if next < gap.start {
                lines.end(next)
            } else {
                lines.start(next)
            }
        } else {
            let column = if is_far { 0 } else { column };
            (lines.start(next) + column).min(lines.end(next))
        };
        // SAFETY: it is made of a range.
        let place = unsafe { NSValue::valueWithRange(NSRange::new(unit, 0)) };
        Some(NSArray::from_retained_slice(&[place]))
    }

    /// Replaces a part, in a way that can be taken back.
    pub fn put(&self, range: NSRange, text: &str) {
        let text = NSString::from_str(text);
        if self.shouldChangeTextInRange_replacementString(range, Some(&text)) {
            let storage = &self.ivars().storage;
            storage.replaceCharactersInRange_withString(range, &text);
            let new = NSRange::new(range.location, text.length());
            // SAFETY: these attributes were made for this.
            unsafe { storage.setAttributes_range(Some(&self.typingAttributes()), new) };
            self.didChangeText();
        }
    }

    /// The lines that are selected, even if only a part of them.
    pub fn chosen_lines(&self) -> (usize, usize) {
        let lines = self.ivars().lines.borrow();
        let selected = self.selection();
        let first = lines.at(selected.location);
        let end = selected.location + selected.length;
        let last = lines.at(end);
        // One that is only touched by its beginning is not meant.
        let touches = selected.length > 0 && lines.start(last) == end && last > first;
        (first, if touches { last - 1 } else { last })
    }

    /// Makes other lines of those that are selected, and selects these.
    fn change_lines(&self, change: impl FnOnce(&[&str]) -> Vec<String>) {
        let core = self.ivars();
        let (first, last) = self.chosen_lines();
        let (start, end) = {
            let lines = core.lines.borrow();
            (lines.start(first), lines.end(last))
        };
        let before = core.part(start, end);
        let after = change(&before.split('\n').collect::<Vec<_>>()).join("\n");
        if before == after {
            return;
        }
        let selected = self.selection();
        self.put(NSRange::new(start, end - start), &after);
        let units = after.encode_utf16().count();
        if selected.length > 0 {
            self.setSelectedRange(NSRange::new(start, units));
        } else {
            // The caret stays with the letter it stands before.
            let moved = selected.location as isize + units as isize - (end - start) as isize;
            let at = (moved.max(start as isize) as usize).min(start + units);
            self.setSelectedRange(NSRange::new(at, 0));
        }
    }

    pub fn toggle_comment(&self) {
        let sign = self
            .ivars()
            .reader
            .borrow()
            .comment()
            .map(ToOwned::to_owned);
        if let Some(sign) = sign {
            self.change_lines(|it| typing::commented(it, &sign));
        }
    }

    /// Moves the selected lines past their neighbour, or puts a copy of them there.
    fn move_lines(&self, by: isize, copies: bool) {
        let core = self.ivars();
        let (first, last) = self.chosen_lines();
        let selected = self.selection();
        let (count, start, end) = {
            let lines = core.lines.borrow();
            (lines.count(), lines.start(first), lines.end(last))
        };
        let own = core.part(start, end);
        let units = end - start + 1;
        if copies {
            self.put(NSRange::new(end, 0), &format!("\n{own}"));
            if by > 0 {
                self.setSelectedRange(NSRange::new(selected.location + units, selected.length));
            }
            return;
        }
        if (by < 0 && first == 0) || (by > 0 && last + 1 >= count) {
            return;
        }
        let neighbour = if by < 0 { first - 1 } else { last + 1 };
        let other = core.line_text(neighbour);
        let passed = other.encode_utf16().count() + 1;
        let (whole, text, at) = if by < 0 {
            let whole = NSRange::new(start - passed, end - start + passed);
            (whole, format!("{own}\n{other}"), selected.location - passed)
        } else {
            let whole = NSRange::new(start, end - start + passed);
            (whole, format!("{other}\n{own}"), selected.location + passed)
        };
        self.put(whole, &text);
        self.setSelectedRange(NSRange::new(at, selected.length));
        self.scrollRangeToVisible(self.selection());
    }

    /// Selects the line of the caret when nothing else is. Says where the caret was.
    fn selects_line(&self) -> Option<NSRange> {
        let selected = self.selection();
        if selected.length > 0 {
            return None;
        }
        let (start, end) = {
            let lines = self.ivars().lines.borrow();
            let line = lines.at(selected.location);
            (lines.start(line), lines.start(line + 1))
        };
        self.setSelectedRange(NSRange::new(start, end - start));
        Some(selected)
    }

    /// The colours of the lines, the line of the caret, and everything that was found.
    fn paint_behind(&self) {
        let core = self.ivars();
        let look = core.look.borrow();
        let origin = self.textContainerOrigin();
        let shown = self.visibleRect();
        let (top, height) = (shown.origin.y - origin.y, shown.size.height);
        let across = |y: f64, height: f64, color: Rgba| {
            let place = NSRect::new(
                NSPoint::new(shown.origin.x, y + origin.y),
                NSSize::new(shown.size.width, height),
            );
            color.color().setFill();
            NSRectFillUsingOperation(place, NSCompositingOperation::SourceOver);
        };
        let lines = core.lines_in(top, height);
        let (start, end) = {
            let all = core.lines.borrow();
            (all.start(lines.start), all.start(lines.end))
        };
        let between = core.between.borrow();
        if !between.tints.is_empty() {
            for line in lines.clone().filter(|it| !between.is_hidden(*it)) {
                if let Some(tint) = between.tint(line) {
                    let own = core.frame(line);
                    across(own.origin.y, own.size.height, tint.color);
                }
            }
        }
        for (y, height, back) in self.editor().iter().flat_map(|it| it.zone_backs()) {
            across(y, height, back);
        }
        let plates = |place: &Range<usize>, color: Rgba, inset: f64| {
            color.color().setFill();
            for row in core.rows(place) {
                let plate = NSRect::new(
                    NSPoint::new(
                        row.origin.x + origin.x - inset,
                        row.origin.y + origin.y + inset,
                    ),
                    NSSize::new(
                        row.size.width.max(3.0) + 2.0 * inset,
                        row.size.height - 2.0 * inset,
                    ),
                );
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(plate, 3.0, 3.0).fill();
            }
        };
        let first = between.words.partition_point(|it| it.0.end < start);
        for (place, color) in &between.words[first..] {
            if place.start > end {
                break;
            }
            plates(place, *color, 0.0);
        }
        let selected = self.selection();
        let is_many = core.carets.borrow().is_many();
        // Indent guides.
        if look.guides
            && !between
                .hidden
                .iter()
                .any(|it| it.start <= lines.start && it.end >= lines.end)
        {
            let step = core.step.borrow();
            let cols = if step.as_str() == "\t" {
                4
            } else {
                step.len().max(2)
            };
            let guide_font = font(&look.font, look.size, look.weight);
            // SAFETY: NSFontAttributeName maps to an NSFont value.
            let guide_attrs = unsafe {
                NSDictionary::from_slices::<NSString>(
                    &[NSFontAttributeName],
                    &[guide_font.as_ref() as &AnyObject],
                )
            };
            // SAFETY: guide_attrs contains valid AppKit font attributes.
            let space_w = unsafe {
                NSString::from_str("    ")
                    .sizeWithAttributes(Some(&guide_attrs))
                    .width
                    / 4.0
            };
            let guide_color = look.text.alpha(0.14).color();
            guide_color.setFill();
            for line in lines.clone().filter(|it| !between.is_hidden(*it)) {
                let lt = core.line_text(line);
                if let Some(depth) = scan::depth(&lt) {
                    let own = core.frame(line);
                    let mut col = cols;
                    while col < depth {
                        let x = (origin.x + col as f64 * space_w).round();
                        NSRectFillUsingOperation(
                            NSRect::new(
                                NSPoint::new(x, own.origin.y + origin.y),
                                NSSize::new(1.0, own.size.height),
                            ),
                            NSCompositingOperation::SourceOver,
                        );
                        col += cols;
                    }
                }
            }
        }
        // Word/selection occurrence highlights.
        let same = core.same.borrow();
        if !same.is_empty() {
            let first = same.partition_point(|it| it.end < start);
            for place in &same[first..] {
                if place.start > end {
                    break;
                }
                if selected.length > 0
                    && place.start == selected.location
                    && place.end == selected.location + selected.length
                {
                    continue;
                }
                if is_many
                    && core
                        .carets
                        .borrow()
                        .all()
                        .iter()
                        .any(|c| c.range() == *place)
                {
                    continue;
                }
                plates(place, look.text.alpha(0.11), 0.0);
            }
        }
        // Matching bracket boxes.
        if let Some((a, b)) = core.pair.get() {
            let stroke = look.text.alpha(0.35).color();
            stroke.setStroke();
            look.text.alpha(0.10).color().setFill();
            for unit in [a, b] {
                if unit >= start && unit < end {
                    for row in core.rows(&(unit..unit + 1)) {
                        let r = NSRect::new(
                            NSPoint::new(row.origin.x + origin.x, row.origin.y + origin.y),
                            NSSize::new(row.size.width.max(4.0), row.size.height),
                        );
                        let path =
                            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, 2.0, 2.0);
                        path.fill();
                        path.setLineWidth(1.0);
                        path.stroke();
                    }
                }
            }
        }
        // Multi-cursor selection highlights.
        if is_many {
            let sel_bg = look.accent.alpha(0.28);
            for c in core.carets.borrow().all() {
                if !c.is_empty() && c.end() >= start && c.start() <= end {
                    plates(&c.range(), sel_bg, 0.0);
                }
            }
        }
        if !is_many && selected.length == 0 && self.has_keyboard() {
            let line = core.lines.borrow().at(selected.location);
            let own = core.frame(line);
            let place = NSRect::new(
                NSPoint::new(0.0, own.origin.y + origin.y),
                NSSize::new(self.bounds().size.width, own.size.height),
            );
            look.line.color().setFill();
            NSRectFillUsingOperation(place, NSCompositingOperation::SourceOver);
        }
        let found = core.found.borrow();
        let first = found.partition_point(|it| it.end < start);
        for (at, one) in found.iter().enumerate().skip(first) {
            if one.start > end {
                break;
            }
            let here = core.here.get() == Some(at);
            plates(one, if here { look.here } else { look.found }, 1.0);
        }
    }

    /// Foreground overlays drawn after text: multi-carets, Vim block cursor, whitespace on
    /// selection, fold badges, ambiguous Unicode boxes, problem squiggles, link underline, inline blame.
    fn paint_overlays(&self) {
        let core = self.ivars();
        let look = core.look.borrow();
        let origin = self.textContainerOrigin();
        let shown = self.visibleRect();
        let (top, height) = (shown.origin.y - origin.y, shown.size.height);
        let lines = core.lines_in(top, height);
        let (start, end) = {
            let all = core.lines.borrow();
            (all.start(lines.start), all.start(lines.end))
        };
        let selected = self.selection();
        let letter_w = font(&look.font, look.size, look.weight)
            .maximumAdvancement()
            .width;

        // Multi-cursor bars.
        if core.carets.borrow().is_many() && self.has_keyboard() {
            look.text.color().setFill();
            for c in core.carets.borrow().all() {
                if c.head >= start && c.head <= end {
                    let r = core.caret_at(c.head);
                    NSRectFillUsingOperation(
                        NSRect::new(
                            NSPoint::new(r.origin.x + origin.x, r.origin.y + origin.y + 1.0),
                            NSSize::new(1.5, (r.size.height - 2.0).max(4.0)),
                        ),
                        NSCompositingOperation::SourceOver,
                    );
                }
            }
        } else if look.vim && self.has_keyboard() && selected.length == 0 {
            let mode = core.vim.borrow().mode();
            if matches!(
                mode,
                VimMode::Normal | VimMode::Visual | VimMode::VisualLine
            ) {
                let r = core.caret_at(selected.location);
                look.text.alpha(0.38).color().setFill();
                NSRectFillUsingOperation(
                    NSRect::new(
                        NSPoint::new(r.origin.x + origin.x, r.origin.y + origin.y + 1.0),
                        NSSize::new(letter_w.max(6.0), (r.size.height - 2.0).max(4.0)),
                    ),
                    NSCompositingOperation::SourceOver,
                );
            }
        }

        // Whitespace dots/arrows on selected text.
        if selected.length > 0 {
            let sel_end = (selected.location + selected.length).min(core.length());
            let sel_start = selected.location.max(start);
            let sel_end_vis = sel_end.min(end);
            if sel_start < sel_end_vis && sel_end_vis - sel_start < 4000 {
                let text = core.part(sel_start, sel_end_vis);
                let dot_color = look.text.alpha(0.35).color();
                dot_color.setFill();
                let mut u = sel_start;
                for ch in text.chars() {
                    if ch == ' ' || ch == '\t' {
                        for row in core.rows(&(u..u + 1)) {
                            let cy = row.origin.y + origin.y + row.size.height * 0.5;
                            if ch == ' ' {
                                let cx = row.origin.x + origin.x + row.size.width * 0.5;
                                NSRectFillUsingOperation(
                                    NSRect::new(
                                        NSPoint::new(cx - 1.0, cy - 1.0),
                                        NSSize::new(2.0, 2.0),
                                    ),
                                    NSCompositingOperation::SourceOver,
                                );
                            } else {
                                let x0 = row.origin.x + origin.x + 2.0;
                                let x1 = row.origin.x + origin.x + row.size.width.max(8.0) - 2.0;
                                NSRectFillUsingOperation(
                                    NSRect::new(
                                        NSPoint::new(x0, cy - 0.5),
                                        NSSize::new((x1 - x0).max(3.0), 1.0),
                                    ),
                                    NSCompositingOperation::SourceOver,
                                );
                            }
                        }
                    }
                    u += ch.len_utf16();
                }
            }
        }

        // Folded `⋯` pill badges, ambiguous Unicode warning boxes, and inline blame aside.
        let between = core.between.borrow();
        let folds = core.folds.borrow();
        let small_font = font(&look.font, (look.size * 0.85).max(9.0), 400);
        for line in lines.clone().filter(|it| !between.is_hidden(*it)) {
            if folds.is_closed(line) {
                let line_end = core.lines.borrow().end(line);
                let r = core.caret_at(line_end);
                let pill = NSRect::new(
                    NSPoint::new(r.origin.x + origin.x + 6.0, r.origin.y + origin.y + 2.0),
                    NSSize::new(26.0, (r.size.height - 4.0).max(12.0)),
                );
                look.text.alpha(0.14).color().setFill();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(pill, 4.0, 4.0).fill();
                let badge = NSString::from_str("⋯");
                // SAFETY: attributes match AppKit keys.
                let attrs = unsafe {
                    NSDictionary::from_slices::<NSString>(
                        &[NSFontAttributeName, NSForegroundColorAttributeName],
                        &[small_font.as_ref(), look.numbers.color().as_ref()],
                    )
                };
                // SAFETY: called during drawRect:.
                unsafe {
                    badge.drawAtPoint_withAttributes(
                        NSPoint::new(pill.origin.x + 6.0, pill.origin.y),
                        Some(&attrs),
                    );
                }
            }
            if look.ambiguous {
                let lt = core.line_text(line);
                if !lt.is_ascii() {
                    let ls = core.lines.borrow().start(line);
                    let stroke = look.warning.color();
                    stroke.setStroke();
                    for (range, _) in scan::odd(&lt) {
                        for row in core.rows(&(ls + range.start..ls + range.end)) {
                            let box_r = NSRect::new(
                                NSPoint::new(
                                    row.origin.x + origin.x,
                                    row.origin.y + origin.y + 1.0,
                                ),
                                NSSize::new(
                                    row.size.width.max(4.0),
                                    (row.size.height - 2.0).max(6.0),
                                ),
                            );
                            let p = NSBezierPath::bezierPathWithRect(box_r);
                            p.setLineWidth(1.0);
                            p.stroke();
                        }
                    }
                }
            }
        }

        // Problem wavy underlines.
        let problems = core.problems.borrow();
        if !problems.is_empty() {
            for prob in problems.iter() {
                if prob.place.end < start || prob.place.start > end {
                    continue;
                }
                let color = match prob.severity {
                    Severity::Error => look.error,
                    Severity::Warning => look.warning,
                };
                color.color().setStroke();
                for row in core.rows(&prob.place) {
                    let y = row.origin.y + origin.y + row.size.height - 2.0;
                    let x0 = row.origin.x + origin.x;
                    let x1 = x0 + row.size.width.max(6.0);
                    let path = NSBezierPath::bezierPath();
                    path.setLineWidth(1.1);
                    let mut x = x0;
                    let mut up = false;
                    path.moveToPoint(NSPoint::new(x, y));
                    while x < x1 {
                        x = (x + 3.0).min(x1);
                        path.lineToPoint(NSPoint::new(x, if up { y - 2.0 } else { y }));
                        up = !up;
                    }
                    path.stroke();
                }
            }
        }

        // Command+Hover link underline.
        if let Some(link) = core.link.borrow().clone() {
            if link.end >= start && link.start <= end {
                look.accent.color().setFill();
                for row in core.rows(&link) {
                    NSRectFillUsingOperation(
                        NSRect::new(
                            NSPoint::new(
                                row.origin.x + origin.x,
                                row.origin.y + origin.y + row.size.height - 2.0,
                            ),
                            NSSize::new(row.size.width.max(4.0), 1.2),
                        ),
                        NSCompositingOperation::SourceOver,
                    );
                }
            }
        }

        // Inline Git blame aside text after the line end.
        if let Some((blame_line, note)) = core.aside.borrow().clone() {
            if lines.contains(&blame_line) && !between.is_hidden(blame_line) {
                let line_end = core.lines.borrow().end(blame_line);
                let r = core.caret_at(line_end);
                let s = NSString::from_str(&note);
                let color = look.numbers.alpha(0.75).color();
                // SAFETY: attributes match AppKit keys.
                let attrs = unsafe {
                    NSDictionary::from_slices::<NSString>(
                        &[NSFontAttributeName, NSForegroundColorAttributeName],
                        &[small_font.as_ref(), color.as_ref()],
                    )
                };
                // SAFETY: called during drawRect:.
                unsafe {
                    s.drawAtPoint_withAttributes(
                        NSPoint::new(r.origin.x + origin.x + 24.0, r.origin.y + origin.y + 1.0),
                        Some(&attrs),
                    );
                }
            }
        }
    }
}
