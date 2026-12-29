//! Hover preview card for links in terminals and chats: local images, GitHub issues/PRs, and web pages.

use gugugaga_kit::element::*;
use gugugaga_kit::thumb::Thumb;
use serde_json::json;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use super::link_scan::is_public_preview_url;
use super::parts::*;
use super::viewer::is_picture;
use super::Desk;
use crate::backend::now;

const OPEN_WAIT: u64 = 350;
const CLOSE_WAIT: u64 = 120;
const WEB_TTL_MS: u64 = 600_000;
const CARD_WIDE: f64 = 384.0;

#[derive(Clone, Debug, PartialEq)]
pub enum LinkTarget {
    Image(String),
    Web(String),
}

#[derive(Clone)]
enum Cached {
    Loading,
    Image {
        thumb: Option<Rc<Thumb>>,
        bytes: u64,
    },
    Web {
        title: String,
        description: String,
        site: String,
        image: Option<Rc<Thumb>>,
    },
    Unavailable,
}

#[derive(Default)]
pub struct LinkPeek {
    hovered: Option<(LinkTarget, (f64, f64))>,
    on_card: bool,
    turn: u64,
    open: Option<(LinkTarget, (f64, f64))>,
    cache: HashMap<String, (Cached, u64)>,
}

impl Desk {
    /// Schedules or dismisses the link hover preview card.
    pub(super) fn hover_link_target(&mut self, target: Option<(LinkTarget, (f64, f64))>) {
        self.unchanged = true;
        if self.link_peek.hovered == target {
            return;
        }
        self.link_peek.hovered = target.clone();
        self.link_peek.turn += 1;
        let turn = self.link_peek.turn;
        let wait = if target.is_some() {
            OPEN_WAIT
        } else {
            CLOSE_WAIT
        };
        self.later(Duration::from_millis(wait), move |desk| {
            if desk.link_peek.turn != turn || desk.link_peek.on_card {
                desk.unchanged = true;
                return;
            }
            match desk.link_peek.hovered.clone() {
                Some((target, at)) => desk.open_link_peek(target, at),
                None => {
                    if !desk.close_link_peek() {
                        desk.unchanged = true;
                    }
                }
            }
        });
    }

    pub(super) fn close_link_peek(&mut self) -> bool {
        self.link_peek.turn += 1;
        self.link_peek.on_card = false;
        self.link_peek.hovered = None;
        self.link_peek.open.take().is_some()
    }

    fn open_link_peek(&mut self, target: LinkTarget, at: (f64, f64)) {
        if self.is_covered() || self.carried.is_some() {
            if !self.close_link_peek() {
                self.unchanged = true;
            }
            return;
        }
        match &target {
            LinkTarget::Image(path) => {
                if !is_picture(path) {
                    if !self.close_link_peek() {
                        self.unchanged = true;
                    }
                    return;
                }
                let key = format!("img:{path}");
                self.link_peek.cache.entry(key).or_insert_with(|| {
                    let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
                    let thumb = Thumb::open(path, 512.0);
                    (Cached::Image { thumb, bytes }, now())
                });
                self.link_peek.open = Some((target, at));
            }
            LinkTarget::Web(url) => {
                if self.settings["nativeChatLinkPreviews"] == false || !is_public_preview_url(url) {
                    if !self.close_link_peek() {
                        self.unchanged = true;
                    }
                    return;
                }
                let clean_url = url.split('#').next().unwrap_or(url).to_owned();
                let key = format!("web:{clean_url}");
                let fresh = self
                    .link_peek
                    .cache
                    .get(&key)
                    .is_some_and(|(_, ts)| now().saturating_sub(*ts) < WEB_TTL_MS);
                if !fresh {
                    self.fetch_web_preview(key, clean_url);
                }
                self.link_peek.open = Some((target, at));
            }
        }
    }

    fn fetch_web_preview(&mut self, key: String, url: String) {
        self.link_peek
            .cache
            .insert(key.clone(), (Cached::Loading, now()));
        self.client.ask(
            "linkPreview:get",
            vec![json!({ "url": url })],
            move |desk, ans| {
                let entry = match ans {
                    Ok(v) if v["kind"] == "page" => {
                        let p = &v["preview"];
                        let image = p["imageDataUrl"]
                            .as_str()
                            .and_then(decode_data_url)
                            .and_then(|bytes| Thumb::read(&bytes, 512.0));
                        Cached::Web {
                            title: p["title"].as_str().unwrap_or_default().to_owned(),
                            description: p["description"].as_str().unwrap_or_default().to_owned(),
                            site: p["siteName"].as_str().unwrap_or_default().to_owned(),
                            image,
                        }
                    }
                    Ok(_) | Err(_) => Cached::Unavailable,
                };
                desk.link_peek.cache.insert(key, (entry, now()));
            },
        );
    }

