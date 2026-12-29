//! Standalone `.mmd` / `.mermaid` diagram viewer with Preview, Split, and Source modes.

use base64::{engine::general_purpose::STANDARD, Engine};
use gugugaga_kit::element::*;
use gugugaga_kit::native::Native;
use serde_json::json;
use std::rc::Rc;

use super::markdown::DiagramEntry;
use super::Document;
use crate::desk::parts::{button, on, Kind as BtnKind};
use crate::desk::seeking::Where;
use crate::desk::Desk;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MermaidMode {
    #[default]
    Preview,
    Split,
    Source,
}

#[derive(Clone, Copy, Debug)]
pub struct MermaidState {
    pub mode: MermaidMode,
    pub zoom: f64,
}

impl Default for MermaidState {
    fn default() -> Self {
        Self {
            mode: MermaidMode::Preview,
            zoom: 1.0,
        }
    }
}

pub fn is_mermaid(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or_default().to_lowercase();
    matches!(ext.as_str(), "mmd" | "mermaid")
}

impl Desk {
    pub(super) fn ensure_standalone_mermaid(&mut self, path: &str) {
        let Some(src) = self.document(path).and_then(Document::text) else {
            return;
        };
        if src.trim().is_empty() {
            return;
        }
        let dark = self.theme.dark;
        let key = ("mermaid".to_owned(), src.clone(), dark);
        if self.md.diagrams.contains_key(&key) {
            return;
        }
        let hex = |c: gugugaga_kit::theme::Rgba| {
            format!("#{:02x}{:02x}{:02x}", c.rgb.0, c.rgb.1, c.rgb.2)
        };
        let req = json!({
            "kind": "mermaid",
            "source": src,
            "dark": dark,
            "bg": hex(self.theme.editor),
            "fg": hex(self.theme.foreground),
            "muted": hex(self.theme.muted_foreground),
            "border": hex(self.theme.border),
            "surface": hex(self.theme.card),
            "accent": hex(self.theme.info),
            "maxWidth": 1200,
        });
        self.md.diagrams.insert(key.clone(), DiagramEntry::Pending);
        self.client
            .ask("markdown:renderDiagram", vec![req], move |desk, answer| {
                let entry = match answer {
                    Ok(val) if val["ok"] == true => {
                        let bytes = val["png"]
                            .as_str()
                            .and_then(|s| STANDARD.decode(s).ok())
                            .unwrap_or_default();
                        match gugugaga_kit::thumb::Thumb::read(&bytes, 1200.0) {
                            Some(thumb) => DiagramEntry::Ready(thumb, bytes),
                            None => DiagramEntry::Failed("Could not decode diagram image".into()),
                        }
                    }
                    Ok(val) => DiagramEntry::Failed(
                        val["error"]
                            .as_str()
                            .unwrap_or("Diagram render failed")
                            .to_owned(),
                    ),
                    Err(err) => DiagramEntry::Failed(err),
                };
                desk.md.diagrams.insert(key, entry);
            });
    }

    pub(in crate::desk) fn set_mermaid_mode(&mut self, path: &str, mode: MermaidMode) {
        if let Some(doc) = self.document_mut(path) {
            doc.mermaid.mode = mode;
            doc.reads = mode == MermaidMode::Preview;
        }
        if mode != MermaidMode::Source {
            self.ensure_standalone_mermaid(path);
        }
        if mode != MermaidMode::Preview {
            self.ready(path);
        }
        self.want_keys();
    }

    pub(in crate::desk) fn mermaid_zoom(&mut self, id: u64, next: f64) {
        if let Some(doc) = self.documents.iter_mut().find(|d| d.id == id) {
            doc.mermaid.zoom = next.clamp(0.25, 4.0);
        }
    }

    pub(in crate::desk) fn export_mermaid_png(&mut self, id: u64) {
        let dark = self.theme.dark;
        let Some((default_name, bytes)) =
            self.documents.iter().find(|d| d.id == id).and_then(|d| {
                let src = d.text()?;
                let key = ("mermaid".to_owned(), src, dark);
                let DiagramEntry::Ready(_, bytes) = self.md.diagrams.get(&key)? else {
                    return None;
                };
                let name = crate::desk::home::split(&d.path).1;
                let stem = name.rsplit_once('.').map_or(name, |it| it.0);
                Some((format!("{stem}.png"), bytes.clone()))
            })
        else {
            return;
        };
        self.client.ask(
            "shell:pickSavePath",
            vec![json!({ "defaultPath": default_name })],
            move |desk, chosen| {
                let Ok(v) = chosen else { return };
                let Some(dest) = v.as_str().filter(|s| !s.is_empty()).map(str::to_owned) else {
                    return;
                };
                let b64 = STANDARD.encode(&bytes);
                let req = json!({
                    "filePath": dest,
                    "bytes": { "$": "bytes", "v": b64 },
                });
                desk.client
                    .ask("fs:writeFileBytes", vec![req], move |desk, res| match res {
                        Ok(_) => {
                            let msg = desk.say("已导出 PNG", "Exported PNG").to_owned();
                            desk.tell(msg, None);
                        }
                        Err(err) => desk.complain(err),
                    });
            },
        );
    }

