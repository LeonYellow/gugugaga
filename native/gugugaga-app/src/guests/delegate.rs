//! Everything WebKit tells about a page, or asks before it goes on.

use block2::DynBlock;
use objc2::encode::{Encoding, RefEncode};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, ProtocolObject};
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_foundation::{
    NSArray, NSData, NSDictionary, NSError, NSHTTPURLResponse, NSKeyValueChangeKey, NSObject,
    NSObjectNSKeyValueObserverRegistration, NSObjectProtocol, NSString,
    NSURLAuthenticationChallenge, NSURLAuthenticationMethodServerTrust, NSURLCredential,
    NSURLCredentialPersistence, NSURLProtectionSpace, NSURLResponse,
    NSURLSessionAuthChallengeDisposition, NSURL,
};
use objc2_web_kit::{
    WKBackForwardListItem, WKDownload, WKDownloadDelegate, WKFrameInfo, WKMediaCaptureType,
    WKNavigation, WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate,
    WKNavigationResponse, WKNavigationResponsePolicy, WKNavigationType, WKOpenPanelParameters,
    WKPermissionDecision, WKScriptMessage, WKScriptMessageHandler, WKSecurityOrigin, WKUIDelegate,
    WKUserContentController, WKWebView, WKWebViewConfiguration, WKWindowFeatures,
};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::reporter::Reporter;
use crate::backend::sha256;

fn is_near(host: &str) -> bool {
    use std::net::IpAddr;
    let host = host.trim_matches(['[', ']']).to_lowercase();
    let ends = [".localhost", ".local", ".test", ".internal", ".lan"];
    if host == "localhost" || ends.iter().any(|it| host.ends_with(it)) {
        return true;
    }
    match host.parse() {
        Ok(IpAddr::V4(it)) => {
            let [first, second, ..] = it.octets();
            let is_overlay = first == 100 && (64..128).contains(&second);
            let is_own = it.is_loopback() || it.is_unspecified();
            is_own || it.is_private() || it.is_link_local() || is_overlay
        }
        Ok(IpAddr::V6(it)) => {
            let first = it.segments()[0];
            let is_local = first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80;
            it.is_loopback() || it.is_unspecified() || is_local
        }
        Err(_) => false,
    }
}

/// What the backend hears about whenever it changes.
const WATCHED: [&str; 5] = [
    "title",
    "canGoBack",
    "canGoForward",
    "loading",
    "_isPlayingAudio",
];

static DOWNLOADS: AtomicU64 = AtomicU64::new(1);

/// Certificates the user let through although nobody vouches for them: whose cookies would be sent, the
/// site, and which certificate it was.
pub type Trusted = Rc<RefCell<HashSet<(String, String, String)>>>;

/// What Security.framework calls `SecTrust`. It is only handed on.
#[repr(C)]
struct SecTrust {
    _opaque: [u8; 0],
}

// SAFETY: this is how Objective-C describes a pointer to it.
unsafe impl RefEncode for SecTrust {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("__SecTrust", &[]));
}

#[link(name = "Security", kind = "framework")]
extern "C" {
    fn SecTrustCopyCertificateChain(trust: *mut SecTrust) -> *mut NSArray<AnyObject>;
    fn SecCertificateCopyData(certificate: *const AnyObject) -> *mut NSData;
}

/// Some name an address of the new kind with its brackets, and some without them.
fn site_of(host: &str, port: isize) -> String {
    format!("{}:{port}", host.trim_matches(['[', ']']).to_lowercase())
}

/// Stands for the certificate a site shows, and for no other one.
fn fingerprint(trust: *mut SecTrust) -> Option<String> {
    if trust.is_null() {
        return None;
    }
    // SAFETY: both give a copy that belongs to the caller, or null, and arrays and data of Core
    // Foundation are those of Foundation.
    let content = unsafe {
        let chain = Retained::from_raw(SecTrustCopyCertificateChain(trust))?;
        let own = chain.firstObject()?;
        Retained::from_raw(SecCertificateCopyData(Retained::as_ptr(&own)))?
    };
    Some(sha256(&content.to_vec()))
}

