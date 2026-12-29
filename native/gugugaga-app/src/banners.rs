//! Notifications in the system's Notification Center. macOS allows them only to an app that runs
//! from its bundle, and asks the user the first time.

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObject, ProtocolObject};
use objc2::{define_class, msg_send, AnyThread, DefinedClass, Message};
use objc2_foundation::{NSArray, NSBundle, NSError, NSObjectProtocol, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotification,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNNotificationSettings, UNNotificationSound, UNUserNotificationCenter,
    UNUserNotificationCenterDelegate,
};
use serde_json::{json, Value};
use std::ptr::NonNull;
use std::sync::OnceLock;
use tao::event_loop::EventLoopProxy;

use crate::backend::Backend;
use crate::UserEvent;

struct Ears {
    backend: Backend,
}

define_class!(
    // SAFETY: NSObject has no requirements for subclasses, and this one is not dropped.
    #[unsafe(super(NSObject))]
    #[name = "GugugagaNotificationDelegate"]
    #[ivars = Ears]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        /// Shown while the app is in front too; whether to is decided before one is made.
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn presents(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            answer: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            answer.call((UNNotificationPresentationOptions::Banner
                | UNNotificationPresentationOptions::List
                | UNNotificationPresentationOptions::Sound,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn chosen(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            done: &DynBlock<dyn Fn()>,
        ) {
            let id = response.notification().request().identifier().to_string();
            self.ivars()
                .backend
                .event(&json!({ "ev": "notification", "id": id }));
            done.call(());
        }
    }
);

struct Kept(Retained<Delegate>);
// SAFETY: it is only ever handed to the notification center, which calls it from its own queue; its
// one field is a `Backend`, made for use from any thread.
unsafe impl Send for Kept {}
// SAFETY: as above.
unsafe impl Sync for Kept {}

/// None outside an app bundle, where the system refuses to have a center at all.
fn center() -> Option<Retained<UNUserNotificationCenter>> {
    NSBundle::mainBundle()
        .bundleIdentifier()
        .map(|_| UNUserNotificationCenter::currentNotificationCenter())
}

/// Listens for clicks. The system wants this set before the app has finished starting.
pub fn listen(backend: &Backend) {
    static DELEGATE: OnceLock<Kept> = OnceLock::new();
    let Some(center) = center() else { return };
    let kept = DELEGATE.get_or_init(|| {
        let delegate = Delegate::alloc().set_ivars(Ears {
            backend: backend.clone(),
        });
        // SAFETY: plain NSObject initialization.
        Kept(unsafe { msg_send![super(delegate), init] })
    });
    center.setDelegate(Some(ProtocolObject::from_ref(&*kept.0)));
}

pub fn handle(op: &str, message: &Value, proxy: &EventLoopProxy<UserEvent>) -> Option<Value> {
    let Some(center) = center() else {
        return Some(json!("unsupported"));
    };
    match op {
        "banner.status" => {
            let (id, proxy) = (message["id"].as_u64()?, proxy.clone());
            let answer = RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
                // SAFETY: the system passes a valid object for the length of the call.
                let status = unsafe { settings.as_ref() }.authorizationStatus();
                let _ = proxy.send_event(UserEvent::Reply(id, json!(name(status))));
            });
            center.getNotificationSettingsWithCompletionHandler(&answer);
            None
        }
        "banner.show" => {
            show(&center, message);
            Some(json!("shown"))
        }
        "banner.remove" => {
            let ids = message["ids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str);
            let ids: Vec<_> = ids.map(NSString::from_str).collect();
            let ids = NSArray::from_retained_slice(&ids);
            center.removeDeliveredNotificationsWithIdentifiers(&ids);
            Some(Value::Null)
        }
        _ => Some(Value::Null),
    }
}

fn name(status: UNAuthorizationStatus) -> &'static str {
    match status {
        UNAuthorizationStatus::Denied => "denied",
        UNAuthorizationStatus::NotDetermined => "not-determined",
        _ => "authorized",
    }
}

fn show(center: &UNUserNotificationCenter, message: &Value) {
    let text = |name: &str| NSString::from_str(message[name].as_str().unwrap_or_default());
    let content = UNMutableNotificationContent::new();
    content.setTitle(&text("title"));
    content.setBody(&text("body"));
    if message["sound"] == true {
        content.setSound(Some(&UNNotificationSound::defaultSound()));
    }
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
        &text("notice"),
        &content,
        None,
    );
    let own = center.retain();
    let allowed = RcBlock::new(move |granted: Bool, _error: *mut NSError| {
        if granted.as_bool() {
            own.addNotificationRequest_withCompletionHandler(&request, None);
        }
    });
    // The first time this asks the user; afterwards it only answers.
    center.requestAuthorizationWithOptions_completionHandler(
        UNAuthorizationOptions::Alert
            | UNAuthorizationOptions::Sound
            | UNAuthorizationOptions::Badge,
        &allowed,
    );
}
