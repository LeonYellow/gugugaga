//! The views descriptions turn into. They hold no state of the page, only what they show.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{
    define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message,
};
use objc2_app_kit::*;
use objc2_foundation::*;
use objc2_quartz_core::{CABasicAnimation, CALayer, CAMediaTiming};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::element::{Acts, Click, Cursor, Drag, Field, Handler, Key, Look, Pasted, Ring, Stroke};
use crate::platform::{Size, View, Window};
use crate::{menu, text};

/// A press counts as a drag once it moved this far.
const SLACK: f64 = 3.0;

type ResizeFn = Rc<dyn Fn(NSSize)>;
type KeyFn = Rc<dyn Fn(Key) -> bool>;
type PasteFn = Rc<dyn Fn(Pasted) -> bool>;

#[derive(Default)]
pub struct PaneIvars {
    look: RefCell<Look>,
    acts: RefCell<Acts>,
    over: Cell<bool>,
    down: Cell<bool>,
    dragging: Cell<bool>,
    /// It has handed on what is scrolled right now.
    shared: Cell<bool>,
    began: Cell<(f64, f64)>,
    tracking: RefCell<Option<Retained<NSTrackingArea>>>,
    resized: RefCell<Option<ResizeFn>>,
}

define_class!(
    /// A container: a background, a border, and what happens when it is clicked.
    // SAFETY: NSView has no subclassing requirements, and this adds no Drop.
    #[unsafe(super(NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PaneIvars]
    pub struct Pane;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for Pane {}

    impl Pane {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }

        #[unsafe(method(wantsUpdateLayer))]
        fn wants_update_layer(&self) -> bool {
            true
        }

        #[unsafe(method(updateLayer))]
        fn update_layer(&self) {
            if let Some(layer) = self.layer() {
                self.paint(&layer);
            }
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDownCanMoveWindow))]
        fn moves_window(&self) -> bool {
            self.ivars().acts.borrow().moves_window
        }

        /// Text and pictures in something that can be clicked are part of it.
        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> Option<Retained<NSView>> {
            // SAFETY: the superclass takes the same point and returns the same type.
            let hit: Option<Retained<NSView>> = unsafe { msg_send![super(self), hitTest: point] };
            let (own, through) = {
                let acts = self.ivars().acts.borrow();
                let own = acts.click.is_some() || acts.drag.is_some() || acts.opens;
                (own, acts.through)
            };
            match hit {
                Some(hit) if through && std::ptr::eq(&*hit, &**self) => None,
                Some(hit) if own && is_passive(&hit) => Some(Retained::into_super(self.retain())),
                hit => hit,
            }
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            // SAFETY: the superclass takes the same size.
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            let resized = self.ivars().resized.borrow().clone();
            if let Some(resized) = resized {
                resized(size);
            }
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking(&self) {
            // SAFETY: the superclass has the same method.
            let _: () = unsafe { msg_send![super(self), updateTrackingAreas] };
            self.track();
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let (x, y) = (event.scrollingDeltaX(), event.scrollingDeltaY());
            let both = self.ivars().acts.borrow().scrolls.clone();
            if let Some(act) = both {
                // A wheel counts in steps, and a trackpad in points.
                let step = if event.hasPreciseScrollingDeltas() { 1.0 } else { 12.0 };
                return act((x * step, y * step));
            }
            let act = self.ivars().acts.borrow().wheel.clone();
            if let Some(act) = act.filter(|_| x.abs() > y.abs()) {
                return act(-x);
            }
            // What the other one does not want either comes back here.
            let shares = self.ivars().acts.borrow().shares_wheel && !self.ivars().shared.get();
            if let Some(inside) = shares.then(|| largest_scroller(self)).flatten() {
                self.ivars().shared.set(true);
                inside.scrollWheel(event);
                self.ivars().shared.set(false);
                return;
            }
            // SAFETY: the superclass takes the same event.
            unsafe { msg_send![super(self), scrollWheel: event] }
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.hover(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.hover(false);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if self.ivars().acts.borrow().moves_window {
                return self.move_window(event);
            }
            let (clicks, drags, opens) = {
                let acts = self.ivars().acts.borrow();
                let opens = acts.menu.clone().filter(|_| acts.opens);
                (acts.click.is_some(), acts.drag.is_some(), opens)
            };
            if let Some(items) = opens {
                return menu::open(
                    &items(),
                    &View::from_ns(Retained::into_super(self.retain())),
                    0.0,
                    self.bounds().size.height + 4.0,
                );
            }
            if !clicks && !drags {
                // SAFETY: the superclass takes the same event and passes it on to its parent.
                return unsafe { msg_send![super(self), mouseDown: event] };
            }
            self.ivars().began.set(self.spot(event));
            self.ivars().dragging.set(false);
            self.press(true);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            if self.ivars().down.get() {
                self.dragged(event, false);
            } else {
                // SAFETY: as above.
                unsafe { msg_send![super(self), mouseDragged: event] }
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            if !self.ivars().down.get() {
                // SAFETY: as above.
                return unsafe { msg_send![super(self), mouseUp: event] };
            }
            self.press(false);
            if self.ivars().dragging.replace(false) {
                return self.dragged(event, true);
            }
            let at = self.convertPoint_fromView(event.locationInWindow(), None);
            let size = self.bounds().size;
            let inside = at.x >= 0.0 && at.y >= 0.0 && at.x <= size.width && at.y <= size.height;
            let act = self.ivars().acts.borrow().click.clone();
            if let Some(act) = act.filter(|_| inside) {
                note(event);
                act(click(event, at));
            }
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            let items = self.ivars().acts.borrow().menu.clone();
            match items {
                Some(items) => {
                    let at = self.convertPoint_fromView(event.locationInWindow(), None);
                    menu::open(
                        &items(),
                        &View::from_ns(Retained::into_super(self.retain())),
                        at.x,
                        at.y,
                    );
                }
                // SAFETY: as above.
                None => unsafe { msg_send![super(self), rightMouseDown: event] },
            }
        }

        #[unsafe(method(magnifyWithEvent:))]
        fn magnify(&self, event: &NSEvent) {
            let act = self.ivars().acts.borrow().pinch.clone();
            match act {
                Some(act) => act(event.magnification()),
                // SAFETY: the superclass takes the same event and passes it on to its parent.
                None => unsafe { msg_send![super(self), magnifyWithEvent: event] },
            }
        }

        #[unsafe(method(otherMouseUp:))]
        fn other_mouse_up(&self, event: &NSEvent) {
            let act = self.ivars().acts.borrow().middle.clone();
            match act.filter(|_| event.buttonNumber() == 2) {
                Some(act) => {
                    let at = self.convertPoint_fromView(event.locationInWindow(), None);
                    act(click(event, at));
                }
                // SAFETY: the superclass takes the same event and passes it on to its parent.
                None => unsafe { msg_send![super(self), otherMouseUp: event] },
            }
        }

        #[unsafe(method(resetCursorRects))]
        fn reset_cursor_rects(&self) {
            let cursor = match self.ivars().acts.borrow().cursor {
                Some(Cursor::Hand) => NSCursor::pointingHandCursor(),
                Some(Cursor::Text) => NSCursor::IBeamCursor(),
                #[allow(deprecated)]
                Some(Cursor::ResizeColumns) => NSCursor::resizeLeftRightCursor(),
                #[allow(deprecated)]
                Some(Cursor::ResizeRows) => NSCursor::resizeUpDownCursor(),
                Some(Cursor::Arrow) => NSCursor::arrowCursor(),
                None => return,
            };
            self.addCursorRect_cursor(self.bounds(), &cursor);
        }

        #[unsafe(method(accessibilityPerformPress))]
        fn perform_press(&self) -> bool {
            let act = self.ivars().acts.borrow().click.clone();
            let known = act.is_some();
            if let Some(act) = act {
                act(Click { count: 1, ..Click::default() });
            }
            known
        }
    }

    // SAFETY: the methods have the types AppKit passes.
    unsafe impl NSDraggingDestination for Pane {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, _info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            if self.ivars().acts.borrow().drop.is_some() {
                self.hover(true);
                NSDragOperation::Copy
            } else {
                NSDragOperation::None
            }
        }

        #[unsafe(method(draggingExited:))]
        fn dragging_exited(&self, _info: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            self.hover(false);
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            self.hover(false);
            let act = self.ivars().acts.borrow().drop.clone();
            let files = files(&info.draggingPasteboard());
            match act {
                Some(act) if !files.is_empty() => {
                    act(files);
                    true
                }
                _ => false,
            }
        }
    }
);

