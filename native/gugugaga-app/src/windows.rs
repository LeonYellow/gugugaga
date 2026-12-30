//! The app's windows. Each holds the native interface (`gugugaga-kit` AppKit on macOS, WebView2 on Windows).

use serde_json::Value;
use tao::dpi::{LogicalPosition, LogicalSize};
use tao::event_loop::EventLoopWindowTarget;

use crate::UserEvent;

/// Where windows of an unattended run go.
const OUT_OF_SIGHT: LogicalPosition<f64> = LogicalPosition::new(-20_000.0, 100.0);

fn centered(
    message: &Value,
    target: &EventLoopWindowTarget<UserEvent>,
) -> Option<LogicalPosition<f64>> {
    let monitor = target.primary_monitor()?;
    let area = monitor.size().to_logical::<f64>(monitor.scale_factor());
    let size = size(message);
    Some(LogicalPosition::new(
        ((area.width - size.width) / 2.0).max(0.0),
        ((area.height - size.height) / 2.0).max(0.0),
    ))
}

fn point(value: &Value) -> LogicalPosition<f64> {
    LogicalPosition::new(
        value["x"].as_f64().unwrap_or(0.0),
        value["y"].as_f64().unwrap_or(0.0),
    )
}

fn size(value: &Value) -> LogicalSize<f64> {
    LogicalSize::new(
        value["width"].as_f64().unwrap_or(1200.0),
        value["height"].as_f64().unwrap_or(800.0),
    )
}

/// Reads `#rrggbb` or `#aarrggbb`.
fn color(value: &Value) -> Option<(u8, u8, u8, u8)> {
    let hex = value.as_str()?.strip_prefix('#')?;
    let number = u32::from_str_radix(hex, 16).ok()?;
    let [a, r, g, b] = number.to_be_bytes();
    match hex.len() {
        6 => Some((r, g, b, 255)),
        8 => Some((r, g, b, a)),
        _ => None,
    }
}

// ---- macOS AppKit implementation ----

#[cfg(target_os = "macos")]
mod imp {
    use super::{centered, color, point, size, OUT_OF_SIGHT};
    use base64::{engine::general_purpose::STANDARD, Engine};
    use gugugaga_kit::platform::{MainThread, Window as KitWindow};
    use gugugaga_kit::views::Pane;
    use objc2::rc::Retained;
    use objc2::runtime::Bool;
    use objc2::{msg_send, sel, AnyThread, MainThreadMarker};
    use objc2_app_kit::{
        NSApplication, NSBitmapImageFileType, NSBitmapImageRep, NSColorSpace, NSImage,
        NSTitlebarSeparatorStyle, NSWindow,
    };
    use objc2_foundation::NSDictionary;
    use objc2_web_kit::WKWebView;
    use serde_json::{json, Value};
    use std::collections::HashMap;
    use tao::dpi::LogicalSize;
    use tao::event_loop::{EventLoopProxy, EventLoopWindowTarget};
    use tao::platform::macos::{WindowBuilderExtMacOS, WindowExtMacOS};
    use tao::window::{Fullscreen, Window, WindowBuilder, WindowId};

    use crate::backend::Backend;
    use crate::{desk, UserEvent};

    pub struct Windows {
        backend: Backend,
        proxy: EventLoopProxy<UserEvent>,
        background: bool,
        all: HashMap<u32, Entry>,
    }

    struct Entry {
        // Dropped before the window that holds it.
        pane: Retained<Pane>,
        native: Retained<NSWindow>,
        window: Window,
        /// What the backend was last told about this window.
        told: Value,
        /// Whether the backend wants it shown. An unattended run shows every window out of sight and
        /// reports this instead.
        wanted: Option<bool>,
    }

    impl Entry {
        fn state(&self) -> Value {
            let mut state = state(&self.window, &self.native);
            if let Some(wanted) = self.wanted {
                state["visible"] = wanted.into();
            }
            state
        }

        fn set_visible(&mut self, visible: bool) {
            match &mut self.wanted {
                Some(wanted) => *wanted = visible,
                None => self.window.set_visible(visible),
            }
        }
    }

