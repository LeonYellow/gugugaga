//! The native views of a page: the web view, and a holder that leaves room for the interface.

use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{NSApplication, NSColor, NSEvent, NSMenu, NSView};
use objc2_core_graphics::{CGColor, CGPath};
use objc2_foundation::{NSObjectProtocol, NSPoint, NSRect, NSSize};
use objc2_quartz_core::{CALayer, CAShapeLayer};
use objc2_web_kit::{WKWebView, WKWebViewConfiguration};
use serde_json::json;
use std::cell::{Cell, RefCell};

use super::keys;
use super::reporter::Reporter;

/// A part of the page the interface covers, and how round its corners are.
#[derive(Clone, Copy)]
pub struct Hole {
    pub rect: NSRect,
    pub radius: f64,
}

#[derive(Default)]
pub struct HolderIvars {
    holes: RefCell<Vec<Hole>>,
    /// Dims the page while a dialog dims the interface.
    shade: RefCell<Option<Retained<CALayer>>>,
}

define_class!(
    /// Holds a page above the interface. The interface shows, and takes clicks, through `holes`.
    // SAFETY: NSView has no subclassing requirements, and this adds no Drop.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HolderIvars]
    pub struct Holder;

    impl Holder {
        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> Option<Retained<NSView>> {
            // SAFETY: called on the main thread by AppKit, as for every view.
            let own = self.convertPoint_fromView(point, unsafe { self.superview() }.as_deref());
            let covered = self.ivars().shade.borrow().is_some()
                || self.ivars().holes.borrow().iter().any(|hole| contains(&hole.rect, own));
            if covered {
                None
            } else {
                // SAFETY: the superclass takes the same point and returns the same type.
                unsafe { msg_send![super(self), hitTest: point] }
            }
        }
    }
);

fn contains(rect: &NSRect, point: NSPoint) -> bool {
    point.x >= rect.origin.x
        && point.x < rect.origin.x + rect.size.width
        && point.y >= rect.origin.y
        && point.y < rect.origin.y + rect.size.height
}

impl Holder {
    pub fn new(main: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(main).set_ivars(HolderIvars::default());
        // SAFETY: NSView's plain initializer.
        let holder: Retained<Self> = unsafe { msg_send![super(this), init] };
        holder.setWantsLayer(true);
        holder
    }

    /// Lays `color` over the page, which then takes no clicks.
    pub fn shade(&self, color: Option<&NSColor>) {
        let mut shade = self.ivars().shade.borrow_mut();
        let Some(color) = color else {
            if let Some(shade) = shade.take() {
                shade.removeFromSuperlayer();
            }
            return;
        };
        let Some(own) = self.layer() else {
            return;
        };
        let layer = shade.get_or_insert_with(|| {
            let layer = CALayer::new();
            // Above the page's own layer.
            layer.setZPosition(1.0);
            own.addSublayer(&layer);
            layer
        });
        layer.setFrame(self.bounds());
        layer.setBackgroundColor(Some(&color.CGColor()));
    }

    /// How much of the page the shade takes away, from 0 to 1.
    pub fn darkness(&self) -> f64 {
        let shade = self.ivars().shade.borrow();
        let color = shade.as_ref().and_then(|it| it.backgroundColor());
        color.map_or(0.0, |it| CGColor::alpha(Some(&it)))
    }

    pub fn holes(&self) -> Vec<Hole> {
        self.ivars().holes.borrow().clone()
    }

    /// `holes` are measured down from the top left corner, as on a page.
    pub fn leave_open(&self, holes: &[Hole]) {
        let bounds = self.bounds();
        let holes: Vec<Hole> = holes
            .iter()
            .map(|Hole { rect, radius }| {
                let y = bounds.size.height - rect.origin.y - rect.size.height;
                let most = rect.size.width.min(rect.size.height) / 2.0;
                Hole {
                    rect: NSRect::new(NSPoint::new(rect.origin.x, y), rect.size),
                    radius: radius.clamp(0.0, most.max(0.0)),
                }
            })
            .collect();
        let Some(layer) = self.layer() else {
            return;
        };
        if holes.is_empty() {
            // SAFETY: removing a mask is always allowed.
            unsafe { layer.setMask(None) };
        } else {
            // SAFETY: a null transform means none, and the radius fits its rectangle.
            let mut path = unsafe { CGPath::with_rect(bounds, std::ptr::null()) };
            for Hole { rect, radius } in &holes {
                // SAFETY: as above.
                let hole =
                    unsafe { CGPath::with_rounded_rect(*rect, *radius, *radius, std::ptr::null()) };
                // One by one, because they may lie over each other.
                let rest = CGPath::new_copy_by_subtracting_path(Some(&path), Some(&hole), false);
                path = rest.unwrap_or(path);
            }
            let mask = CAShapeLayer::new();
            mask.setFrame(bounds);
            mask.setPath(Some(&path));
            // SAFETY: the mask is new, so it has no superlayer.
            unsafe { layer.setMask(Some(&mask)) };
        }
        *self.ivars().holes.borrow_mut() = holes;
    }
}

