//! What the backend needs to know about the computer, and the few system settings it changes.

use block2::RcBlock;
use objc2::runtime::{AnyObject, Bool};
use objc2::{class, msg_send, sel, MainThreadMarker};
use objc2_app_kit::{
    NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication,
    NSApplicationDidChangeScreenParametersNotification, NSApplicationDidHideNotification,
    NSApplicationDidUnhideNotification, NSEvent, NSRequestUserAttentionType, NSScreen,
    NSWindowDidChangeOcclusionStateNotification, NSWindowDidDeminiaturizeNotification,
    NSWindowDidEnterFullScreenNotification, NSWindowDidExitFullScreenNotification,
    NSWindowDidMiniaturizeNotification, NSWorkspace, NSWorkspaceDidWakeNotification,
    NSWorkspaceScreensDidSleepNotification, NSWorkspaceSessionDidBecomeActiveNotification,
    NSWorkspaceSessionDidResignActiveNotification, NSWorkspaceWillSleepNotification,
};
use objc2_foundation::{
    NSArray, NSDictionary, NSDistributedNotificationCenter, NSNotification, NSNotificationCenter,
    NSNumber, NSRect, NSString, NSUserDefaults,
};
use serde_json::{json, Value};
use std::ptr::NonNull;
use tao::event_loop::{EventLoopProxy, EventLoopWindowTarget};
use tao::platform::macos::{ActivationPolicy, EventLoopWindowTargetExtMacOS};

use crate::backend::Backend;
use crate::UserEvent;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrustedWithOptions(options: *const AnyObject) -> Bool;
}

#[link(name = "AVFoundation", kind = "framework")]
extern "C" {}

/// The facts the backend's startup reads before it can wait for an answer.
pub fn hello(background: bool) -> Value {
    json!({
        "ev": "hello",
        "background": background,
        "dark": is_dark(),
        "screens": screens(),
        "languages": languages(),
    })
}

pub fn theme() -> Value {
    json!({ "ev": "theme", "dark": is_dark() })
}

fn is_dark() -> bool {
    let Some(main) = MainThreadMarker::new() else {
        return false;
    };
    // SAFETY: these are constant strings AppKit defines.
    let (light, dark) = unsafe { (NSAppearanceNameAqua, NSAppearanceNameDarkAqua) };
    NSApplication::sharedApplication(main)
        .effectiveAppearance()
        .bestMatchFromAppearancesWithNames(&NSArray::from_slice(&[light, dark]))
        .is_some_and(|name| *name == *dark)
}

fn languages() -> Vec<String> {
    NSUserDefaults::standardUserDefaults()
        .stringArrayForKey(&NSString::from_str("AppleLanguages"))
        .into_iter()
        .flatten()
        .map(|it| it.to_string())
        .collect()
}

/// AppKit measures up from the main screen's bottom edge; the backend measures down from its top.
fn screens() -> Value {
    let Some(main) = MainThreadMarker::new() else {
        return Value::Null;
    };
    let all = NSScreen::screens(main);
    let height = all.iter().next().map_or(0.0, |it| it.frame().size.height);
    let flip = |rect: NSRect| {
        json!({
            "x": rect.origin.x,
            "y": height - rect.origin.y - rect.size.height,
            "width": rect.size.width,
            "height": rect.size.height,
        })
    };
    all.iter()
        .map(|screen| {
            let id = screen
                .deviceDescription()
                .objectForKey(&NSString::from_str("NSScreenNumber"))
                .and_then(|number| number.downcast::<NSNumber>().ok())
                .map_or(0, |number| number.unsignedIntValue());
            json!({
                "id": id,
                "bounds": flip(screen.frame()),
                "workArea": flip(screen.visibleFrame()),
                "scaleFactor": screen.backingScaleFactor(),
                "label": screen.localizedName().to_string(),
            })
        })
        .collect()
}

pub fn handle(
    op: &str,
    message: &Value,
    target: &EventLoopWindowTarget<UserEvent>,
    proxy: &EventLoopProxy<UserEvent>,
) -> Option<Value> {
    let main = MainThreadMarker::new()?;
    let app = NSApplication::sharedApplication(main);
    let on = message["on"].as_bool().unwrap_or(true);
    match op {
        "system.screens" => return Some(screens()),
        "system.cursor" => {
            let point = NSEvent::mouseLocation();
            let height = NSScreen::screens(main)
                .iter()
                .next()
                .map_or(0.0, |it| it.frame().size.height);
            return Some(json!({ "x": point.x, "y": height - point.y }));
        }
        "app.badge" => target.set_badge_label(message["text"].as_str().map(Into::into)),
        "app.bounce" => {
            app.requestUserAttention(if message["critical"].as_bool().unwrap_or(false) {
                NSRequestUserAttentionType::CriticalRequest
            } else {
                NSRequestUserAttentionType::InformationalRequest
            });
        }
        "app.policy" => target.set_activation_policy_at_runtime(match message["name"].as_str() {
            Some("accessory") => ActivationPolicy::Accessory,
            Some("prohibited") => ActivationPolicy::Prohibited,
            _ => ActivationPolicy::Regular,
        }),
        "app.hide" => app.hide(None),
        "app.show" => app.unhide(None),
        "app.activate" => app.activate(),
        "app.theme" => {
            let name = match message["name"].as_str() {
                // SAFETY: these are constant strings AppKit defines.
                Some("dark") => Some(unsafe { NSAppearanceNameDarkAqua }),
                // SAFETY: these are constant strings AppKit defines.
                Some("light") => Some(unsafe { NSAppearanceNameAqua }),
                _ => None,
            };
            app.setAppearance(name.and_then(NSAppearance::appearanceNamed).as_deref());
            return Some(json!(is_dark()));
        }
        // Editing commands go to whatever has the keyboard, as they do from the menu bar.
        "app.action" => {
            let action = match message["name"].as_str() {
                Some("copy") => sel!(copy:),
                Some("cut") => sel!(cut:),
                Some("paste") => sel!(paste:),
                Some("pasteAndMatchStyle") => sel!(pasteAsPlainText:),
                Some("selectAll") => sel!(selectAll:),
                Some("undo") => sel!(undo:),
                Some("redo") => sel!(redo:),
                Some("delete") => sel!(delete:),
                _ => return Some(json!(false)),
            };
            // SAFETY: each selector takes the sender, which may be nil.
            let sent = unsafe { app.sendAction_to_from(action, None, None) };
            return Some(json!(sent));
        }
        "system.media-status" => return Some(json!(media_status(message))),
        "system.media-ask" => {
            ask_for_media(message, message["id"].as_u64()?, proxy.clone());
            return None;
        }
        "system.accessibility" => return Some(json!(accessibility(on))),
        _ => eprintln!("[app] unknown request {op}"),
    }
    Some(Value::Null)
}