    impl Windows {
        pub fn new(backend: Backend, proxy: EventLoopProxy<UserEvent>, background: bool) -> Self {
            Self {
                backend,
                proxy,
                background,
                all: HashMap::new(),
            }
        }

        pub fn ns_window(&self, id: &Value) -> Option<Retained<NSWindow>> {
            let entry = self.all.get(&(id.as_u64()? as u32))?;
            Some(entry.native.clone())
        }

        pub fn page_view(&self, id: &Value) -> Option<*const std::ffi::c_void> {
            let entry = self.all.get(&(id.as_u64()? as u32))?;
            Some(Retained::as_ptr(&entry.pane).cast())
        }

        pub fn resized(&mut self, _window: WindowId) {}

        pub fn handle(
            &mut self,
            op: &str,
            message: &Value,
            target: &EventLoopWindowTarget<UserEvent>,
        ) -> Option<Value> {
            let id = message["win"].as_u64()? as u32;
            if op == "window.create" {
                if let Err(error) = self.create_native(id, message, target) {
                    eprintln!("[app] could not open a window: {error}");
                    return Some(json!(false));
                }
                return Some(json!(true));
            }
            if op == "window.destroy" {
                if self.all.remove(&id).is_some() {
                    desk::close();
                }
                self.backend
                    .event(&json!({ "ev": "window-closed", "win": id }));
                return Some(Value::Null);
            }
            let entry = self.all.get_mut(&id)?;
            let on = message["on"].as_bool().unwrap_or(true);
            if matches!(op, "window.show" | "window.hide") {
                entry.set_visible(op == "window.show");
            }
            let window = &entry.window;
            match op {
                "window.show" | "window.focus" => {
                    if on && !self.background {
                        window.set_focus();
                    }
                }
                "window.hide" => {}
                "window.minimize" => window.set_minimized(on),
                "window.maximize" => window.set_maximized(on),
                "window.fullscreen" => {
                    window.set_fullscreen(on.then_some(Fullscreen::Borderless(None)));
                }
                "window.always-on-top" => window.set_always_on_top(on),
                "window.all-workspaces" => window.set_visible_on_all_workspaces(on),
                "window.ignore-mouse" => {
                    let _ = window.set_ignore_cursor_events(on);
                }
                "window.resizable" => window.set_resizable(on),
                "window.title" => window.set_title(message["title"].as_str().unwrap_or_default()),
                "window.bounds" => {
                    if message["x"].is_number() && message["y"].is_number() && !self.background {
                        window.set_outer_position(point(message));
                    }
                    if message["width"].is_number() && message["height"].is_number() {
                        window.set_inner_size(size(message));
                    }
                }
                "window.min-size" => window.set_min_inner_size(Some(size(message))),
                "window.background" => {
                    if let Some(color) = color(&message["color"]) {
                        window.set_background_color(Some(color));
                    }
                }
                "window.snapshot" => return Some(desk::picture()),
                _ => eprintln!("[app] unknown request {op}"),
            }
            let state = entry.state();
            self.refresh();
            Some(state)
        }

        fn builder(
            &self,
            message: &Value,
            target: &EventLoopWindowTarget<UserEvent>,
        ) -> WindowBuilder {
            let mut builder = WindowBuilder::new()
                .with_title(message["title"].as_str().unwrap_or("GuguGaga"))
                .with_inner_size(size(message))
                .with_visible(false)
                .with_focused(!self.background)
                .with_resizable(message["resizable"].as_bool().unwrap_or(true))
                .with_always_on_top(message["alwaysOnTop"].as_bool().unwrap_or(false))
                .with_decorations(message["frame"].as_bool().unwrap_or(true))
                .with_transparent(message["transparent"].as_bool().unwrap_or(false))
                .with_has_shadow(message["shadow"].as_bool().unwrap_or(true));
            if message["minWidth"].is_number() {
                builder = builder.with_min_inner_size(LogicalSize::new(
                    message["minWidth"].as_f64().unwrap_or(0.0),
                    message["minHeight"].as_f64().unwrap_or(0.0),
                ));
            }
            if self.background {
                builder = builder.with_position(OUT_OF_SIGHT);
            } else if message["x"].is_number() && message["y"].is_number() {
                builder = builder.with_position(point(message));
            } else if let Some(position) = centered(message, target) {
                builder = builder.with_position(position);
            }
            if message["hiddenTitle"].as_bool().unwrap_or(false) {
                builder = builder
                    .with_titlebar_transparent(true)
                    .with_title_hidden(true)
                    .with_fullsize_content_view(true);
            }
            if message["trafficLights"].is_object() {
                builder = builder.with_traffic_light_inset(point(&message["trafficLights"]));
            }
            if let Some(color) = color(&message["color"]) {
                builder = builder.with_background_color(color);
            }
            builder
        }

