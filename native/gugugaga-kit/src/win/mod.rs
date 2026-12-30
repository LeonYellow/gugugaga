//! Windows WebView2-backed rendering surface and widget layer for `gugugaga-kit`.
//!
//! Each main window embeds a single full-bleed WebView2 surface (`host/surface.html`) that renders
//! `Tree` / `Element` descriptions, virtual `List`s, themed context menus, `TerminalView` canvases,
//! and `Editor` views, while all layout state, callbacks, syntax highlighting, Vim logic, and
//! terminal emulation remain in Rust on the UI thread.

pub mod editor;
pub mod menu;
pub mod terminal;

use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2, ICoreWebView2Controller,
    ICoreWebView2Environment, ICoreWebView2_3, COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
    COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW,
};
use webview2_com::{
    CapturePreviewCompletedHandler, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, WebMessageReceivedEventHandler,
};
use windows::core::{Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetClientRect, GetCursorPos, GetForegroundWindow, PeekMessageW, SendMessageW,
    TranslateMessage, HTCAPTION, MSG, PM_REMOVE, WM_NCLBUTTONDOWN,
};

use crate::platform::Size;
use crate::theme::Rgba;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeKind {
    Terminal,
    Editor,
}

/// Handle to a view in the Windows WebView2 surface.
#[derive(Clone)]
pub enum WinView {
    Root(Weak<WinWindow>),
    Node { window: Weak<WinWindow>, id: u64 },
    Native { id: u64, kind: NativeKind },
}

impl WinView {
    pub fn window(&self) -> Option<Rc<WinWindow>> {
        match self {
            Self::Root(w) | Self::Node { window: w, .. } => w.upgrade(),
            Self::Native { id, .. } => native_window(*id),
        }
    }

    pub fn node_id(&self) -> Option<u64> {
        match self {
            Self::Node { id, .. } | Self::Native { id, .. } => Some(*id),
            Self::Root(_) => None,
        }
    }

    pub fn is_mounted(&self) -> bool {
        match self {
            Self::Root(w) => w.upgrade().is_some(),
            Self::Node { window, id } => window.upgrade().is_some_and(|w| w.has_node_rect(*id)),
            Self::Native { id, .. } => native_is_mounted(*id),
        }
    }

    pub fn focus(&self) {
        match self {
            Self::Root(_) => {}
            Self::Node { window, id } => {
                if let Some(w) = window.upgrade() {
                    w.post(&json!({ "op": "focus", "id": id }));
                }
            }
            Self::Native { id, .. } => {
                if let Some(w) = native_window(*id) {
                    w.post(&json!({ "op": "focusNative", "id": id }));
                }
            }
        }
    }

    pub fn convert_to_window(&self, x: f64, y: f64, window: &WinWindow) -> (f64, f64) {
        let Some(id) = self.node_id() else {
            return (x, y);
        };
        if let Some((rx, ry, _, _)) = window.node_rect(id) {
            (rx + x, ry + y)
        } else {
            (x, y)
        }
    }

    pub fn has_keyboard(&self, window: &WinWindow) -> bool {
        let Some(id) = self.node_id() else {
            return false;
        };
        window.focused_node() == Some(id)
    }
}

pub(crate) trait NativeSurface {
    fn on_event(&self, event: &str, payload: &Value);
    fn sync_to(&self, window: &Rc<WinWindow>);
    fn set_mounted(&self, window: Option<Rc<WinWindow>>);
    fn is_mounted(&self) -> bool;
    fn mounted_window(&self) -> Option<Rc<WinWindow>>;
}

type TreeDispatcher = Box<dyn Fn(&str, &Value)>;
type ResizeHandler = Rc<dyn Fn(Size)>;
type LayoutHandler = Rc<dyn Fn()>;

thread_local! {
    static ACTIVE_WINDOW: RefCell<Option<Weak<WinWindow>>> = const { RefCell::new(None) };
    static NATIVES: RefCell<HashMap<u64, Weak<dyn NativeSurface>>> = RefCell::new(HashMap::new());
    static TREE_DISPATCHERS: RefCell<HashMap<u64, TreeDispatcher>> =
        RefCell::new(HashMap::new());
}

