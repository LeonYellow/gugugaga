//! Inline PDF viewer backed by `gugugaga_kit::pdf::PdfDoc` with bounded LRU page rendering.

use gugugaga_kit::element::*;
use gugugaga_kit::list::{Landing, List, RowHeight};
use gugugaga_kit::pdf::PdfDoc;
use gugugaga_kit::thumb::Thumb;
use std::cell::RefCell;
use std::rc::Rc;

use super::page::size as format_size;
use super::Document;
use crate::desk::parts::{button, hears, on, Kind as BtnKind};
use crate::desk::Desk;

const MAX_CACHE_PAGES: usize = 16;

pub struct PdfState {
    doc: Option<Rc<PdfDoc>>,
    pub size_bytes: u64,
    pub zoom: f64,
    pub rotation: u16,
    pub current_page: usize,
    pub jump_draft: String,
    pub reveal_step: u64,
    pub reveal_page: Option<(u64, usize)>,
    /// Interactive mouse-drag box-selection mode for PDF review anchoring.
    pub select_mode: bool,
    /// Active normalized selection box `(0-based page_index, [x%, y%, w%, h%])`.
    pub selection_box: Option<(usize, [f32; 4])>,
    cache: RefCell<PdfPageCache>,
}

type PdfPageKey = (usize, u32, u16);
type PdfPageCache = Vec<(PdfPageKey, Rc<Thumb>)>;

pub fn is_pdf(path: &str) -> bool {
    path.rsplit('.')
        .next()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
}

impl PdfState {
    pub fn new(bytes: &[u8], size_bytes: u64) -> Self {
        let doc = PdfDoc::from_bytes(bytes).map(Rc::new);
        Self {
            doc,
            size_bytes,
            zoom: 1.0,
            rotation: 0,
            current_page: 0,
            jump_draft: "1".into(),
            reveal_step: 0,
            reveal_page: None,
            select_mode: false,
            selection_box: None,
            cache: RefCell::new(Vec::new()),
        }
    }

    pub fn page_count(&self) -> usize {
        self.doc.as_ref().map_or(0, |d| d.page_count())
    }

    fn page_thumb(&self, page: usize, base_width: f64) -> Option<Rc<Thumb>> {
        let doc = self.doc.as_ref()?;
        let target_w = (base_width * self.zoom).round().clamp(120.0, 2400.0);
        let key = (page, target_w as u32, self.rotation);
        let mut cache = self.cache.borrow_mut();
        if let Some(pos) = cache.iter().position(|(k, _)| *k == key) {
            let entry = cache.remove(pos);
            let pic = Rc::clone(&entry.1);
            cache.push(entry);
            return Some(pic);
        }
        let pic = doc.render_page(page, target_w, self.rotation)?;
        cache.push((key, Rc::clone(&pic)));
        if cache.len() > MAX_CACHE_PAGES {
            cache.remove(0);
        }
        Some(pic)
    }
}

impl Desk {
    pub(in crate::desk) fn pdf_step_page(&mut self, id: u64, delta: isize) {
        let Some(super::Content::Pdf(pdf)) = self
            .documents
            .iter_mut()
            .find(|d| d.id == id)
            .map(|d| &mut d.content)
        else {
            return;
        };
        let count = pdf.page_count();
        if count == 0 {
            return;
        }
        let next = (pdf.current_page as isize + delta).clamp(0, count as isize - 1) as usize;
        pdf.current_page = next;
        pdf.jump_draft = format!("{}", next + 1);
        pdf.reveal_step += 1;
        pdf.reveal_page = Some((pdf.reveal_step, next));
    }

    pub(in crate::desk) fn pdf_jump(&mut self, id: u64, raw: &str) {
        let Some(super::Content::Pdf(pdf)) = self
            .documents
            .iter_mut()
            .find(|d| d.id == id)
            .map(|d| &mut d.content)
        else {
            return;
        };
        let count = pdf.page_count();
        if let Ok(num) = raw.trim().parse::<usize>() {
            if count > 0 {
                let next = num.clamp(1, count) - 1;
                pdf.current_page = next;
                pdf.jump_draft = format!("{}", next + 1);
                pdf.reveal_step += 1;
                pdf.reveal_page = Some((pdf.reveal_step, next));
            }
        }
    }

