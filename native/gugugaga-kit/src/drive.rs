//! Uses the interface as a person would, for tests: real events, sent to a window nobody sees.

use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, Sel};
use objc2::{msg_send, sel, MainThreadMarker, Message};
use objc2_app_kit::{
    NSApplication, NSEvent, NSEventMask, NSEventModifierFlags, NSEventTrackingRunLoopMode,
    NSEventType, NSScreen, NSScrollView, NSView, NSWindow,
};
use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{CGEvent, CGEventField, CGScrollEventUnit};
use objc2_foundation::{
    NSDefaultRunLoopMode, NSIntersectionRect, NSNotFound, NSPoint, NSProcessInfo, NSRange,
    NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer,
};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use crate::platform::{Modifiers, View, Window};

/// Keys by name with what they type and their number on the keyboard.
const KEYS: [(&str, &str, u16); 15] = [
    ("enter", "\r", 36),
    ("escape", "\u{1b}", 53),
    ("tab", "\t", 48),
    ("space", " ", 49),
    ("backspace", "\u{7f}", 51),
    ("delete", "\u{f728}", 117),
    ("left", "\u{f702}", 123),
    ("right", "\u{f703}", 124),
    ("down", "\u{f701}", 125),
    ("up", "\u{f700}", 126),
    ("home", "\u{f729}", 115),
    ("end", "\u{f72b}", 119),
    ("pageup", "\u{f72c}", 116),
    ("pagedown", "\u{f72d}", 121),
    ("f12", "\u{f70f}", 111),
];

/// Where an event has the number of its window. The headers leave this one out.
const WINDOW: CGEventField = CGEventField(51);

/// A key with its modifiers, such as `cmd+shift+p`.
#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    pub text: String,
    pub code: u16,
    pub flags: Modifiers,
}

/// Real macOS hardware virtual key codes for ASCII letters and digits so synthetic `NSEvent`s
/// match AppKit's `NSMenu` shortcut matching identically to physical keyboard presses.
fn ascii_key_code(ch: char) -> u16 {
    match ch.to_ascii_lowercase() {
        'a' => 0,
        's' => 1,
        'd' => 2,
        'f' => 3,
        'h' => 4,
        'g' => 5,
        'z' => 6,
        'x' => 7,
        'c' => 8,
        'v' => 9,
        'b' => 11,
        'q' => 12,
        'w' => 13,
        'e' => 14,
        'r' => 15,
        'y' => 16,
        't' => 17,
        '1' => 18,
        '2' => 19,
        '3' => 20,
        '4' => 21,
        '6' => 22,
        '5' => 23,
        '=' | '+' => 24,
        '9' => 25,
        '7' => 26,
        '-' | '_' => 27,
        '8' => 28,
        '0' => 29,
        ']' | '}' => 30,
        'o' => 31,
        'u' => 32,
        '[' | '{' => 33,
        'i' => 34,
        'p' => 35,
        'l' => 37,
        'j' => 38,
        '\'' | '"' => 39,
        'k' => 40,
        ';' | ':' => 41,
        '\\' | '|' => 42,
        ',' | '<' => 43,
        '/' | '?' => 44,
        'n' => 45,
        'm' => 46,
        '.' | '>' => 47,
        '`' | '~' => 50,
        _ => 0,
    }
}

pub fn stroke(name: &str) -> Stroke {
    let mut flags = Modifiers::empty();
    let mut key = name;
    while let Some((modifier, rest)) = key.split_once('+').filter(|it| !it.1.is_empty()) {
        flags |= match modifier {
            "cmd" => Modifiers::COMMAND,
            "shift" => Modifiers::SHIFT,
            "alt" => Modifiers::OPTION,
            "ctrl" => Modifiers::CONTROL,
            _ => break,
        };
        key = rest;
    }
    let known = KEYS.iter().find(|it| it.0 == key);
    let shifted = flags.contains(Modifiers::SHIFT) && known.is_none();
    let mut chars = key.chars();
    let single_code = match (chars.next(), chars.next()) {
        (Some(ch), None) => ascii_key_code(ch),
        _ => 0,
    };
    Stroke {
        text: known.map_or_else(
            || {
                if shifted {
                    key.to_uppercase()
                } else {
                    key.to_owned()
                }
            },
            |it| it.1.to_owned(),
        ),
        code: known.map_or(single_code, |it| it.2),
        flags,
    }
}

fn mouse(
    window: &NSWindow,
    kind: NSEventType,
    at: NSPoint,
    count: isize,
    flags: NSEventModifierFlags,
) -> Option<Retained<NSEvent>> {
    NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind, at, flags, 0.0, window.windowNumber(), None, 0, count, 1.0,
    )
}

