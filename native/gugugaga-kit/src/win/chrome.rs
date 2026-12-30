//! Window-level keyboard hooks, modifier tracking, IME/selection queries, and emoji picker on Windows.

use std::cell::RefCell;
use std::rc::Rc;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VK_LWIN, VK_OEM_PERIOD,
};

use crate::platform::{Modifiers, Window};

type KeyWatcher = Rc<dyn Fn(u16, &str, Modifiers) -> bool>;
type HeldWatcher = Rc<dyn Fn(Modifiers)>;

thread_local! {
    static KEY_WATCHERS: RefCell<Vec<KeyWatcher>> = const { RefCell::new(Vec::new()) };
    static HELD_WATCHERS: RefCell<Vec<HeldWatcher>> = const { RefCell::new(Vec::new()) };
}

/// No-op on Windows (macOS traffic-light button placement).
pub fn place_buttons(_window: &Window, _x: f64, _y: f64) {}

/// Installs a window-wide keydown watcher invoked before focused views handle shortcuts.
pub fn watch_keys(_window: &Window, hear: impl Fn(u16, &str, Modifiers) -> bool + 'static) {
    KEY_WATCHERS.with_borrow_mut(|all| all.push(Rc::new(hear)));
}

/// Installs a modifier-key state watcher.
pub fn watch_held(hear: impl Fn(Modifiers) + 'static) {
    HELD_WATCHERS.with_borrow_mut(|all| all.push(Rc::new(hear)));
}

pub(crate) fn dispatch_key(code: u16, typed: &str, flags: Modifiers) -> bool {
    let watchers: Vec<KeyWatcher> = KEY_WATCHERS.with_borrow(|all| all.clone());
    for watcher in watchers {
        if watcher(code, typed, flags) {
            return true;
        }
    }
    false
}

pub(crate) fn dispatch_held(flags: Modifiers) {
    let watchers: Vec<HeldWatcher> = HELD_WATCHERS.with_borrow(|all| all.clone());
    for watcher in watchers {
        watcher(flags);
    }
}

/// Opens the built-in Windows emoji panel by synthesizing `Win+.`.
pub fn show_emoji() {
    let make = |vk: u16, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY(vk),
                wScan: 0,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    Default::default()
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [
        make(VK_LWIN.0, false),
        make(VK_OEM_PERIOD.0, false),
        make(VK_OEM_PERIOD.0, true),
        make(VK_LWIN.0, true),
    ];
    // SAFETY: `inputs` is a valid stack array of 4 `INPUT` structs.
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

/// Whether keyboard focus is currently inside a read-only `Rich` text view.
pub fn is_reading(window: &Window) -> bool {
    window.win().is_reading()
}

/// Triggers the selection-offer action (e.g. "Quote to chat") on the active `Rich` text view.
pub fn offer_selected(window: &Window) -> bool {
    if !window.win().is_reading() {
        return false;
    }
    if let Some(id) = window.win().focused_node() {
        return crate::tree::trigger_rich_offer(id);
    }
    false
}

/// Whether a Windows IME composition session is active.
pub fn is_composing(window: &Window) -> bool {
    window.win().is_composing()
}
