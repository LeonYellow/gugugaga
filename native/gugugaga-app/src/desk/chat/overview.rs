//! Batch 2 Full Session Header utilities & 4-Facet `对话概览` (Overview) Popover:
//! - Turns timeline (jump to any turn)
//! - Deliverables & File Edit History across the whole session
//! - Deduplicated Web & Document Sources
//! - Aggregated Turn Review Comments with one-click handoff
//! - Cumulative Session Token / Estimated Spend badge, Copy Native Resume Command, AI Title Suggestion.

use gugugaga_kit::element::*;
use gugugaga_kit::menu::Item;
use std::collections::{HashMap, HashSet};

use super::extras::{
    extract_turn_deliverables, extract_turn_sources, format_tokens, Deliverable, DeliverableKind,
    TurnComment,
};
use super::journal::{Body, Journal, Role};
use super::page::{duration, moment};
use super::tools;
use super::Chat;
use crate::backend::now;
use crate::desk::keys::Chord;
use crate::desk::parts::*;
use crate::desk::Desk;
use serde_json::json;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OverviewTab {
    #[default]
    Turns,
    Products,
    Sources,
    Comments,
}

impl OverviewTab {
    pub const ALL: [Self; 4] = [Self::Turns, Self::Products, Self::Sources, Self::Comments];

    pub fn label(self, chinese: bool) -> &'static str {
        match (self, chinese) {
            (Self::Turns, true) => "轮次",
            (Self::Turns, false) => "Turns",
            (Self::Products, true) => "产物与变更",
            (Self::Products, false) => "Deliverables",
            (Self::Sources, true) => "来源",
            (Self::Sources, false) => "Sources",
            (Self::Comments, true) => "评论",
            (Self::Comments, false) => "Comments",
        }
    }
}

/// Auto-detected outcome classification of a conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionOutcome {
    Implemented,
    Planned,
    Answered,
    Partial,
    Blocked,
    Chat,
}

impl SessionOutcome {
    pub fn label(self, chinese: bool) -> &'static str {
        match (self, chinese) {
            (Self::Implemented, true) => "实施",
            (Self::Implemented, false) => "Implemented",
            (Self::Planned, true) => "方案",
            (Self::Planned, false) => "Planned",
            (Self::Answered, true) => "回答",
            (Self::Answered, false) => "Answered",
            (Self::Partial, true) => "部分完成",
            (Self::Partial, false) => "Partial",
            (Self::Blocked, true) => "受阻",
            (Self::Blocked, false) => "Blocked",
            (Self::Chat, true) => "对话",
            (Self::Chat, false) => "Chat",
        }
    }
}

/// Aggregated statistics for the Full Session Header pill.
#[derive(Clone, Debug, Default)]
pub struct SessionStats {
    pub turn_count: usize,
    pub total_tokens: u64,
    pub est_usd: f64,
    pub files_changed: usize,
    pub additions: usize,
    pub deletions: usize,
    pub deliverables_count: usize,
    pub sources_count: usize,
    pub comments_count: usize,
    pub failed_turns: usize,
    pub has_plan: bool,
    pub has_waiting: bool,
}

impl SessionStats {
    pub fn outcome(&self) -> SessionOutcome {
        if self.turn_count == 0 {
            return SessionOutcome::Chat;
        }
        if self.has_waiting || (self.failed_turns > 0 && self.files_changed == 0) {
            return SessionOutcome::Blocked;
        }
        if self.failed_turns > 0 && self.files_changed > 0 {
            return SessionOutcome::Partial;
        }
        if self.files_changed > 0 || self.deliverables_count > 0 {
            return SessionOutcome::Implemented;
        }
        if self.has_plan {
            return SessionOutcome::Planned;
        }
        SessionOutcome::Answered
    }
}

/// Computes cumulative stats across all turns of a chat session.
pub fn compute_session_stats(chat: &Chat) -> SessionStats {
    let book = chat.book.borrow();
    let mut stats = book
        .overview
        .get_or_init(|| summarize_turns(&book.journal))
        .clone();
    stats.has_waiting = !chat.waiting.is_empty();
    if chat.overview_open {
        let indices: Vec<_> = book
            .journal
            .items
            .iter()
            .enumerate()
            .filter_map(|(at, it)| {
                matches!(
                    it.body,
                    Body::Said {
                        role: Role::Agent,
                        ..
                    }
                )
                .then_some(at)
            })
            .collect();
        stats.sources_count = extract_turn_sources(&book.journal, &indices).len();
    }
    if stats.total_tokens == 0 {
        if let Some(bd) = super::extras::parse_context_breakdown(&chat.context) {
            stats.total_tokens = bd.total_used;
        }
    }
    // Rough blended $4 / 1M tokens estimate for display tooltip.
    stats.est_usd = (stats.total_tokens as f64 / 1_000_000.0) * 4.0;
    stats.comments_count = chat.turn_comments.values().map(Vec::len).sum();
    stats
}