    pub(super) fn link_peek_layer(&self) -> Option<Element> {
        let (target, (ax, ay)) = self.link_peek.open.as_ref()?;
        if self.is_covered() || self.carried.is_some() {
            return None;
        }
        let theme = &self.theme;
        let body = match target {
            LinkTarget::Image(path) => {
                let key = format!("img:{path}");
                let (
                    Cached::Image {
                        thumb: Some(pic),
                        bytes,
                    },
                    _,
                ) = self.link_peek.cache.get(&key)?
                else {
                    return None;
                };
                let scale = (CARD_WIDE - 24.0) / pic.width.max(1.0);
                let scale = scale.min(288.0 / pic.height.max(1.0)).min(1.0);
                let (w, h) = (pic.width * scale, pic.height * scale);
                let size_txt = format_bytes(*bytes);
                let cap = format!("{size_txt} · {:.0} × {:.0}", pic.width, pic.height);
                column([
                    thumb(Rc::clone(pic), w, h).radius(6.0).clip(),
                    words(cap, 11.5, theme.muted_foreground),
                ])
                .gap(6.0)
            }
            LinkTarget::Web(url) => {
                let clean = url.split('#').next().unwrap_or(url);
                let key = format!("web:{clean}");
                self.web_peek_body(&key, clean)
            }
        };
        let card = column([body])
            .name("link preview card")
            .key("link preview card")
            .padding(12.0)
            .width(CARD_WIDE)
            .radius(12.0)
            .border(theme.border)
            .background(theme.popover)
            .shadow()
            .on_click(on(|_| {}))
            .on_hover(hears(|desk: &mut Self, inside: bool| {
                desk.unchanged = true;
                desk.link_peek.on_card = inside;
                desk.link_peek.turn += 1;
                if !inside {
                    let turn = desk.link_peek.turn;
                    desk.later(Duration::from_millis(CLOSE_WAIT), move |desk| {
                        if desk.link_peek.turn == turn && !desk.link_peek.on_card {
                            if !desk.close_link_peek() {
                                desk.unchanged = true;
                            }
                        } else {
                            desk.unchanged = true;
                        }
                    });
                }
            }));
        let left = ax.clamp(8.0, (self.size.width - CARD_WIDE - 8.0).max(8.0));
        let card = if *ay < self.size.height * 0.45 {
            card.place(Some((*ay + 14.0).max(8.0)), None, None, Some(left))
        } else {
            let bottom = (self.size.height - *ay + 10.0).max(8.0);
            card.place(None, None, Some(bottom), Some(left))
        };
        Some(row([card]).key("link preview").lets_through())
    }

    fn web_peek_body(&self, key: &str, url: &str) -> Element {
        let theme = &self.theme;
        match self.link_peek.cache.get(key).map(|it| &it.0) {
            Some(Cached::Loading) | None => row([
                spinner(13.0),
                words(url, 11.5, theme.muted_foreground).shrink(),
            ])
            .gap(8.0),
            Some(Cached::Web {
                title,
                description,
                site,
                image,
            }) => {
                let mut rows = Vec::new();
                if let Some(pic) = image {
                    let w = CARD_WIDE - 24.0;
                    let h = (w / 1.91).min(180.0);
                    rows.push(thumb(Rc::clone(pic), w, h).radius(6.0).clip());
                }
                let host = url
                    .split_once("://")
                    .map_or(url, |(_, r)| r)
                    .split('/')
                    .next()
                    .unwrap_or(url)
                    .trim_start_matches("www.");
                let site_label = if site.is_empty() { host } else { site.as_str() };
                rows.push(
                    row([
                        icon("globe", 11.5, theme.muted_foreground),
                        words(site_label, 11.5, theme.muted_foreground).shrink(),
                    ])
                    .gap(5.0),
                );
                if !title.is_empty() {
                    rows.push(words(title, 13.0, theme.foreground).semibold().lines(2));
                }
                if !description.is_empty() {
                    rows.push(words(description, 12.0, theme.muted_foreground).lines(3));
                }
                column(rows).gap(6.0)
            }
            _ => words(
                self.say("此页面没有预览", "No preview for this page."),
                12.0,
                theme.muted_foreground,
            ),
        }
    }
}

fn decode_data_url(url: &str) -> Option<Vec<u8>> {
    let (_, rest) = url.split_once(";base64,")?;
    use base64::{engine::general_purpose::STANDARD, Engine};
    STANDARD.decode(rest).ok()
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1 << 20 {
        format!("{:.1} MB", bytes as f64 / (1 << 20) as f64)
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}
