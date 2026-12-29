//! Moves and presses the mouse in a page for an agent, without touching the user's own.

use objc2::rc::Retained;
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType, NSView};
use objc2_foundation::{NSPoint, NSProcessInfo};
use objc2_web_kit::WKWebView;
use serde_json::Value;

/// `message` is Chromium's `Input.dispatchMouseEvent`: a type, a button, and a point of the page.
pub fn send(view: &WKWebView, message: &Value) {
    let number = |key: &str| message[key].as_f64().unwrap_or(0.0);
    // SAFETY: a plain read on the main thread.
    let zoom = unsafe { view.pageZoom() };
    let point = NSPoint::new(number("x") * zoom, number("y") * zoom);
    let point = view.convertPoint_toView(point, None);
    let right = message["button"] == "right";
    // While a button is held, a move is a drag.
    let held = message["buttons"].as_u64().unwrap_or(0);
    let kind = match message["type"].as_str() {
        Some("mousePressed") if right => NSEventType::RightMouseDown,
        Some("mousePressed") => NSEventType::LeftMouseDown,
        Some("mouseReleased") if right => NSEventType::RightMouseUp,
        Some("mouseReleased") => NSEventType::LeftMouseUp,
        _ if held & 1 == 1 => NSEventType::LeftMouseDragged,
        _ if held & 2 == 2 => NSEventType::RightMouseDragged,
        _ => NSEventType::MouseMoved,
    };
    let Some(event) = event(view, kind, point, message) else {
        return;
    };
    let view: &NSView = view;
    match kind {
        NSEventType::LeftMouseDown => view.mouseDown(&event),
        NSEventType::LeftMouseUp => view.mouseUp(&event),
        NSEventType::LeftMouseDragged => view.mouseDragged(&event),
        NSEventType::RightMouseDown => view.rightMouseDown(&event),
        NSEventType::RightMouseUp => view.rightMouseUp(&event),
        NSEventType::RightMouseDragged => view.rightMouseDragged(&event),
        _ => view.mouseMoved(&event),
    }
}

fn event(
    view: &WKWebView,
    kind: NSEventType,
    point: NSPoint,
    message: &Value,
) -> Option<Retained<NSEvent>> {
    let held = message["modifiers"].as_u64().unwrap_or(0);
    let mut flags = NSEventModifierFlags::empty();
    for (bit, flag) in [
        (1, NSEventModifierFlags::Option),
        (2, NSEventModifierFlags::Control),
        (4, NSEventModifierFlags::Command),
        (8, NSEventModifierFlags::Shift),
    ] {
        if held & bit != 0 {
            flags |= flag;
        }
    }
    let clicks = message["clickCount"].as_i64().unwrap_or(1) as isize;
    NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind,
        point,
        flags,
        NSProcessInfo::processInfo().systemUptime(),
        view.window()?.windowNumber(),
        None,
        0,
        if kind == NSEventType::MouseMoved { 0 } else { clicks },
        1.0,
    )
}