/// Whether a view does nothing of its own when it is clicked.
fn is_passive(view: &NSView) -> bool {
    match view.downcast_ref::<Pane>() {
        Some(pane) => !pane.ivars().acts.borrow().any(),
        None => {
            view.downcast_ref::<Label>().is_some()
                || view.downcast_ref::<NSImageView>().is_some()
                || view.downcast_ref::<NSProgressIndicator>().is_some()
        }
    }
}

thread_local! {
    static HELD: Cell<Click> = const { Cell::new(Click { count: 0, command: false, shift: false, option: false, control: false, x: 0.0, y: 0.0 }) };
}

/// Which keys were held down when something was clicked last, for links, which only say where they lead.
pub fn held() -> Click {
    HELD.get()
}

/// Remembers them, for whoever hears of a click in another way than by a [`Click`].
pub(crate) fn note(event: &NSEvent) {
    HELD.set(click(event, NSPoint::ZERO));
}

/// Forgets them, since a menu or a key says what comes next.
pub fn let_go() {
    HELD.set(Click::default());
}

fn click(event: &NSEvent, at: NSPoint) -> Click {
    let flags = event.modifierFlags();
    Click {
        count: event.clickCount().max(1) as usize,
        command: flags.contains(NSEventModifierFlags::Command),
        shift: flags.contains(NSEventModifierFlags::Shift),
        option: flags.contains(NSEventModifierFlags::Option),
        control: flags.contains(NSEventModifierFlags::Control),
        x: at.x,
        y: at.y,
    }
}

/// The files on a pasteboard, by path.
pub fn files(board: &NSPasteboard) -> Vec<String> {
    // SAFETY: a constant string AppKit defines.
    let kind = unsafe { NSPasteboardTypeFileURL };
    let items = board.pasteboardItems();
    items
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let url = NSURL::URLWithString(&*item.stringForType(kind)?)?;
            Some(url.path()?.to_string())
        })
        .collect()
}

/// The largest thing in a view that scrolls up and down.
fn largest_scroller(view: &NSView) -> Option<Retained<NSScrollView>> {
    let size = |it: &NSScrollView| it.frame().size.width * it.frame().size.height;
    let found = view.subviews().into_iter().filter_map(|it| {
        let own = it.downcast_ref::<NSScrollView>();
        match own.filter(|it| it.hasVerticalScroller()) {
            Some(own) => Some(own.retain()),
            None => largest_scroller(&it),
        }
    });
    found.max_by(|a, b| size(a).total_cmp(&size(b)))
}

impl Pane {
    pub fn new(main: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(main).set_ivars(PaneIvars::default());
        // SAFETY: NSView's plain initializer.
        let view: Retained<Self> = unsafe { msg_send![super(this), init] };
        view.setWantsLayer(true);
        view.setLayerContentsRedrawPolicy(NSViewLayerContentsRedrawPolicy::OnSetNeedsDisplay);
        view
    }

