//! Batch 2 Stage Chrome, Top-Center Turn Island (`灵动岛`), Classic/Glide Layout Mode,
//! Customizable Titlebar Dock Tools, Adaptive Narrow-Window Auto-Fold, and Greeting Starter Home.

use gugugaga_kit::element::*;
use gugugaga_kit::menu::Item;
use gugugaga_kit::theme::Rgba;
use serde_json::{json, Value};
use std::collections::HashSet;

use super::agents;
use super::chat::journal::Body;
use super::chat::page::duration;
use super::model::{Room, Split};
use super::parts::*;
use super::Desk;
use crate::backend::{local_time, now};

/// Window content width below which multi-group split panes automatically fold into unified tabs.
pub const NARROW_FOLD_WIDTH: f64 = 760.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LayoutMode {
    #[default]
    Classic,
    Glide,
}

impl LayoutMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Classic => "classic",
            Self::Glide => "glide",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "glide" => Self::Glide,
            _ => Self::Classic,
        }
    }
}

/// Customizable quick-access dock tools shown in the titlebar / tab strip (right-click to toggle).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DockTools {
    pub changes: bool,
    pub files: bool,
    pub deliverables: bool,
    pub split: bool,
    pub browser: bool,
}

impl Default for DockTools {
    fn default() -> Self {
        Self {
            changes: true,
            files: true,
            deliverables: true,
            split: true,
            browser: true,
        }
    }
}

impl DockTools {
    pub fn read(v: &Value) -> Self {
        let mut d = Self::default();
        if let Some(b) = v["changes"].as_bool() {
            d.changes = b;
        }
        if let Some(b) = v["files"].as_bool() {
            d.files = b;
        }
        if let Some(b) = v["deliverables"].as_bool() {
            d.deliverables = b;
        }
        if let Some(b) = v["split"].as_bool() {
            d.split = b;
        }
        if let Some(b) = v["browser"].as_bool() {
            d.browser = b;
        }
        d
    }

    pub fn write(&self) -> Value {
        json!({
            "changes": self.changes,
            "files": self.files,
            "deliverables": self.deliverables,
            "split": self.split,
            "browser": self.browser,
        })
    }

    pub fn secondary_count(&self) -> usize {
        [self.split, self.browser]
            .into_iter()
            .filter(|b| *b)
            .count()
    }
}

#[derive(Default)]
pub struct StageState {
    pub layout: LayoutMode,
    pub dock: DockTools,
    pub dock_more_open: bool,
    pub island_open: bool,
    pub island_hidden: bool,
    /// Per-chat quick-reply draft text typed directly inside the Turn Island.
    pub island_reply_drafts: std::collections::HashMap<String, String>,
    /// Dismissed auto-peek ask IDs so the user can close an auto-peek without answering yet.
    pub dismissed_peeks: HashSet<String>,
    /// When `Some(group_id)`, that split group temporarily maximizes to occupy the full room.
    pub maximized_group: Option<String>,
    /// User explicitly clicked "Restore Side-by-Side" while window is narrow.
    pub force_unfolded: bool,
    /// Active group shown when narrow auto-fold collapses multiple groups into one strip.
    pub folded_active_group: Option<String>,
}

impl StageState {
    pub fn restore(&mut self, ui: &Value) {
        let own = &ui["desk"]["stage"];
        if let Some(l) = own["layout"].as_str() {
            self.layout = LayoutMode::from_str(l);
        }
        if own["dock"].is_object() {
            self.dock = DockTools::read(&own["dock"]);
        }
        if let Some(h) = own["islandHidden"].as_bool() {
            self.island_hidden = h;
        }
    }

    pub fn write(&self) -> Value {
        json!({
            "layout": self.layout.as_str(),
            "dock": self.dock.write(),
            "islandHidden": self.island_hidden,
        })
    }
}

/// One live turn item surfaced inside the Top-Center Turn Island (`灵动岛`).
#[derive(Clone, Debug)]
pub struct IslandTurn {
    pub chat_id: String,
    pub agent: String,
    pub title: String,
    pub status: IslandStatus,
    pub detail: String,
    pub started_at: u64,
    pub waiting_ask_id: Option<String>,
    pub ask_options: Vec<(String, String, bool)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IslandStatus {
    Waiting,
    Running,
    Queued,
    Failed,
    Done,
}

impl IslandStatus {
    pub fn priority(self) -> u8 {
        match self {
            Self::Waiting => 0,
            Self::Failed => 1,
            Self::Running => 2,
            Self::Queued => 3,
            Self::Done => 4,
        }
    }
}

/// Returns a time-of-day greeting matching the user's local clock.
pub fn time_greeting(now_ms: u64, chinese: bool) -> &'static str {
    let hour = local_time(now_ms).tm_hour;
    match (hour, chinese) {
        (5..=11, true) => "早上好，今天想推进什么？",
        (5..=11, false) => "Good morning — what shall we build?",
        (12..=13, true) => "中午好，有什么需要帮忙？",
        (12..=13, false) => "Good afternoon — ready when you are.",
        (14..=17, true) => "下午好，继续手头的工作吧",
        (14..=17, false) => "Good afternoon — what are we working on?",
        (18..=22, true) => "晚上好，有什么可以帮你的？",
        (18..=22, false) => "Good evening — how can I help?",
        (_, true) => "夜深了，需要一起排查点什么？",
        (_, false) => "Working late — how can I help?",
    }
}

