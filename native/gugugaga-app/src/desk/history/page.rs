//! The page of earlier conversations: the list on the left (with view options, grouping, sorting,
//! paginated search, and drag-to-resume), and the reader on the right.

use gugugaga_kit::element::*;
use gugugaga_kit::list::{List, RowHeight};
use gugugaga_kit::prose::highlight_spans;
use std::rc::Rc;

use super::{GroupBy, Scope, SearchSort, Session, SortBy, KEY};
use crate::backend::{local_time, now};
use crate::desk::agents;
use crate::desk::drag::Load;
use crate::desk::parts::*;
use crate::desk::sidebar::{ago, HEADER};
use crate::desk::Desk;

const LIST: f64 = 382.0;
const DAY: i64 = 86_400_000;

/// How long ago something was, as people say it: the number stands for a line above the list.
pub(in crate::desk) fn age(then: u64, now: u64) -> usize {
    let midnight = {
        let today = local_time(now);
        let passed = (today.tm_hour * 3600 + today.tm_min * 60 + today.tm_sec) as i64 * 1000;
        now as i64 - passed
    };
    match midnight - then as i64 {
        ..=0 => 0,
        it if it <= DAY => 1,
        it if it <= 7 * DAY => 2,
        it if it <= 30 * DAY => 3,
        _ => 4,
    }
}

/// A large number in a few letters.
pub(in crate::desk) fn short(count: u64) -> String {
    match count {
        0..1000 => count.to_string(),
        1000..1_000_000 => format!("{:.0}K", count as f64 / 1e3),
        _ => format!("{:.1}M", count as f64 / 1e6),
    }
}

/// Last two path segments (`a/b`), or Unknown location.
pub(in crate::desk) fn short_folder(folder: Option<&str>, chinese: bool) -> String {
    let Some(f) = folder
        .map(|s| s.trim_end_matches('/'))
        .filter(|s| !s.is_empty())
    else {
        return if chinese {
            "未知位置"
        } else {
            "Unknown location"
        }
        .to_owned();
    };
    let mut segs = f.rsplit('/').filter(|s| !s.is_empty());
    let last = segs.next().unwrap_or(f);
    match segs.next() {
        Some(prev) => format!("{prev}/{last}"),
        None => last.to_owned(),
    }
}

enum Line<'a> {
    Group {
        key: String,
        title: String,
        count: usize,
    },
    One(&'a Session),
    More,
    MoreMatches,
}

impl Desk {
    /// Group key & display title for a session under the current `group_by` mode.
    pub(in crate::desk) fn session_group(
        &self,
        session: &Session,
        now_ms: u64,
    ) -> (String, String) {
        match self.history.group_by {
            GroupBy::Date => {
                let a = age(session.at, now_ms);
                let title = [
                    self.say("今天", "Today"),
                    self.say("昨天", "Yesterday"),
                    self.say("7 天内", "Last 7 Days"),
                    self.say("30 天内", "Last 30 Days"),
                    self.say("更早", "Earlier"),
                ][a];
                (format!("date:{a}"), title.to_owned())
            }
            GroupBy::Agent => (
                format!("agent:{}", session.agent),
                agents::name(&session.agent),
            ),
            GroupBy::Folder => {
                let raw = session
                    .folder
                    .as_deref()
                    .map(|s| s.trim_end_matches('/'))
                    .unwrap_or("");
                (
                    format!("folder:{raw}"),
                    short_folder(session.folder.as_deref(), self.chinese),
                )
            }
            GroupBy::Project => {
                if let Some(folder) = session.folder.as_deref() {
                    if let Some(sp) = self.space_at(folder).and_then(|id| self.space(&id)) {
                        let owner = self.owner_name(sp);
                        return (format!("project:{owner}"), owner);
                    }
                }
                let f = short_folder(session.folder.as_deref(), self.chinese);
                (format!("folder:{f}"), f)
            }
        }
    }

