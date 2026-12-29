//! Private addresses inside pages, such as a document preview's, which the backend answers.

use base64::{engine::general_purpose::STANDARD, Engine};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{
    define_class, msg_send, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message,
};
use objc2_foundation::{
    NSData, NSDictionary, NSHTTPURLResponse, NSObject, NSObjectProtocol, NSString, NSURL,
};
use objc2_web_kit::{WKURLSchemeHandler, WKURLSchemeTask, WKWebView};
use serde_json::{json, Map, Value};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use super::reporter::Reporter;

type Task = ProtocolObject<dyn WKURLSchemeTask>;

pub struct HandlerIvars {
    reporter: Reporter,
    /// Requests still wanted; WebKit raises an exception when one it stopped is answered.
    open: Rc<RefCell<HashSet<usize>>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and this adds no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HandlerIvars]
    pub struct Handler;

    unsafe impl NSObjectProtocol for Handler {}

    unsafe impl WKURLSchemeHandler for Handler {
        #[unsafe(method(webView:startURLSchemeTask:))]
        fn start(&self, _view: &WKWebView, task: &Task) {
            // SAFETY: the task is alive for this call, and this only reads its request.
            let request = unsafe { task.request() };
            let Some(url) = request.URL() else {
                return;
            };
            let headers: Map<String, Value> = request
                .allHTTPHeaderFields()
                .map(|fields| {
                    let (names, values) = fields.to_vecs();
                    let texts = names.iter().zip(&values);
                    texts
                        .map(|(name, value)| (name.to_string(), value.to_string().into()))
                        .collect()
                })
                .unwrap_or_default();
            let key = std::ptr::from_ref(task) as usize;
            let open = self.ivars().open.clone();
            open.borrow_mut().insert(key);
            let task = task.retain();
            self.ivars().reporter.ask(
                "scheme",
                json!({
                    "url": url.absoluteString().map(|it| it.to_string()),
                    "method": request.HTTPMethod().map(|it| it.to_string()),
                    "headers": headers,
                    "body": request.HTTPBody().map(|body| STANDARD.encode(body.to_vec())),
                }),
                json!({ "status": 500 }),
                move |answer| {
                    if open.borrow_mut().remove(&key) {
                        respond(&task, &url, answer);
                    }
                },
            );
        }

        #[unsafe(method(webView:stopURLSchemeTask:))]
        fn stop(&self, _view: &WKWebView, task: &Task) {
            let key = std::ptr::from_ref(task) as usize;
            self.ivars().open.borrow_mut().remove(&key);
        }
    }
);

impl Handler {
    pub fn new(main: MainThreadMarker, reporter: Reporter) -> Retained<Self> {
        let this = Self::alloc(main).set_ivars(HandlerIvars {
            reporter,
            open: Rc::default(),
        });
        // SAFETY: NSObject's plain initializer.
        unsafe { msg_send![super(this), init] }
    }
}

fn respond(task: &Task, url: &NSURL, answer: &Value) {
    let (names, values): (Vec<_>, Vec<_>) = answer["headers"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| {
            Some((
                NSString::from_str(name),
                NSString::from_str(value.as_str()?),
            ))
        })
        .unzip();
    let names: Vec<&NSString> = names.iter().map(|name| &**name).collect();
    let headers = NSDictionary::from_retained_objects(&names, &values);
    let status = answer["status"].as_i64().unwrap_or(500);
    let response = NSHTTPURLResponse::initWithURL_statusCode_HTTPVersion_headerFields(
        NSHTTPURLResponse::alloc(),
        url,
        status as isize,
        Some(&NSString::from_str("HTTP/1.1")),
        Some(&headers),
    );
    let body = STANDARD
        .decode(answer["body"].as_str().unwrap_or_default())
        .unwrap_or_default();
    // SAFETY: the task was still open, and this is the order WebKit asks for.
    unsafe {
        if let Some(response) = response {
            task.didReceiveResponse(&response);
        }
        task.didReceiveData(&NSData::with_bytes(&body));
        task.didFinish();
    }
}
