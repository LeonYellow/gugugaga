//! Pictures in conversation rows. Only rows that are actually drawn request thumbnails.
//! Decoding and resizing originals must not run inside a scroll or a layout pass.

use base64::{engine::general_purpose::STANDARD, Engine};
use gugugaga_kit::element::*;
use gugugaga_kit::thumb::{self, Thumb};
use serde_json::json;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use super::page::Page;
use crate::backend::{new_id, Backend};
use crate::desk::files::linked;
use crate::desk::parts::*;
use crate::desk::{enter, viewer, Desk};
use crate::platform;

const PARALLEL: usize = 3;
const LIMIT: usize = 32 << 20;
const MAX_PIXELS: f64 = 14.0 * 640.0 * 420.0;

#[derive(Clone, PartialEq, Eq, Hash)]
struct Source {
    path: String,
    host: Option<String>,
}

pub(super) fn is_image(path: &str) -> bool {
    let clean = path.split(['?', '#']).next().unwrap_or(path);
    viewer::is_picture(clean)
        || clean.rsplit_once('.').is_some_and(|(_, ext)| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "svg" | "avif" | "ico" | "tif"
            )
        })
}

/// Include path links and plain local image references, without scanning fenced source.
pub(super) fn each_address(block: &gugugaga_kit::markdown::Block, emit: &mut impl FnMut(&str)) {
    use crate::desk::link_scan::{scan_chat_prose, scan_inline_code_path, LinkKind};
    use gugugaga_kit::markdown::Block;
    match block {
        Block::Picture { address, .. } => emit(address),
        Block::Quote(blocks) => {
            for block in blocks {
                each_address(block, emit);
            }
        }
        Block::Text(lines) => {
            for bit in lines.iter().flat_map(|line| &line.bits) {
                if let Some(link) = &bit.link {
                    if is_image(link) {
                        emit(link);
                    }
                } else if bit.text.contains('.') {
                    let found = if bit.code {
                        scan_inline_code_path(&bit.text).into_iter().collect()
                    } else {
                        scan_chat_prose(&bit.text, true, false)
                    };
                    for link in found {
                        if let LinkKind::File { path, .. } = link.kind {
                            if is_image(&path) {
                                emit(&path);
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

fn web(path: &str) -> bool {
    path.starts_with("https://") || path.starts_with("http://")
}

/// Resolve once for both the preview and the viewer. Never interpret a UNC server,
/// an unknown URI scheme or an SSH absolute path as a local file.
pub(super) fn address(root: &str, raw: &str, remote: bool) -> Option<String> {
    let raw = raw.trim().trim_matches(['<', '>']);
    if raw.starts_with("data:image/") || web(raw) {
        return Some(raw.to_owned());
    }
    let raw = raw.strip_prefix("sandbox:").unwrap_or(raw);
    let mut file = linked(raw);
    if raw.starts_with("file://localhost/") {
        file = file.strip_prefix("localhost")?.to_owned();
    } else if raw.starts_with("file://") && !file.starts_with('/') && !drive(&file) {
        return None;
    }
    if file.starts_with('/') && drive(&file[1..]) {
        file.remove(0);
    }
    if file.starts_with(r"\\?\") && drive(&file[4..]) {
        file.drain(..4);
    }
    if file.is_empty()
        || file.starts_with("//")
        || file.starts_with(r"\\")
        || file.contains("://")
        || file.contains('\0')
    {
        return None;
    }
    if remote {
        if drive(&file) {
            return None;
        }
        return Some(if file.starts_with('/') || file.starts_with("~/") {
            file
        } else {
            format!("{}/{}", root.trim_end_matches('/'), file)
        });
    }
    let file = platform::expand_tilde_str(&file);
    if drive(&file) || Path::new(&file).is_absolute() {
        return Some(file);
    }
    if root.is_empty() {
        return None;
    }
    Some(Path::new(root).join(file).to_string_lossy().into_owned())
}

pub(super) fn identity(path: &str) -> String {
    #[cfg(target_os = "macos")]
    {
        path.strip_prefix("/private")
            .filter(|rest| rest.starts_with("/tmp/") || rest.starts_with("/var/"))
            .unwrap_or(path)
            .to_owned()
    }
    #[cfg(windows)]
    {
        path.replace('\\', "/").to_lowercase()
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        path.to_owned()
    }
}

fn drive(file: &str) -> bool {
    let bytes = file.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\')
}

impl Source {
    fn new(path: String, host: Option<String>) -> Self {
        let host = host.filter(|_| !web(&path) && !path.starts_with("data:"));
        Self { path, host }
    }

    fn name(&self) -> &str {
        if self.path.starts_with("data:") {
            return "";
        }
        self.path
            .split(['?', '#'])
            .next()
            .unwrap_or_default()
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
    }

    fn load(&self, backend: &Backend, side: f64) -> Option<(Vec<u8>, String)> {
        let mut local = None;
        let bytes = if self.path.starts_with("data:image/") {
            let (info, data) = self.path.split_once(',')?;
            if !info.ends_with(";base64") || data.len() > LIMIT * 4 / 3 + 4 {
                return None;
            }
            STANDARD.decode(data).ok()?
        } else if web(&self.path) {
            crate::backend::linked_picture(&self.path)?
        } else if let Some(host) = &self.host {
            let result = backend
                .request(
                    "fs:readFile",
                    json!({"filePath":self.path, "connectionId":host}),
                )
                .ok()?;
            let content = result["content"].as_str()?;
            if result["isBinary"] == true {
                STANDARD.decode(content).ok()?
            } else if self.path.to_ascii_lowercase().ends_with(".svg") {
                content.as_bytes().to_vec()
            } else {
                return None;
            }
        } else {
            let path = Path::new(&self.path);
            let metadata = path.metadata().ok()?;
            if !metadata.is_file() || metadata.len() > LIMIT as u64 {
                return None;
            }
            local = Some(self.path.clone());
            std::fs::read(path).ok()?
        };
        if bytes.is_empty() || bytes.len() > LIMIT {
            return None;
        }
        let small = thumb::png(&bytes, side * 2.0)?;
        let path = match local {
            Some(path) => path,
            None => {
                // The existing lightbox and annotation tools take local paths.
                let folder = backend.data.join("chat-image-cache");
                std::fs::create_dir_all(&folder).ok()?;
                let file = folder.join(format!("{}.png", platform::sha256_hex(&bytes)));
                if !file.is_file() {
                    let original = thumb::png(&bytes, 4096.0)?;
                    let stage = folder.join(new_id());
                    std::fs::write(&stage, original).ok()?;
                    if std::fs::rename(&stage, &file).is_err() {
                        let _ = std::fs::remove_file(stage);
                        if !file.is_file() {
                            return None;
                        }
                    }
                }
                file.to_string_lossy().into_owned()
            }
        };
        Some((small, path))
    }
}

#[derive(Clone, Copy)]
enum Failure {
    Missing,
    TooLarge,
    Invalid,
    Remote,
}

impl Source {
    fn failure(&self) -> Failure {
        if web(&self.path) || self.host.is_some() {
            return Failure::Remote;
        }
        if self.path.starts_with("data:") {
            return Failure::Invalid;
        }
        match std::fs::metadata(&self.path) {
            Err(_) => Failure::Missing,
            Ok(meta) if meta.len() > LIMIT as u64 => Failure::TooLarge,
            _ => Failure::Invalid,
        }
    }
}

enum State {
    Queued,
    Loading,
    Ready(Rc<Thumb>, String),
    Failed(Failure),
}

struct Entry {
    state: State,
    side: u32,
    used: u64,
    ticket: u64,
}

#[derive(Default)]
struct Shelf {
    entries: HashMap<Source, Entry>,
    active: usize,
    clock: u64,
}

#[derive(Clone, Default)]
pub(in crate::desk) struct Pictures(Rc<RefCell<Shelf>>);

enum Display {
    Consent,
    Loading,
    Ready(Rc<Thumb>, String),
    Failed(Failure),
}

impl Pictures {
    fn request(&self, source: &Source, side: u32, explicit: bool) -> Display {
        let mut shelf = self.0.borrow_mut();
        shelf.clock += 1;
        let used = shelf.clock;
        if let Some(entry) = shelf.entries.get_mut(source) {
            entry.used = used;
            match &entry.state {
                State::Ready(thumb, path) if entry.side >= side => {
                    return Display::Ready(thumb.clone(), path.clone());
                }
                State::Loading | State::Queued => return Display::Loading,
                State::Failed(reason) if !explicit => return Display::Failed(*reason),
                _ => {}
            }
        } else if web(&source.path) && !explicit {
            return Display::Consent;
        }
        shelf.entries.insert(
            source.clone(),
            Entry {
                state: State::Queued,
                side,
                used,
                ticket: used,
            },
        );
        drop(shelf);
        enter(Desk::fetch_chat_pictures);
        Display::Loading
    }

    pub(super) fn thumbnail(&self, path: String, host: Option<String>) -> Option<Rc<Thumb>> {
        match self.request(&Source::new(path, host), 640, false) {
            Display::Ready(pic, _) => Some(pic),
            _ => None,
        }
    }

    pub(super) fn local(&self, path: String, host: Option<String>) -> Option<String> {
        if host.is_none() && !path.starts_with("data:") && !web(&path) {
            return Some(path);
        }
        let shelf = self.0.borrow();
        let state = &shelf.entries.get(&Source::new(path, host))?.state;
        if let State::Ready(_, path) = state {
            Some(path.clone())
        } else {
            None
        }
    }

    pub(in crate::desk) fn invalidate(&self, path: &str) {
        self.0
            .borrow_mut()
            .entries
            .retain(|src, _| src.path != path);
    }
}

impl Desk {
    fn fetch_chat_pictures(&mut self) {
        self.unchanged = true;
        loop {
            let (source, side, ticket) = {
                let mut shelf = self.chat_images.0.borrow_mut();
                if shelf.active >= PARALLEL {
                    return;
                }
                let Some((src, slot)) = shelf
                    .entries
                    .iter_mut()
                    .filter(|(_, it)| matches!(it.state, State::Queued))
                    .max_by_key(|(_, it)| it.used)
                else {
                    return;
                };
                slot.state = State::Loading;
                let next = (src.clone(), slot.side, slot.ticket);
                shelf.active += 1;
                next
            };
            let loading = source.clone();
            self.aside(
                move |backend| {
                    loading
                        .load(backend, f64::from(side))
                        .ok_or_else(|| loading.failure())
                },
                move |desk, result| {
                    let mut shelf = desk.chat_images.0.borrow_mut();
                    shelf.active -= 1;
                    if let Some(entry) = shelf
                        .entries
                        .get_mut(&source)
                        .filter(|it| it.ticket == ticket)
                    {
                        entry.state = result
                            .and_then(|(png, path)| {
                                Thumb::read(&png, f64::from(side))
                                    .map(|pic| State::Ready(pic, path))
                                    .ok_or(Failure::Invalid)
                            })
                            .unwrap_or_else(State::Failed);
                    }
                    let mut cost = 0.0;
                    let mut all: Vec<_> = shelf
                        .entries
                        .iter()
                        .map(|(src, it)| {
                            if let State::Ready(pic, _) = &it.state {
                                cost += pic.width * pic.height;
                            }
                            (it.used, src.clone())
                        })
                        .collect();
                    if cost > MAX_PIXELS || all.len() > 96 {
                        all.sort_unstable_by_key(|it| it.0);
                        let keep = shelf.clock.saturating_sub(32);
                        for (used, src) in all {
                            if used >= keep || (cost <= MAX_PIXELS && shelf.entries.len() <= 96) {
                                break;
                            }
                            if let Some(entry) = shelf.entries.remove(&src) {
                                if let State::Ready(pic, _) = entry.state {
                                    cost -= pic.width * pic.height;
                                }
                            }
                        }
                    }
                    drop(shelf);
                    desk.fetch_chat_pictures();
                    desk.unchanged = false;
                },
            );
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Size {
    Illustration,
    Viewed,
    Attachment,
    Delivery,
}

impl Page {
    pub(super) fn chat_picture(&self, path: &str, about: &str, size: Size) -> Element {
        let (width, height, side, name) = match size {
            Size::Illustration => (self.width.min(640.0), 420.0, 640, "picture"),
            Size::Viewed => (self.width.min(220.0), 64.0, 220, "viewed image"),
            Size::Attachment => (self.width.min(180.0), 140.0, 220, "picture"),
            Size::Delivery => (
                ((self.width - 8.0) * 0.5).clamp(64.0, 320.0),
                192.0,
                400,
                "delivered image",
            ),
        };
        let theme = &self.theme;
        let host = if matches!(size, Size::Attachment) {
            None
        } else {
            self.picture_host.clone()
        };
        let Some(path) = address(&self.root, path, host.is_some()) else {
            return words(
                self.say("图片路径不可用", "Invalid image path"),
                12.0,
                theme.muted_foreground,
            )
            .hint(path);
        };
        let source = Source::new(path, host);
        let alt = if about.is_empty() {
            source.name()
        } else {
            about
        };
        let title = if alt.is_empty() {
            name.to_owned()
        } else {
            format!("{name} {alt}")
        };
        let hint = if source.path.starts_with("data:") {
            alt
        } else {
            &source.path
        };
        let state = self.pictures.request(&source, side, false);
        let body = match state {
            Display::Ready(pic, local) => {
                let chat = self.chat.clone();
                return thumb(pic, width, height)
                    .clip()
                    .radius(7.0)
                    .cursor(Cursor::Hand)
                    .name(title)
                    .hint(hint.to_owned())
                    .on_click(on(move |desk| desk.view_chat_picture(&chat, &local)));
            }
            Display::Loading => row([
                spinner(13.0),
                words(alt, 11.5, theme.muted_foreground).shrink(),
            ])
            .height(if matches!(size, Size::Illustration) {
                (width * 0.42).clamp(80.0, 240.0)
            } else {
                height
            }),
            Display::Consent | Display::Failed(_) => {
                let (sym, label) = match state {
                    Display::Failed(reason) => (
                        "arrow.clockwise",
                        match reason {
                            Failure::Missing => {
                                self.say("文件不可用，重试", "File unavailable · Retry")
                            }
                            Failure::TooLarge => {
                                self.say("图片超过 32 MB，重试", "Image over 32 MB · Retry")
                            }
                            Failure::Remote => {
                                self.say("无法获取图片，重试", "Could not load image · Retry")
                            }
                            Failure::Invalid => {
                                self.say("无法解析图片，重试", "Cannot decode image · Retry")
                            }
                        },
                    ),
                    _ => ("photo", self.say("加载外部图片", "Load external image")),
                };
                let detail = if source.name().is_empty() {
                    alt
                } else {
                    source.name()
                };
                let retry = source.clone();
                row([
                    icon(sym, 12.0, theme.muted_foreground),
                    words(label, 12.0, theme.foreground).medium(),
                    words(detail, 11.5, theme.muted_foreground).shrink(),
                ])
                .height(44.0)
                .hover(theme.accent)
                .on_click(on(move |desk| {
                    desk.chat_images.request(&retry, side, true);
                }))
            }
        };
        body.name(title)
            .hint(hint.to_owned())
            .width(width)
            .gap(7.0)
            .pad_x(10.0)
            .justify(Align::Center)
            .radius(7.0)
            .border(theme.border)
            .background(theme.muted.alpha(0.3))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resolves_chat_images_without_interpreting_servers_as_local_files() {
        assert_eq!(
            address("/repo", "file:///tmp/a%20b.png", false).as_deref(),
            Some("/tmp/a b.png")
        );
        assert_eq!(
            address("/repo", "file:///C:/a%20b.png", false).as_deref(),
            Some("C:/a b.png")
        );
        assert_eq!(
            address("C:/repo", r"\\?\C:\x\test.PNG", false).as_deref(),
            Some(r"C:\x\test.PNG")
        );
        assert_eq!(
            address("/srv", "./a.png", true).as_deref(),
            Some("/srv/a.png")
        );
        assert_eq!(
            address("/srv", "sandbox:/mnt/data/out.jpg", false).as_deref(),
            Some("/mnt/data/out.jpg")
        );
        for raw in [
            "//server/file",
            r"\\server\file.png",
            "file://server/file.png",
            "other://test.png",
            "%2F%2Fserver/x.png",
        ] {
            assert!(address("/repo", raw, false).is_none(), "{raw}");
        }
    }
}