pub(crate) fn register_native(id: u64, surface: Weak<dyn NativeSurface>) {
    NATIVES.with_borrow_mut(|map| {
        map.retain(|_, v| v.strong_count() > 0);
        map.insert(id, surface);
    });
}

pub(crate) fn unregister_native(id: u64) {
    NATIVES.with_borrow_mut(|map| {
        map.remove(&id);
    });
}

pub(crate) fn get_native(id: u64) -> Option<Rc<dyn NativeSurface>> {
    NATIVES.with_borrow(|map| map.get(&id)?.upgrade())
}

pub(crate) fn native_window(id: u64) -> Option<Rc<WinWindow>> {
    get_native(id).and_then(|s| s.mounted_window())
}

pub(crate) fn native_is_mounted(id: u64) -> bool {
    get_native(id).is_some_and(|s| s.is_mounted())
}

pub(crate) fn register_tree_dispatcher(id: u64, handler: TreeDispatcher) {
    TREE_DISPATCHERS.with_borrow_mut(|map| {
        map.insert(id, handler);
    });
}

pub(crate) fn unregister_tree_dispatcher(id: u64) {
    TREE_DISPATCHERS.with_borrow_mut(|map| {
        map.remove(&id);
    });
}

pub(crate) fn active_window() -> Option<Rc<WinWindow>> {
    ACTIVE_WINDOW.with_borrow(|w| w.as_ref()?.upgrade())
}

/// Dispatches a native edit action (`copy`, `cut`, `paste`, `selectAll`, `undo`, `redo`, `delete`)
/// to the active Windows WebView2 surface.
pub fn perform_edit_action(name: &str) -> bool {
    let Some(win) = active_window() else {
        return false;
    };
    if matches!(name, "paste" | "pasteAndMatchStyle") {
        if let Some(id) = win.focused_node() {
            if crate::tree::paste_into_focused_field(id) {
                return true;
            }
        }
        let text = crate::clipboard::read();
        win.post(&json!({ "op": "editAction", "name": name, "text": text }));
        return true;
    }
    win.post(&json!({ "op": "editAction", "name": name }));
    true
}

/// Hosts the full-window WebView2 surface inside a Win32 HWND.
pub struct WinWindow {
    hwnd: isize,
    host_dir: PathBuf,
    user_data_dir: PathBuf,
    size: Cell<Size>,
    dpi_scale: Cell<f64>,
    zoom: Cell<f64>,
    ready: Cell<bool>,
    controller: RefCell<Option<ICoreWebView2Controller>>,
    webview: RefCell<Option<ICoreWebView2>>,
    pending: RefCell<Vec<String>>,
    /// Cached rects by element `key` (in zoomed logical UI points).
    key_frames: RefCell<HashMap<String, (f64, f64, f64, f64)>>,
    /// Cached rects by numeric `node_id` or `native_id`.
    node_rects: RefCell<HashMap<u64, (f64, f64, f64, f64)>>,
    focused_node: Cell<Option<u64>>,
    focused_kind: RefCell<String>,
    focused_keys: RefCell<Vec<String>>,
    composing: Cell<bool>,
    reading: Cell<bool>,
    on_resize: RefCell<Option<ResizeHandler>>,
    on_layout: RefCell<Option<LayoutHandler>>,
}

impl WinWindow {
    pub fn new(hwnd: isize, host_dir: PathBuf, user_data_dir: PathBuf) -> Rc<Self> {
        let (size, dpi_scale) = query_client_size(hwnd);
        crate::zoom::set_dots(dpi_scale);
        let win = Rc::new(Self {
            hwnd,
            host_dir,
            user_data_dir,
            size: Cell::new(size),
            dpi_scale: Cell::new(dpi_scale),
            zoom: Cell::new(1.0),
            ready: Cell::new(false),
            controller: RefCell::new(None),
            webview: RefCell::new(None),
            pending: RefCell::new(Vec::new()),
            key_frames: RefCell::new(HashMap::new()),
            node_rects: RefCell::new(HashMap::new()),
            focused_node: Cell::new(None),
            focused_kind: RefCell::new(String::new()),
            focused_keys: RefCell::new(Vec::new()),
            composing: Cell::new(false),
            reading: Cell::new(false),
            on_resize: RefCell::new(None),
            on_layout: RefCell::new(None),
        });
        ACTIVE_WINDOW.with_borrow_mut(|slot| *slot = Some(Rc::downgrade(&win)));
        win.init_webview();
        win
    }

