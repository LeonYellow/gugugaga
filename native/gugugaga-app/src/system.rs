//! What the backend needs to know about the computer, and the few system settings it changes.

use serde_json::Value;
use tao::event_loop::{EventLoopProxy, EventLoopWindowTarget};

use crate::backend::Backend;
use crate::UserEvent;

#[cfg(target_os = "macos")]
mod imp {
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
        NSArray, NSDictionary, NSDistributedNotificationCenter, NSNotification,
        NSNotificationCenter, NSNumber, NSRect, NSString, NSUserDefaults,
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

    pub fn perform_edit_action(name: &str) -> bool {
        let Some(main) = MainThreadMarker::new() else {
            return false;
        };
        let app = NSApplication::sharedApplication(main);
        let action = match name {
            "copy" => sel!(copy:),
            "cut" => sel!(cut:),
            "paste" => sel!(paste:),
            "pasteAndMatchStyle" => sel!(pasteAsPlainText:),
            "selectAll" => sel!(selectAll:),
            "undo" => sel!(undo:),
            "redo" => sel!(redo:),
            "delete" => sel!(delete:),
            _ => return false,
        };
        // SAFETY: each selector takes the sender, which may be nil.
        let sent = unsafe { app.sendAction_to_from(action, None, None) };
        sent || crate::desk::perform_edit_in_window(name)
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
            "app.policy" => {
                target.set_activation_policy_at_runtime(match message["name"].as_str() {
                    Some("accessory") => ActivationPolicy::Accessory,
                    Some("prohibited") => ActivationPolicy::Prohibited,
                    _ => ActivationPolicy::Regular,
                })
            }
            "app.hide" => app.hide(None),
            "app.show" => app.unhide(None),
            "app.activate" => app.activate(),
            "app.theme" => {
                let name = match message["name"].as_str() {
                    // SAFETY: constant AppKit appearance name.
                    Some("dark") => Some(unsafe { NSAppearanceNameDarkAqua }),
                    // SAFETY: constant AppKit appearance name.
                    Some("light") => Some(unsafe { NSAppearanceNameAqua }),
                    _ => None,
                };
                app.setAppearance(name.and_then(NSAppearance::appearanceNamed).as_deref());
                return Some(json!(is_dark()));
            }
            "app.action" => {
                let name = message["name"].as_str().unwrap_or_default();
                return Some(json!(perform_edit_action(name)));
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
        drop(observer);
    }
}

#[cfg(windows)]
mod imp {
    use serde_json::{json, Value};
    use std::sync::atomic::{AtomicU8, Ordering};
    use std::sync::OnceLock;
    use tao::event_loop::{EventLoopProxy, EventLoopWindowTarget};
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::RemoteDesktop::{
        WTSRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION,
    };
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, FlashWindowEx, GetCursorPos,
        GetForegroundWindow, GetMessageW, RegisterClassW, SetForegroundWindow, ShowWindow,
        TranslateMessage, FLASHWINFO, FLASHW_ALL, FLASHW_TIMERNOFG, HWND_MESSAGE, MSG,
        PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, SW_RESTORE, WM_DISPLAYCHANGE,
        WM_POWERBROADCAST, WM_SETTINGCHANGE, WM_WTSSESSION_CHANGE, WNDCLASSW, WTS_SESSION_LOCK,
        WTS_SESSION_UNLOCK,
    };

    use crate::backend::Backend;
    use crate::UserEvent;

    /// 0 = system, 1 = light, 2 = dark
    static THEME_OVERRIDE: AtomicU8 = AtomicU8::new(0);
    static OBSERVER_BACKEND: OnceLock<Backend> = OnceLock::new();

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

