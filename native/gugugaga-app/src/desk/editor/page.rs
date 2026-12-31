//! What a file looks like in its tab: where it is, what is wrong with it, and its text.

use gugugaga_kit::element::*;
use gugugaga_kit::list::{List, RowHeight};
use gugugaga_kit::menu::Item;
use gugugaga_kit::native::Native;
use gugugaga_kit::prose::Prose;
use gugugaga_kit::thumb::Thumb;
use serde_json::json;
use std::rc::Rc;

use super::{
    is_csv, is_markdown, is_mermaid, is_notebook, is_svg, Content, CsvMode, Document, MdMode,
    MermaidMode, NbMode, SvgMode, Trouble,
};
use crate::desk::chat::quotes::{place, Quote, QUOTE};
use crate::desk::files::{linked, linked_spot, Opening};
use crate::desk::home::{split, Home};
use crate::desk::model::Tab;
use crate::desk::parts::*;
use crate::desk::seeking::Where;
use crate::desk::Desk;

const BAR: f64 = 30.0;
/// Text is no wider than one can read.
const WIDEST: f64 = 780.0;
const TEXT: f64 = 14.0;

/// How large something is, for people.
pub fn size(bytes: u64) -> String {
    let units = ["B", "KB", "MB", "GB"];
    let (mut left, mut at) = (bytes as f64, 0);
    while left >= 1000.0 && at + 1 < units.len() {
        left /= 1000.0;
        at += 1;
    }
    if at == 0 || left >= 100.0 {
        format!("{left:.0} {}", units[at])
    } else {
        format!("{left:.1} {}", units[at])
    }
}

/// Where a link in a file leads, from the folder that file is in.
fn beside(path: &str, link: &str) -> String {
    let file = linked(link);
    if file.starts_with('/') {
        return file;
    }
    let mut parts: Vec<&str> = split(path).0.split('/').collect();
    for part in file.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.len() > 1 => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts.join("/")
}

impl Desk {
    pub(in crate::desk) fn document_page(&self, tab: &Tab, area: (f64, f64)) -> Element {
        self.file_view(&tab.entity, area)
            .key(format!("document-{}", tab.id))
    }

