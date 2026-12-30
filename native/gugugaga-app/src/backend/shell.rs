//! The window, the menu bar, the clipboard, and opening things in other programs.

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use super::{wire, Answer, Backend, Call, Reply, MAIN};
use crate::host::lock;

pub const VERSION: &str = "0.1.3";
/// Where pasted pictures wait for the program they were pasted into, and where those are kept that a
/// chat can name for as long as it lives.
const PASTE_FOLDER: &str = "gugugaga-pastes";
const KEPT_PASTES: &str = "native-chat-pastes";

/// What the native window currently has on screen, for deciding whether a notice is needed.
#[derive(Default)]
struct Viewing {
    known: bool,
    workspace: Option<String>,
    in_room: bool,
    panes: HashSet<String>,
}

#[derive(Default)]
pub struct Shell {
    dark: AtomicBool,
    languages: Mutex<Vec<String>>,
    screen: Mutex<Value>,
    /// What each window was last like.
    windows: Mutex<HashMap<u32, Value>>,
    viewing: Mutex<Viewing>,
    loaded: AtomicBool,
    quitting: AtomicBool,
    open: AtomicBool,
    /// The menu bar of the native interface.
    menu: Mutex<Value>,
}

impl Shell {
    pub fn languages(&self) -> Vec<String> {
        lock(&self.languages).clone()
    }
    pub fn is_focused(&self) -> bool {
        lock(&self.windows).values().any(|it| it["focused"] == true)
    }
    pub fn has_focus(&self, window: u32) -> bool {
        self.window(window)["focused"] == true
    }
    pub fn note_viewing(&self, workspace: Option<String>, in_room: bool, panes: HashSet<String>) {
        *lock(&self.viewing) = Viewing {
            known: true,
            workspace,
            in_room,
            panes,
        };
    }
    /// Whether the native window is currently showing `workspace` (and `pane`, if given).
    pub fn is_viewing(&self, workspace: &str, pane: Option<&str>) -> Option<bool> {
        let viewing = lock(&self.viewing);
        if !viewing.known {
            return None;
        }
        let same = viewing.in_room && viewing.workspace.as_deref() == Some(workspace);
        Some(match pane {
            Some(pane) => same && viewing.panes.contains(pane),
            None => same,
        })
    }
    fn window(&self, window: u32) -> Value {
        lock(&self.windows)
            .get(&window)
            .cloned()
            .unwrap_or_default()
    }
    /// The native interface is there and can be used.
    pub fn ready(&self) {
        self.loaded.store(true, Ordering::Release);
    }
    pub fn is_dark(&self) -> bool {
        self.dark.load(Ordering::Relaxed)
    }
    pub fn is_loaded(&self) -> bool {
        self.loaded.load(Ordering::Acquire)
    }
}

