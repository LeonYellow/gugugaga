//! Bottom status bar: live provider quotas, active line Git blame, and process resource usage.

use gugugaga_kit::element::*;
use gugugaga_kit::menu::Item;
use gugugaga_kit::theme::Rgba;
use serde_json::{json, Value};
use std::collections::HashMap;

use super::agents::{art, name, sign};
use super::home::Home;
use super::parts::*;
use super::settings::usage::{price, short};
use super::settings::Page;
use super::sidebar::{left, since};
use super::Desk;
use crate::backend::now as now_ms;

pub const HEIGHT: f64 = 24.0;
const BAR_AND_LINE: f64 = HEIGHT + 1.0;

/// The least time between two counts of what was used up, and how long an agent's last words may take
/// to reach the disk.
const RECOUNT: u64 = 30_000;
const SETTLE: u64 = 1_500;

const PROVIDERS: [&str; 3] = ["claude", "codex", "antigravity"];
const DEFAULT_ITEMS: [&str; 5] = [
    "claude",
    "codex",
    "antigravity",
    "resource-usage",
    "git-blame",
];
/// Refresh cadence for the process-tree resource monitor (idle vs. open modal).
const RESOURCES_IDLE_MS: u64 = 15_000;
const RESOURCES_OPEN_MS: u64 = 3_000;

#[derive(Clone, Debug)]
struct BlameCommit {
    oid: String,
    author: String,
    email: String,
    time_ms: u64,
    summary: String,
}

#[derive(Clone, Debug, Default)]
struct BlameCache {
    loading: bool,
    unavailable: bool,
    head_oid: String,
    head_text: String,
    commits: Vec<BlameCommit>,
    /// Flat triples `(start_line_1based, line_count, commit_index)`.
    ranges: Vec<(usize, usize, usize)>,
}

impl BlameCache {
    /// The place among `commits` of the one that wrote a line.
    fn commit_of(&self, line: usize) -> Option<usize> {
        let &(_, _, at) = self
            .ranges
            .iter()
            .find(|&&(start, count, _)| line >= start && line < start.saturating_add(count))?;
        (at < self.commits.len()).then_some(at)
    }

    /// Its commits were read once, even when they are being read again.
    fn is_known(&self) -> bool {
        !self.unavailable && !self.head_oid.is_empty()
    }

    fn read(found: &Value) -> Self {
        let commits = found["commits"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| BlameCommit {
                oid: c["oid"].as_str().unwrap_or_default().to_owned(),
                author: c["author"].as_str().unwrap_or_default().to_owned(),
                email: c["authorEmail"].as_str().unwrap_or_default().to_owned(),
                time_ms: c["authorTime"].as_u64().unwrap_or(0),
                summary: c["summary"].as_str().unwrap_or_default().to_owned(),
            })
            .collect();
        let flat: Vec<usize> = found["ranges"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_u64().map(|n| n as usize))
            .collect();
        let ranges = flat
            .as_chunks::<3>()
            .0
            .iter()
            .map(|chunk| (chunk[0], chunk[1], chunk[2]))
            .collect();
        let (head_text, _) =
            super::editor::plain_lines(found["headText"].as_str().unwrap_or_default().to_owned());
        Self {
            loading: false,
            unavailable: false,
            head_oid: found["headOid"].as_str().unwrap_or_default().to_owned(),
            head_text,
            commits,
            ranges,
        }
    }
}

/// The line the caret is in, of which file, and the commit that file is compared with.
#[derive(Clone, Debug, PartialEq)]
struct Caret {
    file: (String, String),
    line: usize,
    head: String,
}

/// Who wrote a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Writer {
    /// By its place among the commits of the file.
    Commit(usize),
    /// It is not committed.
    Nobody,
    /// There is no line, only the end of the last one.
    Nothing,
}

#[derive(Default)]
pub struct ResourcesState {
    pub open: bool,
    pub loading: bool,
    scheduled: bool,
    killing_pid: Option<u32>,
    pub snapshot: Value,
}

pub struct StatusBarState {
    pub visible: bool,
    pub items: Vec<String>,
    /// `"compact"` or `"verbose"`.
    pub usage_mode: String,
    /// `"used"` or `"remaining"`.
    pub usage_display: String,
    pub limits_loading: bool,
    /// The spend is about to be read again, and when that was done last.
    limits_due: bool,
    limits_at: u64,
    pub resources: ResourcesState,
    blame: HashMap<(String, String), BlameCache>,
    /// Who wrote the line of the caret. Finding out compares the whole file with its last commit, which
    /// is too much for every time something is drawn.
    writer: Option<(Caret, Writer)>,
}

impl Default for StatusBarState {
    fn default() -> Self {
        Self {
            visible: true,
            items: DEFAULT_ITEMS.iter().map(|s| (*s).to_owned()).collect(),
            usage_mode: "compact".into(),
            usage_display: "used".into(),
            limits_loading: false,
            limits_due: false,
            limits_at: 0,
            resources: ResourcesState::default(),
            blame: HashMap::new(),
            writer: None,
        }
    }
}

impl StatusBarState {
    pub fn has(&self, item: &str) -> bool {
        self.items.iter().any(|it| it == item)
    }

