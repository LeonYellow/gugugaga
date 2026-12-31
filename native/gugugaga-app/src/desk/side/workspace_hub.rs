//! Batch 5 Right-Sidebar Workspace Intelligence:
//! - Per-Turn Workspace Change Log (`change-log`)
//! - Workspace Deliverables Gallery (`delivered-list`) with `过滤验证截图` toggle
//! - Project Agent Memory Panel (`AGENTS.md`, `CLAUDE.md`, `GEMINI.md`, `.gugugaga/memory/`).

use gugugaga_kit::element::*;
use serde_json::json;
use std::collections::HashSet;
use std::path::Path;

use crate::desk::chat::extras::{classify_deliverable, extract_turn_deliverables, Deliverable};
use crate::desk::chat::journal::Body;
use crate::desk::chat::page::moment;
use crate::desk::files::Opening;
use crate::desk::home::Home;
use crate::desk::parts::*;
use crate::desk::Desk;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeliveredTab {
    #[default]
    Gallery,
    Memory,
}

#[derive(Clone, Debug)]
pub struct PersistedChangeEntry {
    pub turn_id: String,
    pub chat_id: String,
    pub chat_title: String,
    pub at: u64,
    pub files: Vec<(String, usize, usize)>,
}

#[derive(Default)]
pub struct WorkspaceHubState {
    pub tab: DeliveredTab,
    /// Toggle inside the `改动` right-sidebar tab between Git Diff and Per-Turn Change Log.
    pub changes_turn_log: bool,
    /// When true, filters out temporary verification screenshots (`shot`, `verify`, `/tmp/`).
    pub filter_verify_shots: bool,
    /// Disk-persisted workspace change log entries loaded from `changelog:list`.
    pub persisted_log: Vec<PersistedChangeEntry>,
    pub log_loaded_for: Option<String>,
    pub recorded_turns: HashSet<String>,
}

/// Checks if a deliverable path looks like a temporary verification screenshot.
pub fn is_verification_screenshot(path: &str) -> bool {
    let low = path.to_lowercase();
    let is_img = low.ends_with(".png") || low.ends_with(".jpg") || low.ends_with(".jpeg");
    is_img
        && (low.contains("verify")
            || low.contains("screenshot")
            || low.contains("/tmp/")
            || low.contains("gugugaga-b")
            || low.contains("shot"))
}

/// Discovers project instruction & agent memory files inside a workspace folder.
pub fn discover_memory_files(root: &str) -> Vec<(String, String, u64)> {
    let mut out = Vec::new();
    let candidates = [
        "AGENTS.md",
        "CLAUDE.md",
        "GEMINI.md",
        ".cursorrules",
        "gugugaga/STATUS.md",
        ".gugugaga/MEMORY.md",
        ".claude/CLAUDE.md",
    ];
    for rel in candidates {
        let full = format!("{}/{rel}", root.trim_end_matches('/'));
        if let Ok(meta) = std::fs::metadata(&full) {
            if meta.is_file() {
                out.push((rel.to_owned(), full, meta.len()));
            }
        }
    }
    let mem_dir = Path::new(root).join(".gugugaga/memory");
    if let Ok(rd) = std::fs::read_dir(&mem_dir) {
        for entry in rd.flatten().take(24) {
            let p = entry.path();
            if p.is_file() {
                let name = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default()
                    .to_owned();
                let len = entry.metadata().map_or(0, |m| m.len());
                out.push((
                    format!(".gugugaga/memory/{name}"),
                    p.to_string_lossy().into_owned(),
                    len,
                ));
            }
        }
    }
    out
}