/// Starter quick-action prompt templates shown on the Greeting Starter Home.
pub fn starter_templates(chinese: bool) -> Vec<(&'static str, &'static str, &'static str)> {
    if chinese {
        vec![
            (
                "doc.text.magnifyingglass",
                "审查当前改动",
                "请帮我审查当前工作区的未提交代码改动，指出潜在 Bug、边界问题和性能隐患。",
            ),
            (
                "wrench.and.screwdriver",
                "排查报错日志",
                "我遇到了一个问题/报错，请帮我定位根因并给出最小可验证的修复方案：",
            ),
            (
                "map",
                "规划架构方案",
                "请先进入分析与规划，帮我拆解这个需求的实现步骤、关键风险与验证清单：",
            ),
            (
                "checkmark.seal",
                "补充单元测试",
                "请检查最近改动的核心模块，补齐关键路径与边界条件的单元测试并跑通验证。",
            ),
        ]
    } else {
        vec![
            (
                "doc.text.magnifyingglass",
                "Review Changes",
                "Review my current uncommitted workspace changes for bugs, edge cases, and risks.",
            ),
            (
                "wrench.and.screwdriver",
                "Debug an Error",
                "Help me diagnose the root cause of this error and propose a minimal verified fix: ",
            ),
            (
                "map",
                "Plan Architecture",
                "Let's plan the implementation steps, trade-offs, and verification checklist for: ",
            ),
            (
                "checkmark.seal",
                "Write Unit Tests",
                "Inspect the recently modified modules and add focused unit tests covering edge cases.",
            ),
        ]
    }
}

impl Desk {
    pub(super) fn toggle_turn_island(&mut self) {
        self.stage.island_open = !self.stage.island_open;
    }

    pub(super) fn toggle_maximize_group(&mut self, group_id: &str) {
        if self.stage.maximized_group.as_deref() == Some(group_id) {
            self.stage.maximized_group = None;
        } else {
            self.stage.maximized_group = Some(group_id.to_owned());
        }
    }

    /// Swaps the first two split groups atomically in the current workspace layout tree.
    pub(super) fn swap_split_groups(&mut self) {
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        let Some(room) = self.rooms.get(&workspace) else {
            return;
        };
        if room.groups.len() < 2 {
            return;
        }
        let g1 = room.groups[0].0.clone();
        let g2 = room.groups[1].0.clone();
        self.command(json!({
            "type": "swapGroups",
            "workspace": workspace,
            "firstGroupId": g1,
            "secondGroupId": g2,
        }));
        let msg = self.say("已互换左右分屏", "Swapped split panes").to_owned();
        self.tell(msg, None);
    }

    /// Creates a new split group to the right (moving the active tab when >1 tab exists in the
    /// source group, or opening an empty group beside it so it works for chats/docs/browsers too).
    pub(super) fn split_right_group(&mut self, group_id: Option<&str>) {
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        let Some(room) = self.rooms.get(&workspace) else {
            return;
        };
        let beside = group_id
            .map(ToOwned::to_owned)
            .or_else(|| self.current_group(&workspace))
            .or_else(|| room.groups.first().map(|g| g.0.clone()));
        let Some(beside) = beside else {
            return;
        };
        if room.tabs_of(&beside).len() > 1 {
            if let Some(tab) = self.tab_in(room, &workspace, &beside) {
                let tid = tab.id.clone();
                self.command(json!({
                    "type": "splitGroup",
                    "workspace": workspace,
                    "tabId": tid,
                    "besideGroupId": beside,
                    "direction": "right",
                }));
                return;
            }
        }
        let new_gid = crate::backend::new_id();
        self.command(json!({
            "type": "createEmptyGroup",
            "workspace": workspace,
            "groupId": new_gid,
            "split": {
                "besideGroupId": beside,
                "direction": "right",
            },
        }));
    }

    /// Counts `(total_tabs, running_or_waiting_count)` inside a workspace tab group.
    pub(super) fn group_live_counts(&self, room: &Room, group: &str) -> (usize, usize) {
        let ids = room.tabs_of(group);
        let mut active = 0usize;
        for id in ids {
            let Some(tab) = room.tabs.get(id) else {
                continue;
            };
            if tab.kind == "agent-session" {
                if self
                    .chats
                    .get(&tab.entity)
                    .is_some_and(|c| c.is_working() || !c.waiting_ids().is_empty())
                {
                    active += 1;
                }
            } else if tab.kind == "terminal"
                && self.agent_of(tab).is_some_and(|a| {
                    matches!(
                        a.work,
                        super::agents::Work::Working | super::agents::Work::Waiting
                    )
                })
            {
                active += 1;
            }
        }
        (ids.len(), active)
    }

