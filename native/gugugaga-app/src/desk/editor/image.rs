//! Enhanced inline raster image and SVG viewer with zoom, pan, checkerboard backdrop, copy,
//! annotation, and lightbox integration.

use base64::{engine::general_purpose::STANDARD, Engine};
use gugugaga_kit::element::*;
use gugugaga_kit::thumb::Thumb;
use serde_json::json;
use std::rc::Rc;

use super::page::size as format_size;
use super::Document;
use crate::desk::parts::{button, hears, on, Kind as BtnKind};
use crate::desk::Desk;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SvgMode {
    #[default]
    Preview,
    Source,
}

#[derive(Clone)]
pub struct ImageState {
    pub zoom: f64,
    pub fit: bool,
    pub pan: (f64, f64),
    pub drag_from: Option<(f64, f64)>,
    pub checkerboard: bool,
    pub width_px: u32,
    pub height_px: u32,
    pub size_bytes: u64,
    pub format: String,
    pub svg_mode: SvgMode,
    pub svg_round: u64,
    pub svg_thumb: Option<Rc<Thumb>>,
}

impl Default for ImageState {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            fit: true,
            pan: (0.0, 0.0),
            drag_from: None,
            checkerboard: false,
            width_px: 0,
            height_px: 0,
            size_bytes: 0,
            format: String::new(),
            svg_mode: SvgMode::Preview,
            svg_round: u64::MAX,
            svg_thumb: None,
        }
    }
}

pub fn is_svg(path: &str) -> bool {
    path.rsplit('.')
        .next()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
}

pub fn format_label(path: &str) -> String {
    path.rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase()
}

fn parse_svg_size(text: &str) -> Option<(u32, u32)> {
    let head = &text[..text.len().min(4096)];
    let tag_start = head.find("<svg")?;
    let tag_end = head[tag_start..].find('>')?;
    let tag = &head[tag_start..tag_start + tag_end + 1];
    let attr = |name: &str| -> Option<&str> {
        for q in ['"', '\''] {
            let needle = format!("{name}={q}");
            if let Some(i) = tag.find(&needle) {
                let start = i + needle.len();
                let end = tag[start..].find(q)?;
                return Some(&tag[start..start + end]);
            }
        }
        None
    };
    if let Some(vb) = attr("viewBox") {
        let nums: Vec<f64> = vb
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<f64>().ok())
            .collect();
        if nums.len() == 4 && nums[2] > 0.0 && nums[3] > 0.0 {
            return Some((nums[2].round() as u32, nums[3].round() as u32));
        }
    }
    let parse_px = |raw: &str| {
        raw.trim()
            .trim_end_matches("px")
            .parse::<f64>()
            .ok()
            .filter(|&v| v > 0.0)
            .map(|v| v.round() as u32)
    };
    Some((parse_px(attr("width")?)?, parse_px(attr("height")?)?))
}

fn checkerboard_thumb(dark: bool, width: f64, height: f64) -> Option<Rc<Thumb>> {
    let raw_w = width.round() * 2.0;
    let raw_h = height.round() * 2.0;
    let scale = (2048.0 / raw_w.max(raw_h).max(1.0)).min(1.0);
    let w = (raw_w * scale).round().max(16.0) as usize;
    let h = (raw_h * scale).round().max(16.0) as usize;
    let tile = (24.0 * scale).round().max(6.0) as usize;
    let (a, b): ([u8; 4], [u8; 4]) = if dark {
        ([0x32, 0x32, 0x38, 0xff], [0x46, 0x46, 0x4e, 0xff])
    } else {
        ([0xd4, 0xd4, 0xd8, 0xff], [0xf4, 0xf4, 0xf5, 0xff])
    };
    let mut pixels = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let color = if ((x / tile) + (y / tile)).is_multiple_of(2) {
                a
            } else {
                b
            };
            let idx = (y * w + x) * 4;
            pixels[idx..idx + 4].copy_from_slice(&color);
        }
    }
    let mut buf = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut buf, w as u32, h as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(&pixels).ok()?;
    }
    Thumb::read(&buf, w.max(h) as f64)
}

