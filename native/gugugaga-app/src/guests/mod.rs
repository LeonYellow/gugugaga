//! Web pages inside the interface, one native view for each `<webview>` element.
//!
//! The view lies above the interface. Where the interface draws over a page, such as with a menu,
//! its own script reports the area and the view leaves it open.

#[cfg(target_os = "macos")]
mod delegate;
#[cfg(target_os = "macos")]
mod keys;
#[cfg(target_os = "macos")]
mod mouse;
#[cfg(target_os = "macos")]
mod render;
mod reporter;
#[cfg(target_os = "macos")]
mod scheme;
#[cfg(target_os = "macos")]
mod store;
#[cfg(target_os = "macos")]
mod view;
#[cfg(windows)]
mod win;

#[cfg(windows)]
pub use win::Guests;

#[cfg(target_os = "macos")]
mod mac {
    use super::{delegate, mouse, render, reporter, scheme, store, view};
    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool, ProtocolObject};
    use objc2::{msg_send, sel, MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
        NSAutoresizingMaskOptions, NSColor, NSImage, NSPrintInfo, NSWindowOrderingMode,
    };
    use objc2_foundation::{
        NSData, NSError, NSMutableURLRequest, NSNumber, NSPoint, NSRect, NSSize, NSString,
        NSURLRequest, NSURL,
    };
    use objc2_web_kit::{
        WKContentWorld, WKDownload, WKFindConfiguration, WKFindResult, WKSnapshotConfiguration,
        WKUserContentController, WKUserScript, WKUserScriptInjectionTime, WKWebView,
        WKWebViewConfiguration,
    };
    use serde_json::{json, Value};
    use std::cell::Cell;
    use std::collections::HashMap;
    use std::ptr::NonNull;
    use std::rc::Rc;
    use tao::event_loop::EventLoopProxy;

    use crate::backend::Backend;
    use crate::windows::{keep_drawing, png, Windows};
    use crate::UserEvent;
    use delegate::{Delegate, Trusted};
    use reporter::{Answers, Reporter};
    use view::{Holder, Hole, PageView};

    /// Our scripts share a page's document but none of its objects.
    const OWN_WORLD: &str = "gugugaga";
    /// The name our scripts post messages under.
    const MESSAGES: &str = "gugugaga";

    pub struct Guests {
        backend: Backend,
        proxy: EventLoopProxy<UserEvent>,
        background: bool,
        answers: Rc<Answers>,
        stores: store::Stores,
        trusted: Trusted,
        all: HashMap<u32, Guest>,
        renderer: render::Renderer,
    }

    struct Guest {
        window: u32,
        holder: Retained<Holder>,
        view: Retained<PageView>,
        delegate: Retained<Delegate>,
        /// How large the user wants the page, and how much smaller all of it is shown.
        zoom: Cell<f64>,
        scale: Cell<f64>,
    }

    impl Guest {
        fn show_zoomed(&self) {
            // SAFETY: called on the main thread, as for every view.
            unsafe { self.view.setPageZoom(self.zoom.get() * self.scale.get()) };
        }
    }

    impl Drop for Guest {
        fn drop(&mut self) {
            self.delegate.leave(&self.view);
            self.holder.removeFromSuperview();
        }
    }

    impl Guests {
        pub fn new(backend: Backend, proxy: EventLoopProxy<UserEvent>, background: bool) -> Self {
            Self {
                backend,
                proxy,
                background,
                answers: Rc::default(),
                stores: store::Stores::default(),
                trusted: Trusted::default(),
                all: HashMap::new(),
                renderer: render::Renderer::default(),
            }
        }

        pub fn handle(&mut self, op: &str, message: &Value, windows: &Windows) -> Option<Value> {
            let main = MainThreadMarker::new()?;
            if op.starts_with("render.") {
                return self.renderer.handle(
                    op,
                    message,
                    windows,
                    &self.proxy,
                    self.background,
                    main,
                );
            }
            if op == "guest.answer" {
                self.answers
                    .answer(message["answer"].as_u64()?, &message["value"]);
                return Some(Value::Null);
            }
            if op.starts_with("store.") {
                return self.stores.handle(op, message, main, &self.proxy);
            }
            if op == "guest.shown" {
                return Some(self.shown_in(message["win"].as_u64()? as u32));
            }
            let id = message["guest"].as_u64()? as u32;
            match op {
                "guest.create" => {
                    return Some(json!(self.create(id, message, windows, main).is_some()))
                }
                "guest.destroy" => {
                    self.answers.close(id);
                    self.all.remove(&id);
                    return Some(Value::Null);
                }
                _ => {}
            }
            let guest = self.all.get(&id)?;
            let view = &*guest.view;
            let reply = message["id"].as_u64();
            // SAFETY: every call is on the main thread, with arguments of the types WebKit asks for.
            unsafe {
                match op {
                    "guest.load" => {
                        let url =
                            NSURL::URLWithString(&NSString::from_str(message["url"].as_str()?))?;
                        let request = NSMutableURLRequest::requestWithURL(&url);
                        if let Some(referrer) = message["referrer"].as_str() {
                            request.setValue_forHTTPHeaderField(
                                Some(&NSString::from_str(referrer)),
                                &NSString::from_str("Referer"),
                            );
                        }
                        guest.delegate.expect(message["url"].as_str()?);
                        if url.isFileURL() {
                            // What a page on this computer needs lies beside it.
                            let folder = url.URLByDeletingLastPathComponent();
                            let folder = folder.unwrap_or_else(|| url.clone());
                            view.loadFileURL_allowingReadAccessToURL(&url, &folder);
                        } else {
                            view.loadRequest(&request);
                        }
                    }
                    "guest.reload" => {
                        if message["fresh"] == json!(true) {
                            view.reloadFromOrigin();
                        } else {
                            view.reload();
                        }
                    }
                    "guest.stop" => view.stopLoading(),
                    "guest.trust" => {
                        let url =
                            NSURL::URLWithString(&NSString::from_str(message["url"].as_str()?))?;
                        let port = url.port().map_or(443, |it| it.as_isize());
                        guest.delegate.trust(&url.host()?.to_string(), port);
                    }
                    "guest.go" => {
                        let offset = message["offset"].as_i64().unwrap_or(0) as isize;
                        if let Some(item) = view.backForwardList().itemAtIndex(offset) {
                            view.goToBackForwardListItem(&item);
                        }
                    }
                    "guest.zoom" => {
                        guest.zoom.set(message["factor"].as_f64().unwrap_or(1.0));
                        guest.show_zoomed();
                    }
                    "guest.user-agent" => {
                        let agent = message["agent"].as_str().map(NSString::from_str);
                        view.setCustomUserAgent(agent.as_deref());
                    }
                    "guest.mute" => mute(view, message["on"].as_bool().unwrap_or(false)),
                    "guest.mouse" => mouse::send(view, message),
                    "guest.appearance" => {
                        let name = message["dark"].as_bool().map(|dark| {
                            if dark {
                                NSAppearanceNameDarkAqua
                            } else {
                                NSAppearanceNameAqua
                            }
                        });
                        let appearance = name.and_then(NSAppearance::appearanceNamed);
                        view.setAppearance(appearance.as_deref());
                    }
                    "guest.devtools" => devtools(view, message["on"] == json!(true)),
                    "guest.start-download" => {
                        let url =
                            NSURL::URLWithString(&NSString::from_str(message["url"].as_str()?))?;
                        let delegate = guest.delegate.clone();
                        let started = RcBlock::new(move |download: NonNull<WKDownload>| {
                            delegate.follow_download(download.as_ref());
                        });
                        view.startDownloadUsingRequest_completionHandler(
                            &NSURLRequest::requestWithURL(&url),
                            &started,
                        );
                    }
                    "guest.focus" => {
                        if !self.background {
                            if let Some(window) = view.window() {
                                window.makeFirstResponder(Some(view));
                            }
                        }
                    }
                    "guest.run" => self.run(guest, message, reply?, main),
                    "guest.find" => self.find(view, message, reply?, main),
                    "guest.snapshot" => self.snapshot(view, message, reply?, main),
                    "guest.pdf" => self.pdf(view, reply?),
                    "guest.print" => {
                        let print =
                            view.printOperationWithPrintInfo(&NSPrintInfo::sharedPrintInfo());
                        if let (Some(window), false) = (view.window(), self.background) {
                            print.runOperationModalForWindow_delegate_didRunSelector_contextInfo(
                                &window,
                                None,
                                None,
                                std::ptr::null_mut(),
                            );
                        }
                    }
                    "guest.download" => {
                        let download = guest.delegate.download(message["download"].as_u64()?);
                        if message["cancel"] == json!(true) {
                            if let Some(download) = &download {
                                download.cancel(None);
                            }
                        }
                        return Some(download.map_or(Value::Null, |download| {
                            let progress: Retained<objc2_foundation::NSProgress> =
                                msg_send![&*download, progress];
                            json!({
                                "received": progress.completedUnitCount(),
                                "total": progress.totalUnitCount(),
                            })
                        }));
                    }
                    _ => {
                        eprintln!("[app] unknown request {op}");
                        return Some(Value::Null);
                    }
                }
            }
            // These answer from a callback, later.
            let later = ["guest.run", "guest.find", "guest.snapshot", "guest.pdf"];
            (!later.contains(&op)).then_some(Value::Null)
        }

        fn create(
            &mut self,
            id: u32,
            message: &Value,
            windows: &Windows,
            main: MainThreadMarker,
        ) -> Option<()> {
            let window = message["win"].as_u64()? as u32;
            let parent = windows.ns_window(&message["win"])?.contentView()?;
            let reporter = Reporter::new(self.backend.clone(), self.answers.clone(), id);
            let store = message["store"].as_str().unwrap_or_default();
            let trust = (store, Rc::clone(&self.trusted));
            let delegate = Delegate::new(main, reporter.clone(), trust);
            // SAFETY: every call is on the main thread, and the configuration is not in use yet.
            let view = unsafe {
                let configuration = WKWebViewConfiguration::new(main);
                let store = self.stores.get(store, main);
                configuration.setWebsiteDataStore(&store);
                configuration.setApplicationNameForUserAgent(Some(&NSString::from_str(
                    "Version/26.0 Safari/605.1.15",
                )));
                let preferences = configuration.preferences();
                preferences.setElementFullscreenEnabled(true);
                // Tabs only open when somebody clicked.
                preferences.setJavaScriptCanOpenWindowsAutomatically(false);
                let scripts = configuration.userContentController();
                let own = own_world(main);
                scripts.addScriptMessageHandler_contentWorld_name(
                    ProtocolObject::from_ref(&*delegate),
                    &own,
                    &NSString::from_str(MESSAGES),
                );
                add_scripts(&scripts, &message["scripts"], main);
                let handler = scheme::Handler::new(main, reporter.clone());
                for name in strings(&message["schemes"]) {
                    configuration.setURLSchemeHandler_forURLScheme(
                        Some(ProtocolObject::from_ref(&*handler)),
                        &NSString::from_str(name),
                    );
                }
                let view = PageView::new(main, &configuration, reporter);
                view.setInspectable(true);
                view.setAllowsMagnification(true);
                view.setAllowsBackForwardNavigationGestures(true);
                if let Some(agent) = message["agent"].as_str() {
                    view.setCustomUserAgent(Some(&NSString::from_str(agent)));
                }
                view.setPageZoom(message["zoom"].as_f64().unwrap_or(1.0));
                if message["transparent"] == json!(true) {
                    view.setUnderPageBackgroundColor(Some(&NSColor::clearColor()));
                    let _: () = msg_send![&*view, setValue: &*NSNumber::new_bool(false),
                    forKey: &*NSString::from_str("drawsBackground")];
                }
                if self.background {
                    keep_drawing(&view);
                }
                view
            };
            let holder = Holder::new(main);
            holder.addSubview(&view);
            view.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            // Until the page has placed it.
            holder.setHidden(true);
            holder.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinYMargin);
            parent.addSubview_positioned_relativeTo(&holder, NSWindowOrderingMode::Above, None);
            delegate.follow(&view);
            self.all.insert(
                id,
                Guest {
                    window,
                    holder,
                    view,
                    delegate,
                    zoom: Cell::new(message["zoom"].as_f64().unwrap_or(1.0)),
                    scale: Cell::new(1.0),
                },
            );
            Some(())
        }

        /// Where the page put a view, as `{ guest, x, y, width, height, scale, visible, holes }`.
        pub fn place(&self, window: u32, place: &Value) {
            let guest = place["guest"]
                .as_u64()
                .and_then(|id| self.all.get(&(id as u32)));
            let Some(guest) = guest.filter(|guest| guest.window == window) else {
                return;
            };
            let shown = place["visible"] == json!(true);
            guest.holder.setHidden(!shown);
            if !shown {
                // It keeps its size, for agents that go on working in it.
                return;
            }
            // SAFETY: called on the main thread, as for every view.
            let Some(parent) = (unsafe { guest.holder.superview() }) else {
                return;
            };
            let rect = |value: &Value| {
                let number = |key: &str| value[key].as_f64().unwrap_or(0.0);
                NSRect::new(
                    NSPoint::new(number("x"), number("y")),
                    NSSize::new(number("width"), number("height")),
                )
            };
            let mut frame = rect(place);
            if !parent.isFlipped() {
                frame.origin.y = parent.bounds().size.height - frame.origin.y - frame.size.height;
            }
            guest.holder.setFrame(frame);
            // The interface around it may be shown larger. The page has as many points as the screen gives it.
            let zoom = place["zoom"].as_f64().unwrap_or(1.0);
            let own = NSSize::new(frame.size.width * zoom, frame.size.height * zoom);
            guest.holder.setBoundsSize(own);
            guest.view.setFrame(guest.holder.bounds());
            let scale = place["scale"].as_f64().unwrap_or(1.0);
            if guest.scale.replace(scale) != scale {
                guest.show_zoomed();
            }
            let holes: Vec<Hole> = place["holes"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|hole| {
                    let (at, size) = (rect(hole).origin, rect(hole).size);
                    Hole {
                        rect: NSRect::new(
                            NSPoint::new(at.x * zoom, at.y * zoom),
                            NSSize::new(size.width * zoom, size.height * zoom),
                        ),
                        radius: hole["radius"].as_f64().unwrap_or(0.0) * zoom,
                    }
                })
                .collect();
            guest.holder.leave_open(&holes);
            let shade = place["shade"].as_str().and_then(css_color);
            guest.holder.shade(shade.as_deref());
        }

        /// The visible pages of a window and where they are, for a picture of the whole.
        fn shown_in(&self, window: u32) -> Value {
            let shown = self
                .all
                .iter()
                .filter(|(_, guest)| guest.window == window && !guest.holder.isHidden());
            shown
                .map(|(id, guest)| {
                    // SAFETY: called on the main thread, as for every view.
                    let parent = unsafe { guest.holder.superview() };
                    let frame = guest.holder.frame();
                    // From the points of the page to the units of the interface around it.
                    let by = frame.size.width / guest.holder.bounds().size.width.max(1.0);
                    let y = match parent {
                        Some(parent) if parent.isFlipped() => frame.origin.y,
                        Some(parent) => {
                            parent.bounds().size.height - frame.origin.y - frame.size.height
                        }
                        None => 0.0,
                    };
                    let holes: Vec<Value> = guest
                        .holder
                        .holes()
                        .iter()
                        .map(|Hole { rect, radius }| {
                            json!({
                                "radius": radius * by,
                                "x": rect.origin.x * by,
                                "y": frame.size.height - (rect.origin.y + rect.size.height) * by,
                                "width": rect.size.width * by,
                                "height": rect.size.height * by,
                            })
                        })
                        .collect();
                    json!({
                        "guest": id,
                        "x": frame.origin.x,
                        "y": y,
                        "width": frame.size.width,
                        "height": frame.size.height,
                        "holes": holes,
                        "shade": guest.holder.darkness(),
                    })
                })
                .collect()
        }

        /// Runs the body of an async function, which returns a string.
        unsafe fn run(&self, guest: &Guest, message: &Value, id: u64, main: MainThreadMarker) {
            let proxy = self.proxy.clone();
            let done = RcBlock::new(move |value: *mut AnyObject, error: *mut NSError| {
                // SAFETY: WebKit passes null or objects that live for the length of this call.
                let (value, error) = unsafe { (value.as_ref(), error.as_ref()) };
                let text = value.and_then(|value| value.downcast_ref::<NSString>());
                let _ = proxy.send_event(UserEvent::Reply(
                    id,
                    match error {
                        Some(error) => json!({ "error": explain(error) }),
                        None => json!({ "value": text.map(|text| text.to_string()) }),
                    },
                ));
            });
            let world = if message["world"] == "page" {
                WKContentWorld::pageWorld(main)
            } else {
                own_world(main)
            };
            let frame = message["frame"]
                .as_str()
                .and_then(|name| guest.delegate.frame(name));
            guest
                .view
                .callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
                    &NSString::from_str(message["code"].as_str().unwrap_or_default()),
                    None,
                    frame.as_deref(),
                    &world,
                    Some(&done),
                );
        }

        unsafe fn find(&self, view: &WKWebView, message: &Value, id: u64, main: MainThreadMarker) {
            let options = WKFindConfiguration::new(main);
            options.setBackwards(message["forward"] == json!(false));
            options.setCaseSensitive(message["matchCase"] == json!(true));
            let proxy = self.proxy.clone();
            let done = RcBlock::new(move |result: NonNull<WKFindResult>| {
                // SAFETY: the result lives for the length of this call.
                let found = unsafe { result.as_ref().matchFound() };
                let _ = proxy.send_event(UserEvent::Reply(id, json!(found)));
            });
            view.findString_withConfiguration_completionHandler(
                &NSString::from_str(message["text"].as_str().unwrap_or_default()),
                Some(&options),
                &done,
            );
        }

        unsafe fn snapshot(
            &self,
            view: &WKWebView,
            message: &Value,
            id: u64,
            main: MainThreadMarker,
        ) {
            let options = WKSnapshotConfiguration::new(main);
            if message["width"].is_number() {
                let number = |key: &str| message[key].as_f64().unwrap_or(0.0);
                options.setRect(NSRect::new(
                    NSPoint::new(number("x"), number("y")),
                    NSSize::new(number("width"), number("height")),
                ));
            }
            let proxy = self.proxy.clone();
            let done = RcBlock::new(move |image: *mut NSImage, _error: *mut NSError| {
                // SAFETY: WebKit passes null or an image that lives for the length of this call.
                let value = png(unsafe { image.as_ref() });
                let _ = proxy.send_event(UserEvent::Reply(id, value));
            });
            view.takeSnapshotWithConfiguration_completionHandler(Some(&options), &done);
        }

        unsafe fn pdf(&self, view: &WKWebView, id: u64) {
            use base64::{engine::general_purpose::STANDARD, Engine};
            let proxy = self.proxy.clone();
            let done = RcBlock::new(move |data: *mut NSData, _error: *mut NSError| {
                // SAFETY: WebKit passes null or data that lives for the length of this call.
                let data = unsafe { data.as_ref() }.map(|data| STANDARD.encode(data.to_vec()));
                let _ = proxy.send_event(UserEvent::Reply(id, json!(data)));
            });
            view.createPDFWithConfiguration_completionHandler(None, &done);
        }
    }

    /// Reads what a page's computed styles give: `rgba(0, 0, 0, 0.5)` or `oklab(0 0 0 / 0.5)`, of which
    /// only how dark it is matters here.
    fn css_color(text: &str) -> Option<Retained<NSColor>> {
        let (kind, rest) = text.split_once('(')?;
        let numbers: Vec<f64> = rest
            .split(|it: char| !it.is_ascii_digit() && it != '.' && it != '-' && it != 'e')
            .filter_map(|part| part.parse().ok())
            .collect();
        let [first, second, third, alpha] = numbers[..] else {
            return None;
        };
        let (red, green, blue) = if kind.starts_with("rgb") {
            (first / 255.0, second / 255.0, third / 255.0)
        } else {
            (first, first, first)
        };
        Some(NSColor::colorWithSRGBRed_green_blue_alpha(
            red, green, blue, alpha,
        ))
    }

    fn own_world(main: MainThreadMarker) -> Retained<WKContentWorld> {
        // SAFETY: called on the main thread.
        unsafe { WKContentWorld::worldWithName(&NSString::from_str(OWN_WORLD), main) }
    }

    fn strings(value: &Value) -> impl Iterator<Item = &str> {
        value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
    }

    /// Scripts are `{ code, page, top }`: in the page's own world, and only in its top frame.
    fn add_scripts(controller: &WKUserContentController, scripts: &Value, main: MainThreadMarker) {
        for script in scripts.as_array().into_iter().flatten() {
            // SAFETY: called on the main thread, before the page exists.
            unsafe {
                let world = if script["page"] == json!(true) {
                    WKContentWorld::pageWorld(main)
                } else {
                    own_world(main)
                };
                let script =
                    WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
                        WKUserScript::alloc(main),
                        &NSString::from_str(script["code"].as_str().unwrap_or_default()),
                        WKUserScriptInjectionTime::AtDocumentStart,
                        script["top"] == json!(true),
                        &world,
                    );
                controller.addUserScript(&script);
            }
        }
    }

    /// The script's own message, which WebKit wraps in a general one.
    fn explain(error: &NSError) -> String {
        error
            .userInfo()
            .objectForKey(&NSString::from_str("WKJavaScriptExceptionMessage"))
            .and_then(|message| message.downcast::<NSString>().ok())
            .unwrap_or_else(|| error.localizedDescription())
            .to_string()
    }

    /// `_setPageMuted:` takes a set of flags, of which the first is the page's sound.
    fn mute(view: &WKWebView, on: bool) {
        // SAFETY: the view was asked whether it has the method, which takes one integer.
        unsafe {
            let known: Bool = msg_send![view, respondsToSelector: sel!(_setPageMuted:)];
            if known.as_bool() {
                let _: () = msg_send![view, _setPageMuted: usize::from(on)];
            }
        }
    }

    /// WebKit's inspector has no public way to open it.
    fn devtools(view: &WKWebView, on: bool) {
        // SAFETY: the view and its inspector were asked whether they have the methods, which take nothing.
        unsafe {
            let known: Bool = msg_send![view, respondsToSelector: sel!(_inspector)];
            if !known.as_bool() {
                return;
            }
            let inspector: Option<Retained<AnyObject>> = msg_send![view, _inspector];
            let Some(inspector) = inspector else {
                return;
            };
            if on {
                let _: () = msg_send![&*inspector, show];
            } else {
                let _: () = msg_send![&*inspector, close];
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub use mac::Guests;