    /// Right-click customization menu for Titlebar Dock Tools + Layout Mode.
    pub(super) fn dock_tools_menu(&self) -> Vec<Item> {
        let dock = &self.stage.dock;
        let is_glide = self.stage.layout == LayoutMode::Glide;
        let island_hidden = self.stage.island_hidden;
        vec![
            Item::Heading(self.say("界面布局模式", "Stage Layout Mode").into()),
            item(self.say("经典模式 (Classic)", "Classic Mode"), |desk| {
                desk.stage.layout = LayoutMode::Classic;
                desk.remember();
            })
            .symbol("rectangle.split.3x1")
            .checked(!is_glide)
            .into(),
            item(self.say("灵动模式 (Glide)", "Glide Mode"), |desk| {
                desk.stage.layout = LayoutMode::Glide;
                desk.remember();
            })
            .symbol("sparkles.rectangle.stack")
            .checked(is_glide)
            .into(),
            item(
                self.say("显示顶部灵动岛", "Show Top Turn Island"),
                |desk| {
                    desk.stage.island_hidden = !desk.stage.island_hidden;
                    if desk.stage.island_hidden {
                        desk.stage.island_open = false;
                    }
                    desk.remember();
                },
            )
            .symbol("capsule.inset.filled")
            .checked(!island_hidden)
            .into(),
            Item::Line,
            Item::Heading(
                self.say("自定义顶栏工具", "Customize Titlebar Tools")
                    .into(),
            ),
            item(
                self.say("变更面板按钮", "Changes Panel Button"),
                |desk| {
                    desk.stage.dock.changes = !desk.stage.dock.changes;
                    desk.remember();
                },
            )
            .symbol("plus.forwardslash.minus")
            .checked(dock.changes)
            .into(),
            item(self.say("文件树按钮", "Files Panel Button"), |desk| {
                desk.stage.dock.files = !desk.stage.dock.files;
                desk.remember();
            })
            .symbol("folder")
            .checked(dock.files)
            .into(),
            item(
                self.say("产物库按钮", "Deliverables Panel Button"),
                |desk| {
                    desk.stage.dock.deliverables = !desk.stage.dock.deliverables;
                    desk.remember();
                },
            )
            .symbol("tray.full")
            .checked(dock.deliverables)
            .into(),
            item(
                self.say("快速分屏按钮", "Quick Split Button"),
                |desk| {
                    desk.stage.dock.split = !desk.stage.dock.split;
                    desk.remember();
                },
            )
            .symbol("rectangle.split.2x1")
            .checked(dock.split)
            .into(),
            item(
                self.say("内置浏览器按钮", "Built-in Browser Button"),
                |desk| {
                    desk.stage.dock.browser = !desk.stage.dock.browser;
                    desk.remember();
                },
            )
            .symbol("globe")
            .checked(dock.browser)
            .into(),
            Item::Line,
            item(
                self.say("恢复默认工具栏", "Reset Default Toolbar"),
                |desk| {
                    desk.stage.dock = DockTools::default();
                    desk.stage.dock_more_open = false;
                    desk.remember();
                },
            )
            .symbol("arrow.counterclockwise")
            .into(),
        ]
    }

    /// Renders enabled customizable dock tool icon buttons for the tab strip / titlebar:
    /// side-panel shortcuts (`Changes`, `Files`, `Deliverables`) appear only when the right sidebar
    /// is hidden to avoid duplicating the right sidebar's own tab bar.
    pub(super) fn dock_tools_buttons(&self, group: &str) -> Vec<Element> {
        let theme = &self.theme;
        let dock = &self.stage.dock;
        let mut btns = Vec::new();
        let show_side_shortcuts = !self.side_is_open();
        let changes_n = self
            .effective_home()
            .map(|h| self.changes_count(&h))
            .unwrap_or(0);
        if show_side_shortcuts && dock.changes {
            let active = self.side_is_open() && self.side.page == super::side::Page::Changes;
            let mut ch = vec![icon(
                "plus.forwardslash.minus",
                12.5,
                if active {
                    theme.primary
                } else {
                    theme.muted_foreground
                },
            )];
            if changes_n > 0 {
                ch.push(
                    words(changes_n.to_string(), 10.0, theme.primary)
                        .mono()
                        .semibold(),
                );
            }
            btns.push(
                row(ch)
                    .name("dock changes")
                    .hint(self.say("改动", "Changes"))
                    .gap(3.0)
                    .justify(Align::Center)
                    .height(26.0)
                    .min_width(26.0)
                    .pad_x(if changes_n > 0 { 6.0 } else { 0.0 })
                    .radius(6.0)
                    .background_if(active, theme.primary.alpha(0.14))
                    .hover(theme.accent)
                    .on_click(on(|desk| {
                        desk.show_side_page(super::side::Page::Changes);
                    })),
            );
        }
        if show_side_shortcuts && dock.files {
            let active = self.side_is_open() && self.side.page == super::side::Page::Files;
            btns.push(
                row([icon(
                    "folder",
                    13.0,
                    if active {
                        theme.primary
                    } else {
                        theme.muted_foreground
                    },
                )])
                .name("dock files")
                .hint(self.say("文件", "Files"))
                .justify(Align::Center)
                .size(26.0, 26.0)
                .radius(6.0)
                .background_if(active, theme.primary.alpha(0.14))
                .hover(theme.accent)
                .on_click(on(|desk| {
                    desk.show_side_page(super::side::Page::Files);
                })),
            );
        }
        if show_side_shortcuts && dock.deliverables {
            let active = self.side_is_open() && self.side.page == super::side::Page::Delivered;
            btns.push(
                row([icon(
                    "tray.full",
                    12.5,
                    if active {
                        theme.primary
                    } else {
                        theme.muted_foreground
                    },
                )])
                .name("dock deliverables")
                .hint(self.say("产物库", "Deliverables"))
                .justify(Align::Center)
                .size(26.0, 26.0)
                .radius(6.0)
                .background_if(active, theme.primary.alpha(0.14))
                .hover(theme.accent)
                .on_click(on(|desk| {
                    desk.show_side_page(super::side::Page::Delivered);
                })),
            );
        }

        let sec_count = dock.secondary_count();
        if sec_count > 0 {
            if self.stage.dock_more_open {
                if dock.split {
                    let grp_split = group.to_owned();
                    btns.push(symbol(
                        theme,
                        "rectangle.split.2x1",
                        self.say("向右分屏", "Split Right"),
                        on(move |desk| desk.split_right_group(Some(&grp_split))),
                    ));
                }
                if dock.browser {
                    let grp = group.to_owned();
                    btns.push(symbol(
                        theme,
                        "globe",
                        self.say("打开项目文件夹", "Open Workspace Folder"),
                        on(move |desk| {
                            desk.focus_group(&grp);
                            if let Some(home) = desk.effective_home() {
                                desk.client.tell("shell:openPath", json!(home.folder));
                            }
                        }),
                    ));
                }
            }
            let tip = if self.stage.dock_more_open {
                self.say("收起更多工具", "Collapse extra tools").to_owned()
            } else if self.chinese {
                format!("展开更多工具 · {sec_count}（右键自定义）")
            } else {
                format!("Show {sec_count} more tools (right-click to customize)")
            };
            btns.push(
                row([icon(
                    if self.stage.dock_more_open {
                        "chevron.right"
                    } else {
                        "square.grid.2x2"
                    },
                    12.0,
                    theme.muted_foreground,
                )])
                .name("dock more tools")
                .hint(tip)
                .justify(Align::Center)
                .size(24.0, 26.0)
                .radius(6.0)
                .hover(theme.accent)
                .on_click(on(|desk| {
                    desk.stage.dock_more_open = !desk.stage.dock_more_open;
                }))
                .on_menu(menu(|desk| desk.dock_tools_menu())),
            );
        }
        btns
    }

