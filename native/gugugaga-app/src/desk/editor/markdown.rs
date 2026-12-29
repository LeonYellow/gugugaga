//! Markdown-specific features: modes (Preview/Split/Rich/Source), YAML frontmatter card, TOC panel,
//! formatting toolbar, task checkbox toggle, Mermaid/KaTeX diagram cache, templates, PDF export,
//! Save-As, and Markdown review notes.

use base64::{engine::general_purpose::STANDARD, Engine};
use gugugaga_kit::editor::Spot;
use gugugaga_kit::element::*;
use gugugaga_kit::markdown::{self, Block};
use gugugaga_kit::prose::pieces;
use gugugaga_kit::thumb::Thumb;
use serde_json::json;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use super::{is_markdown, Content, Document};
use crate::desk::files::Opening;
use crate::desk::home::{split, Home};
use crate::desk::palette::{Goal, Palette};
use crate::desk::parts::{button, on, Dialog, Kind as BtnKind};
use crate::desk::Desk;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MdMode {
    #[default]
    Preview,
    Split,
    Rich,
    Source,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MdFormat {
    H1,
    H2,
    H3,
    Bold,
    Italic,
    Code,
    Link,
    List,
    Task,
    Quote,
    Table,
    Math,
    Mermaid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heading {
    pub level: u8,
    pub title: String,
    /// 1-based line number in the full file (including frontmatter offset).
    pub line: usize,
    /// Corresponding index inside `document.blocks`.
    pub block_index: usize,
}

#[derive(Clone, Debug)]
pub struct MdTemplate {
    pub id: String,
    pub name: String,
    pub detail: String,
    pub file_stem: String,
    pub content: Option<String>,
    pub path: Option<String>,
}

#[derive(Clone)]
pub enum DiagramEntry {
    Pending,
    Ready(Rc<Thumb>, Vec<u8>),
    Failed(String),
}

#[derive(Default)]
pub struct MdState {
    pub diagrams: HashMap<(String, String, bool), DiagramEntry>,
}

fn color_hex(color: gugugaga_kit::theme::Rgba) -> String {
    format!("#{:02x}{:02x}{:02x}", color.rgb.0, color.rgb.1, color.rgb.2)
}

/// Parses optional leading YAML frontmatter (`---\n...\n---`), returning key-value pairs,
/// the body slice, and the 1-based line offset where the body begins.
pub fn parse_frontmatter(text: &str) -> (Option<Vec<(String, String)>>, &str, usize) {
    let Some(rest) = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))
    else {
        return (None, text, 0);
    };
    let end = rest
        .find("\n---\n")
        .map(|i| (i, i + 5))
        .or_else(|| rest.find("\n---\r\n").map(|i| (i, i + 6)))
        .or_else(|| {
            rest.strip_suffix("\n---")
                .map(|body| (body.len(), rest.len()))
        });
    let Some((yaml_end, body_start)) = end else {
        return (None, text, 0);
    };
    let mut rows = Vec::new();
    for line in rest[..yaml_end].lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            rows.push((
                k.trim().to_owned(),
                v.trim().trim_matches(['"', '\'']).to_owned(),
            ));
        }
    }
    let body = &rest[body_start..];
    let offset = text[..text.len() - body.len()].matches('\n').count();
    (Some(rows), body, offset)
}

/// Extracts headings with 1-based file line numbers and matching `blocks` indices.
pub fn extract_headings(text: &str, blocks: &[Block]) -> Vec<Heading> {
    let (_, body, line_offset) = parse_frontmatter(text);
    let mut raw: Vec<(u8, String, usize)> = Vec::new();
    let mut in_fence = false;
    for (idx, line) in body.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let hashes = trimmed.bytes().take_while(|b| *b == b'#').count();
        if (1..=6).contains(&hashes) && trimmed.as_bytes().get(hashes) == Some(&b' ') {
            let title = trimmed[hashes..].trim().trim_end_matches('#').trim();
            if !title.is_empty() {
                raw.push((hashes as u8, title.to_owned(), line_offset + idx + 1));
            }
        }
    }
    let mut search_from = 0usize;
    let mut out = Vec::with_capacity(raw.len());
    for (level, title, line) in raw {
        let mut found = search_from.min(blocks.len().saturating_sub(1));
        for (bi, block) in blocks.iter().enumerate().skip(search_from) {
            if let Block::Text(lines) = block {
                if lines.iter().any(|l| {
                    l.heading == level
                        && l.bits
                            .iter()
                            .map(|b| b.text.as_str())
                            .collect::<String>()
                            .trim()
                            == title
                }) {
                    found = bi;
                    search_from = bi;
                    break;
                }
            }
        }
        out.push(Heading {
            level,
            title,
            line,
            block_index: found,
        });
    }
    out
}