    pub fn restore(&mut self, ui: &Value) {
        if let Some(visible) = ui["statusBarVisible"].as_bool() {
            self.visible = visible;
        }
        if let Some(items) = ui["statusBarItems"].as_array() {
            self.items = items
                .iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect();
        }
        if let Some(mode) = ui["statusBarUsageMode"].as_str() {
            if matches!(mode, "compact" | "verbose") {
                self.usage_mode = mode.to_owned();
            }
        }
        if let Some(display) = ui["usagePercentageDisplay"].as_str() {
            if matches!(display, "used" | "remaining") {
                self.usage_display = display.to_owned();
            }
        }
    }

    pub fn keep(&self, ui: &mut Value) {
        if let Some(map) = ui.as_object_mut() {
            map.insert("statusBarVisible".into(), json!(self.visible));
            map.insert("statusBarItems".into(), json!(self.items));
            map.insert("statusBarUsageMode".into(), json!(self.usage_mode));
            map.insert("usagePercentageDisplay".into(), json!(self.usage_display));
        }
    }

    pub fn toggle_item(&mut self, id: &str) {
        if let Some(at) = self.items.iter().position(|it| it == id) {
            self.items.remove(at);
        } else {
            self.items.push(id.to_owned());
        }
    }

    /// How much of a plan is left is shown, and not how much was used.
    pub fn shows_left(&self) -> bool {
        self.usage_display == "remaining"
    }

    pub fn shows_blame(&self) -> bool {
        self.visible && self.has("git-blame")
    }
}

fn format_pct(used_percent: f64, remaining: bool) -> (f64, String) {
    let clamped = used_percent.clamp(0.0, 100.0);
    let shown = if remaining { 100.0 - clamped } else { clamped };
    (clamped, format!("{shown:.0}%"))
}

fn bar_color(theme: &gugugaga_kit::theme::Theme, used: f64) -> Rgba {
    if used >= 90.0 {
        theme.destructive
    } else if used >= 75.0 {
        theme.warning
    } else {
        theme.primary
    }
}

fn window_label(chinese: bool, minutes: f64, fallback: &'static str) -> String {
    if minutes >= 10080.0 - 60.0 {
        if chinese { "7天" } else { "7d" }.into()
    } else if minutes >= 1440.0 - 30.0 {
        let days = (minutes / 1440.0).round() as u64;
        if chinese {
            format!("{days}天")
        } else {
            format!("{days}d")
        }
    } else if minutes >= 60.0 {
        let hours = (minutes / 60.0).round() as u64;
        if chinese {
            format!("{hours}时")
        } else {
            format!("{hours}h")
        }
    } else {
        fallback.into()
    }
}

fn provider_headline_window(entry: &Value) -> Option<&Value> {
    let session = entry.get("session").filter(|v| v.is_object());
    let weekly = entry.get("weekly").filter(|v| v.is_object());
    match (session, weekly) {
        (Some(s), Some(w)) => {
            let su = s["usedPercent"].as_f64().unwrap_or(0.0);
            let wu = w["usedPercent"].as_f64().unwrap_or(0.0);
            Some(if wu > su { w } else { s })
        }
        (Some(s), None) => Some(s),
        (None, Some(w)) => Some(w),
        (None, None) => entry["buckets"].as_array().and_then(|buckets| {
            buckets.iter().filter(|b| b.is_object()).max_by(|a, b| {
                let ua = a["usedPercent"].as_f64().unwrap_or(0.0);
                let ub = b["usedPercent"].as_f64().unwrap_or(0.0);
                ua.total_cmp(&ub)
            })
        }),
    }
}

fn has_provider_data(entry: &Value) -> bool {
    if !entry.is_object() {
        return false;
    }
    entry["session"].is_object()
        || entry["weekly"].is_object()
        || entry["buckets"].as_array().is_some_and(|b| !b.is_empty())
        || entry["apiSpend"]["costUsd"]
            .as_f64()
            .is_some_and(|v| v > 0.0)
        || entry["extraUsage"]["enabled"] == true
}

fn short_group_name(raw: &str) -> String {
    raw.strip_suffix(" Models")
        .or_else(|| raw.strip_suffix(" models"))
        .unwrap_or(raw)
        .replace(" and ", " & ")
}

impl Desk {
    pub(super) fn status_bar_height(&self) -> f64 {
        if self.status_bar.visible {
            BAR_AND_LINE
        } else {
            0.0
        }
    }

    pub(super) fn toggle_status_bar(&mut self) {
        self.status_bar.visible = !self.status_bar.visible;
        self.remember();
    }

    /// Asks the agents themselves how much of a plan is left.
    fn refresh_limits(&mut self) {
        self.status_bar.limits_loading = true;
        self.client.ask("rateLimits:refresh", vec![], |desk, told| {
            desk.status_bar.limits_loading = false;
            match told {
                Ok(limits) => desk.settings_view.usage.limits = limits,
                Err(error) => desk.complain(error),
            }
        });
    }

    /// Reads again what was used up, which `rateLimits:update` then tells. That can take a second for
    /// a long conversation, so agents that finish shortly after each other share it.
    pub(super) fn recount_limits(&mut self) {
        if !self.status_bar.visible || std::mem::replace(&mut self.status_bar.limits_due, true) {
            return;
        }
        let since = now_ms().saturating_sub(self.status_bar.limits_at);
        let wait = RECOUNT.saturating_sub(since).max(SETTLE);
        self.later(std::time::Duration::from_millis(wait), |desk| {
            (desk.status_bar.limits_due, desk.status_bar.limits_at) = (false, now_ms());
            desk.client
                .tell("rateLimits:refreshOnOwnerReturn", Value::Null);
        });
    }