/// Stats that depend only on turns, edits and plans.
fn summarize_turns(journal: &Journal) -> SessionStats {
    let items = &journal.items;
    let mut stats = SessionStats::default();
    let mut edited_files: HashSet<String> = HashSet::new();
    let mut seen_deliverables: HashSet<String> = HashSet::new();

    for (idx, item) in items.iter().enumerate() {
        match &item.body {
            Body::Turn(t) => {
                stats.turn_count += 1;
                if !t.running && t.outcome == "failure" {
                    stats.failed_turns += 1;
                }
                if let Some(used) = t.context_used {
                    stats.total_tokens = stats.total_tokens.max(used);
                }
                if let Some(cp) = &t.checkpoint {
                    for f in &cp.files {
                        edited_files.insert(f.path.clone());
                        stats.additions += f.added;
                        stats.deletions += f.removed;
                    }
                }
                for d in extract_turn_deliverables(journal, idx) {
                    seen_deliverables.insert(d.path);
                }
            }
            Body::Plan { .. } => {
                stats.has_plan = true;
            }
            Body::Tool(tool) if super::rows::edits(&tool.name) => {
                // A header count needs only paths. Never build a line diff just
                // because the composer has focus or an answer is streaming.
                let input = &tool.input;
                if let Some(changes) = input["changes"].as_array() {
                    for change in changes {
                        if let Some(path) = change["path"].as_str().filter(|s| !s.is_empty()) {
                            edited_files.insert(path.to_owned());
                        }
                    }
                } else if let Some(path) = input["file_path"]
                    .as_str()
                    .or_else(|| input["path"].as_str())
                    .filter(|s| !s.is_empty())
                {
                    edited_files.insert(path.to_owned());
                }
            }
            _ => {}
        }
    }
    stats.files_changed = edited_files.len();
    stats.deliverables_count = seen_deliverables.len();
    stats
}

/// Builds the native CLI resume command for copying into any external terminal.
pub fn resume_command_for(agent: &str, provider_session_id: Option<&str>, chat_id: &str) -> String {
    let sid = provider_session_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(chat_id);
    match agent {
        "claude" => format!("claude --resume {sid}"),
        "codex" => format!("codex resume {sid}"),
        "opencode" => format!("opencode --session {sid}"),
        "antigravity" => format!("agy --resume {sid}"),
        other => format!("{other} --resume {sid}"),
    }
}

/// Generates a clean, concise session title suggestion from the user's opening messages.
pub fn suggest_session_title(journal: &Journal, chinese: bool) -> String {
    let first = journal
        .sent()
        .next()
        .map(|(_, txt)| txt.trim())
        .unwrap_or_default();
    if first.is_empty() {
        return if chinese { "新会话" } else { "New Session" }.to_owned();
    }
    let clean = first
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('[') && !l.starts_with("```"))
        .unwrap_or(first)
        .trim_start_matches(['/', '$', '@', '#', '-', '*', ' ']);
    let trimmed: String = clean.chars().take(32).collect();
    if trimmed.is_empty() {
        if chinese { "新会话" } else { "New Session" }.to_owned()
    } else {
        trimmed
    }
}

impl Desk {
    pub(in crate::desk) fn toggle_chat_overview(&mut self, chat_id: &str) {
        if let Some(chat) = self.chats.get_mut(chat_id) {
            chat.overview_open = !chat.overview_open;
        }
    }

    pub(in crate::desk) fn copy_chat_resume_command(&mut self, chat_id: &str) {
        let Some(chat) = self.chats.get(chat_id) else {
            return;
        };
        let agent = chat.agent.clone();
        let provider_sid = chat.options["providerSession"]["id"]
            .as_str()
            .map(ToOwned::to_owned);
        let cmd = resume_command_for(&agent, provider_sid.as_deref(), chat_id);
        gugugaga_kit::clipboard::write(&cmd);
        let msg = if self.chinese {
            format!("已复制恢复命令：{cmd}")
        } else {
            format!("Copied resume command: {cmd}")
        };
        self.tell(msg, None);
    }

    pub(in crate::desk) fn apply_ai_title_suggestion(&mut self, chat_id: &str) {
        let suggested = self.chats.get(chat_id).map(|c| {
            let book = c.book.borrow();
            suggest_session_title(&book.journal, self.chinese)
        });
        if let Some(title) = suggested {
            self.rename_chat(chat_id, &title);
            self.chat_names.insert(chat_id.to_owned(), title.clone());
            if let Some(g) = self.global_chats.get_mut(chat_id) {
                g.title = title.clone();
            }
            let msg = if self.chinese {
                format!("已重命名为「{title}」")
            } else {
                format!("Renamed to “{title}”")
            };
            self.tell(msg, None);
        }
    }