/// What the main thread reports. It must not be kept waiting.
pub fn event(backend: &Backend, message: &Value) {
    let shell = &backend.shell;
    match message["ev"].as_str().unwrap_or_default() {
        "hello" => {
            shell.dark.store(message["dark"] == true, Ordering::Relaxed);
            *lock(&shell.languages) =
                serde_json::from_value(message["languages"].clone()).unwrap_or_default();
            *lock(&shell.screen) = message["screens"][0]["workArea"].clone();
            let theme = backend.preferences.setting("theme");
            if theme != "system" {
                backend.tell_shell(json!({ "op": "app.theme", "name": theme }));
            }
            if backend.background {
                backend.tell_shell(json!({ "op": "app.policy", "name": "accessory" }));
            }
            set_menu(backend);
            open_main_window(backend);
        }
        "theme" => {
            shell.dark.store(message["dark"] == true, Ordering::Relaxed);
            backend.emit(MAIN, "gugugaga:theme", &json!([message["dark"] == true]));
        }
        "activate" => {
            if message["hasVisibleWindows"] != true {
                open_main_window(backend);
            }
        }
        "window" => {
            let win = message["win"].as_u64().map_or(MAIN, |it| it as u32);
            let state = message["state"].clone();
            let before = lock(&shell.windows)
                .insert(win, state.clone())
                .unwrap_or_default();
            if before["focused"] != state["focused"] {
                let focused = json!([state["focused"]]);
                backend.emit(win, "window:active-changed", &focused);
                if win == MAIN && state["focused"] == true {
                    super::keybindings::look_again(backend);
                    super::attention::came_back(backend);
                }
            }
            if before["visible"] != state["visible"] {
                backend.emit(win, "window:shown-changed", &json!([state["visible"]]));
                if before["visible"] == false && state["visible"] == true {
                    backend.emit(win, "system:resumed", &json!([]));
                }
            }
            if win == MAIN
                && state["maximized"] != true
                && state["fullscreen"] != true
                && !backend.background
            {
                let bounds = json!({
                    "x": state["x"], "y": state["y"],
                    "width": state["width"], "height": state["height"],
                });
                if backend.preferences.ui()["windowBounds"] != bounds {
                    let update = json!({ "windowBounds": bounds });
                    backend.preferences.change_ui(&update);
                }
            }
            if before["fullscreen"] != state["fullscreen"] {
                backend.emit(
                    win,
                    "window:fullscreen-changed",
                    &json!([state["fullscreen"]]),
                );
            }
        }
        "window-close" => request_close(backend, MAIN),
        "window-closed" => {
            lock(&shell.windows).remove(&MAIN);
            shell.open.store(false, Ordering::Release);
            shell.loaded.store(false, Ordering::Release);
            backend.window_closed(MAIN);
            if shell.quitting.load(Ordering::Acquire) {
                exit(backend);
            }
        }
        "menu" => choose(backend, message["item"].as_str().unwrap_or_default()),
        "power" => {
            let name = message["name"].as_str().unwrap_or_default();
            if matches!(name, "resume" | "unlock-screen" | "user-did-become-active") {
                backend.emit_all("system:resumed", &json!([]));
            }
        }
        "notification" => {
            super::notices::chosen(backend, message["id"].as_str().unwrap_or_default());
        }
        "opened" => {}
        _ => {}
    }
}

fn open_main_window(backend: &Backend) {
    let shell = &backend.shell;
    if shell.open.swap(true, Ordering::AcqRel) {
        backend.tell_shell(json!({ "op": "window.show", "win": MAIN }));
        return;
    }
    let bounds = bounds(backend);
    backend.window_opened(MAIN);
    backend.tell_shell(json!({
        "op": "window.create",
        "win": MAIN,
        "native": true,
        "title": "GuguGaga",
        "x": bounds["x"], "y": bounds["y"],
        "width": bounds["width"], "height": bounds["height"],
        "minWidth": 720, "minHeight": 420,
        "hiddenTitle": true,
        "trafficLights": { "x": 16, "y": 12 },
        "color": if shell.is_dark() { "#0a0a0a" } else { "#ffffff" },
    }));
    backend.tell_shell(json!({ "op": "window.show", "win": MAIN }));
}

/// Where the main window goes: where it was, or all over the screen.
fn bounds(backend: &Backend) -> Value {
    let saved = backend.preferences.ui()["windowBounds"].clone();
    if saved["width"].as_f64().is_some_and(|width| width > 600.0) {
        return saved;
    }
    let area = lock(&backend.shell.screen).clone();
    json!({ "width": area["width"], "height": area["height"] })
}

/// Shows the app to a user who opened it again.
pub fn come_forward(backend: &Backend) {
    open_main_window(backend);
    if !backend.background {
        backend.tell_shell(json!({ "op": "app.activate" }));
    }
}

/// The interface saves what it must, or asks to stay, before its window goes.
fn request_close(backend: &Backend, window: u32) {
    let shell = &backend.shell;
    if !shell.is_loaded() {
        backend.tell_shell(json!({ "op": "window.destroy", "win": window }));
        return;
    }
    let quitting = shell.quitting.load(Ordering::Acquire);
    let request = json!([{ "isQuitting": quitting, "requestId": super::now() }]);
    backend.emit(window, "window:close-requested", &request);
}

fn quit(backend: &Backend) {
    backend.shell.quitting.store(true, Ordering::Release);
    leave(backend);
}

fn leave(backend: &Backend) {
    if backend.shell.open.load(Ordering::Acquire) {
        request_close(backend, MAIN);
    } else {
        exit(backend);
    }
}