    pub(in crate::desk) fn pdf_zoom(&mut self, id: u64, next: f64) {
        if let Some(super::Content::Pdf(pdf)) = self
            .documents
            .iter_mut()
            .find(|d| d.id == id)
            .map(|d| &mut d.content)
        {
            pdf.zoom = next.clamp(0.5, 3.0);
        }
    }

    pub(in crate::desk) fn pdf_rotate(&mut self, id: u64) {
        if let Some(super::Content::Pdf(pdf)) = self
            .documents
            .iter_mut()
            .find(|d| d.id == id)
            .map(|d| &mut d.content)
        {
            pdf.rotation = (pdf.rotation + 90) % 360;
            pdf.cache.borrow_mut().clear();
        }
    }

    pub(super) fn pdf_view(&self, doc: &Document, pdf: &PdfState, area: (f64, f64)) -> Element {
        let theme = &self.theme;
        let id = doc.id;
        let count = pdf.page_count();
        let path_open = doc.path.clone();
        let pct = (pdf.zoom * 100.0).round() as i64;
        let cur_zoom = pdf.zoom;
        let mut toolbar_parts = vec![
            row([icon("chevron.up", 12.0, theme.foreground)])
                .name("pdf-prev")
                .size(24.0, 24.0)
                .radius(5.0)
                .justify(Align::Center)
                .hover(theme.accent)
                .on_click(on(move |desk: &mut Self| desk.pdf_step_page(id, -1))),
            row([icon("chevron.down", 12.0, theme.foreground)])
                .name("pdf-next")
                .size(24.0, 24.0)
                .radius(5.0)
                .justify(Align::Center)
                .hover(theme.accent)
                .on_click(on(move |desk: &mut Self| desk.pdf_step_page(id, 1))),
            row([field(gugugaga_kit::element::Field {
                value: pdf.jump_draft.clone(),
                placeholder: "1".into(),
                size: 12.0,
                mono: true,
                color: theme.foreground,
                soft: theme.muted_foreground,
                secret: false,
                enabled: count > 0,
                multiline: false,
                spellcheck: false,
                focused: false,
                changed: Some(crate::desk::parts::hears(
                    move |desk: &mut Self, v: String| {
                        if let Some(super::Content::Pdf(p)) = desk
                            .documents
                            .iter_mut()
                            .find(|d| d.id == id)
                            .map(|d| &mut d.content)
                        {
                            p.jump_draft = v;
                        }
                    },
                )),
                key: Some(Rc::new(move |k| {
                    if matches!(k, Key::Enter { .. }) {
                        crate::desk::enter(move |desk| {
                            let draft = desk.documents.iter().find(|d| d.id == id).and_then(|d| {
                                match &d.content {
                                    super::Content::Pdf(p) => Some(p.jump_draft.clone()),
                                    _ => None,
                                }
                            });
                            if let Some(raw) = draft {
                                desk.pdf_jump(id, &raw);
                            }
                        });
                        return true;
                    }
                    false
                })),
                pasted: None,
                blurred: None,
                edited: None,
                caret: None,
                chosen: None,
                enter_mode: None,
            })
            .width(36.0)])
            .height(22.0)
            .pad_x(6.0)
            .radius(5.0)
            .border(theme.border)
            .background(theme.card),
            words(format!("/ {count}"), 12.0, theme.muted_foreground).mono(),
            upright_line(theme.border).height(14.0),
            row([icon("minus", 11.0, theme.foreground)])
                .name("pdf-zoom-out")
                .size(22.0, 22.0)
                .radius(5.0)
                .justify(Align::Center)
                .hover(theme.accent)
                .on_click(on(move |desk: &mut Self| {
                    desk.pdf_zoom(id, cur_zoom - 0.25)
                })),
            words(format!("{pct}%"), 11.5, theme.foreground)
                .mono()
                .width(42.0)
                .text_align(Align::Center),
            row([icon("plus", 11.0, theme.foreground)])
                .name("pdf-zoom-in")
                .size(22.0, 22.0)
                .radius(5.0)
                .justify(Align::Center)
                .hover(theme.accent)
                .on_click(on(move |desk: &mut Self| {
                    desk.pdf_zoom(id, cur_zoom + 0.25)
                })),
            button(
                theme,
                self.say("适应", "Fit"),
                BtnKind::Secondary,
                on(move |desk: &mut Self| desk.pdf_zoom(id, 1.0)),
            )
            .height(22.0),
            button(
                theme,
                self.say("旋转 90°", "Rotate 90°"),
                BtnKind::Secondary,
                on(move |desk: &mut Self| desk.pdf_rotate(id)),
            )
            .height(22.0),
            button(
                theme,
                if pdf.select_mode {
                    self.say("框选批注中 ✓", "Box Select On ✓")
                } else {
                    self.say("框选批注", "Box Select")
                },
                if pdf.select_mode {
                    BtnKind::Primary
                } else {
                    BtnKind::Secondary
                },
                on(move |desk: &mut Self| {
                    if let Some(super::Content::Pdf(p)) = desk
                        .documents
                        .iter_mut()
                        .find(|d| d.id == id)
                        .map(|d| &mut d.content)
                    {
                        p.select_mode = !p.select_mode;
                    }
                }),
            )
            .name("pdf box select toggle")
            .height(22.0),
            space(),
            words(format_size(pdf.size_bytes), 11.5, theme.muted_foreground),
        ];
        if let Some((pg, bx)) = pdf.selection_box {
            let p_rev = doc.path.clone();
            toolbar_parts.insert(
                toolbar_parts.len() - 2,
                button(
                    theme,
                    &format!(
                        "{} p.{} ({:.0}%×{:.0}%)",
                        self.say("批注框选区域", "Review Box"),
                        pg + 1,
                        bx[2] * 100.0,
                        bx[3] * 100.0
                    ),
                    BtnKind::Primary,
                    on(move |desk| desk.add_pdf_box_review(&p_rev, pg + 1, bx)),
                )
                .height(22.0),
            );
        }
        if doc.home.host.is_none() {
            toolbar_parts.push(
                button(
                    theme,
                    self.say("用默认程序打开", "Open Default"),
                    BtnKind::Secondary,
                    on(move |desk: &mut Self| desk.open_with_its_program(&path_open)),
                )
                .height(22.0),
            );
        }
        let toolbar = row(toolbar_parts)
            .name("pdf-toolbar")
            .gap(6.0)
            .height(34.0)
            .pad_x(10.0)
            .background(theme.sidebar);

        let body = if count == 0 {
            column([words(
                self.say("无法解析此 PDF 文件", "Unable to read this PDF file"),
                13.0,
                theme.muted_foreground,
            )])
            .align(Align::Center)
            .justify(Align::Center)
            .grow()
        } else {
            let base_w = (area.0 - 64.0).clamp(240.0, 960.0);
            let theme_c = theme.clone();
            let thumbs: Vec<(Option<Rc<Thumb>>, f64, f64)> = (0..count)
                .map(|i| {
                    let (rw, rh) = pdf.doc.as_ref().map_or((612.0, 792.0), |d| d.page_size(i));
                    let (dw, dh) = if pdf.rotation == 90 || pdf.rotation == 270 {
                        (rh, rw)
                    } else {
                        (rw, rh)
                    };
                    let target_w = (base_w * pdf.zoom).clamp(120.0, 2400.0);
                    let target_h = target_w * (dh / dw.max(1.0));
                    let pic = if (i as isize - pdf.current_page as isize).abs() <= 4 || count <= 8 {
                        pdf.page_thumb(i, base_w)
                    } else {
                        None
                    };
                    (pic, target_w, target_h)
                })
                .collect();
            let pdf_doc = pdf.doc.clone();
            let zoom = pdf.zoom;
            let rotation = pdf.rotation;
            let select_mode = pdf.select_mode;
            let sel_box = pdf.selection_box;
            let list_view = list(List {
                margin: 18.0,
                reveal: pdf.reveal_page,
                landing: Landing::Top,
                ..List::new(
                    count,
                    RowHeight::About(620.0),
                    |at| format!("pdf-page-{at}"),
                    move |at| {
                        let (cached, tw, th) =
                            thumbs.get(at).cloned().unwrap_or((None, base_w, 600.0));
                        let pic = cached.or_else(|| {
                            pdf_doc.as_ref()?.render_page(
                                at,
                                (base_w * zoom).clamp(120.0, 2400.0),
                                rotation,
                            )
                        });
                        let page_key = format!("pdf-canvas-{id}-{at}");
                        let mut layers: Vec<Element> = vec![match pic {
                            Some(p) => row([thumb(p, tw, th)])
                                .size(tw, th)
                                .background(gugugaga_kit::theme::Rgba::hex(0xffffff)),
                            None => row([words(
                                format!("Page {}", at + 1),
                                12.0,
                                theme_c.muted_foreground,
                            )])
                            .size(tw, th)
                            .justify(Align::Center)
                            .background(theme_c.card),
                        }];
                        if let Some((sp, b)) = sel_box.filter(|(sp, _)| *sp == at) {
                            let _ = sp;
                            let rx = (f64::from(b[0]) * tw).clamp(0.0, tw);
                            let ry = (f64::from(b[1]) * th).clamp(0.0, th);
                            let rw = (f64::from(b[2]) * tw).max(4.0);
                            let rh = (f64::from(b[3]) * th).max(4.0);
                            layers.push(
                                row([])
                                    .size(rw, rh)
                                    .border(theme_c.primary)
                                    .background(theme_c.primary.alpha(0.18))
                                    .place(Some(ry), None, None, Some(rx)),
                            );
                        }
                        let mut card = stack(layers)
                            .key(page_key.clone())
                            .name(page_key.clone())
                            .size(tw, th)
                            .radius(4.0)
                            .clip()
                            .border(theme_c.border);
                        if select_mode {
                            let pk = page_key.clone();
                            card = card.on_drag(hears(move |desk: &mut Self, drag: Drag| {
                                let Some((fx, fy, fw, fh)) = desk.tree.frame(&pk) else {
                                    return;
                                };
                                if fw <= 1.0 || fh <= 1.0 {
                                    return;
                                }
                                let x1 = ((drag.at.0 - drag.x - fx) / fw).clamp(0.0, 1.0);
                                let y1 = ((drag.at.1 - drag.y - fy) / fh).clamp(0.0, 1.0);
                                let x2 = ((drag.at.0 - fx) / fw).clamp(0.0, 1.0);
                                let y2 = ((drag.at.1 - fy) / fh).clamp(0.0, 1.0);
                                let bx = [
                                    x1.min(x2) as f32,
                                    y1.min(y2) as f32,
                                    (x2 - x1).abs().max(0.02) as f32,
                                    (y2 - y1).abs().max(0.02) as f32,
                                ];
                                if let Some(super::Content::Pdf(p)) = desk
                                    .documents
                                    .iter_mut()
                                    .find(|d| d.id == id)
                                    .map(|d| &mut d.content)
                                {
                                    p.selection_box = Some((at, bx));
                                }
                            }));
                        }
                        column([
                            card,
                            words(format!("{}", at + 1), 11.0, theme_c.muted_foreground).mono(),
                        ])
                        .gap(6.0)
                        .align(Align::Center)
                        .pad(12.0, 0.0, 12.0, 0.0)
                    },
                )
            })
            .name("pdf-pages")
            .grow();
            list_view
        };

        column([toolbar, line(theme.border), body])
            .name("pdf-viewer")
            .background(theme.muted.alpha(if theme.dark { 0.25 } else { 0.45 }))
    }
}
