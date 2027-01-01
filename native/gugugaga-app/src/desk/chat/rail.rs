//! Right-side message navigation rail for chats: tick marks for every user message, hover card with
//! user prompt + agent reply preview + neighbors, wheel stepping, and in-rail search.

use gugugaga_kit::element::*;
use gugugaga_kit::theme::Rgba;
use serde_json::{json, Value};
use std::rc::Rc;
use std::time::Duration;

use super::journal::{Body, Role};
use super::Chat;
use crate::backend::now;
use crate::desk::parts::*;
use crate::desk::sidebar::ago;
use crate::desk::Desk;

const RAIL_WIDE: f64 = 24.0;
const CARD_WIDE: f64 = 380.0;
const CLOSE_WAIT_MS: u64 = 160;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RailEntry {
    pub item_id: String,
    pub preview: String,
    pub reply: String,
    pub at: u64,
    pub images: u64,
}

#[derive(Default)]
pub struct RailState {
    pub entries: Vec<RailEntry>,
    pub loaded: bool,
    pub hovered: bool,
    pub on_card: bool,
    pub open: bool,
    pub focused_idx: Option<usize>,
    pub searching: bool,
    pub query: String,
    pub turn: u64,
}

impl RailState {
    /// Reads entries from `agentSession.conversationOutline`, falling back to journal items if empty.
    pub fn take_outline(&mut self, outline: &Value) {
        let entries = outline["entries"].as_array().into_iter().flatten();
        self.entries = entries
            .filter_map(|it| {
                Some(RailEntry {
                    item_id: it["itemId"].as_str()?.to_owned(),
                    preview: collapse_ws(it["preview"].as_str().unwrap_or_default(), 200),
                    reply: collapse_ws(it["reply"].as_str().unwrap_or_default(), 200),
                    at: it["timestamp"].as_u64().unwrap_or(0),
                    images: it["imageCount"].as_u64().unwrap_or(0),
                })
            })
            .collect();
        self.loaded = true;
    }

    /// A streaming delta can change only the latest answer preview.
    pub fn refresh_latest(&mut self, items: &[super::journal::Item]) {
        let Some(at) = items.iter().rposition(|it| {
            it.helper.is_none()
                && it.cause.is_none()
                && matches!(
                    it.body,
                    Body::Said {
                        role: Role::User,
                        ..
                    }
                )
        }) else {
            return;
        };
        if let Some(entry) = self
            .entries
            .iter_mut()
            .rev()
            .find(|e| e.item_id == items[at].id)
        {
            let reply = reply_excerpt_after(items, at);
            if !reply.is_empty() {
                entry.reply = reply;
            }
        }
    }

    /// Merges newly arrived live journal user messages into `entries` so the rail stays instant.
    pub fn sync_from_items(&mut self, items: &[super::journal::Item]) {
        let index: std::collections::HashMap<_, _> = self
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.item_id.clone(), i))
            .collect();
        for (idx, item) in items.iter().enumerate() {
            if item.helper.is_some() || item.cause.is_some() {
                continue;
            }
            let Body::Said {
                role: Role::User,
                text,
                images,
                ..
            } = &item.body
            else {
                continue;
            };
            let reply = reply_excerpt_after(items, idx);
            if let Some(existing) = index.get(&item.id).and_then(|i| self.entries.get_mut(*i)) {
                if !reply.is_empty() {
                    existing.reply = reply;
                }
                continue;
            }
            self.entries.push(RailEntry {
                item_id: item.id.clone(),
                preview: collapse_ws(text, 200),
                reply,
                at: item.at,
                images: images.len() as u64,
            });
        }
    }
}

fn reply_excerpt_after(items: &[super::journal::Item], user_idx: usize) -> String {
    let mut last_answer = String::new();
    for item in &items[user_idx + 1..] {
        if item.helper.is_some() {
            continue;
        }
        match &item.body {
            Body::Said {
                role: Role::User, ..
            } => break,
            Body::Said {
                role: Role::Agent,
                text,
                ..
            } if !text.trim().is_empty() => {
                last_answer = strip_reply_markdown(text);
            }
            _ => {}
        }
    }
    collapse_ws(&last_answer, 200)
}

fn strip_reply_markdown(text: &str) -> String {
    let mut out = Vec::new();
    let mut in_fence = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || t.is_empty() {
            continue;
        }
        let clean = t
            .trim_start_matches(['#', '>', '-', '*', '+'])
            .trim()
            .replace("**", "")
            .replace('`', "");
        if !clean.is_empty() {
            out.push(clean);
            if out.len() >= 3 {
                break;
            }
        }
    }
    out.join(" ")
}

