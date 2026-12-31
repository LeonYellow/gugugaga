//! True Block-Based Rich Document Editor for Markdown:
//! - Logical top-level block splitter & lossless Markdown rewriter
//! - Per-block left `⋮⋮` drag & click action handle (reorder, convert H1/H2/H3/P/Todo/Quote/Code/2-3-4 Columns, duplicate, delete, review)
//! - Inline `/` Slash Block Insertion bar
//! - Real `:::columns` 2/3/4-column side-by-side rendering
//! - True Focus Mode dimming (non-active blocks at opacity 0.30) & Editorial Serif typography mode
//! - Accurate CJK + Latin word count & reading time estimator.

use gugugaga_kit::element::*;
use gugugaga_kit::menu::Item;
use std::collections::HashMap;

use super::Document;
use crate::desk::parts::*;
use crate::desk::Desk;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MdBlock {
    pub raw: String,
    pub start_line: usize,
    pub end_line: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockTarget {
    H1,
    H2,
    H3,
    Paragraph,
    Todo,
    Quote,
    Code,
    Columns(usize),
}

/// Counts CJK characters + Latin/numeric words and estimates reading minutes (~300 wpm).
pub fn word_count_and_minutes(text: &str) -> (usize, usize) {
    let mut cjk = 0usize;
    let mut in_word = false;
    let mut words_n = 0usize;
    for ch in text.chars() {
        let code = ch as u32;
        let is_cjk = (0x4E00..=0x9FFF).contains(&code)
            || (0x3400..=0x4DBF).contains(&code)
            || (0x3040..=0x30FF).contains(&code)
            || (0xAC00..=0xD7AF).contains(&code);
        if is_cjk {
            cjk += 1;
            in_word = false;
        } else if ch.is_alphanumeric() {
            if !in_word {
                words_n += 1;
                in_word = true;
            }
        } else {
            in_word = false;
        }
    }
    let total = cjk + words_n;
    let mins = ((total as f64) / 300.0).ceil().max(1.0) as usize;
    (total, if total == 0 { 0 } else { mins })
}

/// Splits Markdown body into top-level logical blocks preserving fenced code and `:::columns` containers.
pub fn split_blocks(md: &str) -> Vec<MdBlock> {
    let lines: Vec<&str> = md.lines().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < lines.len() {
        while i < lines.len() && lines[i].trim().is_empty() {
            i += 1;
        }
        if i >= lines.len() {
            break;
        }
        let start = i;
        let trimmed = lines[i].trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let fence = &trimmed[..3];
            i += 1;
            while i < lines.len() {
                if lines[i].trim_start().starts_with(fence) {
                    i += 1;
                    break;
                }
                i += 1;
            }
        } else if trimmed.starts_with(":::columns") {
            i += 1;
            while i < lines.len() {
                if lines[i].trim() == ":::" {
                    i += 1;
                    break;
                }
                i += 1;
            }
        } else if trimmed.starts_with('#') || trimmed == "---" || trimmed == "***" {
            i += 1;
        } else {
            i += 1;
            while i < lines.len() && !lines[i].trim().is_empty() {
                let t = lines[i].trim_start();
                if t.starts_with("```")
                    || t.starts_with("~~~")
                    || t.starts_with(":::columns")
                    || t.starts_with('#')
                {
                    break;
                }
                i += 1;
            }
        }
        out.push(MdBlock {
            raw: lines[start..i].join("\n"),
            start_line: start + 1,
            end_line: i,
        });
    }
    out
}