pub struct DelegateIvars {
    reporter: Reporter,
    /// The address the backend asked for, which it need not be asked about.
    requested: RefCell<Option<String>>,
    /// Frames by the name their own script gave them, for messages back.
    frames: RefCell<HashMap<String, Retained<WKFrameInfo>>>,
    downloads: RefCell<HashMap<u64, Retained<WKDownload>>>,
    watching: Cell<bool>,
    trusted: Trusted,
    /// Whose cookies the page has, and what its sites showed that nobody vouched for.
    store: String,
    doubted: RefCell<HashMap<String, String>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and this adds no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DelegateIvars]
    pub struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl WKNavigationDelegate for Delegate {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide_action(
            &self,
            _view: &WKWebView,
            action: &WKNavigationAction,
            decide: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            // SAFETY: the action is alive for this call, and everything here only reads it.
            let (url, target, kind, download) = unsafe {
                (
                    address(action.request().URL().as_deref()),
                    action.targetFrame(),
                    action.navigationType(),
                    action.shouldPerformDownload(),
                )
            };
            if download {
                decide.call((WKNavigationActionPolicy::Download,));
                return;
            }
            // SAFETY: as above.
            let main = target.as_ref().is_none_or(|frame| unsafe { frame.isMainFrame() });
            let own = self.ivars().requested.borrow_mut().take_if(|it| *it == url);
            if own.is_some() && main {
                decide.call((WKNavigationActionPolicy::Allow,));
                return;
            }
            let decide = decide.copy();
            self.ivars().reporter.ask(
                "will-navigate",
                json!({
                    "url": url,
                    "main": main,
                    "newWindow": target.is_none(),
                    "link": kind == WKNavigationType::LinkActivated,
                    "history": kind == WKNavigationType::BackForward,
                    "reload": kind == WKNavigationType::Reload,
                }),
                json!(false),
                move |allowed| {
                    decide.call((if allowed == &json!(true) {
                        WKNavigationActionPolicy::Allow
                    } else {
                        WKNavigationActionPolicy::Cancel
                    },));
                },
            );
        }

        #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
        fn decide_response(
            &self,
            _view: &WKWebView,
            navigation: &WKNavigationResponse,
            decide: &DynBlock<dyn Fn(WKNavigationResponsePolicy)>,
        ) {
            // SAFETY: the response is alive for this call, and everything here only reads it.
            let (response, shown, main) = unsafe {
                (
                    navigation.response(),
                    navigation.canShowMIMEType(),
                    navigation.isForMainFrame(),
                )
            };
            let http = response.downcast_ref::<NSHTTPURLResponse>();
            let attached = http
                .and_then(|http| http.valueForHTTPHeaderField(&NSString::from_str("Content-Disposition")))
                .is_some_and(|value| value.to_string().to_ascii_lowercase().starts_with("attachment"));
            if main {
                self.ivars().reporter.tell(
                    "response",
                    json!({
                        "url": address(response.URL().as_deref()),
                        "status": http.map(NSHTTPURLResponse::statusCode),
                    }),
                );
            }
            decide.call((if shown && !attached {
                WKNavigationResponsePolicy::Allow
            } else {
                WKNavigationResponsePolicy::Download
            },));
        }

        #[unsafe(method(webView:didStartProvisionalNavigation:))]
        fn did_start(&self, view: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.tell_address("start", view);
        }

        #[unsafe(method(webView:didReceiveServerRedirectForProvisionalNavigation:))]
        fn did_redirect(&self, view: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.tell_address("redirect", view);
        }

        #[unsafe(method(webView:didCommitNavigation:))]
        fn did_commit(&self, view: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.tell_address("commit", view);
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        fn did_finish(&self, view: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.tell_address("finish", view);
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn did_fail_early(
            &self,
            _view: &WKWebView,
            _navigation: Option<&WKNavigation>,
            error: &NSError,
        ) {
            self.tell_failure(error, true);
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn did_fail(&self, _view: &WKWebView, _navigation: Option<&WKNavigation>, error: &NSError) {
            self.tell_failure(error, false);
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn did_crash(&self, _view: &WKWebView) {
            self.ivars().frames.borrow_mut().clear();
            self.ivars().reporter.tell("crashed", Value::Null);
        }

        #[unsafe(method(webView:didReceiveAuthenticationChallenge:completionHandler:))]
        fn did_ask_for_login(
            &self,
            _view: &WKWebView,
            challenge: &NSURLAuthenticationChallenge,
            answer: &DynBlock<dyn Fn(NSURLSessionAuthChallengeDisposition, *mut NSURLCredential)>,
        ) {
            let space = challenge.protectionSpace();
            // SAFETY: a constant string Foundation defines.
            let certificate = unsafe { NSURLAuthenticationMethodServerTrust };
            if *space.authenticationMethod() == *certificate {
                // SAFETY: a space that asks about a certificate has a trust, or null.
                let trust: *mut SecTrust = unsafe { msg_send![&space, serverTrust] };
                if self.is_let_through(&space, trust) {
                    // SAFETY: the trust was there a moment ago, and the space still holds it.
                    let credential: Retained<NSURLCredential> = unsafe {
                        msg_send![objc2::class!(NSURLCredential), credentialForTrust: trust]
                    };
                    answer.call((
                        NSURLSessionAuthChallengeDisposition::UseCredential,
                        Retained::as_ptr(&credential).cast_mut(),
                    ));
                    return;
                }
                answer.call((
                    NSURLSessionAuthChallengeDisposition::PerformDefaultHandling,
                    std::ptr::null_mut(),
                ));
                return;
            }
            let answer = answer.copy();
            self.ivars().reporter.ask(
                "login",
                json!({
                    "host": space.host().to_string(),
                    "port": space.port(),
                    "realm": space.realm().map(|it| it.to_string()),
                    "isProxy": space.isProxy(),
                    "attempts": challenge.previousFailureCount(),
                }),
                Value::Null,
                move |given| {
                    let (Some(user), Some(password)) =
                        (given["username"].as_str(), given["password"].as_str())
                    else {
                        answer.call((
                            NSURLSessionAuthChallengeDisposition::RejectProtectionSpace,
                            std::ptr::null_mut(),
                        ));
                        return;
                    };
                    let credential = NSURLCredential::credentialWithUser_password_persistence(
                        &NSString::from_str(user),
                        &NSString::from_str(password),
                        NSURLCredentialPersistence::ForSession,
                    );
                    answer.call((
                        NSURLSessionAuthChallengeDisposition::UseCredential,
                        Retained::as_ptr(&credential).cast_mut(),
                    ));
                },
            );
        }

        #[unsafe(method(webView:navigationAction:didBecomeDownload:))]
        fn action_became_download(
            &self,
            _view: &WKWebView,
            _action: &WKNavigationAction,
            download: &WKDownload,
        ) {
            self.follow_download(download);
        }

        #[unsafe(method(webView:navigationResponse:didBecomeDownload:))]
        fn response_became_download(
            &self,
            _view: &WKWebView,
            _response: &WKNavigationResponse,
            download: &WKDownload,
        ) {
            self.follow_download(download);
        }
    }

    unsafe impl WKUIDelegate for Delegate {
        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn open_window(
            &self,
            _view: &WKWebView,
            _configuration: &WKWebViewConfiguration,
            action: &WKNavigationAction,
            features: &WKWindowFeatures,
        ) -> Option<Retained<WKWebView>> {
            // SAFETY: both arguments are alive for this call, and this only reads them.
            let value = unsafe {
                json!({
                    "url": address(action.request().URL().as_deref()),
                    "width": features.width().map(|it| it.doubleValue()),
                    "height": features.height().map(|it| it.doubleValue()),
                    "flags": action.modifierFlags().0,
                    "button": action.buttonNumber(),
                })
            };
            self.ivars().reporter.tell("open", value);
            None
        }

        #[unsafe(method(webViewDidClose:))]
        fn did_close(&self, _view: &WKWebView) {
            self.ivars().reporter.tell("close", Value::Null);
        }

        #[unsafe(method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn alert(
            &self,
            _view: &WKWebView,
            message: &NSString,
            frame: &WKFrameInfo,
            done: &DynBlock<dyn Fn()>,
        ) {
            let done = done.copy();
            self.ask_dialog("alert", message, None, frame, move |_| done.call(()));
        }

        #[unsafe(method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn confirm(
            &self,
            _view: &WKWebView,
            message: &NSString,
            frame: &WKFrameInfo,
            done: &DynBlock<dyn Fn(Bool)>,
        ) {
            let done = done.copy();
            self.ask_dialog("confirm", message, None, frame, move |answer| {
                done.call((Bool::new(answer["accepted"] == json!(true)),));
            });
        }

        #[unsafe(method(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:))]
        fn prompt(
            &self,
            _view: &WKWebView,
            message: &NSString,
            text: Option<&NSString>,
            frame: &WKFrameInfo,
            done: &DynBlock<dyn Fn(*mut NSString)>,
        ) {
            let done = done.copy();
            self.ask_dialog("prompt", message, text, frame, move |answer| {
                let text = (answer["accepted"] == json!(true))
                    .then(|| NSString::from_str(answer["text"].as_str().unwrap_or_default()));
                done.call((text.as_ref().map_or(std::ptr::null_mut(), |text| {
                    Retained::as_ptr(text).cast_mut()
                }),));
            });
        }

        #[unsafe(method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:))]
        fn choose_files(
            &self,
            _view: &WKWebView,
            parameters: &WKOpenPanelParameters,
            _frame: &WKFrameInfo,
            done: &DynBlock<dyn Fn(*mut NSArray<NSURL>)>,
        ) {
            let done = done.copy();
            // SAFETY: the parameters are alive for this call, and this only reads them.
            let value = unsafe {
                json!({
                    "multiple": parameters.allowsMultipleSelection(),
                    "folders": parameters.allowsDirectories(),
                })
            };
            self.ivars()
                .reporter
                .ask("choose-files", value, Value::Null, move |answer| {
                    let files: Option<Vec<_>> = answer.as_array().map(|files| {
                        files
                            .iter()
                            .filter_map(Value::as_str)
                            .map(|file| NSURL::fileURLWithPath(&NSString::from_str(file)))
                            .collect()
                    });
                    let files = files.map(|files| NSArray::from_retained_slice(&files));
                    done.call((files.as_ref().map_or(std::ptr::null_mut(), |files| {
                        Retained::as_ptr(files).cast_mut()
                    }),));
                });
        }

        #[unsafe(method(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:))]
        fn ask_for_media(
            &self,
            _view: &WKWebView,
            origin: &WKSecurityOrigin,
            _frame: &WKFrameInfo,
            kind: WKMediaCaptureType,
            decide: &DynBlock<dyn Fn(WKPermissionDecision)>,
        ) {
            let decide = decide.copy();
            let kinds: &[&str] = match kind {
                WKMediaCaptureType::Camera => &["video"],
                WKMediaCaptureType::Microphone => &["audio"],
                _ => &["video", "audio"],
            };
            self.ivars().reporter.ask(
                "media",
                json!({ "origin": origin_text(origin), "kinds": kinds }),
                json!(false),
                move |allowed| {
                    decide.call((if allowed == &json!(true) {
                        WKPermissionDecision::Grant
                    } else {
                        WKPermissionDecision::Deny
                    },));
                },
            );
        }
    }

    unsafe impl WKScriptMessageHandler for Delegate {
        /// A message from our own script, which runs apart from the page's.
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            // SAFETY: the message is alive for this call, and this only reads it.
            let (body, frame) = unsafe { (message.body(), message.frameInfo()) };
            let Some(text) = body.downcast_ref::<NSString>().map(|it| it.to_string()) else {
                return;
            };
            let Some((name, body)) = text.split_once('\n') else {
                return;
            };
            // SAFETY: as above.
            let (main, url) =
                unsafe { (frame.isMainFrame(), address(frame.request().URL().as_deref())) };
            self.ivars()
                .frames
                .borrow_mut()
                .insert(name.to_owned(), frame);
            self.ivars().reporter.tell(
                "message",
                json!({ "frame": name, "main": main, "url": url, "body": body }),
            );
        }
    }

    unsafe impl WKDownloadDelegate for Delegate {
        #[unsafe(method(download:decideDestinationUsingResponse:suggestedFilename:completionHandler:))]
        fn choose_destination(
            &self,
            download: &WKDownload,
            response: &NSURLResponse,
            name: &NSString,
            done: &DynBlock<dyn Fn(*mut NSURL)>,
        ) {
            let done = done.copy();
            self.ivars().reporter.ask(
                "download",
                json!({
                    "download": self.download_id(download),
                    "url": address(response.URL().as_deref()),
                    "name": name.to_string(),
                    "type": response.MIMEType().map(|it| it.to_string()),
                    "size": response.expectedContentLength(),
                }),
                Value::Null,
                move |file| {
                    let file = file
                        .as_str()
                        .map(|file| NSURL::fileURLWithPath(&NSString::from_str(file)));
                    done.call((file.as_ref().map_or(std::ptr::null_mut(), |file| {
                        Retained::as_ptr(file).cast_mut()
                    }),));
                },
            );
        }

        #[unsafe(method(downloadDidFinish:))]
        fn download_finished(&self, download: &WKDownload) {
            self.end_download(download, Value::Null);
        }

        #[unsafe(method(download:didFailWithError:resumeData:))]
        fn download_failed(
            &self,
            download: &WKDownload,
            error: &NSError,
            _resume: Option<&objc2_foundation::NSData>,
        ) {
            self.end_download(download, json!(error.localizedDescription().to_string()));
        }
    }

    impl Delegate {
        /// The address changed without a new document, by a fragment or `history.pushState`.
        #[unsafe(method(_webView:navigation:didSameDocumentNavigation:))]
        fn did_move_within_page(
            &self,
            view: &WKWebView,
            _navigation: Option<&WKNavigation>,
            _kind: isize,
        ) {
            self.tell_address("in-page", view);
        }

        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn did_change(
            &self,
            _key: Option<&NSString>,
            view: Option<&AnyObject>,
            _change: Option<&NSDictionary<NSKeyValueChangeKey, AnyObject>>,
            _context: *mut c_void,
        ) {
            if let Some(view) = view.and_then(|view| view.downcast_ref::<WKWebView>()) {
                self.ivars().reporter.tell("state", state(view));
            }
        }
    }
);

