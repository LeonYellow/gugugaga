//! Windows WebView2 built-in browser views, cookie/profile stores, custom URL schemes,
//! and offscreen Mermaid/KaTeX/PDF renderer.

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use tao::event_loop::EventLoopProxy;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2, ICoreWebView2Controller,
    ICoreWebView2Cookie, ICoreWebView2CustomSchemeRegistration, ICoreWebView2Deferral,
    ICoreWebView2Environment, ICoreWebView2EnvironmentOptions,
    ICoreWebView2HttpHeadersCollectionIterator, ICoreWebView2Profile2, ICoreWebView2_13,
    ICoreWebView2_2, ICoreWebView2_3, ICoreWebView2_7, ICoreWebView2_8,
    COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_PROFILE, COREWEBVIEW2_BROWSING_DATA_KINDS_COOKIES,
    COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG, COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW,
    COREWEBVIEW2_PREFERRED_COLOR_SCHEME_AUTO, COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK,
    COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
};
use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler, CapturePreviewCompletedHandler,
    ClearBrowsingDataCompletedHandler, CoreWebView2CustomSchemeRegistration,
    CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, DocumentTitleChangedEventHandler,
    ExecuteScriptCompletedHandler, GetCookiesCompletedHandler, HistoryChangedEventHandler,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, PrintToPdfCompletedHandler, SourceChangedEventHandler,
    WebMessageReceivedEventHandler, WebResourceRequestedEventHandler,
};
use windows::core::{Interface, BOOL, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, SetWindowRgn, HRGN, RGN_DIFF,
};
use windows::Win32::System::Com::IStream;
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, MoveWindow, RegisterClassW, ShowWindow,
    SW_HIDE, SW_SHOWNOACTIVATE, WINDOW_EX_STYLE, WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN,
    WS_CLIPSIBLINGS, WS_POPUP,
};

use super::reporter::{Answers, Reporter};
use crate::backend::Backend;
use crate::windows::Windows;
use crate::UserEvent;

const CHILD_CLASS: &str = "GuguGagaGuestHost";
const OFFSCREEN_CLASS: &str = "GuguGagaOffscreenHost";

pub struct Guests {
    backend: Backend,
    proxy: EventLoopProxy<UserEvent>,
    _background: bool,
    answers: Rc<Answers>,
    all: HashMap<u32, Rc<Guest>>,
    proxies: HashMap<String, String>,
    renderer: Renderer,
}

struct PlacedRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    visible: bool,
    holes: Vec<Value>,
}

struct Guest {
    window: u32,
    store: String,
    hwnd: Cell<isize>,
    env: RefCell<Option<ICoreWebView2Environment>>,
    controller: RefCell<Option<ICoreWebView2Controller>>,
    webview: RefCell<Option<ICoreWebView2>>,
    ready: Cell<bool>,
    pending_ops: RefCell<Vec<(String, Value, Option<u64>)>>,
    zoom: Cell<f64>,
    scale: Cell<f64>,
    placed: RefCell<PlacedRect>,
    _reporter: Reporter,
}

impl Drop for Guest {
    fn drop(&mut self) {
        if let Some(ctrl) = self.controller.borrow_mut().take() {
            // SAFETY: closing WebView2 controller on UI STA thread.
            let _ = unsafe { ctrl.Close() };
        }
        self.webview.borrow_mut().take();
        let h = self.hwnd.replace(0);
        if h != 0 {
            // SAFETY: destroying owned Win32 child host window.
            let _ = unsafe { DestroyWindow(HWND(h as *mut _)) };
        }
    }
}

impl Guests {
    pub fn new(backend: Backend, proxy: EventLoopProxy<UserEvent>, background: bool) -> Self {
        ensure_window_classes();
        Self {
            backend,
            proxy,
            _background: background,
            answers: Rc::default(),
            all: HashMap::new(),
            proxies: HashMap::new(),
            renderer: Renderer::default(),
        }
    }

    pub fn handle(&mut self, op: &str, message: &Value, windows: &Windows) -> Option<Value> {
        if op.starts_with("render.") {
            return self
                .renderer
                .handle(op, message, &self.backend, &self.proxy);
        }
        if op == "guest.answer" {
            self.answers
                .answer(message["answer"].as_u64()?, &message["value"]);
            return Some(Value::Null);
        }
        if op.starts_with("store.") {
            return self.handle_store(op, message);
        }
        if op == "guest.shown" {
            return Some(self.shown_in(message["win"].as_u64()? as u32));
        }
        let id = message["guest"].as_u64()? as u32;
        match op {
            "guest.create" => return Some(json!(self.create(id, message, windows).is_some())),
            "guest.destroy" => {
                self.answers.close(id);
                self.all.remove(&id);
                return Some(Value::Null);
            }
            _ => {}
        }
        let guest = self.all.get(&id)?.clone();
        let reply = message["id"].as_u64();
        let later = matches!(
            op,
            "guest.run" | "guest.find" | "guest.snapshot" | "guest.pdf"
        );
        if !guest.ready.get() {
            if matches!(
                op,
                "guest.load"
                    | "guest.zoom"
                    | "guest.user-agent"
                    | "guest.mute"
                    | "guest.appearance"
                    | "guest.run"
                    | "guest.find"
                    | "guest.snapshot"
                    | "guest.pdf"
            ) {
                guest
                    .pending_ops
                    .borrow_mut()
                    .push((op.to_owned(), message.clone(), reply));
                return (!later).then_some(Value::Null);
            }
            return Some(Value::Null);
        }
        self.dispatch_guest_op(&guest, op, message, reply);
        (!later).then_some(Value::Null)
    }

    fn dispatch_guest_op(&self, guest: &Rc<Guest>, op: &str, message: &Value, reply: Option<u64>) {
        let Some(wv) = guest.webview.borrow().clone() else {
            if let Some(id) = reply {
                let _ = self.proxy.send_event(UserEvent::Reply(id, Value::Null));
            }
            return;
        };
        let ctrl = guest.controller.borrow().clone();
        // SAFETY: all WebView2 COM calls run on the UI STA thread.
        unsafe {
            match op {
                "guest.load" => {
                    if let Some(url) = message["url"].as_str() {
                        let _ = wv.Navigate(&HSTRING::from(url));
                    }
                }
                "guest.reload" => {
                    let _ = wv.Reload();
                }
                "guest.stop" => {
                    let _ = wv.Stop();
                }
                "guest.trust" => {}
                "guest.go" => {
                    let offset = message["offset"].as_i64().unwrap_or(0);
                    if offset < 0 {
                        for _ in 0..(-offset) {
                            let _ = wv.GoBack();
                        }
                    } else if offset > 0 {
                        for _ in 0..offset {
                            let _ = wv.GoForward();
                        }
                    }
                }
                "guest.zoom" => {
                    let factor = message["factor"].as_f64().unwrap_or(1.0);
                    guest.zoom.set(factor);
                    if let Some(c) = &ctrl {
                        let _ = c.SetZoomFactor(factor * guest.scale.get());
                    }
                }
                "guest.user-agent" => {
                    if let Ok(settings) = wv.Settings() {
                        if let Ok(s2) =
                            settings.cast::<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings2>()
                        {
                            let ua = message["agent"].as_str().unwrap_or_default();
                            let _ = s2.SetUserAgent(&HSTRING::from(ua));
                        }
                    }
                }
                "guest.mute" => {
                    if let Ok(wv8) = wv.cast::<ICoreWebView2_8>() {
                        let _ = wv8.SetIsMuted(message["on"].as_bool().unwrap_or(false));
                    }
                }
                "guest.appearance" => {
                    if let Ok(wv13) = wv.cast::<ICoreWebView2_13>() {
                        if let Ok(profile) = wv13.Profile() {
                            let scheme = match message["dark"].as_bool() {
                                Some(true) => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK,
                                Some(false) => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT,
                                None => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_AUTO,
                            };
                            let _ = profile.SetPreferredColorScheme(scheme);
                        }
                    }
                }
                "guest.devtools" => {
                    if message["on"] == json!(true) {
                        let _ = wv.OpenDevToolsWindow();
                    }
                }
                "guest.focus" => {
                    if let Some(c) = &ctrl {
                        let _ = c.MoveFocus(
                            webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC,
                        );
                    }
                }
                "guest.mouse" => {
                    dispatch_cdp_mouse(&wv, message);
                }
                "guest.run" => {
                    if let Some(id) = reply {
                        run_async_js(&wv, message, id, self.proxy.clone());
                    }
                }
                "guest.find" => {
                    if let Some(id) = reply {
                        let text =
                            serde_json::to_string(message["text"].as_str().unwrap_or_default())
                                .unwrap_or_else(|_| "\"\"".into());
                        let case = message["matchCase"] == json!(true);
                        let back = message["forward"] == json!(false);
                        let js = format!("window.find({text}, {case}, {back}, true)");
                        let proxy = self.proxy.clone();
                        let handler =
                            ExecuteScriptCompletedHandler::create(Box::new(move |_hr, res| {
                                let found = res.trim() == "true";
                                let _ = proxy.send_event(UserEvent::Reply(id, json!(found)));
                                Ok(())
                            }));
                        let _ = wv.ExecuteScript(&HSTRING::from(js.as_str()), &handler);
                    }
                }
                "guest.snapshot" => {
                    if let Some(id) = reply {
                        capture_guest_snapshot(&wv, message, id, self.proxy.clone());
                    }
                }
                "guest.pdf" => {
                    if let Some(id) = reply {
                        capture_guest_pdf(&wv, id, self.proxy.clone(), false, None);
                    }
                }
                "guest.print" => {
                    let _ = wv.ExecuteScript(&HSTRING::from("window.print()"), None);
                }
                "guest.start-download" => {
                    if let Some(url) = message["url"].as_str() {
                        let _ = wv.Navigate(&HSTRING::from(url));
                    }
                }
                _ => {}
            }
        }
    }

