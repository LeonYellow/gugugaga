//! A sheet over the conversation in which one can watch what a helper does.

use gugugaga_kit::element::*;
use gugugaga_kit::list::{List, Place, RowHeight, END};
use gugugaga_kit::menu::Item;
use std::cell::RefCell;
use std::rc::Rc;

use super::helpers::{active_fleet, helpers, Helper, Way};
use super::page::{duration, way_sign, TEXT};
use super::{rows, Chat, WIDEST};
use crate::backend::now;
use crate::desk::parts::*;
use crate::desk::Desk;

/// How much of the page it takes, and what is left around it.
const SHARE: f64 = 0.82;
const EDGE: f64 = 12.0;

/// The helper that is watched.
pub struct Watched {
    id: String,
    place: Rc<RefCell<Option<Place>>>,
}

impl Desk {
    pub(in crate::desk) fn helpers_of(&self, chat: &Chat) -> Rc<Vec<Helper>> {
        let book = chat.book.borrow();
        let root = self.chat_folder(&chat.id);
        Rc::new(helpers(&book.journal.items, &root, self.chinese))
    }

    pub(super) fn look_at_helper(&mut self, chat: &str, id: &str) {
        if let Some(chat) = self.chats.get_mut(chat) {
            chat.writing.focused = false;
            chat.watched = Some(Watched {
                id: id.to_owned(),
                place: Rc::default(),
            });
            // Nothing typed now is meant for the agent.
            self.window.clear_focus();
        }
    }

    /// Whether a helper of the current chat is watched.
    pub(in crate::desk) fn watches_helper(&self) -> bool {
        let chat = self.current_chat();
        let chat = chat.and_then(|it| self.chats.get(&it));
        chat.is_some_and(|chat| {
            let watched = chat.watched.as_ref();
            watched.is_some_and(|own| self.helpers_of(chat).iter().any(|it| it.is(&own.id)))
        })
    }

    pub(in crate::desk) fn leave_helper(&mut self) {
        let chat = self.current_chat();
        if let Some(chat) = chat.and_then(|it| self.chats.get_mut(&it)) {
            chat.watched = None;
            chat.writing.focused = true;
        }
    }

    fn dismiss_fleet(&mut self, chat: &str, sig: &str) {
        if let Some(chat) = self.chats.get_mut(chat) {
            chat.dismissed_fleet = Some(sig.to_owned());
        }
    }

    /// Subagent Fleet summary strip (`子代理 done/total` + active helper quick-inspect).
    /// Scoped to the active/current turn so completed fleets from earlier turns never linger.
    pub(super) fn helpers_line(&self, chat: &Chat, all: &[Helper]) -> Option<Element> {
        let fleet = {
            let book = chat.book.borrow();
            active_fleet(&book.journal.items, all)
        };
        if fleet.is_empty() {
            return None;
        }
        let theme = &self.theme;
        let working: Vec<&Helper> = fleet
            .iter()
            .copied()
            .filter(|it| it.way == Way::Works)
            .collect();
        let done_cnt = fleet.iter().filter(|it| it.way == Way::Done).count();
        let failed_cnt = fleet.iter().filter(|it| it.way == Way::Failed).count();
        let total = fleet.len();
        // When no helper is actively running, only show the current turn's fleet strip if 2+ ran
        // or at least one failed, and hide once the user explicitly dismisses it.
        if working.is_empty() && total < 2 && failed_cnt == 0 {
            return None;
        }
        let sig: String = fleet
            .iter()
            .map(|h| {
                let st = match h.way {
                    Way::Works => 'w',
                    Way::Done => 'd',
                    Way::Failed => 'f',
                    Way::Stopped => 's',
                };
                format!("{}:{st}:{}", h.id, h.last_at)
            })
            .collect::<Vec<_>>()
            .join("|");
        if working.is_empty() && chat.dismissed_fleet.as_deref() == Some(sig.as_str()) {
            return None;
        }
        let focus = working.first().copied().or_else(|| fleet.last().copied())?;
        let fleet_lbl = if !working.is_empty() {
            if self.chinese {
                format!(
                    "子代理编队 · {done_cnt}/{total} 完成 · {} 运行中",
                    working.len()
                )
            } else {
                format!(
                    "Subagent Fleet · {done_cnt}/{total} done · {} running",
                    working.len()
                )
            }
        } else if failed_cnt > 0 {
            if self.chinese {
                format!("子代理编队 · {done_cnt}/{total} 完成 · {failed_cnt} 失败")
            } else {
                format!("Subagent Fleet · {done_cnt}/{total} done · {failed_cnt} failed")
            }
        } else if self.chinese {
            format!("子代理编队 · {done_cnt}/{total} 全部完成")
        } else {
            format!("Subagent Fleet · {done_cnt}/{total} completed")
        };
        let detail = if !working.is_empty() && !focus.news.is_empty() {
            format!("{} · {}", focus.title, focus.news)
        } else {
            focus.title.clone()
        };
        let (own, id) = (chat.id.clone(), focus.id.clone());
        let lead = if !working.is_empty() {
            spinner(12.0)
        } else if failed_cnt > 0 {
            icon("exclamationmark.triangle.fill", 12.0, theme.destructive)
        } else {
            icon("checkmark.circle.fill", 12.0, theme.success)
        };
        let look = on(move |desk: &mut Self| desk.look_at_helper(&own, &id));
        let main = row([
            lead,
            words(fleet_lbl, 12.0, theme.foreground).medium(),
            words(detail, 12.0, theme.muted_foreground).shrink().grow(),
            icon("chevron.up", 10.0, theme.muted_foreground),
        ])
        .gap(8.0)
        .height(30.0)
        .pad(0.0, if working.is_empty() { 4.0 } else { 12.0 }, 0.0, 12.0)
        .grow()
        .on_click(look);
        let mut items = vec![main];
        if working.is_empty() {
            let cid = chat.id.clone();
            items.push(
                symbol(
                    theme,
                    "xmark",
                    self.say("关闭子代理编队条", "Dismiss subagent fleet"),
                    on(move |desk| desk.dismiss_fleet(&cid, &sig)),
                )
                .size(22.0, 22.0),
            );
        }
        let line =
            row(items)
                .gap(2.0)
                .pad(0.0, if working.is_empty() { 6.0 } else { 0.0 }, 0.0, 0.0);
        Some(
            line.key("helpers at work")
                .name("helpers at work")
                .height(30.0)
                .radius(12.0)
                .border(if !working.is_empty() {
                    theme.primary.alpha(0.35)
                } else {
                    theme.border
                })
                .background(theme.card)
                .hover(theme.accent.alpha(0.5)),
        )
    }