    pub fn hwnd(&self) -> isize {
        self.hwnd
    }

    pub fn size(&self) -> Size {
        self.size.get()
    }

    pub fn dpi_scale(&self) -> f64 {
        self.dpi_scale.get()
    }

    pub fn zoom(&self) -> f64 {
        self.zoom.get()
    }

    pub fn set_zoom(&self, by: f64) -> Size {
        let by = by.clamp(0.4, 4.0);
        self.zoom.set(by);
        crate::zoom::set_dots(by * self.dpi_scale.get());
        self.post(&json!({ "op": "zoom", "by": by }));
        let whole = self.size.get();
        Size::new(whole.width / by, whole.height / by)
    }

    pub fn on_resize(&self, act: impl Fn(Size) + 'static) {
        self.on_resize.replace(Some(Rc::new(act)));
    }

    pub fn on_layout(&self, act: impl Fn() + 'static) {
        self.on_layout.replace(Some(Rc::new(act)));
    }

    /// Called by `windows.rs` on `WindowEvent::Resized` or `ScaleFactorChanged`.
    pub fn handle_window_resize(&self) {
        let (size, dpi_scale) = query_client_size(self.hwnd);
        self.size.set(size);
        self.dpi_scale.set(dpi_scale);
        crate::zoom::set_dots(self.zoom.get() * dpi_scale);
        self.sync_controller_bounds();
        if let Some(cb) = self.on_resize.borrow().clone() {
            cb(size);
        }
    }

    pub fn root_view(self: &Rc<Self>) -> WinView {
        WinView::Root(Rc::downgrade(self))
    }

    pub fn post(&self, value: &Value) {
        let text = value.to_string();
        if self.ready.get() {
            if let Some(wv) = self.webview.borrow().as_ref() {
                let wide = HSTRING::from(text.as_str());
                // SAFETY: `wv` is a live COM interface on the UI STA thread.
                let _ = unsafe { wv.PostWebMessageAsJson(&wide) };
                return;
            }
        }
        self.pending.borrow_mut().push(text);
    }

    pub fn clear_focus(&self) {
        self.focused_node.set(None);
        self.focused_kind.borrow_mut().clear();
        self.focused_keys.borrow_mut().clear();
        self.composing.set(false);
        self.reading.set(false);
        self.post(&json!({ "op": "blur" }));
    }

    pub fn is_key(&self) -> bool {
        // SAFETY: `GetForegroundWindow` has no preconditions.
        let fg = unsafe { GetForegroundWindow() };
        fg.0 as isize == self.hwnd
    }

    pub fn keyboard_is_free(&self) -> bool {
        self.focused_node.get().is_none()
    }

    pub fn terminal_has_keyboard(&self) -> bool {
        self.focused_kind.borrow().as_str() == "terminal"
    }

    pub fn is_reading(&self) -> bool {
        self.reading.get()
    }

    pub fn is_composing(&self) -> bool {
        self.composing.get()
    }

    pub fn focused_node(&self) -> Option<u64> {
        self.focused_node.get()
    }

    pub fn focused_class(&self) -> Option<String> {
        let kind = self.focused_kind.borrow();
        if kind.is_empty() {
            None
        } else {
            Some(kind.clone())
        }
    }

    pub fn has_focused_key(&self, key: &str) -> bool {
        self.focused_keys.borrow().iter().any(|k| k == key)
    }

    pub fn key_frame(&self, key: &str) -> Option<(f64, f64, f64, f64)> {
        self.key_frames.borrow().get(key).copied()
    }

    pub fn node_rect(&self, id: u64) -> Option<(f64, f64, f64, f64)> {
        self.node_rects.borrow().get(&id).copied()
    }

    pub fn has_node_rect(&self, id: u64) -> bool {
        self.node_rects.borrow().contains_key(&id)
    }

