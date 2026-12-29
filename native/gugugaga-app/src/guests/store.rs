//! Where pages keep cookies and storage: one store per browser profile.

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, MainThreadMarker, Message};
use objc2_foundation::{
    NSArray, NSDate, NSDictionary, NSHTTPCookie, NSHTTPCookieDomain, NSHTTPCookieExpires,
    NSHTTPCookieName, NSHTTPCookiePath, NSHTTPCookieSameSitePolicy, NSHTTPCookieSecure,
    NSHTTPCookieValue, NSMutableDictionary, NSSet, NSString, NSUUID,
};
use objc2_web_kit::WKWebsiteDataStore;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::ffi::{c_char, CString};
use tao::event_loop::EventLoopProxy;

use crate::UserEvent;

#[link(name = "Network", kind = "framework")]
extern "C" {
    fn nw_endpoint_create_host(host: *const c_char, port: *const c_char) -> *mut AnyObject;
    fn nw_proxy_config_create_socksv5(endpoint: &AnyObject) -> *mut AnyObject;
    fn nw_proxy_config_create_http_connect(
        endpoint: &AnyObject,
        tls: *mut AnyObject,
    ) -> *mut AnyObject;
}

#[derive(Default)]
pub struct Stores(HashMap<String, Retained<WKWebsiteDataStore>>);

impl Stores {
    /// Names starting with `persist:` are kept on disk, the rest only while the app runs.
    pub fn get(&mut self, name: &str, main: MainThreadMarker) -> Retained<WKWebsiteDataStore> {
        self.0
            .entry(name.to_owned())
            .or_insert_with(|| {
                if name.starts_with("persist:") {
                    let id = NSUUID::from_bytes(identifier(name));
                    // SAFETY: called on the main thread with a valid identifier.
                    unsafe { WKWebsiteDataStore::dataStoreForIdentifier(&id, main) }
                } else {
                    // SAFETY: called on the main thread.
                    unsafe { WKWebsiteDataStore::nonPersistentDataStore(main) }
                }
            })
            .clone()
    }

    pub fn handle(
        &mut self,
        op: &str,
        message: &Value,
        main: MainThreadMarker,
        proxy: &EventLoopProxy<UserEvent>,
    ) -> Option<Value> {
        let store = self.get(message["store"].as_str()?, main);
        if op == "store.proxy" {
            set_proxy(
                &store,
                message["kind"].as_str(),
                message["address"].as_str(),
            );
            return Some(Value::Null);
        }
        let id = message["id"].as_u64().unwrap_or(0);
        let reply = {
            let proxy = proxy.clone();
            move |value: Value| {
                let _ = proxy.send_event(UserEvent::Reply(id, value));
            }
        };
        // SAFETY: every call is on the main thread, and WebKit copies the blocks it is given.
        unsafe {
            let cookies = store.httpCookieStore();
            match op {
                "store.cookies" => cookies.getAllCookies(&RcBlock::new(
                    move |all: std::ptr::NonNull<NSArray<NSHTTPCookie>>| {
                        reply(
                            all.as_ref()
                                .iter()
                                .map(|cookie| describe(&cookie))
                                .collect(),
                        );
                    },
                )),
                "store.set-cookie" => {
                    let Some(cookie) = cookie(&message["cookie"]) else {
                        return Some(json!(false));
                    };
                    let done = RcBlock::new(move || reply(json!(true)));
                    cookies.setCookie_completionHandler(&cookie, Some(&done));
                }
                "store.delete-cookie" => {
                    let wanted = message["cookie"].clone();
                    let owner = cookies.clone();
                    cookies.getAllCookies(&RcBlock::new(
                        move |all: std::ptr::NonNull<NSArray<NSHTTPCookie>>| {
                            for cookie in all.as_ref().iter() {
                                let own = describe(&cookie);
                                let same = ["name", "domain", "path"]
                                    .iter()
                                    .all(|key| own[*key] == wanted[*key]);
                                if same {
                                    owner.deleteCookie_completionHandler(&cookie, None);
                                }
                            }
                            reply(json!(true));
                        },
                    ));
                }
                "store.clear" => {
                    let kinds = match message["kinds"].as_array() {
                        Some(kinds) => {
                            let kinds: Vec<_> = kinds
                                .iter()
                                .filter_map(Value::as_str)
                                .map(NSString::from_str)
                                .collect();
                            NSSet::from_retained_slice(&kinds)
                        }
                        None => WKWebsiteDataStore::allWebsiteDataTypes(main),
                    };
                    let done = RcBlock::new(move || reply(json!(true)));
                    store.removeDataOfTypes_modifiedSince_completionHandler(
                        &kinds,
                        &NSDate::dateWithTimeIntervalSince1970(0.0),
                        &done,
                    );
                }
                _ => return Some(Value::Null),
            }
        }
        None
    }
}