impl Desk {
    /// Persists completed turn checkpoints into `<data>/state/workspace-changelog.json`.
    pub(in crate::desk) fn record_chat_changelog(&mut self, chat_id: &str) {
        let ws = self
            .chat_home(chat_id)
            .map(|h| h.workspace)
            .or_else(|| self.workspace.clone())
            .unwrap_or_default();
        let chat_title = self
            .chat_names
            .get(chat_id)
            .cloned()
            .unwrap_or_else(|| self.say("会话", "Chat").to_owned());
        let pending: Vec<PersistedChangeEntry> = {
            let Some(chat) = self.chats.get(chat_id) else {
                return;
            };
            let book = chat.book.borrow();
            let mut out = Vec::new();
            for it in &book.journal.items {
                let Body::Turn(t) = &it.body else {
                    continue;
                };
                if t.running || self.side.hub.recorded_turns.contains(&it.id) {
                    continue;
                }
                let Some(cp) = &t.checkpoint else {
                    continue;
                };
                if cp.files.is_empty() {
                    continue;
                }
                out.push(PersistedChangeEntry {
                    turn_id: it.id.clone(),
                    chat_id: chat_id.to_owned(),
                    chat_title: chat_title.clone(),
                    at: t.started,
                    files: cp
                        .files
                        .iter()
                        .map(|f| (f.path.clone(), f.added, f.removed))
                        .collect(),
                });
            }
            out
        };
        for entry in pending {
            self.side.hub.recorded_turns.insert(entry.turn_id.clone());
            let req = json!({
                "workspace": ws,
                "turnId": entry.turn_id,
                "chatId": entry.chat_id,
                "chatTitle": entry.chat_title,
                "at": entry.at,
                "files": entry.files.iter().map(|(p, a, r)| json!({
                    "path": p, "added": a, "removed": r
                })).collect::<Vec<_>>(),
            });
            self.side.hub.persisted_log.insert(0, entry);
            self.client.ask("changelog:append", vec![req], |_, _| {});
        }
    }