fn collapse_ws(text: &str, max_chars: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = collapsed.chars().count();
    if count <= max_chars {
        collapsed
    } else {
        let cut: String = collapsed.chars().take(max_chars).collect();
        format!("{cut}…")
    }
}

/// Maps `ticks` evenly across `total` entries, always keeping ends and `current`.
pub fn tick_slots(total: usize, max_ticks: usize, current: usize) -> Vec<usize> {
    if total == 0 {
        return Vec::new();
    }
    let ticks = max_ticks.clamp(3, 20);
    if total <= ticks {
        return (0..total).collect();
    }
    let mut slots: Vec<usize> = (0..ticks)
        .map(|s| (s * (total - 1) + (ticks - 1) / 2) / (ticks - 1))
        .collect();
    if !slots.contains(&current) && current < total {
        // Replace the nearest non-endpoint slot with `current`.
        if let Some((idx, _)) = slots
            .iter()
            .enumerate()
            .skip(1)
            .take(slots.len().saturating_sub(2))
            .min_by_key(|&(_, &v)| v.abs_diff(current))
        {
            slots[idx] = current;
        }
    }
    slots.sort_unstable();
    slots.dedup();
    slots
}

impl Desk {
    /// Loads the full conversation outline for the message rail once per chat.
    pub(super) fn load_chat_outline(&mut self, chat_id: &str) {
        let own = chat_id.to_owned();
        let req = json!({ "sessionId": chat_id });
        self.client
            .call("agentSession.conversationOutline", req, move |desk, ans| {
                let Ok(outline) = ans else { return };
                if let Some(chat) = desk.chats.get_mut(&own) {
                    chat.rail.take_outline(&outline);
                    let book = chat.book.borrow();
                    chat.rail.sync_from_items(&book.journal.items);
                }
            });
    }

    fn rail_hover(&mut self, chat_id: &str, on_card: bool, inside: bool) {
        self.unchanged = true;
        let Some(chat) = self.chats.get_mut(chat_id) else {
            return;
        };
        if on_card {
            chat.rail.on_card = inside;
        } else {
            chat.rail.hovered = inside;
        }
        chat.rail.turn += 1;
        let turn = chat.rail.turn;
        if inside {
            if !chat.rail.open {
                chat.rail.open = true;
                self.unchanged = false;
            }
            return;
        }
        let own = chat_id.to_owned();
        self.later(Duration::from_millis(CLOSE_WAIT_MS), move |desk| {
            let Some(chat) = desk.chats.get_mut(&own) else {
                desk.unchanged = true;
                return;
            };
            if chat.rail.turn == turn
                && !chat.rail.hovered
                && !chat.rail.on_card
                && !chat.rail.searching
            {
                chat.rail.open = false;
                chat.rail.focused_idx = None;
            } else {
                desk.unchanged = true;
            }
        });
    }

    fn rail_step(&mut self, chat_id: &str, delta: isize) {
        let Some(chat) = self.chats.get_mut(chat_id) else {
            return;
        };
        let total = chat.rail.entries.len();
        if total == 0 {
            return;
        }
        let cur = chat.rail.focused_idx.unwrap_or(total - 1) as isize;
        let next = (cur + delta).clamp(0, total as isize - 1) as usize;
        chat.rail.focused_idx = Some(next);
        chat.rail.open = true;
    }

    fn rail_jump(&mut self, chat_id: &str, item_id: &str, idx: usize) {
        if let Some(chat) = self.chats.get_mut(chat_id) {
            chat.rail.focused_idx = Some(idx);
            chat.rail.searching = false;
            chat.rail.query.clear();
            chat.rail.open = false;
        }
        self.scroll_message_to_top(chat_id, item_id);
    }