    pub(in crate::desk) fn view_options_button(&self) -> Element {
        let theme = &self.theme;
        let active = self.history.active_option_count();
        let mut inside = vec![
            icon("slider.horizontal.3", 12.5, theme.muted_foreground),
            words(self.say("查看选项", "View options"), 12.0, theme.foreground).medium(),
        ];
        if active > 0 {
            inside.push(
                row([words(active.to_string(), 10.5, theme.primary_foreground).medium()])
                    .justify(Align::Center)
                    .size(16.0, 16.0)
                    .radius(8.0)
                    .background(theme.primary),
            );
        }
        row(inside)
            .name("view options")
            .gap(5.0)
            .height(26.0)
            .pad_x(8.0)
            .radius(6.0)
            .border(theme.border)
            .hover(theme.accent)
            .opens(menu(|desk| desk.view_options_menu()))
    }

    pub(in crate::desk) fn sort_button(&self) -> Element {
        let theme = &self.theme;
        let searching = !self.history.query.trim().is_empty();
        let lbl = if searching {
            match self.history.search_sort {
                SearchSort::Relevance => self.say("最相关", "Most relevant"),
                SearchSort::Newest => self.say("最新", "Newest"),
            }
        } else {
            match self.history.sort {
                SortBy::Updated => self.say("最后更新", "Last updated"),
                SortBy::Created => self.say("创建时间", "Created"),
            }
        };
        row([
            icon("arrow.up.arrow.down", 10.5, theme.muted_foreground),
            words(lbl, 11.5, theme.muted_foreground),
        ])
        .name("history sort")
        .gap(4.0)
        .height(22.0)
        .pad_x(6.0)
        .radius(5.0)
        .hover(theme.accent.alpha(0.6))
        .opens(menu(|desk| desk.sort_menu()))
    }

    pub(in crate::desk) fn history_page(&self) -> Element {
        let theme = &self.theme;
        let own = &self.history;
        let sessions = self.sessions_in_sight();
        let mut head = Vec::new();
        if self.sidebar_hidden {
            let show = on(|desk| desk.sidebar_hidden = false);
            let hint = self.say("显示侧栏", "Show sidebar");
            head.push(row([symbol(theme, "sidebar.left", hint, show)]).pad(0.0, 0.0, 0.0, 64.0));
        }
        let title = self.say("历史会话", "Session History");
        head.push(words(title, 13.5, theme.foreground).semibold());
        let count = words(sessions.len().to_string(), 11.0, theme.muted_foreground);
        let count = row([count]).pad(1.0, 6.0, 1.0, 6.0).radius(9.0);
        head.push(count.background(theme.muted));
        let scope = |which: Scope, zh, en| {
            let (active, title) = (own.scope == which, self.say(zh, en));
            let color = if active {
                theme.foreground
            } else {
                theme.muted_foreground
            };
            row([words(title, 12.0, color).medium()])
                .name(format!("scope {title}"))
                .height(24.0)
                .pad_x(9.0)
                .radius(6.0)
                .background_if(active, theme.accent)
                .hover(theme.accent.alpha(0.6))
                .on_click(on(move |desk| {
                    desk.history.scope = which;
                    desk.load_history_for(which);
                }))
        };
        head.push(
            row([
                scope(Scope::All, "全部", "All"),
                scope(Scope::Project, "当前项目", "This Project"),
                scope(Scope::Workspace, "当前工作区", "This Workspace"),
            ])
            .gap(2.0),
        );
        head.push(space().drags_window());
        head.push(self.view_options_button());
        head.push(if own.loading {
            row([spinner(14.0)]).justify(Align::Center).size(26.0, 26.0)
        } else {
            let hint = self.say("刷新会话历史", "Refresh Session History");
            symbol(theme, "arrow.clockwise", hint, on(Desk::load_history))
        });
        let head = row(head).height(HEADER + 6.0).gap(10.0).pad_x(14.0);
        let list = self.session_list(&sessions);
        let read = match self.chosen_session() {
            Some(session) => self.session_detail(session),
            None => self.no_session(),
        };
        column([
            head,
            line(theme.border),
            row([list, upright_line(theme.border), read.grow()])
                .stretch()
                .grow(),
        ])
        .background(theme.background)
    }

