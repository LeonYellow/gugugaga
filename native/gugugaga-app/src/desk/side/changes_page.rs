//! What the page of changes looks like: the branch, a message to commit with, and below that every
//! file that changed and the commits before.

use gugugaga_kit::element::*;
use gugugaga_kit::list::{List, RowHeight};
use gugugaga_kit::menu::Item;
use gugugaga_kit::theme::Theme;
use serde_json::json;
use std::rc::Rc;

use super::changes::{Failed, Next, Work};
use super::explorer::LINE;
use super::history::Commit;
use super::{Area, Change, Page, Repo};
use crate::backend::now;
use crate::desk::brought::FileIcons;
use crate::desk::compare::{counts, Source};
use crate::desk::folders::{tree, Leaf};
use crate::desk::home::{split, Home};
use crate::desk::parts::*;
use crate::desk::sidebar::ago;
use crate::desk::Desk;

/// How far what is in a folder is set in.
const STEP: f64 = 12.0;

/// What stands in one line of the list.
#[derive(Clone, Debug, PartialEq)]
enum Row {
    Head {
        id: &'static str,
        title: String,
        count: usize,
        changes: Vec<Change>,
    },
    Folder {
        /// The part of the page it is in.
        id: &'static str,
        path: String,
        name: String,
        depth: usize,
        is_folded: bool,
        changes: Vec<Change>,
    },
    /// How deep it is among folders, if those are shown.
    Change(Change, Option<usize>),
    /// Of the branch and not of what is open.
    Older(Change, Option<usize>),
    Commit(Commit, bool),
    More,
    Said(String),
}

impl Row {
    fn key(&self) -> String {
        match self {
            Self::Head { id, .. } => format!("head {id}"),
            Self::Folder { id, path, .. } => folder_key(id, path),
            Self::Change(it, _) => change_key(it),
            Self::Older(it, _) => format!("older {}", it.path),
            Self::Commit(it, _) => format!("commit {}", it.id),
            Self::More => "more".into(),
            Self::Said(text) => format!("said {text}"),
        }
    }
}

/// What a change is picked by.
pub fn change_key(change: &Change) -> String {
    format!("{:?} {}", change.area, change.path)
}

fn folder_key(id: &str, path: &str) -> String {
    format!("folder {id} {path}")
}

/// Whether every word of what is looked for is somewhere in a path.
fn fits(path: &str, wanted: &str) -> bool {
    let path = path.to_lowercase();
    wanted
        .to_lowercase()
        .split_whitespace()
        .all(|it| path.contains(it))
}

impl Desk {
    pub(super) fn changes_page(&self, home: &Home) -> Element {
        let theme = &self.theme;
        let show_log = self.side.hub.changes_turn_log;
        let seg = |is_log: bool, zh: &'static str, en: &'static str| {
            let active = show_log == is_log;
            let ws = home.workspace.clone();
            row([words(
                self.say(zh, en),
                11.0,
                if active {
                    theme.primary_foreground
                } else {
                    theme.muted_foreground
                },
            )
            .medium()])
            .height(22.0)
            .pad_x(8.0)
            .radius(5.0)
            .background(if active {
                theme.primary
            } else {
                theme.muted.alpha(0.5)
            })
            .hover(if active { theme.primary } else { theme.accent })
            .on_click(on(move |desk| {
                desk.side.hub.changes_turn_log = is_log;
                if is_log {
                    desk.load_workspace_changelog(&ws);
                }
            }))
        };
        let switcher = row([
            seg(false, "Git 改动", "Git Diff"),
            seg(true, "轮次日志", "Turn Log"),
            space(),
        ])
        .name("changes sub-tabs")
        .gap(5.0)
        .pad(4.0, 8.0, 4.0, 8.0);
        if show_log {
            return column([
                switcher,
                line(theme.border),
                self.change_log_view(home).grow(),
            ]);
        }

        let said = |zh, en| {
            let text = words(self.say(zh, en), 13.0, theme.muted_foreground).lines(4);
            column([text]).pad(20.0, 16.0, 0.0, 16.0)
        };
        let Some(own) = self.repo_home(home) else {
            return column([
                switcher,
                line(theme.border),
                said("这里没有 Git 仓库。", "There is no Git repository here."),
            ]);
        };
        let mut parts = vec![switcher, line(theme.border)];
        if self.homes_within(home).len() > 1 || !home.git {
            parts.push(self.repo_chooser(home, &own));
        }
        let Some(repo) = self.repo(&own).filter(|it| it.known) else {
            parts.push(
                column([row([spinner(16.0)]).justify(Align::Center)]).pad(20.0, 0.0, 0.0, 0.0),
            );
            return column(parts);
        };
        if let Some(reason) = &repo.refused {
            parts
                .push(column([words(reason, 13.0, theme.muted_foreground).lines(8)]).padding(16.0));
            return column(parts);
        }
        let nothing = Work::default();
        let work = self.side.work.get(&own.folder).unwrap_or(&nothing);
        parts.push(self.branch_line(&own, repo, work));
        parts.extend(self.operation_bar(&own, repo, work));
        parts.push(self.commit_area(&own, repo, work));
        parts.extend(self.notes_bar(&own));
        parts.extend(self.trouble_card(&own, work));
        parts.extend(self.filter_bar(&own, work));
        parts.push(self.changes_list(&own, repo, work));
        parts.extend(self.picked_changes_bar(&own, repo, work));
        column(parts)
    }