        fn create_native(
            &mut self,
            id: u32,
            message: &Value,
            target: &EventLoopWindowTarget<UserEvent>,
        ) -> Result<(), Box<dyn std::error::Error>> {
            let main = objc2::MainThreadMarker::new().ok_or("Windows belong to the main thread")?;
            let window = self.builder(message, target).build(target)?;
            // SAFETY: tao hands out its own window, which is open for as long as `window` lives.
            let native = unsafe { Retained::retain(window.ns_window().cast::<NSWindow>()) }
                .ok_or("The window is gone")?;
            // In the screen's wider space every view with colours takes twice the memory.
            native.setColorSpace(Some(&NSColorSpace::sRGBColorSpace()));
            native.setTitlebarSeparatorStyle(NSTitlebarSeparatorStyle::None);
            let pane = Pane::new(main);
            native.setContentView(Some(&pane));
            if self.background {
                self.put_out_of_sight(&window, &native, message);
            }
            self.keep(id, pane.clone(), window, native.clone());
            desk::open(
                MainThread::from_marker(main),
                &self.backend,
                &self.proxy,
                &pane,
                KitWindow::from_ns(native),
            );
            Ok(())
        }

        fn put_out_of_sight(&self, window: &Window, native: &NSWindow, message: &Value) {
            native.setAlphaValue(0.0);
            native.setIgnoresMouseEvents(true);
            window.set_visible(true);
            window.set_outer_position(OUT_OF_SIGHT);
            // It was also cut to what fit on the screen.
            window.set_inner_size(size(message));
        }

        fn keep(
            &mut self,
            id: u32,
            pane: Retained<Pane>,
            window: Window,
            native: Retained<NSWindow>,
        ) {
            let mut entry = Entry {
                pane,
                native,
                window,
                told: Value::Null,
                wanted: self.background.then_some(false),
            };
            entry.told = entry.state();
            self.backend
                .event(&json!({ "ev": "window", "win": id, "state": entry.told }));
            self.all.insert(id, entry);
        }

        pub fn close_requested(&self, window: WindowId) {
            if let Some((id, _)) = self.all.iter().find(|(_, it)| it.window.id() == window) {
                self.backend
                    .event(&json!({ "ev": "window-close", "win": id }));
            }
        }

        pub fn refresh(&mut self) {
            for (id, entry) in &mut self.all {
                let state = entry.state();
                if state != entry.told {
                    self.backend
                        .event(&json!({ "ev": "window", "win": id, "state": state }));
                    entry.told = state;
                }
            }
        }
    }

    /// WebKit stops drawing windows nobody can see, which an unattended run would wait on forever.
    pub fn keep_drawing(view: &WKWebView) {
        let selector = sel!(_setWindowOcclusionDetectionEnabled:);
        // SAFETY: the view was asked whether it has the method, which takes one BOOL.
        unsafe {
            let known: Bool = msg_send![view, respondsToSelector: selector];
            if known.as_bool() {
                let _: () = msg_send![view, _setWindowOcclusionDetectionEnabled: Bool::NO];
            }
        }
    }

