//! System notifications (`UNUserNotificationCenter` on macOS, WinRT Toast Notifications on Windows).

use serde_json::Value;
use tao::event_loop::EventLoopProxy;

use crate::backend::Backend;
use crate::UserEvent;

#[cfg(target_os = "macos")]
mod imp {
    use block2::{DynBlock, RcBlock};
    use objc2::rc::Retained;
    use objc2::runtime::{Bool, NSObject, ProtocolObject};
    use objc2::{define_class, msg_send, AnyThread, DefinedClass, Message};
    use objc2_foundation::{NSArray, NSBundle, NSError, NSObjectProtocol, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent,
        UNNotification, UNNotificationPresentationOptions, UNNotificationRequest,
        UNNotificationResponse, UNNotificationSettings, UNNotificationSound,
        UNUserNotificationCenter, UNUserNotificationCenterDelegate,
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
        // SAFETY: NSObject has no subclassing requirements, and this one is not dropped.
        #[unsafe(super(NSObject))]
        #[name = "GuguGagaNotificationDelegate"]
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
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert
                | UNAuthorizationOptions::Sound
                | UNAuthorizationOptions::Badge,
            &allowed,
        );
    }
}

#[cfg(windows)]
mod imp {
    use serde_json::{json, Value};
    use tao::event_loop::EventLoopProxy;
    use windows::core::HSTRING;
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};

    use crate::backend::Backend;
    use crate::UserEvent;

    const AUMID: &str = "GuguGaga.Desktop";

    fn ensure_aumid() {
        use windows_sys::Win32::System::Registry::{
            RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
            REG_OPTION_NON_VOLATILE, REG_SZ,
        };
        let subkey: Vec<u16> = format!("Software\\Classes\\AppUserModelId\\{AUMID}\0")
            .encode_utf16()
            .collect();
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: registering per-user AppUserModelId for portable Windows toast notifications.
        unsafe {
            let status = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                std::ptr::null(),
                &raw mut key,
                std::ptr::null_mut(),
            );
            if status == 0 && !key.is_null() {
                let name: Vec<u16> = "DisplayName\0".encode_utf16().collect();
                let val: Vec<u16> = "GuguGaga\0".encode_utf16().collect();
                let _ = RegSetValueExW(
                    key,
                    name.as_ptr(),
                    0,
                    REG_SZ,
                    val.as_ptr().cast(),
                    (val.len() * 2) as u32,
                );
                let _ = RegCloseKey(key);
            }
        }
    }

    fn escape_xml(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&apos;")
    }

    pub fn listen(_backend: &Backend) {
        ensure_aumid();
    }

    pub fn handle(op: &str, message: &Value, _proxy: &EventLoopProxy<UserEvent>) -> Option<Value> {
        match op {
            "banner.status" => Some(json!("authorized")),
            "banner.show" => {
                let title = escape_xml(message["title"].as_str().unwrap_or_default());
                let body = escape_xml(message["body"].as_str().unwrap_or_default());
                let silent = if message["sound"] == true {
                    ""
                } else {
                    r#"<audio silent="true"/>"#
                };
                let xml_str = format!(
                    "<toast><visual><binding template=\"ToastGeneric\"><text>{title}</text><text>{body}</text></binding></visual>{silent}</toast>"
                );
                let shown = (|| -> windows::core::Result<()> {
                    let doc = XmlDocument::new()?;
                    doc.LoadXml(&HSTRING::from(xml_str.as_str()))?;
                    let toast = ToastNotification::CreateToastNotification(&doc)?;
                    let notifier =
                        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))?;
                    notifier.Show(&toast)?;
                    Ok(())
                })();
                Some(json!(if shown.is_ok() {
                    "shown"
                } else {
                    "unsupported"
                }))
            }
            "banner.remove" => Some(Value::Null),
            _ => Some(Value::Null),
        }
    }
}

pub fn listen(backend: &Backend) {
    imp::listen(backend);
}

pub fn handle(op: &str, message: &Value, proxy: &EventLoopProxy<UserEvent>) -> Option<Value> {
    imp::handle(op, message, proxy)
}