    pub(super) fn show_what_is_left(&mut self, on: bool) {
        self.status_bar.usage_display = if on { "remaining" } else { "used" }.into();
        self.remember();
    }

    pub(super) fn load_status_limits(&mut self) {
        self.client.ask("rateLimits:get", vec![], |desk, told| {
            if let Ok(value) = told {
                desk.settings_view.usage.limits = value;
            }
        });
    }

    /// Something was committed in a folder.
    pub(super) fn forget_blame(&mut self, folder: &str) {
        self.status_bar.blame.retain(|(root, _), _| root != folder);
        self.status_bar.writer = None;
    }

    /// A text is another one now, so its lines may be elsewhere.
    pub(super) fn forget_writer(&mut self) {
        self.status_bar.writer = None;
    }

    /// Finds out who wrote the line the caret is in, unless that is known.
    pub(super) fn follow_caret(&mut self) {
        let inline = self.settings["editorInlineBlame"] == true;
        if !self.status_bar.shows_blame() && !inline {
            if let Some(editor) = self.current_editor() {
                editor.set_aside(None);
            }
            return;
        }
        let Some((home, path, line, head)) = self.caret_place() else {
            if let Some(editor) = self.current_editor() {
                editor.set_aside(None);
            }
            return;
        };
        let file = (home.folder.clone(), path);
        self.ask_who_wrote(&home, &file, head);
        let Some(known) = self.status_bar.blame.get(&file).filter(|it| it.is_known()) else {
            if let Some(editor) = self.current_editor() {
                editor.set_aside(None);
            }
            return;
        };
        let caret = Caret {
            file,
            line,
            head: known.head_oid.clone(),
        };
        if matches!(&self.status_bar.writer, Some(it) if it.0 == caret) {
            if inline {
                if let Some((_, writer)) = self.status_bar.writer {
                    self.sync_inline_blame(line, writer, known);
                }
            }
            return;
        }
        let Some(text) = self.current_document().and_then(|it| it.text()) else {
            return;
        };
        let was = super::editor::line_before(&known.head_text, &text, line);
        let writer = match was.and_then(|it| known.commit_of(it)) {
            Some(commit) => Writer::Commit(commit),
            None if line > text.lines().count() => Writer::Nothing,
            None => Writer::Nobody,
        };
        if inline {
            self.sync_inline_blame(line, writer, known);
        } else if let Some(editor) = self.current_editor() {
            editor.set_aside(None);
        }
        self.status_bar.writer = Some((caret, writer));
    }

    fn sync_inline_blame(&self, line: usize, writer: Writer, known: &BlameCache) {
        let Some(editor) = self.current_editor() else {
            return;
        };
        let note = match writer {
            Writer::Commit(at) => known.commits.get(at).map(|c| {
                let when = since(self.chinese, c.time_ms, now_ms());
                format!("{}, {when} · {}", c.author, c.summary)
            }),
            Writer::Nobody => Some(self.say("未提交", "Not committed yet").into()),
            Writer::Nothing => None,
        };
        editor.set_aside(note.map(|text| (line.saturating_sub(1), text)));
    }

    fn ask_who_wrote(&mut self, home: &Home, file: &(String, String), known_head: Option<String>) {
        let key = file.clone();
        let needs_fetch = match self.status_bar.blame.get(&key) {
            None => true,
            Some(entry) if entry.loading => false,
            Some(entry) if entry.unavailable => {
                known_head.as_deref().is_some_and(|h| h != entry.head_oid)
            }
            Some(entry) => known_head
                .as_deref()
                .is_some_and(|h| !h.is_empty() && h != entry.head_oid),
        };
        if !needs_fetch {
            return;
        }
        let sent_oid = self
            .status_bar
            .blame
            .get(&key)
            .map(|e| e.head_oid.clone())
            .filter(|s| !s.is_empty());
        let open = self.known_files();
        self.status_bar.blame.retain(|it, _| open.contains(it));
        let slot = self.status_bar.blame.entry(key.clone()).or_default();
        slot.loading = true;
        let mut req = json!({ "filePath": key.1 });
        if let Some(oid) = sent_oid {
            req["knownHeadOid"] = json!(oid);
        }
        let request = home.of_git(req);
        self.ask_anew(
            format!("status-blame:{}:{}", key.0, key.1),
            "git:blame",
            request,
            move |desk, answer| {
                let Ok(found) = answer else {
                    if let Some(entry) = desk.status_bar.blame.get_mut(&key) {
                        entry.loading = false;
                        entry.unavailable = true;
                    }
                    return;
                };
                match found["kind"].as_str() {
                    Some("ready") => {
                        desk.status_bar.blame.insert(key, BlameCache::read(&found));
                    }
                    Some("unchanged") => {
                        if let Some(entry) = desk.status_bar.blame.get_mut(&key) {
                            entry.loading = false;
                        }
                    }
                    _ => {
                        desk.status_bar.blame.insert(
                            key,
                            BlameCache {
                                loading: false,
                                unavailable: true,
                                head_oid: known_head.unwrap_or_default(),
                                ..BlameCache::default()
                            },
                        );
                    }
                }
            },
        );
    }