    fn state(window: &Window, native: &NSWindow) -> Value {
        // tao measures the view it made, which the page's own has replaced.
        let frame = native.frame();
        let scale = window.scale_factor();
        let position = window
            .outer_position()
            .unwrap_or_default()
            .to_logical::<f64>(scale);
        let app_hidden = MainThreadMarker::new()
            .is_some_and(|main| NSApplication::sharedApplication(main).isHidden());
        json!({
            "x": position.x.round(),
            "y": position.y.round(),
            "width": frame.size.width.round(),
            "height": frame.size.height.round(),
            "focused": window.is_focused(),
            "visible": !app_hidden && window.is_visible() && !window.is_minimized(),
            "minimized": window.is_minimized(),
            "maximized": window.is_maximized(),
            "fullscreen": window.fullscreen().is_some(),
        })
    }

    /// The image as a base64 PNG, or null when there is none.
    pub fn png(image: Option<&NSImage>) -> Value {
        let png = image.and_then(|image| {
            let tiff = image.TIFFRepresentation()?;
            let bitmap = NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), &tiff)?;
            // SAFETY: an empty property dictionary is valid for every file type.
            unsafe {
                bitmap.representationUsingType_properties(
                    NSBitmapImageFileType::PNG,
                    &NSDictionary::new(),
                )
            }
        });
        png.map_or(Value::Null, |png| json!(STANDARD.encode(png.to_vec())))
    }
}

// ---- Windows Win32 + WebView2 implementation ----