    /// Collects all active, waiting, queued, and recently finished turns across chats for the Turn Island.
    pub(super) fn collect_island_turns(&self) -> Vec<IslandTurn> {
        let mut items: Vec<IslandTurn> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        for (cid, chat) in &self.chats {
            let waiting = chat.waiting_ids();
            let working = chat.is_working();
            let queued = chat.queued_count();
            let (last_failed, started_at, waiting_ask, ask_options, title_hint) = {
                let book = chat.book.borrow();
                let last_turn = book
                    .journal
                    .items
                    .iter()
                    .rev()
                    .find_map(|it| match &it.body {
                        Body::Turn(t) => Some(t),
                        _ => None,
                    });
                let failed = last_turn.is_some_and(|t| !t.running && t.outcome == "failure");
                if !failed && !working && waiting.is_empty() && queued == 0 {
                    continue;
                }
                let started = last_turn.map_or(0, |t| t.started);
                let first_ask = waiting.first().cloned();
                let mut opts: Vec<(String, String, bool)> = Vec::new();
                if let Some(ref aid) = first_ask {
                    if let Some(ask_item) = book.journal.get(aid) {
                        if let Body::Ask(ask) = &ask_item.body {
                            if ask["kind"] == "approval" {
                                for o in ask["options"].as_array().into_iter().flatten().take(3) {
                                    let oid = o["id"].as_str().unwrap_or_default().to_owned();
                                    let intent = o["intent"].as_str().unwrap_or_default();
                                    let label = match intent {
                                        "allow_once" => {
                                            self.say("仅本次允许", "Allow once").to_owned()
                                        }
                                        "allow_always" => {
                                            self.say("本会话允许", "Allow session").to_owned()
                                        }
                                        "reject_once" | "reject_always" => {
                                            self.say("拒绝", "Deny").to_owned()
                                        }
                                        _ => o["label"].as_str().unwrap_or(&oid).to_owned(),
                                    };
                                    let primary = matches!(intent, "allow_once" | "allow_always");
                                    if !oid.is_empty() {
                                        opts.push((oid, label, primary));
                                    }
                                }
                            }
                        }
                    }
                }
                let hint = book
                    .journal
                    .items
                    .iter()
                    .rev()
                    .find_map(|it| match &it.body {
                        Body::Said {
                            role: super::chat::journal::Role::User,
                            text,
                            ..
                        } if it.helper.is_none() && !text.is_empty() => Some(text),
                        _ => None,
                    })
                    .map(|txt| {
                        txt.lines()
                            .next()
                            .unwrap_or_default()
                            .chars()
                            .take(48)
                            .collect::<String>()
                    })
                    .unwrap_or_default();
                (failed, started, first_ask, opts, hint)
            };

            let status = if !waiting.is_empty() {
                IslandStatus::Waiting
            } else if working {
                IslandStatus::Running
            } else if queued > 0 {
                IslandStatus::Queued
            } else if last_failed {
                IslandStatus::Failed
            } else {
                continue;
            };
            seen.insert(cid.clone());
            let title = self
                .chat_names
                .get(cid)
                .filter(|s| !s.trim().is_empty())
                .cloned()
                .or_else(|| {
                    self.global_chats
                        .get(cid)
                        .map(|g| g.display_title(self.chinese))
                })
                .or_else(|| (!title_hint.is_empty()).then_some(title_hint))
                .unwrap_or_else(|| agents::name(&chat.agent));
            let detail = match status {
                IslandStatus::Waiting => self
                    .say("等你批准或回复", "Waiting for your reply")
                    .to_owned(),
                IslandStatus::Running => self.say("正在执行…", "Running…").to_owned(),
                IslandStatus::Queued => {
                    if self.chinese {
                        format!("{queued} 条排队中")
                    } else {
                        format!("{queued} queued")
                    }
                }
                IslandStatus::Failed => self.say("执行失败", "Failed").to_owned(),
                IslandStatus::Done => self.say("已完成", "Finished").to_owned(),
            };
            items.push(IslandTurn {
                chat_id: cid.clone(),
                agent: chat.agent.clone(),
                title,
                status,
                detail,
                started_at,
                waiting_ask_id: waiting_ask,
                ask_options,
            });
        }

        // Also include background global chats reported as working/waiting/done via status stream.
        for g in self.global_chats.values() {
            if seen.contains(&g.id) || !g.has_messages {
                continue;
            }
            let status = match g.status.as_deref() {
                Some("attention" | "waiting" | "approval" | "question") => IslandStatus::Waiting,
                Some("working" | "running") => IslandStatus::Running,
                Some("failed" | "error") => IslandStatus::Failed,
                Some("done" | "completed" | "finished") => IslandStatus::Done,
                _ => continue,
            };
            items.push(IslandTurn {
                chat_id: g.id.clone(),
                agent: g.agent.clone(),
                title: g.display_title(self.chinese),
                status,
                detail: match status {
                    IslandStatus::Waiting => self.say("等你回复", "Needs you").to_owned(),
                    IslandStatus::Running => self.say("运行中", "Running").to_owned(),
                    IslandStatus::Failed => self.say("失败", "Failed").to_owned(),
                    _ => self.say("已完成", "Finished").to_owned(),
                },
                started_at: g.updated,
                waiting_ask_id: None,
                ask_options: Vec::new(),
            });
        }

        items.sort_by_key(|it| it.status.priority());
        items
    }

