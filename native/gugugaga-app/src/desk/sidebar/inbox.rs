//! What agents want or have done, wherever they are: the sidebar can show this instead of the
//! workspaces.

use gugugaga_kit::element::*;
use gugugaga_kit::list::{List, Place, RowHeight};
use gugugaga_kit::menu::Item;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::HashSet;
use std::rc::Rc;

use super::ago;
use crate::backend::now;
use crate::desk::agents::{self, Agent, Work};
use crate::desk::parts::*;
use crate::desk::picks::Picks;
use crate::desk::Desk;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Wanted {
    #[default]
    All,
    NeedsYou,
    Done,
    Failed,
}

const WANTED: [(Wanted, &str, (&str, &str)); 4] = [
    (Wanted::All, "all", ("全部", "All")),
    (Wanted::NeedsYou, "needs-you", ("需要你", "Needs You")),
    (Wanted::Done, "done", ("已完成", "Done")),
    (Wanted::Failed, "failed", ("失败", "Failed")),
];

#[derive(Default)]
pub struct Inbox {
    pub open: bool,
    wanted: Wanted,
    unread_only: bool,
    /// What was read while only the unread is shown stays until the user is done with it.
    lingers: HashSet<String>,
    /// The one the user went to last.
    at: Option<String>,
    pub picks: Picks,
    place: Rc<RefCell<Option<Place>>>,
}

/// An agent that wants something, or has done something.
struct Entry<'a> {
    pane: &'a String,
    agent: &'a Agent,
    /// Its bot's name, or that of its workspace.
    place: String,
    kind: Wanted,
}

impl Entry<'_> {
    /// Whether the user still has something to do with it.
    fn is_new(&self) -> bool {
        self.agent.is_news()
    }
}

impl Inbox {
    pub fn restore(&mut self, ui: &Value) {
        let kept = ui["activityInboxStatusFilter"].as_str().unwrap_or_default();
        let kept = WANTED.iter().find(|it| it.1 == kept);
        self.wanted = kept.map_or_else(Default::default, |it| it.0);
        self.unread_only = ui["agentsReadFilter"] == "unread";
    }

    pub fn keep(&self, ui: &mut Value) {
        let wanted = WANTED.iter().find(|it| it.0 == self.wanted);
        ui["activityInboxStatusFilter"] = json!(wanted.map(|it| it.1));
        ui["agentsReadFilter"] = json!(if self.unread_only { "unread" } else { "all" });
    }
}