    fn create(&mut self, id: u32, message: &Value, windows: &Windows) -> Option<()> {
        let window_id = message["win"].as_u64()? as u32;
        let parent_hwnd = windows.hwnd(&message["win"])?;
        let child_hwnd = create_child_hwnd(parent_hwnd)?;
        let store = message["store"].as_str().unwrap_or("default").to_owned();
        let reporter = Reporter::new(self.backend.clone(), self.answers.clone(), id);
        let zoom = message["zoom"].as_f64().unwrap_or(1.0);
        let guest = Rc::new(Guest {
            window: window_id,
            store: store.clone(),
            hwnd: Cell::new(child_hwnd),
            env: RefCell::new(None),
            controller: RefCell::new(None),
            webview: RefCell::new(None),
            ready: Cell::new(false),
            pending_ops: RefCell::new(Vec::new()),
            zoom: Cell::new(zoom),
            scale: Cell::new(1.0),
            placed: RefCell::new(PlacedRect {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 0.0,
                visible: false,
                holes: Vec::new(),
            }),
            _reporter: reporter.clone(),
        });
        self.all.insert(id, Rc::clone(&guest));

        let schemes: Vec<String> = message["schemes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        let scripts: Vec<String> = message["scripts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s["code"].as_str().map(str::to_owned))
            .collect();
        let user_agent = message["agent"].as_str().map(str::to_owned);
        let proxy_arg = self.proxies.get(&store).cloned();
        let data_dir = self.profile_dir(&store);
        let _ = std::fs::create_dir_all(&data_dir);

        let options = build_env_options(&schemes, proxy_arg.as_deref());
        let guest_env = Rc::clone(&guest);
        let proxy = self.proxy.clone();
        let reporter_env = reporter;

        let env_handler =
            CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |hr, env_opt| {
                if hr.is_err() {
                    return Ok(());
                }
                let Some(env) = env_opt else {
                    return Ok(());
                };
                *guest_env.env.borrow_mut() = Some(env.clone());
                let h = guest_env.hwnd.get();
                if h == 0 {
                    return Ok(());
                }
                let guest_ctrl = Rc::clone(&guest_env);
                let env_for_ctrl = env.clone();
                let schemes_ctrl = schemes.clone();
                let scripts_ctrl = scripts.clone();
                let ua_ctrl = user_agent.clone();
                let proxy_ctrl = proxy.clone();
                let rep_ctrl = reporter_env.clone();

                let ctrl_handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                    move |hr, ctrl_opt| {
                        if hr.is_err() {
                            return Ok(());
                        }
                        let Some(ctrl) = ctrl_opt else {
                            return Ok(());
                        };
                        if guest_ctrl.hwnd.get() == 0 {
                            // SAFETY: Guest was destroyed before controller creation completed.
                            let _ = unsafe { ctrl.Close() };
                            return Ok(());
                        }
                        // SAFETY: configuring WebView2 on the UI STA thread.
                        let Ok(wv) = (unsafe { ctrl.CoreWebView2() }) else {
                            return Ok(());
                        };
                        setup_guest_webview(
                            &guest_ctrl,
                            &env_for_ctrl,
                            &ctrl,
                            &wv,
                            GuestConfig {
                                schemes: &schemes_ctrl,
                                scripts: &scripts_ctrl,
                                user_agent: ua_ctrl.as_deref(),
                            },
                            rep_ctrl.clone(),
                        );
                        *guest_ctrl.controller.borrow_mut() = Some(ctrl);
                        *guest_ctrl.webview.borrow_mut() = Some(wv);
                        guest_ctrl.ready.set(true);
                        // Apply current placement rect & flush queued ops.
                        sync_guest_bounds(&guest_ctrl);
                        let queued: Vec<_> =
                            guest_ctrl.pending_ops.borrow_mut().drain(..).collect();
                        for (op, msg, rep_id) in queued {
                            apply_queued_op(&guest_ctrl, &op, &msg, rep_id, &proxy_ctrl);
                        }
                        Ok(())
                    },
                ));
                // SAFETY: `h` is a live child HWND on the UI thread.
                let _ =
                    unsafe { env.CreateCoreWebView2Controller(HWND(h as *mut _), &ctrl_handler) };
                Ok(())
            }));

        let data_wide = HSTRING::from(data_dir.to_string_lossy().as_ref());
        // SAFETY: `options` implements `ICoreWebView2EnvironmentOptions` and `env_handler` is COM-owned.
        let _ = unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                PCWSTR(data_wide.as_ptr()),
                &options,
                &env_handler,
            )
        };
        Some(())
    }

    fn profile_dir(&self, store: &str) -> PathBuf {
        let key = crate::platform::sha256_hex(store.as_bytes());
        let short = &key[..16];
        if store.starts_with("persist:") {
            self.backend.data.join("browser-profiles").join(short)
        } else {
            std::env::temp_dir()
                .join("gugugaga-browser-ephemeral")
                .join(format!("{}-{short}", std::process::id()))
        }
    }

    pub fn place(&self, window: u32, place: &Value) {
        let Some(id) = place["guest"].as_u64().map(|v| v as u32) else {
            return;
        };
        let Some(guest) = self.all.get(&id).filter(|g| g.window == window) else {
            return;
        };
        let visible = place["visible"] == json!(true);
        let x = place["x"].as_f64().unwrap_or(0.0);
        let y = place["y"].as_f64().unwrap_or(0.0);
        let width = place["width"].as_f64().unwrap_or(0.0);
        let height = place["height"].as_f64().unwrap_or(0.0);
        let scale = place["scale"].as_f64().unwrap_or(1.0);
        let zoom = place["zoom"].as_f64().unwrap_or(1.0);
        let holes = place["holes"].as_array().cloned().unwrap_or_default();

        {
            let mut p = guest.placed.borrow_mut();
            p.x = x;
            p.y = y;
            p.width = width;
            p.height = height;
            p.visible = visible;
            p.holes = holes;
        }
        let h = guest.hwnd.get();
        if h == 0 {
            return;
        }
        // SAFETY: querying window DPI for physical pixel positioning.
        let dpi_raw = unsafe { GetDpiForWindow(HWND(h as *mut _)) };
        let dpi = if dpi_raw > 0 {
            f64::from(dpi_raw) / 96.0
        } else {
            1.0
        };
        let px_x = (x * dpi * zoom).round() as i32;
        let px_y = (y * dpi * zoom).round() as i32;
        let px_w = (width * dpi * zoom).round().max(1.0) as i32;
        let px_h = (height * dpi * zoom).round().max(1.0) as i32;

        // SAFETY: positioning and clipping our child HWND on the UI thread.
        unsafe {
            let hwnd = HWND(h as *mut _);
            if !visible || width <= 0.0 || height <= 0.0 {
                let _ = ShowWindow(hwnd, SW_HIDE);
                if let Some(ctrl) = guest.controller.borrow().as_ref() {
                    let _ = ctrl.SetIsVisible(false);
                }
                return;
            }
            let _ = MoveWindow(hwnd, px_x, px_y, px_w, px_h, true);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            apply_window_holes(hwnd, px_w, px_h, &guest.placed.borrow().holes, dpi * zoom);
        }
        if guest.scale.replace(scale) != scale {
            if let Some(ctrl) = guest.controller.borrow().as_ref() {
                // SAFETY: updating WebView2 zoom on UI thread.
                let _ = unsafe { ctrl.SetZoomFactor(guest.zoom.get() * scale) };
            }
        }
        sync_guest_bounds(guest);
    }

    fn shown_in(&self, window: u32) -> Value {
        let mut out = Vec::new();
        for (id, guest) in &self.all {
            if guest.window != window {
                continue;
            }
            let p = guest.placed.borrow();
            if !p.visible || p.width <= 0.0 || p.height <= 0.0 {
                continue;
            }
            out.push(json!({
                "guest": id,
                "x": p.x,
                "y": p.y,
                "width": p.width,
                "height": p.height,
                "holes": p.holes,
                "shade": Value::Null,
            }));
        }
        Value::Array(out)
    }

    fn handle_store(&mut self, op: &str, message: &Value) -> Option<Value> {
        let store = message["store"].as_str().unwrap_or_default().to_owned();
        if op == "store.proxy" {
            let kind = message["kind"].as_str();
            let address = message["address"].as_str();
            if let (Some(k), Some(addr)) = (kind, address) {
                let scheme = if k.starts_with("SOCKS") {
                    "socks5"
                } else {
                    "http"
                };
                self.proxies
                    .insert(store, format!("--proxy-server={scheme}://{addr}"));
            } else {
                self.proxies.remove(&store);
            }
            return Some(Value::Null);
        }
        let id = message["id"].as_u64().unwrap_or(0);
        // Find any live WebView2 belonging to this store (or any guest as fallback).
        let wv = self
            .all
            .values()
            .find(|g| g.store == store && g.webview.borrow().is_some())
            .and_then(|g| g.webview.borrow().clone());
        let Some(wv) = wv else {
            let default = match op {
                "store.cookies" => json!([]),
                _ => json!(true),
            };
            let _ = self.proxy.send_event(UserEvent::Reply(id, default));
            return None;
        };
        let proxy = self.proxy.clone();
        // SAFETY: cookie manager and profile APIs are invoked on the UI STA thread.
        unsafe {
            match op {
                "store.cookies" => {
                    let Ok(wv2) = wv.cast::<ICoreWebView2_2>() else {
                        let _ = proxy.send_event(UserEvent::Reply(id, json!([])));
                        return None;
                    };
                    let Ok(cm) = wv2.CookieManager() else {
                        let _ = proxy.send_event(UserEvent::Reply(id, json!([])));
                        return None;
                    };
                    let handler = GetCookiesCompletedHandler::create(Box::new(move |_hr, list| {
                        let mut out = Vec::new();
                        if let Some(list) = list {
                            let mut count = 0u32;
                            let _ = list.Count(&raw mut count);
                            for i in 0..count {
                                if let Ok(c) = list.GetValueAtIndex(i) {
                                    out.push(cookie_to_json(&c));
                                }
                            }
                        }
                        let _ = proxy.send_event(UserEvent::Reply(id, Value::Array(out)));
                        Ok(())
                    }));
                    let _ = cm.GetCookies(PCWSTR::null(), &handler);
                }
                "store.set-cookie" => {
                    let ok = (|| -> Option<()> {
                        let wv2 = wv.cast::<ICoreWebView2_2>().ok()?;
                        let cm = wv2.CookieManager().ok()?;
                        let c = &message["cookie"];
                        let name = HSTRING::from(c["name"].as_str()?);
                        let value = HSTRING::from(c["value"].as_str().unwrap_or_default());
                        let domain = HSTRING::from(c["domain"].as_str()?);
                        let path = HSTRING::from(c["path"].as_str().unwrap_or("/"));
                        let cookie = cm.CreateCookie(&name, &value, &domain, &path).ok()?;
                        if c["secure"] == true {
                            let _ = cookie.SetIsSecure(true);
                        }
                        if c["httpOnly"] == true {
                            let _ = cookie.SetIsHttpOnly(true);
                        }
                        if let Some(exp) = c["expirationDate"].as_f64() {
                            let _ = cookie.SetExpires(exp);
                        }
                        cm.AddOrUpdateCookie(&cookie).ok()?;
                        Some(())
                    })()
                    .is_some();
                    let _ = proxy.send_event(UserEvent::Reply(id, json!(ok)));
                }
                "store.delete-cookie" => {
                    let ok = (|| -> Option<()> {
                        let wv2 = wv.cast::<ICoreWebView2_2>().ok()?;
                        let cm = wv2.CookieManager().ok()?;
                        let c = &message["cookie"];
                        let name = HSTRING::from(c["name"].as_str()?);
                        let domain = HSTRING::from(c["domain"].as_str()?);
                        let path = HSTRING::from(c["path"].as_str().unwrap_or("/"));
                        cm.DeleteCookiesWithDomainAndPath(&name, &domain, &path)
                            .ok()?;
                        Some(())
                    })()
                    .is_some();
                    let _ = proxy.send_event(UserEvent::Reply(id, json!(ok)));
                }
                "store.clear" => {
                    let only_cookies = message["kinds"].as_array().is_some_and(|arr| {
                        !arr.is_empty()
                            && arr.iter().all(|k| {
                                matches!(k.as_str(), Some("WKWebsiteDataTypeCookies" | "cookies"))
                            })
                    });
                    let kinds = if only_cookies {
                        COREWEBVIEW2_BROWSING_DATA_KINDS_COOKIES
                    } else {
                        COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_PROFILE
                    };
                    if let Ok(wv13) = wv.cast::<ICoreWebView2_13>() {
                        if let Ok(profile) = wv13.Profile() {
                            if let Ok(p2) = profile.cast::<ICoreWebView2Profile2>() {
                                let handler = ClearBrowsingDataCompletedHandler::create(Box::new(
                                    move |_hr| {
                                        let _ = proxy.send_event(UserEvent::Reply(id, json!(true)));
                                        Ok(())
                                    },
                                ));
                                let _ = p2.ClearBrowsingData(kinds, &handler);
                                return None;
                            }
                        }
                    }
                    let _ = proxy.send_event(UserEvent::Reply(id, json!(true)));
                }
                _ => {
                    let _ = proxy.send_event(UserEvent::Reply(id, Value::Null));
                }
            }
        }
        None
    }
}