    /// Keyboard navigation (`1`–`4`, `←`/`→`, `Esc`) while the Conversation Overview popover is open.
    pub(in crate::desk) fn take_overview_key(&mut self, chord: &Chord) -> bool {
        if !chord.is_plain() || self.is_covered() {
            return false;
        }
        let Some(cid) = self.current_chat() else {
            return false;
        };
        let Some(chat) = self.chats.get_mut(&cid) else {
            return false;
        };
        if !chat.overview_open {
            return false;
        }
        match chord.key.as_str() {
            "Escape" => {
                chat.overview_open = false;
                true
            }
            "1" => {
                chat.overview_tab = OverviewTab::Turns;
                true
            }
            "2" => {
                chat.overview_tab = OverviewTab::Products;
                true
            }
            "3" => {
                chat.overview_tab = OverviewTab::Sources;
                true
            }
            "4" => {
                chat.overview_tab = OverviewTab::Comments;
                true
            }
            "ArrowRight" => {
                let idx = OverviewTab::ALL
                    .iter()
                    .position(|t| *t == chat.overview_tab)
                    .unwrap_or(0);
                chat.overview_tab = OverviewTab::ALL[(idx + 1) % OverviewTab::ALL.len()];
                true
            }
            "ArrowLeft" => {
                let idx = OverviewTab::ALL
                    .iter()
                    .position(|t| *t == chat.overview_tab)
                    .unwrap_or(0);
                chat.overview_tab =
                    OverviewTab::ALL[(idx + OverviewTab::ALL.len() - 1) % OverviewTab::ALL.len()];
                true
            }
            _ => false,
        }
    }

    pub(in crate::desk) fn edit_session_launch_args(&mut self, chat_id: &str) {
        let current = self
            .chats
            .get(chat_id)
            .and_then(|c| c.options["current"]["launchArgs"].as_str())
            .unwrap_or_default()
            .to_owned();
        let cid = chat_id.to_owned();
        let title = self
            .say("自定义本会话终端启动参数", "Custom Session Launch Args")
            .to_owned();
        let placeholder = self
            .say(
                "例如：--verbose --max-turns 20",
                "e.g. --verbose --max-turns 20",
            )
            .to_owned();
        let confirm = self.say("保存参数", "Save Args").to_owned();
        let mut dialog = Dialog::new(&title, &confirm, move |desk, args| {
            desk.set_chat_option(&cid, "launchArgs", args.trim());
            desk.dialog = None;
            let msg = desk
                .say(
                    "已保存本会话启动参数（下次重启/终端继续时生效）",
                    "Saved session launch args",
                )
                .to_owned();
            desk.tell(msg, None);
        });
        dialog.field = Some((current, placeholder));
        self.dialog = Some(dialog);
    }

    pub(in crate::desk) fn deep_delete_chat(&mut self, chat_id: &str) {
        let cid = chat_id.to_owned();
        let title = self
            .say(
                "彻底删除会话（含原生记录）",
                "Deep Delete Session (incl. Native .jsonl)",
            )
            .to_owned();
        let detail = self
            .say(
                "将同时删除咕咕嘎嘎会话日志与本机 Claude/Codex 对应的原生 .jsonl 历史记录，此操作不可撤销。",
                "This deletes both the GuguGaga session log and matching local native .jsonl transcript. This cannot be undone.",
            )
            .to_owned();
        let ok = self.say("彻底删除", "Deep Delete").to_owned();
        let mut dialog = Dialog::new(&title, &ok, move |desk, _| {
            desk.dialog = None;
            let cid_done = cid.clone();
            desk.client.call(
                "agentSession.delete",
                json!({ "sessionId": cid, "purgeNative": true }),
                move |desk, res| match res {
                    Ok(_) => {
                        let was_active = desk.active_chat.as_deref() == Some(cid_done.as_str());
                        desk.forget_chat(&cid_done);
                        desk.forget_draft(&cid_done);
                        desk.global_chats.remove(&cid_done);
                        desk.chat_names.remove(&cid_done);
                        desk.chat_of.remove(&cid_done);
                        if was_active {
                            desk.active_chat =
                                desk.listed_global_chats().first().map(|g| g.id.clone());
                            if desk.active_chat.is_none() && desk.mode == crate::desk::Mode::Chat {
                                desk.new_global_chat();
                            }
                        }
                        let msg = desk
                            .say("已彻底删除会话及原生记录", "Session and native log purged")
                            .to_owned();
                        desk.tell(msg, None);
                    }
                    Err(err) => desk.complain(err),
                },
            );
        });
        dialog.detail = detail;
        dialog.destructive = true;
        self.dialog = Some(dialog);
    }