    fn session_list(&self, sessions: &[&Session]) -> Element {
        let theme = &self.theme;
        let own = &self.history;
        let hint = self.say("搜索会话", "Search sessions");
        let mut search = typed(theme, &own.query, hint);
        search.focused = true;
        search.changed = Some(hears(Desk::look_for_history));
        search.key = Some(Rc::new(|key| {
            let step = |by| crate::desk::enter(move |desk| desk.step_session(by));
            match key {
                Key::Down => step(1),
                Key::Up => step(-1),
                Key::Enter { .. } => crate::desk::enter(|desk| {
                    if let Some(session) = desk.chosen_session().cloned() {
                        desk.resume_session(&session, None);
                    }
                }),
                Key::Escape => crate::desk::enter(|desk| desk.look_for_history(String::new())),
                _ => return false,
            }
            true
        }));
        let mut inside = vec![
            icon("magnifyingglass", 13.0, theme.muted_foreground),
            field(search).name("history search"),
        ];
        if own.searching {
            inside.push(spinner(12.0));
        }
        let search = row(inside)
            .gap(6.0)
            .height(30.0)
            .pad_x(9.0)
            .radius(7.0)
            .background(theme.muted);

        let searching = !own.query.trim().is_empty();
        let total = own.all.len();
        let shown_len = sessions.len();
        let summary = if searching {
            if self.chinese {
                format!("{shown_len} 个结果")
            } else {
                format!("{shown_len} results")
            }
        } else if shown_len < total {
            if self.chinese {
                format!("{shown_len} / {total} 个会话")
            } else {
                format!("{shown_len} of {total} sessions")
            }
        } else if self.chinese {
            format!("{shown_len} 个会话")
        } else {
            format!("{shown_len} sessions")
        };
        let subbar = row([
            words(summary, 11.5, theme.muted_foreground),
            space(),
            self.sort_button(),
        ])
        .height(24.0)
        .pad_x(12.0);

        let mut banners: Vec<Element> = Vec::new();
        if searching && self.settings["aiVaultSearch"]["enabled"] == false {
            banners.push(
                row([
                    words(
                        self.say(
                            "仅匹配标题与详情。启用全文搜索可检索完整对话。",
                            "Matching titles and details only. Enable full-text search to index transcripts.",
                        ),
                        11.0,
                        theme.muted_foreground,
                    )
                    .lines(2)
                    .grow(),
                    button(
                        theme,
                        self.say("启用", "Enable"),
                        Kind::Secondary,
                        on(|desk| {
                            desk.client.ask(
                                "aiVault:setSearchEnabled",
                                vec![serde_json::Value::Null, serde_json::json!(true)],
                                |desk, _| {
                                    desk.change_settings(serde_json::json!({
                                        "aiVaultSearch": { "enabled": true, "historyDays": null }
                                    }));
                                    let q = desk.history.query.clone();
                                    desk.look_for_history(q);
                                },
                            );
                        }),
                    )
                    .height(22.0),
                ])
                .gap(6.0)
                .pad(6.0, 10.0, 6.0, 10.0)
                .radius(7.0)
                .background(theme.muted.alpha(0.6)),
            );
        }
        if searching && own.search_truncated {
            banners.push(
                words(
                    self.say(
                        "部分结果或匹配文本受到限制，请缩小搜索范围以获得更精确的结果",
                        "Some results or matching text were limited. Narrow your search for more precise results.",
                    ),
                    11.0,
                    theme.warning,
                )
                .lines(2)
                .pad(2.0, 10.0, 2.0, 10.0),
            );
        }
        if let Some(err) = &own.search_error {
            banners.push(
                row([
                    words(
                        self.say(
                            "无法搜索此计算机，请检查连接后重试",
                            "Could not search this computer. Check its connection and try again.",
                        ),
                        11.0,
                        theme.destructive,
                    )
                    .hint(err.clone())
                    .lines(2)
                    .grow(),
                    button(
                        theme,
                        self.say("重试", "Try again"),
                        Kind::Quiet,
                        on(|desk| {
                            let q = desk.history.query.clone();
                            desk.look_for_history(q);
                        }),
                    )
                    .height(22.0),
                ])
                .gap(4.0)
                .pad_x(10.0),
            );
        }
        if searching && own.found.is_empty() && !sessions.is_empty() && !own.searching {
            banners.push(
                words(
                    self.say(
                        "没有全文匹配项。正在显示标题或详细信息匹配的会话",
                        "No full-text matches. Showing sessions whose title or details match.",
                    ),
                    11.0,
                    theme.muted_foreground,
                )
                .lines(2)
                .pad(2.0, 10.0, 2.0, 10.0),
            );
        }

        let told = if let Some(error) = &own.refused {
            Some(error.as_str())
        } else if !sessions.is_empty() || own.searching {
            None
        } else if !own.known {
            Some(self.say("正在扫描会话", "Scanning sessions"))
        } else if own.all.is_empty() {
            Some(self.say("未找到智能体会话", "No agent sessions found"))
        } else if searching {
            Some(self.say("没有可显示的匹配会话", "No matching sessions to show."))
        } else {
            Some(self.say(
                "没有会话符合当前筛选条件",
                "No sessions match the current filters",
            ))
        };
        let shown = match told {
            Some(told) => column([words(told, 12.5, theme.muted_foreground)
                .lines(4)
                .text_align(Align::Center)])
            .padding(24.0)
            .grow(),
            None => self
                .session_rows(sessions)
                .opacity(if own.searching { 0.6 } else { 1.0 }),
        };
        let mut top_col = vec![row([search.grow()]).pad(10.0, 10.0, 4.0, 10.0), subbar];
        top_col.extend(banners);
        top_col.push(shown);
        column(top_col)
            .width(LIST)
            .background(theme.sidebar.alpha(if theme.dark { 0.45 } else { 0.5 }))
    }