fn utf16_to_byte(text: &str, u16_pos: usize) -> usize {
    let mut cur = 0;
    for (byte, ch) in text.char_indices() {
        if cur >= u16_pos {
            return byte;
        }
        cur += ch.len_utf16();
    }
    text.len()
}

fn byte_to_utf16(text: &str, byte_pos: usize) -> usize {
    text[..byte_pos.min(text.len())].encode_utf16().count()
}

/// Computes `(replace_utf16_range, replacement_text)` for a Markdown formatting action.
pub fn apply_format(text: &str, sel: Range<usize>, action: MdFormat) -> (Range<usize>, String) {
    let s = utf16_to_byte(text, sel.start);
    let e = utf16_to_byte(text, sel.end).max(s);
    let picked = &text[s..e];
    let wrap = |left: &str, right: &str, fallback: &str| {
        let inner = if picked.is_empty() { fallback } else { picked };
        (sel.clone(), format!("{left}{inner}{right}"))
    };
    let prefix_lines = |prefix: &str| {
        let line_start = text[..s].rfind('\n').map_or(0, |i| i + 1);
        let line_end = text[e..].find('\n').map_or(text.len(), |i| e + i);
        let block = &text[line_start..line_end];
        let out = block
            .split('\n')
            .map(|line| {
                if let Some(rest) = line.strip_prefix(prefix) {
                    rest.to_owned()
                } else {
                    format!("{prefix}{line}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        (
            byte_to_utf16(text, line_start)..byte_to_utf16(text, line_end),
            out,
        )
    };
    match action {
        MdFormat::H1 => prefix_lines("# "),
        MdFormat::H2 => prefix_lines("## "),
        MdFormat::H3 => prefix_lines("### "),
        MdFormat::Bold => wrap("**", "**", "bold"),
        MdFormat::Italic => wrap("*", "*", "italic"),
        MdFormat::Code => wrap("`", "`", "code"),
        MdFormat::Link => {
            if picked.is_empty() {
                (sel, "[text](https://)".into())
            } else {
                (sel, format!("[{picked}](https://)"))
            }
        }
        MdFormat::List => prefix_lines("- "),
        MdFormat::Task => prefix_lines("- [ ] "),
        MdFormat::Quote => prefix_lines("> "),
        MdFormat::Table => (
            sel,
            "\n| Column A | Column B |\n| --- | --- |\n| Value 1 | Value 2 |\n".into(),
        ),
        MdFormat::Math => (sel, "\n$$\nE = mc^2\n$$\n".into()),
        MdFormat::Mermaid => (
            sel,
            "\n```mermaid\nflowchart LR\n  A[Start] --> B[Done]\n```\n".into(),
        ),
    }
}

/// Finds the `task_index`-th GFM task list checkbox (`- [ ]` / `- [x]`) outside fenced code blocks
/// and returns its UTF-16 replacement range and flipped bracket string.
pub fn toggle_task_at(text: &str, task_index: usize) -> Option<(Range<usize>, String)> {
    let mut seen = 0usize;
    let mut in_fence = false;
    let mut byte = 0usize;
    for line in text.split('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            byte += line.len() + 1;
            continue;
        }
        if !in_fence {
            let lead = line.len() - trimmed.len();
            for marker in ["- ", "* ", "+ "] {
                if let Some(after) = trimmed.strip_prefix(marker) {
                    let check = after.as_bytes();
                    if check.len() >= 4
                        && check[0] == b'['
                        && matches!(check[1], b' ' | b'x' | b'X')
                        && check[2] == b']'
                        && check[3] == b' '
                    {
                        if seen == task_index {
                            let start = byte + lead + marker.len();
                            let u_start = byte_to_utf16(text, start);
                            let next = if check[1] == b' ' { "[x]" } else { "[ ]" };
                            return Some((u_start..u_start + 3, next.into()));
                        }
                        seen += 1;
                    }
                    break;
                }
            }
        }
        byte += line.len() + 1;
    }
    None
}

pub fn builtin_templates(chinese: bool) -> Vec<MdTemplate> {
    let say = |zh: &str, en: &str| if chinese { zh } else { en }.to_owned();
    vec![
        MdTemplate {
            id: "blank".into(),
            name: say("空白 Markdown", "Blank Markdown"),
            detail: "untitled.md".into(),
            file_stem: say("未命名", "untitled"),
            content: Some(String::new()),
            path: None,
        },
        MdTemplate {
            id: "tech-spec".into(),
            name: say("技术方案", "Tech Spec"),
            detail: say("含 frontmatter、架构图与待办清单", "Frontmatter, Mermaid diagram & checklist"),
            file_stem: "tech-spec".into(),
            content: Some(
                "---\ntitle: Feature Spec\nstatus: draft\n---\n\n# Overview\n\nDescribe the goal and constraints.\n\n## Architecture\n\n```mermaid\nflowchart LR\n  Client --> Backend --> Store\n```\n\n## Checklist\n\n- [ ] Design API\n- [ ] Implement\n- [ ] Verify\n".into(),
            ),
            path: None,
        },
        MdTemplate {
            id: "meeting-notes".into(),
            name: say("会议纪要", "Meeting Notes"),
            detail: say("参会人、议程与行动项", "Attendees, agenda & action items"),
            file_stem: "meeting-notes".into(),
            content: Some(
                "---\ntitle: Meeting Notes\ndate: YYYY-MM-DD\n---\n\n# Meeting Notes\n\n## Attendees\n\n- \n\n## Agenda\n\n1. \n\n## Action Items\n\n- [ ] Follow up\n".into(),
            ),
            path: None,
        },
        MdTemplate {
            id: "postmortem".into(),
            name: say("问题复盘", "Postmortem"),
            detail: say("摘要、时间线、根因与改进项", "Summary, timeline, root cause & fixes"),
            file_stem: "postmortem".into(),
            content: Some(
                "---\ntitle: Incident Postmortem\nseverity: medium\n---\n\n# Summary\n\nWhat happened and what was impacted.\n\n## Timeline\n\n- **00:00** Detected\n- **00:30** Mitigated\n\n## Root Cause\n\nExplain the underlying cause.\n\n## Follow-ups\n\n- [ ] Add regression guard\n".into(),
            ),
            path: None,
        },
    ]
}

impl Desk {
    pub(super) fn rebuild_markdown(&mut self, path: &str) {
        let Some(doc) = self.document_mut(path) else {
            return;
        };
        let Some(text) = doc.text() else {
            return;
        };
        let (frontmatter, body, _) = parse_frontmatter(&text);
        let blocks = Rc::new(pieces(markdown::parse(body)));
        let headings = extract_headings(&text, &blocks);
        doc.frontmatter = frontmatter;
        doc.headings = headings;
        doc.blocks = Some(blocks);
        self.ensure_diagrams_for(path);
    }

    pub(super) fn ensure_diagrams_for(&mut self, path: &str) {
        let Some(blocks) = self.document(path).and_then(|d| d.blocks.clone()) else {
            return;
        };
        let dark = self.theme.dark;
        let bg = color_hex(self.theme.editor);
        let fg = color_hex(self.theme.foreground);
        let muted = color_hex(self.theme.muted_foreground);
        let border = color_hex(self.theme.border);
        let surface = color_hex(self.theme.card);
        let accent = color_hex(self.theme.info);
        let mut pending: Vec<(String, String)> = Vec::new();
        let mut collect = |b: &Block| match b {
            Block::Code { language, text } if language.eq_ignore_ascii_case("mermaid") => {
                pending.push(("mermaid".into(), text.clone()));
            }
            Block::Math(tex) => {
                pending.push(("katex".into(), tex.clone()));
            }
            _ => {}
        };
        for b in blocks.iter() {
            collect(b);
            if let Block::Quote(inner) = b {
                for sub in inner {
                    collect(sub);
                }
            }
        }
        for (kind, source) in pending {
            let key = (kind.clone(), source.clone(), dark);
            if self.md.diagrams.contains_key(&key) {
                continue;
            }
            self.md.diagrams.insert(key.clone(), DiagramEntry::Pending);
            let req = json!({
                "kind": kind,
                "source": source,
                "dark": dark,
                "bg": bg,
                "fg": fg,
                "muted": muted,
                "border": border,
                "surface": surface,
                "accent": accent,
                "maxWidth": 720,
            });
            self.client
                .ask("markdown:renderDiagram", vec![req], move |desk, answer| {
                    let entry = match answer {
                        Ok(val) if val["ok"] == true => {
                            let bytes = val["png"]
                                .as_str()
                                .and_then(|s| STANDARD.decode(s).ok())
                                .unwrap_or_default();
                            match Thumb::read(&bytes, 720.0) {
                                Some(thumb) => DiagramEntry::Ready(thumb, bytes),
                                None => {
                                    DiagramEntry::Failed("Could not decode diagram image".into())
                                }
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
    }

    pub(super) fn diagram_entries_for(
        &self,
        doc: &Document,
    ) -> HashMap<(String, String), DiagramEntry> {
        let mut out = HashMap::new();
        let Some(blocks) = doc.blocks.as_ref() else {
            return out;
        };
        let dark = self.theme.dark;
        let mut pick = |b: &Block| {
            let key = match b {
                Block::Code { language, text } if language.eq_ignore_ascii_case("mermaid") => {
                    ("mermaid".to_owned(), text.clone())
                }
                Block::Math(tex) => ("katex".to_owned(), tex.clone()),
                _ => return,
            };
            if let Some(entry) = self.md.diagrams.get(&(key.0.clone(), key.1.clone(), dark)) {
                out.insert(key, entry.clone());
            }
        };
        for b in blocks.iter() {
            pick(b);
            if let Block::Quote(inner) = b {
                for sub in inner {
                    pick(sub);
                }
            }
        }
        out
    }

    pub(in crate::desk) fn set_md_mode(&mut self, path: &str, mode: MdMode) {
        if let Some(doc) = self.document_mut(path) {
            doc.md_mode = mode;
            doc.reads = mode == MdMode::Preview;
            doc.contrast = false;
            doc.seek = None;
            if mode != MdMode::Source {
                doc.blocks = None;
            }
        }
        if mode != MdMode::Source {
            self.rebuild_markdown(path);
        }
        self.want_keys();
    }

    pub(in crate::desk) fn toggle_md_toc(&mut self) {
        let Some(path) = self.current_file().filter(|p| is_markdown(p)) else {
            return;
        };
        if let Some(doc) = self.document_mut(&path) {
            doc.show_toc = !doc.show_toc;
        }
    }

    pub(in crate::desk) fn toggle_md_frontmatter(&mut self, id: u64) {
        if let Some(doc) = self.documents.iter_mut().find(|d| d.id == id) {
            doc.show_frontmatter = !doc.show_frontmatter;
        }
    }

    pub(in crate::desk) fn toggle_md_notes(&mut self, id: u64) {
        if let Some(doc) = self.documents.iter_mut().find(|d| d.id == id) {
            doc.show_notes = !doc.show_notes;
        }
    }

    pub(in crate::desk) fn apply_md_format(&mut self, action: MdFormat) {
        let Some(doc) = self.current_document().filter(|d| is_markdown(&d.path)) else {
            return;
        };
        let path = doc.path.clone();
        let Some(editor) = doc.editor().cloned() else {
            return;
        };
        let text = editor.text();
        let sel = editor.selection_range();
        let (range, replacement) = apply_format(&text, sel, action);
        editor.replace_range(range, &replacement);
        self.rebuild_markdown(&path);
    }

    pub(in crate::desk) fn toggle_md_task(&mut self, path: &str, task_index: usize) {
        let Some(doc) = self.document(path) else {
            return;
        };
        let Some(text) = doc.text() else {
            return;
        };
        let Some((range, replacement)) = toggle_task_at(&text, task_index) else {
            return;
        };
        if let Some(editor) = doc.editor().cloned() {
            editor.replace_range(range, &replacement);
            self.rebuild_markdown(path);
        } else {
            // Preview-only before editor opened: patch string and write through document.
            let s = utf16_to_byte(&text, range.start);
            let e = utf16_to_byte(&text, range.end);
            let mut next = text;
            next.replace_range(s..e, &replacement);
            let id = doc.id;
            let home = doc.home.clone();
            let full_path = doc.path.clone();
            if let Some(doc) = self.document_mut(path) {
                doc.content = Content::Text(next.clone());
                doc.unsaved = true;
            }
            self.rebuild_markdown(path);
            let req = home.about(json!({ "filePath": full_path, "content": next }));
            self.client
                .ask("fs:writeFile", vec![req], move |desk, res| {
                    if let Ok(saved) = res {
                        if let Some(doc) = desk.documents.iter_mut().find(|d| d.id == id) {
                            doc.unsaved = false;
                            doc.on_disk = crate::backend::signature(
                                saved["content"].as_str().unwrap_or(&next),
                            );
                            doc.clean = doc.on_disk.clone();
                        }
                    }
                });
        }
    }

    pub(in crate::desk) fn sync_md_heading(&mut self, id: u64) {
        let Some(doc) = self.documents.iter_mut().find(|d| d.id == id) else {
            return;
        };
        if !matches!(doc.md_mode, MdMode::Split | MdMode::Rich) {
            return;
        }
        let Some(line) = doc.editor().map(|e| e.caret().line) else {
            return;
        };
        let active = doc
            .headings
            .iter()
            .rposition(|h| h.line <= line)
            .unwrap_or(0);
        if doc.active_heading != active {
            doc.active_heading = active;
            if let Some(h) = doc.headings.get(active) {
                doc.reveal_step += 1;
                doc.reveal_block = Some((doc.reveal_step, h.block_index));
            }
        }
    }

    pub(in crate::desk) fn jump_to_heading(&mut self, path: &str, idx: usize) {
        let target = self
            .document(path)
            .and_then(|d| d.headings.get(idx).cloned());
        let Some(h) = target else {
            return;
        };
        if let Some(doc) = self.document_mut(path) {
            doc.active_heading = idx;
            doc.reveal_step += 1;
            doc.reveal_block = Some((doc.reveal_step, h.block_index));
            if let Some(editor) = doc.editor() {
                editor.go_to(Spot {
                    line: h.line,
                    column: 1,
                    length: 0,
                });
            }
        }
    }

    // ---- Templates, Save-As, PDF export, Review Notes ----

    pub(in crate::desk) fn open_markdown_templates(&mut self) {
        let Some(home) = self.here() else { return };
        let initial = builtin_templates(self.chinese);
        self.uncover();
        self.palette = Some(Palette::of_md_templates(initial.clone()));
        let tpl_dir = home.path(".gugugaga/templates");
        let req = home.about(json!({ "rootPath": tpl_dir }));
        self.client
            .ask("fs:listFiles", vec![req], move |desk, found| {
                let Ok(val) = found else { return };
                let paths: Vec<String> = serde_json::from_value(val).unwrap_or_default();
                let mut all = initial.clone();
                for rel in paths {
                    if !is_markdown(&rel) {
                        continue;
                    }
                    let stem = split(&rel)
                        .1
                        .rsplit_once('.')
                        .map_or(rel.as_str(), |it| it.0)
                        .to_owned();
                    all.push(MdTemplate {
                        id: format!("ws:{rel}"),
                        name: stem.clone(),
                        detail: format!(".gugugaga/templates/{rel}"),
                        file_stem: stem,
                        content: None,
                        path: Some(format!("{tpl_dir}/{rel}")),
                    });
                }
                if let Some(palette) = desk.palette.as_mut() {
                    palette.take_md_templates(all);
                }
            });
    }

    pub(in crate::desk) fn md_template_goals(&self, items: &[MdTemplate]) -> Vec<Goal> {
        items
            .iter()
            .map(|tpl| {
                let own = tpl.clone();
                Goal {
                    key: format!("md-tpl-{}", tpl.id),
                    sign: icon("doc.richtext", 13.0, self.theme.muted_foreground),
                    title: tpl.name.clone(),
                    detail: tpl.detail.clone(),
                    words: String::new(),
                    tail: String::new(),
                    go: Rc::new(move |desk| desk.create_from_template(own.clone())),
                }
            })
            .collect()
    }

    fn create_from_template(&mut self, tpl: MdTemplate) {
        let Some(home) = self.here() else { return };
        if let Some(content) = tpl.content {
            self.make_markdown_with(&home, tpl.file_stem, content, 1);
        } else if let Some(path) = tpl.path {
            let req = home.about(json!({ "filePath": path }));
            let stem = tpl.file_stem;
            self.client.ask("fs:readFile", vec![req], move |desk, res| {
                let content = res
                    .ok()
                    .and_then(|v| v["content"].as_str().map(str::to_owned))
                    .unwrap_or_default();
                desk.make_markdown_with(&home, stem, content, 1);
            });
        }
    }

    fn make_markdown_with(&mut self, home: &Home, stem: String, content: String, number: usize) {
        let file = if number == 1 {
            format!("{stem}.md")
        } else {
            format!("{stem} {number}.md")
        };
        let path = home.path(&file);
        let own = home.clone();
        let req = home.about(json!({ "filePath": path }));
        self.client
            .ask("fs:createFile", vec![req], move |desk, made| {
                if made.is_ok() {
                    if !content.is_empty() {
                        let wreq = own.about(json!({ "filePath": path, "content": content }));
                        let path_open = path.clone();
                        let own_open = own.clone();
                        let content_open = content.clone();
                        desk.client.ask("fs:writeFile", vec![wreq], move |desk, _| {
                            desk.open_created_markdown(&own_open, &path_open, &content_open);
                        });
                    } else {
                        desk.open_created_markdown(&own, &path, "");
                    }
                } else if number < 50 {
                    desk.make_markdown_with(&own, stem, content, number + 1);
                } else if let Err(error) = made {
                    desk.complain(error);
                }
            });
    }

    fn open_created_markdown(&mut self, home: &Home, path: &str, content: &str) {
        self.open_document(path, Opening::default());
        if let Some(doc) = self.document_mut(path) {
            doc.md_mode = if content.is_empty() {
                MdMode::Source
            } else {
                MdMode::Rich
            };
            doc.reads = false;
            doc.content = Content::Text(content.to_owned());
            doc.clean = crate::backend::signature(content);
            doc.on_disk = doc.clean.clone();
        } else {
            self.next_document += 1;
            let mut doc = Document::new(self.next_document, home.clone(), path.to_owned(), false);
            doc.md_mode = if content.is_empty() {
                MdMode::Source
            } else {
                MdMode::Rich
            };
            self.documents.push(doc);
        }
    }

    pub(in crate::desk) fn save_document_as(&mut self, id: u64) {
        let Some((home, default_name, text)) =
            self.documents.iter().find(|d| d.id == id).and_then(|d| {
                let text = d.text()?;
                Some((d.home.clone(), split(&d.path).1.to_owned(), text))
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
                let req = home.about(json!({ "filePath": dest, "content": text }));
                desk.client
                    .ask("fs:writeFile", vec![req], move |desk, res| match res {
                        Ok(_) => {
                            desk.open_document(&dest, Opening::default());
                            let msg = desk.say("已另存为", "Saved copy").to_owned();
                            desk.tell(msg, None);
                        }
                        Err(err) => desk.complain(err),
                    });
            },
        );
    }

    pub(in crate::desk) fn save_current_as(&mut self) {
        if let Some(id) = self.current_document().map(|d| d.id) {
            self.save_document_as(id);
        }
    }

    pub(in crate::desk) fn export_markdown_pdf(&mut self, id: u64) {
        let Some((title, base_dir, md, default_pdf)) =
            self.documents.iter().find(|d| d.id == id).and_then(|d| {
                let md = d.text()?;
                let (dir, name) = split(&d.path);
                let stem = name.rsplit_once('.').map_or(name, |it| it.0);
                Some((stem.to_owned(), dir.to_owned(), md, format!("{stem}.pdf")))
            })
        else {
            return;
        };
        self.client.ask(
            "shell:pickSavePath",
            vec![json!({ "defaultPath": default_pdf })],
            move |desk, chosen| {
                let Ok(v) = chosen else { return };
                let Some(dest) = v.as_str().filter(|s| !s.is_empty()).map(str::to_owned) else {
                    return;
                };
                let req = json!({
                    "title": title,
                    "baseDir": base_dir,
                    "markdown": md,
                    "outputPath": dest,
                });
                desk.client.ask(
                    "export:html-to-pdf",
                    vec![req],
                    move |desk, res| match res {
                        Ok(_) => {
                            let msg = desk.say("已导出 PDF", "Exported PDF").to_owned();
                            desk.tell(msg, None);
                        }
                        Err(err) => desk.complain(err),
                    },
                );
            },
        );
    }

    pub(in crate::desk) fn open_markdown_note_dialog(&mut self) {
        let Some((home, path, line)) = self
            .current_document()
            .filter(|d| is_markdown(&d.path))
            .map(|d| {
                let line = if d.md_mode == MdMode::Preview {
                    0
                } else {
                    d.editor().map_or(0, |e| e.caret().line)
                };
                (d.home.clone(), d.path.clone(), line)
            })
        else {
            return;
        };
        let short = home.inside(&path).unwrap_or(&path).to_owned();
        let title = if line > 0 {
            if self.chinese {
                format!("添加批注（{short}:{line}）")
            } else {
                format!("Add Note ({short}:{line})")
            }
        } else {
            self.say("添加文档批注", "Add Document Note").to_owned()
        };
        let mut dialog = Dialog::new(&title, self.say("添加", "Add"), move |desk, body| {
            let trimmed = body.trim().to_owned();
            desk.close_dialog();
            if !trimmed.is_empty() {
                desk.add_markdown_note(&home, &short, (line, line), &trimmed);
                if let Some(doc) = desk.document_mut(&path) {
                    doc.show_notes = true;
                }
            }
        });
        dialog.field = Some((
            self.say("给智能体的批注内容…", "Review note for agent…")
                .into(),
            String::new(),
        ));
        dialog.required = true;
        self.open_dialog(dialog);
    }

    // ---- UI pieces ----

    pub(super) fn md_toolbar(&self) -> Element {
        let theme = &self.theme;
        let btn = |label: &'static str, hint: &'static str, action: MdFormat| {
            row([words(label, 11.5, theme.foreground).mono().medium()])
                .name(hint)
                .hint(hint)
                .height(22.0)
                .pad_x(6.0)
                .radius(4.0)
                .hover(theme.accent)
                .on_click(on(move |desk| desk.apply_md_format(action)))
        };
        row([
            btn("H1", "Heading 1", MdFormat::H1),
            btn("H2", "Heading 2", MdFormat::H2),
            btn("H3", "Heading 3", MdFormat::H3),
            upright_line(theme.border).height(14.0),
            btn("B", "Bold", MdFormat::Bold),
            btn("I", "Italic", MdFormat::Italic),
            btn("<>", "Inline Code", MdFormat::Code),
            btn("[]()", "Link", MdFormat::Link),
            upright_line(theme.border).height(14.0),
            btn("•", "Bullet List", MdFormat::List),
            btn("☐", "Task Item", MdFormat::Task),
            btn("❝", "Quote", MdFormat::Quote),
            btn("⊞", "Table", MdFormat::Table),
            btn("∑", "Math", MdFormat::Math),
            btn("◇", "Mermaid", MdFormat::Mermaid),
        ])
        .name("md-toolbar")
        .gap(3.0)
        .height(30.0)
        .pad_x(10.0)
        .background(theme.sidebar)
    }

    pub(super) fn frontmatter_card(&self, doc: &Document) -> Option<Element> {
        let rows = doc.frontmatter.as_ref().filter(|r| !r.is_empty())?;
        if !doc.show_frontmatter {
            return None;
        }
        let theme = &self.theme;
        let id = doc.id;
        let head = row([
            icon("list.bullet.rectangle", 11.5, theme.muted_foreground),
            words("Frontmatter", 11.5, theme.muted_foreground)
                .medium()
                .grow(),
            words(format!("{}", rows.len()), 11.0, theme.muted_foreground),
        ])
        .gap(6.0)
        .height(26.0)
        .pad_x(10.0)
        .background(theme.muted.alpha(0.45))
        .on_click(on(move |desk| desk.toggle_md_frontmatter(id)));
        let lines: Vec<Element> = rows
            .iter()
            .map(|(k, v)| {
                row([
                    words(k, 11.5, theme.muted_foreground).mono().width(120.0),
                    words(v, 11.5, theme.foreground).grow(),
                ])
                .gap(8.0)
                .pad(4.0, 10.0, 4.0, 10.0)
            })
            .collect();
        Some(
            column([head, line(theme.border), column(lines)])
                .name("md-frontmatter")
                .radius(8.0)
                .clip()
                .border(theme.border)
                .background(theme.card),
        )
    }

    pub(super) fn md_toc_panel(&self, doc: &Document) -> Option<Element> {
        if !doc.show_toc || doc.headings.is_empty() {
            return None;
        }
        let theme = &self.theme;
        let path = doc.path.clone();
        let items: Vec<Element> = doc
            .headings
            .iter()
            .enumerate()
            .map(|(idx, h)| {
                let indent = (h.level.saturating_sub(1) as f64) * 12.0;
                let active = idx == doc.active_heading;
                let p = path.clone();
                row([words(
                    &h.title,
                    12.0,
                    if active {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    },
                )])
                .key(format!("toc-{idx}"))
                .height(26.0)
                .pad(0.0, 8.0, 0.0, 10.0 + indent)
                .radius(5.0)
                .background_if(active, theme.accent)
                .hover(theme.accent)
                .on_click(on(move |desk| desk.jump_to_heading(&p, idx)))
            })
            .collect();
        Some(
            column([
                row([words(self.say("目录", "Outline"), 11.5, theme.muted_foreground).medium()])
                    .height(28.0)
                    .pad_x(12.0),
                scroll([column(items).gap(1.0).pad(0.0, 6.0, 8.0, 6.0)]),
            ])
            .name("md-toc")
            .width(200.0)
            .background(theme.sidebar),
        )
    }

    pub(super) fn md_notes_bar(&self, doc: &Document) -> Option<Element> {
        let short = doc.short();
        let all = self.notes_of(&doc.home);
        let mine: Vec<_> = all.iter().filter(|n| n.path == short).cloned().collect();
        if !doc.show_notes && mine.is_empty() {
            return None;
        }
        if !doc.show_notes {
            return None;
        }
        let theme = &self.theme;
        let home = doc.home.clone();
        let mut rows = vec![row([
            icon("text.bubble", 12.0, theme.muted_foreground),
            words(
                format!(
                    "{} ({})",
                    self.say("文档批注", "Markdown Notes"),
                    mine.len()
                ),
                12.0,
                theme.foreground,
            )
            .medium()
            .grow(),
            button(
                theme,
                self.say("添加批注", "Add Note"),
                BtnKind::Secondary,
                on(Self::open_markdown_note_dialog),
            )
            .height(22.0),
            button(
                theme,
                self.say("发给智能体", "Send to Agent"),
                BtnKind::Primary,
                on(move |desk| desk.send_notes(&home, None)),
            )
            .height(22.0),
        ])
        .gap(8.0)
        .pad(6.0, 10.0, 6.0, 12.0)];
        for note in mine {
            let note_id = note.id.clone();
            let home_del = doc.home.clone();
            let where_label = if note.line > 0 {
                format!("L{}: ", note.line)
            } else {
                String::new()
            };
            rows.push(
                row([
                    words(where_label, 11.5, theme.info).mono(),
                    words(&note.body, 12.0, theme.foreground).lines(2).grow(),
                    row([icon("trash", 11.0, theme.muted_foreground)])
                        .name(format!("delete note {}", note.id))
                        .size(20.0, 20.0)
                        .radius(4.0)
                        .justify(Align::Center)
                        .hover(theme.accent)
                        .on_click(on(move |desk| {
                            desk.drop_notes(&home_del, |it| it.id == note_id);
                        })),
                ])
                .gap(6.0)
                .pad(3.0, 10.0, 3.0, 14.0),
            );
        }
        Some(
            column([column(rows), line(theme.border)])
                .name("md-notes")
                .background(theme.sidebar),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frontmatter_and_extracts_headings() {
        let md = "---\ntitle: Spec\nauthor: Alice\n---\n\n# One\n\n```md\n# Fake\n```\n\n## Two\n";
        let (fm, body, offset) = parse_frontmatter(md);
        assert_eq!(
            fm.unwrap(),
            vec![
                ("title".into(), "Spec".into()),
                ("author".into(), "Alice".into())
            ]
        );
        assert_eq!(offset, 4);
        let blocks = pieces(markdown::parse(body));
        let heads = extract_headings(md, &blocks);
        assert_eq!(heads.len(), 2);
        assert_eq!((heads[0].title.as_str(), heads[0].line), ("One", 6));
        assert_eq!((heads[1].title.as_str(), heads[1].line), ("Two", 12));
    }

    #[test]
    fn applies_markdown_formats_and_toggles_tasks() {
        let (r, out) = apply_format("hello world", 0..5, MdFormat::Bold);
        assert_eq!((r, out.as_str()), (0..5, "**hello**"));
        let (r, out) = apply_format("title", 2..2, MdFormat::H2);
        assert_eq!((r, out.as_str()), (0..5, "## title"));
        let (r, out) = apply_format("## title", 2..2, MdFormat::H2);
        assert_eq!((r, out.as_str()), (0..8, "title"));

        let tasks = "- [ ] first\n```\n- [ ] ignore\n```\n- [x] second\n";
        let (r1, s1) = toggle_task_at(tasks, 0).unwrap();
        assert_eq!((r1, s1.as_str()), (2..5, "[x]"));
        let (r2, s2) = toggle_task_at(tasks, 1).unwrap();
        assert_eq!((r2, s2.as_str()), (35..38, "[ ]"));
        assert!(toggle_task_at(tasks, 2).is_none());
    }
}