    fn system_is_dark() -> bool {
        use windows_sys::Win32::System::Registry::{
            RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
        };
        let subkey: Vec<u16> =
            "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
                .encode_utf16()
                .collect();
        let value_name: Vec<u16> = "AppsUseLightTheme\0".encode_utf16().collect();
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: reading per-user Windows theme preference from registry.
        unsafe {
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                KEY_READ,
                &raw mut key,
            ) != 0
                || key.is_null()
            {
                return true;
            }
            let mut val: u32 = 1;
            let mut len: u32 = std::mem::size_of::<u32>() as u32;
            let ok = RegQueryValueExW(
                key,
                value_name.as_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                (&raw mut val).cast(),
                &raw mut len,
            ) == 0;
            let _ = RegCloseKey(key);
            if ok {
                val == 0
            } else {
                true
            }
        }
    }

    fn is_dark() -> bool {
        match THEME_OVERRIDE.load(Ordering::Relaxed) {
            1 => false,
            2 => true,
            _ => system_is_dark(),
        }
    }

    fn languages() -> Vec<String> {
        use windows_sys::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
        let mut count: u32 = 0;
        let mut len: u32 = 0;
        // SAFETY: first call queries required UTF-16 buffer length.
        let ok = unsafe {
            GetUserPreferredUILanguages(
                MUI_LANGUAGE_NAME,
                &raw mut count,
                std::ptr::null_mut(),
                &raw mut len,
            ) != 0
        };
        if !ok || len == 0 {
            return vec!["en-US".into()];
        }
        let mut buf = vec![0u16; len as usize];
        // SAFETY: `buf` has length `len` elements.
        let ok = unsafe {
            GetUserPreferredUILanguages(
                MUI_LANGUAGE_NAME,
                &raw mut count,
                buf.as_mut_ptr(),
                &raw mut len,
            ) != 0
        };
        if !ok {
            return vec!["en-US".into()];
        }
        let out: Vec<String> = buf
            .split(|&c| c == 0)
            .filter(|part| !part.is_empty())
            .map(String::from_utf16_lossy)
            .collect();
        if out.is_empty() {
            vec!["en-US".into()]
        } else {
            out
        }
    }

    fn screens() -> Value {
        let mut list: Vec<(bool, Value)> = Vec::new();
        unsafe extern "system" fn callback(
            hmon: HMONITOR,
            _hdc: HDC,
            _rc: *mut RECT,
            lparam: LPARAM,
        ) -> BOOL {
            let list = &mut *(lparam.0 as *mut Vec<(bool, Value)>);
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(hmon, (&raw mut info.monitorInfo)).as_bool() {
                let mut dpi_x = 96u32;
                let mut dpi_y = 96u32;
                let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &raw mut dpi_x, &raw mut dpi_y);
                let scale = (dpi_x as f64 / 96.0).max(1.0);
                let rect_json = |r: RECT| {
                    json!({
                        "x": (r.left as f64 / scale).round(),
                        "y": (r.top as f64 / scale).round(),
                        "width": ((r.right - r.left) as f64 / scale).round(),
                        "height": ((r.bottom - r.top) as f64 / scale).round(),
                    })
                };
                let label_len = info
                    .szDevice
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(info.szDevice.len());
                let label = String::from_utf16_lossy(&info.szDevice[..label_len]);
                let primary = (info.monitorInfo.dwFlags & 1) != 0;
                list.push((
                    primary,
                    json!({
                        "id": hmon.0 as usize as u64,
                        "bounds": rect_json(info.monitorInfo.rcMonitor),
                        "workArea": rect_json(info.monitorInfo.rcWork),
                        "scaleFactor": scale,
                        "label": label,
                    }),
                ));
            }
            BOOL(1)
        }
        // SAFETY: `list` outlives `EnumDisplayMonitors`.
        unsafe {
            let _ =
                EnumDisplayMonitors(None, None, Some(callback), LPARAM((&raw mut list) as isize));
        }
        // Primary monitor first.
        list.sort_by_key(|(primary, _)| !*primary);
        let values: Vec<Value> = list.into_iter().map(|(_, v)| v).collect();
        if values.is_empty() {
            json!([{
                "id": 1,
                "bounds": { "x": 0, "y": 0, "width": 1440, "height": 900 },
                "workArea": { "x": 0, "y": 0, "width": 1440, "height": 860 },
                "scaleFactor": 1.0,
                "label": "DISPLAY1",
            }])
        } else {
            Value::Array(values)
        }
    }

    pub fn perform_edit_action(name: &str) -> bool {
        gugugaga_kit::win::perform_edit_action(name)
    }

    pub fn handle(
        op: &str,
        message: &Value,
        _target: &EventLoopWindowTarget<UserEvent>,
        proxy: &EventLoopProxy<UserEvent>,
    ) -> Option<Value> {
        match op {
            "system.screens" => return Some(screens()),
            "system.cursor" => {
                let mut pt = POINT::default();
                // SAFETY: `GetCursorPos` writes to valid stack `POINT`.
                let _ = unsafe { GetCursorPos(&raw mut pt) };
                return Some(json!({ "x": pt.x as f64, "y": pt.y as f64 }));
            }
            "app.badge" | "app.policy" => {}
            "app.bounce" => {
                // SAFETY: flashing foreground or main window gently on taskbar.
                unsafe {
                    let hwnd = GetForegroundWindow();
                    if !hwnd.0.is_null() {
                        let info = FLASHWINFO {
                            cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
                            hwnd,
                            dwFlags: FLASHW_ALL | FLASHW_TIMERNOFG,
                            uCount: if message["critical"] == true { 5 } else { 2 },
                            dwTimeout: 0,
                        };
                        let _ = FlashWindowEx(&raw const info);
                    }
                }
            }
            "app.hide" => {}
            "app.show" | "app.activate" => {
                // SAFETY: restoring foreground window if available.
                unsafe {
                    let hwnd = GetForegroundWindow();
                    if !hwnd.0.is_null() {
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                        let _ = SetForegroundWindow(hwnd);
                    }
                }
            }
            "app.theme" => {
                THEME_OVERRIDE.store(
                    match message["name"].as_str() {
                        Some("light") => 1,
                        Some("dark") => 2,
                        _ => 0,
                    },
                    Ordering::Relaxed,
                );
                return Some(json!(is_dark()));
            }
            "app.action" => {
                let name = message["name"].as_str().unwrap_or_default();
                return Some(json!(perform_edit_action(name)));
            }
            "system.media-status" => return Some(json!("granted")),
            "system.media-ask" => {
                if let Some(id) = message["id"].as_u64() {
                    let _ = proxy.send_event(UserEvent::Reply(id, json!(true)));
                    return None;
                }
            }
            "system.accessibility" => return Some(json!(true)),
            _ => eprintln!("[app] unknown request {op}"),
        }
        Some(Value::Null)
    }

    pub fn observe(_proxy: &EventLoopProxy<UserEvent>, backend: &Backend) {
        let _ = OBSERVER_BACKEND.set(backend.clone());
        std::thread::spawn(|| {
            unsafe extern "system" fn wnd_proc(
                hwnd: HWND,
                msg: u32,
                wparam: WPARAM,
                lparam: LPARAM,
            ) -> LRESULT {
                if let Some(backend) = OBSERVER_BACKEND.get() {
                    match msg {
                        WM_POWERBROADCAST => match wparam.0 as u32 {
                            PBT_APMSUSPEND => {
                                backend.event(&json!({ "ev": "power", "name": "suspend" }));
                            }
                            PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => {
                                backend.event(&json!({ "ev": "power", "name": "resume" }));
                            }
                            _ => {}
                        },
                        WM_WTSSESSION_CHANGE => match wparam.0 as u32 {
                            WTS_SESSION_LOCK => {
                                backend.event(&json!({ "ev": "power", "name": "lock-screen" }));
                            }
                            WTS_SESSION_UNLOCK => {
                                backend.event(&json!({ "ev": "power", "name": "unlock-screen" }));
                            }
                            _ => {}
                        },
                        WM_DISPLAYCHANGE => {
                            backend.event(&json!({ "ev": "screens", "screens": screens() }));
                        }
                        WM_SETTINGCHANGE => {
                            backend.event(&theme());
                        }
                        _ => {}
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }

            // SAFETY: creating a message-only Win32 window on its own dedicated thread.
            unsafe {
                let Ok(hinst) = GetModuleHandleW(None) else {
                    return;
                };
                let class_name: Vec<u16> = "GuguGagaSystemObserver\0".encode_utf16().collect();
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(wnd_proc),
                    hInstance: hinst.into(),
                    lpszClassName: windows::core::PCWSTR(class_name.as_ptr()),
                    ..Default::default()
                };
                let _ = RegisterClassW(&wc);
                let Ok(hwnd) = CreateWindowExW(
                    Default::default(),
                    windows::core::PCWSTR(class_name.as_ptr()),
                    windows::core::PCWSTR(class_name.as_ptr()),
                    Default::default(),
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    Some(hinst.into()),
                    None,
                ) else {
                    return;
                };
                let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
                let mut m = MSG::default();
                while GetMessageW(&raw mut m, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&raw const m);
                    let _ = DispatchMessageW(&raw const m);
                }
            }
        });
    }
}

pub fn hello(background: bool) -> Value {
    imp::hello(background)
}

pub fn theme() -> Value {
    imp::theme()
}

pub fn handle(
    op: &str,
    message: &Value,
    target: &EventLoopWindowTarget<UserEvent>,
    proxy: &EventLoopProxy<UserEvent>,
) -> Option<Value> {
    imp::handle(op, message, target, proxy)
}

pub fn perform_edit_action(name: &str) -> bool {
    imp::perform_edit_action(name)
}

pub fn observe(proxy: &EventLoopProxy<UserEvent>, backend: &Backend) {
    imp::observe(proxy, backend);
}