    fn session_rows(&self, sessions: &[&Session]) -> Element {
        let (now_ms, own) = (now(), &self.history);
        let searching = !own.query.trim().is_empty();
        let mut lines: Vec<Line<'_>> = Vec::new();
        if searching {
            for s in sessions {
                lines.push(Line::One(s));
            }
            if own.search_has_more {
                lines.push(Line::MoreMatches);
            }
        } else {
            // Preserve group appearance order based on sorted sessions.
            let mut order: Vec<(String, String, Vec<&Session>)> = Vec::new();
            for s in sessions {
                let (gk, gt) = self.session_group(s, now_ms);
                if let Some(bucket) = order.iter_mut().find(|(k, _, _)| k == &gk) {
                    bucket.2.push(s);
                } else {
                    order.push((gk, gt, vec![s]));
                }
            }
            for (gk, gt, list) in order {
                let folded = own.folded_groups.contains(&gk);
                lines.push(Line::Group {
                    key: gk,
                    title: gt,
                    count: list.len(),
                });
                if !folded {
                    for s in list {
                        lines.push(Line::One(s));
                    }
                }
            }
            if own.depth != 0 && own.all.len() >= own.limit {
                lines.push(Line::More);
            }
        }

        let snippet = |session: &Session| {
            let mut found = own.found.iter();
            found.find(|it| it.id == session.id)?.found.as_deref()
        };
        let mut chosen = None;
        let mut parts = Vec::new();
        for (at, line) in lines.iter().enumerate() {
            parts.push(match line {
                Line::Group { key, title, count } => (
                    format!("grp {key}"),
                    28.0,
                    self.history_group_line(key, title, *count),
                ),
                Line::More => ("more".into(), 40.0, self.more_line()),
                Line::MoreMatches => ("more-matches".into(), 40.0, self.more_matches_line()),
                Line::One(session) => {
                    if own.chosen.as_ref() == Some(&session.id) {
                        chosen = Some(at);
                    }
                    let found = snippet(session);
                    let height = if found.is_some() { 92.0 } else { 58.0 };
                    let key = format!("{} {}", session.id, session.file);
                    (key, height, self.session_line(session, found, now_ms))
                }
            });
        }
        let keys: Vec<String> = parts.iter().map(|it| it.0.clone()).collect();
        let heights: Vec<f64> = parts.iter().map(|it| it.1).collect();
        let drawn: Vec<Element> = parts.into_iter().map(|it| it.2).collect();
        list(List {
            margin: 4.0,
            place: Some(Rc::clone(&own.place)),
            reveal: chosen.filter(|_| own.steps > 0).map(|at| (own.steps, at)),
            ..List::new(
                keys.len(),
                RowHeight::Each(Rc::new(move |at| heights[at])),
                move |at| keys[at].clone(),
                move |at| drawn[at].clone(),
            )
        })
        .name("sessions")
    }