    /// Lists all helpers, so that one can go from one to the next.
    fn helper_choices(chat: String, all: Rc<Vec<Helper>>, now: &str) -> Rc<dyn Fn() -> Vec<Item>> {
        let now = now.to_owned();
        Rc::new(move || {
            let one = |helper: &Helper| -> Item {
                let (chat, id) = (chat.clone(), helper.id.clone());
                let title = format!("{}{}", "    ".repeat(helper.depth), helper.title);
                let choose = item(title, move |desk| desk.look_at_helper(&chat, &id));
                let sign = match helper.way {
                    Way::Works => "circle.dotted",
                    Way::Done => "checkmark.circle",
                    Way::Failed => "xmark.circle",
                    Way::Stopped => "minus.circle",
                };
                choose.symbol(sign).checked(helper.id == now).into()
            };
            all.iter().map(one).collect()
        })
    }

    pub(super) fn helper_sheet(
        &self,
        chat: &Chat,
        all: &Rc<Vec<Helper>>,
        (across, high): (f64, f64),
    ) -> Option<Element> {
        let theme = &self.theme;
        let watched = chat.watched.as_ref()?;
        let helper = all.iter().find(|it| it.is(&watched.id))?;
        let muted = theme.muted_foreground;
        let items = Self::helper_choices(chat.id.clone(), Rc::clone(all), &helper.id);
        let title = vec![words(&helper.title, TEXT, theme.foreground)
            .semibold()
            .shrink()];
        let took = match helper.way {
            Way::Works => now().saturating_sub(helper.started),
            _ => helper.ended.saturating_sub(helper.started),
        };
        let mut head = vec![
            row([way_sign(theme, helper.way, 14.0)]).width(18.0),
            if all.len() > 1 {
                chooser(theme, "watched helper", title, items)
            } else {
                row(title).name("watched helper").height(28.0).shrink()
            },
            words(helper.about.join(" · "), 12.0, muted).shrink(),
            space(),
        ];
        if took >= 1000 {
            head.push(words(duration(self.chinese, took), 12.0, muted));
        }
        let close = self.say("关闭", "Close");
        head.push(symbol(theme, "xmark", close, on(Self::leave_helper)));
        let head = row(head).gap(8.0).height(44.0).pad(0.0, 10.0, 0.0, 14.0);

        let wide = across - 2.0 * EDGE;
        let width = (wide - 40.0).clamp(180.0, WIDEST);
        let shown = {
            let mut book = chat.book.borrow_mut();
            let counts = book.parts();
            let about = (helper.id.as_str(), helper.call, helper.way == Way::Works);
            rows::of_helper(&book.journal.items, about, &book.open, |at| counts[at])
        };
        let body = if shown.is_empty() {
            let said = self.say("它还没有动静", "It has not done anything yet");
            row([words(said, 13.0, muted)]).justify(Align::Center)
        } else {
            let keys: Vec<_> = {
                let book = chat.book.borrow();
                shown.iter().map(|it| it.key(&book.journal.items)).collect()
            };
            let page = self.page_of(chat, all, Rc::new(shown), width);
            list(List {
                margin: 16.0,
                place: Some(Rc::clone(&watched.place)),
                reveal: Some((0, END)),
                ..List::new(
                    keys.len(),
                    RowHeight::About(46.0),
                    move |at| keys[at].clone(),
                    move |at| page.row(at),
                )
            })
            .name("conversation of the helper")
            .key(format!("helper {}", helper.id))
        };
        let tall = (high * SHARE).clamp(220.0, (high - 2.0 * EDGE).max(220.0));
        let sheet = column([head, line(theme.border), body.grow()])
            .key("helper sheet")
            .name("helper sheet")
            .height(tall)
            .radius(14.0)
            .clip()
            .border(theme.border)
            .background(theme.popover)
            .shadow()
            // A click in there does not mean what lies behind.
            .on_click(on(|_| {}));
        let layer = column([space(), sheet])
            .key("helper layer")
            .name("beside the helper sheet")
            .pad(0.0, EDGE, EDGE, EDGE)
            .background(theme.scrim)
            .on_click(on(Self::leave_helper));
        Some(layer.cover())
    }
}