impl Desk {
    pub(super) fn ensure_svg_thumb(&mut self, path: &str) {
        let Some((round, text)) = self.document(path).and_then(|d| {
            if !is_svg(&d.path) || !d.is_text() {
                return None;
            }
            if d.image.svg_round == d.round && d.image.svg_thumb.is_some() {
                return None;
            }
            Some((d.round, d.text()?))
        }) else {
            return;
        };
        let bytes = text.as_bytes();
        let size = bytes.len() as u64;
        let thumb = Thumb::read_svg(bytes, 2400.0);
        let intrinsic = parse_svg_size(&text);
        if let Some(doc) = self.document_mut(path) {
            doc.image.svg_round = round;
            doc.image.size_bytes = size;
            doc.image.format = "SVG".into();
            if let Some((w, h)) = intrinsic {
                doc.image.width_px = w;
                doc.image.height_px = h;
            } else if let Some(t) = &thumb {
                doc.image.width_px = (t.width * 2.0).round() as u32;
                doc.image.height_px = (t.height * 2.0).round() as u32;
            }
            doc.image.svg_thumb = thumb;
        }
    }

    pub(in crate::desk) fn set_svg_mode(&mut self, path: &str, mode: SvgMode) {
        if mode == SvgMode::Preview {
            self.ensure_svg_thumb(path);
        }
        if let Some(doc) = self.document_mut(path) {
            doc.image.svg_mode = mode;
            doc.reads = mode == SvgMode::Preview;
        }
        if mode == SvgMode::Source {
            self.ready(path);
        }
        self.want_keys();
    }

    pub(in crate::desk) fn image_zoom(&mut self, id: u64, next: f64, fit: bool) {
        if let Some(doc) = self.documents.iter_mut().find(|d| d.id == id) {
            doc.image.fit = fit;
            doc.image.zoom = if fit { 1.0 } else { next.clamp(0.1, 8.0) };
            if fit {
                doc.image.pan = (0.0, 0.0);
            }
        }
    }

    pub(in crate::desk) fn toggle_image_checker(&mut self, id: u64) {
        if let Some(doc) = self.documents.iter_mut().find(|d| d.id == id) {
            doc.image.checkerboard = !doc.image.checkerboard;
        }
    }

    pub(in crate::desk) fn copy_document_image(&mut self, id: u64) {
        let Some((path, is_vec, text)) = self
            .documents
            .iter()
            .find(|d| d.id == id)
            .map(|d| (d.path.clone(), is_svg(&d.path), d.text()))
        else {
            return;
        };
        let bytes = if is_vec {
            text.map(|t| t.into_bytes())
        } else {
            std::fs::read(&path).ok()
        };
        let Some(png) = bytes.and_then(|b| gugugaga_kit::thumb::png(&b, 4800.0)) else {
            let msg = self.say("这张图片读不出来", "This picture cannot be read");
            return self.complain(msg);
        };
        let url = format!("data:image/png;base64,{}", STANDARD.encode(png));
        self.client.tell("clipboard:writeImage", json!(url));
        let msg = self.say("图片已复制", "Image copied").to_owned();
        self.tell(msg, None);
    }

    pub(in crate::desk) fn open_document_lightbox(&mut self, id: u64) {
        let Some(path) = self
            .documents
            .iter()
            .find(|d| d.id == id)
            .map(|d| d.path.clone())
        else {
            return;
        };
        self.view_picture(&path, vec![path.clone()], None);
    }

    pub(in crate::desk) fn open_document_annotate(&mut self, id: u64) {
        let Some(path) = self
            .documents
            .iter()
            .find(|d| d.id == id)
            .map(|d| d.path.clone())
        else {
            return;
        };
        self.view_picture(&path, vec![path.clone()], None);
        self.draw_on_viewed();
    }

