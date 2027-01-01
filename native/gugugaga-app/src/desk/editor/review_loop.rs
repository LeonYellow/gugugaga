//! Batch 4 Universal 8-Media Review-to-Agent Loop with Structured Receipts (`done` / `skipped` / `question`):
//! Supports anchoring review comments to:
//! 1. Text / Code range, 2. Diff hunk, 3. Webpage DOM selector, 4. Image mask PNG,
//! 5. Audio/Video time span, 6. PDF percentage box, 7. 3D surface node/material/normal, 8. Table cell.

use gugugaga_kit::element::*;

use crate::backend::{new_id, now};
use crate::desk::chat::journal::{Body, Role};
use crate::desk::parts::*;
use crate::desk::Desk;

/// All 8 media anchor kinds unified into a single Review-to-Agent protocol.
#[derive(Clone, Debug, PartialEq)]
#[allow(dead_code)]
pub enum ReviewAnchor {
    Text {
        path: String,
        start_line: usize,
        end_line: usize,
    },
    Diff {
        path: String,
        hunk: String,
    },
    Webpage {
        url: String,
        selector: String,
    },
    Image {
        path: String,
        mask_png: Option<String>,
        brush_size: &'static str,
    },
    AudioVideo {
        path: String,
        start_sec: f64,
        end_sec: f64,
    },
    Pdf {
        path: String,
        page: usize,
        box_pct: [f32; 4],
    },
    Model3D {
        path: String,
        node: String,
        material: String,
        normal: [f32; 3],
    },
    TableCell {
        path: String,
        row: usize,
        column: String,
        value: String,
    },
}