    pub(in crate::desk) fn history_group_line(
        &self,
        key: &str,
        title: &str,
        count: usize,
    ) -> Element {
        let theme = &self.theme;
        let folded = self.history.folded_groups.contains(key);
        let k = key.to_owned();
        row([
            icon(
                if folded {
                    "chevron.right"
                } else {
                    "chevron.down"
                },
                9.5,
                theme.muted_foreground,
            ),
            words(title, 11.5, theme.muted_foreground).medium().shrink(),
            words(count.to_string(), 11.0, theme.muted_foreground.alpha(0.75)),
            space(),
        ])
        .gap(5.0)
        .height(28.0)
        .pad(4.0, 12.0, 0.0, 12.0)
        .hover(theme.accent.alpha(0.35))
        .on_click(on(move |desk| {
            if !desk.history.folded_groups.remove(&k) {
                desk.history.folded_groups.insert(k.clone());
            }
        }))
    }

    pub(in crate::desk) fn more_line(&self) -> Element {
        let title = self.say("显示更多会话", "Show more sessions");
        let more = button(&self.theme, title, Kind::Quiet, on(Desk::more_history));
        row([more]).justify(Align::Center).height(40.0)
    }

    pub(in crate::desk) fn more_matches_line(&self) -> Element {
        let title = self.say("加载更多匹配项", "Load more matches");
        let more = button(
            &self.theme,
            title,
            Kind::Quiet,
            on(Desk::load_more_history_matches),
        );
        row([more]).justify(Align::Center).height(40.0)
    }

    /// Where it was held, in the words of the sidebar if that is known there.
    pub(in crate::desk) fn session_place(&self, session: &Session) -> String {
        let Some(folder) = session.folder.as_deref() else {
            return String::new();
        };
        if let Some(space) = self.space_at(folder).and_then(|it| self.space(&it)) {
            let owner = self.owner_name(space);
            return format!("{owner} / {}", space.name);
        }
        folder.rsplit('/').next().unwrap_or(folder).to_owned()
    }

    pub(in crate::desk) fn highlighted_snippet(&self, text: &str) -> Element {
        let theme = &self.theme;
        let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let clipped: String = if collapsed.chars().count() > 96 {
            let mut s: String = collapsed.chars().take(95).collect();
            s.push('…');
            s
        } else {
            collapsed
        };
        let q = self.history.query.trim();
        let mut seen = 0usize;
        let spans = if q.is_empty() {
            vec![span(&clipped)]
        } else {
            highlight_spans(
                vec![span(&clipped)],
                q,
                None,
                &mut seen,
                theme.warning.alpha(0.45),
                theme.warning.alpha(0.3),
            )
        };
        rich(Rich {
            paragraphs: Rc::new(vec![Paragraph::new(spans, 11.5, 15.0)]),
            color: theme.foreground.alpha(0.85),
            links: theme.info,
            wraps: true,
            follow: None,
            picked: None,
            offer: None,
            menu: None,
        })
        .name("found in session")
    }