    /// A floating control must never obscure a tab or its close button.
    fn island_in_strip(&self) -> bool {
        self.mode == super::Mode::Workspace
            && self
                .workspace
                .as_ref()
                .and_then(|id| self.rooms.get(id))
                .is_some_and(|room| {
                    !room.groups.is_empty()
                        && (room.groups.len() > 1
                            || self.size.width - self.sidebar_span() - self.side_width() < 860.0)
                })
    }

    pub(super) fn compact_island(&self) -> Option<Element> {
        if self.stage.island_hidden || !self.island_in_strip() {
            return None;
        }
        let items = self.collect_island_turns();
        if items.is_empty() && !self.stage.island_open && self.stage.layout != LayoutMode::Glide {
            return None;
        }
        Some(self.island_pill(&items, true))
    }

    fn island_pill(&self, items: &[IslandTurn], compact: bool) -> Element {
        let theme = &self.theme;
        let waiting_cnt = items
            .iter()
            .filter(|i| i.status == IslandStatus::Waiting)
            .count();
        let running_cnt = items
            .iter()
            .filter(|i| matches!(i.status, IslandStatus::Running | IslandStatus::Queued))
            .count();
        let failed_cnt = items
            .iter()
            .filter(|i| i.status == IslandStatus::Failed)
            .count();

        let (dot_color, badge_label) = if waiting_cnt > 0 {
            (
                theme.warning,
                if self.chinese {
                    format!("等你回复 · {waiting_cnt}")
                } else {
                    format!("Needs you · {waiting_cnt}")
                },
            )
        } else if failed_cnt > 0 {
            (
                theme.destructive,
                if self.chinese {
                    format!("失败 · {failed_cnt}")
                } else {
                    format!("Failed · {failed_cnt}")
                },
            )
        } else if running_cnt > 0 {
            (
                theme.info,
                if self.chinese {
                    format!("运行中 · {running_cnt}")
                } else {
                    format!("Running · {running_cnt}")
                },
            )
        } else {
            (
                theme.muted_foreground,
                self.say("灵动岛 · 空闲", "Turn Island · Idle").to_owned(),
            )
        };

        let sign = if running_cnt > 0 && waiting_cnt == 0 {
            spinner(10.0)
        } else {
            row([]).size(6.0, 6.0).radius(3.0).background(dot_color)
        };
        let label = if compact {
            let n = waiting_cnt + running_cnt + failed_cnt;
            if n == 0 {
                None
            } else {
                Some(n.to_string())
            }
        } else {
            Some(badge_label.clone())
        };
        let mut parts = Vec::new();
        if !compact {
            let eye_color = if waiting_cnt > 0 {
                theme.warning
            } else if running_cnt > 0 {
                theme.primary
            } else {
                theme.muted_foreground.alpha(0.65)
            };
            let eye_height = if (now() / 180).is_multiple_of(24) {
                1.5
            } else {
                6.0
            };
            let eye = || {
                row([])
                    .size(4.0, eye_height)
                    .radius(2.0)
                    .background(eye_color)
            };
            parts.push(row([eye(), eye()]).gap(3.0).pad_x(4.0));
        }
        parts.push(sign);
        parts.extend(label.map(|text| words(text, 11.5, theme.foreground).medium()));
        if !compact || items.is_empty() {
            parts.push(icon(
                if self.stage.island_open {
                    "chevron.up"
                } else {
                    "chevron.down"
                },
                8.5,
                theme.muted_foreground,
            ));
        }
        row(parts)
            .name("turn island pill")
            .hint(format!(
                "{} · {}",
                badge_label,
                self.say(
                    "点击展开或收起，右键可隐藏",
                    "Click to expand or collapse, right-click to hide"
                )
            ))
            .gap(6.0)
            .height(24.0)
            .pad_x(if compact { 8.0 } else { 10.0 })
            .radius(12.0)
            .border(if waiting_cnt > 0 {
                theme.warning.alpha(0.55)
            } else {
                theme.border
            })
            .background(theme.popover)
            .hover(theme.accent)
            .on_click(on(Self::toggle_turn_island))
            .on_menu(menu(|desk| desk.dock_tools_menu()))
    }