#[cfg(windows)]
mod imp {
    use super::{centered, color, point, size, OUT_OF_SIGHT};
    use gugugaga_kit::platform::{MainThread, Window as KitWindow};
    use gugugaga_kit::views::Pane;
    use gugugaga_kit::win::WinWindow;
    use serde_json::{json, Value};
    use std::collections::HashMap;
    use std::rc::Rc;
    use tao::dpi::LogicalSize;
    use tao::event_loop::{EventLoopProxy, EventLoopWindowTarget};
    use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
    use tao::window::{Fullscreen, Icon, Window, WindowBuilder, WindowId};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongW, SetWindowLongW, ShowWindow, GWL_EXSTYLE, SW_SHOWNOACTIVATE,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };

    use crate::backend::Backend;
    use crate::{desk, UserEvent};

    pub struct Windows {
        backend: Backend,
        proxy: EventLoopProxy<UserEvent>,
        background: bool,
        all: HashMap<u32, Entry>,
    }

    struct Entry {
        win: Rc<WinWindow>,
        _pane: Pane,
        window: Window,
        hwnd: isize,
        told: Value,
        wanted: Option<bool>,
    }

    impl Entry {
        fn state(&self) -> Value {
            let mut st = state(&self.window);
            if let Some(wanted) = self.wanted {
                st["visible"] = wanted.into();
            }
            st
        }

        fn set_visible(&mut self, visible: bool) {
            match &mut self.wanted {
                Some(wanted) => *wanted = visible,
                None => self.window.set_visible(visible),
            }
        }
    }

    impl Windows {
        pub fn new(backend: Backend, proxy: EventLoopProxy<UserEvent>, background: bool) -> Self {
            Self {
                backend,
                proxy,
                background,
                all: HashMap::new(),
            }
        }

        pub fn hwnd(&self, id: &Value) -> Option<isize> {
            let id = id.as_u64().unwrap_or(1) as u32;
            self.all.get(&id).map(|e| e.hwnd)
        }

        pub fn resized(&mut self, window: WindowId) {
            if let Some(entry) = self.all.values_mut().find(|e| e.window.id() == window) {
                entry.win.handle_window_resize();
            }
        }

        pub fn set_dark_titlebar_all(&self, dark: bool) {
            for entry in self.all.values() {
                apply_dark_titlebar(entry.hwnd, dark);
            }
        }

        pub fn handle(
            &mut self,
            op: &str,
            message: &Value,
            target: &EventLoopWindowTarget<UserEvent>,
        ) -> Option<Value> {
            let id = message["win"].as_u64()? as u32;
            if op == "window.create" {
                if let Err(error) = self.create_native(id, message, target) {
                    eprintln!("[app] could not open a window: {error}");
                    return Some(json!(false));
                }
                return Some(json!(true));
            }
            if op == "window.destroy" {
                if self.all.remove(&id).is_some() {
                    desk::close();
                }
                self.backend
                    .event(&json!({ "ev": "window-closed", "win": id }));
                return Some(Value::Null);
            }
            let entry = self.all.get_mut(&id)?;
            let on = message["on"].as_bool().unwrap_or(true);
            if matches!(op, "window.show" | "window.hide") {
                entry.set_visible(op == "window.show");
            }
            let window = &entry.window;
            match op {
                "window.show" | "window.focus" => {
                    if on && !self.background {
                        window.set_focus();
                    }
                }
                "window.hide" => {}
                "window.minimize" => window.set_minimized(on),
                "window.maximize" => window.set_maximized(on),
                "window.fullscreen" => {
                    window.set_fullscreen(on.then_some(Fullscreen::Borderless(None)));
                }
                "window.always-on-top" => window.set_always_on_top(on),
                "window.all-workspaces" => {}
                "window.ignore-mouse" => {
                    let _ = window.set_ignore_cursor_events(on);
                }
                "window.resizable" => window.set_resizable(on),
                "window.title" => window.set_title(message["title"].as_str().unwrap_or_default()),
                "window.bounds" => {
                    if message["x"].is_number() && message["y"].is_number() && !self.background {
                        window.set_outer_position(point(message));
                    }
                    if message["width"].is_number() && message["height"].is_number() {
                        window.set_inner_size(size(message));
                        entry.win.handle_window_resize();
                    }
                }
                "window.min-size" => window.set_min_inner_size(Some(size(message))),
                "window.background" => {
                    if let Some(c) = color(&message["color"]) {
                        window.set_background_color(Some(c));
                    }
                }
                "window.snapshot" => return Some(desk::picture()),
                _ => eprintln!("[app] unknown request {op}"),
            }
            let st = entry.state();
            self.refresh();
            Some(st)
        }

        fn builder(
            &self,
            message: &Value,
            target: &EventLoopWindowTarget<UserEvent>,
        ) -> WindowBuilder {
            let mut builder = WindowBuilder::new()
                .with_title(message["title"].as_str().unwrap_or("GuguGaga"))
                .with_inner_size(size(message))
                .with_visible(false)
                .with_focused(!self.background)
                .with_resizable(message["resizable"].as_bool().unwrap_or(true))
                .with_always_on_top(message["alwaysOnTop"].as_bool().unwrap_or(false))
                .with_decorations(message["frame"].as_bool().unwrap_or(true))
                .with_transparent(message["transparent"].as_bool().unwrap_or(false))
                .with_skip_taskbar(self.background);
            if let Some(icon) = load_window_icon() {
                builder = builder.with_window_icon(Some(icon));
            }
            if message["minWidth"].is_number() {
                builder = builder.with_min_inner_size(LogicalSize::new(
                    message["minWidth"].as_f64().unwrap_or(0.0),
                    message["minHeight"].as_f64().unwrap_or(0.0),
                ));
            }
            if self.background {
                builder = builder.with_position(OUT_OF_SIGHT);
            } else if message["x"].is_number() && message["y"].is_number() {
                builder = builder.with_position(point(message));
            } else if let Some(position) = centered(message, target) {
                builder = builder.with_position(position);
            }
            if let Some(c) = color(&message["color"]) {
                builder = builder.with_background_color(c);
            }
            builder
        }

        fn create_native(
            &mut self,
            id: u32,
            message: &Value,
            target: &EventLoopWindowTarget<UserEvent>,
        ) -> Result<(), Box<dyn std::error::Error>> {
            let window = self.builder(message, target).build(target)?;
            let hwnd = window.hwnd();
            apply_dark_titlebar(hwnd, crate::system::theme()["dark"] == true);
            if self.background {
                // Keep completely out of sight, off taskbar, and non-activating while allowing WebView2 to paint.
                // SAFETY: `hwnd` is a valid top-level window handle just created by tao.
                unsafe {
                    let h = HWND(hwnd as *mut core::ffi::c_void);
                    let ex = GetWindowLongW(h, GWL_EXSTYLE);
                    let _ = SetWindowLongW(
                        h,
                        GWL_EXSTYLE,
                        ex | (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) as i32,
                    );
                    let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                }
                window.set_outer_position(OUT_OF_SIGHT);
                window.set_inner_size(size(message));
            }
            let host_dir = crate::host::host_root();
            let user_data_dir = self.backend.data.join("webview2");
            let win = WinWindow::new(hwnd, host_dir, user_data_dir);
            let pane = Pane::from_window(Rc::clone(&win));
            let mut entry = Entry {
                win: Rc::clone(&win),
                _pane: pane.clone(),
                window,
                hwnd,
                told: Value::Null,
                wanted: self.background.then_some(false),
            };
            entry.told = entry.state();
            self.backend
                .event(&json!({ "ev": "window", "win": id, "state": entry.told }));
            self.all.insert(id, entry);
            desk::open(
                MainThread::current(),
                &self.backend,
                &self.proxy,
                &pane,
                KitWindow::from_win(win),
            );
            Ok(())
        }

        pub fn close_requested(&self, window: WindowId) {
            if let Some((id, _)) = self.all.iter().find(|(_, it)| it.window.id() == window) {
                self.backend
                    .event(&json!({ "ev": "window-close", "win": id }));
            }
        }

        pub fn refresh(&mut self) {
            for (id, entry) in &mut self.all {
                let st = entry.state();
                if st != entry.told {
                    self.backend
                        .event(&json!({ "ev": "window", "win": id, "state": st }));
                    entry.told = st;
                }
            }
        }
    }

    fn apply_dark_titlebar(hwnd: isize, dark: bool) {
        let value: i32 = i32::from(dark);
        // SAFETY: `hwnd` is a valid Win32 window handle and `value` is a 4-byte BOOL.
        unsafe {
            let _ = DwmSetWindowAttribute(
                HWND(hwnd as *mut core::ffi::c_void),
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const value).cast(),
                std::mem::size_of::<i32>() as u32,
            );
        }
    }

    fn load_window_icon() -> Option<Icon> {
        let png_bytes = include_bytes!("../../../resources/icon.png");
        let decoder = png::Decoder::new(std::io::Cursor::new(&png_bytes[..]));
        let mut reader = decoder.read_info().ok()?;
        let mut buf = vec![0u8; reader.output_buffer_size()?];
        let info = reader.next_frame(&mut buf).ok()?;
        let data = &buf[..info.buffer_size()];
        let rgba: Vec<u8> = match info.color_type {
            png::ColorType::Rgba => data.to_vec(),
            png::ColorType::Rgb => {
                let mut out = Vec::with_capacity((data.len() / 3) * 4);
                for px in data.as_chunks::<3>().0 {
                    out.extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
                out
            }
            _ => return None,
        };
        Icon::from_rgba(rgba, info.width, info.height).ok()
    }

    fn state(window: &Window) -> Value {
        let scale = window.scale_factor();
        let position = window
            .outer_position()
            .unwrap_or_default()
            .to_logical::<f64>(scale);
        let sz = window.inner_size().to_logical::<f64>(scale);
        json!({
            "x": position.x.round(),
            "y": position.y.round(),
            "width": sz.width.round(),
            "height": sz.height.round(),
            "focused": window.is_focused(),
            "visible": window.is_visible() && !window.is_minimized(),
            "minimized": window.is_minimized(),
            "maximized": window.is_maximized(),
            "fullscreen": window.fullscreen().is_some(),
        })
    }
}

pub use imp::Windows;
#[cfg(target_os = "macos")]
pub use imp::{keep_drawing, png};

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_window_colors() {
        assert_eq!(color(&json!("#0a0b0c")), Some((10, 11, 12, 255)));
        assert_eq!(color(&json!("#000a0b0c")), Some((10, 11, 12, 0)));
        assert_eq!(color(&json!("white")), None);
        assert_eq!(color(&Value::Null), None);
    }
}