    pub fn on_resize(&self, act: impl Fn(Size) + 'static) {
        self.ivars()
            .resized
            .replace(Some(Rc::new(move |size: NSSize| act(Size::from(size)))));
    }

    pub fn size(&self) -> Size {
        Size::from(self.frame().size)
    }

    pub fn view(&self) -> View {
        View::from_ns(Retained::into_super(self.retain()))
    }

    pub fn look(&self, look: &Look) {
        if *self.ivars().look.borrow() == *look {
            return;
        }
        if look.fade_in
            && !self.ivars().look.borrow().fade_in
            && !NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
        {
            if let Some(layer) = self.layer() {
                // Only the presentation opacity changes. Layout, keyboard focus and
                // pointer targets are final from the first frame.
                let name = ns_string!("opacity");
                let fade = CABasicAnimation::animationWithKeyPath(Some(name));
                fade.setDuration(0.14);
                // SAFETY: opacity is a scalar and Core Animation retains both numbers.
                unsafe {
                    fade.setFromValue(Some(&NSNumber::new_f64(0.28)));
                    fade.setToValue(Some(&NSNumber::new_f64(look.opacity)));
                }
                layer.addAnimation_forKey(&fade, Some(ns_string!("gugugaga.appear")));
            }
        }
        self.setAlphaValue(look.opacity);
        self.setClipsToBounds(look.clips);
        self.ivars().look.replace(look.clone());
        self.setNeedsDisplay(true);
    }

    pub fn acts(&self, acts: &Acts) {
        let (cursor, drops) = {
            let before = self.ivars().acts.borrow();
            (
                before.cursor != acts.cursor,
                before.drop.is_some() != acts.drop.is_some(),
            )
        };
        self.ivars().acts.replace(acts.clone());
        if cursor {
            if let Some(window) = self.window() {
                window.invalidateCursorRectsForView(self);
            }
        }
        if drops {
            // SAFETY: a constant string AppKit defines.
            let kind = unsafe { NSPasteboardTypeFileURL };
            if acts.drop.is_some() {
                self.registerForDraggedTypes(&NSArray::from_slice(&[kind]));
            } else {
                self.unregisterDraggedTypes();
            }
        }
        self.track();
    }

    pub fn current_acts(&self) -> Acts {
        self.ivars().acts.borrow().clone()
    }

    fn paint(&self, layer: &CALayer) {
        let ivars = self.ivars();
        let look = ivars.look.borrow();
        let pressed = look.pressed.filter(|_| ivars.down.get());
        let hover = look.hover.filter(|_| ivars.over.get());
        let color = pressed.or(hover).or(look.background);
        layer.setBackgroundColor(color.map(|it| it.layer_color()).as_deref());
        layer.setCornerRadius(look.radius);
        layer.setBorderWidth(if look.border.is_some() { 1.0 } else { 0.0 });
        if let Some(border) = look.border {
            layer.setBorderColor(Some(&border.layer_color()));
        }
        layer.setMasksToBounds(look.clips);
        if look.shadow {
            // On light surfaces the same shadow would look like dirt.
            let light = look.background.is_some_and(|it| it.rgb.parts().1 > 0.5);
            layer.setShadowOpacity(if light { 0.14 } else { 0.35 });
            layer.setShadowRadius(if light { 12.0 } else { 18.0 });
            layer.setShadowOffset(NSSize::new(0.0, if light { 4.0 } else { 8.0 }));
        } else {
            layer.setShadowOpacity(0.0);
        }
    }

    /// A double click does what the user chose in System Settings for title bars.
    fn move_window(&self, event: &NSEvent) {
        let Some(window) = self.window() else { return };
        if event.clickCount() < 2 {
            return window.performWindowDragWithEvent(event);
        }
        let wish = NSUserDefaults::standardUserDefaults()
            .stringForKey(&NSString::from_str("AppleActionOnDoubleClick"))
            .map(|it| it.to_string());
        match wish.as_deref() {
            Some("Minimize") => window.performMiniaturize(None),
            Some("None") => {}
            _ => window.performZoom(None),
        }
    }

    /// Follows the pointer only where something depends on it.
    fn track(&self) {
        let ivars = self.ivars();
        let wanted = ivars.look.borrow().hover.is_some() || ivars.acts.borrow().hover.is_some();
        let mut tracking = ivars.tracking.borrow_mut();
        if wanted == tracking.is_some() {
            return;
        }
        if let Some(area) = tracking.take() {
            self.removeTrackingArea(&area);
            return;
        }
        let options = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveInActiveApp
            | NSTrackingAreaOptions::InVisibleRect;
        // SAFETY: the owner is this view, which removes the area before it goes.
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                <NSTrackingArea as objc2::AnyThread>::alloc(),
                self.bounds(),
                options,
                Some(self),
                None,
            )
        };
        self.addTrackingArea(&area);
        *tracking = Some(area);
    }

    /// Rebinding an active mouse target would deliver the release to the wrong row.
    pub(crate) fn at_rest(&self) -> bool {
        let ivars = self.ivars();
        !ivars.over.get() && !ivars.down.get() && !ivars.dragging.get()
    }

    fn hover(&self, over: bool) {
        if self.ivars().over.replace(over) != over {
            self.setNeedsDisplay(true);
            let act = self.ivars().acts.borrow().hover.clone();
            if let Some(act) = act {
                act(over);
            }
        }
    }

    fn press(&self, down: bool) {
        self.ivars().down.set(down);
        self.setNeedsDisplay(true);
    }

    /// Where something happened in what the window holds, from its top left corner.
    fn spot(&self, event: &NSEvent) -> (f64, f64) {
        let at = event.locationInWindow();
        let Some(page) = self.window().and_then(|it| it.contentView()) else {
            return (at.x, -at.y);
        };
        let at = page.convertPoint_fromView(at, None);
        let high = page.bounds().size.height;
        (at.x, if page.isFlipped() { at.y } else { high - at.y })
    }

    fn dragged(&self, event: &NSEvent, ended: bool) {
        let act = self.ivars().acts.borrow().drag.clone();
        let Some(act) = act else { return };
        let (began, at) = (self.ivars().began.get(), self.spot(event));
        let (x, y) = (at.0 - began.0, at.1 - began.1);
        if !ended && !self.ivars().dragging.get() && x.hypot(y) < SLACK {
            return;
        }
        // What is let go at once has not been dragged before either.
        let first = !self.ivars().dragging.replace(!ended) && !ended;
        act(Drag {
            x,
            y,
            at,
            began: first,
            ended,
        });
    }
}