impl Delegate {
    pub fn new(
        main: MainThreadMarker,
        reporter: Reporter,
        (store, trusted): (&str, Trusted),
    ) -> Retained<Self> {
        let this = Self::alloc(main).set_ivars(DelegateIvars {
            reporter,
            requested: RefCell::default(),
            frames: RefCell::default(),
            downloads: RefCell::default(),
            watching: Cell::new(false),
            trusted,
            store: store.to_owned(),
            doubted: RefCell::default(),
        });
        // SAFETY: NSObject's plain initializer.
        unsafe { msg_send![super(this), init] }
    }

    /// Starts following `view`; [`Self::leave`] must run before either goes away.
    pub fn follow(&self, view: &WKWebView) {
        for key in WATCHED {
            // SAFETY: this object observes until `leave`, and never uses the null context.
            unsafe {
                view.addObserver_forKeyPath_options_context(
                    self,
                    &NSString::from_str(key),
                    objc2_foundation::NSKeyValueObservingOptions::New,
                    std::ptr::null_mut(),
                );
            }
        }
        self.ivars().watching.set(true);
        // SAFETY: the view keeps weak references, and both are used on the main thread.
        unsafe {
            view.setNavigationDelegate(Some(ProtocolObject::from_ref(self)));
            view.setUIDelegate(Some(ProtocolObject::from_ref(self)));
        }
    }