    pub(in crate::desk) fn load_workspace_changelog(&mut self, workspace: &str) {
        let ws = workspace.to_owned();
        self.side.hub.log_loaded_for = Some(ws.clone());
        self.client.ask(
            "changelog:list",
            vec![json!({ "workspace": ws })],
            |desk, res| {
                if let Ok(v) = res {
                    let entries: Vec<PersistedChangeEntry> = v["entries"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|e| PersistedChangeEntry {
                            turn_id: e["turnId"].as_str().unwrap_or_default().to_owned(),
                            chat_id: e["chatId"].as_str().unwrap_or_default().to_owned(),
                            chat_title: e["chatTitle"].as_str().unwrap_or("Chat").to_owned(),
                            at: e["at"].as_u64().unwrap_or(0),
                            files: e["files"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .map(|f| {
                                    (
                                        f["path"].as_str().unwrap_or_default().to_owned(),
                                        f["added"].as_u64().unwrap_or(0) as usize,
                                        f["removed"].as_u64().unwrap_or(0) as usize,
                                    )
                                })
                                .collect(),
                        })
                        .collect();
                    for e in &entries {
                        desk.side.hub.recorded_turns.insert(e.turn_id.clone());
                    }
                    desk.side.hub.persisted_log = entries;
                }
            },
        );
    }

    fn revert_single_file(&mut self, home: &Home, rel_path: &str) {
        let req = home.of_git(json!({
            "worktreePath": home.folder,
            "filePath": rel_path,
        }));
        let name = rel_path
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(rel_path)
            .to_owned();
        let home_refresh = home.clone();
        self.client
            .ask("git:discard", vec![req], move |desk, res| match res {
                Ok(_) => {
                    desk.look_at_repo_now(&home_refresh);
                    let msg = if desk.chinese {
                        format!("已撤销文件改动：{name}")
                    } else {
                        format!("Reverted changes in {name}")
                    };
                    desk.tell(msg, None);
                }
                Err(e) => desk.complain(e),
            });
    }

    /// Renders the `产物` (Deliverables Gallery + Project Agent Memory) right-sidebar page.
    pub(super) fn delivered_page(&self, home: &Home) -> Element {
        let theme = &self.theme;
        let tab = self.side.hub.tab;
        let filter_on = self.side.hub.filter_verify_shots;

        let tab_btn = |t: DeliveredTab, zh: &'static str, en: &'static str| {
            let active = tab == t;
            row([words(
                self.say(zh, en),
                11.5,
                if active {
                    theme.primary_foreground
                } else {
                    theme.muted_foreground
                },
            )
            .medium()])
            .height(24.0)
            .pad_x(9.0)
            .radius(6.0)
            .background(if active {
                theme.primary
            } else {
                theme.muted.alpha(0.55)
            })
            .hover(if active { theme.primary } else { theme.accent })
            .on_click(on(move |desk| {
                desk.side.hub.tab = t;
            }))
        };

        let mut header_items = vec![
            tab_btn(DeliveredTab::Gallery, "交付产物", "Deliverables"),
            tab_btn(DeliveredTab::Memory, "项目记忆", "Memory"),
            space(),
        ];
        if tab == DeliveredTab::Gallery {
            header_items.push(
                row([
                    icon(
                        if filter_on {
                            "checkmark.square.fill"
                        } else {
                            "square"
                        },
                        11.5,
                        if filter_on {
                            theme.primary
                        } else {
                            theme.muted_foreground
                        },
                    ),
                    words(
                        self.say("过滤验证截图", "Hide verify shots"),
                        11.0,
                        theme.muted_foreground,
                    ),
                ])
                .name("filter verify shots")
                .gap(4.0)
                .height(22.0)
                .pad_x(5.0)
                .radius(5.0)
                .hover(theme.accent.alpha(0.5))
                .on_click(on(|desk| {
                    desk.side.hub.filter_verify_shots = !desk.side.hub.filter_verify_shots;
                })),
            );
        } else {
            let root_create = home.folder.clone();
            header_items.push(
                button(
                    theme,
                    self.say("新建记忆", "New Memory"),
                    Kind::Secondary,
                    on(move |desk| {
                        let dir = Path::new(&root_create).join(".gugugaga/memory");
                        let _ = std::fs::create_dir_all(&dir);
                        let path = dir.join(format!("note-{}.md", crate::backend::now() / 1000));
                        let seed = if desk.chinese {
                            "# 项目记忆\n\n- 关键约定：\n- 注意事项：\n"
                        } else {
                            "# Project Memory\n\n- Conventions:\n- Gotchas:\n"
                        };
                        if std::fs::write(&path, seed).is_ok() {
                            let s = path.to_string_lossy().into_owned();
                            desk.open_document(&s, Opening::default());
                        }
                    }),
                )
                .height(22.0),
            );
        }

        let mut rows_ui: Vec<Element> = Vec::new();
        match tab {
            DeliveredTab::Gallery => {
                let mut seen: HashSet<String> = HashSet::new();
                let mut items: Vec<Deliverable> = Vec::new();
                for (cid, chat) in &self.chats {
                    if self
                        .chat_home(cid)
                        .is_none_or(|h| h.workspace != home.workspace)
                    {
                        continue;
                    }
                    let book = chat.book.borrow();
                    for (idx, it) in book.journal.items.iter().enumerate() {
                        if matches!(it.body, Body::Turn(_)) {
                            for d in extract_turn_deliverables(&book.journal, idx) {
                                if (!filter_on || !is_verification_screenshot(&d.path))
                                    && seen.insert(d.path.clone())
                                {
                                    items.push(d);
                                }
                            }
                        }
                    }
                }
                // Also surface top-level deliverables from the workspace folder if chat list is sparse.
                if let Ok(rd) = std::fs::read_dir(&home.folder) {
                    for entry in rd.flatten().take(40) {
                        let p = entry.path();
                        if p.is_file() {
                            let s = p.to_string_lossy().into_owned();
                            if let Some(kind) = classify_deliverable(&s) {
                                if (!filter_on || !is_verification_screenshot(&s))
                                    && seen.insert(s.clone())
                                {
                                    let name = p
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or(&s)
                                        .to_owned();
                                    items.push(Deliverable {
                                        path: s,
                                        name,
                                        kind,
                                    });
                                }
                            }
                        }
                    }
                }
                for d in items {
                    let p_open = d.path.clone();
                    rows_ui.push(
                        row([
                            icon(d.kind.icon(), 13.0, theme.primary),
                            column([
                                words(&d.name, 12.0, theme.foreground).medium().shrink(),
                                words(d.kind.label(self.chinese), 10.5, theme.muted_foreground),
                            ])
                            .gap(1.0)
                            .grow(),
                            icon("arrow.up.right", 10.0, theme.muted_foreground),
                        ])
                        .hint(d.path.clone())
                        .gap(7.0)
                        .pad(6.0, 8.0, 6.0, 8.0)
                        .radius(7.0)
                        .border(theme.border)
                        .background(theme.card)
                        .hover(theme.accent.alpha(0.5))
                        .on_click(on(move |desk| {
                            desk.open_document(&p_open, Opening::default());
                        })),
                    );
                }
                if rows_ui.is_empty() {
                    rows_ui.push(
                        words(
                            self.say(
                                "工作区中暂无文档、图片、表格或网页产物",
                                "No documents, media, tables, or web deliverables yet",
                            ),
                            12.0,
                            theme.muted_foreground,
                        )
                        .lines(2)
                        .pad(12.0, 10.0, 12.0, 10.0),
                    );
                }
            }
            DeliveredTab::Memory => {
                let files = discover_memory_files(&home.folder);
                for (rel, full, bytes) in files {
                    let preview = std::fs::read_to_string(&full)
                        .ok()
                        .map(|s| {
                            s.lines()
                                .filter(|l| !l.trim().is_empty())
                                .take(3)
                                .collect::<Vec<_>>()
                                .join("\n")
                        })
                        .unwrap_or_default();
                    let p_open = full.clone();
                    rows_ui.push(
                        column([
                            row([
                                icon("brain.head.profile", 13.0, theme.primary),
                                words(&rel, 12.0, theme.foreground).mono().semibold().grow(),
                                words(format!("{bytes} B"), 10.5, theme.muted_foreground).mono(),
                            ])
                            .gap(6.0),
                            words(preview, 11.0, theme.muted_foreground).lines(3),
                        ])
                        .gap(4.0)
                        .padding(9.0)
                        .radius(8.0)
                        .border(theme.border)
                        .background(theme.card)
                        .hover(theme.accent.alpha(0.5))
                        .on_click(on(move |desk| {
                            desk.open_document(&p_open, Opening::default());
                        })),
                    );
                }
                if rows_ui.is_empty() {
                    rows_ui.push(
                        words(
                            self.say(
                                "当前项目尚未配置 AGENTS.md / CLAUDE.md 或项目记忆文件。",
                                "No AGENTS.md, CLAUDE.md, or project memory files found yet.",
                            ),
                            12.0,
                            theme.muted_foreground,
                        )
                        .lines(2)
                        .pad(10.0, 8.0, 10.0, 8.0),
                    );
                }
            }
        }

        column([
            row(header_items).gap(5.0).wrap().pad(6.0, 8.0, 6.0, 8.0),
            line(theme.border),
            scroll([column(rows_ui).gap(6.0).padding(8.0)]).grow(),
        ])
        .name("workspace delivered hub")
    }

    /// Renders the disk-persisted Per-Turn Change Log view (embedded inside the `改动` right-sidebar tab).
    pub(super) fn change_log_view(&self, home: &Home) -> Element {
        let theme = &self.theme;
        let cur_now = crate::backend::now();
        let mut rows_ui: Vec<Element> = Vec::new();
        let mut shown_turns: HashSet<String> = HashSet::new();
        let mut entries: Vec<PersistedChangeEntry> = Vec::new();
        for (cid, chat) in &self.chats {
            if self
                .chat_home(cid)
                .is_none_or(|h| h.workspace != home.workspace)
            {
                continue;
            }
            let book = chat.book.borrow();
            let chat_title = self
                .chat_names
                .get(cid)
                .cloned()
                .unwrap_or_else(|| self.say("会话", "Chat").to_owned());
            for it in book.journal.items.iter().rev() {
                let Body::Turn(t) = &it.body else {
                    continue;
                };
                let Some(cp) = &t.checkpoint else {
                    continue;
                };
                if cp.files.is_empty() || !shown_turns.insert(it.id.clone()) {
                    continue;
                }
                entries.push(PersistedChangeEntry {
                    turn_id: it.id.clone(),
                    chat_id: cid.clone(),
                    chat_title: chat_title.clone(),
                    at: t.started,
                    files: cp
                        .files
                        .iter()
                        .map(|f| (f.path.clone(), f.added, f.removed))
                        .collect(),
                });
            }
        }
        for pe in &self.side.hub.persisted_log {
            if shown_turns.insert(pe.turn_id.clone()) {
                entries.push(pe.clone());
            }
        }
        entries.sort_by_key(|e| std::cmp::Reverse(e.at));
        for entry in entries.into_iter().take(60) {
            let mut file_lines: Vec<Element> = Vec::new();
            for (fpath, added, removed) in &entry.files {
                let fname = fpath.rsplit(['/', '\\']).next().unwrap_or(fpath);
                let p_open = if std::path::Path::new(fpath).is_absolute() {
                    fpath.clone()
                } else {
                    std::path::Path::new(&home.folder)
                        .join(fpath)
                        .to_string_lossy()
                        .into_owned()
                };
                let home_rev = home.clone();
                let rel_rev = fpath
                    .strip_prefix(home.folder.trim_end_matches(['/', '\\']))
                    .map(|s| s.trim_start_matches(['/', '\\']).to_owned())
                    .unwrap_or_else(|| fpath.clone());
                file_lines.push(
                    row([
                        self.icons.file(theme, fpath, 12.0),
                        words(fname, 11.5, theme.foreground).grow(),
                        words(format!("+{added}"), 10.5, theme.git_added).mono(),
                        words(format!("-{removed}"), 10.5, theme.git_deleted).mono(),
                        symbol(
                            theme,
                            "arrow.uturn.backward",
                            self.say("撤销此文件改动", "Revert this file"),
                            on(move |desk| desk.revert_single_file(&home_rev, &rel_rev)),
                        )
                        .size(18.0, 18.0),
                    ])
                    .gap(4.0)
                    .height(22.0)
                    .pad_x(6.0)
                    .radius(5.0)
                    .hover(theme.accent.alpha(0.5))
                    .on_click(on(move |desk| {
                        desk.open_document(&p_open, Opening::default());
                    })),
                );
            }
            let (cid_jump, tid_jump) = (entry.chat_id.clone(), entry.turn_id.clone());
            rows_ui.push(
                column([
                    row([
                        words(&entry.chat_title, 11.5, theme.foreground)
                            .semibold()
                            .grow(),
                        words(
                            moment(self.chinese, entry.at, cur_now),
                            10.5,
                            theme.muted_foreground,
                        ),
                        symbol(
                            theme,
                            "arrow.up.right",
                            self.say("跳转到此轮次", "Jump to turn"),
                            on(move |desk| {
                                desk.jump_to_chat(&cid_jump);
                                desk.scroll_message_to_top(&cid_jump, &tid_jump);
                            }),
                        )
                        .size(18.0, 18.0),
                    ])
                    .gap(4.0),
                    column(file_lines).gap(2.0),
                ])
                .gap(4.0)
                .padding(8.0)
                .radius(8.0)
                .border(theme.border)
                .background(theme.card),
            );
        }
        if rows_ui.is_empty() {
            rows_ui.push(
                words(
                    self.say(
                        "工作区尚未记录按轮次文件快照变更（对话修改文件后会自动落盘记录）",
                        "No persisted per-turn file changes yet",
                    ),
                    12.0,
                    theme.muted_foreground,
                )
                .lines(2)
                .pad(12.0, 10.0, 12.0, 10.0),
            );
        }
        scroll([column(rows_ui).gap(6.0).padding(8.0)]).name("workspace change log")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_verification_screenshots_accurately() {
        assert!(is_verification_screenshot("/tmp/gugugaga-b1-composer.png"));
        assert!(is_verification_screenshot("/proj/verify-home.png"));
        assert!(!is_verification_screenshot("/proj/assets/hero-banner.png"));
        assert!(!is_verification_screenshot("/proj/docs/spec.md"));
    }
}
