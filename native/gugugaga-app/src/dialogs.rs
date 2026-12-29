//! System dialogs. Each replies once the user has answered.

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSControlStateValueOn, NSModalResponse,
    NSModalResponseOK, NSOpenPanel, NSSavePanel, NSWindow,
};
use objc2_foundation::{NSArray, NSString, NSURL};
use serde_json::{json, Value};
use std::path::Path;
use tao::event_loop::EventLoopProxy;

use crate::windows::Windows;
use crate::UserEvent;

pub fn handle(
    op: &str,
    message: &Value,
    windows: &Windows,
    proxy: &EventLoopProxy<UserEvent>,
) -> Option<Value> {
    let main = MainThreadMarker::new()?;
    let id = message["id"].as_u64()?;
    let parent = windows.ns_window(&message["win"]);
    match op {
        "dialog.open" => open(message, parent, proxy.clone(), id, main),
        "dialog.save" => save(message, parent, proxy.clone(), id, main),
        "dialog.message" => ask(message, parent, proxy.clone(), id, main),
        _ => return Some(Value::Null),
    }
    None
}

fn open(
    message: &Value,
    parent: Option<Retained<NSWindow>>,
    proxy: EventLoopProxy<UserEvent>,
    id: u64,
    main: MainThreadMarker,
) {
    let panel = NSOpenPanel::openPanel(main);
    let has = |name: &str| {
        message["properties"]
            .as_array()
            .is_some_and(|all| all.iter().any(|it| it == name))
    };
    panel.setCanChooseFiles(has("openFile") || !has("openDirectory"));
    panel.setCanChooseDirectories(has("openDirectory"));
    panel.setAllowsMultipleSelection(has("multiSelections"));
    panel.setResolvesAliases(!has("noResolveAliases"));
    configure(&panel, message);
    panel.setCanCreateDirectories(has("createDirectory"));
    panel.setShowsHiddenFiles(has("showHiddenFiles"));
    panel.setTreatsFilePackagesAsDirectories(has("treatPackageAsDirectory"));

    let answered = panel.clone();
    let done = RcBlock::new(move |response: NSModalResponse| {
        let paths: Vec<String> = if response == NSModalResponseOK {
            answered
                .URLs()
                .iter()
                .filter_map(|url| path(&url))
                .collect()
        } else {
            Vec::new()
        };
        let answer = json!({ "canceled": paths.is_empty(), "filePaths": paths });
        let _ = proxy.send_event(UserEvent::Reply(id, answer));
    });
    match parent {
        Some(window) => panel.beginSheetModalForWindow_completionHandler(&window, &done),
        None => panel.beginWithCompletionHandler(&done),
    }
}

fn save(
    message: &Value,
    parent: Option<Retained<NSWindow>>,
    proxy: EventLoopProxy<UserEvent>,
    id: u64,
    main: MainThreadMarker,
) {
    let panel = NSSavePanel::savePanel(main);
    configure(&panel, message);
    panel.setCanCreateDirectories(true);
    if let Some(name) = message["defaultPath"]
        .as_str()
        .filter(|path| !Path::new(path).is_dir())
        .and_then(|path| Path::new(path).file_name()?.to_str())
    {
        panel.setNameFieldStringValue(&NSString::from_str(name));
    }
    let answered = panel.clone();
    let done = RcBlock::new(move |response: NSModalResponse| {
        let chosen = (response == NSModalResponseOK)
            .then(|| answered.URL().and_then(|url| path(&url)))
            .flatten();
        let answer = json!({ "canceled": chosen.is_none(), "filePath": chosen });
        let _ = proxy.send_event(UserEvent::Reply(id, answer));
    });
    match parent {
        Some(window) => panel.beginSheetModalForWindow_completionHandler(&window, &done),
        None => panel.beginWithCompletionHandler(&done),
    }
}

/// What an open panel and a save panel share.
fn configure(panel: &NSSavePanel, message: &Value) {
    if let Some(text) = message["title"].as_str().filter(|it| !it.is_empty()) {
        panel.setTitle(Some(&NSString::from_str(text)));
    }
    if let Some(text) = message["message"].as_str() {
        panel.setMessage(Some(&NSString::from_str(text)));
    }
    if let Some(text) = message["buttonLabel"].as_str().filter(|it| !it.is_empty()) {
        panel.setPrompt(Some(&NSString::from_str(text)));
    }
    if let Some(directory) = message["defaultPath"].as_str().and_then(start_directory) {
        panel.setDirectoryURL(Some(&NSURL::fileURLWithPath(&NSString::from_str(
            &directory,
        ))));
    }
    let extensions: Vec<_> = message["filters"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|filter| filter["extensions"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .collect();
    if !extensions.is_empty() && !extensions.contains(&"*") {
        let names: Vec<_> = extensions.iter().map(|it| NSString::from_str(it)).collect();
        // Its replacement needs a type the system knows for every extension, which most lack.
        #[allow(deprecated)]
        panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&names)));
    }
}

fn start_directory(path: &str) -> Option<String> {
    let path = Path::new(path);
    let directory = if path.is_dir() { path } else { path.parent()? };
    directory
        .is_dir()
        .then(|| directory.to_string_lossy().into_owned())
}

fn path(url: &NSURL) -> Option<String> {
    url.path().map(|path| path.to_string())
}

fn ask(
    message: &Value,
    parent: Option<Retained<NSWindow>>,
    proxy: EventLoopProxy<UserEvent>,
    id: u64,
    main: MainThreadMarker,
) {
    let alert = NSAlert::new(main);
    alert.setAlertStyle(match message["type"].as_str() {
        Some("error") => NSAlertStyle::Critical,
        Some("warning") => NSAlertStyle::Warning,
        _ => NSAlertStyle::Informational,
    });
    alert.setMessageText(&NSString::from_str(
        message["message"].as_str().unwrap_or_default(),
    ));
    if let Some(detail) = message["detail"].as_str() {
        alert.setInformativeText(&NSString::from_str(detail));
    }
    let cancel = message["cancelId"].as_u64();
    let default = message["defaultId"].as_u64();
    for (index, label) in message["buttons"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let button = alert.addButtonWithTitle(&NSString::from_str(label.as_str().unwrap_or("OK")));
        let index = index as u64;
        if Some(index) == default {
            button.setKeyEquivalent(&NSString::from_str("\r"));
        } else if Some(index) == cancel {
            button.setKeyEquivalent(&NSString::from_str("\u{1b}"));
        } else if index == 0 && default.is_some() {
            button.setKeyEquivalent(&NSString::from_str(""));
        }
    }
    if let Some(label) = message["checkboxLabel"].as_str() {
        alert.setShowsSuppressionButton(true);
        if let Some(checkbox) = alert.suppressionButton() {
            checkbox.setTitle(&NSString::from_str(label));
            if message["checkboxChecked"].as_bool().unwrap_or(false) {
                checkbox.setState(NSControlStateValueOn);
            }
        }
    }
    let answered = alert.clone();
    let done = RcBlock::new(move |response: NSModalResponse| {
        let checked = answered
            .suppressionButton()
            .is_some_and(|checkbox| checkbox.state() == NSControlStateValueOn);
        let answer = json!({
            "response": (response - NSAlertFirstButtonReturn).max(0),
            "checkboxChecked": checked,
        });
        let _ = proxy.send_event(UserEvent::Reply(id, answer));
    });
    match parent.filter(|window| window.isVisible()) {
        Some(window) => {
            alert.beginSheetModalForWindow_completionHandler(&window, Some(&done));
        }
        None => done.call((alert.runModal(),)),
    }
}