/// Clicks a view in the middle, or so far from its top left corner. False when something else is there
/// instead.
pub fn click(view: &View, place: Option<(f64, f64)>, count: isize) -> bool {
    click_with(view, place, count, Modifiers::empty())
}

/// The same while keys are held down.
pub fn click_with(view: &View, place: Option<(f64, f64)>, count: isize, flags: Modifiers) -> bool {
    let view = view.ns();
    let flags: NSEventModifierFlags = flags.into();
    let Some(window) = view.window() else {
        return false;
    };
    // A view that does not clip counts what lies around it as visible.
    let seen = NSIntersectionRect(view.visibleRect(), view.bounds());
    if seen.size.width < 1.0 || seen.size.height < 1.0 {
        return false;
    }
    let place = match place {
        Some((x, y)) if view.isFlipped() => NSPoint::new(x, y),
        Some((x, y)) => NSPoint::new(x, view.bounds().size.height - y),
        None => NSPoint::new(
            seen.origin.x + seen.size.width / 2.0,
            seen.origin.y + seen.size.height / 2.0,
        ),
    };
    let at = view.convertPoint_toView(place, None);
    let hit = window.contentView().and_then(|root| {
        // SAFETY: called on the main thread, as for every view.
        let above = unsafe { root.superview() };
        root.hitTest(above.map_or(at, |above| above.convertPoint_fromView(at, None)))
    });
    if !hit.is_some_and(|hit| hit.isDescendantOf(view) || view.isDescendantOf(&hit)) {
        return false;
    }
    let Some(main) = MainThreadMarker::new() else {
        return false;
    };
    let app = NSApplication::sharedApplication(main);
    let (Some(down), Some(up)) = (
        mouse(&window, NSEventType::LeftMouseDown, at, count, flags),
        mouse(&window, NSEventType::LeftMouseUp, at, count, flags),
    ) else {
        return false;
    };
    // The system's own controls wait for the release before they return from the press.
    app.postEvent_atStart(&up, true);
    // On something that is selected they first throw away what has come so far.
    let (own, again) = (app.clone(), up.clone());
    let let_go = block2::RcBlock::new(move |_: std::ptr::NonNull<NSTimer>| {
        own.postEvent_atStart(&again, true);
    });
    // SAFETY: the timer is gone before the block, which stays on this thread. The mode is a constant
    // string AppKit defines.
    let (timer, tracking) = unsafe {
        (
            NSTimer::timerWithTimeInterval_repeats_block(0.05, true, &let_go),
            NSEventTrackingRunLoopMode,
        )
    };
    // SAFETY: as above.
    unsafe { NSRunLoop::currentRunLoop().addTimer_forMode(&timer, tracking) };
    window.sendEvent(&down);
    timer.invalidate();
    // SAFETY: a constant string AppKit defines.
    let mode = unsafe { NSDefaultRunLoopMode };
    let next = || {
        app.nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::LeftMouseUp,
            None,
            mode,
            true,
        )
    };
    if next().is_some() {
        while next().is_some() {}
        window.sendEvent(&up);
    }
    true
}

/// How far it is from the middle of a view to a point of another one, given in shares of that.
pub fn distance(view: &View, other: &View, share: (f64, f64)) -> (f64, f64) {
    let (view, other) = (view.ns(), other.ns());
    let point = |view: &NSView, share: (f64, f64)| {
        let size = view.bounds().size;
        view.convertPoint_toView(
            NSPoint::new(size.width * share.0, size.height * share.1),
            None,
        )
    };
    let (from, to) = (point(view, (0.5, 0.5)), point(other, share));
    (to.x - from.x, from.y - to.y)
}

/// Presses in the middle of a view and moves `x` to the right and `y` further down, where it may
/// let go.
pub fn drag(view: &View, x: f64, y: f64, lets_go: bool) {
    let view = view.ns();
    let Some(window) = view.window() else { return };
    let size = view.bounds().size;
    let from = view.convertPoint_toView(NSPoint::new(size.width / 2.0, size.height / 2.0), None);
    let to = NSPoint::new(from.x + x, from.y - y);
    let half = NSPoint::new((from.x + to.x) / 2.0, (from.y + to.y) / 2.0);
    let steps = [
        (NSEventType::LeftMouseDown, from),
        (NSEventType::LeftMouseDragged, half),
        (NSEventType::LeftMouseDragged, to),
        (NSEventType::LeftMouseUp, to),
    ];
    let count = if lets_go { 4 } else { 3 };
    for (kind, at) in steps.into_iter().take(count) {
        if let Some(event) = mouse(&window, kind, at, 1, NSEventModifierFlags::empty()) {
            window.sendEvent(&event);
        }
    }
}