    pub fn leave(&self, view: &WKWebView) {
        if !self.ivars().watching.replace(false) {
            return;
        }
        for key in WATCHED {
            // SAFETY: `follow` added exactly these.
            unsafe { view.removeObserver_forKeyPath(self, &NSString::from_str(key)) };
        }
        // SAFETY: as in `follow`.
        unsafe {
            view.setNavigationDelegate(None);
            view.setUIDelegate(None);
        }
    }

    /// Whether the user let exactly this certificate through. Sites elsewhere are never asked about, so
    /// that nobody waits for that either.
    fn is_let_through(&self, space: &NSURLProtectionSpace, trust: *mut SecTrust) -> bool {
        let own = self.ivars();
        let host = space.host().to_string();
        let print = is_near(&host).then(|| fingerprint(trust)).flatten();
        let Some(print) = print else {
            return false;
        };
        let site = site_of(&host, space.port());
        own.doubted.borrow_mut().insert(site.clone(), print.clone());
        own.trusted
            .borrow()
            .contains(&(own.store.clone(), site, print))
    }

    /// Lets the certificate through that a site showed last, for pages with the same cookies.
    pub fn trust(&self, host: &str, port: isize) {
        let own = self.ivars();
        let site = site_of(host, port);
        if let Some(print) = own.doubted.borrow().get(&site) {
            let let_through = (own.store.clone(), site, print.clone());
            own.trusted.borrow_mut().insert(let_through);
        }
    }