impl Desk {
    /// Everything that is in the inbox, the latest first.
    fn all_entries(&self) -> Vec<Entry<'_>> {
        let all = self.agents.iter().filter_map(|(pane, agent)| {
            let kind = match agent.work {
                Work::Working => return None,
                Work::Waiting => Wanted::NeedsYou,
                Work::Done if agent.fresh || agent.stopped => return None,
                Work::Done if agent.failed => Wanted::Failed,
                Work::Done => Wanted::Done,
            };
            if kind != Wanted::NeedsYou && self.seen.is_cleared(pane, agent.since) {
                return None;
            }
            let place = {
                // The agent that started a helper hears of it.
                if kind == Wanted::Done && self.backend.is_helper(pane) {
                    return None;
                }
                let (tab, _) = pane.rsplit_once(':')?;
                let room = self.rooms.get(&agent.workspace)?;
                room.tabs.contains_key(tab).then_some(())?;
                self.space(&agent.workspace)?.name.clone()
            };
            Some(Entry {
                pane,
                agent,
                place,
                kind,
            })
        });
        let mut all: Vec<Entry> = all.collect();
        all.sort_by_key(|it| (Reverse(it.agent.since), it.pane));
        all
    }

    /// The part of it the user wants to see.
    fn entries_shown(&self) -> Vec<Entry<'_>> {
        let own = &self.inbox;
        let wanted = self.search.trim().to_lowercase();
        let mut all = self.all_entries();
        all.retain(|it| {
            let fits = own.wanted == Wanted::All || own.wanted == it.kind;
            let is_told = !own.unread_only || it.is_new() || own.lingers.contains(it.pane);
            fits && is_told && (wanted.is_empty() || self.words_of(it).contains(&wanted))
        });
        if own.unread_only {
            all.sort_by_key(|it| !it.is_new() && !own.lingers.contains(it.pane));
        }
        all
    }

    /// Everything one could look for it by.
    fn words_of(&self, entry: &Entry) -> String {
        let agent = entry.agent;
        let space = self.space(&agent.workspace);
        let branch = space.map(|it| it.branch.as_str()).unwrap_or_default();
        let owner = space.map(|it| self.owner_name(it)).unwrap_or_default();
        let parts = [
            &agent.title(),
            &agent.prompt,
            &agent.said,
            &entry.place,
            branch,
            &owner,
            &agents::name(&agent.kind),
        ];
        parts.join("\n").to_lowercase()
    }

    /// How many entries still want the user.
    pub(super) fn count_news(&self) -> usize {
        self.all_entries().iter().filter(|it| it.is_new()).count()
    }

    pub(in crate::desk) fn toggle_inbox(&mut self) {
        let open = !self.inbox.open || self.sidebar_hidden;
        self.inbox.open = open;
        self.inbox.picks.clear();
        self.inbox.lingers.clear();
        self.picks.clear();
        self.leave_peek();
        if open {
            self.side.prefer_panel = false;
            self.sidebar_hidden = false;
        }
        self.search.clear();
        self.remember();
    }

    fn change_inbox(&mut self, change: impl FnOnce(&mut Inbox)) {
        change(&mut self.inbox);
        self.inbox.lingers.clear();
        self.inbox.picks.clear();
        self.remember();
    }

    /// Goes to the first of what was looked for.
    pub(in crate::desk) fn take_first_entry(&mut self) {
        let first = self.entries_shown().first().map(|it| it.pane.clone());
        if let Some(pane) = first {
            self.end_search();
            self.open_entry(&pane);
        }
    }

    fn open_entry(&mut self, pane: &str) {
        let Some(agent) = self.agents.get(pane) else {
            return;
        };
        let workspace = agent.workspace.clone();
        self.inbox.at = Some(pane.to_owned());
        self.inbox.lingers.insert(pane.to_owned());
        self.go_to_pane(&workspace, pane);
        self.mark_read(&[pane.to_owned()]);
    }

    fn click_entry(&mut self, pane: &str, click: Click) {
        let shown = self.entries_shown();
        let shown: Vec<String> = shown.iter().map(|it| it.pane.clone()).collect();
        if !self.inbox.picks.take(click, pane, &shown, None) {
            self.open_entry(pane);
        }
    }

    // ---- what it looks like ----

    pub(super) fn inbox_page(&self) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let entries = self.entries_shown();
        let all = self.all_entries();
        let new: Vec<String> = {
            let new = all.iter().filter(|it| it.is_new());
            new.map(|it| it.pane.clone()).collect()
        };
        let own = &self.inbox;
        let title = WANTED.iter().find(|it| it.0 == own.wanted);
        let title = title.map_or("", |it| self.say(it.2 .0, it.2 .1));
        let wanted = row([
            words(title, 12.0, quiet).medium(),
            icon("chevron.down", 8.0, quiet),
        ]);
        let wanted = wanted
            .name("inbox filter")
            .hint(self.say("按状态筛选", "Filter by State"))
            .gap(4.0)
            .height(24.0)
            .pad_x(6.0)
            .radius(6.0)
            .hover(theme.accent)
            .opens(menu(Self::wanted_menu));
        let (sign, hint) = if own.unread_only {
            (
                "envelope.badge.fill",
                self.say("也显示已读的", "Show Read Ones Too"),
            )
        } else {
            ("envelope.badge", self.say("只看未读", "Only Unread"))
        };
        let color = if own.unread_only { theme.info } else { quiet };
        let unread = row([icon(sign, 14.0, color)])
            .name("only unread")
            .hint(hint)
            .justify(Align::Center)
            .size(26.0, 26.0)
            .radius(6.0)
            .hover(theme.accent)
            .on_click(on(|desk| {
                desk.change_inbox(|it| it.unread_only = !it.unread_only);
            }));
        let read = symbol(
            theme,
            "checkmark.circle",
            self.say("全部标为已读", "Mark All as Read"),
            on(move |desk| desk.mark_read(&new)),
        );
        let gone: Vec<String> = {
            let gone = all
                .iter()
                .filter(|it| !it.is_new() && it.kind != Wanted::NeedsYou);
            gone.map(|it| it.pane.clone()).collect()
        };
        let clear = symbol(
            theme,
            "tray.and.arrow.down",
            self.say("清除已读的", "Clear Read Ones"),
            on(move |desk| desk.clear_panes(&gone)),
        );
        let head = row([wanted, space(), unread, read, clear]).pad(4.0, 6.0, 2.0, 8.0);
        let body = if entries.is_empty() {
            self.empty_inbox(all.is_empty())
        } else {
            let drawn: Vec<Element> = entries.iter().map(|it| self.entry_line(it)).collect();
            let keys: Vec<String> = entries.iter().map(|it| it.pane.clone()).collect();
            list(List {
                margin: 2.0,
                place: Some(Rc::clone(&own.place)),
                ..List::new(
                    drawn.len(),
                    RowHeight::About(70.0),
                    move |at| keys[at].clone(),
                    move |at| drawn[at].clone(),
                )
            })
            .name("inbox")
        };
        let page = column([head, body.grow()]).key("inbox page").grow();
        match self.entries_bar() {
            Some(bar) => page.with(bar),
            None => page,
        }
    }

    fn wanted_menu(&self) -> Vec<Item> {
        let all = WANTED.iter().map(|(wanted, _, said)| {
            let wanted = *wanted;
            let choose = item(self.say(said.0, said.1), move |desk| {
                desk.change_inbox(|it| it.wanted = wanted);
            });
            choose.checked(self.inbox.wanted == wanted).into()
        });
        all.collect()
    }

    fn empty_inbox(&self, nothing: bool) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let own = &self.inbox;
        let is_narrowed = own.wanted != Wanted::All || !self.search.trim().is_empty();
        let mut parts = vec![icon("tray", 22.0, quiet)];
        let say = |zh, en| words(self.say(zh, en), 13.0, theme.foreground).medium();
        let act =
            |zh, en, act: Handler<Click>| button(theme, self.say(zh, en), Kind::Secondary, act);
        if !nothing && is_narrowed {
            parts.push(say("没有匹配的活动", "Nothing Fits"));
            parts.push(act(
                "清除筛选",
                "Clear the Filters",
                on(|desk| {
                    desk.search.clear();
                    desk.change_inbox(|it| (it.wanted, it.unread_only) = (Wanted::All, false));
                }),
            ));
        } else if !nothing {
            parts.push(say("都看过了", "All Caught Up"));
            parts.push(act(
                "显示已读的",
                "Show Read Ones",
                on(|desk| desk.change_inbox(|it| it.unread_only = false)),
            ));
        } else {
            parts.push(say("都处理完了", "All Caught Up"));
            let about = self.say(
                "在等你的 Agent 和做完的事会出现在这里。还在干活的，看工作区列表。",
                "Agents that wait for you and what they have done show up here. Those at work are in the list of workspaces.",
            );
            parts.push(words(about, 12.0, quiet).lines(0).text_align(Align::Center));
        }
        column(parts)
            .name("empty inbox")
            .align(Align::Center)
            .gap(10.0)
            .pad(48.0, 24.0, 0.0, 24.0)
    }

    fn entry_line(&self, entry: &Entry) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let agent = entry.agent;
        let is_new = entry.is_new();
        let mark = {
            let project = self.space(&agent.workspace).map(|it| it.project.as_str());
            match project.filter(|it| !it.starts_with("group:")) {
                Some(project) => self.mark(project, 22.0),
                None => icon("folder", 16.0, quiet),
            }
        };
        let title = words(
            agent.title(),
            13.0,
            if is_new { theme.foreground } else { quiet },
        );
        let title = if is_new { title.semibold() } else { title };
        let mut head = vec![title.grow()];
        if is_new {
            head.push(icon("circle.fill", 7.0, theme.info).name("new"));
        }
        head.push(words(ago(self.chinese, agent.since, now()), 11.0, quiet));
        let (state, color) = match entry.kind {
            Wanted::NeedsYou => (self.say("需要你", "Needs You"), theme.warning),
            Wanted::Failed => (self.say("失败", "Failed"), theme.destructive),
            _ => (self.say("完成", "Done"), quiet),
        };
        let mut lines = vec![row(head).gap(6.0)];
        if !agent.said.is_empty() {
            let color = if is_new {
                theme.foreground.alpha(0.8)
            } else {
                quiet
            };
            lines.push(words(&agent.said, 12.0, color).lines(2));
        }
        lines.push(
            row([
                agents::state(theme, agent, 10.5),
                words(state, 11.0, color),
                words("·", 11.0, quiet),
                words(&entry.place, 11.0, quiet).grow(),
                agents::sign(theme, &agent.kind, 12.0),
            ])
            .gap(4.0),
        );
        let picked = self.inbox.picks.has(entry.pane);
        let is_at = self.inbox.at.as_ref() == Some(entry.pane);
        let back = if picked {
            Some(theme.info.alpha(if theme.dark { 0.28 } else { 0.16 }))
        } else {
            is_at.then(|| theme.accent.alpha(if theme.dark { 0.6 } else { 1.0 }))
        };
        let (pane, own) = (entry.pane.clone(), entry.pane.clone());
        let mut line = row([mark, column(lines).gap(3.0).grow()])
            .name(format!("activity {}", agent.title()))
            .grow()
            .align(Align::Start)
            .gap(9.0)
            .pad(8.0, 10.0, 8.0, 10.0)
            .radius(8.0)
            .hover(back.unwrap_or(theme.sidebar_accent))
            .on_click(hears(move |desk: &mut Self, click| {
                desk.click_entry(&pane, click);
            }))
            .on_menu(menu(move |desk| desk.entry_menu(&own)));
        if let Some(back) = back {
            line = line.background(back);
        }
        row([line]).pad(1.0, 8.0, 1.0, 8.0)
    }

    /// What can be done with an entry, or with all that are picked if it is one of them.
    fn entry_menu(&self, pane: &str) -> Vec<Item> {
        let picks = &self.inbox.picks;
        let panes = if picks.has(pane) {
            picks.all().to_vec()
        } else {
            super::super::enter(|desk| desk.inbox.picks.clear());
            vec![pane.to_owned()]
        };
        self.panes_menu(panes)
    }

    fn panes_menu(&self, panes: Vec<String>) -> Vec<Item> {
        let of = |is: &dyn Fn(&Agent) -> bool| -> Vec<String> {
            let some = panes
                .iter()
                .filter(|it| self.agents.get(*it).is_some_and(is));
            some.cloned().collect()
        };
        let new = of(&|it| it.is_news());
        let old = of(&|it| !it.is_news() && it.work == Work::Done);
        let done = of(&|it| it.work == Work::Done);
        type Act = fn(&mut Desk, &[String]);
        let act = |title: &str, sign: &str, panes: Vec<String>, act: Act| {
            let some = !panes.is_empty();
            let made = item(title, move |desk| {
                act(desk, &panes);
                desk.inbox.picks.clear();
            });
            Item::from(made.symbol(sign).enabled(some))
        };
        vec![
            act(
                self.say("标为已读", "Mark as Read"),
                "envelope.open",
                new,
                Self::mark_read,
            ),
            act(
                self.say("标为未读", "Mark as Unread"),
                "envelope.badge",
                old,
                Self::mark_unread,
            ),
            Item::Line,
            act(self.say("清除", "Clear"), "xmark", done, Self::clear_panes),
        ]
    }

    /// Says how many entries are picked, and what can be done with them.
    fn entries_bar(&self) -> Option<Element> {
        let picks = &self.inbox.picks;
        if !picks.any {
            return None;
        }
        let theme = &self.theme;
        let count = picks.all().len();
        let told = if self.chinese {
            format!("已选 {count} 条")
        } else {
            format!("{count} picked")
        };
        let act = |sign: &str, hint: &str, act: fn(&mut Desk, &[String])| {
            let panes = picks.all().to_vec();
            symbol(
                theme,
                sign,
                hint,
                on(move |desk| {
                    act(desk, &panes);
                    desk.inbox.picks.clear();
                }),
            )
        };
        let bar = row([
            words(told, 12.0, theme.foreground).medium().grow(),
            act(
                "envelope.open",
                self.say("所选标为已读", "Mark Them as Read"),
                Self::mark_read,
            ),
            act(
                "envelope.badge",
                self.say("所选标为未读", "Mark Them as Unread"),
                Self::mark_unread,
            ),
            act(
                "tray.and.arrow.down",
                self.say("清除所选", "Clear Them"),
                Self::clear_panes,
            ),
            symbol(
                theme,
                "xmark",
                self.say("取消选择", "Pick None"),
                on(|desk| desk.inbox.picks.clear()),
            ),
        ]);
        let bar = bar
            .name("picked activity")
            .gap(2.0)
            .grow()
            .height(34.0)
            .pad(0.0, 4.0, 0.0, 10.0)
            .radius(8.0)
            .background(theme.sidebar_accent);
        Some(row([bar]).key("entries bar").pad(4.0, 8.0, 2.0, 8.0))
    }
}
