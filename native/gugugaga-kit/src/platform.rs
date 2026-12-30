//! Platform-neutral handles and geometry shared between `gugugaga-kit` and `gugugaga-app`.
//!
//! On macOS these are zero-cost wrappers over AppKit / Foundation types.
//! On Windows they wrap the WebView2-hosted surface and Win32 window state.

use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign};

use crate::menu;
use crate::theme::Rgba;

#[cfg(target_os = "macos")]
use objc2::rc::{autoreleasepool, Retained};
#[cfg(target_os = "macos")]
use objc2::MainThreadMarker;
#[cfg(target_os = "macos")]
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSView, NSWindow};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSPoint, NSSize};

/// Width and height in logical UI points.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

impl Size {
    pub const fn new(width: f64, height: f64) -> Self {
        Self { width, height }
    }
}

#[cfg(target_os = "macos")]
impl From<NSSize> for Size {
    fn from(value: NSSize) -> Self {
        Self {
            width: value.width,
            height: value.height,
        }
    }
}

#[cfg(target_os = "macos")]
impl From<Size> for NSSize {
    fn from(value: Size) -> Self {
        NSSize::new(value.width, value.height)
    }
}

/// Keyboard modifier flags shared across platforms.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Modifiers(u8);

impl Modifiers {
    pub const EMPTY: Self = Self(0);
    pub const COMMAND: Self = Self(1 << 0);
    pub const CONTROL: Self = Self(1 << 1);
    pub const OPTION: Self = Self(1 << 2);
    pub const SHIFT: Self = Self(1 << 3);

    pub const fn empty() -> Self {
        Self::EMPTY
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn command(self) -> bool {
        self.contains(Self::COMMAND)
    }

    pub const fn control(self) -> bool {
        self.contains(Self::CONTROL)
    }

    pub const fn option(self) -> bool {
        self.contains(Self::OPTION)
    }

    pub const fn shift(self) -> bool {
        self.contains(Self::SHIFT)
    }
}

impl BitOr for Modifiers {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for Modifiers {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for Modifiers {
    type Output = Self;
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

impl BitAndAssign for Modifiers {
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

#[cfg(target_os = "macos")]
impl From<NSEventModifierFlags> for Modifiers {
    fn from(flags: NSEventModifierFlags) -> Self {
        let mut out = Self::EMPTY;
        if flags.contains(NSEventModifierFlags::Command) {
            out |= Self::COMMAND;
        }
        if flags.contains(NSEventModifierFlags::Control) {
            out |= Self::CONTROL;
        }
        if flags.contains(NSEventModifierFlags::Option) {
            out |= Self::OPTION;
        }
        if flags.contains(NSEventModifierFlags::Shift) {
            out |= Self::SHIFT;
        }
        out
    }
}

#[cfg(target_os = "macos")]
impl From<Modifiers> for NSEventModifierFlags {
    fn from(flags: Modifiers) -> Self {
        let mut out = NSEventModifierFlags::empty();
        if flags.command() {
            out |= NSEventModifierFlags::Command;
        }
        if flags.control() {
            out |= NSEventModifierFlags::Control;
        }
        if flags.option() {
            out |= NSEventModifierFlags::Option;
        }
        if flags.shift() {
            out |= NSEventModifierFlags::Shift;
        }
        out
    }
}

/// Proof that code is running on the UI main thread.
#[derive(Clone, Copy, Debug)]
pub struct MainThread {
    #[cfg(target_os = "macos")]
    marker: MainThreadMarker,
}

impl MainThread {
    #[cfg(target_os = "macos")]
    pub fn from_marker(marker: MainThreadMarker) -> Self {
        Self { marker }
    }

    #[cfg(target_os = "macos")]
    pub fn marker(self) -> MainThreadMarker {
        self.marker
    }

    #[cfg(not(target_os = "macos"))]
    pub fn current() -> Self {
        Self {}
    }
}

/// Runs `work` inside an Objective-C autorelease pool on macOS, or directly on other platforms.
pub fn autorelease<T>(work: impl FnOnce() -> T) -> T {
    #[cfg(target_os = "macos")]
    {
        autoreleasepool(|_| work())
    }
    #[cfg(not(target_os = "macos"))]
    {
        work()
    }
}

/// Opaque handle to the main native window.
#[derive(Clone)]
pub struct Window {
    #[cfg(target_os = "macos")]
    inner: Retained<NSWindow>,
    #[cfg(target_os = "windows")]
    inner: std::rc::Rc<crate::win::WinWindow>,
}

/// Opaque handle to a mounted native or tree view.
#[derive(Clone)]
pub struct View {
    #[cfg(target_os = "macos")]
    inner: Retained<NSView>,
    #[cfg(target_os = "windows")]
    inner: crate::win::WinView,
}

#[cfg(target_os = "macos")]
impl Window {
    pub fn from_ns(window: Retained<NSWindow>) -> Self {
        Self { inner: window }
    }

    pub fn ns(&self) -> &NSWindow {
        &self.inner
    }