pub struct LabelIvars {
    text: RefCell<Retained<NSAttributedString>>,
}

define_class!(
    /// Text that is only read.
    // SAFETY: NSView has no subclassing requirements, and this adds no Drop.
    #[unsafe(super(NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = LabelIvars]
    pub struct Label;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for Label {}

    impl Label {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }

        #[unsafe(method(mouseDownCanMoveWindow))]
        fn moves_window(&self) -> bool {
            false
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let text = self.ivars().text.borrow().clone();
            text.drawWithRect_options_context(self.bounds(), text::drawing_options(), None);
        }
    }
);

impl Label {
    pub fn new(main: MainThreadMarker, text: Retained<NSAttributedString>) -> Retained<Self> {
        let this = Self::alloc(main).set_ivars(LabelIvars {
            text: RefCell::new(text),
        });
        // SAFETY: NSView's plain initializer.
        let view: Retained<Self> = unsafe { msg_send![super(this), init] };
        view.setWantsLayer(true);
        view.setClipsToBounds(true);
        view.setLayerContentsRedrawPolicy(NSViewLayerContentsRedrawPolicy::DuringViewResize);
        view
    }

    pub fn show(&self, text: Retained<NSAttributedString>) {
        self.ivars().text.replace(text);
        self.setNeedsDisplay(true);
    }
}

pub struct ActionIvars {
    act: RefCell<Option<Handler<Retained<NSObject>>>>,
}

define_class!(
    /// Hears from one control.
    // SAFETY: NSObject has no subclassing requirements, and this adds no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ActionIvars]
    pub struct Action;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for Action {}

    impl Action {
        #[unsafe(method(fire:))]
        fn fire(&self, sender: &NSObject) {
            let act = self.ivars().act.borrow().clone();
            if let Some(act) = act {
                act(sender.retain());
            }
        }
    }
);

impl Action {
    pub fn on(main: MainThreadMarker, control: &NSControl) -> Retained<Self> {
        let this = Self::alloc(main).set_ivars(ActionIvars {
            act: RefCell::default(),
        });
        // SAFETY: NSObject's initializer; the method takes the sender, and the control's owner
        // keeps this for as long as the control.
        unsafe {
            let this: Retained<Self> = msg_send![super(this), init];
            control.setTarget(Some(&this));
            control.setAction(Some(sel!(fire:)));
            this
        }
    }

    pub fn set(&self, act: Option<Handler<Retained<NSObject>>>) {
        self.ivars().act.replace(act);
    }
}

#[derive(Default)]
pub struct WatcherIvars {
    changed: RefCell<Option<Handler<String>>>,
    key: RefCell<Option<KeyFn>>,
    blurred: RefCell<Option<Handler<()>>>,
    edited: RefCell<Option<Handler<(String, usize)>>>,
    /// The text its owner knows of.
    known: RefCell<String>,
}

define_class!(
    /// Hears what is typed into a text field.
    // SAFETY: NSObject has no subclassing requirements, and this adds no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = WatcherIvars]
    pub struct Watcher;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for Watcher {}

    // SAFETY: the methods have the types AppKit passes.
    unsafe impl NSControlTextEditingDelegate for Watcher {
        #[unsafe(method(controlTextDidChange:))]
        fn control_changed(&self, note: &NSNotification) {
            let field = note
                .object()
                .and_then(|it| it.downcast::<NSTextField>().ok());
            if let Some(field) = field {
                self.tell(field.stringValue().to_string());
            }
        }

        #[unsafe(method(controlTextDidEndEditing:))]
        fn control_ended(&self, _note: &NSNotification) {
            self.left();
        }

        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn control_command(&self, control: &NSControl, view: &NSTextView, command: Sel) -> bool {
            self.command(view, command) || step_from(control, command)
        }
    }
    // SAFETY: the protocol has no required methods.
    unsafe impl NSTextFieldDelegate for Watcher {}

    // SAFETY: the methods have the types AppKit passes.
    unsafe impl NSTextDelegate for Watcher {
        #[unsafe(method(textDidChange:))]
        fn text_changed(&self, note: &NSNotification) {
            let view = note
                .object()
                .and_then(|it| it.downcast::<NSTextView>().ok());
            if let Some(view) = view {
                let text = view.string().to_string();
                self.ivars().known.replace(text.clone());
                self.tell(text);
                self.tell_place(&view);
                view.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(textDidEndEditing:))]
        fn text_ended(&self, _note: &NSNotification) {
            self.left();
        }
    }
    // SAFETY: as above.
    unsafe impl NSTextViewDelegate for Watcher {
        #[unsafe(method(textView:doCommandBySelector:))]
        fn text_command(&self, view: &NSTextView, command: Sel) -> bool {
            self.command(view, command)
        }

        #[unsafe(method(textViewDidChangeSelection:))]
        fn text_selected(&self, note: &NSNotification) {
            let view = note
                .object()
                .and_then(|it| it.downcast::<NSTextView>().ok());
            // It also moves while something is typed, before that is in place. That is told soon.
            let same =
                |view: &NSTextView| view.string().to_string() == *self.ivars().known.borrow();
            if let Some(view) = view.filter(|it| same(it)) {
                self.tell_place(&view);
            }
        }
    }
);