impl ReviewAnchor {
    pub fn media_badge(&self, chinese: bool) -> &'static str {
        match (self, chinese) {
            (Self::Text { .. }, true) => "文本",
            (Self::Text { .. }, false) => "Text",
            (Self::Diff { .. }, true) => "差异",
            (Self::Diff { .. }, false) => "Diff",
            (Self::Webpage { .. }, true) => "网页",
            (Self::Webpage { .. }, false) => "Web",
            (Self::Image { .. }, true) => "图片",
            (Self::Image { .. }, false) => "Image",
            (Self::AudioVideo { .. }, true) => "音视频",
            (Self::AudioVideo { .. }, false) => "AV",
            (Self::Pdf { .. }, true) => "PDF",
            (Self::Pdf { .. }, false) => "PDF",
            (Self::Model3D { .. }, true) => "3D",
            (Self::Model3D { .. }, false) => "3D",
            (Self::TableCell { .. }, true) => "表格",
            (Self::TableCell { .. }, false) => "Table",
        }
    }

    pub fn path(&self) -> &str {
        match self {
            Self::Text { path, .. }
            | Self::Diff { path, .. }
            | Self::Image { path, .. }
            | Self::AudioVideo { path, .. }
            | Self::Pdf { path, .. }
            | Self::Model3D { path, .. }
            | Self::TableCell { path, .. } => path,
            Self::Webpage { url, .. } => url,
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Self::Text {
                path,
                start_line,
                end_line,
            } => format!("{path}:L{start_line}-L{end_line}"),
            Self::Diff { path, hunk } => format!("diff {path} ({hunk})"),
            Self::Webpage { url, selector } => format!("{url} [{selector}]"),
            Self::Image {
                path, brush_size, ..
            } => format!("image {path} (mask:{brush_size})"),
            Self::AudioVideo {
                path,
                start_sec,
                end_sec,
            } => {
                format!("{path} [{start_sec:.1}s - {end_sec:.1}s]")
            }
            Self::Pdf {
                path,
                page,
                box_pct,
            } => format!(
                "{path} p.{page} ({:.0}%,{:.0}%,{:.0}%×{:.0}%)",
                box_pct[0] * 100.0,
                box_pct[1] * 100.0,
                box_pct[2] * 100.0,
                box_pct[3] * 100.0
            ),
            Self::Model3D {
                path,
                node,
                material,
                normal,
            } => format!(
                "{path} node={node} mat={material} n=[{:.2},{:.2},{:.2}]",
                normal[0], normal[1], normal[2]
            ),
            Self::TableCell {
                path,
                row,
                column,
                value,
            } => {
                format!("{path} row={row} col={column} val={value}")
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReceiptStatus {
    #[default]
    Pending,
    Done,
    Skipped,
    Question,
}

impl ReceiptStatus {
    pub fn label(self, chinese: bool) -> &'static str {
        match (self, chinese) {
            (Self::Pending, true) => "待处理",
            (Self::Pending, false) => "Pending",
            (Self::Done, true) => "已修改",
            (Self::Done, false) => "Done",
            (Self::Skipped, true) => "已跳过",
            (Self::Skipped, false) => "Skipped",
            (Self::Question, true) => "待确认",
            (Self::Question, false) => "Question",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ReviewItem {
    pub id: String,
    pub anchor: ReviewAnchor,
    pub comment: String,
    pub status: ReceiptStatus,
    pub receipt_note: String,
    pub created_at: u64,
    /// Target file modification timestamp (ns since epoch) recorded when this review was created.
    pub baseline_mtime_ns: Option<u128>,
    /// True if the agent claimed `[done]` but the target file on disk was never modified.
    pub unverified_done: bool,
}

fn file_mtime_ns(path: &str) -> Option<u128> {
    std::fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_nanos())
}

#[derive(Default)]
pub struct ReviewLoopState {
    pub items: Vec<ReviewItem>,
    pub drawer_open: bool,
    pub draft_comment: String,
}

/// Parses structured agent receipts (`[done]`, `[skipped]`, `[question]`) from an assistant reply.
pub fn parse_agent_receipts(reply: &str) -> Vec<(usize, ReceiptStatus, String)> {
    let mut out = Vec::new();
    for line in reply.lines() {
        let t = line.trim();
        let low = t.to_lowercase();
        let status = if low.contains("[done]") {
            Some(ReceiptStatus::Done)
        } else if low.contains("[skipped]") {
            Some(ReceiptStatus::Skipped)
        } else if low.contains("[question]") {
            Some(ReceiptStatus::Question)
        } else {
            None
        };
        if let Some(st) = status {
            // Try to extract 1-based `#N` item index, otherwise sequential.
            let num = t
                .split('#')
                .nth(1)
                .and_then(|rest| {
                    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                    digits.parse::<usize>().ok()
                })
                .unwrap_or(out.len() + 1);
            out.push((num, st, t.to_owned()));
        }
    }
    out
}

impl Desk {
    pub(in crate::desk) fn add_text_range_review(
        &mut self,
        path: &str,
        start_line: usize,
        end_line: usize,
        excerpt: &str,
    ) {
        let comment = if self.chinese {
            format!("请修改片段（{excerpt}）")
        } else {
            format!("Please revise excerpt ({excerpt})")
        };
        self.add_review_item(
            ReviewAnchor::Text {
                path: path.to_owned(),
                start_line,
                end_line,
            },
            comment,
        );
    }

    pub(in crate::desk) fn add_3d_raycast_review(
        &mut self,
        path: &str,
        node: &str,
        material: &str,
        local_pos: [f32; 3],
        normal: [f32; 3],
        blend_source: Option<&str>,
    ) {
        let blend_hint = blend_source
            .map(|b| format!(" (.blend: {b})"))
            .unwrap_or_default();
        let comment = if self.chinese {
            format!(
                "请调整 3D 表面点：节点 {node} · 材质 {material} · 坐标 ({:.3}, {:.3}, {:.3}) · 法线 ({:.2}, {:.2}, {:.2}){blend_hint}",
                local_pos[0], local_pos[1], local_pos[2], normal[0], normal[1], normal[2]
            )
        } else {
            format!(
                "Adjust 3D surface hit: node {node}, mat {material}, pos=({:.3}, {:.3}, {:.3}), normal=({:.2}, {:.2}, {:.2}){blend_hint}",
                local_pos[0], local_pos[1], local_pos[2], normal[0], normal[1], normal[2]
            )
        };
        self.add_review_item(
            ReviewAnchor::Model3D {
                path: path.to_owned(),
                node: node.to_owned(),
                material: material.to_owned(),
                normal,
            },
            comment,
        );
    }

    pub(in crate::desk) fn add_review_item(&mut self, anchor: ReviewAnchor, comment: String) {
        let baseline_mtime_ns = file_mtime_ns(anchor.path());
        self.review_loop.items.push(ReviewItem {
            id: new_id(),
            anchor,
            comment,
            status: ReceiptStatus::Pending,
            receipt_note: String::new(),
            created_at: now(),
            baseline_mtime_ns,
            unverified_done: false,
        });
        self.review_loop.drawer_open = true;
    }

    pub(in crate::desk) fn add_pdf_box_review(
        &mut self,
        path: &str,
        page_1based: usize,
        box_pct: [f32; 4],
    ) {
        let comment = if self.chinese {
            format!(
                "请检查第 {page_1based} 页框选区域 ({:.0}%, {:.0}%, {:.0}%×{:.0}%)",
                box_pct[0] * 100.0,
                box_pct[1] * 100.0,
                box_pct[2] * 100.0,
                box_pct[3] * 100.0
            )
        } else {
            format!(
                "Review page {page_1based} region ({:.0}%, {:.0}%, {:.0}%×{:.0}%)",
                box_pct[0] * 100.0,
                box_pct[1] * 100.0,
                box_pct[2] * 100.0,
                box_pct[3] * 100.0
            )
        };
        self.add_review_item(
            ReviewAnchor::Pdf {
                path: path.to_owned(),
                page: page_1based,
                box_pct,
            },
            comment,
        );
    }

    pub(in crate::desk) fn add_av_span_review(
        &mut self,
        path: &str,
        start_sec: f64,
        end_sec: f64,
        telemetry: &str,
    ) {
        let comment = if self.chinese {
            format!("请检查音视频区间 [{start_sec:.1}s - {end_sec:.1}s] {telemetry}")
        } else {
            format!("Review media span [{start_sec:.1}s - {end_sec:.1}s] {telemetry}")
        };
        self.add_review_item(
            ReviewAnchor::AudioVideo {
                path: path.to_owned(),
                start_sec,
                end_sec,
            },
            comment,
        );
    }

    pub(in crate::desk) fn add_table_cell_review(
        &mut self,
        path: &str,
        row: usize,
        column: &str,
        value: &str,
    ) {
        let anchor = ReviewAnchor::TableCell {
            path: path.to_owned(),
            row,
            column: column.to_owned(),
            value: value.to_owned(),
        };
        let comment = if self.chinese {
            format!("请核对第 {row} 行「{column}」字段（当前值：{value}）")
        } else {
            format!("Review row {row} column \"{column}\" (current value: {value})")
        };
        self.add_review_item(anchor, comment);
    }

    pub(in crate::desk) fn send_all_reviews_to_agent(&mut self) {
        let pending: Vec<(usize, ReviewItem)> = self
            .review_loop
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| it.status == ReceiptStatus::Pending)
            .map(|(i, it)| (i + 1, it.clone()))
            .collect();
        if pending.is_empty() {
            let msg = self
                .say("没有待发送的审阅批注", "No pending review notes to send")
                .to_owned();
            self.tell(msg, None);
            return;
        }
        let mut prompt = if self.chinese {
            String::from(
                "请逐条处理以下跨媒体审阅批注，并在回复末尾用 `#序号 [done] / [skipped] / [question] 说明` 格式给出结构化回执：\n\n",
            )
        } else {
            String::from(
                "Please address these multi-media review notes and conclude with structured receipts formatted as `#N [done] / [skipped] / [question] reason`:\n\n",
            )
        };
        for (idx, it) in pending {
            prompt.push_str(&format!(
                "#{idx} [{}] `{}` — {}\n",
                it.anchor.media_badge(self.chinese),
                it.anchor.describe(),
                it.comment
            ));
        }
        if let Some(cid) = self.current_chat() {
            self.quick_reply_in_chat(&cid, &prompt);
        } else {
            self.start_global_chat(None, None, Some(&prompt));
        }
        self.review_loop.drawer_open = false;
    }

    pub(in crate::desk) fn sync_review_receipts_from_chat(&mut self) {
        let Some(cid) = self.current_chat() else {
            return;
        };
        let last_reply = self.chats.get(&cid).and_then(|c| {
            let book = c.book.borrow();
            book.journal
                .items
                .iter()
                .rev()
                .find_map(|it| match &it.body {
                    Body::Said {
                        role: Role::Agent,
                        text,
                        ..
                    } => Some(text.clone()),
                    _ => None,
                })
        });
        let Some(reply) = last_reply else {
            return;
        };
        let receipts = parse_agent_receipts(&reply);
        let mut updated = 0usize;
        let mut unverified = 0usize;
        for (num, status, note) in receipts {
            if let Some(item) = self.review_loop.items.get_mut(num.saturating_sub(1)) {
                item.status = status;
                item.receipt_note = note;
                if status == ReceiptStatus::Done {
                    if let Some(base) = item.baseline_mtime_ns {
                        let cur = file_mtime_ns(item.anchor.path());
                        item.unverified_done = cur == Some(base);
                        if item.unverified_done {
                            unverified += 1;
                        }
                    }
                } else {
                    item.unverified_done = false;
                }
                updated += 1;
            }
        }
        let msg = if unverified > 0 {
            if self.chinese {
                format!("已同步 {updated} 条回执（⚠ 其中 {unverified} 项声称完成但磁盘文件未改动）")
            } else {
                format!(
                    "Synced {updated} receipts (⚠ {unverified} marked done with untouched file)"
                )
            }
        } else if self.chinese {
            format!("已同步 {updated} 条智能体审阅回执")
        } else {
            format!("Synced {updated} agent review receipts")
        };
        self.tell(msg, None);
    }

    /// Button rendered in the Document Stage strip showing live review badge count.
    pub(super) fn review_drawer_button(&self, path: &str) -> Element {
        let theme = &self.theme;
        let pending = self
            .review_loop
            .items
            .iter()
            .filter(|it| it.status == ReceiptStatus::Pending)
            .count();
        let lbl = if pending > 0 {
            format!("{} ({pending})", self.say("审阅批注", "Reviews"))
        } else {
            self.say("审阅批注", "Reviews").to_owned()
        };
        let _ = path;
        button(
            theme,
            &lbl,
            if self.review_loop.drawer_open {
                Kind::Primary
            } else {
                Kind::Quiet
            },
            on(|desk| desk.review_loop.drawer_open = !desk.review_loop.drawer_open),
        )
        .name("review drawer toggle")
        .height(22.0)
    }

    /// Floating Global Review Loop card for the unified bottom-right overlay stack (mounted in
    /// `desk/mod.rs` alongside Computer Use PiP so they stack cleanly without colliding).
    /// When collapsed, the pill hides automatically if the active document already renders
    /// `doc_stage_strip` (which carries its own review button).
    pub(in crate::desk) fn global_review_card(&self) -> Option<Element> {
        let count = self.review_loop.items.len();
        if !self.review_loop.drawer_open {
            if count == 0
                || self
                    .current_document()
                    .is_some_and(|doc| self.has_doc_stage_strip(doc))
            {
                return None;
            }
            let theme = &self.theme;
            let pill = row([
                icon("text.bubble.fill", 12.0, theme.primary),
                words(
                    if self.chinese {
                        format!("审阅队列 · {count}")
                    } else {
                        format!("Review Queue · {count}")
                    },
                    11.5,
                    theme.foreground,
                )
                .semibold(),
            ])
            .name("global review pill")
            .hint(self.say(
                "展开跨媒体审阅队列（查看并一键发送给智能体）",
                "Open Universal Review Queue",
            ))
            .gap(6.0)
            .height(28.0)
            .pad_x(11.0)
            .radius(14.0)
            .border(theme.primary.alpha(0.45))
            .background(theme.popover)
            .hover(theme.accent)
            .shadow()
            .on_click(on(|desk| desk.review_loop.drawer_open = true));
            return Some(pill);
        }

        let active_path = self.current_file().unwrap_or_default();
        let inner = self.review_drawer_panel(&active_path)?;
        let theme = &self.theme;
        let panel = column([inner])
            .name("global review drawer")
            .width(560.0)
            .radius(12.0)
            .clip()
            .border(theme.primary.alpha(0.45))
            .background(theme.popover)
            .shadow();
        Some(panel)
    }

    /// Unified 8-Media Review Drawer rendered inside the global overlay when open.
    pub(super) fn review_drawer_panel(&self, active_path: &str) -> Option<Element> {
        if !self.review_loop.drawer_open {
            return None;
        }
        let theme = &self.theme;
        let mut rows_ui: Vec<Element> = Vec::new();
        let cur_now = now();
        for (idx, it) in self.review_loop.items.iter().enumerate() {
            let color = match it.status {
                ReceiptStatus::Pending => theme.warning,
                ReceiptStatus::Done => theme.success,
                ReceiptStatus::Skipped => theme.muted_foreground,
                ReceiptStatus::Question => theme.info,
            };
            let rm_id = it.id.clone();
            let when = crate::desk::chat::page::moment(self.chinese, it.created_at, cur_now);
            rows_ui.push(
                column([
                    row([
                        row([words(
                            format!("#{} {}", idx + 1, it.anchor.media_badge(self.chinese)),
                            10.0,
                            theme.primary,
                        )
                        .medium()])
                        .height(18.0)
                        .pad_x(6.0)
                        .radius(4.0)
                        .background(theme.primary.alpha(0.14)),
                        words(it.anchor.describe(), 11.0, theme.muted_foreground)
                            .hint(it.anchor.path().to_owned())
                            .mono()
                            .grow(),
                        words(when, 10.0, theme.muted_foreground),
                        row([words(
                            if it.unverified_done {
                                self.say("⚠ 文件未改动", "⚠ File untouched")
                            } else {
                                it.status.label(self.chinese)
                            },
                            10.0,
                            if it.unverified_done {
                                theme.destructive
                            } else {
                                color
                            },
                        )
                        .medium()])
                        .height(18.0)
                        .pad_x(6.0)
                        .radius(4.0)
                        .background(if it.unverified_done {
                            theme.destructive.alpha(0.16)
                        } else {
                            color.alpha(0.14)
                        }),
                        symbol(
                            theme,
                            "trash",
                            self.say("删除批注", "Delete note"),
                            on(move |desk| {
                                desk.review_loop.items.retain(|x| x.id != rm_id);
                            }),
                        )
                        .size(18.0, 18.0),
                    ])
                    .gap(5.0),
                    words(&it.comment, 12.0, theme.foreground).lines(3),
                ])
                .gap(4.0)
                .pad(6.0, 8.0, 6.0, 8.0)
                .radius(7.0)
                .border(theme.border)
                .background(theme.card),
            );
        }

        let mut input = typed(
            theme,
            &self.review_loop.draft_comment,
            self.say(
                "添加针对当前文档/媒体的审阅批注…",
                "Add review note for current document/media…",
            ),
        );
        input.size = 12.0;
        input.changed = Some(hears(|desk: &mut Self, txt| {
            desk.review_loop.draft_comment = txt;
        }));
        let p_add = active_path.to_owned();
        let add_btn = button(
            theme,
            self.say("添加批注", "Add Note"),
            Kind::Secondary,
            on(move |desk| {
                let text = desk.review_loop.draft_comment.trim().to_owned();
                if text.is_empty() {
                    return;
                }
                desk.review_loop.draft_comment.clear();
                let anchor = if p_add.ends_with(".pdf") {
                    let (pg, bx) = desk
                        .document(&p_add)
                        .and_then(|d| match &d.content {
                            super::Content::Pdf(pdf) => pdf
                                .selection_box
                                .map(|(p, b)| (p + 1, b))
                                .or(Some((pdf.current_page + 1, [0.0, 0.0, 1.0, 1.0]))),
                            _ => None,
                        })
                        .unwrap_or((1, [0.0, 0.0, 1.0, 1.0]));
                    ReviewAnchor::Pdf {
                        path: p_add.clone(),
                        page: pg,
                        box_pct: bx,
                    }
                } else if crate::desk::viewer::is_picture(&p_add) {
                    ReviewAnchor::Image {
                        path: p_add.clone(),
                        mask_png: None,
                        brush_size: "M",
                    }
                } else {
                    ReviewAnchor::Text {
                        path: p_add.clone(),
                        start_line: 1,
                        end_line: 1,
                    }
                };
                desk.add_review_item(anchor, text);
            }),
        )
        .height(24.0);

        Some(
            column([
                row([
                    icon("text.bubble.fill", 12.5, theme.primary),
                    words(
                        self.say(
                            "跨媒体审阅队列（8 类锚点 + 结构化回执）",
                            "Universal Review Loop (8-Media Anchors + Receipts)",
                        ),
                        12.0,
                        theme.foreground,
                    )
                    .semibold()
                    .grow(),
                    button(
                        theme,
                        self.say("解析回执", "Sync Receipts"),
                        Kind::Quiet,
                        on(Self::sync_review_receipts_from_chat),
                    )
                    .height(22.0),
                    button(
                        theme,
                        self.say("全部发给智能体", "Send All to Agent"),
                        Kind::Primary,
                        on(Self::send_all_reviews_to_agent),
                    )
                    .height(22.0),
                    symbol(
                        theme,
                        "xmark",
                        self.say("收起审阅抽屉", "Close review drawer"),
                        on(|desk| desk.review_loop.drawer_open = false),
                    )
                    .size(20.0, 20.0),
                ])
                .gap(6.0)
                .pad(6.0, 10.0, 4.0, 10.0),
                scroll([column(rows_ui).gap(4.0).pad(2.0, 10.0, 4.0, 10.0)]).up_to(160.0),
                row([field(input).name("review draft input").grow(), add_btn])
                    .gap(6.0)
                    .pad(4.0, 10.0, 8.0, 10.0),
                line(theme.border),
            ])
            .name("universal review drawer")
            .background(theme.sidebar),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_structured_done_skipped_question_receipts() {
        let reply = "已完成审查：\n#1 [done] 已修复边界条件\n#2 [skipped] 设计预期保留\n#3 [question] 需要确认目标格式";
        let r = parse_agent_receipts(reply);
        assert_eq!(r.len(), 3);
        assert_eq!((r[0].0, r[0].1), (1, ReceiptStatus::Done));
        assert_eq!((r[1].0, r[1].1), (2, ReceiptStatus::Skipped));
        assert_eq!((r[2].0, r[2].1), (3, ReceiptStatus::Question));
    }

    #[test]
    fn formats_all_eight_media_anchor_types() {
        let anchors = vec![
            ReviewAnchor::Text {
                path: "a.rs".into(),
                start_line: 1,
                end_line: 5,
            },
            ReviewAnchor::Diff {
                path: "a.rs".into(),
                hunk: "@@ -1,2 +1,3 @@".into(),
            },
            ReviewAnchor::Webpage {
                url: "http://localhost:3000".into(),
                selector: "#btn".into(),
            },
            ReviewAnchor::Image {
                path: "a.png".into(),
                mask_png: None,
                brush_size: "L",
            },
            ReviewAnchor::AudioVideo {
                path: "demo.mp4".into(),
                start_sec: 1.5,
                end_sec: 4.0,
            },
            ReviewAnchor::Pdf {
                path: "spec.pdf".into(),
                page: 2,
                box_pct: [0.1, 0.2, 0.3, 0.4],
            },
            ReviewAnchor::Model3D {
                path: "car.glb".into(),
                node: "Wheel".into(),
                material: "Rubber".into(),
                normal: [0.0, 1.0, 0.0],
            },
            ReviewAnchor::TableCell {
                path: "data.csv".into(),
                row: 3,
                column: "Status".into(),
                value: "Done".into(),
            },
        ];
        assert_eq!(anchors.len(), 8);
        for a in anchors {
            assert!(!a.describe().is_empty());
        }
    }
}