fn apply_queued_op(
    guest: &Rc<Guest>,
    op: &str,
    message: &Value,
    reply: Option<u64>,
    proxy: &EventLoopProxy<UserEvent>,
) {
    let Some(wv) = guest.webview.borrow().clone() else {
        if let Some(id) = reply {
            let _ = proxy.send_event(UserEvent::Reply(id, Value::Null));
        }
        return;
    };
    let ctrl = guest.controller.borrow().clone();
    // SAFETY: UI STA thread WebView2 invocation.
    unsafe {
        match op {
            "guest.load" => {
                if let Some(url) = message["url"].as_str() {
                    let _ = wv.Navigate(&HSTRING::from(url));
                }
            }
            "guest.zoom" => {
                let factor = message["factor"].as_f64().unwrap_or(1.0);
                guest.zoom.set(factor);
                if let Some(c) = &ctrl {
                    let _ = c.SetZoomFactor(factor * guest.scale.get());
                }
            }
            "guest.mute" => {
                if let Ok(wv8) = wv.cast::<ICoreWebView2_8>() {
                    let _ = wv8.SetIsMuted(message["on"].as_bool().unwrap_or(false));
                }
            }
            "guest.appearance" => {
                if let Ok(wv13) = wv.cast::<ICoreWebView2_13>() {
                    if let Ok(profile) = wv13.Profile() {
                        let scheme = match message["dark"].as_bool() {
                            Some(true) => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK,
                            Some(false) => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT,
                            None => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_AUTO,
                        };
                        let _ = profile.SetPreferredColorScheme(scheme);
                    }
                }
            }
            "guest.run" => {
                if let Some(id) = reply {
                    run_async_js(&wv, message, id, proxy.clone());
                }
            }
            "guest.snapshot" => {
                if let Some(id) = reply {
                    capture_guest_snapshot(&wv, message, id, proxy.clone());
                }
            }
            "guest.pdf" => {
                if let Some(id) = reply {
                    capture_guest_pdf(&wv, id, proxy.clone(), false, None);
                }
            }
            _ => {
                if let Some(id) = reply {
                    let _ = proxy.send_event(UserEvent::Reply(id, Value::Null));
                }
            }
        }
    }
}