/// Scrolls what a view is or lies in, to the right and down when these are positive. False when that
/// does not scroll.
pub fn scroll(view: &View, (x, y): (f64, f64)) -> bool {
    let view = view.ns();
    let own = view.downcast_ref::<NSScrollView>().map(|it| it.retain());
    // That of an editor is within it.
    let within = || {
        let mut parts = view.subviews().into_iter();
        parts.find_map(|it| it.downcast::<NSScrollView>().ok())
    };
    let own = own.or_else(within).or_else(|| view.enclosingScrollView());
    let Some(scroll) = own else {
        return false;
    };
    let clip = scroll.contentView();
    let whole = scroll.documentView().map(|it| it.frame().size);
    let whole = whole.unwrap_or(clip.bounds().size);
    let (here, room) = (clip.bounds().origin, clip.bounds().size);
    let to = |at: f64, whole: f64, room: f64| at.clamp(0.0, (whole - room).max(0.0));
    let left = to(here.x + x, whole.width, room.width);
    let top = to(here.y + y, whole.height, room.height);
    clip.scrollToPoint(NSPoint::new(left, top));
    scroll.reflectScrolledClipView(&clip);
    true
}

/// Says where in its window an event is. Without that it counts as being in a corner.
fn put_in_window(event: &CGEvent, at: CGPoint) {
    // SAFETY: the name ends with a zero, and what is found is only used as what it is.
    let known = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"CGEventSetWindowLocation".as_ptr()) };
    if !known.is_null() {
        type Put = unsafe extern "C-unwind" fn(&CGEvent, CGPoint);
        // SAFETY: the system has it like this since windows have events, and tests notice when it changes.
        unsafe { std::mem::transmute::<*mut std::ffi::c_void, Put>(known)(event, at) };
    }
}

/// What somebody saw who moved two fingers over a trackpad, frame by frame: how far down it was, how far what
/// was in sight went up, and how many milliseconds had passed.
pub type Glimpse = (f64, f64, f64);

thread_local! {
    /// The gesture that goes on, or was the last.
    static GESTURE: RefCell<Option<Rc<Gesture>>> = const { RefCell::new(None) };
}

const SAMPLE_NS: u64 = 8_000_000;

struct Gesture {
    // Device sampling and main-thread delivery are separate clocks. NSTimer can
    // deliver two adjacent ticks only microseconds apart after a slow frame.
    next_sample: Cell<u64>,
    window: Retained<NSWindow>,
    scroll: Retained<NSScrollView>,
    /// Where the pointer is: on the screen as the system counts, and in the window.
    spots: (CGPoint, CGPoint),
    /// What the fingers still have to do.
    left: RefCell<VecDeque<((f64, f64), i64)>>,
    before: RefCell<Snapshot>,
    seen: RefCell<Vec<Glimpse>>,
    is_over: Cell<bool>,
}

type Snapshot = (std::time::Instant, Vec<(Retained<NSView>, f64)>);

impl Gesture {
    /// The parts that can be seen, and how far they are from the top.
    fn parts(&self) -> Vec<(Retained<NSView>, f64)> {
        let bounds = self.scroll.contentView().bounds();
        let (top, room) = (bounds.origin.y, bounds.size.height);
        let all = self.scroll.documentView().map(|it| it.subviews().to_vec());
        let all = all.into_iter().flatten();
        let all = all.map(|it| (it.frame().origin.y - top, it.frame().size.height, it));
        all.filter(|(y, high, _)| *y < room && y + high > 0.0)
            .map(|(y, _, it)| (it, y))
            .collect()
    }