    pub(super) fn status_bar(&self) -> Option<Element> {
        if !self.status_bar.visible {
            return None;
        }
        let theme = &self.theme;
        let mut parts = vec![self.status_usage_segment()];
        parts.push(space());
        if let Some(blame) = self.status_blame_segment() {
            parts.push(blame);
        }
        if self.status_bar.has("resource-usage") {
            parts.push(self.status_resources_segment());
        }
        let bar = row(parts)
            .key("status-bar")
            .name("status-bar")
            .height(HEIGHT)
            .pad_x(10.0)
            .gap(10.0)
            .background(theme.sidebar)
            .on_menu(menu(Desk::status_bar_visibility_menu));
        Some(bar)
    }

    fn status_usage_segment(&self) -> Element {
        let theme = &self.theme;
        let limits = &self.settings_view.usage.limits;
        let remaining = self.status_bar.shows_left();
        let verbose = self.status_bar.usage_mode == "verbose";
        let mut chips = Vec::new();
        for provider in PROVIDERS {
            if !self.status_bar.has(provider) {
                continue;
            }
            let entry = &limits[provider];
            if !has_provider_data(entry) {
                continue;
            }
            let mut inner = vec![sign(theme, provider, 12.0)];
            if let Some(win) = provider_headline_window(entry) {
                if verbose {
                    let mut segs = Vec::new();
                    for (key, fallback) in [("session", "5h"), ("weekly", "7d")] {
                        let Some(w) = entry.get(key).filter(|v| v.is_object()) else {
                            continue;
                        };
                        let (used, pct) =
                            format_pct(w["usedPercent"].as_f64().unwrap_or(0.0), remaining);
                        let label = window_label(
                            self.chinese,
                            w["windowMinutes"].as_f64().unwrap_or(0.0),
                            fallback,
                        );
                        segs.push(format!("{label} {pct}"));
                        if key == "session" {
                            let share = if remaining { 100.0 - used } else { used };
                            let fill = share / 100.0 * 36.0;
                            inner.push(
                                row([row([])
                                    .width(fill)
                                    .height(4.0)
                                    .radius(2.0)
                                    .background(bar_color(theme, used))])
                                .width(36.0)
                                .height(4.0)
                                .radius(2.0)
                                .background(theme.border),
                            );
                        }
                    }
                    let left = if remaining {
                        self.say(" 剩", " left")
                    } else {
                        ""
                    };
                    let told = format!("{}{left}", segs.join(" · "));
                    inner.push(words(told, 11.0, theme.muted_foreground));
                } else {
                    let (used, pct) =
                        format_pct(win["usedPercent"].as_f64().unwrap_or(0.0), remaining);
                    let suffix = if remaining {
                        self.say(" 剩", " left")
                    } else {
                        ""
                    };
                    let color = if used >= 90.0 {
                        theme.destructive
                    } else if used >= 75.0 {
                        theme.warning
                    } else {
                        theme.muted_foreground
                    };
                    inner.push(words(format!("{pct}{suffix}"), 11.0, color));
                }
                if entry["extraUsage"]["enabled"] == true {
                    if let Some(balance) = entry["extraUsage"]["balance"].as_f64() {
                        inner.push(words(
                            format!("· {}", price(balance)),
                            11.0,
                            theme.muted_foreground,
                        ));
                    }
                }
            } else if let Some(cost) = entry["apiSpend"]["costUsd"].as_f64().filter(|c| *c > 0.0) {
                inner.push(words(price(cost), 11.0, theme.muted_foreground));
            }
            chips.push(row(inner).gap(4.0));
        }
        if chips.is_empty() {
            chips.push(
                row([
                    icon("chart.bar", 11.0, theme.muted_foreground),
                    words(self.say("额度", "Quota"), 11.0, theme.muted_foreground),
                ])
                .gap(4.0),
            );
        }
        let cluster = row(chips)
            .name("status-usage")
            .hint(self.say("查看实时额度与 API 花费", "View live quotas and API spend"))
            .gap(10.0)
            .height(20.0)
            .pad_x(6.0)
            .radius(4.0)
            .hover(theme.accent)
            .opens(menu(Desk::status_usage_menu));
        let refresh = if self.status_bar.limits_loading {
            row([spinner(10.0)]).justify(Align::Center).size(18.0, 18.0)
        } else {
            row([icon("arrow.clockwise", 10.5, theme.muted_foreground)])
                .name("status-usage-refresh")
                .hint(self.say("刷新额度", "Refresh quotas"))
                .justify(Align::Center)
                .size(18.0, 18.0)
                .radius(4.0)
                .hover(theme.accent)
                .on_click(on(Self::refresh_limits))
        };
        row([cluster, refresh]).gap(2.0)
    }