fn exit(backend: &Backend) {
    backend.chats.stop();
    backend.flush();
    backend.tell_shell(json!({ "op": "app.exit", "code": 0 }));
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let window = call.window;
    let shell = &backend.shell;
    Reply::ok(match call.channel.as_str() {
        "app:getSystemLanguageDetection" => {
            let tag = shell.languages().into_iter().next().unwrap_or_default();
            json!({ "detectedTag": tag, "status": "supported", "locale": locale(&tag), "source": "native" })
        }
        "app:getIdentity" => json!({ "name": "GuguGaga", "isDev": false }),
        "app:getKeyboardInputSourceId" => return Reply::later(|| Ok(input_source())),
        "app:getLocalHostname" => {
            #[cfg(windows)]
            return Reply::later(|| {
                if let Ok(name) = std::env::var("COMPUTERNAME") {
                    if !name.trim().is_empty() {
                        return Ok(json!(name.trim()));
                    }
                }
                run("hostname", &[])
            });
            #[cfg(not(windows))]
            return Reply::later(|| run("/bin/hostname", &["-s"]));
        }
        "app:stage-before-unload-sync" => {
            let capture = call.arg(0);
            for part in capture["sessions"].as_array().into_iter().flatten() {
                if part["hostId"].as_str().is_none_or(|host| host == "local") {
                    backend.session.patch(&part["state"], &Value::Null);
                }
            }
            if capture["ui"].is_object() {
                backend.preferences.change_ui(&capture["ui"]);
            }
            json!({ "ok": true })
        }
        "app:await-before-unload-checkpoint" => {
            backend.flush();
            json!({ "ok": true })
        }
        "app:quit" => {
            quit(backend);
            return Reply::done();
        }
        "window:isActive" => json!(shell.is_focused()),
        "window:isShown" => json!(shell.window(window)["visible"] != false),
        "window:isMaximized" => json!(shell.window(window)["maximized"] == true),
        "window:minimize" => {
            backend.tell_shell(json!({ "op": "window.minimize", "win": window }));
            return Reply::done();
        }
        "window:maximize" => {
            let on = shell.window(window)["maximized"] != true;
            backend.tell_shell(json!({ "op": "window.maximize", "win": window, "on": on }));
            return Reply::done();
        }
        "window:request-close" => {
            request_close(backend, window.max(MAIN));
            return Reply::done();
        }
        "window:confirm-close" => {
            backend.flush();
            backend.tell_shell(json!({ "op": "window.destroy", "win": window }));
            return Reply::done();
        }
        "window:close-cancelled" => {
            shell.quitting.store(false, Ordering::Release);
            return Reply::done();
        }
        "gugugaga:focus" => {
            backend.tell_shell(json!({ "op": "window.focus", "win": window }));
            return Reply::done();
        }
        "window:close-request-received"
        | "history-swipe:availability"
        | "crashReports:recordBreadcrumb"
        | "crashReports:recordRendererError"
        | "nativeChat:publishVisualGuestTheme"
        | "app:native-unload-received"
        | "app:native-unload-prepared"
        | "app:setWindowMaterialSuppressed"
        | "ui:sleepingMailSnapshot"
        | "ui:sleepingMailAvailability"
        | "ui:sync-window-chrome"
        | "ui:window-revealed"
        | "ui:setTerminalInputFocused"
        | "ui:setFloatingFocus"
        | "ui:setMarkdownEditorFocused"
        | "ui:setSandboxedFrameFocused"
        | "ui:setShortcutRecorderFocused" => return Reply::done(),
        "app:setUnreadDockBadgeCount" => {
            let count = call.arg(0).as_u64().unwrap_or(0);
            let text = if count > 0 {
                json!(count.to_string())
            } else {
                Value::Null
            };
            backend.tell_shell(json!({ "op": "app.badge", "text": text }));
            return Reply::done();
        }
        "ui:performNativePaste" => {
            backend.tell_shell(json!({ "op": "app.action", "name": "paste" }));
            return Reply::done();
        }
        "ui:performNativeSelectionAction" => {
            backend.tell_shell(json!({ "op": "app.action", "name": call.arg(0) }));
            json!(true)
        }
        "updater:getVersion" => json!(VERSION),
        "updater:check" => {
            backend.emit(
                window,
                "updater:status",
                &json!([{ "state": "not-available", "userInitiated": true }]),
            );
            return Reply::done();
        }
        "shell:openUrl" | "shell:openMailto" | "shell:openForwardedUrl" => {
            let url = call.arg(0).as_str().unwrap_or(call.text("url"));
            open_link(url);
            return Reply::done();
        }
        "shell:pathExists" => json!(path(call.arg(0)).exists()),
        "shell:pathsExist" => call
            .arg(0)
            .as_array()
            .into_iter()
            .flatten()
            .map(|it| path(it).exists())
            .collect(),
        "shell:openPath" | "shell:openFilePath" | "shell:openFileUri" => {
            let target = call.arg(0).as_str().unwrap_or_default().to_owned();
            return Reply::later(move || open(&[&target]));
        }
        "shell:openInFileManager" => {
            let target = path(call.arg(0));
            return Reply::later(move || open(&["-R", &target.to_string_lossy()]));
        }
        "shell:openInExternalEditor" => {
            let target = path(call.arg(0)).to_string_lossy().into_owned();
            let command = call.arg(1).as_str().unwrap_or("code").to_owned();
            return Reply::later(move || {
                #[cfg(windows)]
                {
                    let words = super::projects::split_shell_words(&command);
                    let program = words.first().map(String::as_str).unwrap_or("code");
                    let mut cmd = super::programs::command(program);
                    if words.len() > 1 {
                        cmd.args(&words[1..]);
                    }
                    cmd.arg(&target)
                        .stdin(Stdio::null())
                        .spawn()
                        .map(|_| json!({ "ok": true }))
                        .map_err(|error| error.to_string())
                }
                #[cfg(not(windows))]
                {
                    Command::new("/bin/zsh")
                        .args(["-lc", "exec $0 \"$1\"", &command, &target])
                        .stdin(Stdio::null())
                        .spawn()
                        .map(|_| json!({ "ok": true }))
                        .map_err(|error| error.to_string())
                }
            });
        }
        channel if channel.starts_with("shell:pick") => return pick(backend, call),
        channel if channel.starts_with("clipboard:") => return clipboard(backend, call),
        _ => return None,
    })
}