    fn session_line(&self, session: &Session, found: Option<&str>, now_ms: u64) -> Element {
        let theme = &self.theme;
        let chosen = self.history.chosen.as_ref() == Some(&session.id);
        let mut about =
            vec![words(self.session_place(session), 11.5, theme.muted_foreground).shrink()];
        if session.messages > 0 {
            let count = if self.chinese {
                format!("· {} 条消息", session.messages)
            } else {
                format!("· {} msgs", session.messages)
            };
            about.push(words(count, 11.5, theme.muted_foreground));
        } else if session.is_empty {
            about.push(words(
                self.say("· 未保存", "· Not saved"),
                11.0,
                theme.muted_foreground,
            ));
        }
        if session.helpers > 0 {
            let h = if self.chinese {
                format!("· {} 个子智能体", session.helpers)
            } else if session.helpers == 1 {
                "· 1 subagent".to_owned()
            } else {
                format!("· {} subagents", session.helpers)
            };
            about.push(words(h, 11.0, theme.muted_foreground));
        }
        if self.session_open_at(&session.id).is_some() {
            about.push(words(self.say("· 打开着", "· open"), 11.5, theme.success));
        }
        let mut parts = vec![
            row([
                words(&session.title, 13.0, theme.foreground)
                    .medium()
                    .grow(),
                words(
                    ago(self.chinese, session.at, now_ms),
                    11.0,
                    theme.muted_foreground,
                ),
            ])
            .gap(8.0),
            row(about).gap(4.0),
        ];
        if let Some(found) = found {
            parts.push(self.highlighted_snippet(found));
        }
        let (id, own) = (session.id.clone(), session.clone());
        let double = session.clone();
        let drag_session = session.clone();
        let mut card = row([
            row([agents::sign(theme, &session.agent, 16.0)]).height(18.0),
            column(parts).gap(3.0).grow(),
        ])
        .name(format!("session {}", session.title))
        .align(Align::Start)
        .gap(9.0)
        .pad(8.0, 10.0, 6.0, 10.0)
        .radius(8.0)
        .background_if(
            chosen,
            theme.accent.alpha(if theme.dark { 0.65 } else { 1.0 }),
        )
        .hover(theme.accent.alpha(0.5))
        .on_click(hears(move |desk: &mut Self, click: Click| {
            if click.count > 1 {
                desk.resume_session(&double, None);
            } else {
                desk.choose_session(&id);
            }
        }))
        .on_menu(menu(move |desk| desk.session_menu(&own)))
        .grow();
        if !session.is_empty {
            card = card.on_drag(hears(move |desk: &mut Self, drag: Drag| {
                desk.carry(
                    Load::Session(Box::new(drag_session.clone())),
                    &drag_session.title,
                    drag,
                );
            }));
        }
        row([card]).pad_x(6.0)
    }

    fn no_session(&self) -> Element {
        let theme = &self.theme;
        let said = self.say(
            "选一段对话来看。双击或按回车接着聊",
            "Choose a conversation to read. Double-click or press Return to go on with it",
        );
        column([
            icon("clock.arrow.circlepath", 30.0, theme.muted_foreground),
            words(said, 13.0, theme.muted_foreground),
        ])
        .gap(12.0)
        .align(Align::Center)
        .justify(Align::Center)
    }