    fn status_usage_menu(&self) -> Vec<Item> {
        let limits = &self.settings_view.usage.limits;
        let remaining = self.status_bar.shows_left();
        let now = now_ms();
        let mut items = Vec::new();
        for provider in PROVIDERS {
            let entry = &limits[provider];
            if !has_provider_data(entry) {
                continue;
            }
            let title = entry["planType"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|plan| format!("{} · {plan}", name(provider)))
                .unwrap_or_else(|| name(provider));
            let mut details = Vec::new();
            let format_win = |w: &Value, label: String| {
                let (_, pct) = format_pct(w["usedPercent"].as_f64().unwrap_or(0.0), remaining);
                let reset = w["resetsAt"]
                    .as_u64()
                    .filter(|t| *t > now)
                    .map(|t| {
                        let span = left(self.chinese, now, t);
                        if self.chinese {
                            format!(" · {span}后重置")
                        } else {
                            format!(" · resets in {span}")
                        }
                    })
                    .unwrap_or_default();
                let word = if remaining {
                    self.say("剩余", "left")
                } else {
                    self.say("已用", "used")
                };
                format!("{label}: {word} {pct}{reset}")
            };
            let agy_buckets = entry["buckets"]
                .as_array()
                .filter(|b| provider == "antigravity" && !b.is_empty());
            if let Some(buckets) = agy_buckets {
                let mut order: Vec<String> = Vec::new();
                let mut grouped: HashMap<String, Vec<String>> = HashMap::new();
                for b in buckets {
                    if !b.is_object() {
                        continue;
                    }
                    let group = short_group_name(b["group"].as_str().unwrap_or("Antigravity"));
                    let label = window_label(
                        self.chinese,
                        b["windowMinutes"].as_f64().unwrap_or(0.0),
                        "5h",
                    );
                    if !grouped.contains_key(&group) {
                        order.push(group.clone());
                    }
                    grouped.entry(group).or_default().push(format_win(b, label));
                }
                for group in order {
                    if let Some(parts) = grouped.get(&group) {
                        details.push(format!("{group} {}", parts.join(" · ")));
                    }
                }
            } else {
                for (key, fallback) in [("session", "5h"), ("weekly", "7d")] {
                    let Some(w) = entry.get(key).filter(|v| v.is_object()) else {
                        continue;
                    };
                    let label = window_label(
                        self.chinese,
                        w["windowMinutes"].as_f64().unwrap_or(0.0),
                        fallback,
                    );
                    details.push(format_win(w, label));
                }
                for b in entry["buckets"].as_array().into_iter().flatten() {
                    if b.is_object() {
                        let id = b["id"].as_str().unwrap_or("extra");
                        let label = match id {
                            "seven_day_opus" => "Opus 7d",
                            "seven_day_sonnet" => "Sonnet 7d",
                            other => other,
                        };
                        details.push(format_win(b, label.to_owned()));
                    }
                }
            }
            if let Some(cost) = entry["apiSpend"]["costUsd"].as_f64().filter(|c| *c > 0.0) {
                let tok = short(entry["apiSpend"]["tokens"].as_f64().unwrap_or(0.0));
                let spent = price(cost);
                details.push(if self.chinese {
                    format!("今日费用 {spent} · {tok} tokens")
                } else {
                    format!("Today {spent} · {tok} tokens")
                });
            }
            if entry["extraUsage"]["enabled"] == true {
                if let Some(balance) = entry["extraUsage"]["balance"].as_f64() {
                    let spent = price(balance);
                    details.push(if self.chinese {
                        format!("额外额度余额 {spent}")
                    } else {
                        format!("Extra credits {spent}")
                    });
                }
            }
            items.push(
                item(title, |desk| desk.open_settings(Page::Usage))
                    .art(art(provider))
                    .about(details.join("  "))
                    .into(),
            );
        }
        if items.is_empty() {
            items.push(
                item(self.say("暂无额度数据", "No quota data yet"), |_| {})
                    .enabled(false)
                    .into(),
            );
        }
        items.push(Item::Line);
        items.push(
            item(
                self.say("立即刷新额度", "Refresh Quota Now"),
                Self::refresh_limits,
            )
            .symbol("arrow.clockwise")
            .into(),
        );
        let verbose = self.status_bar.usage_mode == "verbose";
        items.push(
            item(
                self.say("详细显示（含进度条）", "Detailed View (with bar)"),
                |desk| {
                    desk.status_bar.usage_mode = if desk.status_bar.usage_mode == "verbose" {
                        "compact".into()
                    } else {
                        "verbose".into()
                    };
                    desk.remember();
                },
            )
            .checked(verbose)
            .into(),
        );
        items.push(
            item(
                self.say("显示剩余比例", "Show Remaining Percentage"),
                |desk| {
                    desk.show_what_is_left(!desk.status_bar.shows_left());
                },
            )
            .checked(remaining)
            .into(),
        );
        items.push(Item::Line);
        items.push(
            item(
                self.say("打开用量统计…", "Usage Details & History…"),
                |desk| desk.open_settings(Page::Usage),
            )
            .symbol("chart.bar")
            .into(),
        );
        items.push(
            item(
                self.say("管理 Agent 与账号…", "Manage Agents…"),
                |desk| desk.open_settings(Page::Agents),
            )
            .symbol("sparkles")
            .into(),
        );
        items
    }