    pub(super) fn image_view(&self, doc: &Document, pic: &Rc<Thumb>, area: (f64, f64)) -> Element {
        let theme = &self.theme;
        let id = doc.id;
        let st = &doc.image;
        let room_w = (area.0 - 48.0).max(80.0);
        let room_h = (area.1 - 76.0).max(80.0);
        let fit_scale = (room_w / pic.width.max(1.0))
            .min(room_h / pic.height.max(1.0))
            .min(1.0);
        let scale = if st.fit { fit_scale } else { st.zoom };
        let draw_w = (pic.width * scale).max(1.0);
        let draw_h = (pic.height * scale).max(1.0);
        let pct = (scale * 100.0).round() as i64;
        let meta_w = if st.width_px > 0 {
            st.width_px
        } else {
            (pic.width * 2.0).round() as u32
        };
        let meta_h = if st.height_px > 0 {
            st.height_px
        } else {
            (pic.height * 2.0).round() as u32
        };
        let fmt = if st.format.is_empty() {
            format_label(&doc.path)
        } else {
            st.format.clone()
        };
        let info = if st.size_bytes > 0 {
            format!(
                "{meta_w}×{meta_h} px · {} · {fmt}",
                format_size(st.size_bytes)
            )
        } else {
            format!("{meta_w}×{meta_h} px · {fmt}")
        };

        let reveal_path = doc.path.clone();
        let mut bar_parts = vec![
            words(info, 11.5, theme.muted_foreground).mono().shrink(),
            space(),
            row([icon("minus", 11.0, theme.foreground)])
                .name("img-zoom-out")
                .size(22.0, 22.0)
                .radius(5.0)
                .justify(Align::Center)
                .hover(theme.accent)
                .on_click(on(move |desk: &mut Self| {
                    desk.image_zoom(id, scale * 0.8, false)
                })),
            words(format!("{pct}%"), 11.5, theme.foreground)
                .mono()
                .width(44.0)
                .text_align(Align::Center),
            row([icon("plus", 11.0, theme.foreground)])
                .name("img-zoom-in")
                .size(22.0, 22.0)
                .radius(5.0)
                .justify(Align::Center)
                .hover(theme.accent)
                .on_click(on(move |desk: &mut Self| {
                    desk.image_zoom(id, scale * 1.25, false)
                })),
            button(
                theme,
                self.say("适应", "Fit"),
                if st.fit {
                    BtnKind::Primary
                } else {
                    BtnKind::Secondary
                },
                on(move |desk: &mut Self| desk.image_zoom(id, 1.0, true)),
            )
            .height(22.0),
            button(
                theme,
                "1:1",
                if !st.fit && (st.zoom - 1.0).abs() < 0.01 {
                    BtnKind::Primary
                } else {
                    BtnKind::Secondary
                },
                on(move |desk: &mut Self| desk.image_zoom(id, 1.0, false)),
            )
            .height(22.0),
            button(
                theme,
                self.say("棋盘格", "Checker"),
                if st.checkerboard {
                    BtnKind::Primary
                } else {
                    BtnKind::Secondary
                },
                on(move |desk: &mut Self| desk.toggle_image_checker(id)),
            )
            .height(22.0),
            button(
                theme,
                self.say("复制图片", "Copy"),
                BtnKind::Secondary,
                on(move |desk: &mut Self| desk.copy_document_image(id)),
            )
            .height(22.0),
        ];
        if doc.home.host.is_none() && !is_svg(&doc.path) {
            bar_parts.push(
                button(
                    theme,
                    self.say("标注", "Annotate"),
                    BtnKind::Secondary,
                    on(move |desk: &mut Self| desk.open_document_annotate(id)),
                )
                .height(22.0),
            );
            bar_parts.push(
                button(
                    theme,
                    self.say("全屏", "Lightbox"),
                    BtnKind::Secondary,
                    on(move |desk: &mut Self| desk.open_document_lightbox(id)),
                )
                .height(22.0),
            );
            bar_parts.push(
                button(
                    theme,
                    self.reveal_in_files(),
                    BtnKind::Secondary,
                    on(move |desk: &mut Self| {
                        desk.client
                            .tell("shell:openInFileManager", json!(reveal_path));
                    }),
                )
                .height(22.0),
            );
        }
        let toolbar = row(bar_parts)
            .name("image-toolbar")
            .gap(5.0)
            .height(34.0)
            .pad_x(10.0)
            .background(theme.sidebar);

        let bg = theme.editor;
        if let Some((old_path, old_lbl, ratio)) = self.doc_stage.image_compare.get(&doc.path) {
            if let Some(old_pic) = Thumb::open(old_path, (draw_w.max(draw_h) * 2.0).max(512.0)) {
                let split_x = (draw_w * ratio.clamp(0.05, 0.95)).round();
                let p_drag = doc.path.clone();
                let p_exit = doc.path.clone();
                let cur_ratio = *ratio;
                let before_clip = stack([row([thumb(old_pic, draw_w, draw_h)])
                    .size(draw_w, draw_h)
                    .place(Some(0.0), None, None, Some(0.0))])
                .size(split_x, draw_h)
                .clip()
                .place(Some(0.0), None, None, Some(0.0));
                let handle_bar = row([row([]).size(2.0, draw_h).background(theme.primary)])
                    .name("image compare slider handle")
                    .hint(self.say(
                        "左右拖动对比前后版本图片",
                        "Drag horizontally to compare before/after image versions",
                    ))
                    .justify(Align::Center)
                    .size(16.0, draw_h)
                    .cursor(Cursor::ResizeColumns)
                    .place(Some(0.0), None, None, Some((split_x - 8.0).max(0.0)))
                    .on_drag(hears(move |desk: &mut Self, drag: Drag| {
                        if let Some(entry) = desk.doc_stage.image_compare.get_mut(&p_drag) {
                            entry.2 = (cur_ratio + drag.x / draw_w.max(1.0)).clamp(0.05, 0.95);
                        }
                    }));
                let compare_stage = stack([
                    row([thumb(Rc::clone(pic), draw_w, draw_h)]).size(draw_w, draw_h),
                    before_clip,
                    handle_bar,
                    row([words(
                        format!("Before ({old_lbl})"),
                        11.0,
                        theme.primary_foreground,
                    )
                    .semibold()])
                    .pad(2.0, 7.0, 2.0, 7.0)
                    .radius(5.0)
                    .background(theme.primary.alpha(0.85))
                    .place(Some(8.0), None, None, Some(8.0)),
                    row([words(
                        self.say("After (当前)", "After (Current)"),
                        11.0,
                        theme.foreground,
                    )
                    .semibold()])
                    .pad(2.0, 7.0, 2.0, 7.0)
                    .radius(5.0)
                    .background(theme.popover.alpha(0.88))
                    .place(Some(8.0), Some(8.0), None, None),
                ])
                .size(draw_w, draw_h)
                .border(theme.primary.alpha(0.45));
                let cmp_bar = row([
                    icon("slider.horizontal.below.rectangle", 12.0, theme.primary),
                    words(
                        if self.chinese {
                            format!(
                                "图片版本对比滑块：{old_lbl} vs 当前（{:.0}%）",
                                cur_ratio * 100.0
                            )
                        } else {
                            format!(
                                "Before/After Image Compare: {old_lbl} vs Current ({:.0}%)",
                                cur_ratio * 100.0
                            )
                        },
                        11.5,
                        theme.foreground,
                    )
                    .medium()
                    .grow(),
                    button(
                        theme,
                        self.say("退出对比", "Exit Compare"),
                        BtnKind::Secondary,
                        on(move |desk| {
                            desk.doc_stage.image_compare.remove(&p_exit);
                        }),
                    )
                    .height(22.0),
                ])
                .gap(8.0)
                .height(30.0)
                .pad_x(10.0)
                .background(theme.card);
                let centered = column([compare_stage])
                    .align(Align::Center)
                    .justify(Align::Center)
                    .background(bg)
                    .grow();
                return column([
                    toolbar,
                    line(theme.border),
                    cmp_bar,
                    line(theme.border),
                    centered,
                ]);
            }
        }
        let frame_content = if st.checkerboard {
            if let Some(checker) = checkerboard_thumb(theme.dark, draw_w, draw_h) {
                stack([
                    row([thumb(checker, draw_w, draw_h)]).size(draw_w, draw_h),
                    row([thumb(Rc::clone(pic), draw_w, draw_h).name("picture")])
                        .size(draw_w, draw_h)
                        .align(Align::Center)
                        .justify(Align::Center),
                ])
                .size(draw_w, draw_h)
            } else {
                row([thumb(Rc::clone(pic), draw_w, draw_h).name("picture")]).size(draw_w, draw_h)
            }
        } else {
            row([thumb(Rc::clone(pic), draw_w, draw_h).name("picture")]).size(draw_w, draw_h)
        };
        let mut frame = frame_content.size(draw_w, draw_h);
        if st.checkerboard {
            frame = frame.border(theme.border);
        }
        let pan = st.pan;
        let is_fit = st.fit;
        let canvas = stack([column([frame]).place(
            Some((room_h - draw_h) / 2.0 + 24.0 + pan.1),
            None,
            None,
            Some((room_w - draw_w) / 2.0 + 24.0 + pan.0),
        )])
        .name("image-canvas")
        .clip()
        .background(bg)
        .on_click(hears(move |desk: &mut Self, click: Click| {
            if click.count > 1 {
                desk.image_zoom(id, 1.0, !is_fit);
            }
        }))
        .on_drag(hears(move |desk: &mut Self, drag: Drag| {
            if let Some(doc) = desk.documents.iter_mut().find(|d| d.id == id) {
                if !doc.image.fit {
                    let base = doc.image.drag_from.unwrap_or(doc.image.pan);
                    doc.image.pan = (base.0 + drag.x, base.1 + drag.y);
                    doc.image.drag_from = (!drag.ended).then_some(base);
                }
            }
        }))
        .on_scroll(hears(move |desk: &mut Self, (dx, dy): (f64, f64)| {
            if let Some(doc) = desk.documents.iter_mut().find(|d| d.id == id) {
                if !doc.image.fit {
                    doc.image.pan = (doc.image.pan.0 + dx, doc.image.pan.1 + dy);
                }
            }
        }))
        .on_pinch(hears(move |desk: &mut Self, by: f64| {
            desk.image_zoom(id, scale * (1.0 + by), false);
        }))
        .grow();

        column([toolbar, line(theme.border), canvas])
    }
}