    /// A few letters of the files that are looked for.
    fn filter_bar(&self, home: &Home, work: &Work) -> Option<Element> {
        let theme = &self.theme;
        let wanted = work.filter.as_ref()?;
        let mut text = typed(theme, wanted, self.say("筛选文件", "Filter files"));
        text.focused = true;
        let own = home.clone();
        text.changed = Some(hears(move |desk: &mut Self, text: String| {
            desk.work_mut(&own).filter = Some(text);
        }));
        let own = home.clone();
        text.key = Some(Rc::new(move |key| {
            let own = own.clone();
            if key != Key::Escape {
                return false;
            }
            crate::desk::enter(move |desk| desk.toggle_change_filter(&own));
            true
        }));
        let own = home.clone();
        let bar = row([
            icon("magnifyingglass", 11.0, theme.muted_foreground),
            field(text).name("filter changes"),
            self.small_symbol("xmark", self.say("不筛选", "Clear"), move |desk| {
                desk.toggle_change_filter(&own);
            }),
        ])
        .gap(6.0)
        .height(28.0)
        .pad(0.0, 3.0, 0.0, 9.0)
        .radius(7.0)
        .border(theme.border)
        .background(theme.background);
        Some(row([bar.grow()]).pad(0.0, 8.0, 4.0, 8.0))
    }

    fn toggle_change_filter(&mut self, home: &Home) {
        let work = self.work_mut(home);
        work.filter = match work.filter {
            Some(_) => None,
            None => Some(String::new()),
        };
        if work.filter.is_none() {
            self.want_keys();
        }
    }

    fn picked_changes(&self, repo: &Repo, work: &Work) -> Vec<Change> {
        // Nothing happens to one that is not in sight.
        let wanted = work.filter.as_deref().unwrap_or_default();
        let picked = repo.changes.iter().filter(|it| fits(&it.path, wanted));
        picked
            .filter(|it| work.picks.has(&change_key(it)))
            .cloned()
            .collect()
    }

    /// Whether changes are picked where the user is.
    pub(in crate::desk) fn has_picked_changes(&self) -> bool {
        let is_shown = self.side_is_open() && self.is_on_changes();
        let home = self.effective_home().filter(|_| is_shown);
        let home = home.and_then(|it| self.repo_home(&it));
        let work = home.and_then(|it| self.side.work.get(&it.folder));
        work.is_some_and(|it| it.picks.any)
    }

    pub(in crate::desk) fn pick_no_changes(&mut self) {
        if let Some(home) = self.effective_home().and_then(|it| self.repo_home(&it)) {
            self.work_mut(&home).picks.clear();
        }
    }

    /// What can be done with several changes at once.
    fn batch_of_changes(&self, home: &Home, all: &[Change]) -> Vec<Item> {
        let count = all.len();
        let told = |zh: &str, en: &str, count: usize| {
            let text = if self.chinese { zh } else { en };
            text.replace("{}", &count.to_string())
        };
        let (staged, open): (Vec<Change>, Vec<Change>) =
            all.iter().cloned().partition(|it| it.area == Area::Staged);
        let mut items = vec![Item::Heading(told("已选 {} 个文件", "{} Files", count))];
        if !open.is_empty() {
            let (own, some) = (home.clone(), open.clone());
            let title = told("暂存 {} 个", "Stage {}", open.len());
            let stage = item(title, move |desk| {
                desk.stage(&own, &some, true);
                desk.pick_no_changes();
            });
            items.push(stage.symbol("plus").into());
        }
        if !staged.is_empty() {
            let (own, some) = (home.clone(), staged.clone());
            let title = told("取消暂存 {} 个", "Unstage {}", staged.len());
            let unstage = item(title, move |desk| {
                desk.stage(&own, &some, false);
                desk.pick_no_changes();
            });
            items.push(unstage.symbol("minus").into());
        }
        let settled: Vec<Change> = all
            .iter()
            .filter(|it| it.conflict.is_none())
            .cloned()
            .collect();
        if !settled.is_empty() {
            let own = home.clone();
            let title = self.say("丢弃改动…", "Discard Changes…");
            let discard = item(title, move |desk| {
                desk.discard_changes(&own, settled.clone());
            });
            items.push(discard.symbol("arrow.uturn.backward").into());
        }
        items.push(Item::Line);
        let paths: Vec<String> = all.iter().map(|it| it.path.clone()).collect();
        let whole: Vec<String> = paths.iter().map(|it| home.path(it)).collect();
        let copy = item(
            self.say("复制相对路径", "Copy Relative Paths"),
            move |_| {
                gugugaga_kit::clipboard::write(&paths.join("\n"));
            },
        );
        items.push(copy.symbol("doc.on.doc").into());
        if self.takes_paths() {
            let give = item(self.say("交给 Agent", "Give to the Agent"), move |desk| {
                desk.hand_over(&whole);
            });
            items.push(give.symbol("at").into());
        }
        items
    }

    fn picked_changes_bar(&self, home: &Home, repo: &Repo, work: &Work) -> Option<Element> {
        let all = self.picked_changes(repo, work);
        if all.is_empty() {
            return None;
        }
        let theme = &self.theme;
        let count = all.len();
        let told = if self.chinese {
            format!("已选 {count} 个")
        } else {
            format!("{count} picked")
        };
        let mut parts = vec![words(told, 12.0, theme.foreground).medium().grow()];
        let stages = all.iter().any(|it| it.area != Area::Staged);
        let (sign, hint) = if stages {
            ("plus", self.say("暂存所选", "Stage Them"))
        } else {
            ("minus", self.say("取消暂存所选", "Unstage Them"))
        };
        let some = all.iter().filter(|it| (it.area != Area::Staged) == stages);
        let (own, some) = (home.clone(), some.cloned().collect::<Vec<_>>());
        parts.push(symbol(
            theme,
            sign,
            hint,
            on(move |desk| {
                desk.stage(&own, &some, stages);
                desk.pick_no_changes();
            }),
        ));
        let own = home.clone();
        parts.push(
            row([icon("ellipsis", 15.0, theme.muted_foreground)])
                .name("more for picked changes")
                .hint(self.say("更多", "More"))
                .justify(Align::Center)
                .size(26.0, 26.0)
                .radius(6.0)
                .hover(theme.accent)
                .opens(menu(move |desk| desk.batch_of_changes(&own, &all))),
        );
        parts.push(symbol(
            theme,
            "xmark",
            self.say("取消选择", "Pick None"),
            on(Self::pick_no_changes),
        ));
        let bar = row(parts)
            .name("picked changes")
            .gap(2.0)
            .grow()
            .height(34.0)
            .pad(0.0, 4.0, 0.0, 10.0)
            .radius(8.0)
            .background(theme.sidebar_accent);
        Some(row([bar]).pad(4.0, 8.0, 6.0, 8.0))
    }