struct GuestConfig<'a> {
    schemes: &'a [String],
    scripts: &'a [String],
    user_agent: Option<&'a str>,
}

fn setup_guest_webview(
    guest: &Rc<Guest>,
    env: &ICoreWebView2Environment,
    ctrl: &ICoreWebView2Controller,
    wv: &ICoreWebView2,
    config: GuestConfig<'_>,
    reporter: Reporter,
) {
    let GuestConfig {
        schemes,
        scripts,
        user_agent,
    } = config;
    // SAFETY: configuring guest WebView2 callbacks and settings on UI STA thread.
    unsafe {
        let _ = ctrl.SetZoomFactor(guest.zoom.get() * guest.scale.get());
        if let Ok(settings) = wv.Settings() {
            let _ = settings.SetAreDefaultContextMenusEnabled(true);
            let _ = settings.SetAreDevToolsEnabled(true);
            let _ = settings.SetIsStatusBarEnabled(false);
            if let Some(ua) = user_agent {
                if let Ok(s2) = settings.cast::<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings2>() {
                    let _ = s2.SetUserAgent(&HSTRING::from(ua));
                }
            }
        }
        // Inject document-start bridge and guest scripts.
        for code in scripts {
            let _ = wv.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(code.as_str()), None);
        }

        // Custom URL schemes -> `reporter.ask("scheme", ...)`
        if !schemes.is_empty() {
            for scheme in schemes {
                let pattern = format!("{scheme}://*");
                let _ = wv.AddWebResourceRequestedFilter(
                    &HSTRING::from(pattern.as_str()),
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                );
            }
            let rep_scheme = reporter.clone();
            let env_scheme = env.clone();
            let mut token = 0i64;
            let _ = wv.add_WebResourceRequested(
                &WebResourceRequestedEventHandler::create(Box::new(move |_wv, args| {
                    let Some(args) = args else { return Ok(()) };
                    let Ok(req) = args.Request() else {
                        return Ok(());
                    };
                    let url = take_pwstr(|p| req.Uri(p));
                    let method = take_pwstr(|p| req.Method(p));
                    let mut headers = serde_json::Map::new();
                    if let Ok(hdrs) = req.Headers() {
                        if let Ok(iter) = hdrs.GetIterator() {
                            read_headers_iter(&iter, &mut headers);
                        }
                    }
                    let Ok(deferral) = args.GetDeferral() else {
                        return Ok(());
                    };
                    let env_ans = env_scheme.clone();
                    rep_scheme.ask(
                        "scheme",
                        json!({
                            "url": url,
                            "method": method,
                            "headers": headers,
                            "body": Value::Null,
                        }),
                        json!({ "status": 500 }),
                        move |answer| {
                            complete_scheme_response(&env_ans, &args, &deferral, answer);
                        },
                    );
                    Ok(())
                })),
                &raw mut token,
            );
        }

        // WebMessage from guest bridge script
        let rep_msg = reporter.clone();
        let mut msg_tok = 0i64;
        let _ = wv.add_WebMessageReceived(
            &WebMessageReceivedEventHandler::create(Box::new(move |_wv, args| {
                if let Some(args) = args {
                    let raw = take_pwstr(|p| args.WebMessageAsJson(p));
                    if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                        rep_msg.tell("message", val);
                    }
                }
                Ok(())
            })),
            &raw mut msg_tok,
        );

        // Navigation events
        let rep_nav_start = reporter.clone();
        let mut tok1 = 0i64;
        let _ = wv.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_wv, args| {
                if let Some(args) = args {
                    let url = take_pwstr(|p| args.Uri(p));
                    rep_nav_start.tell("loading", json!({ "loading": true, "url": url }));
                }
                Ok(())
            })),
            &raw mut tok1,
        );

        let rep_nav_done = reporter.clone();
        let mut tok2 = 0i64;
        let _ = wv.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |wv_opt, args| {
                let url = wv_opt
                    .as_ref()
                    .map(|w| take_pwstr(|p| w.Source(p)))
                    .unwrap_or_default();
                let title = wv_opt
                    .as_ref()
                    .map(|w| take_pwstr(|p| w.DocumentTitle(p)))
                    .unwrap_or_default();
                let mut can_back = BOOL(0);
                let mut can_fwd = BOOL(0);
                if let Some(w) = &wv_opt {
                    let _ = w.CanGoBack(&raw mut can_back);
                    let _ = w.CanGoForward(&raw mut can_fwd);
                }
                let ok = args
                    .as_ref()
                    .and_then(|a| {
                        let mut s = BOOL(0);
                        a.IsSuccess(&raw mut s).ok()?;
                        Some(s.as_bool())
                    })
                    .unwrap_or(true);
                rep_nav_done.tell(
                    "navigated",
                    json!({
                        "url": url,
                        "title": title,
                        "canGoBack": can_back.as_bool(),
                        "canGoForward": can_fwd.as_bool(),
                        "ok": ok,
                    }),
                );
                rep_nav_done.tell("loading", json!({ "loading": false, "url": url }));
                Ok(())
            })),
            &raw mut tok2,
        );

        let rep_src = reporter.clone();
        let mut tok3 = 0i64;
        let _ = wv.add_SourceChanged(
            &SourceChangedEventHandler::create(Box::new(move |wv_opt, _args| {
                if let Some(w) = wv_opt {
                    let url = take_pwstr(|p| w.Source(p));
                    rep_src.tell("url", json!(url));
                }
                Ok(())
            })),
            &raw mut tok3,
        );

        let rep_title = reporter.clone();
        let mut tok4 = 0i64;
        let _ = wv.add_DocumentTitleChanged(
            &DocumentTitleChangedEventHandler::create(Box::new(move |wv_opt, _args| {
                if let Some(w) = wv_opt {
                    let title = take_pwstr(|p| w.DocumentTitle(p));
                    rep_title.tell("title", json!(title));
                }
                Ok(())
            })),
            &raw mut tok4,
        );

        let rep_hist = reporter.clone();
        let mut tok5 = 0i64;
        let _ = wv.add_HistoryChanged(
            &HistoryChangedEventHandler::create(Box::new(move |wv_opt, _args| {
                if let Some(w) = wv_opt {
                    let mut back = BOOL(0);
                    let mut fwd = BOOL(0);
                    let _ = w.CanGoBack(&raw mut back);
                    let _ = w.CanGoForward(&raw mut fwd);
                    rep_hist.tell(
                        "history",
                        json!({ "canGoBack": back.as_bool(), "canGoForward": fwd.as_bool() }),
                    );
                }
                Ok(())
            })),
            &raw mut tok5,
        );

        let rep_new_win = reporter;
        let mut tok6 = 0i64;
        let _ = wv.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(move |_wv, args| {
                if let Some(args) = args {
                    let url = take_pwstr(|p| args.Uri(p));
                    let _ = args.SetHandled(true);
                    if !url.is_empty() {
                        rep_new_win.tell("new-window", json!({ "url": url }));
                    }
                }
                Ok(())
            })),
            &raw mut tok6,
        );
    }
}

