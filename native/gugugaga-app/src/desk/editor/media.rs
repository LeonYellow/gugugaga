//! Inline Audio/Video media player backed by a lightweight guest WebView loading `media.html`
//! and streaming bytes from `gugugaga-media://file/` with HTTP byte-range support.

use gugugaga_kit::element::*;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU32, Ordering};

use super::page::size as format_size;
use super::{Content, Document};
use crate::backend::MAIN;
use crate::desk::parts::{button, on, Kind as BtnKind};
use crate::desk::Desk;
use crate::UserEvent;

// Disjoint range above browser guests (which start at 1).
static NEXT_MEDIA_GUEST: AtomicU32 = AtomicU32::new(100_000);

pub struct MediaState {
    pub url: String,
    pub mime: String,
    pub size_bytes: u64,
    pub guest_id: Option<u32>,
    pub placed: Option<Value>,
    pub loaded_dark: Option<bool>,
}

impl MediaState {
    pub fn new(url: String, mime: String, size_bytes: u64) -> Self {
        Self {
            url,
            mime,
            size_bytes,
            guest_id: None,
            placed: None,
            loaded_dark: None,
        }
    }

    fn format_badge(&self, path: &str) -> String {
        path.rsplit('.')
            .next()
            .unwrap_or(&self.mime)
            .to_ascii_uppercase()
    }
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn media_html_url(media: &MediaState, name: &str, dark: bool) -> Option<String> {
    let raw = crate::host::host_root().join("vendor/media.html");
    let path = std::fs::canonicalize(&raw).unwrap_or(raw);
    if !path.exists() {
        return None;
    }
    let query = format!(
        "src={}&mime={}&name={}&dark={}",
        percent_encode(&media.url),
        percent_encode(&media.mime),
        percent_encode(name),
        if dark { "1" } else { "0" }
    );
    Some(format!("file://{}#{query}", path.to_string_lossy()))
}

impl Desk {
    pub(super) fn destroy_media_guest(&mut self, guest_id: Option<u32>) {
        if let Some(gid) = guest_id {
            self.backend
                .tell_shell(json!({ "op": "guest.destroy", "guest": gid }));
        }
    }

    pub(super) fn ensure_media_guest(&mut self, id: u64) {
        let dark = self.theme.dark;
        let Some((name, media_url, mime, size_bytes, existing, loaded_dark)) =
            self.documents.iter().find(|d| d.id == id).and_then(|d| {
                let Content::Media(m) = &d.content else {
                    return None;
                };
                let name = crate::desk::home::split(&d.path).1.to_owned();
                Some((
                    name,
                    m.url.clone(),
                    m.mime.clone(),
                    m.size_bytes,
                    m.guest_id,
                    m.loaded_dark,
                ))
            })
        else {
            return;
        };
        let gid = existing.unwrap_or_else(|| {
            let gid = NEXT_MEDIA_GUEST.fetch_add(1, Ordering::Relaxed);
            self.backend.tell_shell(json!({
                "op": "guest.create",
                "win": MAIN,
                "guest": gid,
                "store": "media-viewer",
                "schemes": ["gugugaga-media"],
                "scripts": [],
                "transparent": false,
            }));
            gid
        });
        let reload = existing.is_none() || loaded_dark != Some(dark);
        if reload {
            let tmp = MediaState::new(media_url, mime, size_bytes);
            if let Some(url) = media_html_url(&tmp, &name, dark) {
                self.backend.tell_shell(json!({
                    "op": "guest.load",
                    "guest": gid,
                    "url": url,
                }));
            }
        }
        if let Some(Content::Media(m)) = self
            .documents
            .iter_mut()
            .find(|d| d.id == id)
            .map(|d| &mut d.content)
        {
            m.guest_id = Some(gid);
            if reload {
                m.loaded_dark = Some(dark);
                m.placed = None;
            }
        }
    }

    pub(in crate::desk) fn place_media(&mut self) {
        let has_any = self
            .documents
            .iter()
            .any(|d| matches!(&d.content, Content::Media(m) if m.guest_id.is_some()));
        if !has_any {
            return;
        }
        let covered = self.is_covered() || self.carried.is_some();
        let zoom = self.zoom.by();
        let doc_ids: Vec<u64> = self
            .documents
            .iter()
            .filter_map(|d| match &d.content {
                Content::Media(m) if m.guest_id.is_some() => Some(d.id),
                _ => None,
            })
            .collect();
        for id in doc_ids {
            let Some(gid) =
                self.documents
                    .iter()
                    .find(|d| d.id == id)
                    .and_then(|d| match &d.content {
                        Content::Media(m) => m.guest_id,
                        _ => None,
                    })
            else {
                continue;
            };
            let place = if covered {
                json!({ "guest": gid, "visible": false })
            } else if let Some((x, y, w, h)) = self.tree.frame(&format!("media-viewport-{id}")) {
                if w > 1.0 && h > 1.0 {
                    json!({
                        "guest": gid,
                        "x": x,
                        "y": y,
                        "width": w,
                        "height": h,
                        "scale": 1.0,
                        "zoom": zoom,
                        "visible": true,
                        "holes": [],
                    })
                } else {
                    json!({ "guest": gid, "visible": false })
                }
            } else {
                json!({ "guest": gid, "visible": false })
            };
            if let Some(Content::Media(m)) = self
                .documents
                .iter_mut()
                .find(|d| d.id == id)
                .map(|d| &mut d.content)
            {
                if m.placed.as_ref() != Some(&place) {
                    m.placed = Some(place.clone());
                    let _ = self.proxy.send_event(UserEvent::Place(MAIN, place));
                }
            }
        }
    }

    pub(super) fn media_view(&self, doc: &Document, media: &MediaState) -> Element {
        let theme = &self.theme;
        let id = doc.id;
        let open_path = doc.path.clone();
        let reveal_path = doc.path.clone();
        let badge = media.format_badge(&doc.path);
        let mut bar_parts = vec![
            row([words(badge, 11.0, theme.foreground).mono().medium()])
                .pad_x(6.0)
                .height(18.0)
                .radius(4.0)
                .background(theme.accent),
            words(format_size(media.size_bytes), 11.5, theme.muted_foreground).mono(),
            space(),
        ];
        if doc.home.host.is_none() {
            bar_parts.push(
                button(
                    theme,
                    self.say("用默认程序打开", "Open Default"),
                    BtnKind::Secondary,
                    on(move |desk: &mut Self| desk.open_with_its_program(&open_path)),
                )
                .height(22.0),
            );
            bar_parts.push(
                button(
                    theme,
                    self.say("在访达中显示", "Finder"),
                    BtnKind::Secondary,
                    on(move |desk: &mut Self| {
                        desk.client
                            .tell("shell:openInFileManager", json!(reveal_path));
                    }),
                )
                .height(22.0),
            );
        }
        let viewport = row([])
            .key(format!("media-viewport-{id}"))
            .name(format!("media-viewport-{id}"))
            .background(theme.editor)
            .grow();
        column([
            viewport,
            line(theme.border),
            row(bar_parts)
                .name("media-bar")
                .gap(8.0)
                .height(34.0)
                .pad_x(12.0)
                .background(theme.sidebar),
        ])
        .name("media-viewer")
    }
}