impl Watcher {
    pub fn new(main: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(main).set_ivars(WatcherIvars::default());
        // SAFETY: NSObject's initializer.
        unsafe { msg_send![super(this), init] }
    }

    pub fn set(&self, field: &Field) {
        self.ivars().changed.replace(field.changed.clone());
        self.ivars().key.replace(field.key.clone());
        self.ivars().blurred.replace(field.blurred.clone());
        self.ivars().edited.replace(field.edited.clone());
    }

    /// The text was changed by its owner, who need not hear of it.
    pub fn knows(&self, text: &str) {
        self.ivars().known.replace(text.to_owned());
    }

    fn tell_place(&self, view: &NSTextView) {
        let act = self.ivars().edited.borrow().clone();
        if let Some(act) = act {
            let range = NSText::selectedRange(view);
            let text = self.ivars().known.borrow().clone();
            act((text, range.location + range.length));
        }
    }

    fn tell(&self, text: String) {
        let act = self.ivars().changed.borrow().clone();
        if let Some(act) = act {
            act(text);
        }
    }

    fn left(&self) {
        let act = self.ivars().blurred.borrow().clone();
        if let Some(act) = act {
            act(());
        }
    }

    /// Offers a key to the owner, who says whether they took it.
    fn offer(&self, key: Key) -> bool {
        let act = self.ivars().key.borrow().clone();
        act.is_some_and(|it| it(key))
    }

    /// Offers a key to the owner. An input method that still puts letters together never gets here.
    fn command(&self, view: &NSTextView, command: Sel) -> bool {
        let flags = NSApplication::sharedApplication(self.mtm())
            .currentEvent()
            .map_or(NSEventModifierFlags::empty(), |it| it.modifierFlags());
        let enter = |shift: bool, option: bool| Key::Enter {
            command: flags.contains(NSEventModifierFlags::Command),
            shift,
            option,
        };
        let shift = flags.contains(NSEventModifierFlags::Shift);
        let key = if command == sel!(insertNewline:) {
            enter(shift, false)
        } else if command == sel!(insertLineBreak:) {
            enter(true, false)
        } else if command == sel!(insertNewlineIgnoringFieldEditor:) {
            enter(shift, true)
        } else if command == sel!(cancelOperation:) || command == sel!(complete:) {
            Key::Escape
        } else if command == sel!(moveUp:) {
            Key::Up
        } else if command == sel!(moveDown:) {
            Key::Down
        } else if command == sel!(moveToBeginningOfDocument:)
            || command == sel!(scrollToBeginningOfDocument:)
        {
            Key::First
        } else if command == sel!(moveToEndOfDocument:) || command == sel!(scrollToEndOfDocument:) {
            Key::Last
        } else if command == sel!(insertTab:) {
            Key::Tab
        } else if command == sel!(insertBacktab:) {
            Key::BackTab
        } else if command == sel!(deleteBackward:) && view.string().length() == 0 {
            Key::BackspaceAtStart
        } else if shift && (command == sel!(deleteBackward:) || command == sel!(deleteForward:)) {
            Key::ShiftDelete
        } else {
            return false;
        };
        self.offer(key)
    }
}

/// Goes on to the next field of a form, or back to the one before. Fields of what lies below the form
/// are left alone.
fn step_from(field: &NSView, command: Sel) -> bool {
    let by = if command == sel!(insertTab:) {
        1
    } else if command == sel!(insertBacktab:) {
        -1
    } else {
        return false;
    };
    let mut way = vec![field.retain()];
    // SAFETY: called on the main thread by AppKit, as for every view.
    while let Some(next) = way.last().and_then(|it| unsafe { it.superview() }) {
        way.push(next);
    }
    // The window's own frame, what it holds, the root of the tree, and then its layers.
    let layer = way.len().checked_sub(4).map(|at| way[at].clone());
    let (Some(layer), Some(window)) = (layer, field.window()) else {
        return false;
    };
    let mut all = Vec::new();
    fields_in(&layer, &mut all);
    let Some(at) = all.iter().position(|it| std::ptr::eq(&**it, field)) else {
        return false;
    };
    let next = (at as isize + by).rem_euclid(all.len() as isize) as usize;
    next != at && window.makeFirstResponder(Some(&all[next]))
}

fn fields_in(view: &NSView, all: &mut Vec<Retained<NSView>>) {
    if view.isHidden() {
        return;
    }
    let line = view.downcast_ref::<NSTextField>();
    let area = view.downcast_ref::<Area>();
    if line.is_some_and(|it| it.isEditable() && it.isEnabled())
        || area.is_some_and(|it| it.isEditable())
    {
        return all.push(view.retain());
    }
    for part in view.subviews() {
        fields_in(&part, all);
    }
}

/// Tells the field that has the keyboard of a key the system keeps from it, which is Return while
/// Command is held. False when nobody there wants it.
pub fn tell_field(window: &Window, key: Key) -> bool {
    let text = window.ns().firstResponder();
    let Some(text) = text.and_then(|it| it.downcast::<NSTextView>().ok()) else {
        return false;
    };
    // SAFETY: a text view has a delegate, which is an object or nothing.
    let mut owner: Option<Retained<AnyObject>> = unsafe { msg_send![&text, delegate] };
    // Fields of one line borrow a text view from their window.
    let field = owner
        .clone()
        .and_then(|it| it.downcast::<NSTextField>().ok());
    if let Some(field) = field {
        // SAFETY: as above.
        owner = unsafe { msg_send![&field, delegate] };
    }
    let watcher = owner.and_then(|it| it.downcast::<Watcher>().ok());
    watcher.is_some_and(|it| it.offer(key))
}