fn path(value: &Value) -> PathBuf {
    let text = value.as_str().or_else(|| value["path"].as_str());
    PathBuf::from(text.unwrap_or_default())
}

fn run(program: &str, args: &[&str]) -> Answer {
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null());
    crate::platform::hide_console(&mut cmd);
    let output = cmd.output().map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(json!(String::from_utf8_lossy(&output.stdout).trim_end()))
    } else {
        Err(String::from_utf8_lossy(&output.stderr)
            .trim_end()
            .to_owned())
    }
}

pub fn open(args: &[&str]) -> Answer {
    if let Some(note) = NOTES.get() {
        let line = format!("{}\n", args.join(" "));
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(note);
        let _ = file.and_then(|mut it| it.write_all(line.as_bytes()));
        return Ok(json!({ "ok": true }));
    }
    #[cfg(target_os = "macos")]
    {
        run("/usr/bin/open", args).map(|_| json!({ "ok": true }))
    }
    #[cfg(windows)]
    {
        if args.first() == Some(&"-R") {
            let target = args.get(1).copied().unwrap_or_default();
            if target.is_empty() {
                return Ok(json!({ "ok": true }));
            }
            use std::os::windows::process::CommandExt;
            let mut cmd = Command::new("explorer.exe");
            let arg = format!("/select,\"{}\"", target.replace('/', "\\"));
            cmd.raw_arg(arg).stdin(Stdio::null());
            cmd.spawn().map_err(|error| error.to_string())?;
            return Ok(json!({ "ok": true }));
        }
        let target = args.last().copied().unwrap_or_default();
        if target.is_empty() {
            return Ok(json!({ "ok": true }));
        }
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let verb: Vec<u16> = "open\0".encode_utf16().collect();
        let file: Vec<u16> = std::ffi::OsStr::new(target)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `verb` and `file` are NUL-terminated UTF-16 strings valid for the call.
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        } as isize;
        if result > 32 {
            Ok(json!({ "ok": true }))
        } else {
            Err(format!("Failed to open '{target}' (code {result})"))
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let target = args.last().copied().unwrap_or_default();
        run("xdg-open", &[target]).map(|_| json!({ "ok": true }))
    }
}