    /// A file with everything around it.
    pub(in crate::desk) fn file_view(&self, path: &str, area: (f64, f64)) -> Element {
        let Some(document) = self.document(path) else {
            return space();
        };
        let mut parts = vec![self.document_bar(document)];
        if let Some(strip) = self.doc_stage_strip(document) {
            parts.push(line(self.theme.border));
            parts.push(strip);
        }
        parts.extend(self.doc_version_drawer(document));
        parts.extend(self.trouble_bar(document));
        parts.extend(self.clash_bar(document));
        parts.extend(self.advice_bar(document));
        if is_markdown(&document.path) {
            parts.extend(self.md_notes_bar(document));
            if document.md_mode == MdMode::Rich && !document.contrast {
                parts.push(self.md_toolbar());
                parts.push(line(self.theme.border));
            }
        }
        let contrast = self.contrast_of(&document.path);
        let is_md = is_markdown(&document.path);
        let content = if let Some(slides) = self.doc_slides_view(document) {
            slides
        } else if super::is_multitable(&document.path) {
            self.multitable_view(&document.path)
        } else if let Some(special) = self.special_document_view(document) {
            special
        } else {
            match &document.content {
                Content::Pdf(pdf) => {
                    self.pdf_view(document, pdf, (area.0, (area.1 - BAR).max(120.0)))
                }
                Content::Media(media) => self.media_view(document, media),
                _ if is_csv(&document.path)
                    && document.is_text()
                    && document
                        .csv
                        .as_ref()
                        .is_some_and(|c| c.mode == CsvMode::Table) =>
                {
                    self.csv_view(document, area.0)
                }
                _ if is_notebook(&document.path)
                    && document.is_text()
                    && document
                        .notebook
                        .as_ref()
                        .is_some_and(|n| n.mode == NbMode::Notebook) =>
                {
                    self.notebook_view(document, area.0)
                }
                _ if is_svg(&document.path)
                    && document.is_text()
                    && document.image.svg_mode == SvgMode::Preview
                    && document.image.svg_thumb.is_some() =>
                {
                    let pic = document.image.svg_thumb.as_ref().unwrap();
                    self.image_view(document, pic, (area.0, (area.1 - BAR).max(120.0)))
                }
                _ if is_mermaid(&document.path)
                    && document.is_text()
                    && document.mermaid.mode == MermaidMode::Preview =>
                {
                    self.mermaid_preview(document, (area.0, (area.1 - BAR).max(120.0)))
                }
                _ if self.is_read(document) && document.blocks.is_some() => {
                    let main_w = area.0 - if document.show_toc { 200.0 } else { 0.0 };
                    let main_view = if is_markdown(&document.path)
                        && (document.md_mode == MdMode::Rich
                            || document.text().is_some_and(|t| t.contains(":::columns")))
                    {
                        self.block_doc_view(document, main_w)
                    } else {
                        self.reading(document, main_w)
                    };
                    if let Some(toc) = self.md_toc_panel(document) {
                        row([toc, upright_line(self.theme.border), main_view.grow()]).stretch()
                    } else {
                        main_view
                    }
                }
                Content::Editor(_) if contrast.is_some() => {
                    contrast.map_or_else(space, |it| self.single_view(it, area.0))
                }
                Content::Editor(editor)
                    if is_mermaid(&document.path)
                        && document.mermaid.mode == MermaidMode::Split =>
                {
                    self.mermaid_split(
                        document,
                        Rc::clone(editor),
                        (area.0, (area.1 - BAR).max(120.0)),
                    )
                }
                Content::Editor(editor) => {
                    let editor: Rc<dyn Native> = Rc::<gugugaga_kit::editor::Editor>::clone(editor);
                    let mut layers = column([native(editor).name("editor")]);
                    if let Some(bar) = self.seek_bar(&Where::File(document.path.clone())) {
                        layers = layers.with(bar);
                    }
                    if let Some(popup) = self.completion_popup_layer(document, area) {
                        layers = layers.with(popup);
                    }
                    if let Some(hover) = self.hover_card_layer(document, area) {
                        layers = layers.with(hover);
                    }
                    if is_md
                        && matches!(document.md_mode, MdMode::Split | MdMode::Rich)
                        && document.blocks.is_some()
                    {
                        let toc_w = if document.show_toc { 200.0 } else { 0.0 };
                        let preview_w = ((area.0 - toc_w) * 0.5).max(160.0);
                        let preview = if document.md_mode == MdMode::Rich {
                            self.block_doc_view(document, preview_w)
                        } else {
                            self.reading(document, preview_w)
                        };
                        let split_view = row([
                            layers.share(1.0),
                            upright_line(self.theme.border),
                            preview.share(1.0),
                        ])
                        .stretch();
                        if let Some(toc) = self.md_toc_panel(document) {
                            row([toc, upright_line(self.theme.border), split_view.grow()]).stretch()
                        } else {
                            split_view
                        }
                    } else {
                        layers
                    }
                }
                Content::Waiting | Content::Text(_) => space(),
                Content::Picture(Some(picture)) => {
                    self.image_view(document, picture, (area.0, (area.1 - BAR).max(120.0)))
                }
                Content::Picture(None) => self.unreadable(document, 0),
                Content::Other(size) => self.unreadable(document, *size),
                Content::Refused(reason) => self.refused_file(document, reason),
            }
        };
        parts.push(content.grow());
        if let Some(peek) = self.peek_panel_view(document) {
            parts.push(peek);
        }
        if let Some(bar) = self.vim_status_bar(document) {
            parts.push(line(self.theme.border));
            parts.push(bar);
        }
        column(parts).background(self.theme.editor)
    }

    fn vim_status_bar(&self, document: &Document) -> Option<Element> {
        if self.settings["editorKeybindings"] != "vim"
            || self.is_read(document)
            || document.contrast
        {
            return None;
        }
        let editor = document.editor()?;
        let state = document.vim.clone().or_else(|| editor.vim_state())?;
        let theme = &self.theme;
        let (mode_label, badge_bg) = match state.mode {
            gugugaga_kit::editor::VimMode::Normal => ("NORMAL", theme.accent),
            gugugaga_kit::editor::VimMode::Insert => ("INSERT", theme.info.alpha(0.25)),
            gugugaga_kit::editor::VimMode::Visual => ("VISUAL", theme.warning.alpha(0.25)),
            gugugaga_kit::editor::VimMode::VisualLine => ("V-LINE", theme.warning.alpha(0.25)),
            gugugaga_kit::editor::VimMode::Command(_) => ("COMMAND", theme.accent),
        };
        let mut parts = vec![
            row([words(mode_label, 10.5, theme.foreground).mono().medium()])
                .pad_x(6.0)
                .height(16.0)
                .radius(3.0)
                .background(badge_bg),
        ];
        if let gugugaga_kit::editor::VimMode::Command(prefix) = state.mode {
            parts.push(
                words(format!("{prefix}{}", state.command), 11.5, theme.foreground)
                    .mono()
                    .grow(),
            );
        } else {
            parts.push(words(state.message, 11.0, theme.muted_foreground).grow());
        }
        if !state.keys.is_empty() {
            parts.push(words(state.keys, 11.0, theme.muted_foreground).mono());
        }
        Some(
            row(parts)
                .key("vim-status")
                .name("vim-status")
                .gap(8.0)
                .height(22.0)
                .pad_x(10.0)
                .background(theme.sidebar),
        )
    }

