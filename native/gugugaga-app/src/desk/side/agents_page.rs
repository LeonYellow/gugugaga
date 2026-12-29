//! Right-panel `智能体 / Agents` tab (`vault`): narrow session history scoped to Workspace / Project / All,
//! reusing `HistoryState` with view options, sorting, collapsible inline details, subagents, and drag-to-resume.

use gugugaga_kit::element::*;
use std::rc::Rc;

use crate::backend::now;
use crate::desk::agents;
use crate::desk::drag::Load;
use crate::desk::history::{Scope, Session};
use crate::desk::home::Home;
use crate::desk::parts::*;
use crate::desk::sidebar::ago;
use crate::desk::Desk;

impl Desk {
    pub(super) fn side_agents_page(&self, _home: &Home) -> Element {
        let theme = &self.theme;
        let own = &self.history;
        let scope = own.panel_scope;
        let sessions = self.sessions_for_scope(scope);
        let searching = !own.query.trim().is_empty();

        // Header: title + new session + view options + refresh
        let head = row([
            words(
                self.say("智能体会话历史", "Agent Session History"),
                12.5,
                theme.foreground,
            )
            .semibold()
            .grow(),
            symbol(
                theme,
                "square.and.pencil",
                self.say("在当前工作区新建会话", "New Session in Workspace"),
                on(Desk::new_workspace_session_here),
            ),
            self.view_options_button(),
            if own.loading {
                row([spinner(12.0)]).justify(Align::Center).size(24.0, 24.0)
            } else {
                symbol(
                    theme,
                    "arrow.clockwise",
                    self.say("刷新会话历史", "Refresh Session History"),
                    on(Desk::load_history),
                )
            },
        ])
        .gap(4.0)
        .pad(8.0, 8.0, 4.0, 10.0);

        // Scope segments (default Workspace)
        let scope_btn = |which: Scope, zh: &'static str, en: &'static str| {
            let active = scope == which;
            let title = self.say(zh, en);
            row([words(
                title,
                11.5,
                if active {
                    theme.foreground
                } else {
                    theme.muted_foreground
                },
            )
            .medium()])
            .name(format!("panel scope {title}"))
            .justify(Align::Center)
            .height(22.0)
            .grow()
            .radius(5.0)
            .background_if(active, theme.accent)
            .hover(theme.accent.alpha(0.5))
            .on_click(on(move |desk| {
                desk.history.panel_scope = which;
                desk.load_history_for(which);
            }))
        };
        let scopes = row([
            scope_btn(Scope::Workspace, "工作区", "Workspace"),
            scope_btn(Scope::Project, "项目", "Project"),
            scope_btn(Scope::All, "全部", "All"),
        ])
        .gap(2.0)
        .padding(2.0)
        .radius(7.0)
        .border(theme.border)
        .background(theme.background.alpha(0.5));

        // Search input
        let mut search = typed(theme, &own.query, self.say("搜索会话", "Search sessions"));
        search.changed = Some(hears(Desk::look_for_history));
        search.key = Some(Rc::new(|key| {
            if matches!(key, Key::Escape) {
                crate::desk::enter(|desk| desk.look_for_history(String::new()));
                return true;
            }
            false
        }));
        let mut s_parts = vec![
            icon("magnifyingglass", 12.0, theme.muted_foreground),
            field(search).name("agents panel search"),
        ];
        if own.searching {
            s_parts.push(spinner(11.0));
        }
        let search_box = row(s_parts)
            .gap(6.0)
            .height(28.0)
            .pad_x(8.0)
            .radius(7.0)
            .background(theme.muted);

        // Count & Sort bar
        let shown_len = sessions.len();
        let total = own.all.len();
        let count_lbl = if searching {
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
        let bar = row([
            words(count_lbl, 11.0, theme.muted_foreground),
            space(),
            self.sort_button(),
        ])
        .height(22.0)
        .pad_x(10.0);

        let body = if let Some(err) = &own.refused {
            words(err, 12.0, theme.destructive)
                .lines(4)
                .padding(16.0)
                .grow()
        } else if sessions.is_empty() && !own.searching {
            let empty = if !own.known {
                self.say("正在扫描会话", "Scanning sessions")
            } else if own.all.is_empty() {
                self.say("未找到智能体会话", "No agent sessions found")
            } else if searching {
                self.say("没有可显示的匹配会话", "No matching sessions to show.")
            } else {
                self.say(
                    "没有会话符合当前筛选条件",
                    "No sessions match the current filters",
                )
            };
            column([words(empty, 12.0, theme.muted_foreground)
                .lines(3)
                .text_align(Align::Center)])
            .padding(24.0)
            .grow()
        } else {
            let now_ms = now();
            let mut rows_ui: Vec<Element> = Vec::new();
            if searching {
                for s in &sessions {
                    let snip = own
                        .found
                        .iter()
                        .find(|h| h.id == s.id)
                        .and_then(|h| h.found.as_deref());
                    rows_ui.push(self.side_session_row(s, snip, now_ms));
                }
                if own.search_has_more {
                    rows_ui.push(self.more_matches_line());
                }
            } else {
                let mut order: Vec<(String, String, Vec<&Session>)> = Vec::new();
                for s in &sessions {
                    let (gk, gt) = self.session_group(s, now_ms);
                    if let Some(bucket) = order.iter_mut().find(|(k, _, _)| k == &gk) {
                        bucket.2.push(s);
                    } else {
                        order.push((gk, gt, vec![s]));
                    }
                }
                for (gk, gt, list) in order {
                    let folded = own.folded_groups.contains(&gk);
                    rows_ui.push(self.history_group_line(&gk, &gt, list.len()));
                    if !folded {
                        for s in list {
                            rows_ui.push(self.side_session_row(s, None, now_ms));
                        }
                    }
                }
                if own.depth != 0 && own.all.len() >= own.limit {
                    rows_ui.push(self.more_line());
                }
            }
            scroll([column(rows_ui).gap(4.0).pad(2.0, 6.0, 12.0, 6.0)])
                .opacity(if own.searching { 0.6 } else { 1.0 })
                .grow()
        };

        column([
            head,
            row([scopes.grow()]).pad(2.0, 8.0, 4.0, 8.0),
            row([search_box.grow()]).pad(2.0, 8.0, 4.0, 8.0),
            bar,
            line(theme.border),
            body,
        ])
        .name("agents panel")
    }

    fn side_session_row(&self, session: &Session, snippet: Option<&str>, now_ms: u64) -> Element {
        let theme = &self.theme;
        let expanded = self.history.expanded_side.as_deref() == Some(session.id.as_str());
        let is_open = self.session_open_at(&session.id).is_some();

        let title_str = if session.title.is_empty() {
            agents::name(&session.agent)
        } else {
            session.title.clone()
        };
        let preview = session
            .last_preview
            .as_ref()
            .map(|(is_user, s)| {
                let who = if *is_user {
                    self.say("你", "You")
                } else {
                    self.say("智能体", "Agent")
                };
                format!("{who}: {s}")
            })
            .unwrap_or_else(|| {
                self.say("没有可用的对话预览", "No conversation preview available")
                    .to_owned()
            });

        let mut meta = vec![
            agents::sign(theme, &session.agent, 12.5),
            words(agents::name(&session.agent), 11.0, theme.muted_foreground),
        ];
        if is_open {
            meta.push(row([]).size(6.0, 6.0).radius(3.0).background(theme.success));
        }
        if session.messages > 0 {
            let m = if self.chinese {
                format!("{} 条消息", session.messages)
            } else {
                format!("{} msgs", session.messages)
            };
            meta.push(words(m, 10.5, theme.muted_foreground));
        }
        if session.helpers > 0 {
            let h = if self.chinese {
                format!("{} 个子智能体", session.helpers)
            } else if session.helpers == 1 {
                "1 subagent".to_owned()
            } else {
                format!("{} subagents", session.helpers)
            };
            meta.push(words(h, 10.5, theme.muted_foreground));
        }
        meta.push(space());
        meta.push(words(
            ago(self.chinese, session.at, now_ms),
            10.5,
            theme.muted_foreground,
        ));

        let s_menu = session.clone();
        let s_toggle = session.clone();
        let mut head_row = row([
            words(&title_str, 12.5, theme.foreground).medium().grow(),
            icon(
                if expanded {
                    "chevron.down"
                } else {
                    "chevron.right"
                },
                9.5,
                theme.muted_foreground,
            ),
            row([icon("ellipsis", 12.0, theme.muted_foreground)])
                .name(self.say("更多操作", "More Actions"))
                .justify(Align::Center)
                .size(20.0, 20.0)
                .radius(5.0)
                .hover(theme.accent)
                .opens(menu(move |desk| desk.session_menu(&s_menu))),
        ])
        .gap(4.0);
        if !session.is_empty {
            let s_drag = session.clone();
            head_row = head_row
                .hint(self.say("拖动以在新标签页中恢复", "Drag to resume in a new tab"))
                .on_drag(hears(move |desk: &mut Self, drag: Drag| {
                    desk.carry(Load::Session(Box::new(s_drag.clone())), &s_drag.title, drag);
                }));
        }

        let mut card_parts = vec![
            head_row,
            if let Some(snip) = snippet {
                self.highlighted_snippet(snip)
            } else {
                words(preview, 11.5, theme.muted_foreground).lines(2)
            },
            row(meta).gap(5.0),
        ];

        if expanded {
            let mut actions: Vec<Element> = Vec::new();
            let s_cur = session.clone();
            actions.push(
                button(
                    theme,
                    self.say("在新标签页中恢复", "Resume in New Tab"),
                    Kind::Primary,
                    on(move |desk| desk.resume_session_in_current(&s_cur, None)),
                )
                .height(24.0),
            );
            if self.chat_can_go_on(session) || self.chat_of.contains_key(&session.id) {
                let s_ch = session.clone();
                actions.push(
                    button(
                        theme,
                        self.say("在新聊天中恢复", "Resume in New Chat"),
                        Kind::Secondary,
                        on(move |desk| desk.resume_session(&s_ch, Some(true))),
                    )
                    .height(24.0),
                );
            }
            let s_tm = session.clone();
            actions.push(
                button(
                    theme,
                    self.say("在新终端中恢复", "Resume in New Terminal"),
                    Kind::Secondary,
                    on(move |desk| desk.resume_session(&s_tm, Some(false))),
                )
                .height(24.0),
            );
            let s_ho = session.clone();
            actions.push(
                button(
                    theme,
                    self.say("交接给智能体", "Hand off to agent"),
                    Kind::Quiet,
                    on(move |desk| {
                        let ws = desk
                            .place_of(&s_ho)
                            .map(|it| it.0)
                            .or_else(|| desk.workspace.clone())
                            .unwrap_or_default();
                        desk.open_history_handoff(
                            ws,
                            s_ho.agent.clone(),
                            s_ho.title.clone(),
                            s_ho.folder.clone().unwrap_or_default(),
                            s_ho.id.clone(),
                            s_ho.file.clone(),
                        );
                    }),
                )
                .height(24.0),
            );
            if !session.file.is_empty() && !session.file.contains('#') {
                let s_log = session.clone();
                actions.push(
                    button(
                        theme,
                        self.say("查看日志", "View Log"),
                        Kind::Quiet,
                        on(move |desk| desk.open_session_log(&s_log)),
                    )
                    .height(24.0),
                );
            }
            card_parts.push(line(theme.border));
            card_parts.push(row(actions).gap(5.0).wrap());

            // First user prompt with Copy
            if let Some(first_p) = self
                .history
                .first_prompts
                .get(&session.id)
                .filter(|s| !s.trim().is_empty())
            {
                let cp = first_p.clone();
                card_parts.push(
                    column([
                        row([
                            words(
                                self.say("首次提示", "First prompt"),
                                10.5,
                                theme.muted_foreground,
                            )
                            .semibold()
                            .grow(),
                            symbol(
                                theme,
                                "doc.on.doc",
                                self.say("复制", "Copy"),
                                on(move |desk| {
                                    gugugaga_kit::clipboard::write(&cp);
                                    let msg = desk.say("已复制", "Copied").to_owned();
                                    desk.tell(msg, None);
                                }),
                            )
                            .size(18.0, 18.0),
                        ]),
                        words(first_p, 11.5, theme.foreground).lines(3),
                    ])
                    .gap(3.0)
                    .pad(6.0, 8.0, 6.0, 8.0)
                    .radius(6.0)
                    .background(theme.muted.alpha(0.45)),
                );
            }

            // Subagents list
            if let Some(subs) = self
                .history
                .helpers
                .get(&session.id)
                .filter(|list| !list.is_empty())
            {
                let sub_title = if self.chinese {
                    format!("子智能体 ({})", subs.len())
                } else {
                    format!("Subagents ({})", subs.len())
                };
                let mut sub_rows = vec![words(sub_title, 10.5, theme.muted_foreground).semibold()];
                for sub in subs {
                    let sub_log = sub.clone();
                    sub_rows.push(
                        row([
                            words(&sub.title, 11.5, theme.foreground).grow(),
                            words(format!("{}", sub.messages), 10.5, theme.muted_foreground),
                            button(
                                theme,
                                self.say("查看日志", "View Log"),
                                Kind::Quiet,
                                on(move |desk| desk.open_session_log(&sub_log)),
                            )
                            .height(20.0),
                        ])
                        .gap(4.0),
                    );
                }
                card_parts.push(column(sub_rows).gap(3.0));
            }
        }

        let s_menu2 = session.clone();
        column(card_parts)
            .key(format!("side-sess-{}", session.id))
            .name(format!("side session {title_str}"))
            .gap(5.0)
            .pad(8.0, 9.0, 8.0, 9.0)
            .radius(8.0)
            .border(if expanded {
                theme.border
            } else {
                theme.border.alpha(0.55)
            })
            .background(if expanded {
                theme.card
            } else {
                theme.background.alpha(0.45)
            })
            .hover(theme.accent.alpha(0.35))
            .on_click(on(move |desk| {
                let is_same = desk.history.expanded_side.as_deref() == Some(s_toggle.id.as_str());
                if is_same {
                    desk.history.expanded_side = None;
                } else {
                    desk.history.expanded_side = Some(s_toggle.id.clone());
                    desk.fetch_first_prompt(&s_toggle);
                    desk.fetch_subagents_for(&s_toggle);
                }
            }))
            .on_menu(menu(move |desk| desk.session_menu(&s_menu2)))
    }
}