unsafe fn read_headers_iter(
    iter: &ICoreWebView2HttpHeadersCollectionIterator,
    out: &mut serde_json::Map<String, Value>,
) {
    let mut has = BOOL(0);
    while iter.HasCurrentHeader(&raw mut has).is_ok() && has.as_bool() {
        let mut k = PWSTR::null();
        let mut v = PWSTR::null();
        if iter.GetCurrentHeader(&raw mut k, &raw mut v).is_ok() {
            let ks = pwstr_to_string(k);
            let vs = pwstr_to_string(v);
            if !ks.is_empty() {
                out.insert(ks, json!(vs));
            }
        }
        let mut moved = BOOL(0);
        if iter.MoveNext(&raw mut moved).is_err() || !moved.as_bool() {
            break;
        }
    }
}

fn complete_scheme_response(
    env: &ICoreWebView2Environment,
    args: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2WebResourceRequestedEventArgs,
    deferral: &ICoreWebView2Deferral,
    answer: &Value,
) {
    let status = answer["status"].as_i64().unwrap_or(500) as i32;
    let body = STANDARD
        .decode(answer["body"].as_str().unwrap_or_default())
        .unwrap_or_default();
    let mut hdr_lines = String::new();
    for (k, v) in answer["headers"].as_object().into_iter().flatten() {
        if let Some(vs) = v.as_str() {
            hdr_lines.push_str(k);
            hdr_lines.push_str(": ");
            hdr_lines.push_str(vs);
            hdr_lines.push_str("\r\n");
        }
    }
    let reason = match status {
        200 => "OK",
        206 => "Partial Content",
        304 => "Not Modified",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Error",
    };
    if let Some(stream) = bytes_to_istream(&body) {
        // SAFETY: creating WebView2 response from our COM stream on UI thread.
        unsafe {
            if let Ok(resp) = env.CreateWebResourceResponse(
                &stream,
                status,
                &HSTRING::from(reason),
                &HSTRING::from(hdr_lines.as_str()),
            ) {
                let _ = args.SetResponse(&resp);
            }
        }
    }
    // SAFETY: completing the deferral obtained in `WebResourceRequested`.
    unsafe {
        let _ = deferral.Complete();
    }
}

fn bytes_to_istream(bytes: &[u8]) -> Option<IStream> {
    // SAFETY: allocating movable HGLOBAL memory and wrapping it in an auto-freeing COM IStream.
    unsafe {
        let hglobal = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)).ok()?;
        let ptr = GlobalLock(hglobal);
        if ptr.is_null() {
            return None;
        }
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
        }
        let _ = GlobalUnlock(hglobal);
        let stream = CreateStreamOnHGlobal(hglobal, true).ok()?;
        if bytes.is_empty() {
            let _ = stream.SetSize(0);
        }
        Some(stream)
    }
}

fn sync_guest_bounds(guest: &Guest) {
    let h = guest.hwnd.get();
    if h == 0 {
        return;
    }
    let Some(ctrl) = guest.controller.borrow().clone() else {
        return;
    };
    let mut rc = RECT::default();
    // SAFETY: querying client rect of child HWND and updating WebView2 bounds.
    unsafe {
        let _ =
            windows::Win32::UI::WindowsAndMessaging::GetClientRect(HWND(h as *mut _), &raw mut rc);
        let _ = ctrl.SetBounds(rc);
        let _ = ctrl.SetIsVisible(guest.placed.borrow().visible);
    }
}

unsafe fn apply_window_holes(hwnd: HWND, width: i32, height: i32, holes: &[Value], scale: f64) {
    if holes.is_empty() {
        let _ = SetWindowRgn(hwnd, None, true);
        return;
    }
    let base: HRGN = CreateRectRgn(0, 0, width, height);
    if base.is_invalid() {
        return;
    }
    for hole in holes {
        let hx = (hole["x"].as_f64().unwrap_or(0.0) * scale).round() as i32;
        let hy = (hole["y"].as_f64().unwrap_or(0.0) * scale).round() as i32;
        let hw = (hole["width"].as_f64().unwrap_or(0.0) * scale).round() as i32;
        let hh = (hole["height"].as_f64().unwrap_or(0.0) * scale).round() as i32;
        let r = (hole["radius"].as_f64().unwrap_or(0.0) * scale * 2.0).round() as i32;
        let cut = if r > 0 {
            CreateRoundRectRgn(hx, hy, hx + hw, hy + hh, r, r)
        } else {
            CreateRectRgn(hx, hy, hx + hw, hy + hh)
        };
        if !cut.is_invalid() {
            let _ = CombineRgn(Some(base), Some(base), Some(cut), RGN_DIFF);
            let _ = DeleteObject(cut.into());
        }
    }
    // Windows owns `base` once `SetWindowRgn` succeeds.
    if SetWindowRgn(hwnd, Some(base), true) == 0 {
        let _ = DeleteObject(base.into());
    }
}

unsafe fn dispatch_cdp_mouse(wv: &ICoreWebView2, message: &Value) {
    let kind = match message["kind"].as_str().unwrap_or("move") {
        "down" => "mousePressed",
        "up" => "mouseReleased",
        "wheel" => "mouseWheel",
        _ => "mouseMoved",
    };
    let button = match message["button"].as_str().unwrap_or("left") {
        "right" => "right",
        "middle" => "middle",
        _ => "left",
    };
    let params = json!({
        "type": kind,
        "x": message["x"].as_f64().unwrap_or(0.0),
        "y": message["y"].as_f64().unwrap_or(0.0),
        "button": button,
        "clickCount": message["clicks"].as_i64().unwrap_or(1),
        "deltaX": message["deltaX"].as_f64().unwrap_or(0.0),
        "deltaY": message["deltaY"].as_f64().unwrap_or(0.0),
    });
    let _ = wv.CallDevToolsProtocolMethod(
        &HSTRING::from("Input.dispatchMouseEvent"),
        &HSTRING::from(params.to_string().as_str()),
        None,
    );
}

unsafe fn run_async_js(
    wv: &ICoreWebView2,
    message: &Value,
    id: u64,
    proxy: EventLoopProxy<UserEvent>,
) {
    let code = message["code"].as_str().unwrap_or_default();
    let wrapped = format!("(async () => {{ {code} }})()");
    let params = json!({
        "expression": wrapped,
        "awaitPromise": true,
        "returnByValue": true,
    });
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |hr, raw| {
        let reply = if hr.is_err() {
            json!({ "error": format!("CDP error: {hr:?}") })
        } else if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if let Some(ex) = v.get("exceptionDetails") {
                let msg = ex["exception"]["description"]
                    .as_str()
                    .or_else(|| ex["text"].as_str())
                    .unwrap_or("JavaScript error");
                json!({ "error": msg })
            } else {
                let val = &v["result"]["value"];
                let text = match val {
                    Value::String(s) => Some(s.clone()),
                    Value::Null => None,
                    other => Some(other.to_string()),
                };
                json!({ "value": text })
            }
        } else {
            json!({ "value": Value::Null })
        };
        let _ = proxy.send_event(UserEvent::Reply(id, reply));
        Ok(())
    }));
    let _ = wv.CallDevToolsProtocolMethod(
        &HSTRING::from("Runtime.evaluate"),
        &HSTRING::from(params.to_string().as_str()),
        &handler,
    );
}

