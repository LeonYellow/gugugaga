//! What macOS lets this app do, as the settings list it. Looking never asks the user for anything.

use objc2::msg_send;
use objc2::runtime::AnyClass;
use objc2_foundation::NSString;
use serde_json::{json, Value};

use super::{shell, Call, Reply};

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn CGPreflightScreenCaptureAccess() -> bool;
}
#[link(name = "AVFoundation", kind = "framework")]
extern "C" {}

fn capture(kind: &str) -> &'static str {
    let Some(device) = AnyClass::get(c"AVCaptureDevice") else {
        return "unknown";
    };
    // SAFETY: the class method takes a media type, which is a string, and returns an integer.
    let status: isize =
        unsafe { msg_send![device, authorizationStatusForMediaType: &*NSString::from_str(kind)] };
    ["not-determined", "restricted", "denied", "granted"]
        .get(status as usize)
        .copied()
        .unwrap_or("unknown")
}

fn all() -> Value {
    let given = |yes: bool| if yes { "granted" } else { "not-determined" };
    // SAFETY: both take nothing and only report.
    let (screen, control) = unsafe { (CGPreflightScreenCaptureAccess(), AXIsProcessTrusted()) };
    // Only someone with full access may read this folder.
    let home = std::env::var("HOME").unwrap_or_default();
    let disk = std::fs::read_dir(format!("{home}/Library/Safari")).is_ok();
    json!([
        { "id": "microphone", "status": capture("soun") },
        { "id": "camera", "status": capture("vide") },
        { "id": "screen", "status": given(screen) },
        { "id": "accessibility", "status": given(control) },
        { "id": "full-disk-access", "status": if disk { "granted" } else { "denied" } },
        { "id": "automation", "status": "unknown" },
        { "id": "local-network", "status": "unknown" },
        { "id": "usb", "status": "ready" },
        { "id": "bluetooth", "status": "ready" },
    ])
}

pub fn answer(call: &Call) -> Option<Reply> {
    match call.channel.as_str() {
        "developerPermissions:getStatus" => Reply::later(|| Ok(all())),
        "developerPermissions:openSettings" | "developerPermissions:request" => {
            let id = call
                .arg(0)
                .as_str()
                .or_else(|| call.arg(0)["id"].as_str())
                .unwrap_or_default();
            let page = match id {
                "microphone" => "Privacy_Microphone",
                "camera" => "Privacy_Camera",
                "screen" => "Privacy_ScreenCapture",
                "accessibility" => "Privacy_Accessibility",
                "full-disk-access" => "Privacy_AllFiles",
                "automation" => "Privacy_Automation",
                "local-network" => "Privacy_LocalNetwork",
                _ => "Privacy",
            };
            let address = format!("x-apple.systempreferences:com.apple.preference.security?{page}");
            Reply::later(move || {
                shell::open(&[&address])?;
                Ok(json!({ "id": "", "status": "unknown", "openedSystemSettings": true }))
            })
        }
        _ => None,
    }
}