    /// Top-Center Turn Island (`灵动岛`) floating pill + Auto-Peek + expandable interactive turn tray.
    pub(super) fn turn_island_layer(&self) -> Option<Element> {
        if self.stage.island_hidden {
            return None;
        }
        let items = self.collect_island_turns();
        let show_always = self.stage.layout == LayoutMode::Glide;
        if items.is_empty() && !self.stage.island_open && !show_always {
            return None;
        }
        let theme = &self.theme;
        let cur_now = now();
        let compact = self.island_in_strip();
        // Leave the status bar clear. The peek and the full tray have different
        // headers, but neither needs the space reserved for a chat composer.
        let panel_top = if compact { 40.0 } else { 36.0 };
        let available = (self.size.height - panel_top - 32.0).max(240.0);
        let mut stack_col = Vec::new();
        if !compact {
            stack_col.push(row([self.island_pill(&items, false)]).justify(Align::Center));
        }

        // Auto-Peek card when an active turn needs user approval/reply while the full tray is closed.
        let current = self.current_chat();
        let left_offset = self.sidebar_span();
        let avail_w = (self.size.width - left_offset - self.side_width()).max(0.0);
        let has_question = items.iter().any(|it| {
            it.waiting_ask_id.is_some()
                && it.ask_options.is_empty()
                && current.as_ref() != Some(&it.chat_id)
        });
        let tray_width = if has_question {
            (avail_w - 16.0).clamp(360.0, 420.0)
        } else {
            360.0
        };
        let auto_peek = if !self.stage.island_open {
            items.iter().find(|it| {
                it.status == IslandStatus::Waiting
                    && current.as_ref() != Some(&it.chat_id)
                    && it
                        .waiting_ask_id
                        .as_deref()
                        .map(|id| !self.stage.dismissed_peeks.contains(id))
                        .unwrap_or(true)
            })
        } else {
            None
        };
        if let Some(peek) = auto_peek {
            let cid_jump = peek.chat_id.clone();
            let peek_key = peek
                .waiting_ask_id
                .clone()
                .unwrap_or_else(|| peek.chat_id.clone());
            let mut peek_parts = vec![row([
                agents::sign(theme, &peek.agent, 14.0),
                column([
                    words(&peek.title, 12.0, theme.foreground)
                        .semibold()
                        .shrink(),
                    words(&peek.detail, 11.0, theme.warning).shrink(),
                ])
                .gap(1.0)
                .grow(),
                symbol(
                    theme,
                    "arrow.up.right",
                    self.say("跳转会话", "Jump to session"),
                    on(move |desk| desk.jump_to_chat(&cid_jump)),
                )
                .size(20.0, 20.0),
                symbol(
                    theme,
                    "xmark",
                    self.say("暂时收起提醒", "Dismiss peek"),
                    on(move |desk| {
                        desk.stage.dismissed_peeks.insert(peek_key.clone());
                    }),
                )
                .size(20.0, 20.0),
            ])
            .gap(6.0)];
            if let Some(ask_id) = &peek.waiting_ask_id {
                if !peek.ask_options.is_empty() {
                    let mut btns = Vec::new();
                    for (opt_id, opt_lbl, primary) in &peek.ask_options {
                        let (c_dec, a_dec, o_dec) =
                            (peek.chat_id.clone(), ask_id.clone(), opt_id.clone());
                        btns.push(
                            button(
                                theme,
                                opt_lbl,
                                if *primary {
                                    Kind::Primary
                                } else {
                                    Kind::Secondary
                                },
                                on(move |desk| {
                                    desk.decide_chat_ask(&c_dec, &a_dec, &o_dec);
                                }),
                            )
                            .height(22.0),
                        );
                    }
                    peek_parts.push(row(btns).gap(6.0));
                } else {
                    peek_parts.extend(self.island_question(
                        &peek.chat_id,
                        ask_id,
                        available - 56.0,
                    ));
                }
            }
            stack_col.push(
                column(peek_parts)
                    .name("turn island auto peek")
                    .gap(6.0)
                    .width(340.0)
                    .pad(8.0, 10.0, 8.0, 10.0)
                    .radius(12.0)
                    .border(theme.warning.alpha(0.5))
                    .background(theme.popover)
                    .shadow(),
            );
        }

        if self.stage.island_open {
            let tray_height = (available - 31.0).min(520.0);
            let mut rows_ui: Vec<Element> = Vec::new();
            if items.is_empty() {
                rows_ui.push(
                    words(
                        self.say(
                            "你发起的智能体回合会实时显示在这里",
                            "Your active agent turns will appear here",
                        ),
                        12.0,
                        theme.muted_foreground,
                    )
                    .pad(10.0, 12.0, 10.0, 12.0),
                );
            } else {
                for it in &items {
                    let cid_jump = it.chat_id.clone();
                    let tone = match it.status {
                        IslandStatus::Waiting => theme.warning,
                        IslandStatus::Failed => theme.destructive,
                        IslandStatus::Running | IslandStatus::Queued => theme.info,
                        IslandStatus::Done => theme.success,
                    };
                    let elapsed = (it.started_at > 0 && cur_now > it.started_at)
                        .then(|| duration(self.chinese, cur_now.saturating_sub(it.started_at)));
                    let mut top = vec![
                        agents::sign(theme, &it.agent, 15.0),
                        column([
                            words(&it.title, 12.5, theme.foreground).medium().shrink(),
                            words(&it.detail, 11.0, tone).shrink(),
                        ])
                        .gap(1.0)
                        .grow(),
                    ];
                    if let Some(el) = elapsed {
                        top.push(words(el, 10.5, theme.muted_foreground).mono());
                    }
                    let mut item_parts = vec![row(top)
                        .name(format!("island row {}", it.chat_id))
                        .gap(8.0)
                        .pad(6.0, 8.0, 6.0, 8.0)
                        .radius(8.0)
                        .hover(theme.accent.alpha(0.6))
                        .on_click(on(move |desk| {
                            desk.stage.island_open = false;
                            if desk.current_chat().as_ref() != Some(&cid_jump) {
                                desk.jump_to_chat(&cid_jump);
                            }
                            desk.show_pending_question(&cid_jump);
                        }))];
                    if let Some(ask_id) = &it.waiting_ask_id {
                        if !it.ask_options.is_empty() {
                            let mut btns = Vec::new();
                            for (opt_id, opt_lbl, primary) in &it.ask_options {
                                let (c_dec, a_dec, o_dec) =
                                    (it.chat_id.clone(), ask_id.clone(), opt_id.clone());
                                btns.push(
                                    button(
                                        theme,
                                        opt_lbl,
                                        if *primary {
                                            Kind::Primary
                                        } else {
                                            Kind::Secondary
                                        },
                                        on(move |desk| {
                                            desk.decide_chat_ask(&c_dec, &a_dec, &o_dec);
                                        }),
                                    )
                                    .height(22.0),
                                );
                            }
                            item_parts.push(row(btns).gap(6.0).pad(0.0, 8.0, 6.0, 30.0));
                        } else {
                            // Session row, gap and vertical scroll insets.
                            item_parts.extend(self.island_question(
                                &it.chat_id,
                                ask_id,
                                tray_height - 61.0,
                            ));
                        }
                    } else if it.status == IslandStatus::Waiting {
                        item_parts.push(
                            column([self.island_inline_reply_row(&it.chat_id)])
                                .pad(0.0, 8.0, 6.0, 30.0),
                        );
                    }
                    rows_ui.push(column(item_parts).gap(2.0));
                }
            }
            let tray = column([
                row([
                    words(self.say("我的回合", "My Turns"), 12.0, theme.foreground)
                        .semibold()
                        .grow(),
                    symbol(
                        theme,
                        "eye.slash",
                        self.say("隐藏灵动岛", "Hide Turn Island"),
                        on(|desk| {
                            desk.stage.island_hidden = true;
                            desk.stage.island_open = false;
                            desk.remember();
                        }),
                    )
                    .size(20.0, 20.0),
                    symbol(
                        theme,
                        "xmark",
                        self.say("收起灵动岛", "Collapse island"),
                        on(Self::toggle_turn_island),
                    )
                    .size(20.0, 20.0),
                ])
                .gap(6.0)
                .pad(6.0, 8.0, 4.0, 10.0),
                line(theme.border),
                scroll([column(rows_ui).gap(4.0).padding(6.0)]).up_to(tray_height),
            ])
            .name("turn island tray")
            .fade_in()
            .width(tray_width)
            .radius(14.0)
            .border(theme.border)
            .background(theme.popover)
            .shadow();
            stack_col.push(tray);
        }

        if stack_col.is_empty() {
            return None;
        }
        let box_w = if self.stage.island_open {
            tray_width
        } else if auto_peek.is_some() {
            340.0
        } else {
            240.0
        };
        let x = (left_offset + (avail_w - box_w) / 2.0)
            .clamp(8.0, (self.size.width - box_w - 8.0).max(8.0));
        let panel = column(stack_col).gap(6.0).width(box_w).place(
            Some(if compact { 40.0 } else { 6.0 }),
            None,
            None,
            Some(x),
        );
        Some(row([panel]).key("turn island").lets_through())
    }

