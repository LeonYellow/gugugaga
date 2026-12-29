//! A scroll view that takes what it can use, and leaves everything else to what it lies in.

use objc2::rc::Retained;
use objc2::runtime::NSObjectProtocol;
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSEvent, NSEventPhase, NSResponder, NSScrollView, NSView};
use std::cell::Cell;

#[derive(Default)]
pub struct Heard {
    /// Whether what the fingers do now is for it, once that can be told.
    own: Cell<Option<bool>>,
    /// The last event, by where it is and when it was. What it lies in may hand that back to it.
    last: Cell<(usize, f64)>,
}

define_class!(
    // SAFETY: NSScrollView may be subclassed, and this adds no Drop.
    #[unsafe(super(NSScrollView, NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Heard]
    pub struct Scroller;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for Scroller {}

    impl Scroller {
        #[unsafe(method(scrollWheel:))]
        fn scroll(&self, event: &NSEvent) {
            let heard = self.ivars();
            let this = (std::ptr::from_ref(event) as usize, event.timestamp());
            if heard.last.replace(this) == this {
                return self.hand_on(event);
            }
            let (x, y) = (event.scrollingDeltaX().abs(), event.scrollingDeltaY().abs());
            let (wide, high) = self.goes();
            let phase = event.phase();
            let is_wheel = phase.is_empty() && event.momentumPhase().is_empty();
            if is_wheel || phase.intersects(NSEventPhase::Began | NSEventPhase::MayBegin) {
                heard.own.set(None);
            }
            // Nobody moves their fingers quite straight, so all of a gesture goes where it began.
            let told = (x + y > 0.0).then_some(if x > y { wide } else { high });
            let own = heard.own.get().or(told);
            heard.own.set(own);
            // That fingers are there or gone is for everybody, since it stops what rolls.
            let for_all = own.is_none() || phase.intersects(NSEventPhase::Ended | NSEventPhase::Cancelled);
            if own == Some(true) || for_all && (wide || high) {
                // SAFETY: the superclass takes the same event.
                let _: () = unsafe { msg_send![super(self), scrollWheel: event] };
            }
            if own != Some(true) || for_all {
                self.hand_on(event);
            }
        }
    }
);

impl Scroller {
    pub fn new(main: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(main).set_ivars(Heard::default());
        // SAFETY: NSView's plain initializer.
        unsafe { msg_send![super(this), init] }
    }

    fn hand_on(&self, event: &NSEvent) {
        // SAFETY: called on the main thread.
        if let Some(next) = unsafe { self.nextResponder() } {
            next.scrollWheel(event);
        }
    }

    /// Whether there is more of it than can be seen, to the side and further down.
    fn goes(&self) -> (bool, bool) {
        let room = self.contentView().bounds().size;
        let whole = self.documentView().map_or(room, |it| it.frame().size);
        (
            self.hasHorizontalScroller() && whole.width > room.width + 0.5,
            self.hasVerticalScroller() && whole.height > room.height + 0.5,
        )
    }
}