    /// Extra items added to the session `…` menu (AI rename, Copy Resume Command, Launch Args, Export, Distribute, Deep Delete).
    pub(super) fn session_header_extra_menu_items(&self, chat_id: &str) -> Vec<Item> {
        let (c1, c2, c4, c5, c6, c7) = (
            chat_id.to_owned(),
            chat_id.to_owned(),
            chat_id.to_owned(),
            chat_id.to_owned(),
            chat_id.to_owned(),
            chat_id.to_owned(),
        );
        vec![
            item(
                self.say("智能命名建议", "Suggest Session Name"),
                move |desk| desk.apply_ai_title_suggestion(&c1),
            )
            .symbol("sparkles")
            .into(),
            item(
                self.say("复制原生恢复命令", "Copy Native Resume Command"),
                move |desk| desk.copy_chat_resume_command(&c2),
            )
            .symbol("terminal")
            .into(),
            item(
                self.say("自定义终端启动参数…", "Custom Terminal Launch Args…"),
                move |desk| desk.edit_session_launch_args(&c6),
            )
            .symbol("slider.horizontal.3")
            .into(),
            Item::Line,
            item(
                self.say("导出对话 (HTML / MD / JSON / ZIP)…", "Export Conversation…"),
                move |desk| desk.open_export_modal(&c4, None),
            )
            .symbol("square.and.arrow.up")
            .into(),
            item(
                self.say(
                    "多平台分发 (小红书 / 公众号 / 知乎 / X)…",
                    "Distribute to Platforms…",
                ),
                move |desk| desk.open_distribute_for_chat(&c5),
            )
            .symbol("paperplane")
            .into(),
            Item::Line,
            item(
                self.say(
                    "彻底删除会话（含原生 .jsonl）…",
                    "Deep Delete (incl. Native .jsonl)…",
                ),
                move |desk| desk.deep_delete_chat(&c7),
            )
            .symbol("trash")
            .into(),
        ]
    }

    /// Single unified Session Usage + 4-Facet Overview pill rendered in the session header.
    pub(super) fn session_overview_pills(&self, chat: &Chat) -> Vec<Element> {
        if chat.is_empty() {
            return Vec::new();
        }
        let theme = &self.theme;
        let stats = compute_session_stats(chat);
        let active = chat.overview_open;
        let turns = if self.chinese {
            format!("{} 轮", stats.turn_count)
        } else if stats.turn_count == 1 {
            "1 turn".to_owned()
        } else {
            format!("{} turns", stats.turn_count)
        };
        let label = if stats.turn_count > 0 {
            let mut s = turns.clone();
            if stats.total_tokens > 0 {
                s.push_str(&format!(" · {}", format_tokens(stats.total_tokens)));
            }
            s
        } else {
            self.say("概览", "Overview").to_owned()
        };
        let tip = if stats.total_tokens > 0 {
            if self.chinese {
                format!(
                    "打开对话概览 · {} 轮 · 约 {} tokens（~${:.2}）· 修改 {} 个文件",
                    stats.turn_count,
                    format_tokens(stats.total_tokens),
                    stats.est_usd,
                    stats.files_changed
                )
            } else {
                let files = if stats.files_changed == 1 {
                    "1 file".to_owned()
                } else {
                    format!("{} files", stats.files_changed)
                };
                format!(
                    "Open overview · {turns} · {} tokens (~${:.2}) · {files} changed",
                    format_tokens(stats.total_tokens),
                    stats.est_usd
                )
            }
        } else {
            self.say(
                "打开对话概览（轮次、产物与变更、来源、评论）",
                "Open overview (turns, deliverables, sources and comments)",
            )
            .to_owned()
        };
        let cid_ov = chat.id.clone();
        vec![row([
            icon(
                "rectangle.3.group",
                11.0,
                if active {
                    theme.primary
                } else {
                    theme.muted_foreground
                },
            ),
            words(
                label,
                11.0,
                if active {
                    theme.primary
                } else {
                    theme.foreground
                },
            )
            .mono()
            .medium(),
        ])
        .name("chat overview toggle")
        .hint(tip)
        .gap(5.0)
        .height(22.0)
        .pad_x(8.0)
        .radius(6.0)
        .background(if active {
            theme.primary.alpha(0.16)
        } else {
            theme.muted.alpha(0.45)
        })
        .hover(theme.accent.alpha(0.75))
        .on_click(on(move |desk| desk.toggle_chat_overview(&cid_ov)))]
    }