    /// An open chat already shows its own question. Elsewhere use that very same
    /// card so choices, question IDs and drafts cannot diverge between surfaces.
    fn island_question(&self, chat_id: &str, ask_id: &str, available: f64) -> Option<Element> {
        if self.current_chat().as_deref() == Some(chat_id) {
            return None;
        }
        let chat = self.chats.get(chat_id)?;
        let book = chat.book.borrow();
        let item = book.journal.get(ask_id)?;
        if !matches!(&item.body,Body::Ask(body) if body["kind"]=="question") {
            return None;
        }
        Some(
            self.chat_prompt_card(chat, item, true)
                .max_height(available),
        )
    }

    fn island_inline_reply_row(&self, chat_id: &str) -> Element {
        let theme = &self.theme;
        let draft = self
            .stage
            .island_reply_drafts
            .get(chat_id)
            .cloned()
            .unwrap_or_default();
        let cid_ch = chat_id.to_owned();
        let cid_send = chat_id.to_owned();
        let mut f = typed(
            theme,
            &draft,
            self.say("在此直接回复智能体…", "Reply directly here…"),
        );
        f.size = 11.5;
        f.changed = Some(hears(move |desk: &mut Self, text| {
            desk.stage.island_reply_drafts.insert(cid_ch.clone(), text);
        }));
        let cid_k = chat_id.to_owned();
        f.key = Some(std::rc::Rc::new(move |key| match key {
            Key::Enter { .. } => {
                let c = cid_k.clone();
                super::enter(move |desk| desk.submit_island_reply(&c));
                true
            }
            _ => false,
        }));
        row([
            boxed(theme, field(f).name("island inline reply").height(24.0)).grow(),
            button(
                theme,
                self.say("回复", "Reply"),
                Kind::Primary,
                on(move |desk| desk.submit_island_reply(&cid_send)),
            )
            .height(24.0),
        ])
        .gap(5.0)
    }