    pub fn expect(&self, url: &str) {
        *self.ivars().requested.borrow_mut() =
            NSURL::URLWithString(&NSString::from_str(url)).map(|url| address(Some(&url)));
    }

    pub fn frame(&self, name: &str) -> Option<Retained<WKFrameInfo>> {
        self.ivars().frames.borrow().get(name).cloned()
    }

    pub fn download(&self, id: u64) -> Option<Retained<WKDownload>> {
        self.ivars().downloads.borrow().get(&id).cloned()
    }

    fn tell_address(&self, name: &str, view: &WKWebView) {
        // SAFETY: a plain read on the main thread.
        let url = unsafe { view.URL() };
        let mut value = state(view);
        value["url"] = json!(address(url.as_deref()));
        if name != "start" && name != "redirect" {
            value["history"] = history(view);
        }
        self.ivars().reporter.tell(name, value);
    }

    fn tell_failure(&self, error: &NSError, early: bool) {
        let about = error.userInfo();
        let url = about.objectForKey(&NSString::from_str("NSErrorFailingURLKey"));
        let url = url.and_then(|it| it.downcast::<NSURL>().ok());
        self.ivars().reporter.tell(
            "fail",
            json!({
                "url": url.map(|it| address(Some(&it))),
                "domain": error.domain().to_string(),
                "code": error.code(),
                "message": error.localizedDescription().to_string(),
                "early": early,
            }),
        );
    }