    fn event(&self, (x, y): (f64, f64), fingers: i64) -> Option<Retained<NSEvent>> {
        let (x, y) = (-x.round() as i32, -y.round() as i32);
        let event = CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Pixel, 2, y, x, 0)?;
        CGEvent::set_location(Some(&event), self.spots.0);
        put_in_window(&event, self.spots.1);
        let timestamp = self.next_sample.get();
        self.next_sample.set(timestamp + SAMPLE_NS);
        CGEvent::set_timestamp(Some(&event), timestamp);
        let set = |field, value| CGEvent::set_integer_value_field(Some(&event), field, value);
        set(WINDOW, self.window.windowNumber() as i64);
        set(CGEventField::ScrollWheelEventIsContinuous, 1);
        set(CGEventField::ScrollWheelEventScrollPhase, fingers);
        NSEvent::eventWithCGEvent(&event)
    }

    /// Looks at what became of the last event, and sends the next one. False once nothing moves any more.
    fn go_on(&self) -> bool {
        let after = self.parts();
        let (since, before) = {
            let next = (std::time::Instant::now(), after.clone());
            self.before.replace(next)
        };
        let went = before.iter().find_map(|(it, y)| {
            let now = after.iter().find(|(own, _)| std::ptr::eq(&**own, &**it))?;
            Some(y - now.1)
        });
        let top = self.scroll.contentView().bounds().origin.y;
        let took = since.elapsed().as_secs_f64() * 1000.0;
        // Without any part that stayed in sight nobody can tell how far it went.
        let mut seen = self.seen.borrow_mut();
        seen.push((top, went.unwrap_or(f64::NAN), took));
        let next = self.left.borrow_mut().pop_front();
        if let Some(event) = next.and_then(|(by, fingers)| self.event(by, fingers)) {
            drop(seen);
            self.window.sendEvent(&event);
            return true;
        }
        let rests = seen.iter().rev().take(12).all(|it| it.1.abs() < 0.1);
        !rests && seen.len() < 1500
    }
}

/// Moves two fingers over a trackpad, with the pointer in the middle of a view or so far from its top left
/// corner: one event for each distance, to the right and down when these are positive. Then they are lifted,
/// and it rolls on by itself. False when the view is out of sight or does not scroll.
pub fn swipe(view: &View, place: Option<(f64, f64)>, moves: &[(f64, f64)]) -> bool {
    let view = view.ns();
    let (Some(main), Some(window)) = (MainThreadMarker::new(), view.window()) else {
        return false;
    };
    let own = view.downcast_ref::<NSScrollView>().map(|it| it.retain());
    let screen = NSScreen::screens(main).firstObject();
    let (Some(scroll), Some(screen)) = (own.or_else(|| view.enclosingScrollView()), screen) else {
        return false;
    };
    let seen = NSIntersectionRect(view.visibleRect(), view.bounds());
    let (x, y) = place.unwrap_or((seen.size.width / 2.0, seen.size.height / 2.0));
    let place = NSPoint::new(seen.origin.x + x, seen.origin.y + y);
    let at = view.convertPoint_toView(place, None);
    // The system counts from the top of the first screen, whichever one the window is on.
    let on_screen = window.convertPointToScreen(at);
    let on_screen = CGPoint::new(on_screen.x, screen.frame().size.height - on_screen.y);
    let in_window = CGPoint::new(at.x, window.frame().size.height - at.y);
    // These numbers are the system's as well.
    let (begins, goes_on, ends) = (1, 2, 4);
    let phase = |at| if at == 0 { begins } else { goes_on };
    let steps = moves.iter().enumerate().map(|(at, by)| (*by, phase(at)));
    let steps = steps.chain([((0.0, 0.0), ends)]).collect();
    let gesture = Rc::new(Gesture {
        next_sample: Cell::new((NSProcessInfo::processInfo().systemUptime() * 1e9) as u64),
        window,
        scroll,
        spots: (on_screen, in_window),
        left: RefCell::new(steps),
        before: RefCell::new((std::time::Instant::now(), Vec::new())),
        seen: RefCell::default(),
        is_over: Cell::new(false),
    });
    GESTURE.set(Some(Rc::clone(&gesture)));
    // The app goes on with its other work in between, as it does when a person does this.
    let tick = block2::RcBlock::new(move |timer: std::ptr::NonNull<NSTimer>| {
        if !gesture.go_on() {
            gesture.is_over.set(true);
            // SAFETY: the system hands over the timer that has fired.
            unsafe { timer.as_ref() }.invalidate();
        }
    });
    // SAFETY: the block only runs on this thread, which is where the timer is. The mode is a constant string.
    unsafe {
        let timer =
            NSTimer::timerWithTimeInterval_repeats_block(SAMPLE_NS as f64 / 1e9, true, &tick);
        NSRunLoop::currentRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
    }
    true
}

/// What was seen of the last [`swipe`], once everything stands still again.
pub fn swiped() -> Option<Vec<Glimpse>> {
    GESTURE.with_borrow(|it| {
        let done = it.as_ref().filter(|it| it.is_over.get())?;
        Some(done.seen.borrow().clone())
    })
}

