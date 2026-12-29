//! What there is to know of a workspace, beside its row when the pointer rests there.

use gugugaga_kit::element::*;
use gugugaga_kit::markdown::{self, Block};
use std::rc::Rc;
use std::time::Duration;

use crate::backend::now;
use crate::desk::agents::{self, Agent, Work};
use crate::desk::model::{Link, Maker, Space};
use crate::desk::parts::*;
use crate::desk::Desk;

/// How long the pointer rests on a row before the card opens, and when one was open a moment ago.
const REST: u64 = 550;
const NEXT: u64 = 120;
/// How long the way from the row to its card may take.
const LEAVE: u64 = 160;
const SOON: u64 = 400;

const WIDE: f64 = 330.0;
const GAP: f64 = 6.0;
/// How many ports and agents are listed.
const FEW: usize = 5;

#[derive(Default)]
pub struct Peek {
    /// The row the pointer is on, and whether it is on the card.
    over: Option<String>,
    on_card: bool,
    /// Whatever was planned before counts no more.
    turn: u64,
    open: Option<String>,
    closed_at: u64,
    /// The note of the open one, with the text it was made from.
    note: Option<(String, Rc<Vec<Block>>)>,
}

impl Desk {
    /// The pointer came to a row, or left it.
    pub(super) fn point_at(&mut self, id: &str, inside: bool) {
        self.unchanged = true;
        let peek = &mut self.peek;
        if inside {
            peek.over = Some(id.to_owned());
        } else if peek.over.as_deref() == Some(id) {
            peek.over = None;
        } else {
            return;
        }
        peek.turn += 1;
        let is_soon = peek.open.is_some() || now().saturating_sub(peek.closed_at) < SOON;
        let wait = match (inside, is_soon) {
            (true, false) => REST,
            (true, true) => NEXT,
            (false, _) => LEAVE,
        };
        self.look_later(wait);
    }

    fn look_later(&self, wait: u64) {
        let turn = self.peek.turn;
        self.later(Duration::from_millis(wait), move |desk| {
            if desk.peek.turn != turn || desk.peek.on_card || desk.peek.open == desk.peek.over {
                desk.unchanged = true;
                return;
            }
            match desk.peek.over.clone() {
                Some(id) => desk.open_peek(&id),
                None => desk.leave_peek(),
            }
        });
    }

    fn open_peek(&mut self, id: &str) {
        if self.is_covered() || self.carried.is_some() || self.leaving.contains(id) {
            return self.leave_peek();
        }
        let note = self.space(id).map(|it| it.comment.trim().to_owned());
        let note = note.filter(|it| !it.is_empty());
        self.peek.note = note.map(|it| {
            let blocks = Rc::new(markdown::parse(&it));
            (it, blocks)
        });
        self.peek.open = Some(id.to_owned());
    }

    pub(in crate::desk) fn leave_peek(&mut self) {
        self.peek.turn += 1;
        self.peek.on_card = false;
        if self.peek.open.take().is_some() {
            self.peek.closed_at = now();
        } else {
            self.unchanged = true;
        }
    }

    fn point_at_card(&mut self, inside: bool) {
        self.unchanged = true;
        self.peek.on_card = inside;
        self.peek.turn += 1;
        if !inside {
            self.look_later(LEAVE);
        }
    }

    pub(in crate::desk) fn peek_layer(&self) -> Option<Element> {
        let id = self.peek.open.as_deref()?;
        if self.sidebar_hidden || self.is_covered() || self.carried.is_some() {
            return None;
        }
        let space = self.space(id)?;
        let (_, y, _, height) = self.tree.frame(&format!("row-{id}"))?;
        let theme = &self.theme;
        let mut parts = vec![self.peek_head(space)];
        parts.extend(self.peek_agents(space));
        parts.extend(self.peek_links(space));
        parts.extend(self.peek_ports(space));
        parts.extend(self.peek_note(space));
        parts.extend(self.peek_maker(space));
        let card = column(parts)
            .name("workspace card")
            .key(format!("card of {id}"))
            .gap(10.0)
            .padding(12.0)
            .width(WIDE)
            .radius(12.0)
            .border(theme.border)
            .background(theme.popover)
            .shadow()
            .on_click(on(|_| {}))
            .on_hover(hears(Self::point_at_card));
        let left = Some(self.sidebar_width + GAP);
        // It grows to where there is more room.
        let card = if y < self.size.height / 2.0 {
            card.place(Some(y.max(GAP)), None, None, left)
        } else {
            let bottom = self.size.height - y - height;
            card.place(None, None, Some(bottom.max(GAP)), left)
        };
        Some(row([card]).key("workspace card").lets_through())
    }