unsafe fn capture_guest_snapshot(
    wv: &ICoreWebView2,
    message: &Value,
    id: u64,
    proxy: EventLoopProxy<UserEvent>,
) {
    if message["width"].is_number() {
        let params = json!({
            "format": "png",
            "clip": {
                "x": message["x"].as_f64().unwrap_or(0.0),
                "y": message["y"].as_f64().unwrap_or(0.0),
                "width": message["width"].as_f64().unwrap_or(100.0).max(1.0),
                "height": message["height"].as_f64().unwrap_or(100.0).max(1.0),
                "scale": 1.0,
            }
        });
        let handler =
            CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |_hr, raw| {
                let data = serde_json::from_str::<Value>(&raw)
                    .ok()
                    .and_then(|v| v["data"].as_str().map(str::to_owned));
                let _ = proxy.send_event(UserEvent::Reply(id, json!(data)));
                Ok(())
            }));
        let _ = wv.CallDevToolsProtocolMethod(
            &HSTRING::from("Page.captureScreenshot"),
            &HSTRING::from(params.to_string().as_str()),
            &handler,
        );
        return;
    }
    let Ok(stream) = CreateStreamOnHGlobal(Default::default(), true) else {
        let _ = proxy.send_event(UserEvent::Reply(id, Value::Null));
        return;
    };
    let stream_cb = stream.clone();
    let handler = CapturePreviewCompletedHandler::create(Box::new(move |hr| {
        let out = if hr.is_ok() {
            let bytes = read_hglobal_stream(&stream_cb);
            if bytes.is_empty() {
                Value::Null
            } else {
                json!(STANDARD.encode(bytes))
            }
        } else {
            Value::Null
        };
        let _ = proxy.send_event(UserEvent::Reply(id, out));
        Ok(())
    }));
    let _ = wv.CapturePreview(
        COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
        &stream,
        &handler,
    );
}

unsafe fn capture_guest_pdf(
    wv: &ICoreWebView2,
    id: u64,
    proxy: EventLoopProxy<UserEvent>,
    wrapped_result: bool,
    cleanup: Option<(Rc<RefCell<Option<ICoreWebView2Controller>>>, isize)>,
) {
    let finish_cleanup =
        |cleanup: &Option<(Rc<RefCell<Option<ICoreWebView2Controller>>>, isize)>| {
            if let Some((holder, hwnd)) = cleanup {
                if let Some(ctrl) = holder.borrow_mut().take() {
                    let _ = ctrl.Close();
                }
                if *hwnd != 0 {
                    let _ = DestroyWindow(HWND(*hwnd as *mut _));
                }
            }
        };
    let Ok(wv7) = wv.cast::<ICoreWebView2_7>() else {
        let reply = if wrapped_result {
            json!({ "ok": false, "error": "PrintToPdf unavailable" })
        } else {
            Value::Null
        };
        finish_cleanup(&cleanup);
        let _ = proxy.send_event(UserEvent::Reply(id, reply));
        return;
    };
    let tmp_pdf =
        std::env::temp_dir().join(format!("gugugaga-pdf-{}-{id}.pdf", std::process::id()));
    let tmp_path = tmp_pdf.clone();
    let handler = PrintToPdfCompletedHandler::create(Box::new(move |hr, ok| {
        let b64 = if hr.is_ok() && ok {
            std::fs::read(&tmp_path)
                .ok()
                .filter(|b| !b.is_empty())
                .map(|b| STANDARD.encode(b))
        } else {
            None
        };
        let _ = std::fs::remove_file(&tmp_path);
        let reply = if wrapped_result {
            match b64 {
                Some(pdf) => json!({ "ok": true, "pdf": pdf }),
                None => json!({ "ok": false, "error": "PDF export failed" }),
            }
        } else {
            json!(b64)
        };
        if let Some((holder, hwnd)) = &cleanup {
            if let Some(ctrl) = holder.borrow_mut().take() {
                // SAFETY: closing temporary PDF controller on UI STA thread.
                let _ = unsafe { ctrl.Close() };
            }
            if *hwnd != 0 {
                // SAFETY: destroying temporary offscreen PDF HWND.
                let _ = unsafe { DestroyWindow(HWND(*hwnd as *mut _)) };
            }
        }
        let _ = proxy.send_event(UserEvent::Reply(id, reply));
        Ok(())
    }));
    let _ = wv7.PrintToPdf(
        &HSTRING::from(tmp_pdf.to_string_lossy().as_ref()),
        None,
        &handler,
    );
}

fn read_hglobal_stream(stream: &IStream) -> Vec<u8> {
    // SAFETY: reading HGLOBAL backing `CreateStreamOnHGlobal`.
    unsafe {
        let Ok(hglobal) =
            windows::Win32::System::Com::StructuredStorage::GetHGlobalFromStream(stream)
        else {
            return Vec::new();
        };
        let size = GlobalSize(hglobal);
        if size == 0 {
            return Vec::new();
        }
        let ptr = GlobalLock(hglobal);
        if ptr.is_null() {
            return Vec::new();
        }
        let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), size).to_vec();
        let _ = GlobalUnlock(hglobal);
        bytes
    }
}

unsafe fn cookie_to_json(c: &ICoreWebView2Cookie) -> Value {
    let name = take_pwstr(|p| c.Name(p));
    let value = take_pwstr(|p| c.Value(p));
    let domain = take_pwstr(|p| c.Domain(p));
    let path = take_pwstr(|p| c.Path(p));
    let mut secure = BOOL(0);
    let mut http_only = BOOL(0);
    let mut session = BOOL(0);
    let mut expires = 0.0f64;
    let _ = c.IsSecure(&raw mut secure);
    let _ = c.IsHttpOnly(&raw mut http_only);
    let _ = c.IsSession(&raw mut session);
    let _ = c.Expires(&raw mut expires);
    json!({
        "name": name,
        "value": value,
        "domain": domain,
        "path": path,
        "secure": secure.as_bool(),
        "httpOnly": http_only.as_bool(),
        "session": session.as_bool(),
        "expirationDate": if session.as_bool() || expires <= 0.0 { Value::Null } else { json!(expires) },
        "sameSite": "lax",
    })
}

fn build_env_options(
    schemes: &[String],
    proxy_arg: Option<&str>,
) -> ICoreWebView2EnvironmentOptions {
    let opts = CoreWebView2EnvironmentOptions::default();
    // SAFETY: configuring `CoreWebView2EnvironmentOptions` prior to passing to COM.
    unsafe {
        if let Some(arg) = proxy_arg {
            opts.set_additional_browser_arguments(arg.to_owned());
        }
        if !schemes.is_empty() {
            let mut regs: Vec<Option<ICoreWebView2CustomSchemeRegistration>> = Vec::new();
            for s in schemes {
                let reg = CoreWebView2CustomSchemeRegistration::new(s.clone());
                reg.set_treat_as_secure(true);
                reg.set_has_authority_component(true);
                reg.set_allowed_origins(vec!["*".into()]);
                let iface: ICoreWebView2CustomSchemeRegistration = reg.into();
                regs.push(Some(iface));
            }
            opts.set_scheme_registrations(regs);
        }
    }
    opts.into()
}

fn take_pwstr(f: impl FnOnce(*mut PWSTR) -> windows::core::Result<()>) -> String {
    let mut ptr = PWSTR::null();
    if f(&raw mut ptr).is_ok() {
        pwstr_to_string(ptr)
    } else {
        String::new()
    }
}

fn pwstr_to_string(ptr: PWSTR) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: `ptr` is a COM-allocated NUL-terminated UTF-16 string freed via `CoTaskMemFree`.
    unsafe {
        let s = ptr.to_string().unwrap_or_default();
        windows::Win32::System::Com::CoTaskMemFree(Some(ptr.0.cast()));
        s
    }
}

// ---- Offscreen Mermaid / KaTeX / PDF Renderer ----

#[derive(Default)]
struct Renderer {
    diagram: Option<Rc<DiagramHost>>,
}

struct DiagramJob {
    id: u64,
    payload: Value,
}

struct DiagramHost {
    hwnd: Cell<isize>,
    _controller: RefCell<Option<ICoreWebView2Controller>>,
    webview: RefCell<Option<ICoreWebView2>>,
    loaded: Cell<bool>,
    busy: Cell<bool>,
    queue: RefCell<VecDeque<DiagramJob>>,
}

