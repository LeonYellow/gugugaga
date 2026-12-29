//! Offscreen WebKit renderer for Mermaid diagrams, KaTeX display math, and Markdown-to-PDF export.

use base64::{engine::general_purpose::STANDARD, Engine};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{define_class, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSImage, NSWindowOrderingMode};
use objc2_foundation::{
    NSData, NSError, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL,
};
use objc2_web_kit::{
    WKContentWorld, WKNavigation, WKNavigationDelegate, WKSnapshotConfiguration, WKWebView,
    WKWebViewConfiguration,
};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use tao::event_loop::EventLoopProxy;

use crate::windows::{keep_drawing, png, Windows};
use crate::UserEvent;

fn vendor_dir() -> PathBuf {
    let raw = crate::host::host_root().join("vendor");
    std::fs::canonicalize(&raw).unwrap_or(raw)
}

#[derive(Default)]
pub struct Renderer {
    diagram: Option<DiagramHost>,
}

struct DiagramJob {
    id: u64,
    payload: Value,
}

struct DiagramHost {
    view: Retained<WKWebView>,
    _delegate: Retained<LoadDelegate>,
    loaded: Rc<Cell<bool>>,
    busy: Rc<Cell<bool>>,
    queue: Rc<RefCell<VecDeque<DiagramJob>>>,
}

type LoadDoneFn = Box<dyn Fn(Result<(), String>)>;