/// Dispatches a standard editing action (`copy`, `cut`, `paste`, `pasteAndMatchStyle`, `selectAll`,
/// `undo`, `redo`, `delete`) directly to `window`'s current first responder, even when `window` is
/// not currently the key window (e.g. during focus transitions or background tests).
pub fn perform_edit(window: &Window, name: &str) -> bool {
    let Some(main) = MainThreadMarker::new() else {
        return false;
    };
    let action = match name {
        "copy" => sel!(copy:),
        "cut" => sel!(cut:),
        "paste" => sel!(paste:),
        "pasteAndMatchStyle" => sel!(pasteAsPlainText:),
        "selectAll" => sel!(selectAll:),
        "undo" => sel!(undo:),
        "redo" => sel!(redo:),
        "delete" => sel!(delete:),
        _ => return false,
    };
    let app = NSApplication::sharedApplication(main);
    let Some(first) = window.ns().firstResponder() else {
        return false;
    };
    let target: &AnyObject = &first;
    // SAFETY: `action` is a standard AppKit editing selector taking an optional sender.
    unsafe { app.sendAction_to_from(action, Some(target), None) }
}

pub struct AreaIvars {
    storage: Retained<NSTextStorage>,
    layout: Retained<NSLayoutManager>,
    container: Retained<NSTextContainer>,
    placeholder: RefCell<Option<Retained<NSAttributedString>>>,
    pasted: RefCell<Option<PasteFn>>,
}

define_class!(
    /// Text of several lines that can be edited, with words of advice while it is empty.
    // SAFETY: NSTextView may be subclassed, and this adds no Drop.
    #[unsafe(super(NSTextView, NSText, NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AreaIvars]
    pub struct Area;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for Area {}

    impl Area {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, dirty: NSRect) {
            // SAFETY: the superclass takes the same rectangle.
            let _: () = unsafe { msg_send![super(self), drawRect: dirty] };
            let text: &NSTextView = self;
            if self.string().length() == 0 && !NSTextInputClient::hasMarkedText(text) {
                if let Some(text) = &*self.ivars().placeholder.borrow() {
                    let inset = self.textContainerInset();
                    let mut room = self.bounds();
                    room.origin.x += inset.width;
                    room.origin.y += inset.height;
                    room.size.width -= 2.0 * inset.width;
                    text.drawWithRect_options_context(room, text::drawing_options(), None);
                }
            }
        }

        /// A click also counts when it is what brings the window to the front.
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(copy:))]
        fn copy(&self, sender: Option<&NSObject>) {
            if crate::clipboard::is_isolated() {
                let chosen = NSTextInputClient::selectedRange(self as &NSTextView);
                if chosen.length > 0 {
                    let selected = self.string().substringWithRange(chosen).to_string();
                    crate::clipboard::write(&selected);
                }
                return;
            }
            // SAFETY: the superclass takes the same sender.
            unsafe { msg_send![super(self), copy: sender] }
        }

        #[unsafe(method(cut:))]
        fn cut(&self, sender: Option<&NSObject>) {
            if crate::clipboard::is_isolated() {
                let own: &NSTextView = self;
                let chosen = NSTextInputClient::selectedRange(own);
                if chosen.length > 0 {
                    let selected = self.string().substringWithRange(chosen).to_string();
                    crate::clipboard::write(&selected);
                    if self.isEditable() {
                        let empty = NSString::from_str("");
                        // SAFETY: `chosen` is the current selected range on `own`.
                        unsafe { NSTextInputClient::insertText_replacementRange(own, &empty, chosen) };
                    }
                }
                return;
            }
            // SAFETY: the superclass takes the same sender.
            unsafe { msg_send![super(self), cut: sender] }
        }

        #[unsafe(method(paste:))]
        fn paste(&self, sender: Option<&NSObject>) {
            let act = self.ivars().pasted.borrow().clone();
            if crate::clipboard::is_isolated() {
                let files = crate::clipboard::files();
                let taken = act.is_some_and(|act| {
                    if !files.is_empty() {
                        return act(Pasted::Files(files));
                    }
                    if let Some(png) = crate::clipboard::picture() {
                        return act(Pasted::Picture(png));
                    }
                    let plain = crate::clipboard::read();
                    !plain.is_empty() && act(Pasted::Text(plain))
                });
                if !taken && self.isEditable() {
                    let plain = crate::clipboard::read();
                    if !plain.is_empty() {
                        let own: &NSTextView = self;
                        let chosen = NSTextInputClient::selectedRange(own);
                        let text = NSString::from_str(&plain);
                        // SAFETY: `chosen` is the current selected range on `own`.
                        unsafe { NSTextInputClient::insertText_replacementRange(own, &text, chosen) };
                    }
                }
                return;
            }
            let taken = act.is_some_and(|act| {
                let board = NSPasteboard::generalPasteboard();
                let files = files(&board);
                if !files.is_empty() {
                    return act(Pasted::Files(files));
                }
                if let Some(png) = picture(&board) {
                    return act(Pasted::Picture(png));
                }
                // SAFETY: constant string AppKit defines.
                let plain = unsafe { board.stringForType(NSPasteboardTypeString) };
                plain.is_some_and(|text| text.length() > 0 && act(Pasted::Text(text.to_string())))
            });
            if !taken {
                // SAFETY: the superclass takes the same sender. Fonts and colours stay behind.
                unsafe { msg_send![super(self), pasteAsPlainText: sender] }
            }
        }
    }
);