    fn document_bar(&self, document: &Document) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let (folder, name) = split(document.short());
        let place = if folder.is_empty() {
            String::new()
        } else {
            format!("{} › ", folder.replace('/', " › "))
        };
        let path = document.path.clone();
        let mut parts = vec![spans(
            vec![span(place), span(name).color(theme.foreground)],
            12.0,
            quiet,
        )
        .grow()
        .name("where")
        .on_click(on(move |desk| desk.show_in_tree(&path)))];
        if document.large {
            let said = self.say("文件太大，只能看", "Too large to be changed");
            parts.push(words(said, 12.0, quiet));
        }
        if let Some(pill) = self.problem_pill(document) {
            parts.push(pill);
        }
        if document.saving {
            parts.push(spinner(11.0));
        }
        if is_markdown(&document.path) && document.is_text() {
            let way = |zh, en, mode: MdMode| {
                let title = self.say(zh, en);
                let shown = document.md_mode == mode && !document.contrast;
                let color = if shown { theme.foreground } else { quiet };
                let own = document.path.clone();
                row([words(title, 12.0, color)])
                    .name(title)
                    .height(20.0)
                    .pad_x(7.0)
                    .radius(5.0)
                    .background_if(shown, theme.accent)
                    .on_click(on(move |desk: &mut Self| desk.set_md_mode(&own, mode)))
            };
            parts.push(
                row([
                    way("预览", "Preview", MdMode::Preview),
                    way("分屏", "Split", MdMode::Split),
                    way("富文本", "Rich", MdMode::Rich),
                    way("源码", "Source", MdMode::Source),
                ])
                .gap(1.0)
                .pad(1.0, 1.0, 1.0, 1.0)
                .radius(6.0)
                .background(theme.muted.alpha(0.6)),
            );
            let outline_hint = self.say("目录", "Outline");
            parts.push(self.small_toggle(
                icon("list.bullet.indent", 12.0, quiet),
                document.show_toc,
                outline_hint,
                Self::toggle_md_toc,
            ));
        } else if is_csv(&document.path) && document.is_text() {
            let cur = document.csv.as_ref().map_or(CsvMode::Table, |c| c.mode);
            let way = |zh, en, mode: CsvMode| {
                let title = self.say(zh, en);
                let shown = cur == mode && !document.contrast;
                let color = if shown { theme.foreground } else { quiet };
                let own = document.path.clone();
                row([words(title, 12.0, color)])
                    .name(title)
                    .height(20.0)
                    .pad_x(7.0)
                    .radius(5.0)
                    .background_if(shown, theme.accent)
                    .on_click(on(move |desk: &mut Self| desk.set_csv_mode(&own, mode)))
            };
            parts.push(
                row([
                    way("表格", "Table", CsvMode::Table),
                    way("源码", "Source", CsvMode::Source),
                ])
                .gap(1.0)
                .pad(1.0, 1.0, 1.0, 1.0)
                .radius(6.0)
                .background(theme.muted.alpha(0.6)),
            );
        } else if is_notebook(&document.path) && document.is_text() {
            let cur = document
                .notebook
                .as_ref()
                .map_or(NbMode::Notebook, |n| n.mode);
            let way = |zh, en, mode: NbMode| {
                let title = self.say(zh, en);
                let shown = cur == mode && !document.contrast;
                let color = if shown { theme.foreground } else { quiet };
                let own = document.path.clone();
                row([words(title, 12.0, color)])
                    .name(title)
                    .height(20.0)
                    .pad_x(7.0)
                    .radius(5.0)
                    .background_if(shown, theme.accent)
                    .on_click(on(move |desk: &mut Self| {
                        desk.set_notebook_mode(&own, mode)
                    }))
            };
            parts.push(
                row([
                    way("笔记本", "Notebook", NbMode::Notebook),
                    way("源码", "Source", NbMode::Source),
                ])
                .gap(1.0)
                .pad(1.0, 1.0, 1.0, 1.0)
                .radius(6.0)
                .background(theme.muted.alpha(0.6)),
            );
        } else if is_svg(&document.path) && document.is_text() {
            let cur = document.image.svg_mode;
            let way = |zh, en, mode: SvgMode| {
                let title = self.say(zh, en);
                let shown = cur == mode && !document.contrast;
                let color = if shown { theme.foreground } else { quiet };
                let own = document.path.clone();
                row([words(title, 12.0, color)])
                    .name(title)
                    .height(20.0)
                    .pad_x(7.0)
                    .radius(5.0)
                    .background_if(shown, theme.accent)
                    .on_click(on(move |desk: &mut Self| desk.set_svg_mode(&own, mode)))
            };
            parts.push(
                row([
                    way("预览", "Preview", SvgMode::Preview),
                    way("源码", "Source", SvgMode::Source),
                ])
                .gap(1.0)
                .pad(1.0, 1.0, 1.0, 1.0)
                .radius(6.0)
                .background(theme.muted.alpha(0.6)),
            );
        } else if is_mermaid(&document.path) && document.is_text() {
            let cur = document.mermaid.mode;
            let way = |zh, en, mode: MermaidMode| {
                let title = self.say(zh, en);
                let shown = cur == mode && !document.contrast;
                let color = if shown { theme.foreground } else { quiet };
                let own = document.path.clone();
                row([words(title, 12.0, color)])
                    .name(title)
                    .height(20.0)
                    .pad_x(7.0)
                    .radius(5.0)
                    .background_if(shown, theme.accent)
                    .on_click(on(move |desk: &mut Self| desk.set_mermaid_mode(&own, mode)))
            };
            parts.push(
                row([
                    way("预览", "Preview", MermaidMode::Preview),
                    way("分屏", "Split", MermaidMode::Split),
                    way("源码", "Source", MermaidMode::Source),
                ])
                .gap(1.0)
                .pad(1.0, 1.0, 1.0, 1.0)
                .radius(6.0)
                .background(theme.muted.alpha(0.6)),
            );
        }
        if let Some(contrast) = self.contrast_of(&document.path) {
            parts.extend(self.comparison_tools(contrast));
        }
        let marks = document.home.inside(&document.path);
        let changed = marks.and_then(|it| self.marks_of(&document.home).of(it));
        if (changed.is_some() || document.contrast) && document.editor().is_some() {
            let hint = self.say("在正文里显示改动", "Show changes in the text");
            parts.push(self.small_toggle(
                icon("plus.forwardslash.minus", 12.0, quiet),
                document.contrast,
                hint,
                Self::toggle_contrast,
            ));
        }
        let own = document.id;
        let hint = self.say("更多", "More");
        parts.push(
            row([icon("ellipsis", 13.0, quiet)])
                .name(hint)
                .hint(hint)
                .justify(Align::Center)
                .size(24.0, 22.0)
                .radius(5.0)
                .hover(theme.accent)
                .opens(menu(move |desk| desk.document_menu(own))),
        );
        row(parts)
            .key("document bar")
            .gap(8.0)
            .height(BAR)
            .pad(0.0, 8.0, 0.0, 14.0)
    }

    pub(in crate::desk) fn small_symbol(
        &self,
        sign: &str,
        hint: &'static str,
        act: impl Fn(&mut Self) + 'static,
    ) -> Element {
        let theme = &self.theme;
        row([icon(sign, 13.0, theme.muted_foreground)])
            .name(hint)
            .hint(hint)
            .justify(Align::Center)
            .size(24.0, 22.0)
            .radius(5.0)
            .hover(theme.accent)
            .on_click(on(act))
    }

    /// What is wrong with the file, and what the user can do about it.
    pub(in crate::desk) fn trouble_bar(&self, document: &Document) -> Option<Element> {
        let theme = &self.theme;
        let trouble = document.trouble?;
        let id = document.id;
        type Way = (&'static str, fn(&mut Desk, u64));
        let keep: fn(&mut Desk, u64) = |desk, id| desk.save_document(id, true, |_, _| {});
        let take: fn(&mut Desk, u64) = |desk, id| desk.take_disk(id);
        let (said, ways): (_, Vec<Way>) = match trouble {
            Trouble::Changed => (
                self.say(
                    "这个文件在磁盘上被改过，和你没保存的修改冲突。",
                    "This file was changed on the disk while you were changing it.",
                ),
                vec![
                    (self.say("用磁盘上的", "Take the one on the disk"), take),
                    (self.say("保存我的", "Save mine"), keep),
                ],
            ),
            Trouble::Gone => (
                self.say(
                    "这个文件已经不在磁盘上了。",
                    "This file is no longer on the disk.",
                ),
                vec![(self.say("重新写入", "Write it again"), keep)],
            ),
            Trouble::Encoding => (
                self.say(
                    "这个文件不是 UTF-8 编码，保存会改变它的编码。",
                    "This file is not in UTF-8, and saving would change that.",
                ),
                vec![(self.say("仍然保存", "Save anyway"), keep)],
            ),
        };
        let mut parts = vec![
            icon("exclamationmark.triangle", 13.0, theme.warning),
            words(said, 12.5, theme.foreground).lines(2).grow(),
        ];
        for (title, act) in ways {
            let act = on(move |desk: &mut Self| act(desk, id));
            parts.push(button(theme, title, Kind::Secondary, act).height(24.0));
        }
        Some(
            row(parts)
                .key("trouble")
                .name("trouble")
                .gap(8.0)
                .pad(6.0, 10.0, 6.0, 14.0)
                .background(theme.warning.alpha(0.1)),
        )
    }

    fn unreadable(&self, document: &Document, bytes: u64) -> Element {
        let theme = &self.theme;
        let said = self.say(
            "这里看不了这种文件",
            "This kind of file cannot be shown here",
        );
        let mut parts = vec![words(said, 14.0, theme.foreground).medium()];
        if bytes > 0 {
            parts.push(words(size(bytes), 12.5, theme.muted_foreground));
        }
        if document.home.host.is_none() {
            let (open, reveal) = (document.path.clone(), document.path.clone());
            parts.push(
                row([
                    button(
                        theme,
                        self.say("用默认程序打开", "Open with its own program"),
                        Kind::Secondary,
                        on(move |desk| desk.open_with_its_program(&open)),
                    ),
                    button(
                        theme,
                        self.reveal_in_files(),
                        Kind::Secondary,
                        on(move |desk| {
                            desk.client.tell("shell:openInFileManager", json!(reveal));
                        }),
                    ),
                ])
                .gap(8.0),
            );
        }
        column(parts)
            .gap(10.0)
            .align(Align::Center)
            .justify(Align::Center)
    }

    fn refused_file(&self, document: &Document, reason: &str) -> Element {
        let theme = &self.theme;
        let own = document.path.clone();
        column([
            words(
                self.say("文件打不开", "The file cannot be opened"),
                14.0,
                theme.foreground,
            )
            .medium(),
            words(reason, 12.5, theme.muted_foreground).lines(4),
            button(
                theme,
                self.say("再试一次", "Try again"),
                Kind::Secondary,
                on(move |desk| desk.read_document(&own)),
            ),
        ])
        .gap(10.0)
        .align(Align::Center)
        .justify(Align::Center)
    }

    // ---- how it reads ----

    fn reading(&self, document: &Document, across: f64) -> Element {
        let blocks = document.blocks.clone().unwrap_or_default();
        let (theme, path) = (self.theme.clone(), document.path.clone());
        let cap = self.doc_stage.width.px().max(WIDEST);
        let width = (across - 64.0).clamp(80.0, cap);
        let copy_hint = self.say("复制代码", "Copy code");
        let source = document.short().to_owned();
        let offer = self.quoting(move |it| Quote {
            text: it.text,
            source: source.clone(),
            language: None,
        });
        let chinese = self.chinese;
        let count = blocks.len();
        let is_local = document.home.host.is_none();
        let toggle_path = path.clone();
        let toggle_task: Rc<dyn Fn(usize)> = Rc::new(move |idx: usize| {
            let p = toggle_path.clone();
            crate::desk::enter(move |desk| desk.toggle_md_task(&p, idx));
        });
        let dark = self.theme.dark;
        let serif = self.doc_stage.serif;
        let focus_mode = self.doc_stage.focus_mode;
        let base_size = if serif { TEXT + 1.5 } else { TEXT };
        let diagrams = Rc::new(self.diagram_entries_for(document));
        let row_of = move |at: usize| {
            let own = path.clone();
            let follow = hears(move |desk: &mut Self, link: String| desk.follow_from(&own, &link));
            let more = move |count: usize| {
                if chinese {
                    format!("共 {count} 行")
                } else {
                    format!("{count} lines")
                }
            };
            let find = |address: &str| -> Option<Rc<Thumb>> {
                let is_file = is_local && !address.contains("://") && !address.starts_with("data:");
                is_file.then(|| Thumb::shown(&beside(&path, address), 640.0))?
            };
            let diagram = |kind: &str, src: &str| match diagrams
                .get(&(kind.to_owned(), src.to_owned()))
            {
                Some(super::markdown::DiagramEntry::Ready(pic, bytes)) => {
                    let bytes = bytes.clone();
                    let kind = kind.to_owned();
                    let hash = {
                        use std::hash::{Hash, Hasher};
                        let mut h = std::collections::hash_map::DefaultHasher::new();
                        kind.hash(&mut h);
                        src.hash(&mut h);
                        dark.hash(&mut h);
                        h.finish()
                    };
                    let open = on(move |desk: &mut Self| {
                        let p = std::env::temp_dir().join(format!("gugugaga-{kind}-{hash}.png"));
                        if std::fs::write(&p, &bytes).is_ok() {
                            let s = p.to_string_lossy().into_owned();
                            desk.view_picture(&s, vec![s.clone()], None);
                        }
                    });
                    gugugaga_kit::prose::DiagramState::Ready(Rc::clone(pic), open)
                }
                Some(super::markdown::DiagramEntry::Failed(err)) => {
                    gugugaga_kit::prose::DiagramState::Failed(err.clone())
                }
                _ => gugugaga_kit::prose::DiagramState::Loading,
            };
            let prose = Prose {
                theme: &theme,
                size: base_size,
                follow,
                copy: Rc::new(|text: String| gugugaga_kit::clipboard::write(&text)),
                copy_hint,
                offer: Some(offer.clone()),
                menu: None,
                more: &more,
                picture: &find,
                diagram: Some(&diagram),
                toggle_task: Some(Rc::clone(&toggle_task)),
            };
            let Some(block) = blocks.get(at) else {
                return space();
            };
            let style = gugugaga_kit::prose::ProseStyle {
                line_height: if serif { 1.78 } else { 1.55 },
                max_width: (width - 28.0).max(120.0),
                ..Default::default()
            };
            let shown = column([prose.block_with(block, true, None, &style, None)])
                .width(width)
                .opacity(if focus_mode && at > 0 { 0.85 } else { 1.0 });
            row([shown]).justify(Align::Center).pad(0.0, 0.0, 12.0, 0.0)
        };
        let body = list(List {
            margin: 20.0,
            place: Some(Rc::clone(&document.place)),
            reveal: document.reveal_block,
            ..List::new(
                count,
                RowHeight::About(60.0),
                |at| format!("block {at}"),
                row_of,
            )
        })
        .name("reading");
        if let Some(fm) = self.frontmatter_card(document) {
            column([
                row([column([fm]).width(width)])
                    .justify(Align::Center)
                    .pad(14.0, 0.0, 0.0, 0.0),
                body.grow(),
            ])
        } else {
            body
        }
    }

    pub(super) fn follow_from_public(&mut self, path: &str, link: &str) {
        self.follow_from(path, link);
    }

    /// Goes where a link in a file leads.
    fn follow_from(&mut self, path: &str, link: &str) {
        let is_page = link.contains("://") && !link.starts_with("file://");
        if is_page || link.starts_with("mailto:") {
            return self.open_url(link);
        }
        if !link.starts_with('#') {
            let opening = Opening {
                spot: linked_spot(link),
                ..Opening::default()
            };
            self.open_document(&beside(path, link), opening);
        }
    }

    // ---- menus ----

    fn document_menu(&self, id: u64) -> Vec<Item> {
        let Some(document) = self.documents.iter().find(|it| it.id == id) else {
            return Vec::new();
        };
        let path = || document.path.clone();
        let mut items =
            self.command_items(&["editor.save", "", "editor.find", "editor.replace", ""]);
        items.push(
            item(
                self.say("从磁盘重新加载", "Reload from Disk"),
                move |desk| desk.reload_from_disk(id),
            )
            .symbol("arrow.clockwise")
            .into(),
        );
        let wraps = self.settings["editorWordWrap"] != false;
        items.push(
            item(self.say("自动换行", "Wrap Lines"), Self::toggle_wrapping)
                .checked(wraps)
                .shortcut(self.keymap.of("editor.toggleWordWrap"))
                .into(),
        );
        let minimap = self.settings["editorMinimapEnabled"] == true;
        items.push(
            item(self.say("小地图", "Minimap"), Self::toggle_minimap)
                .checked(minimap)
                .into(),
        );
        let vim = self.settings["editorKeybindings"] == "vim";
        items.push(
            item(self.say("Vim 模式", "Vim Mode"), Self::toggle_vim)
                .checked(vim)
                .into(),
        );
        let inline_blame = self.settings["editorInlineBlame"] == true;
        items.push(
            item(
                self.say("行内 Git Blame", "Inline Git Blame"),
                Self::toggle_inline_blame,
            )
            .checked(inline_blame)
            .into(),
        );
        if document.is_text() {
            items.push(
                item(self.say("另存为…", "Save As…"), move |desk| {
                    desk.save_document_as(id);
                })
                .symbol("square.and.arrow.down.on.square")
                .into(),
            );
        }
        if is_markdown(&document.path) && document.is_text() {
            items.push(
                item(self.say("导出 PDF…", "Export PDF…"), move |desk| {
                    desk.export_markdown_pdf(id);
                })
                .symbol("doc.richtext")
                .into(),
            );
            if document.frontmatter.is_some() {
                items.push(
                    item(
                        self.say("显示 Frontmatter", "Show Frontmatter"),
                        move |desk| desk.toggle_md_frontmatter(id),
                    )
                    .checked(document.show_frontmatter)
                    .into(),
                );
            }
        }
        if document.editor().is_some() && !document.contrast {
            items.push(Item::Group {
                title: self.say("折叠", "Folding").into(),
                items: vec![
                    item(self.say("折叠当前块", "Fold"), Self::fold_here).into(),
                    item(self.say("展开当前块", "Unfold"), Self::unfold_here).into(),
                    Item::Line,
                    item(self.say("全部折叠", "Fold All"), |desk| {
                        desk.fold_all(true)
                    })
                    .into(),
                    item(self.say("全部展开", "Unfold All"), |desk| {
                        desk.fold_all(false)
                    })
                    .into(),
                ],
            });
        }
        if let Some(editor) = document.editor().filter(|_| self.is_in_git(document)) {
            let line = editor.selected_lines().0;
            items.push(
                item(
                    self.say("这一行是谁改的", "Who Changed This Line"),
                    move |desk| desk.tell_who_wrote(id, line),
                )
                .symbol("person.text.rectangle")
                .into(),
            );
        }
        if self.is_in_git(document) {
            let own = path();
            items.push(
                item(
                    self.say("在单独的标签里看改动", "Show Changes in Their Own Tab"),
                    move |desk| desk.show_changes_of(&own),
                )
                .symbol("plus.forwardslash.minus")
                .into(),
            );
        }
        items.push(Item::Line);
        let show = path();
        items.push(
            item(
                self.say("在文件列表里显示", "Show in the File List"),
                move |desk| {
                    desk.show_in_tree(&show);
                },
            )
            .symbol("list.bullet.indent")
            .into(),
        );
        if document.home.host.is_none() {
            let (reveal, open) = (path(), path());
            items.push(
                item(self.reveal_in_files(), move |desk| {
                    desk.client.tell("shell:openInFileManager", json!(reveal));
                })
                .symbol("folder")
                .into(),
            );
            items.push(
                item(
                    self.say("用默认程序打开", "Open with Its Own Program"),
                    move |desk| desk.open_with_its_program(&open),
                )
                .symbol("arrow.up.forward.app")
                .into(),
            );
        }
        let (copied, short) = (path(), document.short().to_owned());
        items.push(
            item(self.say("复制路径", "Copy Path"), move |_| {
                gugugaga_kit::clipboard::write(&copied);
            })
            .symbol("doc.on.doc")
            .into(),
        );
        items.push(
            item(
                self.say("复制相对路径", "Copy Relative Path"),
                move |_| {
                    gugugaga_kit::clipboard::write(&short);
                },
            )
            .into(),
        );
        items
    }

    pub(super) fn open_editor_menu(&mut self, id: u64, x: f64, y: f64) {
        let Some(document) = self.documents.iter().find(|it| it.id == id) else {
            return;
        };
        let Some(editor) = document.editor().cloned() else {
            return;
        };
        let act = |zh, en, what: &'static str, keys: &str| {
            let title = self.say(zh, en);
            let editor = Rc::clone(&editor);
            gugugaga_kit::menu::act(title, move || editor.act(what)).shortcut(keys)
        };
        let is_picked = editor.caret().length > 0;
        let can_write = !document.large;
        let mut items: Vec<Item> = vec![
            act("剪切", "Cut", "cut", "⌘X").enabled(can_write).into(),
            act("复制", "Copy", "copy", "⌘C").into(),
            act("粘贴", "Paste", "paste", "⌘V")
                .enabled(can_write)
                .into(),
            act("全选", "Select All", "selectAll", "⌘A").into(),
            Item::Line,
        ];
        if self.takes_paths() {
            let (path, lines) = (document.short().to_owned(), editor.selected_lines());
            let title = if is_picked {
                self.say("把选中的几行交给 Agent", "Give These Lines to the Agent")
            } else {
                self.say("把这个文件交给 Agent", "Give This File to the Agent")
            };
            items.push(
                item(title, move |desk| {
                    let told = match lines {
                        _ if !is_picked => format!("@{path}"),
                        (first, last) if first == last => format!("@{path}:{first}"),
                        (first, last) => format!("@{path}:{first}-{last}"),
                    };
                    desk.hand_over_words(&told);
                })
                .symbol("at")
                .into(),
            );
        }
        items.extend(
            self.command_items(&[QUOTE])
                .into_iter()
                .filter(|_| is_picked),
        );
        items.extend(self.command_items(&[
            "editor.copyContext",
            "editor.toggleComment",
            "",
            "editor.find",
            "editor.replace",
            "sidebar.search.toggle",
        ]));
        if self.is_in_git(document) {
            let (path, home) = (document.short().to_owned(), document.home.clone());
            let lines = editor.selected_lines();
            items.push(Item::Line);
            items.push(
                item(
                    self.say("这一行是谁改的", "Who Changed This Line"),
                    move |desk| desk.tell_who_wrote(id, lines.0),
                )
                .symbol("person.text.rectangle")
                .into(),
            );
            items.push(
                item(
                    self.say("在网页上打开这几行", "Open These Lines on the Web"),
                    move |desk| desk.open_lines_on_web(&home, &path, lines),
                )
                .symbol("arrow.up.right.square")
                .into(),
            );
        }
        self.outside.push(Box::new(move || {
            gugugaga_kit::menu::open(&items, &editor.view(), x, y);
        }));
    }

    fn open_lines_on_web(&self, home: &Home, path: &str, lines: (usize, usize)) {
        let request = json!({ "relativePath": path, "line": lines.0, "endLine": lines.1 });
        let request = home.of_git(request);
        self.client
            .ask("git:remoteFileUrl", vec![request], |desk, url| {
                match url.unwrap_or_default().as_str() {
                    Some(url) => desk.open_url(url),
                    None => {
                        let said =
                            desk.say("这个仓库没有远程地址", "This repository has no remote");
                        desk.complain(said);
                    }
                }
            });
    }

    /// What can be done with a line, by a click on its number.
    pub(super) fn open_line_menu(&mut self, id: u64, line: usize, x: f64, y: f64) {
        let Some(document) = self.documents.iter().find(|it| it.id == id) else {
            return;
        };
        let Some(editor) = document.editor().cloned() else {
            return;
        };
        // Lines that are selected are meant together.
        let (first, last) = editor.selected_lines();
        let lines = if (first..=last).contains(&line) {
            (first, last)
        } else {
            (line, line)
        };
        let (short, whole) = (document.short().to_owned(), document.path.clone());
        let copies = |zh, en, path: &str| {
            let text = place(path, lines.0, lines.1);
            item(self.say(zh, en), move |_| {
                gugugaga_kit::clipboard::write(&text);
            })
        };
        let mut items: Vec<Item> = vec![
            copies("复制相对路径和行号", "Copy Relative Path and Line", &short)
                .symbol("doc.on.doc")
                .into(),
            copies("复制完整路径和行号", "Copy Path and Line", &whole).into(),
        ];
        if self.takes_paths() {
            let told = format!("@{}", place(&short, lines.0, lines.1));
            let title = self.say("交给 Agent", "Give to the Agent");
            let give = item(title, move |desk| desk.hand_over_words(&told));
            items.push(give.symbol("at").into());
        }
        if self.note_place(&whole).is_some() {
            let title = self.say("写一条意见…", "Write a Note…");
            let note = item(title, move |desk| desk.note_in_document(id, lines));
            items.push(note.symbol("text.bubble").into());
        }
        if self.is_in_git(document) {
            let home = document.home.clone();
            items.push(Item::Line);
            items.push(
                item(
                    self.say("这一行是谁改的", "Who Changed This Line"),
                    move |desk| desk.tell_who_wrote(id, line),
                )
                .symbol("person.text.rectangle")
                .into(),
            );
            items.push(
                item(
                    self.say("在网页上打开", "Open on the Web"),
                    move |desk| desk.open_lines_on_web(&home, &short, lines),
                )
                .symbol("arrow.up.right.square")
                .into(),
            );
        }
        self.outside.push(Box::new(move || {
            gugugaga_kit::menu::open(&items, &editor.view(), x, y);
        }));
    }

    /// Copies what is selected, or the line of the caret, together with where that is.
    pub(in crate::desk) fn copy_with_place(&mut self) {
        let Some(document) = self.current_document() else {
            return;
        };
        let Some(editor) = document.editor() else {
            return;
        };
        let (first, last) = editor.selected_lines();
        let text = document.text().unwrap_or_default();
        let lines: Vec<&str> = text
            .lines()
            .skip(first - 1)
            .take(last - first + 1)
            .collect();
        let quote = Quote {
            text: lines.join("\n"),
            source: String::new(),
            language: Some(super::language(&document.path, "")),
        };
        let where_ = place(document.short(), first, last);
        gugugaga_kit::clipboard::write(&format!("{where_}\n{}\n", quote.fenced()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_a_link_leads_to() {
        assert_eq!(beside("/w/docs/a.md", "../src/b.rs#L3"), "/w/src/b.rs");
        assert_eq!(beside("/w/docs/a.md", "./c%20d.png"), "/w/docs/c d.png");
        assert_eq!(beside("/w/a.md", "/etc/hosts"), "/etc/hosts");
        assert_eq!(beside("/w/a.md", "../../../x"), "/x");
    }

    #[test]
    fn tells_sizes() {
        assert_eq!(size(12), "12 B");
        assert_eq!(size(1500), "1.5 KB");
        assert_eq!(size(250_000), "250 KB");
        assert_eq!(size(3_200_000_000), "3.2 GB");
    }
}