    /// Floating 4-Facet `对话概览` Popover card anchored at the top-right of the active chat.
    pub(super) fn chat_overview_popover(
        &self,
        chat: &Chat,
        across: f64,
        high: f64,
    ) -> Option<Element> {
        if !chat.overview_open {
            return None;
        }
        let theme = &self.theme;
        let stats = compute_session_stats(chat);
        let tab = chat.overview_tab;
        let cid_close = chat.id.clone();

        let outcome = stats.outcome();
        let outcome_color = match outcome {
            SessionOutcome::Implemented => theme.success,
            SessionOutcome::Planned => theme.info,
            SessionOutcome::Blocked => theme.destructive,
            SessionOutcome::Partial => theme.warning,
            _ => theme.primary,
        };
        let header = row([
            icon("rectangle.3.group", 13.0, theme.primary),
            words(
                self.say("对话概览", "Conversation Overview"),
                13.0,
                theme.foreground,
            )
            .semibold(),
            row([words(outcome.label(self.chinese), 10.0, outcome_color).semibold()])
                .height(17.0)
                .pad_x(6.0)
                .radius(5.0)
                .background(outcome_color.alpha(0.14)),
            space(),
            symbol(
                theme,
                "xmark",
                self.say("关闭概览 (Esc)", "Close overview (Esc)"),
                on(move |desk| desk.toggle_chat_overview(&cid_close)),
            )
            .size(22.0, 22.0),
        ])
        .gap(4.0)
        .pad(8.0, 10.0, 6.0, 12.0);

        // 4-facet tab strip with live badge counts.
        let tab_counts = [
            stats.turn_count,
            stats.deliverables_count + stats.files_changed,
            stats.sources_count,
            stats.comments_count,
        ];
        let tabs_ui: Vec<Element> = OverviewTab::ALL
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let active = *t == tab;
                let count = tab_counts[i];
                let lbl = if count > 0 {
                    format!("{} ({count})", t.label(self.chinese))
                } else {
                    t.label(self.chinese).to_owned()
                };
                let cid_t = chat.id.clone();
                let next_t = *t;
                row([words(
                    lbl,
                    11.5,
                    if active {
                        theme.primary_foreground
                    } else {
                        theme.muted_foreground
                    },
                )
                .medium()])
                .name(format!("overview tab {:?}", t))
                .height(24.0)
                .pad_x(8.0)
                .radius(6.0)
                .background(if active {
                    theme.primary
                } else {
                    theme.muted.alpha(0.5)
                })
                .hover(if active { theme.primary } else { theme.accent })
                .on_click(on(move |desk| {
                    if let Some(c) = desk.chats.get_mut(&cid_t) {
                        c.overview_tab = next_t;
                    }
                }))
            })
            .collect();

        let book = chat.book.borrow();
        let cur_now = now();
        let mut body_rows: Vec<Element> = Vec::new();
        match tab {
            OverviewTab::Turns => {
                let mut turn_num = 0usize;
                for (idx, item) in book.journal.items.iter().enumerate() {
                    let Body::Turn(turn) = &item.body else {
                        continue;
                    };
                    turn_num += 1;
                    let prompt = turn
                        .user_item_id
                        .as_deref()
                        .and_then(|uid| book.journal.get(uid))
                        .and_then(|u| match &u.body {
                            Body::Said { text, .. } => Some(
                                text.lines()
                                    .next()
                                    .unwrap_or_default()
                                    .chars()
                                    .take(56)
                                    .collect::<String>(),
                            ),
                            _ => None,
                        })
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| {
                            if self.chinese {
                                format!("第 {turn_num} 轮")
                            } else {
                                format!("Turn {turn_num}")
                            }
                        });
                    let jump_target = turn.user_item_id.clone().unwrap_or_else(|| item.id.clone());
                    let cid_go = chat.id.clone();
                    let dur = if turn.running {
                        self.say("进行中…", "Running…").to_owned()
                    } else {
                        duration(self.chinese, turn.took.max(1000))
                    };
                    let mut meta = vec![words(dur, 10.5, theme.muted_foreground)];
                    if let Some(tok) = turn.context_used {
                        meta.push(words(format_tokens(tok), 10.5, theme.muted_foreground).mono());
                    }
                    if turn.started > 0 {
                        meta.push(words(
                            moment(self.chinese, turn.started, cur_now),
                            10.5,
                            theme.muted_foreground,
                        ));
                    }
                    let _ = idx;
                    body_rows.push(
                        row([
                            row([words(format!("#{turn_num}"), 10.5, theme.primary)
                                .mono()
                                .semibold()])
                            .height(18.0)
                            .pad_x(5.0)
                            .radius(4.0)
                            .background(theme.primary.alpha(0.12)),
                            column([
                                words(prompt, 12.0, theme.foreground).medium().shrink(),
                                row(meta).gap(8.0),
                            ])
                            .gap(2.0)
                            .grow(),
                            icon("arrow.right", 10.0, theme.muted_foreground),
                        ])
                        .gap(8.0)
                        .pad(6.0, 8.0, 6.0, 8.0)
                        .radius(7.0)
                        .hover(theme.accent.alpha(0.6))
                        .on_click(on(move |desk| {
                            desk.scroll_message_to_top(&cid_go, &jump_target);
                            desk.toggle_chat_overview(&cid_go);
                        })),
                    );
                }
                if body_rows.is_empty() {
                    body_rows.push(
                        words(
                            self.say("还没有对话轮次", "No turns yet"),
                            12.0,
                            theme.muted_foreground,
                        )
                        .pad(12.0, 8.0, 12.0, 8.0),
                    );
                }
            }
            OverviewTab::Products => {
                let mut doc_deliverables: Vec<Deliverable> = Vec::new();
                let mut media_deliverables: Vec<Deliverable> = Vec::new();
                let mut seen_d: HashSet<String> = HashSet::new();
                // Per-file chronological edit history: path -> Vec<(turn_no, add, rem, diff_snippet)>
                let mut file_edits: HashMap<String, Vec<(usize, usize, usize, String)>> =
                    HashMap::new();
                let mut cur_turn_no = 0usize;
                let mut cur_turn_has_cp = false;
                for (idx, item) in book.journal.items.iter().enumerate() {
                    if let Body::Turn(t) = &item.body {
                        cur_turn_no += 1;
                        for d in extract_turn_deliverables(&book.journal, idx) {
                            if seen_d.insert(d.path.clone()) {
                                match d.kind {
                                    DeliverableKind::Media => media_deliverables.push(d),
                                    _ => doc_deliverables.push(d),
                                }
                            }
                        }
                        cur_turn_has_cp =
                            t.checkpoint.as_ref().is_some_and(|cp| !cp.files.is_empty());
                        if let Some(cp) = &t.checkpoint {
                            for f in &cp.files {
                                file_edits.entry(f.path.clone()).or_default().push((
                                    cur_turn_no,
                                    f.added,
                                    f.removed,
                                    f.lines.lines().take(6).collect::<Vec<_>>().join("\n"),
                                ));
                            }
                        }
                    } else if let Body::Tool(tool) = &item.body {
                        if !cur_turn_has_cp {
                            for ch in tools::changes(tool) {
                                file_edits.entry(ch.path).or_default().push((
                                    cur_turn_no.max(1),
                                    ch.added,
                                    ch.removed,
                                    ch.lines.lines().take(6).collect::<Vec<_>>().join("\n"),
                                ));
                            }
                        }
                    }
                }
                if !doc_deliverables.is_empty() {
                    body_rows.push(
                        words(
                            self.say("交付的文档", "Delivered Documents"),
                            11.0,
                            theme.muted_foreground,
                        )
                        .semibold()
                        .pad(2.0, 6.0, 2.0, 6.0),
                    );
                    for d in doc_deliverables {
                        let (cid_o, p_o) = (chat.id.clone(), d.path.clone());
                        body_rows.push(
                            row([
                                icon(d.kind.icon(), 12.5, theme.primary),
                                words(&d.name, 12.0, theme.foreground).medium().grow(),
                                words(d.kind.label(self.chinese), 10.5, theme.muted_foreground),
                            ])
                            .hint(d.path.clone())
                            .gap(6.0)
                            .pad(5.0, 8.0, 5.0, 8.0)
                            .radius(7.0)
                            .hover(theme.accent.alpha(0.6))
                            .on_click(on(move |desk| desk.follow_link(&cid_o, &p_o))),
                        );
                    }
                }
                if !media_deliverables.is_empty() {
                    body_rows.push(
                        words(
                            self.say("交付的图片和视频", "Delivered Images & Media"),
                            11.0,
                            theme.muted_foreground,
                        )
                        .semibold()
                        .pad(6.0, 6.0, 2.0, 6.0),
                    );
                    for d in media_deliverables {
                        let (cid_o, p_o) = (chat.id.clone(), d.path.clone());
                        body_rows.push(
                            row([
                                icon(d.kind.icon(), 12.5, theme.info),
                                words(&d.name, 12.0, theme.foreground).medium().grow(),
                                words(d.kind.label(self.chinese), 10.5, theme.muted_foreground),
                            ])
                            .hint(d.path.clone())
                            .gap(6.0)
                            .pad(5.0, 8.0, 5.0, 8.0)
                            .radius(7.0)
                            .hover(theme.accent.alpha(0.6))
                            .on_click(on(move |desk| desk.follow_link(&cid_o, &p_o))),
                        );
                    }
                }
                if !file_edits.is_empty() {
                    body_rows.push(
                        words(
                            self.say("过程文件与编辑历史", "Process Files & Edit History"),
                            11.0,
                            theme.muted_foreground,
                        )
                        .semibold()
                        .pad(6.0, 6.0, 2.0, 6.0),
                    );
                    type FileEditEntry = (usize, usize, usize, String);
                    let mut sorted: Vec<(String, Vec<FileEditEntry>)> =
                        file_edits.into_iter().collect();
                    sorted.sort_by(|a, b| a.0.cmp(&b.0));
                    for (path, edits) in sorted {
                        let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
                        let total_add: usize = edits.iter().map(|e| e.1).sum();
                        let total_rem: usize = edits.iter().map(|e| e.2).sum();
                        let edit_cnt = edits.len();
                        let expanded = chat.expanded_overview_files.contains(&path);
                        let (cid_o, p_o) = (chat.id.clone(), path.clone());
                        let (cid_ex, p_ex) = (chat.id.clone(), path.clone());
                        let mut r = vec![
                            icon(
                                if expanded {
                                    "chevron.down"
                                } else {
                                    "chevron.right"
                                },
                                9.0,
                                theme.muted_foreground,
                            ),
                            self.icons.file(theme, &path, 12.5),
                            words(name, 12.0, theme.foreground).grow(),
                            words(
                                if self.chinese {
                                    format!("{edit_cnt} 次编辑")
                                } else {
                                    format!("{edit_cnt} edits")
                                },
                                10.0,
                                theme.muted_foreground,
                            ),
                        ];
                        if total_add > 0 {
                            r.push(words(format!("+{total_add}"), 10.5, theme.git_added).mono());
                        }
                        if total_rem > 0 {
                            r.push(words(format!("-{total_rem}"), 10.5, theme.git_deleted).mono());
                        }
                        r.push(
                            symbol(
                                theme,
                                "arrow.up.right",
                                self.say("打开文件", "Open file"),
                                on(move |desk| desk.follow_link(&cid_o, &p_o)),
                            )
                            .size(18.0, 18.0),
                        );
                        body_rows.push(
                            row(r)
                                .hint(path.clone())
                                .gap(5.0)
                                .pad(5.0, 6.0, 5.0, 6.0)
                                .radius(7.0)
                                .hover(theme.accent.alpha(0.6))
                                .on_click(on(move |desk| {
                                    if let Some(c) = desk.chats.get_mut(&cid_ex) {
                                        if !c.expanded_overview_files.remove(&p_ex) {
                                            c.expanded_overview_files.insert(p_ex.clone());
                                        }
                                    }
                                })),
                        );
                        if expanded {
                            let mut hist = Vec::new();
                            for (tno, add, rem, snip) in edits {
                                let mut hrow = vec![words(
                                    if self.chinese {
                                        format!("第 {tno} 轮")
                                    } else {
                                        format!("Turn {tno}")
                                    },
                                    10.5,
                                    theme.primary,
                                )
                                .mono()
                                .medium()];
                                if add > 0 {
                                    hrow.push(
                                        words(format!("+{add}"), 10.0, theme.git_added).mono(),
                                    );
                                }
                                if rem > 0 {
                                    hrow.push(
                                        words(format!("-{rem}"), 10.0, theme.git_deleted).mono(),
                                    );
                                }
                                hist.push(row(hrow).gap(6.0));
                                if !snip.trim().is_empty() {
                                    hist.push(
                                        words(snip, 10.0, theme.muted_foreground).mono().lines(4),
                                    );
                                }
                            }
                            body_rows.push(
                                column(hist)
                                    .gap(3.0)
                                    .pad(5.0, 8.0, 6.0, 22.0)
                                    .radius(6.0)
                                    .background(theme.muted.alpha(0.35)),
                            );
                        }
                    }
                }
                if body_rows.is_empty() {
                    body_rows.push(
                        words(
                            self.say(
                                "本会话尚未生成文件或代码改动",
                                "No deliverables or edits yet",
                            ),
                            12.0,
                            theme.muted_foreground,
                        )
                        .pad(12.0, 8.0, 12.0, 8.0),
                    );
                }
            }
            OverviewTab::Sources => {
                let answers: Vec<usize> = book
                    .journal
                    .items
                    .iter()
                    .enumerate()
                    .filter_map(|(i, it)| {
                        matches!(
                            it.body,
                            Body::Said {
                                role: Role::Agent,
                                ..
                            }
                        )
                        .then_some(i)
                    })
                    .collect();
                let sources = extract_turn_sources(&book.journal, &answers);
                if !sources.is_empty() {
                    let all_joined = sources.join("\n");
                    body_rows.push(
                        row([
                            words(
                                if self.chinese {
                                    format!("共 {} 条引用来源", sources.len())
                                } else {
                                    format!("{} referenced sources", sources.len())
                                },
                                11.0,
                                theme.muted_foreground,
                            )
                            .grow(),
                            button(
                                theme,
                                self.say("复制全部链接", "Copy All Links"),
                                Kind::Secondary,
                                on(move |desk| {
                                    gugugaga_kit::clipboard::write(&all_joined);
                                    let msg = desk
                                        .say("已复制全部来源链接", "Copied all source links")
                                        .to_owned();
                                    desk.tell(msg, None);
                                }),
                            )
                            .height(21.0),
                        ])
                        .gap(6.0)
                        .pad(2.0, 6.0, 4.0, 6.0),
                    );
                }
                for url in sources {
                    let (cid_u, u_open) = (chat.id.clone(), url.clone());
                    body_rows.push(
                        row([
                            icon("globe", 12.0, theme.info),
                            words(&url, 11.5, theme.foreground).shrink().grow(),
                            icon("arrow.up.right", 10.0, theme.muted_foreground),
                        ])
                        .hint(url.clone())
                        .gap(6.0)
                        .pad(5.0, 8.0, 5.0, 8.0)
                        .radius(7.0)
                        .hover(theme.accent.alpha(0.6))
                        .on_click(on(move |desk| desk.follow_link(&cid_u, &u_open))),
                    );
                }
                if body_rows.is_empty() {
                    body_rows.push(
                        words(
                            self.say(
                                "本会话尚未引用外部链接或来源",
                                "No external sources referenced yet",
                            ),
                            12.0,
                            theme.muted_foreground,
                        )
                        .pad(12.0, 8.0, 12.0, 8.0),
                    );
                }
            }
            OverviewTab::Comments => {
                let mut all_comments: Vec<(String, TurnComment)> = Vec::new();
                for (tid, list) in &chat.turn_comments {
                    for c in list {
                        all_comments.push((tid.clone(), c.clone()));
                    }
                }
                all_comments.sort_by_key(|(_, c)| c.at);
                for (tid, c) in all_comments {
                    let (cid_go, tid_go) = (chat.id.clone(), tid.clone());
                    body_rows.push(
                        row([
                            icon(
                                if c.resolved {
                                    "checkmark.circle.fill"
                                } else {
                                    "text.bubble.fill"
                                },
                                12.0,
                                if c.resolved {
                                    theme.success
                                } else {
                                    theme.primary
                                },
                            ),
                            words(&c.text, 12.0, theme.foreground).lines(2).grow(),
                            words(
                                moment(self.chinese, c.at, cur_now),
                                10.5,
                                theme.muted_foreground,
                            ),
                        ])
                        .gap(6.0)
                        .pad(6.0, 8.0, 6.0, 8.0)
                        .radius(7.0)
                        .hover(theme.accent.alpha(0.6))
                        .on_click(on(move |desk| {
                            desk.scroll_message_to_top(&cid_go, &tid_go);
                            desk.toggle_turn_comments(&cid_go, &tid_go);
                            desk.toggle_chat_overview(&cid_go);
                        })),
                    );
                }
                if body_rows.is_empty() {
                    body_rows.push(
                        words(
                            self.say(
                                "还没有评论。打开回复下方的“更多回复操作”即可添加。",
                                "No comments yet. Choose Add Comment from the menu below a reply.",
                            ),
                            12.0,
                            theme.muted_foreground,
                        )
                        .lines(2)
                        .pad(12.0, 8.0, 12.0, 8.0),
                    );
                }
            }
        }

        let panel = column([
            header,
            row(tabs_ui).gap(4.0).pad(0.0, 10.0, 8.0, 10.0).wrap(),
            line(theme.border),
            scroll([column(body_rows).gap(3.0).padding(6.0)])
                .up_to((high - 170.0).clamp(60.0, 340.0)),
        ])
        .name("chat overview popover")
        .key("chat overview popover")
        .fade_in()
        .width((across - 24.0).clamp(185.0, 380.0))
        .radius(14.0)
        .border(theme.border)
        .background(theme.popover)
        .shadow()
        .place(Some(38.0), Some(12.0), None, None);
        Some(panel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_native_resume_commands_for_all_agents() {
        assert_eq!(
            resume_command_for("claude", Some("sess-1"), "c1"),
            "claude --resume sess-1"
        );
        assert_eq!(resume_command_for("codex", None, "c2"), "codex resume c2");
        assert_eq!(
            resume_command_for("opencode", Some("oc-9"), "c3"),
            "opencode --session oc-9"
        );
    }
}