/// Whether plain text accompanying image data on the clipboard looks like metadata from a
/// browser/messenger "Copy Image" action (empty, image URL, or image filename) rather than real
/// copied text (such as Word/Excel/Keynote selections that also export a TIFF preview).
fn is_image_metadata_text(plain: &str) -> bool {
    let trimmed = plain.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.contains(['\n', '\r', '\t']) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if (lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("file://"))
        && !trimmed.contains(' ')
    {
        return true;
    }
    [
        ".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".heic", ".tiff", ".tif", ".svg",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

/// A picture on a pasteboard as PNG, ignoring TIFF/PNG thumbnails that accompany real copied text.
pub fn picture(board: &NSPasteboard) -> Option<Vec<u8>> {
    // SAFETY: constant strings AppKit defines.
    let (text, png, tiff) = unsafe {
        (
            NSPasteboardTypeString,
            NSPasteboardTypePNG,
            NSPasteboardTypeTIFF,
        )
    };
    if let Some(plain) = board.stringForType(text) {
        if !is_image_metadata_text(&plain.to_string()) {
            return None;
        }
    }
    if let Some(data) = board.dataForType(png) {
        return Some(data.to_vec());
    }
    if let Some(data) = board.dataForType(tiff) {
        let bitmap = NSBitmapImageRep::imageRepWithData(&data)?;
        let bitmap = bitmap.downcast::<NSBitmapImageRep>().ok()?;
        return crate::picture::png(&bitmap);
    }
    for uti in [
        "public.jpeg",
        "com.compuserve.gif",
        "org.webmproject.webp",
        "public.heic",
    ] {
        if let Some(data) = board.dataForType(&NSString::from_str(uti)) {
            if let Some(bitmap) = NSBitmapImageRep::imageRepWithData(&data)
                .and_then(|rep| rep.downcast::<NSBitmapImageRep>().ok())
            {
                if let Some(encoded) = crate::picture::png(&bitmap) {
                    return Some(encoded);
                }
            }
        }
    }
    None
}

impl Area {
    pub fn new(main: MainThreadMarker) -> Retained<Self> {
        // Explicit TextKit 1 stack avoids spinning up TextKit 2 alongside RichView's TextKit 1.
        let storage = NSTextStorage::new();
        let layout = NSLayoutManager::new();
        let container = NSTextContainer::initWithContainerSize(
            NSTextContainer::alloc(),
            NSSize::new(100.0, 1e7),
        );
        container.setLineFragmentPadding(0.0);
        container.setWidthTracksTextView(true);
        layout.addTextContainer(&container);
        storage.addLayoutManager(&layout);
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(100.0, 20.0));
        let this = Self::alloc(main).set_ivars(AreaIvars {
            storage,
            layout,
            container: container.clone(),
            placeholder: RefCell::default(),
            pasted: RefCell::default(),
        });
        // SAFETY: NSTextView's designated initializer with a TextKit 1 container.
        let view: Retained<Self> =
            unsafe { msg_send![super(this), initWithFrame: frame, textContainer: &*container] };
        view.setRichText(false);
        view.setAllowsUndo(true);
        view.setImportsGraphics(false);
        view.setUsesFontPanel(false);
        view.setUsesRuler(false);
        view.setUsesInspectorBar(false);
        view.setUsesFindBar(false);
        view.setUsesFindPanel(false);
        view.setDrawsBackground(false);
        view.setAutomaticQuoteSubstitutionEnabled(false);
        view.setAutomaticDashSubstitutionEnabled(false);
        view.setAutomaticTextReplacementEnabled(false);
        view.setAutomaticSpellingCorrectionEnabled(false);
        view.setContinuousSpellCheckingEnabled(false);
        view.setGrammarCheckingEnabled(false);
        view.setAutomaticDataDetectionEnabled(false);
        view.setAutomaticLinkDetectionEnabled(false);
        view.setSmartInsertDeleteEnabled(false);
        view.setVerticallyResizable(true);
        view.setHorizontallyResizable(false);
        view.setMaxSize(NSSize::new(1e7, 1e7));
        view
    }

    pub fn detach(&self) {
        let ivars = self.ivars();
        ivars.container.setTextView(None);
        ivars.storage.removeLayoutManager(&ivars.layout);
        let len = ivars.storage.length();
        if len > 0 {
            ivars.storage.deleteCharactersInRange(NSRange::new(0, len));
        }
        ivars.placeholder.replace(None);
        ivars.pasted.replace(None);
        if let Some(layer) = self.layer() {
            // SAFETY: clearing CALayer.contents releases any cached backing surface.
            unsafe { layer.setContents(None) };
        }
    }

    pub fn set(&self, field: &Field) {
        let placeholder = crate::element::Words {
            spans: vec![crate::element::span(field.placeholder.clone())],
            size: field.size,
            thickness: crate::element::Thickness::Regular,
            mono: field.mono,
            color: field.soft,
            lines: 1,
            align: crate::element::Align::Start,
        };
        let placeholder = text::attributed(&placeholder);
        self.ivars()
            .placeholder
            .replace(Some(placeholder.into_super()));
        self.ivars().pasted.replace(field.pasted.clone());
    }

    /// Replaces what is selected; see [`crate::tree::Tree::rewrite`].
    pub fn rewrite(&self, change: impl FnOnce(&str) -> (String, usize)) {
        let own: &NSTextView = self;
        let chosen = NSTextInputClient::selectedRange(own);
        let (text, after) = change(&self.string().substringWithRange(chosen).to_string());
        let text = NSString::from_str(&text);
        let caret = (chosen.location + text.length()).saturating_sub(after);
        // SAFETY: the range is the one that is selected, and the text is a string.
        unsafe { NSTextInputClient::insertText_replacementRange(own, &text, chosen) };
        self.setSelectedRange(NSRange::new(caret, 0));
    }

    /// How high the text is at the width it has now.
    pub fn text_height(&self, width: f64) -> f64 {
        let mut words = self.string().to_string();
        let is_empty = words.is_empty();
        // An empty last line counts too.
        if is_empty || words.ends_with('\n') {
            words.push('x');
        }
        let font = self.font();
        let string = NSMutableAttributedString::from_nsstring(&NSString::from_str(&words));
        let all = NSRange::new(0, string.length());
        // SAFETY: a font and a paragraph style are what these attributes ask for.
        unsafe {
            if let Some(font) = &font {
                string.addAttribute_value_range(NSFontAttributeName, font, all);
            }
            if let Some(style) = self.defaultParagraphStyle() {
                string.addAttribute_value_range(NSParagraphStyleAttributeName, &style, all);
            }
        }
        let room = NSSize::new(width.max(1.0), 1e7);
        let options = NSStringDrawingOptions::UsesLineFragmentOrigin
            | NSStringDrawingOptions::UsesFontLeading;
        let height = |text: &NSAttributedString| {
            let place = text.boundingRectWithSize_options_context(room, options, None);
            place.size.height.ceil()
        };
        // The words of advice can have higher letters.
        let advice = self.ivars().placeholder.borrow();
        let advice = advice.as_ref().filter(|_| is_empty);
        height(&string).max(advice.map_or(0.0, |it| height(it)))
    }
}

pub struct RingIvars {
    ring: Cell<Ring>,
}

define_class!(
    /// A circle that closes as something is used up.
    // SAFETY: NSView has no subclassing requirements, and this adds no Drop.
    #[unsafe(super(NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RingIvars]
    pub struct RingView;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for RingView {}

    impl RingView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let Ring { share, color, rest } = self.ivars().ring.get();
            let size = self.bounds().size;
            let middle = NSPoint::new(size.width / 2.0, size.height / 2.0);
            let radius = size.width.min(size.height) / 2.0 - 1.25;
            for (share, color) in [(1.0, rest), (share.clamp(0.0, 1.0), color)] {
                let path = NSBezierPath::new();
                path.setLineWidth(2.0);
                path.setLineCapStyle(NSLineCapStyle::Round);
                path.appendBezierPathWithArcWithCenter_radius_startAngle_endAngle_clockwise(
                    middle,
                    radius,
                    90.0,
                    90.0 - 360.0 * share,
                    true,
                );
                color.color().setStroke();
                if share > 0.0 {
                    path.stroke();
                }
            }
        }
    }
);