    fn ask_dialog(
        &self,
        kind: &str,
        message: &NSString,
        text: Option<&NSString>,
        frame: &WKFrameInfo,
        then: impl FnOnce(&Value) + 'static,
    ) {
        // SAFETY: the frame is alive for this call, and this only reads it.
        let origin = unsafe { origin_text(&frame.securityOrigin()) };
        self.ivars().reporter.ask(
            "dialog",
            json!({
                "kind": kind,
                "message": message.to_string(),
                "text": text.map(|it| it.to_string()),
                "origin": origin,
            }),
            json!({ "accepted": false }),
            then,
        );
    }

    pub fn follow_download(&self, download: &WKDownload) {
        let id = DOWNLOADS.fetch_add(1, Ordering::Relaxed);
        self.ivars()
            .downloads
            .borrow_mut()
            .insert(id, download.retain());
        // SAFETY: the download keeps a weak reference, used on the main thread.
        unsafe { download.setDelegate(Some(ProtocolObject::from_ref(self))) };
    }

    fn download_id(&self, download: &WKDownload) -> Option<u64> {
        let downloads = self.ivars().downloads.borrow();
        let found = downloads
            .iter()
            .find(|(_, own)| std::ptr::eq(Retained::as_ptr(own), download));
        found.map(|(id, _)| *id)
    }

    fn end_download(&self, download: &WKDownload, error: Value) {
        if let Some(id) = self.download_id(download) {
            self.ivars().downloads.borrow_mut().remove(&id);
            self.ivars()
                .reporter
                .tell("download-end", json!({ "download": id, "error": error }));
        }
    }
}

pub fn state(view: &WKWebView) -> Value {
    // SAFETY: plain reads on the main thread; the last is private, so it is asked for by name first.
    unsafe {
        let audible: bool = {
            let known: Bool = msg_send![view, respondsToSelector: objc2::sel!(_isPlayingAudio)];
            let playing: Bool = if known.as_bool() {
                msg_send![view, _isPlayingAudio]
            } else {
                Bool::NO
            };
            playing.as_bool()
        };
        json!({
            "title": view.title().map(|it| it.to_string()),
            "canGoBack": view.canGoBack(),
            "canGoForward": view.canGoForward(),
            "audible": audible,
        })
    }
}

fn history(view: &WKWebView) -> Value {
    // SAFETY: plain reads on the main thread.
    unsafe {
        let list = view.backForwardList();
        let describe = |item: &WKBackForwardListItem| {
            json!({
                "url": address(Some(&item.URL())),
                "title": item.title().map(|it| it.to_string()).unwrap_or_default(),
            })
        };
        let back: Vec<Value> = list.backList().iter().map(|it| describe(&it)).collect();
        let index = back.len();
        let current = list.currentItem().map(|it| describe(&it));
        let forward = list.forwardList();
        let forward = forward.iter().map(|it| describe(&it));
        let entries: Vec<Value> = back.into_iter().chain(current).chain(forward).collect();
        json!({ "entries": entries, "index": index })
    }
}

fn address(url: Option<&NSURL>) -> String {
    url.and_then(NSURL::absoluteString)
        .map(|it| it.to_string())
        .unwrap_or_default()
}

fn origin_text(origin: &WKSecurityOrigin) -> String {
    // SAFETY: plain reads on the main thread.
    let (scheme, host, port) = unsafe { (origin.protocol(), origin.host(), origin.port()) };
    if port == 0 {
        format!("{scheme}://{host}")
    } else {
        format!("{scheme}://{host}:{port}")
    }
}