fn media_type(message: &Value) -> objc2::rc::Retained<NSString> {
    NSString::from_str(if message["kind"] == "microphone" {
        "soun"
    } else {
        "vide"
    })
}

fn media_status(message: &Value) -> &'static str {
    let kind = media_type(message);
    // SAFETY: AVFoundation is linked above, and the method takes a media type and returns an integer.
    let status: isize =
        unsafe { msg_send![class!(AVCaptureDevice), authorizationStatusForMediaType: &*kind] };
    match status {
        1 => "restricted",
        2 => "denied",
        3 => "granted",
        _ => "not-determined",
    }
}

fn ask_for_media(message: &Value, id: u64, proxy: EventLoopProxy<UserEvent>) {
    let kind = media_type(message);
    let done = RcBlock::new(move |granted: Bool| {
        let _ = proxy.send_event(UserEvent::Reply(id, json!(granted.as_bool())));
    });
    // SAFETY: the method copies the block and calls it once with a BOOL.
    unsafe {
        let _: () = msg_send![
            class!(AVCaptureDevice),
            requestAccessForMediaType: &*kind,
            completionHandler: &*done
        ];
    }
}

fn accessibility(prompt: bool) -> bool {
    let options = NSDictionary::from_slices(
        &[&*NSString::from_str("AXTrustedCheckOptionPrompt")],
        &[&*NSNumber::new_bool(prompt)],
    );
    // SAFETY: a dictionary is toll-free bridged to the CFDictionary the function takes.
    unsafe { AXIsProcessTrustedWithOptions((&raw const *options).cast()).as_bool() }
}

/// Reports what the system does. The observers live as long as the process.
pub fn observe(proxy: &EventLoopProxy<UserEvent>, backend: &Backend) {
    let windows = NSNotificationCenter::defaultCenter();
    // SAFETY: these are constant strings AppKit defines.
    let changes = unsafe {
        [
            NSApplicationDidHideNotification,
            NSApplicationDidUnhideNotification,
            NSWindowDidChangeOcclusionStateNotification,
            NSWindowDidMiniaturizeNotification,
            NSWindowDidDeminiaturizeNotification,
            NSWindowDidEnterFullScreenNotification,
            NSWindowDidExitFullScreenNotification,
        ]
    };
    for name in changes {
        let proxy = proxy.clone();
        watch(&windows, name, move || {
            let _ = proxy.send_event(UserEvent::Refresh);
        });
    }
    let displays = backend.clone();
    // SAFETY: a constant string AppKit defines.
    watch(
        &windows,
        unsafe { NSApplicationDidChangeScreenParametersNotification },
        move || displays.event(&json!({ "ev": "screens", "screens": screens() })),
    );

    let workspace = NSWorkspace::sharedWorkspace().notificationCenter();
    // SAFETY: these are constant strings AppKit defines.
    let power = unsafe {
        [
            (NSWorkspaceWillSleepNotification, "suspend"),
            (NSWorkspaceDidWakeNotification, "resume"),
            (NSWorkspaceScreensDidSleepNotification, "screens-sleep"),
            (
                NSWorkspaceSessionDidResignActiveNotification,
                "user-did-resign-active",
            ),
            (
                NSWorkspaceSessionDidBecomeActiveNotification,
                "user-did-become-active",
            ),
        ]
    };
    for (name, event) in power {
        let backend = backend.clone();
        watch(&workspace, name, move || {
            backend.event(&json!({ "ev": "power", "name": event }));
        });
    }
    let session = NSDistributedNotificationCenter::defaultCenter();
    for (name, event) in [
        ("com.apple.screenIsLocked", "lock-screen"),
        ("com.apple.screenIsUnlocked", "unlock-screen"),
    ] {
        let backend = backend.clone();
        watch(&session, &NSString::from_str(name), move || {
            backend.event(&json!({ "ev": "power", "name": event }));
        });
    }
}

fn watch(center: &NSNotificationCenter, name: &NSString, then: impl Fn() + 'static) {
    let block = RcBlock::new(move |_: NonNull<NSNotification>| then());
    // SAFETY: without a queue the block runs on the posting thread, which for these is the main one.
    let observer = unsafe {
        center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
    };
    // The center keeps the observer; it is never removed.
    drop(observer);
}