impl RingView {
    pub fn new(main: MainThreadMarker, ring: Ring) -> Retained<Self> {
        let this = Self::alloc(main).set_ivars(RingIvars {
            ring: Cell::new(ring),
        });
        // SAFETY: NSView's initializer.
        let view: Retained<Self> = unsafe { msg_send![super(this), init] };
        view.setClipsToBounds(true);
        view
    }

    pub fn show(&self, ring: Ring) {
        if self.ivars().ring.replace(ring) != ring {
            self.setNeedsDisplay(true);
        }
    }
}

pub struct SketchIvars {
    strokes: RefCell<Rc<Vec<Stroke>>>,
}

define_class!(
    /// Lines and dots.
    // SAFETY: NSView has no subclassing requirements, and this adds no Drop.
    #[unsafe(super(NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SketchIvars]
    pub struct SketchView;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for SketchView {}

    impl SketchView {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            for stroke in self.ivars().strokes.borrow().iter() {
                crate::pencil::paint(stroke);
            }
        }
    }
);

impl SketchView {
    pub fn new(main: MainThreadMarker, strokes: Rc<Vec<Stroke>>) -> Retained<Self> {
        let this = Self::alloc(main).set_ivars(SketchIvars {
            strokes: RefCell::new(strokes),
        });
        // SAFETY: NSView's initializer.
        let view: Retained<Self> = unsafe { msg_send![super(this), init] };
        view.setClipsToBounds(true);
        view
    }

    pub fn show(&self, strokes: Rc<Vec<Stroke>>) {
        if self.ivars().strokes.replace(Rc::clone(&strokes)) != strokes {
            self.setNeedsDisplay(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_image_metadata_text_from_copied_prose() {
        assert!(is_image_metadata_text(""));
        assert!(is_image_metadata_text("   "));
        assert!(is_image_metadata_text("https://example.com/photo.png"));
        assert!(is_image_metadata_text("file:///Users/a/shot.jpeg"));
        assert!(is_image_metadata_text("screenshot 2026.PNG"));
        assert!(!is_image_metadata_text("hello world"));
        assert!(!is_image_metadata_text("col1\tcol2"));
        assert!(!is_image_metadata_text("line1\nline2.png"));
    }

    #[test]
    fn reads_png_from_pasteboard_with_or_without_image_metadata_text() {
        let png_bytes: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D,
            0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let board = NSPasteboard::pasteboardWithUniqueName();
        // SAFETY: constant AppKit pasteboard type strings.
        let (plain_t, png_t) = unsafe { (NSPasteboardTypeString, NSPasteboardTypePNG) };
        let data = objc2_foundation::NSData::with_bytes(png_bytes);

        // 1. Pure PNG
        board.clearContents();
        board.setData_forType(Some(&data), png_t);
        assert_eq!(picture(&board).as_deref(), Some(png_bytes));

        // 2. PNG + empty string (some apps emit this)
        board.clearContents();
        board.setData_forType(Some(&data), png_t);
        board.setString_forType(&NSString::from_str(""), plain_t);
        assert_eq!(picture(&board).as_deref(), Some(png_bytes));

        // 3. PNG + image URL (Safari/Chrome "Copy Image")
        board.clearContents();
        board.setData_forType(Some(&data), png_t);
        board.setString_forType(&NSString::from_str("https://cdn.test/img.webp"), plain_t);
        assert_eq!(picture(&board).as_deref(), Some(png_bytes));

        // 4. PNG + real copied text (Word/Excel/Keynote) -> text wins
        board.clearContents();
        board.setData_forType(Some(&data), png_t);
        board.setString_forType(&NSString::from_str("Copied paragraph text"), plain_t);
        assert!(picture(&board).is_none());
        board.clearContents();
    }
}