struct LoadIvars {
    on_done: RefCell<Option<LoadDoneFn>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and LoadIvars drops cleanly.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = LoadIvars]
    struct LoadDelegate;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for LoadDelegate {}

    // SAFETY: delegate callbacks are invoked on the main thread by WKWebView.
    unsafe impl WKNavigationDelegate for LoadDelegate {
        #[unsafe(method(webView:didFinishNavigation:))]
        fn finished(&self, _view: &WKWebView, _nav: Option<&WKNavigation>) {
            if let Some(cb) = self.ivars().on_done.borrow_mut().as_ref() {
                cb(Ok(()));
            }
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn failed(&self, _view: &WKWebView, _nav: Option<&WKNavigation>, err: &NSError) {
            if let Some(cb) = self.ivars().on_done.borrow_mut().as_ref() {
                cb(Err(err.localizedDescription().to_string()));
            }
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn failed_provisional(
            &self,
            _view: &WKWebView,
            _nav: Option<&WKNavigation>,
            err: &NSError,
        ) {
            if let Some(cb) = self.ivars().on_done.borrow_mut().as_ref() {
                cb(Err(err.localizedDescription().to_string()));
            }
        }
    }
);

impl LoadDelegate {
    fn new(main: MainThreadMarker, cb: impl Fn(Result<(), String>) + 'static) -> Retained<Self> {
        let this = Self::alloc(main).set_ivars(LoadIvars {
            on_done: RefCell::new(Some(Box::new(cb))),
        });
        // SAFETY: NSObject's designated initializer.
        unsafe { objc2::msg_send![super(this), init] }
    }
}

impl Drop for DiagramHost {
    fn drop(&mut self) {
        // SAFETY: called on the main thread while view is still valid.
        unsafe {
            self.view.setNavigationDelegate(None);
            self.view.removeFromSuperview();
        }
    }
}

impl Renderer {
    pub fn handle(
        &mut self,
        op: &str,
        message: &Value,
        windows: &Windows,
        proxy: &EventLoopProxy<UserEvent>,
        background: bool,
        main: MainThreadMarker,
    ) -> Option<Value> {
        let id = message["id"].as_u64()?;
        match op {
            "render.diagram" => {
                self.render_diagram(id, message, windows, proxy.clone(), background, main);
                None
            }
            "render.pdf" => {
                self.render_pdf(id, message, windows, proxy.clone(), background, main);
                None
            }
            _ => Some(Value::Null),
        }
    }

    fn ensure_diagram_host(
        &mut self,
        message: &Value,
        windows: &Windows,
        proxy: EventLoopProxy<UserEvent>,
        background: bool,
        main: MainThreadMarker,
    ) -> Option<&DiagramHost> {
        if self.diagram.is_some() {
            return self.diagram.as_ref();
        }
        let parent = windows.ns_window(&message["win"])?.contentView()?;
        let vendor = vendor_dir();
        let html = vendor.join("render.html");
        if !html.exists() {
            return None;
        }
        let loaded = Rc::new(Cell::new(false));
        let busy = Rc::new(Cell::new(false));
        let queue: Rc<RefCell<VecDeque<DiagramJob>>> = Rc::default();
        // SAFETY: creating and configuring an offscreen WKWebView on the main thread.
        let (view, delegate) = unsafe {
            let config = WKWebViewConfiguration::new(main);
            let frame = NSRect::new(NSPoint::new(-2400.0, -2400.0), NSSize::new(960.0, 2400.0));
            let view =
                WKWebView::initWithFrame_configuration(WKWebView::alloc(main), frame, &config);
            if background {
                keep_drawing(&view);
            }
            let view_for_cb = view.clone();
            let loaded_cb = Rc::clone(&loaded);
            let busy_cb = Rc::clone(&busy);
            let queue_cb = Rc::clone(&queue);
            let delegate = LoadDelegate::new(main, move |_result| {
                loaded_cb.set(true);
                drain_queue(&view_for_cb, &loaded_cb, &busy_cb, &queue_cb, &proxy, main);
            });
            view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            parent.addSubview_positioned_relativeTo(&view, NSWindowOrderingMode::Below, None);
            let file_url = NSURL::fileURLWithPath(&NSString::from_str(&html.to_string_lossy()));
            let dir_url = NSURL::fileURLWithPath(&NSString::from_str(&vendor.to_string_lossy()));
            view.loadFileURL_allowingReadAccessToURL(&file_url, &dir_url);
            (view, delegate)
        };
        self.diagram = Some(DiagramHost {
            view,
            _delegate: delegate,
            loaded,
            busy,
            queue,
        });
        self.diagram.as_ref()
    }

    fn render_diagram(
        &mut self,
        id: u64,
        message: &Value,
        windows: &Windows,
        proxy: EventLoopProxy<UserEvent>,
        background: bool,
        main: MainThreadMarker,
    ) {
        let Some(host) =
            self.ensure_diagram_host(message, windows, proxy.clone(), background, main)
        else {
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
        drain_queue(
            &host.view,
            &host.loaded,
            &host.busy,
            &host.queue,
            &proxy,
            main,
        );
    }

    fn render_pdf(
        &mut self,
        id: u64,
        message: &Value,
        windows: &Windows,
        proxy: EventLoopProxy<UserEvent>,
        background: bool,
        main: MainThreadMarker,
    ) {
        let Some(parent) = windows
            .ns_window(&message["win"])
            .and_then(|w| w.contentView())
        else {
            let _ = proxy.send_event(UserEvent::Reply(
                id,
                json!({ "ok": false, "error": "Window unavailable for PDF export" }),
            ));
            return;
        };
        let body_html = message["bodyHtml"].as_str().map(str::to_owned);
        let raw_html = message["html"].as_str().map(str::to_owned);
        let title = message["title"].as_str().unwrap_or("Document").to_owned();
        let vendor = vendor_dir();
        let pdf_file = vendor.join("pdf.html");
        if body_html.is_some() && !pdf_file.exists() {
            let _ = proxy.send_event(UserEvent::Reply(
                id,
                json!({ "ok": false, "error": "PDF renderer assets missing" }),
            ));
            return;
        }
        type PdfViewHolder = Rc<RefCell<Option<(Retained<WKWebView>, Retained<LoadDelegate>)>>>;
        // Retain temporary view + delegate inside the completion chain until PDF bytes arrive.
        let holder: PdfViewHolder = Rc::default();
        // SAFETY: creating and driving a temporary offscreen WKWebView on the main thread.
        unsafe {
            let config = WKWebViewConfiguration::new(main);
            let frame = NSRect::new(NSPoint::new(-2400.0, -2400.0), NSSize::new(794.0, 1123.0));
            let view =
                WKWebView::initWithFrame_configuration(WKWebView::alloc(main), frame, &config);
            if background {
                keep_drawing(&view);
            }
            let view_cb = view.clone();
            let holder_cb = Rc::clone(&holder);
            let fired = Rc::new(Cell::new(false));
            let body_for_cb = body_html.clone();
            let title_for_cb = title.clone();
            let delegate = LoadDelegate::new(main, move |loaded| {
                if fired.replace(true) {
                    return;
                }
                if let Err(msg) = loaded {
                    if let Some((v, _)) = holder_cb.borrow_mut().take() {
                        v.setNavigationDelegate(None);
                        v.removeFromSuperview();
                    }
                    let _ = proxy
                        .send_event(UserEvent::Reply(id, json!({ "ok": false, "error": msg })));
                    return;
                }
                let view_pdf = view_cb.clone();
                let holder_done = Rc::clone(&holder_cb);
                let proxy_done = proxy.clone();
                let code = if let Some(body) = &body_for_cb {
                    let payload = json!({ "title": title_for_cb, "bodyHtml": body });
                    let arg = serde_json::to_string(&payload.to_string())
                        .unwrap_or_else(|_| "\"{}\"".into());
                    format!("return await window.__renderPdf({arg});")
                } else {
                    "if (document.fonts && document.fonts.ready) { await document.fonts.ready; } \
                     await new Promise(function(r) { requestAnimationFrame(function() { requestAnimationFrame(r); }); }); \
                     return 'ok';"
                        .to_owned()
                };
                let after_layout = RcBlock::new(
                    move |_res: *mut objc2::runtime::AnyObject, err: *mut NSError| {
                        if let Some(err) = err.as_ref() {
                            if let Some((v, _)) = holder_done.borrow_mut().take() {
                                v.setNavigationDelegate(None);
                                v.removeFromSuperview();
                            }
                            let _ = proxy_done.send_event(UserEvent::Reply(
                                id,
                                json!({ "ok": false, "error": err.localizedDescription().to_string() }),
                            ));
                            return;
                        }
                        let holder_fin = Rc::clone(&holder_done);
                        let proxy_fin = proxy_done.clone();
                        let pdf_done = RcBlock::new(move |data: *mut NSData, err: *mut NSError| {
                            let answer = match data.as_ref() {
                                Some(bytes) => {
                                    json!({ "ok": true, "pdf": STANDARD.encode(bytes.to_vec()) })
                                }
                                None => {
                                    let msg = err
                                        .as_ref()
                                        .map(|e| e.localizedDescription().to_string())
                                        .unwrap_or_else(|| "PDF export failed".into());
                                    json!({ "ok": false, "error": msg })
                                }
                            };
                            if let Some((v, _)) = holder_fin.borrow_mut().take() {
                                v.setNavigationDelegate(None);
                                v.removeFromSuperview();
                            }
                            let _ = proxy_fin.send_event(UserEvent::Reply(id, answer));
                        });
                        view_pdf.createPDFWithConfiguration_completionHandler(None, &pdf_done);
                    },
                );
                let world = WKContentWorld::pageWorld(main);
                view_cb.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
                    &NSString::from_str(&code),
                    None,
                    None,
                    &world,
                    Some(&after_layout),
                );
            });
            view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            parent.addSubview_positioned_relativeTo(&view, NSWindowOrderingMode::Below, None);
            *holder.borrow_mut() = Some((view.clone(), delegate));
            if body_html.is_some() {
                let file_url =
                    NSURL::fileURLWithPath(&NSString::from_str(&pdf_file.to_string_lossy()));
                let dir_url =
                    NSURL::fileURLWithPath(&NSString::from_str(&vendor.to_string_lossy()));
                view.loadFileURL_allowingReadAccessToURL(&file_url, &dir_url);
            } else {
                let html = raw_html.unwrap_or_default();
                view.loadHTMLString_baseURL(&NSString::from_str(&html), None);
            }
        }
    }
}

fn drain_queue(
    view: &Retained<WKWebView>,
    loaded: &Rc<Cell<bool>>,
    busy: &Rc<Cell<bool>>,
    queue: &Rc<RefCell<VecDeque<DiagramJob>>>,
    proxy: &EventLoopProxy<UserEvent>,
    main: MainThreadMarker,
) {
    if !loaded.get() || busy.get() {
        return;
    }
    let Some(job) = queue.borrow_mut().pop_front() else {
        return;
    };
    busy.set(true);
    let arg = serde_json::to_string(&job.payload.to_string()).unwrap_or_else(|_| "\"{}\"".into());
    let script = format!("return await window.__renderDiagram({arg});");
    let view_snap = view.clone();
    let loaded_cb = Rc::clone(loaded);
    let busy_cb = Rc::clone(busy);
    let queue_cb = Rc::clone(queue);
    let proxy_cb = proxy.clone();
    let id = job.id;
    let js_done = RcBlock::new(
        move |val: *mut objc2::runtime::AnyObject, err: *mut NSError| {
            // SAFETY: WebKit invokes the completion handler on the main thread with valid pointers or null.
            let parsed = unsafe {
                if !err.is_null() {
                    let msg = (*err).localizedDescription().to_string();
                    Err(msg)
                } else if let Some(s) = val.as_ref().and_then(|o| o.downcast_ref::<NSString>()) {
                    serde_json::from_str::<Value>(&s.to_string()).map_err(|e| e.to_string())
                } else {
                    Err("Empty diagram render result".into())
                }
            };
            let meta = match parsed {
                Ok(v) if v["ok"] == true => v,
                Ok(v) => {
                    let msg = v["error"].as_str().unwrap_or("Diagram render failed");
                    let _ = proxy_cb
                        .send_event(UserEvent::Reply(id, json!({ "ok": false, "error": msg })));
                    busy_cb.set(false);
                    drain_queue(&view_snap, &loaded_cb, &busy_cb, &queue_cb, &proxy_cb, main);
                    return;
                }
                Err(msg) => {
                    let _ = proxy_cb
                        .send_event(UserEvent::Reply(id, json!({ "ok": false, "error": msg })));
                    busy_cb.set(false);
                    drain_queue(&view_snap, &loaded_cb, &busy_cb, &queue_cb, &proxy_cb, main);
                    return;
                }
            };
            let width = meta["width"].as_f64().unwrap_or(240.0).max(16.0);
            let height = meta["height"].as_f64().unwrap_or(80.0).max(16.0);
            // SAFETY: called on the main thread to configure an offscreen WebKit snapshot.
            let options = unsafe {
                let options = WKSnapshotConfiguration::new(main);
                options.setRect(NSRect::new(NSPoint::ZERO, NSSize::new(width, height)));
                options
            };
            let view_next = view_snap.clone();
            let loaded_next = Rc::clone(&loaded_cb);
            let busy_next = Rc::clone(&busy_cb);
            let queue_next = Rc::clone(&queue_cb);
            let proxy_next = proxy_cb.clone();
            let snap_done = RcBlock::new(move |image: *mut NSImage, _snap_err: *mut NSError| {
                // SAFETY: WebKit passes either null or a valid NSImage for the duration of the callback.
                let encoded = png(unsafe { image.as_ref() });
                let reply = if encoded.is_string() {
                    json!({ "ok": true, "png": encoded, "width": width, "height": height })
                } else {
                    json!({ "ok": false, "error": "Snapshot returned empty image" })
                };
                let _ = proxy_next.send_event(UserEvent::Reply(id, reply));
                busy_next.set(false);
                drain_queue(
                    &view_next,
                    &loaded_next,
                    &busy_next,
                    &queue_next,
                    &proxy_next,
                    main,
                );
            });
            // SAFETY: called on the main thread and WebKit copies the completion block.
            unsafe {
                view_snap
                    .takeSnapshotWithConfiguration_completionHandler(Some(&options), &snap_done);
            }
        },
    );
    // SAFETY: called on the main thread with a valid async script in page world.
    unsafe {
        let world = WKContentWorld::pageWorld(main);
        view.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(&script),
            None,
            None,
            &world,
            Some(&js_done),
        );
    }
}
