//! Module 10 Complete Global Mission Control Room (`任务指挥室`) & Disk-Persisted Multi-Room
//! Visual DAG Goal Room (`目标空间`):
//! - 4 KPI Cards (Active / Waiting / Stalled > 90s / Done Today)
//! - Aggregates active memory chats + persisted global_chats + live Subagent (`helpers`) heartbeats
//! - Chronological Cross-Workspace Event Trail
//! - Multi-Room Persisted Goal Rooms (`goalRooms:list`/`goalRooms:save` -> `<data>/state/goal-rooms.json`)
//! - Topological Multi-Column Visual DAG Canvas with dependency connectors (`──▶`)
//! - Multi-Agent Group Roster + Per-Node Agent Assignment
//! - Clickable Node Evidence Drawer (`node-evidence`) linked to real dispatched child chat sessions!

use gugugaga_kit::element::*;
use gugugaga_kit::theme::Rgba;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

use super::agents;
use super::chat::journal::{Body, Role};
use super::chat::page::duration;
use super::parts::*;
use super::sidebar::HEADER;
use super::{Desk, Mode};
use crate::backend::{new_id, now};

const STALL_MS: u64 = 90_000;
const DAY_MS: u64 = 86_400_000;
const ROSTER_CANDIDATES: &[&str] = &["claude", "codex", "opencode", "antigravity"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MissionTab {
    #[default]
    Control,
    GoalRoom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DagStatus {
    #[default]
    Pending,
    Running,
    Done,
    Blocked,
}

impl DagStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Done => "done",
            Self::Blocked => "blocked",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "running" => Self::Running,
            "done" => Self::Done,
            "blocked" => Self::Blocked,
            _ => Self::Pending,
        }
    }

    pub fn label(self, chinese: bool) -> &'static str {
        match (self, chinese) {
            (Self::Pending, true) => "待执行",
            (Self::Pending, false) => "Pending",
            (Self::Running, true) => "执行中",
            (Self::Running, false) => "Running",
            (Self::Done, true) => "已完成",
            (Self::Done, false) => "Done",
            (Self::Blocked, true) => "阻塞",
            (Self::Blocked, false) => "Blocked",
        }
    }
}

#[derive(Clone, Debug)]
pub struct DagNode {
    pub id: String,
    pub title: String,
    pub depends_on: Vec<String>,
    pub assigned_agent: String,
    pub status: DagStatus,
    pub evidence: String,
    /// Real child chat session ID dispatched for this DAG node.
    pub session_id: Option<String>,
}

impl DagNode {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "title": self.title,
            "dependsOn": self.depends_on,
            "assignedAgent": self.assigned_agent,
            "status": self.status.as_str(),
            "evidence": self.evidence,
            "sessionId": self.session_id,
        })
    }

    fn from_json(v: &Value) -> Self {
        Self {
            id: v["id"].as_str().unwrap_or_default().to_owned(),
            title: v["title"].as_str().unwrap_or_default().to_owned(),
            depends_on: v["dependsOn"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x.as_str().map(ToOwned::to_owned))
                .collect(),
            assigned_agent: v["assignedAgent"].as_str().unwrap_or("claude").to_owned(),
            status: DagStatus::from_str(v["status"].as_str().unwrap_or("pending")),
            evidence: v["evidence"].as_str().unwrap_or_default().to_owned(),
            session_id: v["sessionId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
        }
    }
}

#[derive(Clone, Debug)]
pub struct GoalRoom {
    pub id: String,
    pub title: String,
    pub spec: String,
    pub verify_cmd: String,
    pub roster: Vec<String>,
    pub dag_nodes: Vec<DagNode>,
}

impl GoalRoom {
    fn default_room() -> Self {
        Self {
            id: "room-default".into(),
            title: "默认目标空间".into(),
            spec: String::new(),
            verify_cmd: String::new(),
            roster: vec!["claude".into(), "codex".into()],
            dag_nodes: Vec::new(),
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "title": self.title,
            "spec": self.spec,
            "verifyCmd": self.verify_cmd,
            "roster": self.roster,
            "dagNodes": self.dag_nodes.iter().map(DagNode::to_json).collect::<Vec<_>>(),
        })
    }

    fn from_json(v: &Value) -> Self {
        Self {
            id: v["id"].as_str().unwrap_or_default().to_owned(),
            title: v["title"].as_str().unwrap_or("Goal Room").to_owned(),
            spec: v["spec"].as_str().unwrap_or_default().to_owned(),
            verify_cmd: v["verifyCmd"].as_str().unwrap_or_default().to_owned(),
            roster: v["roster"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x.as_str().map(ToOwned::to_owned))
                .collect(),
            dag_nodes: v["dagNodes"]
                .as_array()
                .into_iter()
                .flatten()
                .map(DagNode::from_json)
                .collect(),
        }
    }
}

pub struct MissionState {
    pub tab: MissionTab,
    pub rooms: Vec<GoalRoom>,
    pub active_room_id: String,
    pub selected_node_id: Option<String>,
    pub new_node_draft: String,
    pub loaded: bool,
}

impl Default for MissionState {
    fn default() -> Self {
        let def = GoalRoom::default_room();
        let active_room_id = def.id.clone();
        Self {
            tab: MissionTab::Control,
            rooms: vec![def],
            active_room_id,
            selected_node_id: None,
            new_node_draft: String::new(),
            loaded: false,
        }
    }
}

impl MissionState {
    pub fn active_room(&self) -> &GoalRoom {
        self.rooms
            .iter()
            .find(|r| r.id == self.active_room_id)
            .unwrap_or(&self.rooms[0])
    }

    pub fn active_room_mut(&mut self) -> &mut GoalRoom {
        let idx = self
            .rooms
            .iter()
            .position(|r| r.id == self.active_room_id)
            .unwrap_or(0);
        &mut self.rooms[idx]
    }
}

const DAG_PAD_X: f64 = 12.0;
const DAG_COL_W: f64 = 226.0;
const DAG_COL_GAP: f64 = 56.0;
const DAG_STAGE_HDR_H: f64 = 22.0;
const DAG_CARD_H: f64 = 132.0;
const DAG_CARD_GAP: f64 = 12.0;

/// Checks whether adding an edge `dep_id -> target_id` would introduce a cycle in the DAG.
pub fn would_create_dag_cycle(nodes: &[DagNode], dep_id: &str, target_id: &str) -> bool {
    if dep_id == target_id {
        return true;
    }
    let mut stack = vec![dep_id];
    let mut seen = HashSet::new();
    while let Some(cur) = stack.pop() {
        if !seen.insert(cur) {
            continue;
        }
        if cur == target_id {
            return true;
        }
        if let Some(node) = nodes.iter().find(|n| n.id == cur) {
            for parent in &node.depends_on {
                stack.push(parent.as_str());
            }
        }
    }
    false
}