/// Where an unattended run writes down what it would have opened, since nothing may come up on the
/// user's screen then.
static NOTES: OnceLock<PathBuf> = OnceLock::new();

pub fn only_note(folder: &Path) {
    let _ = NOTES.set(folder.join("opened.txt"));
}

/// Opens a link in the user's browser. Other programs' private links need a click there anyway.
pub fn open_link(url: &str) {
    if ["http://", "https://", "mailto:"]
        .iter()
        .any(|it| url.starts_with(it))
    {
        let url = url.to_owned();
        std::thread::spawn(move || open(&[&url]));
    }
}

fn locale(tag: &str) -> &'static str {
    const KNOWN: [&str; 9] = ["ja", "ko", "es", "fr", "de", "pt", "ru", "tr", "en"];
    let lower = tag.to_lowercase();
    if lower.starts_with("zh") {
        let traditional = ["hant", "tw", "hk", "mo"]
            .iter()
            .any(|it| lower.contains(it));
        return if traditional { "zh-Hant" } else { "zh" };
    }
    KNOWN
        .into_iter()
        .find(|it| lower.starts_with(it))
        .unwrap_or("en")
}

fn input_source() -> Value {
    #[cfg(target_os = "macos")]
    {
        run(
            "/usr/bin/defaults",
            &[
                "read",
                "com.apple.HIToolbox",
                "AppleCurrentKeyboardLayoutInputSourceID",
            ],
        )
        .unwrap_or_default()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Value::Null
    }
}

/// The families installed on this computer, for the font settings.
pub fn fonts() -> Vec<String> {
    #[cfg(target_os = "macos")]
    {
        let folders = [
            "/System/Library/Fonts",
            "/System/Library/Fonts/Supplemental",
            "/Library/Fonts",
        ];
        let home = std::env::var("HOME").unwrap_or_default() + "/Library/Fonts";
        let mut names: Vec<String> = folders
            .into_iter()
            .chain([home.as_str()])
            .filter_map(|folder| std::fs::read_dir(folder).ok())
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = Path::new(&entry.file_name())
                    .file_stem()?
                    .to_string_lossy()
                    .into_owned();
                // Weights and styles are files of the same family.
                let family = name.split(['-', '_']).next()?.trim().to_owned();
                (!family.is_empty() && !family.starts_with('.')).then_some(family)
            })
            .collect();
        names.sort_unstable();
        names.dedup();
        names
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Registry::{
            RegCloseKey, RegEnumValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
            KEY_READ,
        };
        let mut names = Vec::new();
        let subkey: Vec<u16> = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Fonts\0"
            .encode_utf16()
            .collect();
        for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
            let mut key: HKEY = std::ptr::null_mut();
            // SAFETY: valid registry root and NUL-terminated subkey.
            let opened = unsafe { RegOpenKeyExW(root, subkey.as_ptr(), 0, KEY_READ, &raw mut key) };
            if opened != 0 || key.is_null() {
                continue;
            }
            let mut index = 0u32;
            let mut name_buf = [0u16; 512];
            loop {
                let mut name_len = name_buf.len() as u32;
                // SAFETY: `key` is an open HKEY and `name_buf` has `name_len` elements.
                let res = unsafe {
                    RegEnumValueW(
                        key,
                        index,
                        name_buf.as_mut_ptr(),
                        &raw mut name_len,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    )
                };
                if res != 0 {
                    break;
                }
                index += 1;
                let raw = String::from_utf16_lossy(&name_buf[..name_len as usize]);
                let base = raw.split(" (").next().unwrap_or(&raw);
                for part in base.split(" & ") {
                    let family = part.trim();
                    if !family.is_empty() {
                        names.push(family.to_owned());
                    }
                }
            }
            // SAFETY: closing the successfully opened registry key.
            unsafe {
                let _ = RegCloseKey(key);
            }
        }
        names.sort_unstable();
        names.dedup();
        names
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Vec::new()
    }
}