    fn submit_island_reply(&mut self, chat_id: &str) {
        let text = self
            .stage
            .island_reply_drafts
            .remove(chat_id)
            .unwrap_or_default();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        self.quick_reply_in_chat(chat_id, trimmed);
    }

    /// Resolves a pending approval prompt directly from the Turn Island.
    pub(super) fn decide_chat_ask(&mut self, chat_id: &str, ask_id: &str, option_id: &str) {
        let req = json!({
            "sessionId": chat_id,
            "itemId": ask_id,
            "optionId": option_id,
        });
        self.client
            .call("agentSession.respondToApproval", req, |desk, res| {
                if let Err(err) = res {
                    desk.complain(err);
                }
            });
    }

    /// Renders the Adaptive Narrow-Window folded-tabs view when a workspace with multiple split
    /// groups is narrower than `NARROW_FOLD_WIDTH` (with one-click "Restore Side-by-Side").
    pub(super) fn narrow_folded_room(
        &mut self,
        room: &Room,
        workspace: &str,
        area: (f64, f64),
    ) -> Element {
        let theme = self.theme.clone();
        let active_group = self
            .stage
            .folded_active_group
            .as_deref()
            .filter(|g| room.groups.iter().any(|it| it.0 == *g))
            .map(ToOwned::to_owned)
            .or_else(|| self.current_group(workspace))
            .unwrap_or_else(|| room.groups[0].0.clone());

        let mut bar_items: Vec<Element> = Vec::new();
        for (idx, (gid, _)) in room.groups.iter().enumerate() {
            let is_cur = gid == &active_group;
            let (total, active) = self.group_live_counts(room, gid);
            let label = if self.chinese {
                format!("分屏 {} ({total})", idx + 1)
            } else {
                format!("Pane {} ({total})", idx + 1)
            };
            let g_pick = gid.clone();
            let mut chip = vec![words(
                label,
                11.5,
                if is_cur {
                    theme.primary_foreground
                } else {
                    theme.foreground
                },
            )
            .medium()];
            if active > 0 {
                chip.push(row([]).size(6.0, 6.0).radius(3.0).background(if is_cur {
                    theme.primary_foreground
                } else {
                    theme.info
                }));
            }
            bar_items.push(
                row(chip)
                    .name(format!("folded group {}", idx + 1))
                    .gap(5.0)
                    .height(22.0)
                    .pad_x(8.0)
                    .radius(6.0)
                    .background(if is_cur {
                        theme.primary
                    } else {
                        theme.muted.alpha(0.6)
                    })
                    .hover(if is_cur { theme.primary } else { theme.accent })
                    .on_click(on(move |desk| {
                        desk.stage.folded_active_group = Some(g_pick.clone());
                        desk.focus_group(&g_pick);
                    })),
            );
        }
        bar_items.push(space());
        bar_items.push(
            button(
                &theme,
                self.say("恢复并排分屏", "Restore Side-by-Side"),
                Kind::Secondary,
                on(|desk| {
                    desk.stage.force_unfolded = true;
                }),
            )
            .name("restore side by side")
            .height(22.0),
        );
        let banner = row(bar_items)
            .name("narrow fold banner")
            .gap(6.0)
            .height(30.0)
            .pad_x(8.0)
            .background(theme.card);

        let body = self.group_area(
            room,
            workspace,
            &active_group,
            (area.0, (area.1 - 31.0).max(120.0)),
            (true, true),
        );
        column([banner, line(theme.border), body.grow()]).background(theme.background)
    }

    /// Helper invoked by `room.rs` to check if the current split has multiple groups.
    pub(super) fn split_group_count(split: &Split) -> usize {
        split.all().len()
    }
}

/// Subtle inset rounded stage wrapper applied in Glide layout mode.
pub fn maybe_inset_stage(
    theme: &gugugaga_kit::theme::Theme,
    mode: LayoutMode,
    content: Element,
) -> Element {
    if mode != LayoutMode::Glide {
        return content;
    }
    column([content.grow()])
        .radius(12.0)
        .clip()
        .border(theme.border.alpha(0.7))
        .background(theme.background)
        .pad(4.0, 6.0, 4.0, 4.0)
        .background(Rgba {
            rgb: theme.sidebar.rgb,
            alpha: 1.0,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_layout_mode_and_dock_tools() {
        let mut st = StageState {
            layout: LayoutMode::Glide,
            ..Default::default()
        };
        st.dock.browser = false;
        st.dock.split = false;
        let saved = json!({ "desk": { "stage": st.write() } });
        let mut restored = StageState::default();
        restored.restore(&saved);
        assert_eq!(restored.layout, LayoutMode::Glide);
        assert!(!restored.dock.browser);
        assert!(!restored.dock.split);
    }

    #[test]
    fn produces_bilingual_greetings_and_starter_templates() {
        assert!(!time_greeting(1_700_000_000_000, true).is_empty());
        assert!(!time_greeting(1_700_000_000_000, false).is_empty());
        assert_eq!(starter_templates(true).len(), 4);
        assert_eq!(starter_templates(false).len(), 4);
    }
}