fn sample_cubic_bezier(
    p0: (f64, f64),
    p1: (f64, f64),
    p2: (f64, f64),
    p3: (f64, f64),
    steps: usize,
) -> Vec<(f64, f64)> {
    let n = steps.max(4);
    (0..=n)
        .map(|i| {
            let t = i as f64 / n as f64;
            let u = 1.0 - t;
            let x = u * u * u * p0.0
                + 3.0 * u * u * t * p1.0
                + 3.0 * u * t * t * p2.0
                + t * t * t * p3.0;
            let y = u * u * u * p0.1
                + 3.0 * u * u * t * p1.1
                + 3.0 * u * t * t * p2.1
                + t * t * t * p3.1;
            (x, y)
        })
        .collect()
}

fn arrowhead_points(from: (f64, f64), tip: (f64, f64), len: f64) -> Vec<(f64, f64)> {
    let dx = tip.0 - from.0;
    let dy = tip.1 - from.1;
    let dist = dx.hypot(dy).max(1e-3);
    let ux = dx / dist;
    let uy = dy / dist;
    let spread = 0.52;
    let back_x = tip.0 - ux * len;
    let back_y = tip.1 - uy * len;
    let px = -uy * len * spread;
    let py = ux * len * spread;
    vec![(back_x + px, back_y + py), tip, (back_x - px, back_y - py)]
}

/// Builds smooth vector Bézier curve strokes for every DAG dependency edge (adjacent stage S-curves,
/// multi-parent fan-in/fan-out, and arched cross-stage skip edges) matching exact card geometry.
pub fn build_dag_bezier_strokes(
    nodes: &[DagNode],
    layers: &[Vec<usize>],
    selected_id: Option<&str>,
    primary: Rgba,
    info: Rgba,
) -> (Vec<Stroke>, f64, f64, f64) {
    let mut id_pos: HashMap<&str, (usize, usize)> = HashMap::new();
    for (li, col) in layers.iter().enumerate() {
        for (ri, &ni) in col.iter().enumerate() {
            id_pos.insert(nodes[ni].id.as_str(), (li, ri));
        }
    }

    let mut skip_count = 0usize;
    for node in nodes {
        if let Some(&(to_col, _)) = id_pos.get(node.id.as_str()) {
            for dep in &node.depends_on {
                if let Some(&(from_col, _)) = id_pos.get(dep.as_str()) {
                    if to_col != from_col + 1 {
                        skip_count += 1;
                    }
                }
            }
        }
    }

    let arch_band = if skip_count > 0 {
        26.0 + (skip_count.min(4) as f64) * 14.0
    } else {
        8.0
    };
    let card_origin = |col: usize, row: usize| -> (f64, f64) {
        let x = DAG_PAD_X + (col as f64) * (DAG_COL_W + DAG_COL_GAP);
        let y = DAG_STAGE_HDR_H + arch_band + (row as f64) * (DAG_CARD_H + DAG_CARD_GAP);
        (x, y)
    };

    let mut strokes = Vec::new();
    let mut skip_lane = 0usize;
    for node in nodes {
        let Some(&(to_col, to_row)) = id_pos.get(node.id.as_str()) else {
            continue;
        };
        let (tx, ty) = card_origin(to_col, to_row);
        for dep in &node.depends_on {
            let Some(&(from_col, from_row)) = id_pos.get(dep.as_str()) else {
                continue;
            };
            let (fx, fy) = card_origin(from_col, from_row);
            let is_skip = to_col != from_col + 1;
            let active = selected_id == Some(node.id.as_str()) || selected_id == Some(dep.as_str());
            let (color, width) = if active {
                (primary, 2.4)
            } else if is_skip {
                (info.alpha(0.88), 2.0)
            } else {
                (primary.alpha(0.56), 1.8)
            };

            let (p0, p1, p2, p3) = if !is_skip {
                // Adjacent stage: smooth horizontal S-curve Bézier from right port to left port
                let s = (fx + DAG_COL_W, fy + DAG_CARD_H * 0.5);
                let e = (tx - 2.0, ty + DAG_CARD_H * 0.5);
                let dx = (e.0 - s.0).abs().max(28.0);
                (s, (s.0 + dx * 0.52, s.1), (e.0 - dx * 0.52, e.1), e)
            } else {
                // Cross-stage skip (e.g. n1 -> n3) or non-adjacent edge: dedicated arch channel
                // cleanly below Stage headers and above card tops so it never crosses text.
                let lane = skip_lane;
                skip_lane += 1;
                let arch_y = (DAG_STAGE_HDR_H + arch_band - 16.0 - (lane as f64) * 12.0)
                    .max(DAG_STAGE_HDR_H + 6.0);
                let s = (fx + DAG_COL_W * 0.78, fy);
                let e = (tx + DAG_COL_W * 0.22, ty - 2.0);
                let c1 = (s.0 + 12.0, arch_y);
                let c2 = (e.0 - 12.0, arch_y);
                (s, c1, c2, e)
            };

            let pts = sample_cubic_bezier(p0, p1, p2, p3, 24);
            let tail = pts.get(pts.len().saturating_sub(2)).copied().unwrap_or(p2);
            strokes.push(Stroke::Ink {
                points: pts,
                color,
                width,
            });
            strokes.push(Stroke::Dot {
                at: p0,
                radius: if active { 3.5 } else { 2.8 },
                color,
            });
            strokes.push(Stroke::Line {
                points: arrowhead_points(tail, p3, if active { 7.5 } else { 6.5 }),
                color,
                width,
                round: 1.0,
            });
        }
    }

    let col_count = layers.len().max(1);
    let max_rows = layers.iter().map(Vec::len).max().unwrap_or(1);
    let total_w = DAG_PAD_X * 2.0
        + (col_count as f64) * DAG_COL_W
        + (col_count.saturating_sub(1) as f64) * DAG_COL_GAP;
    let total_h = DAG_STAGE_HDR_H
        + arch_band
        + (max_rows as f64) * DAG_CARD_H
        + (max_rows.saturating_sub(1) as f64) * DAG_CARD_GAP
        + 24.0;
    (strokes, total_w, total_h, arch_band)
}