impl Drop for DiagramHost {
    fn drop(&mut self) {
        if let Some(ctrl) = self._controller.borrow_mut().take() {
            // SAFETY: closing offscreen WebView2 controller.
            let _ = unsafe { ctrl.Close() };
        }
        let h = self.hwnd.replace(0);
        if h != 0 {
            // SAFETY: destroying offscreen Win32 popup HWND.
            let _ = unsafe { DestroyWindow(HWND(h as *mut _)) };
        }
    }
}

impl Renderer {
    fn handle(
        &mut self,
        op: &str,
        message: &Value,
        backend: &Backend,
        proxy: &EventLoopProxy<UserEvent>,
    ) -> Option<Value> {
        let id = message["id"].as_u64()?;
        match op {
            "render.diagram" => {
                self.render_diagram(id, message, backend, proxy.clone());
                None
            }
            "render.pdf" => {
                self.render_pdf(id, message, backend, proxy.clone());
                None
            }
            _ => Some(Value::Null),
        }
    }

    fn ensure_diagram_host(
        &mut self,
        backend: &Backend,
        proxy: EventLoopProxy<UserEvent>,
    ) -> Option<Rc<DiagramHost>> {
        if let Some(h) = &self.diagram {
            return Some(Rc::clone(h));
        }
        let vendor = vendor_dir();
        if !vendor.join("render.html").exists() {
            return None;
        }
        let hwnd = create_offscreen_hwnd(960, 2400)?;
        let host = Rc::new(DiagramHost {
            hwnd: Cell::new(hwnd),
            _controller: RefCell::new(None),
            webview: RefCell::new(None),
            loaded: Cell::new(false),
            busy: Cell::new(false),
            queue: RefCell::new(VecDeque::new()),
        });
        self.diagram = Some(Rc::clone(&host));

        let data_dir = backend.data.join("webview2-render");
        let _ = std::fs::create_dir_all(&data_dir);
        let data_wide = HSTRING::from(data_dir.to_string_lossy().as_ref());
        let host_cb = Rc::clone(&host);

        let env_handler =
            CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |hr, env_opt| {
                let (Ok(()), Some(env)) = (hr, env_opt) else {
                    return Ok(());
                };
                let h = host_cb.hwnd.get();
                if h == 0 {
                    return Ok(());
                }
                let host_ctrl = Rc::clone(&host_cb);
                let vendor_ctrl = vendor.clone();
                let proxy_ctrl = proxy.clone();
                let ctrl_handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                    move |hr, ctrl_opt| {
                        let (Ok(()), Some(ctrl)) = (hr, ctrl_opt) else {
                            return Ok(());
                        };
                        // SAFETY: configuring offscreen WebView2 on UI STA thread.
                        unsafe {
                            let _ = ctrl.SetBounds(RECT {
                                left: 0,
                                top: 0,
                                right: 960,
                                bottom: 2400,
                            });
                            let _ = ctrl.SetIsVisible(true);
                            let Ok(wv) = ctrl.CoreWebView2() else {
                                return Ok(());
                            };
                            if let Ok(wv3) = wv.cast::<ICoreWebView2_3>() {
                                let _ = wv3.SetVirtualHostNameToFolderMapping(
                                    &HSTRING::from("gugugaga-vendor.localhost"),
                                    &HSTRING::from(vendor_ctrl.to_string_lossy().as_ref()),
                                    COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW,
                                );
                            }
                            let host_nav = Rc::clone(&host_ctrl);
                            let proxy_nav = proxy_ctrl.clone();
                            let mut tok = 0i64;
                            let _ = wv.add_NavigationCompleted(
                                &NavigationCompletedEventHandler::create(Box::new(
                                    move |_w, _args| {
                                        host_nav.loaded.set(true);
                                        drain_diagram_queue(&host_nav, &proxy_nav);
                                        Ok(())
                                    },
                                )),
                                &raw mut tok,
                            );
                            *host_ctrl._controller.borrow_mut() = Some(ctrl);
                            *host_ctrl.webview.borrow_mut() = Some(wv.clone());
                            let _ = wv.Navigate(&HSTRING::from(
                                "https://gugugaga-vendor.localhost/render.html",
                            ));
                        }
                        Ok(())
                    },
                ));
                // SAFETY: `h` is a valid offscreen HWND.
                let _ =
                    unsafe { env.CreateCoreWebView2Controller(HWND(h as *mut _), &ctrl_handler) };
                Ok(())
            }));
        // SAFETY: creating WebView2 environment for offscreen renderer.
        let _ = unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                PCWSTR(data_wide.as_ptr()),
                None,
                &env_handler,
            )
        };
        Some(host)
    }

    fn render_diagram(
        &mut self,
        id: u64,
        message: &Value,
        backend: &Backend,
        proxy: EventLoopProxy<UserEvent>,
    ) {
        let Some(host) = self.ensure_diagram_host(backend, proxy.clone()) else {
            let _ = proxy.send_event(UserEvent::Reply(
                id,
                json!({ "ok": false, "error": "Diagram renderer assets missing" }),
            ));
            return;
        };
        host.queue.borrow_mut().push_back(DiagramJob {
            id,
            payload: message.clone(),
        });
        drain_diagram_queue(&host, &proxy);
    }

    fn render_pdf(
        &mut self,
        id: u64,
        message: &Value,
        backend: &Backend,
        proxy: EventLoopProxy<UserEvent>,
    ) {
        let body_html = message["bodyHtml"].as_str().map(str::to_owned);
        let raw_html = message["html"].as_str().map(str::to_owned);
        let title = message["title"].as_str().unwrap_or("Document").to_owned();
        let vendor = vendor_dir();
        if body_html.is_some() && !vendor.join("pdf.html").exists() {
            let _ = proxy.send_event(UserEvent::Reply(
                id,
                json!({ "ok": false, "error": "PDF renderer assets missing" }),
            ));
            return;
        }
        let Some(hwnd) = create_offscreen_hwnd(794, 1123) else {
            let _ = proxy.send_event(UserEvent::Reply(
                id,
                json!({ "ok": false, "error": "Window unavailable for PDF export" }),
            ));
            return;
        };
        let data_dir = backend.data.join("webview2-render");
        let _ = std::fs::create_dir_all(&data_dir);
        let data_wide = HSTRING::from(data_dir.to_string_lossy().as_ref());

        let env_handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
            move |hr, env_opt| {
                let (Ok(()), Some(env)) = (hr, env_opt) else {
                    let _ = proxy.send_event(UserEvent::Reply(
                        id,
                        json!({ "ok": false, "error": "WebView2 unavailable for PDF export" }),
                    ));
                    return Ok(());
                };
                let proxy_ctrl = proxy.clone();
                let vendor_ctrl = vendor.clone();
                let body_ctrl = body_html.clone();
                let raw_ctrl = raw_html.clone();
                let title_ctrl = title.clone();
                let ctrl_handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                    move |hr, ctrl_opt| {
                        let (Ok(()), Some(ctrl)) = (hr, ctrl_opt) else {
                            let _ = proxy_ctrl.send_event(UserEvent::Reply(
                                id,
                                json!({ "ok": false, "error": "WebView2 controller failed" }),
                            ));
                            return Ok(());
                        };
                        let holder: Rc<RefCell<Option<ICoreWebView2Controller>>> =
                            Rc::new(RefCell::new(Some(ctrl.clone())));
                        // SAFETY: driving temporary offscreen WebView2 for PDF generation.
                        unsafe {
                            let _ = ctrl.SetBounds(RECT {
                                left: 0,
                                top: 0,
                                right: 794,
                                bottom: 1123,
                            });
                            let _ = ctrl.SetIsVisible(true);
                            let Ok(wv) = ctrl.CoreWebView2() else {
                                return Ok(());
                            };
                            if let Ok(wv3) = wv.cast::<ICoreWebView2_3>() {
                                let _ = wv3.SetVirtualHostNameToFolderMapping(
                                    &HSTRING::from("gugugaga-vendor.localhost"),
                                    &HSTRING::from(vendor_ctrl.to_string_lossy().as_ref()),
                                    COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW,
                                );
                            }
                            let fired = Rc::new(Cell::new(false));
                            let wv_nav = wv.clone();
                            let holder_nav = Rc::clone(&holder);
                            let proxy_nav = proxy_ctrl.clone();
                            let body_nav = body_ctrl.clone();
                            let title_nav = title_ctrl.clone();
                            let mut tok = 0i64;
                            let _ = wv.add_NavigationCompleted(
                                &NavigationCompletedEventHandler::create(Box::new(
                                    move |_w, _args| {
                                        if fired.replace(true) {
                                            return Ok(());
                                        }
                                        let code = if let Some(body) = &body_nav {
                                            let payload = json!({
                                                "title": title_nav,
                                                "bodyHtml": body,
                                            });
                                            let arg = serde_json::to_string(&payload.to_string())
                                                .unwrap_or_else(|_| "\"{}\"".into());
                                            format!("(async () => await window.__renderPdf({arg}))()")
                                        } else {
                                            "(async () => { if (document.fonts && document.fonts.ready) await document.fonts.ready; await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))); return 'ok'; })()".to_owned()
                                        };
                                        let params = json!({
                                            "expression": code,
                                            "awaitPromise": true,
                                            "returnByValue": true,
                                        });
                                        let wv_pdf = wv_nav.clone();
                                        let holder_done = Rc::clone(&holder_nav);
                                        let proxy_done = proxy_nav.clone();
                                        let eval_cb = CallDevToolsProtocolMethodCompletedHandler::create(
                                            Box::new(move |_hr, _res| {
                                                capture_guest_pdf(
                                                    &wv_pdf,
                                                    id,
                                                    proxy_done.clone(),
                                                    true,
                                                    Some((Rc::clone(&holder_done), hwnd)),
                                                );
                                                Ok(())
                                            }),
                                        );
                                        let _ = wv_nav.CallDevToolsProtocolMethod(
                                            &HSTRING::from("Runtime.evaluate"),
                                            &HSTRING::from(params.to_string().as_str()),
                                            &eval_cb,
                                        );
                                        Ok(())
                                    },
                                )),
                                &raw mut tok,
                            );
                            if body_ctrl.is_some() {
                                let _ = wv.Navigate(&HSTRING::from(
                                    "https://gugugaga-vendor.localhost/pdf.html",
                                ));
                            } else {
                                let _ = wv.NavigateToString(&HSTRING::from(
                                    raw_ctrl.as_deref().unwrap_or_default(),
                                ));
                            }
                        }
                        Ok(())
                    },
                ));
                // SAFETY: `hwnd` is a valid offscreen Win32 popup HWND.
                let _ = unsafe {
                    env.CreateCoreWebView2Controller(HWND(hwnd as *mut _), &ctrl_handler)
                };
                Ok(())
            },
        ));
        // SAFETY: initializing WebView2 environment for PDF export.
        let _ = unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                PCWSTR(data_wide.as_ptr()),
                None,
                &env_handler,
            )
        };
    }
}