    fn session_detail(&self, session: &Session) -> Element {
        let theme = &self.theme;
        let own = &self.history;
        let mut about: Vec<String> = vec![agents::name(&session.agent)];
        about.extend(session.model.clone());
        about.push(self.session_place(session));
        about.extend(session.branch.clone().map(|it| format!("⎇ {it}")));
        if session.messages > 0 {
            about.push(format!(
                "{} {}",
                session.messages,
                self.say("条消息", "messages")
            ));
        }
        if session.tokens > 0 {
            about.push(format!("{} tokens", short(session.tokens)));
        }
        about.push(ago(self.chinese, session.at, now()));
        about.retain(|it| !it.is_empty());
        let folder = session.folder.clone().unwrap_or_default();
        let is_open = self.session_open_at(&session.id).is_some();
        let title = if is_open {
            self.say("回到这段对话", "Go to It")
        } else {
            self.say("继续", "Go On")
        };
        let go = session.clone();
        let (ways, hands, more) = (session.clone(), session.clone(), session.clone());
        let opens = |sign: &str, hint: &str, items| {
            row([icon(sign, 14.0, theme.muted_foreground)])
                .name(hint)
                .hint(hint)
                .justify(Align::Center)
                .size(30.0, 30.0)
                .radius(7.0)
                .hover(theme.accent)
                .opens(items)
        };
        let head = row([
            agents::sign(theme, &session.agent, 22.0),
            column([
                words(&session.title, 15.0, theme.foreground).semibold(),
                words(about.join("  ·  "), 12.0, theme.muted_foreground).hint(folder),
            ])
            .gap(3.0)
            .grow(),
            button(
                theme,
                title,
                Kind::Primary,
                on(move |desk| desk.resume_session(&go, None)),
            ),
            opens(
                "chevron.down",
                self.say("继续的方式", "Ways to go on"),
                menu(move |desk| desk.ways_to_resume(&ways)),
            ),
            symbol(
                theme,
                "arrow.right.arrow.left",
                self.say("交接给智能体", "Hand off to agent"),
                on(move |desk| {
                    let ws = desk
                        .place_of(&hands)
                        .map(|it| it.0)
                        .or_else(|| desk.workspace.clone())
                        .unwrap_or_default();
                    desk.open_history_handoff(
                        ws,
                        hands.agent.clone(),
                        hands.title.clone(),
                        hands.folder.clone().unwrap_or_default(),
                        hands.id.clone(),
                        hands.file.clone(),
                    );
                }),
            ),
            opens(
                "ellipsis",
                self.say("更多操作", "More"),
                menu(move |desk| desk.session_menu(&more)),
            ),
        ])
        .gap(8.0)
        .pad(12.0, 14.0, 12.0, 18.0);
        let mut parts = vec![head, line(theme.border)];
        let helpers = own.helpers.get(&session.id).filter(|it| !it.is_empty());
        if let Some(helpers) = helpers {
            parts.push(self.helper_strip(helpers));
            parts.push(line(theme.border));
        }
        let sidebar = if self.sidebar_hidden {
            0.0
        } else {
            self.sidebar_width + 1.0
        };
        let width = (self.size.width - sidebar - LIST - 60.0).clamp(240.0, 820.0);
        parts.push(self.reader_page(KEY, width).grow());
        column(parts)
    }

    /// The conversations of helpers, and the way back from them.
    fn helper_strip(&self, helpers: &[Session]) -> Element {
        let theme = &self.theme;
        let read = self.history.helper.as_ref().map(|it| it.file.as_str());
        let chip = |title: &str, active: bool, act: Handler<Click>| {
            let color = if active {
                theme.foreground
            } else {
                theme.muted_foreground
            };
            row([words(title, 12.0, color).medium()])
                .name(format!("helper {title}"))
                .hint(title)
                .height(24.0)
                .max_width(230.0)
                .pad_x(9.0)
                .radius(6.0)
                .background_if(active, theme.accent)
                .hover(theme.accent.alpha(0.6))
                .on_click(act)
        };
        let main = self.say("主对话", "Main Conversation");
        let mut parts = vec![chip(
            main,
            read.is_none(),
            on(|desk| desk.read_helper(None)),
        )];
        parts.extend(helpers.iter().map(|it| {
            let own = it.clone();
            let act = on(move |desk| desk.read_helper(Some(own.clone())));
            chip(&it.title, read == Some(it.file.as_str()), act)
        }));
        row(parts).wrap().gap(4.0).pad(6.0, 14.0, 6.0, 14.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_by_day() {
        let now = 1_798_286_400_000;
        let ago = |hours: u64| age(now - hours * 3_600_000, now);
        assert_eq!(age(now, now), 0);
        assert_eq!(
            [ago(48), ago(24 * 8), ago(24 * 29), ago(24 * 90)],
            [2, 3, 3, 4]
        );
        assert!(ago(24) == 1);
        assert_eq!(
            [short(999), short(12_345), short(2_345_678)],
            ["999", "12K", "2.3M"]
        );
    }
}