    pub(super) fn mermaid_preview(&self, doc: &Document, area: (f64, f64)) -> Element {
        let theme = &self.theme;
        let id = doc.id;
        let zoom = doc.mermaid.zoom;
        let src = doc.text().unwrap_or_default();
        let key = ("mermaid".to_owned(), src.clone(), theme.dark);
        let entry = self.md.diagrams.get(&key).cloned();
        let ready_bytes = match &entry {
            Some(DiagramEntry::Ready(_, bytes)) => Some(bytes.clone()),
            _ => None,
        };
        let pct = (zoom * 100.0).round() as i64;
        let copy_src = src.clone();
        let mut bar_parts = vec![
            row([icon("minus", 11.0, theme.foreground)])
                .name("mmd-zoom-out")
                .size(22.0, 22.0)
                .radius(5.0)
                .justify(Align::Center)
                .hover(theme.accent)
                .on_click(on(move |desk: &mut Self| desk.mermaid_zoom(id, zoom * 0.8))),
            words(format!("{pct}%"), 11.5, theme.foreground)
                .mono()
                .width(42.0)
                .text_align(Align::Center),
            row([icon("plus", 11.0, theme.foreground)])
                .name("mmd-zoom-in")
                .size(22.0, 22.0)
                .radius(5.0)
                .justify(Align::Center)
                .hover(theme.accent)
                .on_click(on(move |desk: &mut Self| {
                    desk.mermaid_zoom(id, zoom * 1.25)
                })),
            button(
                theme,
                self.say("适应", "Fit"),
                BtnKind::Secondary,
                on(move |desk: &mut Self| desk.mermaid_zoom(id, 1.0)),
            )
            .height(22.0),
            space(),
            button(
                theme,
                self.say("复制源码", "Copy Source"),
                BtnKind::Secondary,
                on(move |_| gugugaga_kit::clipboard::write(&copy_src)),
            )
            .height(22.0),
        ];
        if let Some(bytes) = ready_bytes.clone() {
            bar_parts.push(
                button(
                    theme,
                    self.say("全屏查看", "Fullscreen"),
                    BtnKind::Secondary,
                    on(move |desk: &mut Self| {
                        let p = std::env::temp_dir().join(format!("gugugaga-mmd-{id}.png"));
                        if std::fs::write(&p, &bytes).is_ok() {
                            let s = p.to_string_lossy().into_owned();
                            desk.view_picture(&s, vec![s.clone()], None);
                        }
                    }),
                )
                .height(22.0),
            );
            bar_parts.push(
                button(
                    theme,
                    self.say("导出 PNG…", "Export PNG…"),
                    BtnKind::Secondary,
                    on(move |desk: &mut Self| desk.export_mermaid_png(id)),
                )
                .height(22.0),
            );
        }
        let toolbar = row(bar_parts)
            .name("mermaid-toolbar")
            .gap(6.0)
            .height(34.0)
            .pad_x(10.0)
            .background(theme.sidebar);

        let body = match entry {
            Some(DiagramEntry::Ready(pic, _)) => {
                let cap_w = ((area.0 - 48.0).max(160.0) * zoom).min(2400.0);
                let cap_h = ((area.1 - 96.0).max(120.0) * zoom).min(2400.0);
                scroll([column([thumb(pic, cap_w, cap_h).name("mermaid-diagram")])
                    .align(Align::Center)
                    .justify(Align::Center)
                    .padding(20.0)])
                .grow()
            }
            Some(DiagramEntry::Failed(err)) => column([
                words(err, 12.0, theme.warning).lines(4),
                words(src, 12.0, theme.muted_foreground).mono().lines(12),
            ])
            .gap(10.0)
            .padding(20.0)
            .grow(),
            _ => row([
                spinner(14.0),
                words(
                    self.say("渲染中…", "Rendering…"),
                    12.5,
                    theme.muted_foreground,
                ),
            ])
            .gap(8.0)
            .justify(Align::Center)
            .align(Align::Center)
            .grow(),
        };
        column([toolbar, line(theme.border), body]).background(theme.editor)
    }

    pub(super) fn mermaid_split(
        &self,
        doc: &Document,
        editor: Rc<gugugaga_kit::editor::Editor>,
        area: (f64, f64),
    ) -> Element {
        let editor_native: Rc<dyn Native> = editor;
        let mut layers = column([native(editor_native).name("editor")]);
        if let Some(bar) = self.seek_bar(&Where::File(doc.path.clone())) {
            layers = layers.with(bar);
        }
        let preview = self.mermaid_preview(doc, (area.0 * 0.5, area.1));
        row([
            layers.share(1.0),
            upright_line(self.theme.border),
            preview.share(1.0),
        ])
        .stretch()
    }
}