    /// Renders the right-side message navigation rail and its hover/search card.
    pub(super) fn message_rail(&self, chat: &Chat, (across, high): (f64, f64)) -> Option<Element> {
        if across < 512.0 || chat.rail.entries.is_empty() {
            return None;
        }
        let theme = &self.theme;
        let entries = &chat.rail.entries;
        let total = entries.len();
        let current = chat
            .rail
            .focused_idx
            .unwrap_or_else(|| total.saturating_sub(1))
            .min(total - 1);
        let max_ticks = (((high * 0.7) / 11.0).floor() as usize).clamp(3, 20);
        let slots = tick_slots(total, max_ticks, current);
        let expanded = chat.rail.open;
        let tick_count = slots.len().max(1) as f64;
        let mut ticks = Vec::with_capacity(slots.len());
        for (s, &entry_idx) in slots.iter().enumerate() {
            let entry = &entries[entry_idx];
            let is_cur = entry_idx == current;
            let (w, alpha) = if expanded {
                let norm = ((s as f64 + 0.5) * 2.0 / tick_count - 1.0) * 1.06;
                let depth = norm.cos().max(0.2);
                if is_cur {
                    (20.0, 0.95)
                } else {
                    (16.0, (depth * depth * 0.65).clamp(0.18, 0.75))
                }
            } else if is_cur {
                (10.0, 0.35)
            } else {
                (8.0, 0.18)
            };
            let color = if is_cur && expanded {
                theme.primary
            } else {
                theme.foreground.alpha(alpha as f32)
            };
            let (cid, iid) = (chat.id.clone(), entry.item_id.clone());
            let tip = if entry.preview.is_empty() {
                self.say("图片附件", "Image attachment").to_owned()
            } else {
                entry.preview.clone()
            };
            ticks.push(
                row([space(), row([]).size(w, 2.0).radius(1.0).background(color)])
                    .name(format!("rail tick {}", entry_idx + 1))
                    .hint(tip)
                    .height(11.0)
                    .width(RAIL_WIDE)
                    .align(Align::Center)
                    .on_hover(hears(move |desk: &mut Self, inside: bool| {
                        if inside {
                            if let Some(c) = desk.chats.get_mut(&cid) {
                                c.rail.focused_idx = Some(entry_idx);
                            }
                        }
                    }))
                    .on_click(on({
                        let cid = chat.id.clone();
                        move |desk| desk.rail_jump(&cid, &iid, entry_idx)
                    })),
            );
        }
        let cid_h = chat.id.clone();
        let cid_w = chat.id.clone();
        let rail = column(ticks)
            .name("message rail")
            .key(format!("rail {}", chat.id))
            .width(RAIL_WIDE)
            .justify(Align::Center)
            .on_hover(hears(move |desk: &mut Self, inside: bool| {
                desk.rail_hover(&cid_h, false, inside);
            }))
            .on_scroll(hears(move |desk: &mut Self, (_, dy): (f64, f64)| {
                if dy.abs() > 0.5 {
                    desk.rail_step(&cid_w, if dy > 0.0 { -1 } else { 1 });
                }
            }));
        let rail_wrap = column([space(), rail, space()])
            .place(Some(40.0), Some(10.0), Some(110.0), None)
            .lets_through();

        if !expanded {
            return Some(rail_wrap);
        }

        let card = self.rail_card(chat, current);
        let card_wrap = column([space(), card, space()])
            .place(Some(40.0), Some(38.0), Some(110.0), None)
            .lets_through();
        Some(stack([card_wrap, rail_wrap]).cover().lets_through())
    }