fn drain_diagram_queue(host: &Rc<DiagramHost>, proxy: &EventLoopProxy<UserEvent>) {
    if !host.loaded.get() || host.busy.get() {
        return;
    }
    let Some(job) = host.queue.borrow_mut().pop_front() else {
        return;
    };
    let Some(wv) = host.webview.borrow().clone() else {
        return;
    };
    host.busy.set(true);
    let arg = serde_json::to_string(&job.payload.to_string()).unwrap_or_else(|_| "\"{}\"".into());
    let expr = format!("(async () => await window.__renderDiagram({arg}))()");
    let params = json!({
        "expression": expr,
        "awaitPromise": true,
        "returnByValue": true,
    });
    let host_cb = Rc::clone(host);
    let wv_cb = wv.clone();
    let proxy_cb = proxy.clone();
    let id = job.id;

    let eval_cb = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |hr, raw| {
        let parsed: Result<Value, String> = if hr.is_err() {
            Err(format!("Diagram evaluate failed: {hr:?}"))
        } else {
            serde_json::from_str::<Value>(&raw)
                .ok()
                .and_then(|v| v["result"]["value"].as_str().map(str::to_owned))
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .ok_or_else(|| "Empty diagram render result".into())
        };
        let meta = match parsed {
            Ok(v) if v["ok"] == true => v,
            Ok(v) => {
                let msg = v["error"].as_str().unwrap_or("Diagram render failed");
                let _ =
                    proxy_cb.send_event(UserEvent::Reply(id, json!({ "ok": false, "error": msg })));
                host_cb.busy.set(false);
                drain_diagram_queue(&host_cb, &proxy_cb);
                return Ok(());
            }
            Err(msg) => {
                let _ =
                    proxy_cb.send_event(UserEvent::Reply(id, json!({ "ok": false, "error": msg })));
                host_cb.busy.set(false);
                drain_diagram_queue(&host_cb, &proxy_cb);
                return Ok(());
            }
        };
        let width = meta["width"].as_f64().unwrap_or(240.0).max(16.0);
        let height = meta["height"].as_f64().unwrap_or(80.0).max(16.0);
        let snap_params = json!({
            "format": "png",
            "clip": { "x": 0.0, "y": 0.0, "width": width, "height": height, "scale": 2.0 },
        });
        let host_next = Rc::clone(&host_cb);
        let proxy_next = proxy_cb.clone();
        let snap_cb =
            CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |_hr, snap_raw| {
                let data = serde_json::from_str::<Value>(&snap_raw)
                    .ok()
                    .and_then(|v| v["data"].as_str().map(str::to_owned));
                let reply = match data {
                    Some(png) => {
                        json!({ "ok": true, "png": png, "width": width, "height": height })
                    }
                    None => json!({ "ok": false, "error": "Snapshot returned empty image" }),
                };
                let _ = proxy_next.send_event(UserEvent::Reply(id, reply));
                host_next.busy.set(false);
                drain_diagram_queue(&host_next, &proxy_next);
                Ok(())
            }));
        // SAFETY: invoking CDP screenshot on UI STA thread.
        unsafe {
            let _ = wv_cb.CallDevToolsProtocolMethod(
                &HSTRING::from("Page.captureScreenshot"),
                &HSTRING::from(snap_params.to_string().as_str()),
                &snap_cb,
            );
        }
        Ok(())
    }));
    // SAFETY: invoking CDP Runtime.evaluate on UI STA thread.
    unsafe {
        let _ = wv.CallDevToolsProtocolMethod(
            &HSTRING::from("Runtime.evaluate"),
            &HSTRING::from(params.to_string().as_str()),
            &eval_cb,
        );
    }
}

fn vendor_dir() -> PathBuf {
    let raw = crate::host::host_root().join("vendor");
    gugugaga_kit::win::normalize_dir(&raw)
}

fn ensure_window_classes() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        unsafe extern "system" fn wnd_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        // SAFETY: registering lightweight Win32 host window classes once per process.
        unsafe {
            let Ok(hinst) = GetModuleHandleW(None) else {
                return;
            };
            for name in [CHILD_CLASS, OFFSCREEN_CLASS] {
                let wide = HSTRING::from(name);
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(wnd_proc),
                    hInstance: hinst.into(),
                    lpszClassName: PCWSTR(wide.as_ptr()),
                    ..Default::default()
                };
                let _ = RegisterClassW(&wc);
            }
        }
    });
}

fn create_child_hwnd(parent: isize) -> Option<isize> {
    // SAFETY: creating a hidden child Win32 window under the main window's HWND.
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        let class_name = HSTRING::from(CHILD_CLASS);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_name.as_ptr()),
            PCWSTR::null(),
            WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
            0,
            0,
            1,
            1,
            Some(HWND(parent as *mut _)),
            None,
            Some(hinst.into()),
            None,
        )
        .ok()?;
        Some(hwnd.0 as isize)
    }
}

fn create_offscreen_hwnd(width: i32, height: i32) -> Option<isize> {
    // SAFETY: creating a hidden offscreen Win32 popup window for headless rendering.
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        let class_name = HSTRING::from(OFFSCREEN_CLASS);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_name.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            -4000,
            -4000,
            width,
            height,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .ok()?;
        Some(hwnd.0 as isize)
    }
}