    /// Goes to a change, or picks it along with others.
    fn click_change(&mut self, home: &Home, change: &Change, click: Click, shown: &[String]) {
        let work = self.work_mut(home);
        let now = work.chosen.clone();
        let picks = &mut work.picks;
        if !picks.take(click, &change_key(change), shown, now.as_deref()) {
            self.look_at_change(home, change, click.count > 1);
        }
    }

    fn notes_bar(&self, home: &Home) -> Option<Element> {
        let all = self.notes_of(home);
        if all.is_empty() {
            return None;
        }
        let theme = &self.theme;
        let total = all.len();
        let fresh = all.iter().filter(|it| !it.sent).count();
        let label = if self.chinese {
            if fresh > 0 {
                format!("{fresh} 条待发送笔记（共 {total}）")
            } else {
                format!("{total} 条已发送笔记")
            }
        } else if fresh > 0 {
            format!(
                "{fresh} unsent note{} ({total})",
                if fresh == 1 { "" } else { "s" }
            )
        } else {
            format!("{total} sent note{}", if total == 1 { "" } else { "s" })
        };
        let (h_send, h_copy, h_clear) = (home.clone(), home.clone(), home.clone());
        let mut items = vec![
            icon("note.text", 12.0, theme.muted_foreground),
            words(label, 12.0, theme.foreground).grow(),
        ];
        if fresh > 0 {
            items.push(
                button(
                    theme,
                    self.say("发送", "Send"),
                    Kind::Primary,
                    on(move |desk| desk.send_notes(&h_send, None)),
                )
                .height(22.0),
            );
        }
        items.push(symbol(
            theme,
            "doc.on.doc",
            self.say("复制所有笔记", "Copy all notes"),
            on(move |desk| {
                let notes = desk.notes_of(&h_copy);
                gugugaga_kit::clipboard::write(&crate::desk::compare::notes::told(&notes));
                let msg = desk.say("已复制所有笔记", "All notes copied").into();
                desk.tell(msg, None);
            }),
        ));
        items.push(symbol(
            theme,
            "trash",
            self.say("清除所有笔记", "Clear all notes"),
            on(move |desk| desk.drop_notes(&h_clear, |_| true)),
        ));
        Some(
            row([row(items)
                .name("review notes bar")
                .gap(4.0)
                .grow()
                .pad(4.0, 8.0, 4.0, 10.0)
                .radius(7.0)
                .border(theme.border)
                .background(theme.muted.alpha(0.35))])
            .pad(0.0, 8.0, 4.0, 8.0),
        )
    }

    /// Which of several repositories is shown.
    pub(super) fn repo_chooser(&self, home: &Home, own: &Home) -> Element {
        let theme = &self.theme;
        let name = split(&own.folder).1;
        let (all, workspace) = (self.homes_within(home), home.workspace.clone());
        let shown = own.folder.clone();
        let items = menu(move |_| {
            let one = |it: &Home| -> Item {
                let (folder, workspace) = (it.folder.clone(), workspace.clone());
                item(split(&it.folder).1, move |desk| {
                    let chosen = &mut desk.side.repo_in;
                    chosen.insert(workspace.clone(), folder.clone());
                })
                .checked(it.folder == shown)
                .into()
            };
            all.iter().map(one).collect()
        });
        let shown = vec![
            icon("shippingbox", 13.0, theme.muted_foreground),
            words(name, 13.0, theme.foreground).grow(),
        ];
        row([chooser(theme, "repository", shown, items).grow()]).pad(4.0, 8.0, 4.0, 8.0)
    }