/// Sends the pages of a store through a proxy, or as macOS is set up when there is no `kind`.
fn set_proxy(store: &WKWebsiteDataStore, kind: Option<&str>, address: Option<&str>) {
    let split = address.and_then(|it| it.rsplit_once(':'));
    let proxies: Retained<NSArray<AnyObject>> = match (kind, split) {
        (Some(kind @ ("PROXY" | "HTTPS" | "SOCKS" | "SOCKS5")), Some((host, port))) => {
            let (Ok(host), Ok(port)) = (CString::new(host), CString::new(port)) else {
                return;
            };
            // SAFETY: both strings end in a null byte and outlive the call; each function returns
            // a new object, whose ownership passes to `Retained`.
            unsafe {
                let endpoint = nw_endpoint_create_host(host.as_ptr(), port.as_ptr());
                let Some(endpoint) = Retained::from_raw(endpoint) else {
                    return;
                };
                let proxy = if kind.starts_with("SOCKS") {
                    nw_proxy_config_create_socksv5(&endpoint)
                } else {
                    nw_proxy_config_create_http_connect(&endpoint, std::ptr::null_mut())
                };
                Retained::from_raw(proxy)
                    .map_or_else(NSArray::new, |proxy| NSArray::from_retained_slice(&[proxy]))
            }
        }
        _ => NSArray::new(),
    };
    // SAFETY: the property takes an array of proxy configurations and is set on the main thread.
    unsafe {
        let _: () = msg_send![store, setProxyConfigurations: &*proxies];
    }
}

/// The same name always gives the same store. Two rounds of FNV-1a fill the 16 bytes.
fn identifier(name: &str) -> [u8; 16] {
    let hash = |seed: u64| {
        name.bytes().fold(seed, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
    };
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&hash(0xcbf2_9ce4_8422_2325).to_be_bytes());
    bytes[8..].copy_from_slice(&hash(0x6c62_272e_07bb_0142).to_be_bytes());
    // Marks it as a name-based identifier, as RFC 9562 asks.
    bytes[6] = bytes[6] & 0x0f | 0x80;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    bytes
}

fn describe(cookie: &NSHTTPCookie) -> Value {
    json!({
        "name": cookie.name().to_string(),
        "value": cookie.value().to_string(),
        "domain": cookie.domain().to_string(),
        "path": cookie.path().to_string(),
        "secure": cookie.isSecure(),
        "httpOnly": cookie.isHTTPOnly(),
        "session": cookie.isSessionOnly(),
        "expirationDate": cookie.expiresDate().map(|date| date.timeIntervalSince1970()),
        "sameSite": cookie.sameSitePolicy().map(|it| it.to_string().to_lowercase()),
    })
}

fn cookie(value: &Value) -> Option<Retained<NSHTTPCookie>> {
    let properties = NSMutableDictionary::<NSString, AnyObject>::new();
    let set = |key: &NSString, value: &AnyObject| properties.insert(key, value);
    let text = |key: &NSString, value: Option<&str>| {
        if let Some(value) = value {
            set(key, &NSString::from_str(value).into_super().into_super());
        }
    };
    // SAFETY: these are constant strings Foundation defines.
    unsafe {
        text(NSHTTPCookieName, value["name"].as_str());
        text(
            NSHTTPCookieValue,
            Some(value["value"].as_str().unwrap_or_default()),
        );
        text(NSHTTPCookieDomain, value["domain"].as_str());
        text(
            NSHTTPCookiePath,
            Some(value["path"].as_str().unwrap_or("/")),
        );
        if value["secure"] == json!(true) {
            text(NSHTTPCookieSecure, Some("TRUE"));
        }
        if value["httpOnly"] == json!(true) {
            text(&NSString::from_str("HttpOnly"), Some("TRUE"));
        }
        match value["sameSite"].as_str() {
            Some("lax") => text(NSHTTPCookieSameSitePolicy, Some("lax")),
            Some("strict") => text(NSHTTPCookieSameSitePolicy, Some("strict")),
            _ => {}
        }
        if let Some(expires) = value["expirationDate"].as_f64() {
            let date = NSDate::dateWithTimeIntervalSince1970(expires);
            set(NSHTTPCookieExpires, &date.into_super().into_super());
        }
        let properties: &NSDictionary<NSString, AnyObject> = &properties;
        NSHTTPCookie::cookieWithProperties(&properties.retain())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_keeps_its_store() {
        // Changing either value would leave every saved sign-in behind.
        let hex = |name: &str| identifier(name).map(|byte| format!("{byte:02x}")).concat();
        assert_eq!(hex("persist:a"), hex("persist:a"));
        assert_ne!(hex("persist:a"), hex("persist:b"));
        assert_eq!(hex("persist:gugugaga-browser").len(), 32);
    }
}