    pub fn pointer_in_content(&self) -> (f64, f64) {
        let mut pt = POINT::default();
        // SAFETY: `pt` is valid writable memory.
        if unsafe { GetCursorPos(&raw mut pt) }.is_ok() {
            // SAFETY: `self.hwnd` is a valid HWND owned by this window.
            let _ = unsafe { ScreenToClient(HWND(self.hwnd as *mut _), &raw mut pt) };
            let scale = (self.dpi_scale.get() * self.zoom.get()).max(0.5);
            (f64::from(pt.x) / scale, f64::from(pt.y) / scale)
        } else {
            (0.0, 0.0)
        }
    }

    pub fn open_devtools(&self) {
        if let Some(wv) = self.webview.borrow().as_ref() {
            // SAFETY: `wv` is live on the STA thread.
            let _ = unsafe { wv.OpenDevToolsWindow() };
        }
    }

    /// Captures the rendered WebView2 surface as PNG bytes (works even when hidden off-screen).
    pub fn snapshot_png(&self, _background: Rgba) -> Option<Vec<u8>> {
        let wv = self.webview.borrow().clone()?;
        // SAFETY: Creating an in-memory COM IStream backed by an HGLOBAL (delete on release).
        let stream = unsafe { CreateStreamOnHGlobal(Default::default(), true) }.ok()?;
        let done = Rc::new(Cell::new(false));
        let ok = Rc::new(Cell::new(false));
        let done_cb = Rc::clone(&done);
        let ok_cb = Rc::clone(&ok);
        let handler = CapturePreviewCompletedHandler::create(Box::new(move |hr| {
            ok_cb.set(hr.is_ok());
            done_cb.set(true);
            Ok(())
        }));
        // SAFETY: `wv` and `stream` are valid COM objects on the UI STA thread.
        unsafe {
            wv.CapturePreview(
                COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
                &stream,
                &handler,
            )
        }
        .ok()?;
        pump_until(&done, std::time::Duration::from_secs(4));
        if !ok.get() {
            return None;
        }
        // Read bytes back from the COM IStream.
        use windows::Win32::System::Com::StructuredStorage::GetHGlobalFromStream;
        // SAFETY: `stream` was created via `CreateStreamOnHGlobal`.
        let hglobal = unsafe { GetHGlobalFromStream(&stream) }.ok()?;
        // SAFETY: `hglobal` is owned by `stream`, which stays alive for this scope.
        let size = unsafe { GlobalSize(hglobal) };
        if size == 0 {
            return None;
        }
        // SAFETY: Locking valid global handle.
        let ptr = unsafe { GlobalLock(hglobal) };
        if ptr.is_null() {
            return None;
        }
        // SAFETY: `ptr` points to `size` bytes.
        let bytes = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), size) }.to_vec();
        // SAFETY: Paired with `GlobalLock`.
        let _ = unsafe { GlobalUnlock(hglobal) };
        Some(bytes)
    }

    /// Pumps Win32 messages briefly so pending WebView2 patches and layout frames flush.
    pub fn pump_briefly(&self, ms: u64) {
        let flag = Cell::new(false);
        pump_until(&flag, std::time::Duration::from_millis(ms));
    }

    fn sync_controller_bounds(&self) {
        let Some(ctrl) = self.controller.borrow().as_ref().cloned() else {
            return;
        };
        let mut rect = RECT::default();
        // SAFETY: `self.hwnd` is a valid window handle.
        if unsafe { GetClientRect(HWND(self.hwnd as *mut _), &raw mut rect) }.is_ok() {
            // SAFETY: `ctrl` is live on the STA thread.
            let _ = unsafe { ctrl.SetBounds(rect) };
        }
    }

    fn init_webview(self: &Rc<Self>) {
        // SAFETY: Ensure STA COM apartment is initialized on the UI thread.
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let _ = std::fs::create_dir_all(&self.user_data_dir);
        let udf = HSTRING::from(self.user_data_dir.as_os_str());
        let weak = Rc::downgrade(self);
        let env_handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
            move |hr, env: Option<ICoreWebView2Environment>| {
                if hr.is_err() {
                    eprintln!("[gugugaga-kit] WebView2 environment init failed: {hr:?}");
                    return Ok(());
                }
                let (Some(win), Some(env)) = (weak.upgrade(), env) else {
                    return Ok(());
                };
                let weak_ctrl = Rc::downgrade(&win);
                let hwnd = HWND(win.hwnd as *mut _);
                let ctrl_handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                    move |hr, ctrl: Option<ICoreWebView2Controller>| {
                        if hr.is_err() {
                            eprintln!("[gugugaga-kit] WebView2 controller init failed: {hr:?}");
                            return Ok(());
                        }
                        let (Some(win), Some(ctrl)) = (weak_ctrl.upgrade(), ctrl) else {
                            return Ok(());
                        };
                        win.attach_controller(ctrl);
                        Ok(())
                    },
                ));
                // SAFETY: Creating WebView2 controller for our valid HWND on the STA thread.
                let _ = unsafe { env.CreateCoreWebView2Controller(hwnd, &ctrl_handler) };
                Ok(())
            },
        ));
        // SAFETY: Passing valid HSTRING user data folder and COM callback handler.
        if let Err(err) = unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                PCWSTR::from_raw(udf.as_ptr()),
                None,
                &env_handler,
            )
        } {
            eprintln!("[gugugaga-kit] CreateCoreWebView2EnvironmentWithOptions failed: {err}");
        }
    }

    fn attach_controller(self: &Rc<Self>, ctrl: ICoreWebView2Controller) {
        // SAFETY: Accessing the underlying WebView2 interface on the STA thread.
        let Ok(wv) = (unsafe { ctrl.CoreWebView2() }) else {
            return;
        };
        // Configure settings: suppress browser default shortcuts, context menu, and status bar.
        // SAFETY: Valid WebView2 settings interface.
        if let Ok(settings) = unsafe { wv.Settings() } {
            // SAFETY: Calling standard WebView2 settings setters.
            unsafe {
                let _ = settings.SetAreDefaultContextMenusEnabled(false);
                let _ = settings.SetIsStatusBarEnabled(false);
                let _ = settings.SetIsZoomControlEnabled(false);
                let _ = settings.SetAreDevToolsEnabled(true);
            }
            if let Ok(s3) = settings
                .cast::<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings3>(
            ) {
                // SAFETY: Disabling browser accelerator keys so GuguGaga shortcuts always win.
                let _ = unsafe { s3.SetAreBrowserAcceleratorKeysEnabled(false) };
            }
        }
        // Map `host_dir` to virtual origin `https://gugugaga-ui.localhost/` so surface.html loads cleanly.
        if let Ok(wv3) = wv.cast::<ICoreWebView2_3>() {
            let host_name = HSTRING::from("gugugaga-ui.localhost");
            let clean_dir = normalize_dir(&self.host_dir);
            let folder = HSTRING::from(clean_dir.as_os_str());
            // SAFETY: Valid COM call on `ICoreWebView2_3`.
            let _ = unsafe {
                wv3.SetVirtualHostNameToFolderMapping(
                    &host_name,
                    &folder,
                    COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW,
                )
            };
        }
        let weak = Rc::downgrade(self);
        let msg_handler = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut raw = PWSTR::null();
            // SAFETY: Reading WebMessage JSON string from WebView2 event args.
            if unsafe { args.WebMessageAsJson(&raw mut raw) }.is_ok() && !raw.is_null() {
                // SAFETY: `raw` is a null-terminated UTF-16 string allocated by WebView2.
                let text = unsafe { raw.to_string() }.unwrap_or_default();
                // SAFETY: WebView2 allocates returned PWSTRs with `CoTaskMemAlloc`.
                unsafe { windows::Win32::System::Com::CoTaskMemFree(Some(raw.0.cast())) };
                if let Some(win) = weak.upgrade() {
                    if let Ok(val) = serde_json::from_str::<Value>(&text) {
                        win.handle_web_message(&val);
                    }
                }
            }
            Ok(())
        }));
        let mut token = 0i64;
        // SAFETY: Registering WebMessageReceived listener on live `ICoreWebView2`.
        let _ = unsafe { wv.add_WebMessageReceived(&msg_handler, &raw mut token) };

        self.controller.replace(Some(ctrl.clone()));
        self.webview.replace(Some(wv.clone()));
        self.sync_controller_bounds();
        // SAFETY: Making WebView2 visible inside the window client area.
        let _ = unsafe { ctrl.SetIsVisible(true) };

        // Load `surface.html` from virtual host if present, else inline fallback.
        if self.host_dir.join("surface.html").exists() {
            let url = HSTRING::from("https://gugugaga-ui.localhost/surface.html");
            // SAFETY: Navigating WebView2 to our local virtual host.
            let _ = unsafe { wv.Navigate(&url) };
        } else {
            let html = HSTRING::from("<!doctype html><html><body style='background:#0a0a0a;color:#eee;font-family:Segoe UI,sans-serif;padding:24px'>GuguGaga surface.html not found</body></html>");
            // SAFETY: Navigating to fallback HTML string.
            let _ = unsafe { wv.NavigateToString(&html) };
        }
    }

    fn handle_web_message(self: &Rc<Self>, msg: &Value) {
        let Some(ev) = msg["ev"].as_str() else {
            return;
        };
        match ev {
            "ready" => {
                self.ready.set(true);
                let queued: Vec<String> = self.pending.borrow_mut().drain(..).collect();
                if let Some(wv) = self.webview.borrow().as_ref() {
                    for text in queued {
                        let wide = HSTRING::from(text.as_str());
                        // SAFETY: `wv` is live on STA thread.
                        let _ = unsafe { wv.PostWebMessageAsJson(&wide) };
                    }
                }
                let by = self.zoom.get();
                if (by - 1.0).abs() > 0.001 {
                    self.post(&json!({ "op": "zoom", "by": by }));
                }
                if let Some(cb) = self.on_resize.borrow().clone() {
                    cb(self.size.get());
                }
            }
            "layout" => {
                if let Some(frames) = msg["frames"].as_object() {
                    let mut map = self.key_frames.borrow_mut();
                    map.clear();
                    for (k, v) in frames {
                        if let (Some(x), Some(y), Some(w), Some(h)) =
                            (v[0].as_f64(), v[1].as_f64(), v[2].as_f64(), v[3].as_f64())
                        {
                            map.insert(k.clone(), (x, y, w, h));
                        }
                    }
                }
                if let Some(rects) = msg["rects"].as_object() {
                    let mut map = self.node_rects.borrow_mut();
                    map.clear();
                    for (k, v) in rects {
                        if let Ok(id) = k.parse::<u64>() {
                            if let (Some(x), Some(y), Some(w), Some(h)) =
                                (v[0].as_f64(), v[1].as_f64(), v[2].as_f64(), v[3].as_f64())
                            {
                                map.insert(id, (x, y, w, h));
                            }
                        }
                    }
                }
                if msg.get("focused").is_some() {
                    self.focused_node.set(msg["focused"].as_u64());
                }
                if let Some(kind) = msg["focusedKind"].as_str() {
                    self.focused_kind.replace(kind.to_owned());
                }
                if let Some(keys) = msg["focusedKeys"].as_array() {
                    self.focused_keys.replace(
                        keys.iter()
                            .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                            .collect(),
                    );
                }
                if let Some(reading) = msg["reading"].as_bool() {
                    self.reading.set(reading);
                }
                if let Some(composing) = msg["composing"].as_bool() {
                    self.composing.set(composing);
                }
                if let Some(cb) = self.on_layout.borrow().clone() {
                    cb();
                }
            }
            "focus" => {
                self.focused_node.set(msg["id"].as_u64());
                self.focused_kind
                    .replace(msg["kind"].as_str().unwrap_or_default().to_owned());
                if let Some(keys) = msg["keys"].as_array() {
                    self.focused_keys.replace(
                        keys.iter()
                            .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                            .collect(),
                    );
                }
                self.reading.set(msg["reading"].as_bool().unwrap_or(false));
                self.composing
                    .set(msg["composing"].as_bool().unwrap_or(false));
            }
            "composing" => {
                self.composing.set(msg["on"].as_bool().unwrap_or(false));
            }
            "key" => {
                let code = msg["code"].as_u64().unwrap_or(0) as u16;
                let typed = msg["typed"].as_str().unwrap_or("");
                let flags = modifiers_from_json(&msg["mods"]);
                crate::chrome::dispatch_key(code, typed, flags);
            }
            "held" => {
                let flags = modifiers_from_json(&msg["mods"]);
                crate::chrome::dispatch_held(flags);
            }
            "windowDrag" => {
                // SAFETY: Releasing mouse capture and initiating Win32 titlebar drag on our HWND.
                unsafe {
                    let _ = ReleaseCapture();
                    let _ = SendMessageW(
                        HWND(self.hwnd as *mut _),
                        WM_NCLBUTTONDOWN,
                        Some(WPARAM(HTCAPTION as usize)),
                        Some(LPARAM(0)),
                    );
                }
            }
            "menuChoose" => {
                if let Some(index) = msg["index"].as_u64() {
                    menu::choose_open(index as usize);
                }
            }
            "menuClose" => {
                menu::clear_open();
            }
            "clipboardWrite" => {
                if let Some(text) = msg["text"].as_str() {
                    crate::clipboard::write(text);
                }
            }
            ev if ev.starts_with("term") || ev.starts_with("ed") => {
                if let Some(id) = msg["id"].as_u64() {
                    if let Some(native) = get_native(id) {
                        native.on_event(ev, msg);
                    }
                }
            }
            _ => {
                // Forward tree/node events to registered Tree dispatchers.
                if let Some(tree_id) = msg["tree"].as_u64() {
                    TREE_DISPATCHERS.with_borrow(|map| {
                        if let Some(handler) = map.get(&tree_id) {
                            handler(ev, msg);
                        }
                    });
                } else {
                    // Broadcast if tree id omitted (e.g. offerSelected).
                    TREE_DISPATCHERS.with_borrow(|map| {
                        for handler in map.values() {
                            handler(ev, msg);
                        }
                    });
                }
            }
        }
    }
}