    fn branch_line(&self, home: &Home, repo: &Repo, work: &Work) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let name = match (&repo.branch, &repo.head) {
            (Some(branch), _) => branch.clone(),
            (None, Some(head)) => head.chars().take(7).collect(),
            _ => self.say("还没有提交", "No commits yet").into(),
        };
        let mut parts = vec![
            icon("arrow.triangle.branch", 13.0, quiet),
            words(name, 13.0, theme.foreground).medium().grow(),
        ];
        for (sign, count) in [("↑", repo.ahead), ("↓", repo.behind)] {
            if count > 0 {
                parts.push(words(format!("{sign}{count}"), 12.0, quiet));
            }
        }
        if let Some(busy) = work.busy {
            parts.push(spinner(12.0));
            parts.push(words(busy, 12.0, quiet));
        }
        let own = home.clone();
        let hint = self.say("筛选文件", "Filter files");
        parts.push(self.small_toggle(
            icon("magnifyingglass", 12.0, quiet),
            work.filter.is_some(),
            hint,
            move |desk| desk.toggle_change_filter(&own),
        ));
        let own = home.clone();
        let hint = self.say("分支操作", "Branch");
        parts.push(
            row([icon("ellipsis", 13.0, quiet)])
                .name(hint)
                .hint(hint)
                .justify(Align::Center)
                .size(24.0, 24.0)
                .radius(6.0)
                .hover(theme.accent)
                .opens(menu(move |desk| desk.branch_menu(&own))),
        );
        row(parts)
            .name("branch")
            .gap(6.0)
            .height(32.0)
            .pad(2.0, 8.0, 0.0, 12.0)
    }

    /// What git is in the middle of, and how to get out of it.
    fn operation_bar(&self, home: &Home, repo: &Repo, work: &Work) -> Option<Element> {
        let theme = &self.theme;
        let operation = repo.operation.as_deref()?;
        let conflicts = repo.conflicts().count();
        let what = match operation {
            "merge" => self.say("合并", "Merge"),
            "rebase" => self.say("变基", "Rebase"),
            "cherry-pick" => self.say("摘取提交", "Cherry-pick"),
            _ => self.say("撤销提交", "Revert"),
        };
        let said = match (conflicts, self.chinese) {
            (0, true) => format!("{what}还没有完成，冲突都解决了。"),
            (0, false) => format!("{what} in progress. All conflicts are resolved."),
            (count, true) => format!("{what}时有 {count} 个文件冲突。"),
            (count, false) => format!("{what} stopped at conflicts in {count} files."),
        };
        let is_free = work.busy.is_none();
        let own = || home.clone();
        let mut ways = Vec::new();
        if conflicts > 0 {
            let home = own();
            ways.push(button(
                theme,
                self.say("逐个解决", "Resolve"),
                Kind::Primary,
                on(move |desk| desk.open_clashes(&home, None)),
            ));
            let home = own();
            ways.push(button(
                theme,
                self.say("让 Agent 解决", "Resolve with an Agent"),
                Kind::Secondary,
                on(move |desk| desk.settle_with_agent(&home)),
            ));
        } else {
            let home = own();
            ways.push(button(
                theme,
                self.say("继续", "Continue"),
                Kind::Primary,
                on(move |desk| desk.conclude(&home)),
            ));
        }
        let home = own();
        ways.push(button(
            theme,
            self.say("放弃", "Abort"),
            Kind::Secondary,
            on(move |desk| desk.give_up(&home)),
        ));
        let ways = ways.into_iter().map(|it| it.height(26.0));
        let card = column([
            words(said, 12.5, theme.foreground).lines(3),
            row(ways)
                .wrap()
                .gap(6.0)
                .opacity(if is_free { 1.0 } else { 0.5 }),
        ])
        .name("operation")
        .gap(8.0)
        .padding(10.0)
        .radius(8.0)
        .border(theme.warning.alpha(0.4))
        .background(theme.warning.alpha(0.1));
        Some(column([card]).pad(4.0, 8.0, 6.0, 8.0))
    }

    fn commit_area(&self, home: &Home, repo: &Repo, work: &Work) -> Element {
        let theme = &self.theme;
        let next = Next::of(repo);
        let commits = matches!(next, Next::Commit | Next::CommitAll);
        let mut parts = Vec::new();
        if commits || repo.conflicts().next().is_some() {
            parts.push(self.message_field(home, work));
        }
        let staged = repo.in_area(Area::Staged).count();
        let title = match (next, self.chinese) {
            (Next::Commit, true) => format!("提交 {staged} 个已暂存的文件"),
            (Next::Commit, false) => format!("Commit {staged} staged"),
            (Next::CommitAll, true) => "暂存全部并提交".into(),
            (Next::CommitAll, false) => "Stage All and Commit".into(),
            (Next::Conclude, _) => self.say("继续", "Continue").into(),
            (Next::Publish, _) => self.say("发布分支", "Publish Branch").into(),
            (Next::Push, true) => format!("推送 {} 个提交", repo.ahead),
            (Next::Push, false) => format!("Push {}", repo.ahead),
            (Next::Pull, true) => format!("拉取 {} 个提交", repo.behind),
            (Next::Pull, false) => format!("Pull {}", repo.behind),
            (Next::Sync, _) => self.say("拉取并推送", "Pull and Push").into(),
            (Next::Nothing, _) => return column(parts).pad(0.0, 8.0, 0.0, 8.0),
        };
        if repo.operation.is_some() && next == Next::Conclude {
            // The bar above says the same.
            return column(parts);
        }
        let can = work.busy.is_none() && (!commits || !work.message.trim().is_empty());
        let own = home.clone();
        let main = button(
            theme,
            &title,
            if commits {
                Kind::Primary
            } else {
                Kind::Secondary
            },
            on(move |desk| desk.do_next(&own)),
        )
        .name("next step")
        .grow();
        let main = main;
        let mut line = vec![main];
        if commits {
            let own = home.clone();
            let hint = self.say("其他提交方式", "Other ways to commit");
            let (back, front) = (theme.primary, theme.primary_foreground);
            line.push(
                row([icon("chevron.down", 11.0, front).semibold()])
                    .name(hint)
                    .hint(hint)
                    .justify(Align::Center)
                    .size(30.0, 30.0)
                    .radius(7.0)
                    .background(back)
                    .hover(back.alpha(0.85))
                    .opens(menu(move |desk| {
                        let (only, both) = (own.clone(), own.clone());
                        vec![
                            item(desk.say("提交", "Commit"), move |desk| {
                                desk.commit(&only, false);
                            })
                            .shortcut("⌘↩")
                            .into(),
                            item(desk.say("提交并推送", "Commit and Push"), move |desk| {
                                desk.commit(&both, true);
                            })
                            .into(),
                        ]
                    })),
            );
        }
        let line = vec![row(line)
            .gap(2.0)
            .grow()
            .opacity(if can { 1.0 } else { 0.5 })];
        parts.push(row(line).gap(6.0));
        column(parts).gap(6.0).pad(2.0, 8.0, 6.0, 8.0)
    }

    fn message_field(&self, home: &Home, work: &Work) -> Element {
        let theme = &self.theme;
        let hint = if work.writes {
            self.say("正在写提交说明…", "Writing a message…")
        } else {
            self.say("提交说明", "Commit message")
        };
        let mut text = typed(theme, &work.message, hint);
        text.multiline = true;
        text.enabled = !work.writes;
        let units = work.message.encode_utf16().count();
        text.caret = Some((work.put, units));
        let own = home.clone();
        text.changed = Some(hears(move |desk: &mut Self, text: String| {
            desk.side.writes_message = true;
            desk.work_mut(&own).message = text;
        }));
        text.blurred = Some(hears(|desk: &mut Self, ()| {
            desk.side.writes_message = false;
        }));
        let own = home.clone();
        let (sign, hint) = if work.writes {
            (spinner(13.0), self.say("停止", "Stop"))
        } else {
            (
                icon("sparkles", 14.0, theme.muted_foreground),
                self.say("让 AI 写提交说明", "Write a message with AI"),
            )
        };
        let write = row([sign])
            .name(hint)
            .hint(hint)
            .justify(Align::Center)
            .size(24.0, 24.0)
            .radius(6.0)
            .hover(theme.accent)
            .on_click(on(move |desk| desk.write_message(&own)));
        row([
            field(text)
                .name("commit message")
                .min_height(22.0)
                .max_height(150.0),
            write,
        ])
        .align(Align::Start)
        .gap(4.0)
        .min_height(34.0)
        .pad(5.0, 5.0, 5.0, 9.0)
        .radius(7.0)
        .border(theme.border)
        .background(theme.background)
    }

    /// What git said when something did not work.
    fn trouble_card(&self, home: &Home, work: &Work) -> Option<Element> {
        let theme = &self.theme;
        let trouble = work.trouble.as_ref()?;
        let title = match trouble.what {
            Failed::Commit => self.say("没有提交成功", "The commit failed"),
            Failed::Push => self.say("没有推送成功", "The push failed"),
            Failed::Other => self.say("没有成功", "It did not work"),
        };
        let (own, gone) = (home.clone(), home.clone());
        let card = column([
            row([
                words(title, 12.5, theme.foreground).medium().grow(),
                self.small_symbol("xmark", self.say("关闭", "Close"), move |desk| {
                    desk.work_mut(&gone).trouble = None;
                }),
            ]),
            words(trouble.said.trim(), 11.5, theme.muted_foreground)
                .mono()
                .lines(12),
            row([button(
                theme,
                self.say("让 Agent 修好", "Fix with an Agent"),
                Kind::Secondary,
                on(move |desk| desk.fix_with_agent(&own)),
            )
            .height(26.0)]),
        ])
        .name("git trouble")
        .gap(6.0)
        .pad(6.0, 8.0, 10.0, 10.0)
        .radius(8.0)
        .border(theme.destructive.alpha(0.35))
        .background(theme.destructive.alpha(0.07));
        Some(column([card]).pad(0.0, 8.0, 6.0, 8.0))
    }

    // ---- the list ----

    fn change_rows(&self, home: &Home, repo: &Repo, work: &Work) -> Vec<Row> {
        let mut rows = Vec::new();
        let grouped = self.settings["sourceControlViewMode"] == "tree";
        let wanted = work.filter.clone().unwrap_or_default();
        let is_filtered = !wanted.trim().is_empty();
        let mut add = |id: &'static str, title: &str, mut changes: Vec<Change>, is_older: bool| {
            changes.retain(|it| fits(&it.path, &wanted));
            if changes.is_empty() {
                return;
            }
            let own = |changes: &[Change]| {
                if is_older {
                    Vec::new()
                } else {
                    changes.to_vec()
                }
            };
            rows.push(Row::Head {
                id,
                title: title.to_owned(),
                count: changes.len(),
                changes: own(&changes),
            });
            if work.folded.contains(id) && !is_filtered {
                return;
            }
            let row_of = |it: Change, depth: Option<usize>| {
                if is_older {
                    Row::Older(it, depth)
                } else {
                    Row::Change(it, depth)
                }
            };
            if !grouped {
                return rows.extend(changes.into_iter().map(|it| row_of(it, None)));
            }
            let is_folded =
                |path: &str| !is_filtered && work.folders.contains(&folder_key(id, path));
            for leaf in tree(changes.iter().map(|it| it.path.as_str()), is_folded) {
                rows.push(match leaf {
                    Leaf::Folder {
                        path,
                        name,
                        depth,
                        files,
                    } => {
                        let all: Vec<Change> =
                            files.iter().map(|it| changes[*it].clone()).collect();
                        Row::Folder {
                            id,
                            is_folded: is_folded(&path),
                            path,
                            name,
                            depth,
                            changes: own(&all),
                        }
                    }
                    Leaf::File { at, depth } => row_of(changes[at].clone(), Some(depth)),
                });
            }
        };
        let of = |area: Area| repo.in_area(area).cloned().collect::<Vec<_>>();
        add(
            "conflicts",
            self.say("冲突", "Conflicts"),
            repo.conflicts().cloned().collect(),
            false,
        );
        add(
            "staged",
            self.say("已暂存", "Staged"),
            of(Area::Staged),
            false,
        );
        let mut open: Vec<Change> = repo
            .in_area(Area::Unstaged)
            .chain(repo.in_area(Area::Untracked))
            .cloned()
            .collect();
        open.sort_by_cached_key(|it| it.path.to_lowercase());
        add("open", self.say("改动", "Changes"), open, false);
        if let Some(compared) = work.compared.as_ref().filter(|it| !it.refused) {
            let title = if self.chinese {
                format!("分支上的改动（相对 {}）", compared.base)
            } else {
                format!("On this branch, from {}", compared.base)
            };
            add("branch", &title, compared.changes.to_vec(), true);
        }
        if is_filtered && rows.is_empty() {
            let said = self.say("没有这样的文件", "No such file");
            return vec![Row::Said(said.into())];
        }
        if repo.changes.is_empty() {
            let said = self.say("没有未提交的改动", "Nothing to commit");
            rows.insert(0, Row::Said(said.into()));
        } else if repo.total > repo.changes.len() {
            let said = if self.chinese {
                format!("改动太多，只列出前 {} 项", repo.changes.len())
            } else {
                format!("Only the first {} changes are listed", repo.changes.len())
            };
            rows.push(Row::Said(said));
        }
        let history = &work.history;
        if !history.commits.is_empty() && !is_filtered {
            rows.push(Row::Head {
                id: "history",
                title: self.say("提交记录", "History").into(),
                count: 0,
                changes: Vec::new(),
            });
            if !work.folded.contains("history") {
                let commits = history.commits.iter().enumerate();
                rows.extend(commits.map(|(at, it)| {
                    let is_new = repo.upstream.is_some() && (at as u64) < repo.ahead;
                    Row::Commit(it.clone(), is_new)
                }));
                if history.more {
                    rows.push(Row::More);
                }
            }
        }
        let _ = home;
        rows
    }

    fn changes_list(&self, home: &Home, repo: &Repo, work: &Work) -> Element {
        let rows = Rc::new(self.change_rows(home, repo, work));
        let shown = rows.iter().filter(|it| matches!(it, Row::Change(..)));
        let view = ChangesView {
            theme: self.theme.clone(),
            icons: Rc::clone(&self.icons),
            chinese: self.chinese,
            home: home.clone(),
            chosen: work.chosen.clone(),
            hovered: self.side.hovered.clone(),
            folded: work.folded.iter().copied().collect(),
            base: work.compared.as_ref().map(|it| it.base.clone()),
            shown: Rc::new(shown.map(Row::key).collect()),
            picked: work.picks.all().to_vec(),
            now: now(),
            rows: Rc::clone(&rows),
        };
        let keys = Rc::clone(&rows);
        list(List {
            margin: 2.0,
            place: Some(Rc::clone(&work.place)),
            ..List::new(
                rows.len(),
                RowHeight::Exactly(LINE),
                move |at| keys[at].key(),
                move |at| view.row(at),
            )
        })
        .name("changes")
    }

    fn change_menu(&self, home: &Home, change: &Change) -> Vec<Item> {
        let work = self.side.work.get(&home.folder);
        if let Some((repo, work)) = self.repo(home).zip(work) {
            let picked = self.picked_changes(repo, work);
            if picked.len() > 1 && picked.contains(change) {
                return self.batch_of_changes(home, &picked);
            }
        }
        let own = || (home.clone(), change.clone());
        let mut items: Vec<Item> = Vec::new();
        let look = own();
        items.push(
            item(self.say("查看改动", "Show Changes"), move |desk| {
                desk.look_at_change(&look.0, &look.1, true);
            })
            .symbol("plus.forwardslash.minus")
            .into(),
        );
        if change.conflict.is_some() {
            for (zh, en, side) in [
                ("全用当前分支的", "Take Ours", "ours"),
                ("全用合进来的", "Take Theirs", "theirs"),
            ] {
                let own = own();
                items.push(
                    item(self.say(zh, en), move |desk| {
                        desk.settle(&own.0, &own.1.path, side);
                    })
                    .into(),
                );
            }
            let done = own();
            items.push(
                item(
                    self.say("标为已解决", "Mark as Resolved"),
                    move |desk| {
                        desk.stage(&done.0, std::slice::from_ref(&done.1), true);
                    },
                )
                .symbol("checkmark")
                .into(),
            );
        } else {
            let stages = change.area != Area::Staged;
            let title = if stages {
                self.say("暂存", "Stage")
            } else {
                self.say("取消暂存", "Unstage")
            };
            let (stage, discard) = (own(), own());
            items.push(
                item(title, move |desk| {
                    desk.stage(&stage.0, std::slice::from_ref(&stage.1), stages);
                })
                .symbol(if stages { "plus" } else { "minus" })
                .into(),
            );
            items.push(
                item(
                    self.say("丢弃改动…", "Discard Changes…"),
                    move |desk| {
                        desk.discard_changes(&discard.0, vec![discard.1.clone()]);
                    },
                )
                .symbol("arrow.uturn.backward")
                .into(),
            );
        }
        if change.is_repo {
            let inner = own();
            let title = self.say("去这个子模块里提交", "Work in This Submodule");
            let go = item(title, move |desk| {
                let folder = inner.0.path(&inner.1.path);
                let chosen = &mut desk.side.repo_in;
                chosen.insert(inner.0.workspace.clone(), folder);
            });
            items.push(go.symbol("shippingbox").into());
        }
        if change.area == Area::Untracked {
            let ignored = own();
            items.push(
                item(
                    self.say("加到 .gitignore", "Add to .gitignore"),
                    move |desk| {
                        let request = ignored.0.of_git(json!({ "filePath": ignored.1.path }));
                        let home = ignored.0.clone();
                        desk.client
                            .ask("git:appendGitignore", vec![request], move |desk, done| {
                                if let Err(error) = done {
                                    desk.complain(error);
                                }
                                desk.look_at_repo_now(&home);
                            });
                    },
                )
                .symbol("eye.slash")
                .into(),
            );
        }
        items.push(Item::Line);
        items.extend(self.changed_menu(home, &change.path));
        items
    }

    /// The number beside the title of the page.
    pub(in crate::desk) fn changes_count(&self, home: &Home) -> usize {
        let own = self.repo_home(home);
        own.and_then(|it| Some(self.repo(&it)?.count()))
            .unwrap_or(0)
    }

    pub(super) fn hover_change(&mut self, key: &str, inside: bool) {
        let is_it = self.side.hovered.as_deref() == Some(key);
        if inside {
            self.side.hovered = Some(key.to_owned());
        } else if is_it {
            self.side.hovered = None;
        }
    }

    pub(super) fn is_on_changes(&self) -> bool {
        self.side.page == Page::Changes
    }
}