    pub fn clear_focus(&self) {
        self.inner.makeFirstResponder(None);
    }

    pub fn is_key(&self) -> bool {
        self.inner.isKeyWindow()
    }

    pub fn keyboard_is_free(&self) -> bool {
        let window: *const NSWindow = &*self.inner;
        let holder = self.inner.firstResponder();
        holder.is_none_or(|it| Retained::as_ptr(&it).cast() == window)
    }

    pub fn terminal_has_keyboard(&self) -> bool {
        self.inner
            .firstResponder()
            .is_some_and(|it| it.downcast_ref::<crate::terminal::TerminalView>().is_some())
    }

    pub fn focused_class(&self) -> Option<String> {
        self.inner
            .firstResponder()
            .map(|first| first.class().name().to_string_lossy().into_owned())
    }

    pub fn content_view(&self) -> Option<View> {
        self.inner.contentView().map(View::from_ns)
    }

    pub fn pointer_in_content(&self) -> Option<(View, f64, f64)> {
        let content = self.inner.contentView()?;
        let mouse = NSEvent::mouseLocation();
        let in_win = self.inner.convertPointFromScreen(mouse);
        let at = content.convertPoint_fromView(in_win, None);
        Some((View::from_ns(content), at.x, at.y))
    }

    pub fn open_menu_at_window(&self, items: &[menu::Item], x: f64, y: f64) {
        let Some(content) = self.inner.contentView() else {
            return;
        };
        let y = if content.isFlipped() {
            y
        } else {
            content.bounds().size.height - y
        };
        menu::open(items, &View::from_ns(content), x, y);
    }

    pub fn snapshot_png(&self, background: Rgba) -> Option<Vec<u8>> {
        let content = self.inner.contentView()?;
        let bitmap = crate::picture::of(&content, &background.color())?;
        crate::picture::png(&bitmap)
    }
}

#[cfg(target_os = "macos")]
impl View {
    pub fn from_ns(view: Retained<NSView>) -> Self {
        Self { inner: view }
    }

    pub fn ns(&self) -> &NSView {
        &self.inner
    }

    pub fn into_ns(self) -> Retained<NSView> {
        self.inner
    }

    pub fn is_mounted(&self) -> bool {
        self.inner.window().is_some()
    }

    pub fn focus(&self) {
        if let Some(window) = self.inner.window() {
            window.makeFirstResponder(Some(&self.inner));
        }
    }

    pub fn convert_to_window(&self, x: f64, y: f64, window: &Window) -> (f64, f64) {
        let pt = self
            .inner
            .convertPoint_toView(NSPoint::new(x, y), window.ns().contentView().as_deref());
        (pt.x, pt.y)
    }

    pub fn has_keyboard(&self, window: &Window) -> bool {
        let target: *const NSView = &*self.inner;
        window
            .ns()
            .firstResponder()
            .is_some_and(|it| Retained::as_ptr(&it).cast() == target)
    }
}

#[cfg(target_os = "windows")]
impl Window {
    pub fn from_win(window: std::rc::Rc<crate::win::WinWindow>) -> Self {
        Self { inner: window }
    }

    pub fn win(&self) -> &std::rc::Rc<crate::win::WinWindow> {
        &self.inner
    }

    pub fn clear_focus(&self) {
        self.inner.clear_focus();
    }

    pub fn is_key(&self) -> bool {
        self.inner.is_key()
    }

    pub fn keyboard_is_free(&self) -> bool {
        self.inner.keyboard_is_free()
    }

    pub fn terminal_has_keyboard(&self) -> bool {
        self.inner.terminal_has_keyboard()
    }

    pub fn focused_class(&self) -> Option<String> {
        self.inner.focused_class()
    }

    pub fn content_view(&self) -> Option<View> {
        Some(View::from_win(self.inner.root_view()))
    }

    pub fn pointer_in_content(&self) -> Option<(View, f64, f64)> {
        let (x, y) = self.inner.pointer_in_content();
        Some((View::from_win(self.inner.root_view()), x, y))
    }

    pub fn open_menu_at_window(&self, items: &[menu::Item], x: f64, y: f64) {
        crate::win::menu::open_at_window(&self.inner, items, x, y);
    }

    pub fn snapshot_png(&self, background: Rgba) -> Option<Vec<u8>> {
        self.inner.snapshot_png(background)
    }
}

#[cfg(target_os = "windows")]
impl View {
    pub fn from_win(view: crate::win::WinView) -> Self {
        Self { inner: view }
    }

    pub fn win(&self) -> &crate::win::WinView {
        &self.inner
    }

    pub fn is_mounted(&self) -> bool {
        self.inner.is_mounted()
    }

    pub fn focus(&self) {
        self.inner.focus();
    }

    pub fn convert_to_window(&self, x: f64, y: f64, window: &Window) -> (f64, f64) {
        self.inner.convert_to_window(x, y, window.win())
    }

    pub fn has_keyboard(&self, window: &Window) -> bool {
        self.inner.has_keyboard(window.win())
    }
}