fn pick(backend: &Backend, call: &Call) -> Option<Reply> {
    let options = call.arg(0);
    let start = options["defaultPath"].as_str().or_else(|| options.as_str());
    if call.channel == "shell:pickSavePath" {
        let message = json!({
            "op": "dialog.save", "win": call.window, "defaultPath": start,
        });
        let backend = backend.clone();
        return Reply::later(move || {
            let chosen = backend.ask_shell(message);
            Ok(chosen["filePath"].clone())
        });
    }
    let kinds: &[&str] = match call.channel.as_str() {
        "shell:pickImage" | "shell:pickRepoIconImage" => {
            &["png", "jpg", "jpeg", "gif", "webp", "svg", "icns", "ico"]
        }
        "shell:pickAudio" => &["mp3", "wav", "m4a", "aiff", "ogg", "flac"],
        _ => &[],
    };
    let folder = call.channel == "shell:pickDirectory";
    let many = call.channel == "shell:pickAttachments";
    let is_icon = call.channel == "shell:pickRepoIconImage";
    let is_program = call.channel == "shell:pickProgram";
    let mut properties = vec![if folder { "openDirectory" } else { "openFile" }];
    if folder {
        properties.push("createDirectory");
    }
    if many {
        properties.push("multiSelections");
    }
    if is_program {
        properties.push("showHiddenFiles");
    }
    let mut message = json!({
        "op": "dialog.open", "win": call.window, "properties": properties, "defaultPath": start,
    });
    if !kinds.is_empty() {
        message["filters"] = json!([{ "name": "", "extensions": kinds }]);
    }
    let backend = backend.clone();
    Reply::later(move || {
        let chosen = backend.ask_shell(message);
        let files = chosen["filePaths"].as_array().cloned().unwrap_or_default();
        if many {
            return Ok(Value::Array(files));
        }
        let file = files.into_iter().next().unwrap_or_default();
        Ok(match file.as_str().filter(|_| is_icon) {
            Some(path) => super::projects::icons::chosen(path),
            None => file,
        })
    })
}

fn clipboard(backend: &Backend, call: &Call) -> Option<Reply> {
    let first = call.arg(0).clone();
    let backend = backend.clone();
    let read = move |backend: &Backend| backend.ask_shell(json!({ "op": "clipboard.read" }));
    match call.channel.as_str() {
        "clipboard:readText" => {
            Reply::later(move || Ok(json!(read(&backend)["text"].as_str().unwrap_or_default())))
        }
        "clipboard:readPasteContent" => Reply::later(move || {
            let content = read(&backend);
            let html = content["html"].as_str().unwrap_or_default();
            let links = first["linkHtml"] == true && html.contains("href");
            Ok(json!({
                "text": content["text"].as_str().unwrap_or_default(),
                "filePaths": content["files"],
                "linkHtml": if links { html } else { "" },
                "hasImage": content["png"].is_string(),
            }))
        }),
        "clipboard:readSelectionText" => Reply::ok(json!("")),
        "clipboard:hasImage" => Reply::later(move || Ok(json!(read(&backend)["png"].is_string()))),
        "clipboard:readImageThumbnail" => Reply::later(move || {
            Ok(match read(&backend)["png"].as_str() {
                Some(png) => json!({ "dataUrl": format!("data:image/png;base64,{png}") }),
                None => Value::Null,
            })
        }),
        "clipboard:saveImageAsTempFile" => Reply::later(move || {
            let png = wire::as_bytes(&first["png"])
                .or_else(|| STANDARD.decode(read(&backend)["png"].as_str()?).ok());
            let Some(png) = png else {
                return Ok(Value::Null);
            };
            let folder = if first["keep"] == true {
                backend.data.join(KEPT_PASTES)
            } else {
                std::env::temp_dir().join(PASTE_FOLDER)
            };
            save_paste(&folder, "png", &png)
        }),
        "clipboard:savePastedTextAsFile" => Reply::later(move || {
            let text = first["text"].as_str().unwrap_or_default();
            if first["keep"] == true {
                let folder = backend.data.join(KEPT_PASTES);
                let file = folder.join(format!(
                    "gugugaga-paste-{}-{}.txt",
                    super::now(),
                    &super::new_id()[..8]
                ));
                super::document::write_whole(&file, text.as_bytes())
                    .map_err(|error| error.to_string())?;
                Ok(json!(file))
            } else {
                let folder = std::env::temp_dir().join(PASTE_FOLDER);
                save_paste(&folder, "txt", text.as_bytes())
            }
        }),
        "clipboard:writeText"
        | "clipboard:writeTerminalText"
        | "clipboard:writeSecretText"
        | "clipboard:writeSelectionText" => Reply::later(move || {
            let text = first.as_str().or_else(|| first["text"].as_str());
            backend.ask_shell(json!({ "op": "clipboard.write", "text": text }));
            Ok(wire::undefined())
        }),
        "clipboard:writeImage" => Reply::later(move || {
            let data = first.as_str().or_else(|| first["dataUrl"].as_str());
            let png = data
                .and_then(|url| url.split_once("base64,"))
                .map(|it| it.1);
            backend.ask_shell(json!({ "op": "clipboard.write", "png": png }));
            Ok(wire::undefined())
        }),
        _ => None,
    }
}