struct ChangesView {
    theme: Theme,
    icons: Rc<FileIcons>,
    chinese: bool,
    home: Home,
    chosen: Option<String>,
    hovered: Option<String>,
    folded: Vec<&'static str>,
    base: Option<String>,
    /// The changes that are listed, by what they are picked by, and those that are.
    shown: Rc<Vec<String>>,
    picked: Vec<String>,
    now: u64,
    rows: Rc<Vec<Row>>,
}

impl ChangesView {
    fn say(&self, chinese: &'static str, english: &'static str) -> &'static str {
        if self.chinese {
            chinese
        } else {
            english
        }
    }

    fn row(&self, at: usize) -> Element {
        let theme = &self.theme;
        let Some(shown) = self.rows.get(at) else {
            return space();
        };
        let key = shown.key();
        let hovered = self.hovered.as_ref() == Some(&key);
        let inner = match shown {
            Row::Head {
                id,
                title,
                count,
                changes,
            } => self.head(id, title, *count, changes, hovered),
            Row::Folder { .. } => self.folder(shown, hovered),
            Row::Change(change, depth) => self.change(change, *depth, hovered),
            Row::Older(change, depth) => self.older(change, *depth),
            Row::Commit(commit, is_new) => self.commit(commit, *is_new),
            Row::More => {
                let own = self.home.clone();
                let title = self.say("更早的提交", "Earlier commits");
                row([words(title, 12.5, theme.muted_foreground)])
                    .name(title)
                    .on_click(on(move |desk| desk.read_history(&own, true)))
            }
            Row::Said(text) => {
                return row([words(text, 12.5, theme.muted_foreground)])
                    .height(LINE)
                    .pad_x(14.0);
            }
        };
        let chosen = if self.picked.is_empty() {
            self.chosen.as_ref() == Some(&key)
        } else {
            self.picked.contains(&key)
        };
        let own = key.clone();
        let inner = inner
            .gap(6.0)
            .height(LINE)
            .grow()
            .pad(0.0, 6.0, 0.0, 9.0)
            .radius(6.0)
            .background_if(chosen, theme.accent)
            .hover(theme.accent.alpha(0.5))
            .on_hover(hears(move |desk: &mut Desk, inside| {
                desk.hover_change(&own, inside);
            }));
        row([inner]).height(LINE).pad_x(4.0)
    }

    fn small(&self, sign: &str, hint: &'static str, act: impl Fn(&mut Desk) + 'static) -> Element {
        row([icon(sign, 12.0, self.theme.muted_foreground)])
            .name(hint)
            .hint(hint)
            .justify(Align::Center)
            .size(20.0, 20.0)
            .radius(5.0)
            .hover(self.theme.accent)
            .on_click(on(act))
    }

    /// What can be done with changes at once: throwing them away, staging them, or taking that back.
    fn ways(&self, changes: &[Change]) -> Vec<Element> {
        let Some(first) = changes.first() else {
            return Vec::new();
        };
        let mut ways = Vec::new();
        let own = || (self.home.clone(), changes.to_vec());
        if first.area == Area::Staged {
            let own = own();
            ways.push(
                self.small("minus", self.say("取消暂存", "Unstage"), move |desk| {
                    desk.stage(&own.0, &own.1, false);
                }),
            );
            return ways;
        }
        if first.conflict.is_none() {
            let own = own();
            let hint = self.say("丢弃改动", "Discard changes");
            ways.push(self.small("arrow.uturn.backward", hint, move |desk| {
                desk.discard_changes(&own.0, own.1.clone());
            }));
        }
        let (sign, hint) = if first.conflict.is_some() {
            ("checkmark", self.say("标为已解决", "Mark as resolved"))
        } else {
            ("plus", self.say("暂存", "Stage"))
        };
        let own = own();
        ways.push(self.small(sign, hint, move |desk| desk.stage(&own.0, &own.1, true)));
        ways
    }

    fn head(
        &self,
        id: &'static str,
        title: &str,
        count: usize,
        changes: &[Change],
        hovered: bool,
    ) -> Element {
        let quiet = self.theme.muted_foreground;
        let folded = self.folded.contains(&id);
        let arrow = if folded {
            "chevron.right"
        } else {
            "chevron.down"
        };
        let mut parts = vec![
            row([icon(arrow, 9.0, quiet).semibold()])
                .width(10.0)
                .justify(Align::Center),
            words(title, 12.0, quiet).medium().grow(),
        ];
        if hovered {
            let home = self.home.clone();
            if id == "open" || id == "staged" || id == "conflicts" {
                let hint = self.say("查看所有改动", "Show all changes");
                let sign = "rectangle.stack";
                parts.push(self.small(sign, hint, move |desk| desk.look_at_all(&home)));
                parts.extend(self.ways(changes));
            } else if id == "history" {
                let hint = self.say("Git 图谱", "Git graph");
                let sign = "point.3.connected.trianglepath.dotted";
                parts.push(self.small(sign, hint, move |desk| desk.open_graph(&home)));
            } else if let (true, Some(base)) = (id == "branch", self.base.clone()) {
                let hint = self.say("查看所有改动", "Show all changes");
                parts.push(self.small("rectangle.stack", hint, move |desk| {
                    let source = Source::Branch {
                        base: base.clone(),
                        path: None,
                    };
                    desk.open_comparison(&home, &source, true);
                }));
            }
        }
        if count > 0 {
            parts.push(words(count.to_string(), 11.5, quiet));
        }
        let own = self.home.clone();
        row(parts)
            .name(format!("section {id}"))
            .on_click(on(move |desk| {
                let folded = &mut desk.work_mut(&own).folded;
                if !folded.remove(id) {
                    folded.insert(id);
                }
            }))
    }

    fn folder(&self, shown: &Row, hovered: bool) -> Element {
        let Row::Folder {
            id,
            path,
            name,
            depth,
            is_folded,
            changes,
        } = shown
        else {
            return space();
        };
        let quiet = self.theme.muted_foreground;
        let arrow = if *is_folded {
            "chevron.right"
        } else {
            "chevron.down"
        };
        let mut parts = vec![
            row([]).width(6.0 + *depth as f64 * STEP),
            row([icon(arrow, 8.0, quiet).semibold()])
                .width(10.0)
                .justify(Align::Center),
            self.icons.folder(&self.theme, path, !is_folded, 12.0),
            words(name, 12.5, quiet).grow(),
        ];
        if hovered {
            parts.extend(self.ways(changes));
        }
        let (own, key) = (self.home.clone(), folder_key(id, path));
        row(parts)
            .name(format!("changes in {path}"))
            .on_click(on(move |desk| {
                let folders = &mut desk.work_mut(&own).folders;
                if !folders.remove(&key) {
                    folders.insert(key.clone());
                }
            }))
    }

    /// The name of a changed file, where it is, and how much changed in it.
    fn about(&self, change: &Change, depth: Option<usize>) -> Vec<Element> {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let (folder, name) = split(&change.path);
        let color = change.sign.color(theme);
        let inset = depth.map_or(10.0, |it| 22.0 + it as f64 * STEP);
        let beside = match &change.old {
            Some(old) => format!("← {old}"),
            None if depth.is_some() => String::new(),
            None => folder.to_owned(),
        };
        vec![
            row([]).width(inset),
            self.icons.file(theme, &change.path, 12.0),
            words(name, 13.0, color),
            words(beside, 11.5, quiet).grow(),
        ]
    }

    fn change(&self, change: &Change, depth: Option<usize>, hovered: bool) -> Element {
        let theme = &self.theme;
        let mut parts = self.about(change, depth);
        if hovered {
            let path = self.home.path(&change.path);
            let hint = self.say("打开文件", "Open the file");
            parts.push(self.small("doc.text", hint, move |desk| desk.open_file(&path)));
            parts.extend(self.ways(std::slice::from_ref(change)));
        } else {
            parts.extend(counts(
                theme,
                change.added.unwrap_or(0),
                change.removed.unwrap_or(0),
            ));
        }
        parts.push(
            words(change.sign.letter(), 11.0, change.sign.color(theme))
                .medium()
                .width(12.0),
        );
        let own = (self.home.clone(), change.clone());
        let of_menu = own.clone();
        let shown = Rc::clone(&self.shown);
        row(parts)
            .name(format!("change {}", change.path))
            .on_click(hears(move |desk: &mut Desk, click: Click| {
                desk.click_change(&own.0, &own.1, click, &shown);
            }))
            .on_menu(menu(move |desk| desk.change_menu(&of_menu.0, &of_menu.1)))
    }

    fn older(&self, change: &Change, depth: Option<usize>) -> Element {
        let theme = &self.theme;
        let mut parts = self.about(change, depth);
        parts.extend(counts(
            theme,
            change.added.unwrap_or(0),
            change.removed.unwrap_or(0),
        ));
        parts.push(
            words(change.sign.letter(), 11.0, change.sign.color(theme))
                .medium()
                .width(12.0),
        );
        let (home, path) = (self.home.clone(), change.path.clone());
        let (of_menu, own) = (home.clone(), path.clone());
        let base = self.base.clone().unwrap_or_default();
        row(parts)
            .name(format!("branch change {}", change.path))
            .on_click(hears(move |desk: &mut Desk, click: Click| {
                let source = Source::Branch {
                    base: base.clone(),
                    path: Some(path.clone()),
                };
                desk.work_mut(&home).chosen = Some(format!("older {path}"));
                desk.open_comparison(&home, &source, click.count > 1);
            }))
            .on_menu(menu(move |desk| desk.changed_menu(&of_menu, &own)))
    }

    fn commit(&self, commit: &Commit, is_new: bool) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let dot = if is_new {
            icon("arrow.up.circle", 11.0, theme.info)
        } else {
            icon("circle", 7.0, quiet)
        };
        let mut parts = vec![
            row([dot]).width(12.0).justify(Align::Center),
            words(&commit.subject, 13.0, theme.foreground).grow(),
        ];
        for name in commit.refs.iter().take(2) {
            parts.push(
                row([words(&name.name, 10.5, quiet)])
                    .height(16.0)
                    .max_width(110.0)
                    .pad_x(5.0)
                    .radius(4.0)
                    .background(theme.muted),
            );
        }
        parts.push(words(ago(self.chinese, commit.at, self.now), 11.5, quiet));
        let own = (self.home.clone(), commit.id.clone());
        let of_menu = (self.home.clone(), commit.clone());
        row(parts)
            .name(format!("commit {}", commit.short))
            .hint(format!("{} · {}", commit.author, commit.subject))
            .on_click(hears(move |desk: &mut Desk, click: Click| {
                desk.look_at_commit(&own.0, &own.1, click.count > 1);
            }))
            .on_menu(menu(move |desk| desk.commit_ways(&of_menu.0, &of_menu.1)))
    }
}
