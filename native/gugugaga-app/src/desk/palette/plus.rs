//! What the `+` of a tab group finds: tabs, agents with their models, files, addresses and pages.

use gugugaga_kit::element::*;
use std::rc::Rc;

use super::{fit, Goal, Section};
use crate::desk::agents::{self, Start};
use crate::desk::files::Files;
use crate::desk::Desk;

impl Desk {
    /// Sections for the universal `+` search palette (tabs, create actions, agents+models, files, history, URLs, search).
    pub(super) fn new_tab_sections(
        &self,
        group: &str,
        files: &Files,
        query: &str,
        typed: &[String],
    ) -> Vec<Section> {
        let theme = &self.theme;
        let g = group.to_owned();
        let make_create = |id: &str,
                           sym: &str,
                           zh: &'static str,
                           en: &'static str,
                           key: &str,
                           act: Rc<dyn Fn(&mut Desk)>| {
            Goal {
                key: format!("nt-create-{id}"),
                sign: icon(sym, 14.0, theme.muted_foreground),
                title: self.say(zh, en).to_owned(),
                detail: String::new(),
                words: format!("{zh} {en} {id}"),
                tail: self.keymap.of(key),
                go: act,
            }
        };
        let g1 = g.clone();
        let g3 = g.clone();
        let g4 = g.clone();
        let create_all = vec![
            make_create(
                "terminal",
                "terminal",
                "新建终端",
                "New Terminal",
                "tab.newTerminal",
                Rc::new(move |desk| {
                    desk.focus_group(&g1);
                    desk.new_terminal();
                }),
            ),
            make_create(
                "markdown",
                "doc.text",
                "新建 Markdown",
                "New Markdown",
                "tab.newMarkdown",
                Rc::new(move |desk| {
                    desk.focus_group(&g3);
                    desk.new_markdown();
                }),
            ),
            make_create(
                "open-markdown",
                "folder",
                "打开 Markdown…",
                "Open Markdown…",
                "tab.openMarkdown",
                Rc::new(move |desk| {
                    desk.focus_group(&g4);
                    desk.open_markdown_files();
                }),
            ),
        ];

        // Empty query: create actions (Terminal first so Enter opens default terminal) + installed agents.
        if typed.is_empty() {
            let mut agent_goals = Vec::new();
            for kind in &self.installed {
                let (k, gh) = (kind.clone(), g.clone());
                let lbl = agents::name(kind);
                let tail = if self.default_agent().as_deref() == Some(kind.as_str()) {
                    self.keymap.of("tab.newAgent")
                } else {
                    self.keymap.of(&format!("tab.newAgent.{kind}"))
                };
                agent_goals.push(Goal {
                    key: format!("nt-ag-{kind}"),
                    sign: agents::sign(theme, kind, 14.0),
                    title: lbl,
                    detail: String::new(),
                    words: kind.clone(),
                    tail,
                    go: Rc::new(move |desk| {
                        desk.focus_group(&gh);
                        desk.open_agent(&k, Start::default());
                    }),
                });
            }
            let mut out = vec![
                Section::new(self.say("新建", "Create"), create_all),
                Section::new(self.say("智能体", "Agents"), agent_goals),
            ];
            out.retain(|s| !s.goals.is_empty());
            return out;
        }

        let mut sections: Vec<Section> = Vec::new();
        let q_trim = query.trim();

        // Explicit `?` prefix: ignore without built-in browser search.
        if q_trim.starts_with('?') {
            return sections;
        }

        // 1. Open tabs of current workspace (other tabs in all groups, up to 4).
        if let Some(ws) = self.workspace.as_deref() {
            if let Some(room) = self.rooms.get(ws) {
                let cur_tab = self.current_tab().map(|t| t.id.clone());
                let mut tab_hits: Vec<(u32, Goal)> = Vec::new();
                for (grp, tids) in &room.groups {
                    for tid in tids {
                        if cur_tab.as_deref() == Some(tid.as_str()) {
                            continue;
                        }
                        let Some(tab) = room.tabs.get(tid) else {
                            continue;
                        };
                        let tname = self.tab_title(tab);
                        let hay = format!("{} {}", tname, tab.entity).to_lowercase();
                        let Some(sc) = fit(typed, &tname.to_lowercase(), &hay) else {
                            continue;
                        };
                        let (grp_c, tid_c) = (grp.clone(), tid.clone());
                        let verb = self.say("切换到标签页", "Switch to tab");
                        tab_hits.push((
                            sc,
                            Goal {
                                key: format!("nt-tab-{tid}"),
                                sign: self.tab_sign(
                                    tab,
                                    14.0,
                                    crate::desk::room::kind_sign(&tab.kind),
                                ),
                                title: format!("{verb} · {tname}"),
                                detail: String::new(),
                                words: String::new(),
                                tail: String::new(),
                                go: Rc::new(move |desk| desk.show_tab(&grp_c, &tid_c)),
                            },
                        ));
                    }
                }
                tab_hits.sort_by_key(|it| std::cmp::Reverse(it.0));
                let tab_goals: Vec<Goal> = tab_hits.into_iter().take(4).map(|it| it.1).collect();
                if !tab_goals.is_empty() {
                    sections.push(Section::new(
                        self.say("打开的标签页", "Open tabs"),
                        tab_goals,
                    ));
                }
            }
        }

        // 2. Create actions matching query.
        let mut create_sec = Section::new(self.say("新建", "Create"), create_all);
        create_sec.narrow(typed);
        let has_create_hit = !create_sec.goals.is_empty();
        if has_create_hit {
            sections.push(create_sec);
        }

        // 3. Agents + model/effort combinations (up to 8).
        let mut agent_hits: Vec<(u32, Goal)> = Vec::new();
        let verb_launch = self.say("启动智能体", "Launch agent");
        for kind in &self.installed {
            let label = agents::name(kind);
            let low_label = label.to_lowercase();
            let cli_tag = if self.settings["agentDefaultSurface"] == "chat"
                && !self.chatting.contains(kind)
            {
                " (CLI)"
            } else {
                ""
            };
            if let Some(sc) = fit(typed, &low_label, &kind.to_lowercase()) {
                let (k, gh) = (kind.clone(), g.clone());
                agent_hits.push((
                    sc + 50,
                    Goal {
                        key: format!("nt-ag-{kind}"),
                        sign: agents::sign(theme, kind, 14.0),
                        title: format!("{verb_launch} · {label}{cli_tag}"),
                        detail: String::new(),
                        words: String::new(),
                        tail: String::new(),
                        go: Rc::new(move |desk| {
                            desk.focus_group(&gh);
                            desk.open_agent(&k, Start::default());
                        }),
                    },
                ));
            }
            for m in self.known_models(kind) {
                let mid = m["id"].as_str().unwrap_or_default();
                let mlbl = m["label"].as_str().unwrap_or(mid);
                if mid.is_empty() {
                    continue;
                }
                let efforts = m["efforts"].as_array().map(Vec::as_slice).unwrap_or(&[]);
                let matched_effort = efforts.iter().find_map(|e| {
                    let ev = e["value"].as_str()?;
                    let el = e["label"].as_str().unwrap_or(ev).to_lowercase();
                    let matches = typed.iter().any(|w| {
                        w == &ev.to_lowercase()
                            || w == &el
                            || (ev == "xhigh" && (w == "extra" || w == "xhigh"))
                    });
                    matches.then(|| ev.to_owned())
                });
                let hay = format!(
                    "{low_label} {kind} {} {} {}",
                    mid.to_lowercase(),
                    mlbl.to_lowercase(),
                    matched_effort.as_deref().unwrap_or("")
                );
                if let Some(sc) = fit(typed, &mlbl.to_lowercase(), &hay) {
                    let (k, gh, m_id, eff) = (
                        kind.clone(),
                        g.clone(),
                        mid.to_owned(),
                        matched_effort.clone(),
                    );
                    let detail = match &eff {
                        Some(ev) => {
                            format!("{mlbl} · {}", crate::desk::chat::effort_name(self, ev))
                        }
                        None => mlbl.to_owned(),
                    };
                    agent_hits.push((
                        sc,
                        Goal {
                            key: format!("nt-agm-{kind}-{mid}-{}", eff.as_deref().unwrap_or("")),
                            sign: agents::sign(theme, kind, 14.0),
                            title: format!("{verb_launch} · {label} · {detail}"),
                            detail: String::new(),
                            words: String::new(),
                            tail: String::new(),
                            go: Rc::new(move |desk| {
                                desk.focus_group(&gh);
                                desk.open_agent(
                                    &k,
                                    Start {
                                        runs: agents::Runs {
                                            model: Some(m_id.clone()),
                                            effort: eff.clone(),
                                            ..Default::default()
                                        },
                                        ..Default::default()
                                    },
                                );
                            }),
                        },
                    ));
                }
            }
        }
        agent_hits.sort_by_key(|it| std::cmp::Reverse(it.0));
        let agent_goals: Vec<Goal> = agent_hits.into_iter().take(8).map(|it| it.1).collect();
        if !agent_goals.is_empty() {
            sections.push(Section::new(self.say("智能体", "Agents"), agent_goals));
        }

        // 4. URL / host and files.
        let mut resource_goals: Vec<Goal> = Vec::new();
        let has_site = q_trim.starts_with("http://") || q_trim.starts_with("https://");
        if has_site {
            let url = q_trim.to_owned();
            let open_lbl = self.say("打开网址", "Open URL");
            resource_goals.push(Goal {
                key: format!("nt-url-{url}"),
                sign: icon("globe", 14.0, theme.muted_foreground),
                title: format!("{open_lbl} · {q_trim}"),
                detail: String::new(),
                words: String::new(),
                tail: String::new(),
                go: Rc::new(move |desk| desk.open_url(&url)),
            });
        }

        if q_trim.starts_with('/')
            && self.here().is_some_and(|h| h.host.is_none())
            && std::path::Path::new(q_trim).is_file()
        {
            let p = q_trim.to_owned();
            let lbl = self.say("打开文件", "Open file");
            resource_goals.push(Goal {
                key: format!("nt-abs-{p}"),
                sign: self.icons.file(theme, &p, 14.0),
                title: format!("{lbl} · {p}"),
                detail: String::new(),
                words: String::new(),
                tail: String::new(),
                go: Rc::new(move |desk| {
                    desk.open_document(&p, crate::desk::files::Opening::default());
                }),
            });
        }

        let root = self.here().map(|h| h.folder).unwrap_or_default();
        for rel in files.best(q_trim, 4) {
            let full = if root.is_empty() {
                rel.clone()
            } else {
                format!("{}/{rel}", root.trim_end_matches('/'))
            };
            let (dir, fname) = rel.rsplit_once('/').unwrap_or(("", &rel));
            let f_open = full.clone();
            resource_goals.push(Goal {
                key: format!("nt-file-{rel}"),
                sign: self.icons.file(theme, fname, 14.0),
                title: fname.to_owned(),
                detail: dir.to_owned(),
                words: String::new(),
                tail: String::new(),
                go: Rc::new(move |desk| {
                    desk.open_document(&f_open, crate::desk::files::Opening::default());
                }),
            });
        }

        if !has_create_hit
            && !has_site
            && !root.is_empty()
            && !q_trim.starts_with('/')
            && !q_trim.starts_with('~')
            && !q_trim.ends_with('/')
            && !q_trim.contains(char::is_whitespace)
            && !q_trim
                .split('/')
                .any(|seg| seg.is_empty() || seg == "." || seg == "..")
            && (q_trim.contains('/') || q_trim.contains('.') || q_trim.len() <= 2)
        {
            let full = format!("{}/{q_trim}", root.trim_end_matches('/'));
            if !std::path::Path::new(&full).exists() {
                let lbl = self.say("创建文件", "Create file");
                let target_path = full.clone();
                resource_goals.push(Goal {
                    key: format!("nt-mkfile-{q_trim}"),
                    sign: icon("doc.badge.plus", 14.0, theme.muted_foreground),
                    title: format!("{lbl} · {q_trim}"),
                    detail: String::new(),
                    words: String::new(),
                    tail: String::new(),
                    go: Rc::new(move |desk| {
                        if let Some(parent) = std::path::Path::new(&target_path).parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        if std::fs::write(&target_path, "").is_ok() {
                            desk.open_document(
                                &target_path,
                                crate::desk::files::Opening::default(),
                            );
                        }
                    }),
                });
            }
        }

        if !resource_goals.is_empty() {
            sections.push(Section::new(self.say("文件", "Files"), resource_goals));
        }
        sections
    }
}