    fn rail_card(&self, chat: &Chat, current: usize) -> Element {
        let theme = &self.theme;
        let entries = &chat.rail.entries;
        let total = entries.len();
        let cid_card = chat.id.clone();
        let cid_wheel = chat.id.clone();
        let cid_search = chat.id.clone();

        let mut parts: Vec<Element> = Vec::new();
        if chat.rail.searching {
            let cid_edit = chat.id.clone();
            let cid_close = chat.id.clone();
            let mut input = typed(
                theme,
                &chat.rail.query,
                self.say("筛选你的消息", "Filter your messages"),
            );
            input.focused = true;
            input.changed = Some(hears(move |desk: &mut Self, text| {
                if let Some(c) = desk.chats.get_mut(&cid_edit) {
                    c.rail.query = text;
                }
            }));
            input.key = Some(Rc::new(move |key| {
                if matches!(key, Key::Escape) {
                    let cid = cid_close.clone();
                    crate::desk::enter(move |desk| {
                        if let Some(c) = desk.chats.get_mut(&cid) {
                            if !c.rail.query.is_empty() {
                                c.rail.query.clear();
                            } else {
                                c.rail.searching = false;
                                c.rail.open = false;
                            }
                        }
                    });
                    return true;
                }
                false
            }));
            let q = chat.rail.query.trim().to_lowercase();
            let matches: Vec<(usize, &RailEntry)> = entries
                .iter()
                .enumerate()
                .filter(|(_, e)| q.is_empty() || e.preview.to_lowercase().contains(&q))
                .collect();
            let count_txt = format!("{}/{total}", matches.len());
            let cid_x = chat.id.clone();
            parts.push(
                row([
                    icon("magnifyingglass", 12.0, theme.muted_foreground),
                    field(input).name("rail filter").grow(),
                    words(count_txt, 11.0, theme.muted_foreground),
                    symbol(
                        theme,
                        "xmark",
                        self.say("关闭", "Close"),
                        on(move |desk| {
                            if let Some(c) = desk.chats.get_mut(&cid_x) {
                                c.rail.searching = false;
                                c.rail.query.clear();
                            }
                        }),
                    )
                    .size(20.0, 20.0),
                ])
                .gap(6.0)
                .pad(4.0, 6.0, 4.0, 8.0)
                .radius(7.0)
                .background(theme.muted.alpha(0.5)),
            );
            if matches.is_empty() {
                parts.push(
                    words(
                        self.say("没有匹配的消息", "No messages match."),
                        12.0,
                        theme.muted_foreground,
                    )
                    .pad_y(8.0),
                );
            } else {
                let mut rows = Vec::new();
                for (idx, e) in matches.into_iter().take(12) {
                    let label = if e.preview.is_empty() {
                        self.say("图片附件", "Image attachment").to_owned()
                    } else {
                        e.preview.clone()
                    };
                    let (cid, iid) = (chat.id.clone(), e.item_id.clone());
                    rows.push(
                        row([
                            words(format!("{}.", idx + 1), 11.0, theme.muted_foreground),
                            words(label, 12.0, theme.foreground).grow(),
                        ])
                        .gap(6.0)
                        .height(26.0)
                        .pad_x(6.0)
                        .radius(6.0)
                        .hover(theme.accent)
                        .on_click(on(move |desk| desk.rail_jump(&cid, &iid, idx))),
                    );
                }
                parts.push(scroll(rows).up_to(280.0));
            }
        } else {
            let head_label = self.say("你的消息", "Your messages");
            let count_txt = format!("{} / {total}", current + 1);
            parts.push(
                row([
                    words(head_label, 11.5, theme.muted_foreground).medium(),
                    words(count_txt, 11.0, theme.muted_foreground.alpha(0.75)),
                    space(),
                    symbol(
                        theme,
                        "magnifyingglass",
                        self.say("筛选你的消息", "Filter your messages"),
                        on(move |desk| {
                            if let Some(c) = desk.chats.get_mut(&cid_search) {
                                c.rail.searching = true;
                            }
                        }),
                    )
                    .size(20.0, 20.0),
                ])
                .gap(6.0),
            );
            let start = current.saturating_sub(3);
            let end = (current + 4).min(total);
            for (idx, entry) in entries.iter().enumerate().take(end).skip(start) {
                let is_cur = idx == current;
                let prompt = if entry.preview.is_empty() {
                    self.say("图片附件", "Image attachment").to_owned()
                } else {
                    entry.preview.clone()
                };
                let (cid, iid) = (chat.id.clone(), entry.item_id.clone());
                if is_cur {
                    let mut mid = vec![words(prompt, 12.5, theme.foreground).medium().lines(2)];
                    if !entry.reply.is_empty() {
                        mid.push(words(&entry.reply, 11.5, theme.muted_foreground).lines(2));
                    }
                    if entry.at > 0 {
                        mid.push(words(
                            ago(self.chinese, entry.at, now()),
                            10.5,
                            theme.muted_foreground.alpha(0.8),
                        ));
                    }
                    parts.push(
                        column(mid)
                            .gap(3.0)
                            .pad(7.0, 9.0, 7.0, 9.0)
                            .radius(8.0)
                            .background(theme.accent)
                            .on_click(on(move |desk| desk.rail_jump(&cid, &iid, idx))),
                    );
                } else {
                    parts.push(
                        row([
                            words(
                                format!("{}.", idx + 1),
                                11.0,
                                theme.muted_foreground.alpha(0.7),
                            ),
                            words(prompt, 11.5, theme.muted_foreground).grow(),
                        ])
                        .gap(6.0)
                        .height(24.0)
                        .pad_x(8.0)
                        .radius(6.0)
                        .hover(theme.accent.alpha(0.5))
                        .on_click(on(move |desk| desk.rail_jump(&cid, &iid, idx))),
                    );
                }
            }
        }

        column(parts)
            .name("message rail card")
            .key(format!("rail card {}", chat.id))
            .gap(4.0)
            .width(CARD_WIDE)
            .padding(10.0)
            .radius(12.0)
            .border(theme.border)
            .background(Rgba {
                rgb: theme.popover.rgb,
                alpha: 0.97,
            })
            .shadow()
            .on_click(on(|_| {}))
            .on_hover(hears(move |desk: &mut Self, inside: bool| {
                desk.rail_hover(&cid_card, true, inside);
            }))
            .on_scroll(hears(move |desk: &mut Self, (_, dy): (f64, f64)| {
                if dy.abs() > 0.5 {
                    desk.rail_step(&cid_wheel, if dy > 0.0 { -1 } else { 1 });
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spreads_ticks_and_keeps_current() {
        assert_eq!(tick_slots(5, 20, 2), vec![0, 1, 2, 3, 4]);
        let slots = tick_slots(100, 10, 37);
        assert_eq!(slots.first(), Some(&0));
        assert_eq!(slots.last(), Some(&99));
        assert!(slots.contains(&37));
        assert!(slots.len() <= 10);
    }
}