/// Computes topological stage columns (`0..=max_layer`) for DAG visualization.
pub fn compute_dag_layers(nodes: &[DagNode]) -> Vec<Vec<usize>> {
    let id_to_idx: HashMap<&str, usize> = nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.as_str(), i))
        .collect();
    let mut layer = vec![0usize; nodes.len()];
    for _ in 0..nodes.len() {
        let mut changed = false;
        for (i, n) in nodes.iter().enumerate() {
            let max_dep = n
                .depends_on
                .iter()
                .filter_map(|d| id_to_idx.get(d.as_str()).map(|&di| layer[di] + 1))
                .max()
                .unwrap_or(0);
            if max_dep > layer[i] && max_dep < nodes.len() {
                layer[i] = max_dep;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let max_l = layer.iter().copied().max().unwrap_or(0);
    let mut cols: Vec<Vec<usize>> = vec![Vec::new(); max_l + 1];
    for (i, &l) in layer.iter().enumerate() {
        cols[l].push(i);
    }
    cols
}

#[derive(Clone, Debug)]
pub struct MissionRunRow {
    pub chat_id: String,
    pub agent: String,
    pub title: String,
    pub status: &'static str,
    pub elapsed_ms: u64,
    pub stalled: bool,
    pub is_subagent: bool,
    pub updated_at: u64,
}

impl Desk {
    pub(in crate::desk) fn open_mission_control(&mut self) {
        self.cleanup_unused_global_chat(None);
        self.uncover();
        self.mode = Mode::Mission;
        if !self.mission.loaded {
            self.load_goal_rooms();
        }
    }

    pub(in crate::desk) fn load_goal_rooms(&mut self) {
        self.mission.loaded = true;
        self.client
            .ask("goalRooms:list", vec![json!({})], |desk, res| {
                if let Ok(v) = res {
                    let loaded: Vec<GoalRoom> = v["rooms"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(GoalRoom::from_json)
                        .filter(|r| !r.id.is_empty())
                        .collect();
                    if !loaded.is_empty() {
                        desk.mission.active_room_id = loaded[0].id.clone();
                        desk.mission.rooms = loaded;
                    }
                }
            });
    }

    pub(in crate::desk) fn save_goal_rooms(&mut self) {
        let payload: Vec<Value> = self.mission.rooms.iter().map(GoalRoom::to_json).collect();
        self.client.ask(
            "goalRooms:save",
            vec![json!({ "rooms": payload })],
            |_, _| {},
        );
    }

    /// Escalates a stalled or circuit-broken `/goal` chat into a persisted Multi-Agent Goal Room.
    pub(in crate::desk) fn escalate_chat_goal_to_room(
        &mut self,
        title: &str,
        objective: &str,
        verify_cmd: &str,
    ) {
        let id = format!("room-{}", &new_id()[..8]);
        let room = GoalRoom {
            id: id.clone(),
            title: title.to_owned(),
            spec: if objective.trim().is_empty() {
                self.say(
                    "由自动续跑 /goal 升级而来：请拆分卡点并分派多个智能体协作攻克。",
                    "Escalated from stalled /goal loop: decompose blockers across agents.",
                )
                .to_owned()
            } else {
                objective.to_owned()
            },
            verify_cmd: verify_cmd.to_owned(),
            roster: vec!["claude".into(), "codex".into()],
            dag_nodes: vec![
                DagNode {
                    id: "n1".into(),
                    title: self
                        .say("定位验收失败根因", "Diagnose Verification Blocker")
                        .to_owned(),
                    depends_on: Vec::new(),
                    assigned_agent: "claude".into(),
                    status: DagStatus::Pending,
                    evidence: String::new(),
                    session_id: None,
                },
                DagNode {
                    id: "n2".into(),
                    title: self
                        .say("实施修复并重新跑通验收", "Implement Fix & Pass Verify")
                        .to_owned(),
                    depends_on: vec!["n1".into()],
                    assigned_agent: "codex".into(),
                    status: DagStatus::Pending,
                    evidence: String::new(),
                    session_id: None,
                },
            ],
        };
        self.mission.rooms.insert(0, room);
        self.mission.active_room_id = id;
        self.mission.tab = MissionTab::GoalRoom;
        self.save_goal_rooms();
        self.open_mission_control();
    }

    pub(super) fn collect_mission_runs(&self) -> (usize, usize, usize, usize, Vec<MissionRunRow>) {
        let cur_now = now();
        let mut active = 0usize;
        let mut waiting = 0usize;
        let mut stalled = 0usize;
        let mut done_today = 0usize;
        let mut rows = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        for (cid, chat) in &self.chats {
            seen.insert(cid.clone());
            let is_waiting = !chat.waiting_ids().is_empty();
            let is_working = chat.is_working();
            let (started, outcome) = {
                let book = chat.book.borrow();
                book.journal
                    .items
                    .iter()
                    .rev()
                    .find_map(|it| match &it.body {
                        Body::Turn(t) => Some((t.started, t.outcome.clone())),
                        _ => None,
                    })
                    .unwrap_or((0, String::new()))
            };
            let elapsed = if started > 0 && cur_now > started {
                cur_now - started
            } else {
                0
            };
            let is_stalled = is_working && !is_waiting && elapsed >= STALL_MS;
            let status = if is_waiting {
                waiting += 1;
                "waiting"
            } else if is_stalled {
                active += 1;
                stalled += 1;
                "stalled"
            } else if is_working {
                active += 1;
                "running"
            } else if outcome == "failure" {
                "failed"
            } else if !chat.is_empty() {
                if cur_now.saturating_sub(started) <= DAY_MS {
                    done_today += 1;
                }
                "done"
            } else {
                continue;
            };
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
                .unwrap_or_else(|| agents::name(&chat.agent));
            rows.push(MissionRunRow {
                chat_id: cid.clone(),
                agent: chat.agent.clone(),
                title: title.clone(),
                status,
                elapsed_ms: elapsed,
                stalled: is_stalled,
                is_subagent: false,
                updated_at: started,
            });
            // Also include live Subagent (`helpers`) heartbeats!
            let helpers = self.helpers_of(chat);
            for h in helpers.iter() {
                let h_working = h.way == super::chat::helpers::Way::Works;
                if !h_working {
                    continue;
                }
                let h_elapsed = cur_now.saturating_sub(h.started);
                let h_stalled = h_elapsed >= STALL_MS;
                active += 1;
                if h_stalled {
                    stalled += 1;
                }
                rows.push(MissionRunRow {
                    chat_id: cid.clone(),
                    agent: chat.agent.clone(),
                    title: format!("↳ {} ({})", h.title, title),
                    status: if h_stalled { "stalled" } else { "running" },
                    elapsed_ms: h_elapsed,
                    stalled: h_stalled,
                    is_subagent: true,
                    updated_at: h.started,
                });
            }
        }

        // Also include persisted `global_chats` not yet opened in memory!
        for g in self.global_chats.values() {
            if seen.contains(&g.id) || !g.has_messages {
                continue;
            }
            let st = match g.status.as_deref() {
                Some("waiting" | "approval" | "question") => {
                    waiting += 1;
                    "waiting"
                }
                Some("working" | "running") => {
                    active += 1;
                    "running"
                }
                Some("failed" | "error") => "failed",
                _ => {
                    if cur_now.saturating_sub(g.updated) <= DAY_MS {
                        done_today += 1;
                    }
                    "done"
                }
            };
            rows.push(MissionRunRow {
                chat_id: g.id.clone(),
                agent: g.agent.clone(),
                title: g.display_title(self.chinese),
                status: st,
                elapsed_ms: cur_now.saturating_sub(g.updated),
                stalled: false,
                is_subagent: false,
                updated_at: g.updated,
            });
        }
        rows.sort_by_key(|r| std::cmp::Reverse(r.updated_at));
        (active, waiting, stalled, done_today, rows)
    }

    pub(in crate::desk) fn mission_page(&self) -> Element {
        let theme = &self.theme;
        let tab = self.mission.tab;

        let tab_pill = |t: MissionTab, icon_name: &str, zh: &'static str, en: &'static str| {
            let active = tab == t;
            row([
                icon(
                    icon_name,
                    12.5,
                    if active {
                        theme.primary_foreground
                    } else {
                        theme.muted_foreground
                    },
                ),
                words(
                    self.say(zh, en),
                    12.0,
                    if active {
                        theme.primary_foreground
                    } else {
                        theme.foreground
                    },
                )
                .medium(),
            ])
            .name(format!("mission tab {:?}", t))
            .gap(5.0)
            .height(26.0)
            .pad_x(10.0)
            .radius(7.0)
            .background(if active {
                theme.primary
            } else {
                theme.muted.alpha(0.55)
            })
            .hover(if active { theme.primary } else { theme.accent })
            .on_click(on(move |desk| desk.mission.tab = t))
        };

        let mut head: Vec<Element> = Vec::new();
        if self.sidebar_hidden {
            let show = on(|desk: &mut Self| desk.sidebar_hidden = false);
            head.push(
                row([symbol(
                    theme,
                    "sidebar.left",
                    self.say("显示侧栏", "Show sidebar"),
                    show,
                )])
                .pad(0.0, 4.0, 0.0, self.lights()),
            );
        }
        head.push(icon("target", 14.0, theme.primary));
        head.push(
            words(
                self.say("任务指挥室与目标空间", "Mission Control & Goal Room"),
                13.5,
                theme.foreground,
            )
            .semibold(),
        );
        head.push(tab_pill(
            MissionTab::Control,
            "gauge.with.dots.needle.67percent",
            "全局指挥室",
            "Mission Control",
        ));
        head.push(tab_pill(
            MissionTab::GoalRoom,
            "point.3.connected.trianglepath.dotted",
            "目标空间 (DAG)",
            "Goal Room (DAG)",
        ));
        head.push(space().drags_window());

        let header = row(head)
            .height(HEADER)
            .gap(8.0)
            .pad_x(12.0)
            .drags_window()
            .background(theme.background);

        let body = match tab {
            MissionTab::Control => self.mission_control_body(),
            MissionTab::GoalRoom => self.goal_room_body(),
        };

        column([header, line(theme.border), body.grow()])
            .name("mission control page")
            .background(theme.background)
    }

    fn mission_control_body(&self) -> Element {
        let theme = &self.theme;
        let (active, waiting, stalled, done_today, runs) = self.collect_mission_runs();

        let kpi = |title: &str, count: usize, accent: Rgba, sym: &str| {
            column([
                row([
                    icon(sym, 14.0, accent),
                    words(title, 12.0, theme.muted_foreground).medium().grow(),
                ])
                .gap(6.0),
                words(count.to_string(), 24.0, theme.foreground)
                    .mono()
                    .semibold(),
            ])
            .gap(6.0)
            .padding(14.0)
            .radius(12.0)
            .border(theme.border)
            .background(theme.card)
            .grow()
        };

        let kpi_row = row([
            kpi(
                self.say("运行中 (含子代理)", "Active (incl. Subagents)"),
                active,
                theme.info,
                "bolt.fill",
            ),
            kpi(
                self.say("等待你确认", "Needs Approval"),
                waiting,
                theme.warning,
                "hand.raised.fill",
            ),
            kpi(
                self.say("疑似卡顿 (>90s)", "Stalled (>90s)"),
                stalled,
                theme.destructive,
                "exclamationmark.triangle.fill",
            ),
            kpi(
                self.say("今日完成", "Done Today"),
                done_today,
                theme.success,
                "checkmark.circle.fill",
            ),
        ])
        .gap(12.0);

        let mut run_rows: Vec<Element> = Vec::new();
        for r in runs {
            let (badge_lbl, color) = match r.status {
                "waiting" => (self.say("等你回复", "Waiting"), theme.warning),
                "stalled" => (self.say("疑似卡顿", "Stalled"), theme.destructive),
                "running" => (self.say("运行中", "Running"), theme.info),
                "failed" => (self.say("失败", "Failed"), theme.destructive),
                _ => (self.say("已完成", "Done"), theme.success),
            };
            let cid_jump = r.chat_id.clone();
            let cid_nudge = r.chat_id.clone();
            let cid_stop = r.chat_id.clone();
            let nudge_txt = self
                .say(
                    "心跳提醒：请汇报当前进展；如遇到阻塞请直接说明。",
                    "Heartbeat nudge: please report current progress or any blocker.",
                )
                .to_owned();
            let mut row_items = vec![
                agents::sign(theme, &r.agent, 16.0),
                words(&r.title, 13.0, theme.foreground).medium().grow(),
            ];
            if r.is_subagent {
                row_items.push(
                    row([words(self.say("子代理", "Subagent"), 10.0, theme.primary).medium()])
                        .height(18.0)
                        .pad_x(6.0)
                        .radius(4.0)
                        .background(theme.primary.alpha(0.14)),
                );
            }
            row_items.push(
                row([words(badge_lbl, 11.0, color).medium()])
                    .height(22.0)
                    .pad_x(8.0)
                    .radius(6.0)
                    .background(color.alpha(0.14)),
            );
            if r.elapsed_ms >= 1000 && matches!(r.status, "running" | "stalled" | "waiting") {
                row_items.push(
                    words(
                        duration(self.chinese, r.elapsed_ms),
                        11.5,
                        theme.muted_foreground,
                    )
                    .mono(),
                );
            }
            if !r.is_subagent && (r.stalled || r.status == "running") {
                row_items.push(
                    button(
                        theme,
                        self.say("催促心跳", "Nudge"),
                        Kind::Secondary,
                        on(move |desk| desk.quick_reply_in_chat(&cid_nudge, &nudge_txt)),
                    )
                    .height(24.0),
                );
                row_items.push(
                    button(
                        theme,
                        self.say("停止", "Stop"),
                        Kind::Quiet,
                        on(move |desk| desk.stop_chat(&cid_stop)),
                    )
                    .height(24.0),
                );
            }
            row_items.push(
                button(
                    theme,
                    self.say("进入会话", "Jump"),
                    Kind::Primary,
                    on(move |desk| desk.jump_to_chat(&cid_jump)),
                )
                .height(24.0),
            );
            run_rows.push(
                row(row_items)
                    .gap(8.0)
                    .pad(10.0, 12.0, 10.0, 12.0)
                    .radius(10.0)
                    .border(theme.border)
                    .background(theme.card),
            );
        }
        if run_rows.is_empty() {
            run_rows.push(
                column([
                    icon("sparkles", 24.0, theme.muted_foreground),
                    words(
                        self.say(
                            "暂无活跃智能体会话，点击左侧「新聊天」或切到「目标空间」编排多智能体任务。",
                            "No active agent sessions yet. Start a new chat or open Goal Room to orchestrate DAG tasks.",
                        ),
                        13.0,
                        theme.muted_foreground,
                    ),
                ])
                .gap(8.0)
                .align(Align::Center)
                .padding(32.0),
            );
        }

        let content = vec![
            kpi_row,
            words(
                self.say("实时智能体与子代理心跳", "Live Agent & Subagent Heartbeats"),
                13.0,
                theme.foreground,
            )
            .semibold()
            .pad(6.0, 0.0, 2.0, 0.0),
            column(run_rows).gap(8.0),
        ];
        scroll([column(content).gap(12.0).padding(20.0)])
    }

    fn goal_room_body(&self) -> Element {
        let theme = &self.theme;
        let room = self.mission.active_room();
        let active_rid = room.id.clone();

        // Multi-Room Switcher Strip
        let mut room_chips: Vec<Element> = self
            .mission
            .rooms
            .iter()
            .map(|r| {
                let is_cur = r.id == active_rid;
                let rid_pick = r.id.clone();
                row([words(
                    &r.title,
                    11.5,
                    if is_cur {
                        theme.primary_foreground
                    } else {
                        theme.foreground
                    },
                )
                .medium()])
                .height(24.0)
                .pad_x(10.0)
                .radius(6.0)
                .background(if is_cur {
                    theme.primary
                } else {
                    theme.muted.alpha(0.55)
                })
                .hover(if is_cur { theme.primary } else { theme.accent })
                .on_click(on(move |desk| {
                    desk.mission.active_room_id = rid_pick.clone();
                    desk.mission.selected_node_id = None;
                }))
            })
            .collect();
        room_chips.push(
            button(
                theme,
                self.say("+ 新建目标空间", "+ New Goal Room"),
                Kind::Secondary,
                on(|desk| {
                    let n = desk.mission.rooms.len() + 1;
                    let id = format!("room-{}", &new_id()[..8]);
                    let title = if desk.chinese {
                        format!("目标空间 #{n}")
                    } else {
                        format!("Goal Room #{n}")
                    };
                    desk.mission.rooms.push(GoalRoom {
                        id: id.clone(),
                        title,
                        spec: String::new(),
                        verify_cmd: "cargo test --workspace".into(),
                        roster: vec!["claude".into(), "codex".into()],
                        dag_nodes: Vec::new(),
                    });
                    desk.mission.active_room_id = id;
                    desk.mission.selected_node_id = None;
                    desk.save_goal_rooms();
                }),
            )
            .height(24.0),
        );
        room_chips.push(space());
        if self.mission.rooms.len() > 1 {
            let rid_del = active_rid.clone();
            room_chips.push(
                button(
                    theme,
                    self.say("删除当前空间", "Delete Room"),
                    Kind::Quiet,
                    on(move |desk| {
                        desk.mission.rooms.retain(|r| r.id != rid_del);
                        if let Some(first) = desk.mission.rooms.first() {
                            desk.mission.active_room_id = first.id.clone();
                        }
                        desk.save_goal_rooms();
                    }),
                )
                .height(24.0),
            );
        }

        // Left Living Spec + Multi-Agent Group Roster
        let mut title_field = typed(
            theme,
            &room.title,
            self.say("目标空间标题", "Goal Room title"),
        );
        title_field.changed = Some(hears(|desk: &mut Self, txt| {
            desk.mission.active_room_mut().title = txt;
            desk.save_goal_rooms();
        }));
        let mut spec_field = typed(
            theme,
            &room.spec,
            self.say(
                "输入目标规格书与验收标准…",
                "Describe living spec & acceptance criteria…",
            ),
        );
        spec_field.multiline = true;
        spec_field.changed = Some(hears(|desk: &mut Self, txt| {
            desk.mission.active_room_mut().spec = txt;
            desk.save_goal_rooms();
        }));
        let mut verify_field = typed(
            theme,
            &room.verify_cmd,
            self.say("自动验收命令（例如 cargo test）", "Auto-verify command"),
        );
        verify_field.changed = Some(hears(|desk: &mut Self, txt| {
            desk.mission.active_room_mut().verify_cmd = txt;
            desk.save_goal_rooms();
        }));

        let roster_chips: Vec<Element> = ROSTER_CANDIDATES
            .iter()
            .map(|&ag| {
                let active = room.roster.iter().any(|x| x == ag);
                row([
                    agents::sign(theme, ag, 12.0),
                    words(
                        agents::name(ag),
                        11.0,
                        if active {
                            theme.primary
                        } else {
                            theme.muted_foreground
                        },
                    )
                    .medium(),
                ])
                .gap(4.0)
                .height(22.0)
                .pad_x(7.0)
                .radius(6.0)
                .background(if active {
                    theme.primary.alpha(0.14)
                } else {
                    theme.muted.alpha(0.45)
                })
                .hover(theme.accent)
                .on_click(on(move |desk| {
                    let r = desk.mission.active_room_mut();
                    if let Some(pos) = r.roster.iter().position(|x| x == ag) {
                        if r.roster.len() > 1 {
                            r.roster.remove(pos);
                        }
                    } else {
                        r.roster.push(ag.to_owned());
                    }
                    desk.save_goal_rooms();
                }))
            })
            .collect();

        let living_spec = column([
            row([
                icon("doc.text.fill", 13.5, theme.primary),
                words(
                    self.say("活体规格书 (Living Spec)", "Living Spec"),
                    13.5,
                    theme.foreground,
                )
                .semibold()
                .grow(),
            ])
            .gap(6.0),
            boxed(theme, field(title_field).height(26.0)),
            boxed(theme, field(spec_field).min_height(90.0).max_height(160.0)),
            words(
                self.say(
                    "多智能体编排群组 (Group Roster)",
                    "Multi-Agent Group Roster",
                ),
                11.5,
                theme.muted_foreground,
            )
            .medium(),
            row(roster_chips).gap(5.0).wrap(),
            words(
                self.say("自动验收命令 (/goal)", "Auto-Verify Command (/goal)"),
                11.5,
                theme.muted_foreground,
            )
            .medium(),
            boxed(theme, field(verify_field).height(28.0)),
        ])
        .gap(8.0)
        .padding(14.0)
        .radius(12.0)
        .border(theme.border)
        .background(theme.card)
        .width(320.0);

        // Visual Multi-Column Topological DAG Canvas with vector Bézier mesh edges
        // (adjacent S-curves + parallel fan-out/fan-in + arched cross-stage skip dependencies)
        let layers = compute_dag_layers(&room.dag_nodes);
        let selected_nid = self.mission.selected_node_id.clone();
        let (dag_strokes, dag_w, dag_h, dag_arch_band) = build_dag_bezier_strokes(
            &room.dag_nodes,
            &layers,
            selected_nid.as_deref(),
            theme.primary,
            theme.info,
        );
        let mut stage_cols: Vec<Element> = Vec::new();
        for (li, node_indices) in layers.iter().enumerate() {
            let mut col_cards: Vec<Element> = vec![row([words(
                if self.chinese {
                    format!("阶段 {}", li + 1)
                } else {
                    format!("Stage {}", li + 1)
                },
                11.0,
                theme.muted_foreground,
            )
            .semibold()])
            .height(DAG_STAGE_HDR_H)
            .pad_x(4.0)];
            for &ni in node_indices {
                let node = &room.dag_nodes[ni];
                let is_sel = selected_nid.as_deref() == Some(node.id.as_str());
                let color = match node.status {
                    DagStatus::Done => theme.success,
                    DagStatus::Running => theme.info,
                    DagStatus::Blocked => theme.destructive,
                    DagStatus::Pending => theme.muted_foreground,
                };
                let deps_txt = if node.depends_on.is_empty() {
                    self.say("起点节点", "Root").to_owned()
                } else {
                    format!("← {}", node.depends_on.join(", "))
                };
                let nid_sel = node.id.clone();
                let nid_done = node.id.clone();
                let nid_go = node.id.clone();
                let nid_ag = node.id.clone();
                let title_go = node.title.clone();
                let spec_go = room.spec.clone();
                let cmd_go = room.verify_cmd.clone();
                let ag_go = node.assigned_agent.clone();
                let zh = self.chinese;

                col_cards.push(
                    column([
                        row([
                            words(&node.id, 10.0, theme.primary).mono().semibold(),
                            space(),
                            row([words(node.status.label(self.chinese), 10.0, color).medium()])
                                .height(18.0)
                                .pad_x(6.0)
                                .radius(4.0)
                                .background(color.alpha(0.14)),
                        ]),
                        words(&node.title, 12.5, theme.foreground).semibold().lines(2),
                        space(),
                        row([
                            agents::sign(theme, &node.assigned_agent, 12.0),
                            words(agents::name(&node.assigned_agent), 10.5, theme.muted_foreground)
                                .hover(theme.accent)
                                .on_click(on(move |desk| {
                                    let r = desk.mission.active_room_mut();
                                    let roster = if r.roster.is_empty() {
                                        vec!["claude".into(), "codex".into()]
                                    } else {
                                        r.roster.clone()
                                    };
                                    if let Some(n) = r.dag_nodes.iter_mut().find(|x| x.id == nid_ag)
                                    {
                                        let pos = roster
                                            .iter()
                                            .position(|a| a == &n.assigned_agent)
                                            .unwrap_or(0);
                                        n.assigned_agent = roster[(pos + 1) % roster.len()].clone();
                                    }
                                    desk.save_goal_rooms();
                                })),
                            space(),
                            words(deps_txt, 10.0, theme.muted_foreground).mono(),
                        ])
                        .gap(4.0),
                        row([
                            button(
                                theme,
                                if node.status == DagStatus::Done {
                                    self.say("重开", "Reopen")
                                } else {
                                    self.say("完成", "Done")
                                },
                                Kind::Quiet,
                                on(move |desk| {
                                    if let Some(n) = desk
                                        .mission
                                        .active_room_mut()
                                        .dag_nodes
                                        .iter_mut()
                                        .find(|n| n.id == nid_done)
                                    {
                                        n.status = if n.status == DagStatus::Done {
                                            DagStatus::Pending
                                        } else {
                                            DagStatus::Done
                                        };
                                    }
                                    desk.save_goal_rooms();
                                }),
                            )
                            .height(21.0),
                            space(),
                            button(
                                theme,
                                if node.session_id.is_some() {
                                    self.say("重新派发", "Re-Dispatch")
                                } else {
                                    self.say("派发执行", "Dispatch")
                                },
                                Kind::Primary,
                                on(move |desk| {
                                    let prompt = if zh {
                                        format!(
                                            "【目标空间 DAG 节点】{title_go}\n\n活体规格书：\n{spec_go}\n\n验收命令：`{cmd_go}`\n请直接推进此节点并输出可验证的结果与证据。"
                                        )
                                    } else {
                                        format!(
                                            "[Goal Room DAG Node] {title_go}\n\nLiving Spec:\n{spec_go}\n\nVerify command: `{cmd_go}`\nExecute this node and report verifiable evidence."
                                        )
                                    };
                                    let ctx_ws = desk.workspace.clone();
                                    let child_cid = desk.start_global_chat_with_agent(
                                        Some(ag_go.clone()),
                                        ctx_ws,
                                        None,
                                        Some(&prompt),
                                    );
                                    if let Some(n) = desk
                                        .mission
                                        .active_room_mut()
                                        .dag_nodes
                                        .iter_mut()
                                        .find(|n| n.id == nid_go)
                                    {
                                        n.status = DagStatus::Running;
                                        n.session_id = Some(child_cid);
                                    }
                                    desk.mission.selected_node_id = Some(nid_go.clone());
                                    desk.save_goal_rooms();
                                }),
                            )
                            .height(21.0),
                        ])
                        .gap(4.0),
                    ])
                    .name(format!("dag node {}", node.id))
                    .gap(6.0)
                    .padding(10.0)
                    .size(DAG_COL_W, DAG_CARD_H)
                    .radius(10.0)
                    .border(if is_sel { theme.primary } else { theme.border })
                    .background(theme.card)
                    .hover(theme.accent.alpha(0.35))
                    .on_click(on(move |desk| {
                        desk.mission.selected_node_id = Some(nid_sel.clone());
                    })),
                );
            }
            let header = col_cards.remove(0);
            stage_cols.push(
                column([
                    header,
                    column(col_cards)
                        .gap(DAG_CARD_GAP)
                        .pad(dag_arch_band, 0.0, 0.0, 0.0),
                ])
                .width(DAG_COL_W),
            );
        }
        let dag_canvas = stack([
            sketch(dag_strokes, dag_w, dag_h),
            row(stage_cols)
                .gap(DAG_COL_GAP)
                .align(Align::Start)
                .pad(0.0, DAG_PAD_X, 16.0, DAG_PAD_X),
        ])
        .name("dag mesh canvas")
        .size(dag_w, dag_h);

        // Clickable Node Evidence Drawer (`node-evidence`)
        let evidence_drawer = selected_nid
            .as_deref()
            .and_then(|sid| room.dag_nodes.iter().find(|n| n.id == sid))
            .map(|node| {
                let mut ev_parts = vec![row([
                    icon("checkmark.shield.fill", 13.0, theme.primary),
                    words(
                        format!(
                            "{} · {} ({})",
                            self.say("节点证据抽屉", "Node Evidence Drawer"),
                            node.title,
                            node.id
                        ),
                        12.5,
                        theme.foreground,
                    )
                    .semibold()
                    .grow(),
                    symbol(
                        theme,
                        "xmark",
                        self.say("关闭", "Close"),
                        on(|desk| desk.mission.selected_node_id = None),
                    )
                    .size(20.0, 20.0),
                ])
                .gap(6.0)];
                if let Some(ref cid) = node.session_id {
                    let cid_go = cid.clone();
                    let live_reply = self.chats.get(cid).and_then(|c| {
                        let book = c.book.borrow();
                        book.journal.items.iter().rev().find_map(|it| match &it.body {
                            Body::Said {
                                role: Role::Agent,
                                text,
                                ..
                            } => Some(text.chars().take(280).collect::<String>()),
                            _ => None,
                        })
                    });
                    let live_status = self
                        .chats
                        .get(cid)
                        .map(|c| {
                            if c.is_working() {
                                self.say("子会话执行中…", "Child session running…")
                            } else {
                                self.say("子会话已返回结果", "Child session finished")
                            }
                        })
                        .unwrap_or_else(|| self.say("已关联历史子会话", "Linked child session"));
                    ev_parts.push(
                        row([
                            words(format!("{live_status} · {cid}"), 11.5, theme.info)
                                .mono()
                                .grow(),
                            button(
                                theme,
                                self.say("进入执行会话", "Open Linked Session"),
                                Kind::Primary,
                                on(move |desk| desk.jump_to_chat(&cid_go)),
                            )
                            .height(22.0),
                        ])
                        .gap(8.0),
                    );
                    if let Some(rep) = live_reply {
                        ev_parts.push(
                            words(rep, 11.5, theme.foreground)
                                .lines(5)
                                .pad(6.0, 8.0, 6.0, 8.0)
                                .radius(6.0)
                                .background(theme.background),
                        );
                    }
                } else {
                    ev_parts.push(words(
                        if node.evidence.is_empty() {
                            self.say(
                                "尚未派发执行会话，点击节点上的「派发执行」即可创建独立子会话并回流证据。",
                                "No dispatched session yet — click Dispatch on this node to spawn a child session.",
                            )
                        } else {
                            &node.evidence
                        },
                        11.5,
                        theme.muted_foreground,
                    ));
                }
                // Interactive Dependency Wiring Bar (supports multi-parent & cross-stage skip edges)
                let dep_chips: Vec<Element> = room
                    .dag_nodes
                    .iter()
                    .filter(|cand| cand.id != node.id)
                    .map(|cand| {
                        let linked = node.depends_on.iter().any(|d| d == &cand.id);
                        let cyclic = !linked
                            && would_create_dag_cycle(&room.dag_nodes, &cand.id, &node.id);
                        let target_id = node.id.clone();
                        let dep_id = cand.id.clone();
                        row([words(
                            if linked {
                                format!("✓ {}", cand.id)
                            } else {
                                format!("+ {}", cand.id)
                            },
                            10.5,
                            if linked {
                                theme.info
                            } else if cyclic {
                                theme.muted_foreground.alpha(0.4)
                            } else {
                                theme.muted_foreground
                            },
                        )
                        .mono()
                        .medium()])
                        .hint(cand.title.clone())
                        .height(20.0)
                        .pad_x(6.0)
                        .radius(5.0)
                        .background(if linked {
                            theme.info.alpha(0.15)
                        } else {
                            theme.muted.alpha(0.4)
                        })
                        .hover(theme.accent)
                        .on_click(on(move |desk| {
                            let r = desk.mission.active_room_mut();
                            let already = r
                                .dag_nodes
                                .iter()
                                .find(|n| n.id == target_id)
                                .is_some_and(|n| n.depends_on.iter().any(|d| d == &dep_id));
                            if already {
                                if let Some(n) =
                                    r.dag_nodes.iter_mut().find(|n| n.id == target_id)
                                {
                                    n.depends_on.retain(|d| d != &dep_id);
                                }
                            } else if !would_create_dag_cycle(&r.dag_nodes, &dep_id, &target_id) {
                                if let Some(n) =
                                    r.dag_nodes.iter_mut().find(|n| n.id == target_id)
                                {
                                    n.depends_on.push(dep_id.clone());
                                }
                            } else {
                                let msg = desk
                                    .say("无法添加循环依赖", "Cannot add circular dependency")
                                    .to_owned();
                                desk.tell(msg, None);
                                return;
                            }
                            desk.save_goal_rooms();
                        }))
                    })
                    .collect();
                if !dep_chips.is_empty() {
                    let mut dep_row_items = vec![words(
                        self.say("前置依赖连边：", "Upstream Edges:"),
                        11.0,
                        theme.muted_foreground,
                    )
                    .medium()];
                    dep_row_items.extend(dep_chips);
                    ev_parts.push(row(dep_row_items).gap(5.0).wrap());
                }
                column(ev_parts)
                    .name("node evidence drawer")
                    .gap(6.0)
                    .padding(10.0)
                    .radius(10.0)
                    .border(theme.primary.alpha(0.4))
                    .background(theme.card)
            });

        let mut add_input = typed(
            theme,
            &self.mission.new_node_draft,
            self.say("新增 DAG 任务节点名称…", "Add new DAG mission node…"),
        );
        add_input.changed = Some(hears(|desk: &mut Self, txt| {
            desk.mission.new_node_draft = txt;
        }));
        let add_bar = row([
            boxed(theme, field(add_input).height(28.0)).grow(),
            button(
                theme,
                self.say("添加节点", "Add Node"),
                Kind::Secondary,
                on(|desk| {
                    let title = desk.mission.new_node_draft.trim().to_owned();
                    if title.is_empty() {
                        return;
                    }
                    desk.mission.new_node_draft.clear();
                    let r = desk.mission.active_room_mut();
                    let prev_id = r.dag_nodes.last().map(|n| n.id.clone());
                    let idx = r.dag_nodes.len() + 1;
                    let ag = r.roster.first().cloned().unwrap_or_else(|| "claude".into());
                    r.dag_nodes.push(DagNode {
                        id: format!("n{idx}"),
                        title,
                        depends_on: prev_id.into_iter().collect(),
                        assigned_agent: ag,
                        status: DagStatus::Pending,
                        evidence: String::new(),
                        session_id: None,
                    });
                    desk.save_goal_rooms();
                }),
            )
            .height(28.0),
        ])
        .gap(8.0);

        let dag_area = if room.dag_nodes.is_empty() {
            let zh = self.chinese;
            column([
                icon("point.3.connected.trianglepath.dotted", 28.0, theme.muted_foreground),
                words(
                    self.say(
                        "当前目标空间还没有任务节点",
                        "No DAG mission nodes yet in this Goal Room",
                    ),
                    13.5,
                    theme.foreground,
                )
                .semibold(),
                words(
                    self.say(
                        "在下方输入首个任务名称添加节点，或载入三阶段起步模板再按需修改。",
                        "Add your first node below, or load a 3-stage starter template and customize it.",
                    ),
                    12.0,
                    theme.muted_foreground,
                )
                .lines(2)
                .text_align(Align::Center),
                button(
                    theme,
                    self.say("加载三阶段模板", "Load 3-Stage Template"),
                    Kind::Secondary,
                    on(move |desk| {
                        let r = desk.mission.active_room_mut();
                        if !r.dag_nodes.is_empty() {
                            return;
                        }
                        let a1 = r.roster.first().cloned().unwrap_or_else(|| "claude".into());
                        let a2 = r.roster.get(1).cloned().unwrap_or_else(|| a1.clone());
                        r.dag_nodes = vec![
                            DagNode {
                                id: "n1".into(),
                                title: if zh {
                                    "调研现状与根因定位".into()
                                } else {
                                    "Audit Scope & Root Cause".into()
                                },
                                depends_on: Vec::new(),
                                assigned_agent: a1.clone(),
                                status: DagStatus::Pending,
                                evidence: String::new(),
                                session_id: None,
                            },
                            DagNode {
                                id: "n2".into(),
                                title: if zh {
                                    "核心实现与边界处理".into()
                                } else {
                                    "Core Implementation & Edge Cases".into()
                                },
                                depends_on: vec!["n1".into()],
                                assigned_agent: a2,
                                status: DagStatus::Pending,
                                evidence: String::new(),
                                session_id: None,
                            },
                            DagNode {
                                id: "n3".into(),
                                title: if zh {
                                    "测试验证与签收".into()
                                } else {
                                    "Verification & Sign-Off".into()
                                },
                                depends_on: vec!["n1".into(), "n2".into()],
                                assigned_agent: a1,
                                status: DagStatus::Pending,
                                evidence: String::new(),
                                session_id: None,
                            },
                        ];
                        desk.save_goal_rooms();
                    }),
                )
                .height(28.0),
            ])
            .name("dag empty state")
            .gap(8.0)
            .align(Align::Center)
            .padding(28.0)
            .radius(12.0)
            .border(theme.border)
            .background(theme.card.alpha(0.5))
            .grow()
        } else {
            sideways([dag_canvas]).padding(4.0).grow()
        };

        let mut dag_parts = vec![
            row([
                icon("point.3.connected.trianglepath.dotted", 14.0, theme.primary),
                words(
                    self.say(
                        "多智能体拓扑 DAG 任务画布（点击节点查看证据抽屉）",
                        "Topological Multi-Agent DAG Canvas (Click node for Evidence Drawer)",
                    ),
                    13.0,
                    theme.foreground,
                )
                .semibold()
                .grow(),
            ])
            .gap(6.0),
            dag_area,
        ];
        if let Some(ev) = evidence_drawer {
            dag_parts.push(ev);
        }
        dag_parts.push(add_bar);
        let dag_panel = column(dag_parts).gap(10.0).grow();

        column([
            row(room_chips)
                .name("goal room switcher")
                .gap(6.0)
                .pad(10.0, 20.0, 0.0, 20.0),
            row([living_spec, dag_panel])
                .gap(16.0)
                .stretch()
                .padding(16.0)
                .grow(),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_topological_dag_layers_accurately() {
        let state = MissionState::default();
        assert!(
            state.active_room().dag_nodes.is_empty(),
            "default room starts clean without fake placeholder nodes"
        );
        let nodes = vec![
            DagNode {
                id: "n1".into(),
                title: "Stage 1".into(),
                depends_on: vec![],
                assigned_agent: "claude".into(),
                status: DagStatus::Pending,
                evidence: String::new(),
                session_id: None,
            },
            DagNode {
                id: "n2".into(),
                title: "Stage 2".into(),
                depends_on: vec!["n1".into()],
                assigned_agent: "codex".into(),
                status: DagStatus::Pending,
                evidence: String::new(),
                session_id: None,
            },
            DagNode {
                id: "n3".into(),
                title: "Stage 3".into(),
                depends_on: vec!["n1".into(), "n2".into()],
                assigned_agent: "claude".into(),
                status: DagStatus::Pending,
                evidence: String::new(),
                session_id: None,
            },
        ];
        let layers = compute_dag_layers(&nodes);
        assert_eq!(layers.len(), 3);
        assert_eq!(layers[0], vec![0]);
        assert_eq!(layers[1], vec![1]);
        assert_eq!(layers[2], vec![2]);
    }

    #[test]
    fn builds_mesh_bezier_strokes_for_adjacent_parallel_and_skip_edges() {
        let nodes = vec![
            DagNode {
                id: "n1".into(),
                title: "Root".into(),
                depends_on: vec![],
                assigned_agent: "claude".into(),
                status: DagStatus::Done,
                evidence: String::new(),
                session_id: None,
            },
            DagNode {
                id: "n2a".into(),
                title: "Parallel A".into(),
                depends_on: vec!["n1".into()],
                assigned_agent: "codex".into(),
                status: DagStatus::Running,
                evidence: String::new(),
                session_id: None,
            },
            DagNode {
                id: "n2b".into(),
                title: "Parallel B".into(),
                depends_on: vec!["n1".into()],
                assigned_agent: "claude".into(),
                status: DagStatus::Pending,
                evidence: String::new(),
                session_id: None,
            },
            DagNode {
                id: "n3".into(),
                title: "Merge + Skip".into(),
                depends_on: vec!["n1".into(), "n2a".into(), "n2b".into()],
                assigned_agent: "claude".into(),
                status: DagStatus::Pending,
                evidence: String::new(),
                session_id: None,
            },
        ];
        let layers = compute_dag_layers(&nodes);
        assert_eq!(layers, vec![vec![0], vec![1, 2], vec![3]]);
        assert!(would_create_dag_cycle(&nodes, "n3", "n1"));
        assert!(!would_create_dag_cycle(&nodes, "n2a", "n2b"));

        let (strokes, w, h, top_pad) = build_dag_bezier_strokes(
            &nodes,
            &layers,
            Some("n3"),
            Rgba::hex(0x3b82f6),
            Rgba::hex(0x06b6d4),
        );
        // 5 directed edges * 3 strokes each (Ink curve + Dot + Line arrowhead) = 15 strokes
        assert_eq!(strokes.len(), 15);
        assert!(w > 700.0 && h > 300.0);
        assert!(top_pad >= 40.0, "skip edge reserves top headroom arch lane");
    }
}