fn save_paste(folder: &Path, extension: &str, content: &[u8]) -> Answer {
    let file = folder.join(format!(
        "paste-{}-{}.{extension}",
        super::now(),
        &super::new_id()[..8]
    ));
    super::document::write_whole(&file, content).map_err(|error| error.to_string())?;
    Ok(json!(file))
}

// ---- menu ----

pub fn chinese(backend: &Backend) -> bool {
    reads_chinese(backend, &backend.preferences.setting("uiLanguage"))
}

/// The same for a choice that may not be saved yet.
pub fn reads_chinese(backend: &Backend, language: &Value) -> bool {
    match language.as_str() {
        Some("system") | None => {
            let first = backend.shell.languages().into_iter().next();
            first.is_some_and(|tag| tag.starts_with("zh"))
        }
        Some(language) => language.starts_with("zh"),
    }
}

/// The native interface has another menu bar now.
pub fn show_menu(backend: &Backend, items: Value) {
    *lock(&backend.shell.menu) = items;
    set_menu(backend);
}

fn set_menu(backend: &Backend) {
    let items = lock(&backend.shell.menu).clone();
    if items.is_array() {
        backend.tell_shell(json!({ "op": "menu.set", "items": items }));
    }
}

fn choose(backend: &Backend, item: &str) {
    let is_there = backend.shell.open.load(Ordering::Acquire);
    if item == "main" || (item != "quit" && !is_there) {
        return open_main_window(backend);
    }
    match item.split_once(' ').unwrap_or((item, "")) {
        ("quit", _) => quit(backend),
        ("desk", command) => backend.emit(MAIN, "desk:command", &json!([command])),
        ("emit", channel) => backend.emit(MAIN, channel, &json!([])),
        ("edit", action) => backend.emit(MAIN, "ui:appMenuSelectionAction", &json!([action])),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_system_languages() {
        for (tag, expected) in [
            ("zh-Hans-CN", "zh"),
            ("zh-Hant-TW", "zh-Hant"),
            ("zh-HK", "zh-Hant"),
        ] {
            assert_eq!(locale(tag), expected);
        }
        assert_eq!(locale("pt-BR"), "pt");
        assert_eq!(locale("nl-NL"), "en");
    }

    #[test]
    fn distinguishes_visible_pane_from_background_tab() {
        let shell = Shell::default();
        assert_eq!(shell.is_viewing("w1", Some("t1:l1")), None);
        shell.note_viewing(Some("w1".into()), true, HashSet::from(["t1:l1".into()]));
        assert_eq!(shell.is_viewing("w1", None), Some(true));
        assert_eq!(shell.is_viewing("w1", Some("t1:l1")), Some(true));
        assert_eq!(shell.is_viewing("w1", Some("t2:l2")), Some(false));
        assert_eq!(shell.is_viewing("w2", Some("t1:l1")), Some(false));
        shell.note_viewing(Some("w1".into()), false, HashSet::new());
        assert_eq!(shell.is_viewing("w1", None), Some(false));
        assert_eq!(shell.is_viewing("w1", Some("t1:l1")), Some(false));
    }
}