pub struct PageIvars {
    reporter: Reporter,
    /// Set while an event the backend declined goes on its normal way.
    passing: Cell<bool>,
}

define_class!(
    /// The web view itself. Shortcuts are offered to the app first, and menus are the interface's.
    // SAFETY: WKWebView allows subclassing, and this adds no Drop.
    #[unsafe(super(WKWebView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PageIvars]
    pub struct PageView;

    unsafe impl NSObjectProtocol for PageView {}

    impl PageView {
        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> Bool {
            // AppKit asks every view in the window, focused or not.
            if !self.has_focus() {
                return Bool::NO;
            }
            if self.offer(event) {
                return Bool::YES;
            }
            // SAFETY: the superclass takes the same event.
            unsafe { msg_send![super(self), performKeyEquivalent: event] }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            if !self.offer(event) {
                // SAFETY: the superclass takes the same event.
                unsafe { msg_send![super(self), keyDown: event] }
            }
        }

        #[unsafe(method(becomeFirstResponder))]
        fn become_first_responder(&self) -> Bool {
            // SAFETY: the superclass has the same method.
            let accepted: Bool = unsafe { msg_send![super(self), becomeFirstResponder] };
            if accepted.as_bool() {
                self.ivars().reporter.tell("focus", json!(true));
            }
            accepted
        }

        #[unsafe(method(resignFirstResponder))]
        fn resign_first_responder(&self) -> Bool {
            // SAFETY: the superclass has the same method.
            let accepted: Bool = unsafe { msg_send![super(self), resignFirstResponder] };
            if accepted.as_bool() {
                self.ivars().reporter.tell("focus", json!(false));
            }
            accepted
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> Bool {
            Bool::YES
        }

        /// The interface draws the menu; an empty one does not open.
        #[unsafe(method(willOpenMenu:withEvent:))]
        fn will_open_menu(&self, menu: &NSMenu, _event: &NSEvent) {
            menu.removeAllItems();
        }
    }
);

impl PageView {
    pub fn new(
        main: MainThreadMarker,
        configuration: &WKWebViewConfiguration,
        reporter: Reporter,
    ) -> Retained<Self> {
        let this = Self::alloc(main).set_ivars(PageIvars {
            reporter,
            passing: Cell::new(false),
        });
        let frame = NSRect::new(NSPoint::ZERO, NSSize::new(800.0, 600.0));
        // SAFETY: WKWebView's designated initializer.
        unsafe { msg_send![super(this), initWithFrame: frame, configuration: configuration] }
    }

    fn has_focus(&self) -> bool {
        let responder = self.window().and_then(|window| window.firstResponder());
        responder.is_some_and(|responder| {
            responder
                .downcast_ref::<NSView>()
                .is_some_and(|view| view.isDescendantOf(self))
        })
    }

    /// Asks the backend whether a shortcut is the app's. True means the answer decides what happens.
    fn offer(&self, event: &NSEvent) -> bool {
        if self.ivars().passing.get() {
            return false;
        }
        let Some(key) = keys::shortcut(event) else {
            return false;
        };
        let (view, held) = (self.retain(), event.retain());
        self.ivars()
            .reporter
            .ask("key", key, json!(true), move |taken| {
                if taken != &json!(true) {
                    view.pass_on(&held);
                }
            });
        true
    }

    /// Sends an event the app did not want where it would have gone.
    fn pass_on(&self, event: &NSEvent) {
        self.ivars().passing.set(true);
        // SAFETY: both methods take an event, and the menu is asked last as AppKit does.
        unsafe {
            let handled: Bool = msg_send![super(self), performKeyEquivalent: event];
            let menu = NSApplication::sharedApplication(self.mtm()).mainMenu();
            if !handled.as_bool() && !menu.is_some_and(|menu| menu.performKeyEquivalent(event)) {
                let _: () = msg_send![super(self), keyDown: event];
            }
        }
        self.ivars().passing.set(false);
    }
}