    fn status_blame_segment(&self) -> Option<Element> {
        if !self.status_bar.shows_blame() {
            return None;
        }
        let (home, path, ..) = self.caret_place()?;
        let file = (home.folder.clone(), path);
        let known = self.status_bar.blame.get(&file)?;
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let segment = |said: String| {
            row([
                icon("clock.arrow.circlepath", 11.0, quiet),
                words(said, 11.0, quiet).lines(1),
            ])
            .name("status-blame")
            .gap(4.0)
            .height(20.0)
            .max_width(260.0)
            .pad_x(6.0)
            .radius(4.0)
        };
        if !known.is_known() {
            let reads = known.loading && !known.unavailable;
            return reads
                .then(|| segment(self.say("读取提交…", "Reading commits…").into()).opacity(0.6));
        }
        let (caret, writer) = self.status_bar.writer.as_ref()?;
        if caret.file != file {
            return None;
        }
        let commit = match writer {
            Writer::Commit(at) => known.commits.get(*at)?,
            Writer::Nobody => {
                let said = self.say("未提交的更改", "Uncommitted changes");
                return Some(segment(said.into()));
            }
            Writer::Nothing => return None,
        };
        let when = since(self.chinese, commit.time_ms, now_ms());
        let email = match commit.email.as_str() {
            "" => String::new(),
            email => format!(" <{email}>"),
        };
        let short = commit.oid.get(..8).unwrap_or(&commit.oid);
        let foot = self.say("点击查看这次提交", "Click to see this commit");
        let tip = format!(
            "{}{email}\n{short} · {}\n{foot}",
            commit.author, commit.summary
        );
        let oid = commit.oid.clone();
        Some(
            segment(format!("{} · {when}", commit.author))
                .hint(tip)
                .hover(theme.accent)
                .on_click(on(move |desk| desk.look_at_commit(&home, &oid, true))),
        )
    }

