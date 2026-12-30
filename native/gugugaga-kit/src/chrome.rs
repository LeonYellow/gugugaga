//! What belongs to the window itself: its own buttons, and keys before anything else gets them.

use block2::RcBlock;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSEvent, NSEventMask, NSTextInputClient, NSTextView, NSWindowButton, NSWindowStyleMask,
};
use objc2_foundation::NSPoint;
use std::ptr::{null_mut, NonNull};

use crate::platform::{Modifiers, Window};

/// Puts close, minimize and zoom `x` from the left and `y` from the top. AppKit moves them back when
/// the window changes its size, so this has to be done again then.
pub fn place_buttons(window: &Window, x: f64, y: f64) {
    let window = window.ns();
    if window.styleMask().contains(NSWindowStyleMask::FullScreen) {
        return;
    }
    let kinds = [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ];
    let buttons: Vec<_> = kinds
        .iter()
        .filter_map(|it| window.standardWindowButton(*it))
        .collect();
    let [close, minimize, ..] = buttons.as_slice() else {
        return;
    };
    let gap = minimize.frame().origin.x - close.frame().origin.x;
    // SAFETY: called on the main thread, as for every view.
    let bar = unsafe { close.superview().and_then(|it| it.superview()) };
    let Some(bar) = bar else { return };
    let height = close.frame().size.height + 2.0 * y;
    let mut frame = bar.frame();
    frame.size.height = height;
    frame.origin.y = window.frame().size.height - height;
    bar.setFrame(frame);
    for (at, button) in buttons.iter().enumerate() {
        let own = button.frame().origin;
        button.setFrameOrigin(NSPoint::new(x + at as f64 * gap, own.y));
    }
}

/// Offers every key pressed in a window to `hear` first: its number on the keyboard, what it types
/// without Command and Option, and what is held. True keeps it from going on to the view that has
/// the keyboard.
pub fn watch_keys(window: &Window, hear: impl Fn(u16, &str, Modifiers) -> bool + 'static) {
    let number = window.ns().windowNumber();
    let watch = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit passes an event that lives for the length of this call.
        let event = unsafe { event.as_ref() };
        let typed = event.charactersIgnoringModifiers().map(|it| it.to_string());
        let taken = event.windowNumber() == number
            && typed.is_some_and(|it| {
                hear(event.keyCode(), &it, Modifiers::from(event.modifierFlags()))
            });
        if taken {
            null_mut()
        } else {
            std::ptr::from_ref(event).cast_mut()
        }
    });
    // SAFETY: the block returns the event it was given or null, as AppKit expects.
    let monitor: Option<Retained<_>> = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &watch)
    };
    // It stays for as long as the app runs.
    std::mem::drop(monitor);
}

/// Tells which of ⌘, ⌃, ⌥ and ⇧ are still down whenever one of them was pressed or let go.
pub fn watch_held(hear: impl Fn(Modifiers) + 'static) {
    let watch = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit passes an event that lives for the length of this call.
        hear(Modifiers::from(unsafe { event.as_ref() }.modifierFlags()));
        event.as_ptr()
    });
    // SAFETY: the block returns the event it was given, as AppKit expects.
    let monitor: Option<Retained<_>> = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::FlagsChanged, &watch)
    };
    // It stays for as long as the app runs.
    std::mem::drop(monitor);
}

/// Opens the system's panel of emoji. What is chosen there goes where the keyboard is.
pub fn show_emoji() {
    if let Some(main) = objc2::MainThreadMarker::new() {
        objc2_app_kit::NSApplication::sharedApplication(main).orderFrontCharacterPalette(None);
    }
}

/// Whether the keyboard is in text that is only read, where typing leads nowhere.
pub fn is_reading(window: &Window) -> bool {
    let holder = window.ns().firstResponder();
    holder.is_some_and(|it| it.downcast_ref::<crate::rich::RichView>().is_some())
}

/// Does what is offered with the text that is selected where the keyboard is. False when nothing is.
pub fn offer_selected(window: &Window) -> bool {
    let holder = window.ns().firstResponder();
    let text = holder.and_then(|it| it.downcast::<crate::rich::RichView>().ok());
    text.is_some_and(|it| it.do_offered())
}

/// Whether an input method has letters under way, so that keys are meant for it.
pub fn is_composing(window: &Window) -> bool {
    let holder = window.ns().firstResponder();
    let text = holder.and_then(|it| it.downcast::<NSTextView>().ok());
    text.is_some_and(|it| it.hasMarkedText())
}