pub(crate) fn modifiers_from_json(v: &Value) -> crate::platform::Modifiers {
    use crate::platform::Modifiers;
    let mut flags = Modifiers::EMPTY;
    if v["cmd"].as_bool().unwrap_or(false) {
        flags |= Modifiers::COMMAND;
    }
    if v["ctrl"].as_bool().unwrap_or(false) {
        flags |= Modifiers::CONTROL;
    }
    if v["alt"].as_bool().unwrap_or(false) {
        flags |= Modifiers::OPTION;
    }
    if v["shift"].as_bool().unwrap_or(false) {
        flags |= Modifiers::SHIFT;
    }
    flags
}

fn query_client_size(hwnd: isize) -> (Size, f64) {
    let h = HWND(hwnd as *mut _);
    // SAFETY: `GetDpiForWindow` returns 96 if window is invalid.
    let dpi = unsafe { GetDpiForWindow(h) };
    let scale = if dpi > 0 { f64::from(dpi) / 96.0 } else { 1.0 };
    let mut rect = RECT::default();
    // SAFETY: Reading client rect of valid HWND.
    let ok = unsafe { GetClientRect(h, &raw mut rect) }.is_ok();
    if ok {
        let w = (f64::from(rect.right - rect.left) / scale).max(1.0);
        let h = (f64::from(rect.bottom - rect.top) / scale).max(1.0);
        (Size::new(w, h), scale)
    } else {
        (Size::new(1280.0, 800.0), scale)
    }
}

fn pump_until(done: &Cell<bool>, timeout: std::time::Duration) {
    let deadline = std::time::Instant::now() + timeout;
    let mut msg = MSG::default();
    while !done.get() && std::time::Instant::now() < deadline {
        let mut pumped = false;
        // SAFETY: Standard Win32 non-blocking message pump on the UI thread.
        while unsafe { PeekMessageW(&raw mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            pumped = true;
            // SAFETY: Translating and dispatching valid retrieved Win32 message.
            unsafe {
                let _ = TranslateMessage(&raw const msg);
                DispatchMessageW(&raw const msg);
            }
            if done.get() {
                return;
            }
        }
        if !pumped {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
}

/// Ensures `host_dir` resolves reliably even when callers pass a relative path.
pub fn normalize_dir(path: &Path) -> PathBuf {
    std::fs::canonicalize(path)
        .map(|p| {
            let s = p.to_string_lossy();
            if let Some(stripped) = s.strip_prefix(r"\\?\") {
                PathBuf::from(stripped)
            } else {
                p
            }
        })
        .unwrap_or_else(|_| path.to_path_buf())
}