    fn peek_head(&self, space: &Space) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let status = self.choices.status_of(space);
        let mut title = vec![words(&space.name, 14.0, theme.foreground)
            .semibold()
            .lines(2)
            .grow()];
        title.extend(status.map(|it| {
            let (sign, color) = it.sign(theme);
            let said = words(it.title(self.chinese), 11.5, quiet);
            row([icon(sign, 11.0, color), said]).gap(4.0)
        }));
        let ws_chat = space.id.clone();
        title.push(symbol(
            theme,
            "square.and.pencil",
            self.say("新建会话", "New Session"),
            on(move |desk| {
                desk.new_workspace_session(&ws_chat, None);
            }),
        ));
        let own = space.clone();
        let edit = self.say("编辑详情…", "Edit Details…");
        title.push(symbol(
            theme,
            "pencil",
            edit,
            on(move |desk| desk.edit_details(&own)),
        ));
        let mut parts = vec![row(title).gap(8.0)];
        let mut about = vec![
            self.mark(&space.project, 13.0),
            words(self.owner_name(space), 12.0, quiet).shrink(),
        ];
        if !space.branch.is_empty() {
            let (branch, hint) = (
                space.branch.clone(),
                self.say("复制分支名", "Copy Branch Name"),
            );
            about.push(
                row([
                    icon("arrow.triangle.branch", 10.0, quiet),
                    words(&space.branch, 12.0, quiet).shrink(),
                    icon("doc.on.doc", 9.0, quiet),
                ])
                .name("copy branch")
                .hint(hint)
                .gap(4.0)
                .height(18.0)
                .pad_x(4.0)
                .radius(5.0)
                .shrink()
                .hover(theme.accent)
                .on_click(on(move |_| gugugaga_kit::clipboard::write(&branch))),
            );
        }
        parts.push(row(about).gap(5.0));
        if let Some(why) = &space.nameless {
            let said = self.say("没能起好名字：", "It could not be named: ");
            parts.push(
                row([
                    icon("exclamationmark.triangle", 11.0, theme.warning),
                    words(format!("{said}{why}"), 12.0, quiet).lines(3).grow(),
                ])
                .gap(6.0)
                .align(Align::Start),
            );
        }
        column(parts).gap(5.0)
    }

    /// One line that leads somewhere.
    fn peek_line(&self, parts: Vec<Element>, name: String, act: Handler<Click>) -> Element {
        row(parts)
            .name(name)
            .gap(6.0)
            .height(26.0)
            .pad_x(7.0)
            .radius(6.0)
            .hover(self.theme.accent)
            .on_click(act)
    }

    /// The agents that work or want something.
    fn peek_agents(&self, space: &Space) -> Option<Element> {
        let theme = &self.theme;
        let all = self.agents_in(&space.id).into_iter();
        let is_told = |it: &(&String, &Agent)| it.1.work != Work::Done || it.1.is_news();
        let mut all: Vec<_> = all.filter(is_told).collect();
        all.sort_by_key(|it| std::cmp::Reverse(it.1.work));
        let lines = all.into_iter().take(FEW).map(|(pane, agent)| {
            let color = theme.foreground;
            let mut text = vec![span(agent.title()).color(color)];
            if !agent.said.is_empty() {
                let said = span(format!("  {}", agent.said));
                text.push(said.color(theme.muted_foreground));
            }
            let (workspace, own) = (space.id.clone(), pane.clone());
            let parts = vec![
                agents::state(theme, agent, 11.0),
                agents::sign(theme, &agent.kind, 13.0),
                spans(text, 12.0, color).grow(),
            ];
            let act = on(move |desk: &mut Self| {
                desk.leave_peek();
                desk.go_to_pane(&workspace, &own);
            });
            self.peek_line(parts, format!("card agent {}", agent.title()), act)
        });
        let lines: Vec<Element> = lines.collect();
        (!lines.is_empty()).then(|| column(lines).gap(1.0))
    }

    /// Linked issues or notes for a workspace (PR checks unavailable without GitHub integration).
    fn peek_links(&self, space: &Space) -> Option<Element> {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let mut lines = Vec::new();
        for link in &space.links {
            let sign = if link.is_pull {
                "arrow.triangle.pull"
            } else {
                "smallcircle.filled.circle"
            };
            let title = if link.title.is_empty() {
                let kind = if link.is_pull { "PR" } else { "Issue" };
                kind.to_owned()
            } else {
                link.title.clone()
            };
            let parts = vec![
                icon(sign, 12.0, quiet),
                words(title, 12.5, theme.foreground).grow(),
                words(format!("#{}", link.number), 12.0, quiet),
            ];
            let (project, own) = (space.project.clone(), link.clone());
            let act = on(move |desk: &mut Self| desk.open_link(&project, &own));
            lines.push(self.peek_line(parts, format!("card link #{}", link.number), act));
        }
        (!lines.is_empty()).then(|| column(lines).gap(1.0))
    }

    fn peek_ports(&self, _space: &Space) -> Option<Element> {
        None
    }

    fn peek_note(&self, space: &Space) -> Option<Element> {
        let (text, blocks) = self.peek.note.as_ref()?;
        if space.comment.trim() != text.as_str() {
            return None;
        }
        let shown = scroll([self.written_note(blocks)]).up_to(180.0);
        Some(
            column([shown])
                .name("card note")
                .pad(8.0, 9.0, 8.0, 9.0)
                .radius(8.0)
                .background(self.theme.muted.alpha(0.6)),
        )
    }

    fn peek_maker(&self, space: &Space) -> Option<Element> {
        let quiet = self.theme.muted_foreground;
        let (sign, told) = match space.maker.as_ref()? {
            Maker::Cli => (
                "terminal",
                self.say("用 gugugaga 命令创建", "Made with the gugugaga command")
                    .to_owned(),
            ),
            Maker::Automation { name, .. } => (
                "calendar.badge.clock",
                if self.chinese {
                    format!("由自动化“{name}”创建")
                } else {
                    format!("Made by the automation “{name}”")
                },
            ),
        };
        let line = row([icon(sign, 11.0, quiet), words(told, 12.0, quiet).grow()]).gap(6.0);
        Some(line)
    }

    /// Opens a page of GitHub or the like.
    pub(in crate::desk) fn open_address(&mut self, url: &str) {
        self.leave_peek();
        if !url.is_empty() {
            self.open_url(url);
        }
    }

    /// Opens an issue or a pull request when its URL is known.
    fn open_link(&mut self, _project: &str, link: &Link) {
        if !link.url.is_empty() {
            return self.open_address(&link.url.clone());
        }
        self.leave_peek();
        let said = self.say(
            "未包含 GitHub 集成，无法按编号查询",
            "GitHub integration is not included in GuguGaga",
        );
        self.complain(said);
    }
}