pub fn join_blocks(blocks: &[MdBlock]) -> String {
    blocks
        .iter()
        .map(|b| b.raw.trim_end())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Parses a `:::columns` block into column text slices (split by `|||`).
pub fn parse_columns_block(raw: &str) -> Option<Vec<String>> {
    let trimmed = raw.trim();
    if !trimmed.starts_with(":::columns") {
        return None;
    }
    let mut lines: Vec<&str> = trimmed.lines().collect();
    if !lines.is_empty() {
        lines.remove(0);
    }
    if lines.last().is_some_and(|l| l.trim() == ":::") {
        lines.pop();
    }
    let inner = lines.join("\n");
    let cols: Vec<String> = inner
        .split("\n|||\n")
        .map(|s| s.trim().to_owned())
        .collect();
    (!cols.is_empty()).then_some(cols)
}

pub fn move_block(md: &str, from: usize, to: usize) -> Option<String> {
    let mut blocks = split_blocks(md);
    if from >= blocks.len() || to >= blocks.len() || from == to {
        return None;
    }
    let item = blocks.remove(from);
    blocks.insert(to, item);
    Some(join_blocks(&blocks))
}

pub fn duplicate_block(md: &str, idx: usize) -> Option<String> {
    let mut blocks = split_blocks(md);
    if idx >= blocks.len() {
        return None;
    }
    let clone = blocks[idx].clone();
    blocks.insert(idx + 1, clone);
    Some(join_blocks(&blocks))
}

pub fn delete_block(md: &str, idx: usize) -> Option<String> {
    let mut blocks = split_blocks(md);
    if idx >= blocks.len() {
        return None;
    }
    blocks.remove(idx);
    Some(join_blocks(&blocks))
}

pub fn insert_block_after(md: &str, idx: Option<usize>, snippet: &str) -> String {
    let mut blocks = split_blocks(md);
    let new_b = MdBlock {
        raw: snippet.to_owned(),
        start_line: 1,
        end_line: 1,
    };
    match idx {
        Some(i) if i < blocks.len() => blocks.insert(i + 1, new_b),
        _ => blocks.push(new_b),
    }
    join_blocks(&blocks)
}

pub fn convert_block(md: &str, idx: usize, target: BlockTarget) -> Option<String> {
    let mut blocks = split_blocks(md);
    let blk = blocks.get_mut(idx)?;
    let plain = blk
        .raw
        .trim()
        .trim_start_matches(['#', '>', '-', '*', ' '])
        .trim_start_matches("[ ] ")
        .trim_start_matches("[x] ")
        .trim()
        .to_owned();
    blk.raw = match target {
        BlockTarget::H1 => format!("# {plain}"),
        BlockTarget::H2 => format!("## {plain}"),
        BlockTarget::H3 => format!("### {plain}"),
        BlockTarget::Paragraph => plain,
        BlockTarget::Todo => blk
            .raw
            .lines()
            .map(|l| {
                let t = l.trim().trim_start_matches(['-', '*', ' ']);
                if t.starts_with("[ ]") || t.starts_with("[x]") {
                    format!("- {t}")
                } else {
                    format!("- [ ] {t}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        BlockTarget::Quote => blk
            .raw
            .lines()
            .map(|l| format!("> {}", l.trim_start_matches(['>', ' '])))
            .collect::<Vec<_>>()
            .join("\n"),
        BlockTarget::Code => format!("```\n{}\n```", blk.raw.trim_matches('`').trim()),
        BlockTarget::Columns(n) => {
            let n = n.clamp(2, 4);
            let mut cols = vec![plain];
            for k in 2..=n {
                cols.push(format!("第 {k} 栏内容"));
            }
            format!(":::columns\n{}\n:::", cols.join("\n|||\n"))
        }
    };
    Some(join_blocks(&blocks))
}

#[derive(Default)]
pub struct BlockDocState {
    pub active_block: HashMap<String, usize>,
    pub slash_open_after: Option<(String, Option<usize>)>,
}

impl Desk {
    /// Applies a transformed Markdown string back into the open Document (and editor buffer).
    pub(super) fn rewrite_markdown_document(&mut self, path: &str, new_text: String) {
        let Some(doc) = self.document_mut(path) else {
            return;
        };
        match &doc.content {
            super::Content::Editor(ed) => ed.renew(&new_text),
            _ => doc.content = super::Content::Text(new_text.clone()),
        }
        doc.blocks = None;
        doc.unsaved = true;
        doc.round += 1;
        self.mark_document(path);
        if let Some(id) = self.document(path).map(|d| d.id) {
            self.save_document(id, false, |_, _| {});
        }
    }

    pub(super) fn mutate_md_block(&mut self, path: &str, f: impl FnOnce(&str) -> Option<String>) {
        let Some(cur) = self.document(path).and_then(Document::text) else {
            return;
        };
        if let Some(next) = f(&cur) {
            self.rewrite_markdown_document(path, next);
        }
    }

    fn block_handle_menu(&self, path: &str, idx: usize, total: usize, raw: &str) -> Vec<Item> {
        let p = |f: fn(&mut Desk, &str, usize)| {
            let own = path.to_owned();
            move |desk: &mut Desk| f(desk, &own, idx)
        };
        let conv = |target: BlockTarget| {
            let own = path.to_owned();
            move |desk: &mut Desk| {
                desk.mutate_md_block(&own, |md| convert_block(md, idx, target));
            }
        };
        let own_ins = path.to_owned();
        let own_rev = path.to_owned();
        let snippet: String = raw.chars().take(120).collect();
        vec![
            Item::Heading(self.say("转换块类型", "Turn Into").into()),
            item(
                self.say("一级标题 (H1)", "Heading 1"),
                conv(BlockTarget::H1),
            )
            .into(),
            item(
                self.say("二级标题 (H2)", "Heading 2"),
                conv(BlockTarget::H2),
            )
            .into(),
            item(
                self.say("三级标题 (H3)", "Heading 3"),
                conv(BlockTarget::H3),
            )
            .into(),
            item(
                self.say("正文段落", "Paragraph"),
                conv(BlockTarget::Paragraph),
            )
            .into(),
            item(self.say("待办清单", "To-do List"), conv(BlockTarget::Todo)).into(),
            item(self.say("引用块", "Quote"), conv(BlockTarget::Quote)).into(),
            item(self.say("代码块", "Code Block"), conv(BlockTarget::Code)).into(),
            item(
                self.say("2 栏并排布局", "2-Column Layout"),
                conv(BlockTarget::Columns(2)),
            )
            .into(),
            item(
                self.say("3 栏并排布局", "3-Column Layout"),
                conv(BlockTarget::Columns(3)),
            )
            .into(),
            item(
                self.say("4 栏并排布局", "4-Column Layout"),
                conv(BlockTarget::Columns(4)),
            )
            .into(),
            Item::Line,
            item(
                self.say("向上移动此块", "Move Block Up"),
                p(|desk, path, i| {
                    if i > 0 {
                        desk.mutate_md_block(path, |md| move_block(md, i, i - 1));
                        desk.doc_stage
                            .blocks
                            .active_block
                            .insert(path.to_owned(), i - 1);
                    }
                }),
            )
            .symbol("arrow.up")
            .enabled(idx > 0)
            .into(),
            item(
                self.say("向下移动此块", "Move Block Down"),
                p(|desk, path, i| {
                    desk.mutate_md_block(path, |md| move_block(md, i, i + 1));
                    desk.doc_stage
                        .blocks
                        .active_block
                        .insert(path.to_owned(), i + 1);
                }),
            )
            .symbol("arrow.down")
            .enabled(idx + 1 < total)
            .into(),
            item(
                self.say("复制此块", "Duplicate Block"),
                p(|desk, path, i| {
                    desk.mutate_md_block(path, |md| duplicate_block(md, i));
                }),
            )
            .symbol("doc.on.doc")
            .into(),
            item(
                self.say("在下方插入新块 (/)…", "Insert Block Below (/)…"),
                move |desk| {
                    desk.doc_stage.blocks.slash_open_after = Some((own_ins.clone(), Some(idx)));
                },
            )
            .symbol("plus.square")
            .into(),
            item(
                self.say("审阅批注此块", "Review This Block"),
                move |desk| {
                    desk.add_text_range_review(&own_rev, idx + 1, idx + 1, &snippet);
                },
            )
            .symbol("text.bubble")
            .into(),
            Item::Line,
            item(
                self.say("删除此块", "Delete Block"),
                p(|desk, path, i| {
                    desk.mutate_md_block(path, |md| delete_block(md, i));
                }),
            )
            .symbol("trash")
            .into(),
        ]
    }

    /// True Block-Based Rich Document View rendered in Markdown Rich / Columns Mode.
    pub(super) fn block_doc_view(&self, doc: &Document, across: f64) -> Element {
        let theme = &self.theme;
        let full_text = doc.text().unwrap_or_default();
        // Strip YAML frontmatter before block-splitting so frontmatter isn't rendered twice.
        let (_, body_text, _) = super::markdown::parse_frontmatter(&full_text);
        let blocks = split_blocks(body_text);
        let cap = self.doc_stage.width.px().max(780.0);
        let width = (across - 64.0).clamp(240.0, cap);
        let active_idx = self
            .doc_stage
            .blocks
            .active_block
            .get(&doc.path)
            .copied()
            .unwrap_or(0)
            .min(blocks.len().saturating_sub(1));
        let focus_mode = self.doc_stage.focus_mode;
        let serif = self.doc_stage.serif;
        let base_size = if serif { 15.5 } else { 14.0 };
        let total = blocks.len();
        let is_local = doc.home.host.is_none();
        let dark = self.theme.dark;
        let diagrams = std::rc::Rc::new(self.diagram_entries_for(doc));
        let source_short = doc.short().to_owned();
        let offer = self.quoting(move |it| crate::desk::chat::quotes::Quote {
            text: it.text,
            source: source_short.clone(),
            language: None,
        });

        let mut rows_ui: Vec<Element> = Vec::new();
        if let Some(fm) = self.frontmatter_card(doc) {
            rows_ui.push(fm);
        }

        let mut task_offset: usize = 0;
        for (idx, blk) in blocks.iter().enumerate() {
            let is_active = idx == active_idx;
            let dimmed = focus_mode && !is_active;
            let p_act = doc.path.clone();
            let p_menu = doc.path.clone();
            let p_drag = doc.path.clone();
            let raw_menu = blk.raw.clone();

            let handle = row([icon("line.3.horizontal", 11.0, theme.muted_foreground)])
                .name(format!("block handle {idx}"))
                .hint(self.say(
                    "点击打开块菜单 · 上下拖动重排块顺序",
                    "Click for block menu · Drag vertically to reorder",
                ))
                .justify(Align::Center)
                .size(22.0, 24.0)
                .radius(5.0)
                .hover(theme.accent)
                .opens(menu(move |desk| {
                    desk.block_handle_menu(&p_menu, idx, total, &raw_menu)
                }))
                .on_drag(hears(move |desk: &mut Self, drag: Drag| {
                    if drag.ended {
                        let steps = (drag.y / 44.0).round() as isize;
                        if steps != 0 {
                            let target = (idx as isize + steps)
                                .clamp(0, total.saturating_sub(1) as isize)
                                as usize;
                            if target != idx {
                                desk.mutate_md_block(&p_drag, |md| move_block(md, idx, target));
                                desk.doc_stage
                                    .blocks
                                    .active_block
                                    .insert(p_drag.clone(), target);
                            }
                        }
                    }
                }));

            let content_el = if let Some(cols) = parse_columns_block(&blk.raw) {
                let col_cards: Vec<Element> = cols
                    .into_iter()
                    .enumerate()
                    .map(|(ci, col_text)| {
                        column([words(col_text, base_size - 0.5, theme.foreground).lines(24)])
                            .name(format!("doc column {}", ci + 1))
                            .pad(10.0, 12.0, 10.0, 12.0)
                            .radius(8.0)
                            .border(theme.border)
                            .background(theme.card)
                            .grow()
                    })
                    .collect();
                row(col_cards).gap(10.0).stretch().grow()
            } else {
                let blk_tasks: usize = blk
                    .raw
                    .lines()
                    .filter(|l| {
                        let t = l.trim_start();
                        t.starts_with("- [ ] ")
                            || t.starts_with("- [x] ")
                            || t.starts_with("- [X] ")
                            || t.starts_with("* [ ] ")
                            || t.starts_with("* [x] ")
                            || t.starts_with("* [X] ")
                    })
                    .count();
                let my_offset = task_offset;
                task_offset += blk_tasks;
                let parsed = gugugaga_kit::markdown::parse(&blk.raw);
                let style = gugugaga_kit::prose::ProseStyle {
                    line_height: if serif { 1.78 } else { 1.55 },
                    max_width: (width - 56.0).max(160.0),
                    ..Default::default()
                };
                let own_p = doc.path.clone();
                let follow = hears(move |desk: &mut Self, link: String| {
                    desk.follow_from_public(&own_p, &link)
                });
                let copy_hint = self.say("复制代码", "Copy code");
                let toggle_p = doc.path.clone();
                let toggle_task = std::rc::Rc::new(move |ti: usize| {
                    let tp = toggle_p.clone();
                    crate::desk::enter(move |desk| desk.toggle_md_task(&tp, my_offset + ti));
                });
                let chinese = self.chinese;
                let more = move |c: usize| {
                    if chinese {
                        format!("共 {c} 行")
                    } else {
                        format!("{c} lines")
                    }
                };
                let doc_dir = crate::desk::home::split(&doc.path).0.to_owned();
                let find = move |address: &str| -> Option<std::rc::Rc<gugugaga_kit::thumb::Thumb>> {
                    let is_file =
                        is_local && !address.contains("://") && !address.starts_with("data:");
                    if !is_file {
                        return None;
                    }
                    let full = if std::path::Path::new(address).is_absolute() || doc_dir.is_empty()
                    {
                        address.to_owned()
                    } else {
                        format!("{doc_dir}/{address}")
                    };
                    gugugaga_kit::thumb::Thumb::shown(&full, 640.0)
                };
                let d_ref = std::rc::Rc::clone(&diagrams);
                let diagram = move |kind: &str, src: &str| match d_ref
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
                            let p =
                                std::env::temp_dir().join(format!("gugugaga-{kind}-{hash}.png"));
                            if std::fs::write(&p, &bytes).is_ok() {
                                let s = p.to_string_lossy().into_owned();
                                desk.view_picture(&s, vec![s.clone()], None);
                            }
                        });
                        gugugaga_kit::prose::DiagramState::Ready(std::rc::Rc::clone(pic), open)
                    }
                    Some(super::markdown::DiagramEntry::Failed(err)) => {
                        gugugaga_kit::prose::DiagramState::Failed(err.clone())
                    }
                    _ => gugugaga_kit::prose::DiagramState::Loading,
                };
                let prose = gugugaga_kit::prose::Prose {
                    theme,
                    size: base_size,
                    follow,
                    copy: std::rc::Rc::new(|t: String| gugugaga_kit::clipboard::write(&t)),
                    copy_hint,
                    offer: Some(offer.clone()),
                    menu: None,
                    more: &more,
                    picture: &find,
                    diagram: Some(&diagram),
                    toggle_task: Some(toggle_task),
                };
                let rendered: Vec<Element> = parsed
                    .iter()
                    .map(|b| prose.block_with(b, true, None, &style, None))
                    .collect();
                column(rendered).gap(6.0).grow()
            };

            let block_row = row([handle, content_el])
                .name(format!("doc block {idx}"))
                .gap(8.0)
                .align(Align::Start)
                .pad(4.0, 8.0, 4.0, 4.0)
                .radius(8.0)
                .background_if(is_active && focus_mode, theme.accent.alpha(0.22))
                .border(if is_active && serif {
                    theme.primary.alpha(0.18)
                } else {
                    theme.border.alpha(0.0)
                })
                .opacity(if dimmed { 0.30 } else { 1.0 })
                .on_click(on(move |desk| {
                    desk.doc_stage
                        .blocks
                        .active_block
                        .insert(p_act.clone(), idx);
                }));
            rows_ui.push(block_row);

            // Inline `/` Slash Block Insertion Popover if opened right after this block
            if self
                .doc_stage
                .blocks
                .slash_open_after
                .as_ref()
                .is_some_and(|(sp, after)| sp == &doc.path && *after == Some(idx))
            {
                rows_ui.push(self.slash_insert_bar(&doc.path, Some(idx)));
            }
        }

        // Bottom quick `+ 插入块 (/)` trigger
        let p_add = doc.path.clone();
        rows_ui.push(
            row([
                button(
                    theme,
                    self.say("+ 插入块 (/)", "+ Insert Block (/)"),
                    Kind::Quiet,
                    on(move |desk| {
                        let cur = desk.doc_stage.blocks.active_block.get(&p_add).copied();
                        desk.doc_stage.blocks.slash_open_after = Some((p_add.clone(), cur));
                    }),
                )
                .name("slash insert trigger")
                .height(24.0),
                space(),
            ])
            .pad(6.0, 0.0, 24.0, 30.0),
        );
        if self
            .doc_stage
            .blocks
            .slash_open_after
            .as_ref()
            .is_some_and(|(sp, after)| sp == &doc.path && after.is_none())
        {
            rows_ui.push(self.slash_insert_bar(&doc.path, None));
        }

        scroll([row([column(rows_ui)
            .gap(if serif { 12.0 } else { 8.0 })
            .width(width)
            .pad(16.0, 0.0, 32.0, 0.0)])
        .justify(Align::Center)])
        .name("block rich document")
    }

    fn slash_insert_bar(&self, path: &str, after: Option<usize>) -> Element {
        let theme = &self.theme;
        let templates: &[(&str, &str, &str)] = &[
            ("标题 H2", "Heading 2", "## 新章节标题"),
            ("待办清单", "To-do", "- [ ] 待办事项 1\n- [ ] 待办事项 2"),
            ("高亮引用", "Callout", "> [!NOTE]\n> 在此输入提示或关键结论"),
            ("代码块", "Code", "```rust\nfn main() {}\n```"),
            (
                "表格",
                "Table",
                "| 字段 | 说明 | 状态 |\n| --- | --- | --- |\n| 示例 | 描述 | 进行中 |",
            ),
            (
                "2 栏布局",
                "2 Columns",
                ":::columns\n### 左栏\n内容 A\n|||\n### 右栏\n内容 B\n:::",
            ),
            (
                "3 栏布局",
                "3 Columns",
                ":::columns\n### 栏 1\n内容 A\n|||\n### 栏 2\n内容 B\n|||\n### 栏 3\n内容 C\n:::",
            ),
            (
                "Mermaid 图表",
                "Mermaid",
                "```mermaid\nflowchart LR\n  A[开始] --> B[完成]\n```",
            ),
        ];
        let mut chips: Vec<Element> = templates
            .iter()
            .map(|(zh, en, snippet)| {
                let own_p = path.to_owned();
                let snip = (*snippet).to_owned();
                button(
                    theme,
                    self.say(zh, en),
                    Kind::Secondary,
                    on(move |desk| {
                        desk.doc_stage.blocks.slash_open_after = None;
                        desk.mutate_md_block(&own_p, |md| {
                            Some(insert_block_after(md, after, &snip))
                        });
                    }),
                )
                .height(22.0)
            })
            .collect();
        chips.push(
            symbol(
                theme,
                "xmark",
                self.say("关闭", "Close"),
                on(|desk| desk.doc_stage.blocks.slash_open_after = None),
            )
            .size(20.0, 20.0),
        );
        row(chips)
            .name("slash insert bar")
            .gap(6.0)
            .wrap()
            .pad(8.0, 10.0, 8.0, 10.0)
            .radius(10.0)
            .border(theme.primary.alpha(0.4))
            .background(theme.popover)
            .shadow()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_reorders_converts_and_parses_columns_blocks() {
        let md = "# Title\n\nFirst para\n\n:::columns\nLeft\n|||\nRight\n:::\n\n```rust\nlet x = 1;\n```";
        let blocks = split_blocks(md);
        assert_eq!(blocks.len(), 4);
        assert_eq!(parse_columns_block(&blocks[2].raw).unwrap().len(), 2);

        let moved = move_block(md, 1, 0).unwrap();
        assert!(moved.starts_with("First para"));

        let converted = convert_block(md, 1, BlockTarget::H2).unwrap();
        assert!(converted.contains("## First para"));

        let (words, mins) = word_count_and_minutes("你好世界 hello world");
        assert_eq!(words, 6);
        assert_eq!(mins, 1);
    }
}