    /// What the bar can show, each to be ticked.
    fn status_bar_choices(&self) -> Vec<Item> {
        let one = |id: &'static str, title: &str| -> Item {
            let turn = item(title, move |desk| {
                desk.status_bar.toggle_item(id);
                desk.remember();
            });
            turn.checked(self.status_bar.has(id)).into()
        };
        let quota = self.say("额度", "Quota");
        let of = |id: &'static str| one(id, &format!("{} {quota}", name(id)));
        let mut items: Vec<Item> = PROVIDERS.into_iter().map(of).collect();
        items.extend([
            Item::Line,
            one("git-blame", "Git Blame"),
            one("resource-usage", self.say("进程资源", "Resources")),
        ]);
        items
    }

    fn status_bar_visibility_menu(&self) -> Vec<Item> {
        let mut items = self.status_bar_choices();
        let hide = item(
            self.say("隐藏状态栏", "Hide Status Bar"),
            Self::toggle_status_bar,
        );
        items.extend([Item::Line, hide.symbol("eye.slash").into()]);
        items
    }

    pub(super) fn status_bar_settings_part(&self) -> Element {
        let theme = &self.theme;
        let title = self.say("显示状态栏", "Show the Status Bar");
        let on = switch(Switch {
            on: self.status_bar.visible,
            enabled: true,
            changed: Some(hears(|desk, on: bool| {
                if desk.status_bar.visible != on {
                    desk.toggle_status_bar();
                }
            })),
        });
        let about = self.say(
            "窗口底部的一行，也能在“显示”菜单里开关",
            "The line at the bottom of the window. The View menu has it too",
        );
        let mut rows = vec![self.settings_row(title, about, vec![on.name(title)])];
        if self.status_bar.visible {
            let title = self.say("显示哪些内容", "What It Shows");
            let shown = self.status_bar.items.iter();
            let known = ["git-blame", "resource-usage"];
            let shown =
                shown.filter(|it| known.contains(&it.as_str()) || PROVIDERS.contains(&it.as_str()));
            let count = shown.count();
            let all = known.len() + PROVIDERS.len();
            let told = words(format!("{count} / {all}"), 12.5, theme.foreground);
            let choose = chooser(theme, title, vec![told], menu(Self::status_bar_choices));
            let about = self.say("右键状态栏也能选", "Right-clicking the bar offers the same");
            rows.push(self.settings_row(title, about, vec![choose]));
        }
        self.settings_part(self.say("状态栏", "Status Bar"), rows)
    }

    pub(super) fn begin_resources(&mut self) {
        self.refresh_resources();
        self.schedule_resources_tick();
    }

    fn schedule_resources_tick(&mut self) {
        if self.status_bar.resources.scheduled {
            return;
        }
        self.status_bar.resources.scheduled = true;
        let wait = if self.status_bar.resources.open {
            RESOURCES_OPEN_MS
        } else {
            RESOURCES_IDLE_MS
        };
        self.later(std::time::Duration::from_millis(wait), |desk| {
            desk.status_bar.resources.scheduled = false;
            if desk.status_bar.resources.open
                || (desk.status_bar.visible && desk.status_bar.has("resource-usage"))
            {
                desk.refresh_resources();
            }
            desk.schedule_resources_tick();
        });
    }

    pub(super) fn refresh_resources(&mut self) {
        if self.status_bar.resources.loading {
            return;
        }
        self.status_bar.resources.loading = true;
        self.client.ask("resources:snapshot", vec![], |desk, told| {
            desk.status_bar.resources.loading = false;
            if let Ok(value) = told {
                desk.status_bar.resources.snapshot = value;
            }
        });
    }

    fn open_resources_modal(&mut self) {
        let was_open = self.status_bar.resources.open;
        if was_open {
            self.status_bar.resources.open = false;
            return;
        }
        self.uncover();
        self.status_bar.resources.open = true;
        self.refresh_resources();
        self.schedule_resources_tick();
    }

    fn kill_resource_process(&mut self, pid: u32, proc_name: String) {
        if self.status_bar.resources.killing_pid.is_some() {
            return;
        }
        self.status_bar.resources.killing_pid = Some(pid);
        self.client.ask(
            "resources:kill",
            vec![json!({ "pid": pid })],
            move |desk, told| {
                desk.status_bar.resources.killing_pid = None;
                match told {
                    Ok(_) => {
                        let msg = if desk.chinese {
                            format!("已终止子进程 {proc_name} (PID {pid})")
                        } else {
                            format!("Terminated {proc_name} (PID {pid})")
                        };
                        desk.tell(msg, None);
                        desk.refresh_resources();
                    }
                    Err(error) => desk.complain(error),
                }
            },
        );
    }

    fn status_resources_segment(&self) -> Element {
        let theme = &self.theme;
        let snap = &self.status_bar.resources.snapshot;
        let total_mb = snap["totalRssMb"].as_f64();
        let total_cpu = snap["totalCpu"].as_f64().unwrap_or(0.0);
        let label = match total_mb {
            Some(mb) if mb >= 1024.0 => format!("{:.1} GB", mb / 1024.0),
            Some(mb) => format!("{:.0} MB", mb),
            None => "-- MB".into(),
        };
        let color = match total_mb {
            Some(mb) if mb >= 4096.0 => theme.destructive,
            Some(mb) if mb >= 2048.0 => theme.warning,
            _ => theme.muted_foreground,
        };
        let tip = if self.chinese {
            format!("进程树资源监控 · CPU {total_cpu:.1}% · 点击查看详情或终止子进程")
        } else {
            format!("Process resource monitor · CPU {total_cpu:.1}% · Click to inspect or terminate children")
        };
        row([icon("memorychip", 11.0, color), words(label, 11.0, color)])
            .name("status-resources")
            .hint(tip)
            .gap(4.0)
            .height(20.0)
            .pad_x(6.0)
            .radius(4.0)
            .hover(theme.accent)
            .on_click(on(Self::open_resources_modal))
    }

    pub(super) fn resources_modal_layer(&self) -> Option<Element> {
        if !self.status_bar.resources.open {
            return None;
        }
        let theme = &self.theme;
        let snap = &self.status_bar.resources.snapshot;
        let total_procs = snap["totalProcesses"].as_u64().unwrap_or(0);
        let total_cpu = snap["totalCpu"].as_f64().unwrap_or(0.0);
        let total_mb = snap["totalRssMb"].as_f64().unwrap_or(0.0);
        let mem_text = if total_mb >= 1024.0 {
            format!("{:.2} GB", total_mb / 1024.0)
        } else {
            format!("{:.1} MB", total_mb)
        };

        let refresh_btn = if self.status_bar.resources.loading {
            row([spinner(12.0)]).justify(Align::Center).size(26.0, 26.0)
        } else {
            row([icon("arrow.clockwise", 12.5, theme.muted_foreground)])
                .name("resources-refresh")
                .hint(self.say("刷新进程树", "Refresh process tree"))
                .justify(Align::Center)
                .size(26.0, 26.0)
                .radius(6.0)
                .hover(theme.accent)
                .on_click(on(Self::refresh_resources))
        };
        let close_btn = row([icon("xmark", 12.0, theme.muted_foreground)])
            .name("resources-close")
            .hint(self.say("关闭", "Close"))
            .justify(Align::Center)
            .size(26.0, 26.0)
            .radius(6.0)
            .hover(theme.accent)
            .on_click(on(Self::uncover));

        let header = row([
            icon("memorychip", 15.0, theme.primary),
            words(
                self.say("进程树资源监控", "Process Resource Monitor"),
                14.5,
                theme.foreground,
            )
            .semibold(),
            space(),
            refresh_btn,
            close_btn,
        ])
        .gap(8.0);

        let summary_text = if self.chinese {
            format!("总内存 {mem_text} · 总 CPU {total_cpu:.1}% · {total_procs} 个进程")
        } else {
            format!("Total Memory {mem_text} · CPU {total_cpu:.1}% · {total_procs} processes")
        };
        let summary = row([
            words(summary_text, 12.0, theme.muted_foreground),
            space(),
            words(
                self.say(
                    "仅允许终止 Agent 与子进程",
                    "Only agents & child processes can be terminated",
                ),
                11.0,
                theme.muted_foreground,
            ),
        ])
        .pad(8.0, 10.0, 8.0, 10.0)
        .radius(8.0)
        .background(theme.sidebar);

        let mut group_blocks = Vec::new();
        for group in snap["groups"].as_array().into_iter().flatten() {
            let id = group["id"].as_str().unwrap_or_default();
            let procs = group["processes"].as_array();
            let count = procs.map_or(0, Vec::len);
            if count == 0 && id != "app" {
                continue;
            }
            let (group_icon, group_title) = match id {
                "app" => ("macwindow", self.say("咕咕嘎嘎主程序", "Gugugaga Main")),
                "terminal-host" => ("terminal", self.say("独立终端宿主", "Terminal Host")),
                "agents" => ("sparkles", self.say("活跃 Agent CLI", "Active Agents")),
                _ => (
                    "puzzlepiece.extension",
                    self.say("MCP 与子进程", "MCP & Subprocesses"),
                ),
            };
            let g_cpu = group["cpu"].as_f64().unwrap_or(0.0);
            let g_mb = group["rssMb"].as_f64().unwrap_or(0.0);
            let g_mem = if g_mb >= 1024.0 {
                format!("{:.2} GB", g_mb / 1024.0)
            } else {
                format!("{:.1} MB", g_mb)
            };

            let mut rows = vec![row([
                icon(group_icon, 12.0, theme.primary),
                words(format!("{group_title} ({count})"), 12.0, theme.foreground).semibold(),
                space(),
                words(format!("CPU {g_cpu:.1}%"), 11.0, theme.muted_foreground),
                words(g_mem, 11.0, theme.foreground).semibold(),
            ])
            .gap(6.0)
            .pad(6.0, 10.0, 6.0, 10.0)
            .background(theme.sidebar)];

            for proc_item in procs.into_iter().flatten() {
                let pid = proc_item["pid"].as_u64().unwrap_or(0) as u32;
                let proc_name = proc_item["name"].as_str().unwrap_or("process").to_owned();
                let command = proc_item["command"].as_str().unwrap_or_default().to_owned();
                let p_cpu = proc_item["cpu"].as_f64().unwrap_or(0.0);
                let p_mb = proc_item["rssMb"].as_f64().unwrap_or(0.0);
                let killable = proc_item["killable"] == true;
                let killing = self.status_bar.resources.killing_pid == Some(pid);

                let left = column([
                    row([
                        words(&proc_name, 12.0, theme.foreground)
                            .semibold()
                            .lines(1),
                        words(format!("PID {pid}"), 10.5, theme.muted_foreground),
                    ])
                    .gap(6.0),
                    words(command, 10.5, theme.muted_foreground).lines(1),
                ])
                .gap(2.0)
                .stretch()
                .grow();

                let mut right = vec![
                    words(format!("{p_cpu:.1}%"), 11.0, theme.muted_foreground),
                    words(format!("{p_mb:.1} MB"), 11.5, theme.foreground),
                ];
                if killable {
                    let kill_name = proc_name.clone();
                    let label = if killing {
                        self.say("终止中…", "Stopping…")
                    } else {
                        self.say("终止", "Kill")
                    };
                    let btn = row([words(label, 11.0, theme.destructive).semibold()])
                        .name(format!("resources-kill-{pid}"))
                        .pad(3.0, 8.0, 3.0, 8.0)
                        .radius(5.0)
                        .border(theme.destructive.alpha(0.35))
                        .hover(theme.destructive.alpha(0.12))
                        .on_click(on(move |desk| {
                            desk.kill_resource_process(pid, kill_name.clone());
                        }));
                    right.push(btn);
                } else {
                    right.push(
                        words(
                            self.say("受保护", "Protected"),
                            10.5,
                            theme.muted_foreground,
                        )
                        .pad(2.0, 6.0, 2.0, 6.0),
                    );
                }

                rows.push(line(theme.border));
                rows.push(
                    row([left, row(right).gap(10.0)])
                        .gap(10.0)
                        .pad(7.0, 10.0, 7.0, 10.0),
                );
            }

            group_blocks.push(
                column(rows)
                    .stretch()
                    .radius(8.0)
                    .border(theme.border)
                    .background(theme.background),
            );
        }

        if group_blocks.is_empty() {
            group_blocks.push(
                row([words(
                    self.say("正在采集进程树信息…", "Collecting process tree…"),
                    12.5,
                    theme.muted_foreground,
                )])
                .justify(Align::Center)
                .pad(24.0, 12.0, 24.0, 12.0),
            );
        }

        let body = scroll([column(group_blocks).gap(10.0).stretch()]).up_to(380.0);

        let panel = column([header, summary, body])
            .stretch()
            .gap(12.0)
            .width(580.0)
            .pad(16.0, 18.0, 16.0, 18.0);

        Some(floating_at(theme, "resources-modal", panel, 64.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_and_formats_status_bar_state() {
        let mut state = StatusBarState::default();
        assert!(state.visible);
        assert!(state.has("resource-usage"));
        state.restore(&json!({
            "statusBarVisible": false,
            "statusBarItems": ["codex", "git-blame"],
            "statusBarUsageMode": "verbose",
            "usagePercentageDisplay": "remaining",
        }));
        assert!(!state.visible);
        assert!(state.has("codex"));
        assert!(!state.has("resource-usage"));
        assert_eq!(state.usage_mode, "verbose");
        assert_eq!(state.usage_display, "remaining");

        state.toggle_item("resource-usage");
        assert!(state.has("resource-usage"));
        let mut out = json!({});
        state.keep(&mut out);
        assert_eq!(out["statusBarVisible"], json!(false));
        assert_eq!(out["statusBarUsageMode"], json!("verbose"));
        assert_eq!(out["usagePercentageDisplay"], json!("remaining"));

        assert_eq!(format_pct(42.4, false), (42.4, "42%".into()));
        assert_eq!(format_pct(42.4, true), (42.4, "58%".into()));
    }

    #[test]
    fn maps_blame_ranges_to_commits() {
        let cache = BlameCache::read(&json!({
            "headOid": "abcdef123456",
            "headText": "a\r\nb\r\nc\r\n",
            "commits": [
                { "oid": "111", "author": "Ada", "authorEmail": "a@x", "authorTime": 1000, "summary": "init" },
                { "oid": "222", "author": "Lin", "authorEmail": "l@x", "authorTime": 2000, "summary": "next" }
            ],
            "ranges": [1, 2, 0, 3, 1, 1]
        }));
        assert_eq!(cache.head_text, "a\nb\nc\n");
        let author = |line| {
            cache
                .commit_of(line)
                .map(|it| cache.commits[it].author.as_str())
        };
        assert_eq!(author(1), Some("Ada"));
        assert_eq!(author(2), Some("Ada"));
        assert_eq!(author(3), Some("Lin"));
        assert_eq!(author(4), None);
    }
}