/// What the system makes of keys in a text, whatever input method is on.
fn command(stroke: &Stroke) -> Option<Sel> {
    let shift = stroke.flags.shift();
    Some(match stroke.code {
        36 if stroke.flags.option() => {
            sel!(insertNewlineIgnoringFieldEditor:)
        }
        36 if shift => sel!(insertLineBreak:),
        36 => sel!(insertNewline:),
        53 => sel!(cancelOperation:),
        48 if shift => sel!(insertBacktab:),
        48 => sel!(insertTab:),
        51 => sel!(deleteBackward:),
        117 => sel!(deleteForward:),
        123 => sel!(moveLeft:),
        124 => sel!(moveRight:),
        125 => sel!(moveDown:),
        126 => sel!(moveUp:),
        115 => sel!(moveToBeginningOfLine:),
        119 => sel!(moveToEndOfLine:),
        _ => return None,
    })
}

/// Presses a key in a window, wherever the keyboard is there. Text goes in as an input method would
/// hand it over, because the user's own may be one that puts letters together.
pub fn press(window: &Window, stroke: &Stroke) {
    let window = window.ns();
    let mut ns_flags: NSEventModifierFlags = stroke.flags.into();
    let held = NSEventModifierFlags::Command | NSEventModifierFlags::Control;
    // With Option the arrows do something else, which is up to the view.
    let is_arrow = (123..=126).contains(&stroke.code);
    // Real macOS hardware arrow/function keys carry these flags; AppKit's NSMenu shortcut matching
    // relies on them so `Cmd+Down` does not spuriously match `Shift+Cmd+Down`.
    if is_arrow {
        ns_flags |= NSEventModifierFlags::NumericPad | NSEventModifierFlags::Function;
    } else if matches!(stroke.code, 111 | 115 | 116 | 117 | 119 | 121) {
        ns_flags |= NSEventModifierFlags::Function;
    }
    let is_special =
        ns_flags.intersects(held) || is_arrow && ns_flags.contains(NSEventModifierFlags::Option);
    let client = window
        .firstResponder()
        .filter(|it| it.respondsToSelector(sel!(insertText:replacementRange:)) && !is_special);
    let Some(client) = client else {
        let text = NSString::from_str(&stroke.text);
        for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
            let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                kind, NSPoint::new(0.0, 0.0), ns_flags, 0.0, window.windowNumber(), None, &text, &text, false, stroke.code,
            );
            let Some(event) = event else { continue };
            // A program asks its views about these before anything else, then the main menu bar.
            let is_command = ns_flags.contains(NSEventModifierFlags::Command);
            if is_command && kind == NSEventType::KeyDown && window.performKeyEquivalent(&event) {
                return;
            }
            if is_command
                && kind == NSEventType::KeyDown
                && MainThreadMarker::new()
                    .and_then(|main| NSApplication::sharedApplication(main).mainMenu())
                    .is_some_and(|menu| menu.performKeyEquivalent(&event))
            {
                return;
            }
            // Fallback for selectAll when no main menu was installed yet.
            if is_command && stroke.text == "a" && select_all(window) {
                return;
            }
            window.sendEvent(&event);
        }
        return;
    };
    match command(stroke) {
        // SAFETY: every text input client has this method, which takes a selector.
        Some(command) => unsafe { msg_send![&client, doCommandBySelector: command] },
        None => {
            let text = NSString::from_str(&stroke.text);
            let anywhere = NSRange::new(NSNotFound as usize, 0);
            // SAFETY: the client was asked whether it has this method, which takes a string.
            unsafe { msg_send![&client, insertText: &*text, replacementRange: anywhere] }
        }
    }
}

fn select_all(window: &NSWindow) -> bool {
    let first = window.firstResponder();
    // SAFETY: selectAll: takes the sender, which may be missing.
    first.is_some_and(|it| unsafe { it.tryToPerform_with(sel!(selectAll:), None) })
}

/// Types text letter by letter.
pub fn enter(window: &Window, text: &str) {
    for letter in text.chars() {
        press(
            window,
            &if letter == '\n' {
                stroke("enter")
            } else {
                plain(letter)
            },
        );
    }
}

fn plain(letter: char) -> Stroke {
    Stroke {
        text: letter.into(),
        code: 0,
        flags: Modifiers::empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_strokes() {
        let both = Modifiers::COMMAND | Modifiers::SHIFT;
        assert_eq!(
            stroke("cmd+shift+p"),
            Stroke {
                text: "P".into(),
                code: 35,
                flags: both
            }
        );
        assert_eq!(stroke("enter").code, 36);
        assert_eq!(stroke("cmd++").text, "+");
        assert_eq!(stroke("shift+tab").text, "\t");
    }
}
